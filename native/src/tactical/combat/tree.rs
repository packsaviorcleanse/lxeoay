// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! The fight as a tree, each tic: the first node that applies says what she does.
//!
//! ```text
//! decide
//! ├─ nothing in sight, nothing flying at her
//! │    out from under a crusher · out of a vile's sight · ducked: waiting out its fire ·
//! │    waiting out the crusher on it · lost sight of it: keeping at it ·
//! │    the fight over
//! └─ a target, or a missile on its way
//!    ├─ survive        out from under a crusher · out of a vile's sight · through a field
//!    │                 of barrels · away from a barrel going off · ducking a hitscan heavy ·
//!    │                 dodging · away from a hit she didn't see coming · still for the BFG
//!    │                 · away from a barrel
//!    ├─ busy           (a jump: the route keeps the legs) shooting on the way
//!    ├─ melee          (the weapon she'd fight it with, up close: `Style::Melee`) closing in
//!    │                 · at it
//!    └─ fight          setting two bosses on each other · hemmed in: out by a gap ·
//!                      backing off from what claws ·
//!                      waiting out the crusher on it · invulnerable: right up to it ·
//!                      sneaking past · shooting on the way
//!                      to an errand · out of ammo: getting past · closing in (out of reach) ·
//!                      out of reach: going on · stepping for a shot · outmatched: keeping
//!                      clear (or making a run for it) · getting past · keeping off ·
//!                      standing and fighting · shooting on the way
//! ```
//!
//! The nodes are tried in that order and the first to give an `Act` wins. A node may look,
//! keep something (a clock, the steering's way) and still pass, as the branches it was cut from
//! did. The aim and the trigger are sized up before the tree (`Situation`): a node only
//! overrides them. How things stand besides (her health, the threat, outmatched or not) is
//! `c.now`, the tic's assessment.

use super::moves::{HeldFire, Move};
use super::patience::{Effort, ShotStep};
use super::sight::BossLure;
use super::style::{window, Style};
use super::{mon, Combat, Decision};
use crate::bestiary::{claw_max, Attack};
use crate::domain::{heading, norm, Observation, Thing};
use crate::geom::{dist, Point};
use crate::navigator::PLAYER_RADIUS;

/// The fight as it stands this tic, sized up before the tree.
pub(super) struct Situation<'a> {
    pub pos: Point,
    /// in a jump: the route keeps the legs
    pub busy: bool,
    /// where the route's taking her mid-fight (health, a gun, ammo), if anywhere
    pub errand: &'a str,
    /// missiles to dodge, soonest first
    pub missiles: Vec<Thing>,
    pub target: Option<Thing>,
    /// where she'd aim (the target, or a barrel by it)
    pub aim: Option<f64>,
    /// clawing monsters in sight, close
    pub close: Vec<Thing>,
    /// the way away from a barrel by her, with something shooting in sight
    pub barrel_away: Option<Point>,
    /// the way away from a barrel going off whose blast (or its chain's) reaches her
    pub barrel_lit: Option<Point>,
    /// an arch-vile's fire to get out of the sight of: its name, the way
    pub vile: Option<(&'static str, Option<Point>)>,
    /// a hitscan shooter's fire to duck out of the sight of: its name, the way
    pub duck: Option<(&'static str, Option<Point>)>,
}

/// What a node has her do.
pub(super) struct Act {
    /// which decision it is: what the rest of her goes by
    pub kind: Move,
    pub moving: Option<Point>,
    /// the same, for the log
    pub why: String,
    /// turned to this rather than as sized up
    pub aim: Option<f64>,
    /// the trigger let go
    pub hold_fire: bool,
    /// the route keeps the legs (whatever else: missiles flying)
    pub route_keeps_legs: bool,
}

impl Act {
    fn shooting_on_the_way() -> Act {
        Act::new(Move::ShootingOnTheWay, None, "shooting on the way".into())
    }

    fn new(kind: Move, moving: Option<Point>, why: String) -> Act {
        Act {
            kind,
            moving,
            why,
            aim: None,
            hold_fire: false,
            route_keeps_legs: false,
        }
    }
}

type Node = (
    &'static str,
    fn(&mut Combat, &Observation, &Situation) -> Option<Act>,
);

macro_rules! nodes {
    ($($node:ident),+ $(,)?) => { [$( (stringify!($node), $node) ),+] };
}

/// Before anything else: out of the way of what would kill her outright.
const SURVIVE: [Node; 9] = nodes![
    off_crusher,
    out_of_vile_sight,
    through_barrels,
    off_lit_barrel,
    ducking,
    dodging,
    flinching,
    bfg_hold,
    off_barrel,
];
/// In a jump, the route has the legs.
const BUSY: [Node; 1] = nodes![busy];
/// The weapon she'd fight her target with fought up close.
const MELEE: [Node; 1] = nodes![melee];
/// The fight itself.
const FIGHT: [Node; 17] = nodes![
    setting_on,
    through_gap,
    backing_off,
    waiting_out_crusher,
    unhurt_at_it,
    sneaking,
    to_errand,
    unarmed,
    closing_out_of_reach,
    out_of_reach,
    stepping_for_shot,
    stepping_for_plasma,
    outmatched_keep_clear,
    outmatched_get_past,
    keeping_off,
    standing,
    shooting_on_the_way,
];

/// What she does, a target or a missile about: the first node that applies.
pub(super) fn engage(c: &mut Combat, obs: &Observation, s: &Situation) -> Act {
    let mut visited = crate::decisions::trace::enabled().then(Vec::new);
    let mut act = SURVIVE
        .iter()
        .chain(&BUSY)
        .chain(&MELEE)
        .chain(&FIGHT)
        .find_map(|(name, node)| {
            let act = node(c, obs, s);
            let barred = act.as_ref().is_some_and(|a| c.barred.contains(&a.kind));
            if let Some(visited) = &mut visited {
                visited.push((*name, act.as_ref().map(|a| format!("{:?}", a.kind)), barred));
            }
            act.filter(|_| !barred)
        })
        .unwrap_or_else(Act::shooting_on_the_way);
    crate::decisions::trace::event(
        obs.tic,
        obs.me,
        "combat_nodes",
        || serde_json::json!({"visited": visited, "winner": format!("{:?}", act.kind)}),
    );
    // No shot at either of two bosses she'd set on each other, whatever the move: a shot of hers
    // turns it back on her. Once one is dead the other is fought as anything else is.
    if !act.hold_fire
        && s.target.as_ref().is_some_and(|t| mon(t.name).boss)
        && c.boss_pair(obs).is_some()
    {
        act.hold_fire = true;
    }
    // Nor any at what outmatches her that stands under a crusher she knows of, at work on it or
    // not yet (the maintainer's rule): the crusher is what kills it, and her rounds are for
    // what she can. Whatever the move: ducking from it, dodging another's shot, going by.
    if !act.hold_fire
        && s.target
            .as_ref()
            .is_some_and(|t| c.under_her_crusher(obs, t))
    {
        act.hold_fire = true;
    }
    act
}

// --- survive -----------------------------------------------------------------------------------

/// Out of an arch-vile's sight (its fire goes off only if it can still see her), facing it: the
/// blast's put the far side of the shelter.
fn out_of_vile_sight(c: &mut Combat, _obs: &Observation, s: &Situation) -> Option<Act> {
    let (name, way) = s.vile?;
    let mut a = Act::new(
        Move::OutOfVileSight,
        way,
        format!("out of the {name}'s sight"),
    );
    a.aim = c.vile_face().map(|v| heading(s.pos, v));
    Some(a)
}

/// Out of a hitscan shooter's sight before its first shot (it turns to her first), in a long
/// fight: shooting on the way, as sized up. Not into a missile's way: a direct hit costs more
/// than the bullets would, so the dodge comes first.
fn ducking(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    let (name, way) = s.duck?;
    if !c.clear_of_hits(obs, &s.missiles, way) {
        return None;
    }
    Some(Act::new(
        Move::Ducking,
        way,
        format!("ducking out of the {name}'s sight"),
    ))
}

/// Out of the way of the missile due soonest.
fn dodging(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    let m = s.missiles.first()?;
    // A homing missile circling her is dodged towards a corner it will fly into.
    let escape = c.shake_off(obs, &s.missiles);
    let moving = c.dodge(obs, &s.missiles, escape.and_then(|(_, way)| way));
    let (kind, why) = match escape {
        Some((name, _)) => (
            Move::ShakingOff,
            format!("shaking off {name} round a corner"),
        ),
        None if s.errand.is_empty() => (Move::Dodging, format!("dodging {}", m.name)),
        None => (
            Move::Dodging,
            format!("dodging {} on the way to the {}", m.name, s.errand),
        ),
    };
    Some(Act::new(kind, moving, why))
}

/// Just hit from a side where she sees nothing (`Senses::flinch`): away from it for a moment,
/// as near straight away as the floor allows, then on with what she was doing.
fn flinching(c: &mut Combat, obs: &Observation, _s: &Situation) -> Option<Act> {
    let way = c.flinch_way(obs)?;
    Some(Act::new(
        Move::BackingOff,
        Some(way),
        "hit from where she can't see: away from it".into(),
    ))
}

/// Her BFG charging or its ball in the air: still, where she is (the spray comes from her when it
/// lands, along its way: walked round a corner, it hits the wall). Missiles still dodged first.
fn bfg_hold(c: &mut Combat, obs: &Observation, _s: &Situation) -> Option<Act> {
    c.bfg_flying(obs).then(|| {
        Act::new(
            Move::BfgHold,
            None,
            "holding still for the BFG's spray".into(),
        )
    })
}

/// Out from under a crusher first, whatever else (a missile may hit; a crusher at work does).
/// With a route under way, the route keeps the legs: its own crusher logic times the crossing
/// and takes her out, through or back, by the nearest way to room overhead. Without one, the
/// shortest straight way out. Never by the fight's steering, which sees every way under a
/// crusher as clear and would hold her there.
fn off_crusher(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    // Any crusher at work counts, between its strokes too: it is no place for a fight.
    if !c.under_crusher(obs) && !c.in_crusher(obs) {
        return None;
    }
    if c.route_under_way {
        let mut a = Act::new(
            Move::OffCrusher,
            None,
            "out from under a crusher (the route's way)".into(),
        );
        a.route_keeps_legs = true;
        return Some(a);
    }
    if s.busy {
        return None;
    }
    let moving = c.way_out_of_crusher(obs).or_else(|| {
        let gun = s
            .target
            .as_ref()
            .map_or_else(|| c.gun(obs), |t| c.preferred_gun(obs, t));
        c.steer(obs, s.target.as_ref(), &gun)
    });
    Some(Act::new(
        Move::OffCrusher,
        moving,
        "out from under a crusher".into(),
    ))
}

/// A barrel going off by her: its blast (up to 128) before any missile's dodge.
fn off_lit_barrel(_c: &mut Combat, _obs: &Observation, s: &Situation) -> Option<Act> {
    s.barrel_lit.map(|away| {
        Act::new(
            Move::OffLitBarrel,
            Some(away),
            "away from a barrel going off".into(),
        )
    })
}

/// In a field of barrels (`barrels.field` or more in the chain whose blasts reach her) with
/// something that shoots awake: no standing in it to fight, dodge or keep clear. On along her
/// route flat out, the trigger let go: a shot of hers sets them off as surely as theirs.
fn through_barrels(c: &mut Combat, obs: &Observation, _s: &Situation) -> Option<Act> {
    if !c.route_under_way
        || c.now.shooters.is_empty()
        || Combat::barrel_field(obs) < c.tune.barrels.field
    {
        return None;
    }
    let mut a = Act::new(
        Move::ThroughBarrels,
        None,
        "in a field of barrels: on through it".into(),
    );
    a.route_keeps_legs = true;
    a.hold_fire = true;
    Some(a)
}

/// Away from a barrel by her while something that shoots is in sight: a stray shot sets it off.
fn off_barrel(_c: &mut Combat, _obs: &Observation, s: &Situation) -> Option<Act> {
    s.barrel_away
        .map(|away| Act::new(Move::OffBarrel, Some(away), "away from a barrel".into()))
}

// --- busy --------------------------------------------------------------------------------------

/// In a jump or a timed crossing the route keeps the legs; she still shoots.
fn busy(_c: &mut Combat, _obs: &Observation, s: &Situation) -> Option<Act> {
    s.busy.then(Act::shooting_on_the_way)
}

// --- up close ----------------------------------------------------------------------------------

/// The target is one she'd fight up close (`Style::Melee`): straight at it, then standing at it
/// hitting. The steering isn't used: its pull is to a gun's window, hundreds of units out, and
/// it never brings her into a fist's reach.
fn melee(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    let t = s.target.as_ref()?;
    let w = c.preferred_gun(obs, t);
    // (...or one she's gone at with the berserk fist and is keeping at, `guns.fist_commit`)
    let gone_at = w == crate::bestiary::BERSERK_FIST && c.fist_on.get() == Some(t.id);
    if Style::of(&w, t) != Style::Melee && !gone_at {
        return None;
    }
    if c.out_of_fist_reach(obs, t) {
        return None;
    }
    let d = dist((t.x, t.y), s.pos);
    // Not for ever: one she isn't hurting is given up on a while, as one out of reach is. The
    // clock is set back only when it is hurt, not when it is near: one on a floor below can be
    // close across and still out of the fist's slope.
    if c.patience.spent(
        Effort::MeleeUnhurt,
        t.id,
        obs.tic,
        c.tune.engage.close_give_up,
        Some((f64::from(t.health), 0.0)),
        None,
    ) {
        c.give_up(obs, t.id);
        return None;
    }
    // The fist or the saw not up yet (the switch: 16 tics down, 16 up) and the thing claws:
    // out of its reach while it's made, then at it. Stood at it meanwhile, a bite came before
    // her first blow: end to end, episode 2, 27 of 33 switches to the fist at a demon were
    // bitten within 2.5 s, 20 and 20 again off her and her armor.
    if obs.weapon.is_some_and(|slot| slot != 1) {
        c.melee_up.set(obs.tic + c.tune.engage.melee_raise);
    }
    // (not invulnerable: nothing to keep out of)
    if obs.tic < c.melee_up.get()
        && !c.now.invulnerable
        && crate::bestiary::claw_max(t.name) > 0.0
        && d < super::steering::CLAW_REACH + c.tune.engage.melee_wait
    {
        return Some(Act::new(
            Move::BackingOff,
            c.away_from(obs, (t.x, t.y)),
            format!("off {} till the fist's up", t.name),
        ));
    }
    Some(if d > w.reach - c.tune.engage.melee_slack {
        // Nor closing in on what she gets no nearer to: the way straight at it is blocked (a
        // ledge above her, a wall between) and the fist has no other. It is given up on, and the
        // sector it stood in remembered (`fist_stalled`), so the fist isn't chosen for it again
        // from outside that sector.
        if c.patience
            .approach_stalled(Effort::MeleeNoNearer, t.id, obs.tic, d, &c.tune.engage)
        {
            if let Some(sector) = c.sector_at((t.x, t.y)) {
                c.fist_stalled.insert(t.id, sector);
            }
            c.give_up(obs, t.id);
            return None;
        }
        Act::new(
            Move::MeleeClosing,
            c.closing_in(obs, t, None),
            format!("closing in on {} (melee)", t.name),
        )
    } else {
        Act::new(Move::MeleeAt, None, format!("at {} (melee)", t.name))
    })
}

// --- the fight ---------------------------------------------------------------------------------

/// Nothing can hurt her (a sphere), and she's something to shoot with: right up to it, where
/// every shot lands and a rocket's blast is all its own, for as long as she gets nearer. The
/// maintainer's rule, watching E2M7: thirty seconds stood four to eight hundred units off a
/// cacodemon with no shot at it, when the thing to do is run up and blast.
fn unhurt_at_it(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    if !c.now.invulnerable || !s.errand.is_empty() || !c.armed(obs) {
        return None;
    }
    let t = s.target.as_ref()?;
    let d = dist((t.x, t.y), s.pos);
    if d <= c.tune.engage.unhurt_close {
        return None;
    }
    // (no nearer for a while, a ledge or a gap between: fought from where she is)
    if c.patience
        .approach_stalled(Effort::UnhurtNoNearer, t.id, obs.tic, d, &c.tune.engage)
    {
        return None;
    }
    Some(Act::new(
        Move::ClosingIn,
        c.closing_in(obs, t, None),
        format!("invulnerable: right up to {}", t.name),
    ))
}

/// Backing off from the nearest thing that claws, when it's close and she is armed, or low, or
/// one hit of it could kill her. Unarmed and in no such danger she doesn't: a clawing monster
/// follows for ever, and the route takes her past it faster than backing off does.
fn backing_off(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    // Nothing can hurt her (a sphere, or the practice pass): nothing to back off from.
    if c.now.invulnerable {
        return None;
    }
    let pos = s.pos;
    let armed = c.armed(obs);
    let on_cooldown = |id: i32| {
        c.steer
            .no_back
            .get(&id)
            .is_some_and(|&(until, _)| obs.tic < until)
    };
    // Out of ammo she can hurt none of them, and backing off from one or another of them is
    // one go at the same thing: one clock for the lot (a clock each, with three imps taking
    // turns to be nearest, was never run out: backing off and getting past by turns, a few
    // tics each, for five minutes).
    /// the lot of them, out of ammo: no monster's id
    const ANY: i32 = -1;
    if !armed && on_cooldown(ANY) {
        return None;
    }
    let t = s
        .close
        .iter()
        .filter(|t| !on_cooldown(t.id))
        .filter(|t| {
            let low = c.now.health < c.tune.engage.low_health;
            let others = armed || claw_max(t.name) >= c.now.health;
            c.decided("engage.low_health: backing off", obs.tic, low, others);
            others || low
        })
        .min_by(|a, b| dist((a.x, a.y), pos).total_cmp(&dist((b.x, b.y), pos)))?;
    // Not for ever. One that claws, near her as the crow flies and down in a pit under her
    // ledge: it can't get at her nor she at it (too steep for the gun's aim), and "backing off"
    // was all she did, stood at the ledge, for the five minutes the maintainer watched (Doom
    // II MAP19, 727 s on). Backed off from so `engage.close_give_up` without a break and it
    // none the worse, it's left a while as one she can't get at, and not backed off from
    // meanwhile (the mark is this move's own, as stepping's is: one given up on for another
    // reason is backed off from as ever when it comes for her).
    let who = if armed { t.id } else { ANY };
    if let Some(left) = c.patience.movement_cooldown(
        Effort::BackedFrom,
        who,
        obs.tic,
        armed.then_some(t.health),
        &c.tune.engage,
        c.steer.no_back.get(&who),
    ) {
        c.steer.no_back.insert(who, left);
        if armed {
            c.give_up(obs, t.id);
        } else {
            c.log.push(format!(
                "tic {}: out of ammo, backing off has got her nothing: on with her way",
                obs.tic
            ));
        }
        return None;
    }
    let gun = c.preferred_gun(obs, t);
    let moving = c
        .steer(obs, Some(t), &gun)
        .or_else(|| c.away_from(obs, (t.x, t.y)));
    let why = if s.errand.is_empty() {
        format!("backing off from {}", t.name)
    } else {
        format!("backing off from {} towards the {}", t.name, s.errand)
    };
    Some(Act::new(Move::BackingOff, moving, why))
}

/// On to the errand, shooting on the way. A monster standing against her on the way to it is
/// aimed at first, whatever the target: the route can only push into its body, so it has to be
/// shot out of the way.
fn to_errand(c: &mut Combat, _obs: &Observation, s: &Situation) -> Option<Act> {
    if s.errand.is_empty() {
        return None;
    }
    let mut a = Act::new(
        Move::ToErrand,
        None,
        format!("shooting on the way to {}", s.errand),
    );
    let way = c.going_to.map(|to| heading(s.pos, to));
    let in_the_way = c
        .visible
        .iter()
        .filter(|t| mon(t.name).attack != Attack::None)
        .find(|t| {
            dist((t.x, t.y), s.pos)
                < PLAYER_RADIUS + mon(t.name).radius + c.tune.engage.errand_contact
                && way.is_some_and(|w| norm(heading(s.pos, (t.x, t.y)) - w).abs() < 60.0)
        });
    if let Some(t) = in_the_way {
        a.aim = Some(heading(s.pos, (t.x, t.y)));
        a.why = format!("shooting on the way to {}: {} in the way", s.errand, t.name);
    }
    Some(a)
}

/// Nothing to shoot with: the route goes on past them. She doesn't walk up to punch.
fn unarmed(c: &mut Combat, obs: &Observation, _s: &Situation) -> Option<Act> {
    (!c.armed(obs)).then(|| Act::new(Move::Unarmed, None, "out of ammo: getting past".into()))
}

/// A shot that would wake a sleeping pack worth too much (`Combat::would_wake`) isn't fired, on
/// an errand too: the route keeps the legs and the trigger is let go.
fn sneaking(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    let woken = c.would_wake(obs, s.target.as_ref()?)?;
    let mut a = Act::new(
        Move::Sneaking,
        None,
        format!("sneaking past (a shot would wake {woken})"),
    );
    a.hold_fire = true;
    Some(a)
}

/// Awake and after her, only too far for any gun she'd bring up: closer, till the closing has
/// gone on too long without getting it in reach (`Combat::still_closing`).
fn closing_out_of_reach(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    let t = s.target.as_ref().filter(|t| {
        !c.reachable(obs, t)
            && t.after_her
            && !c.now.outmatched
            && c.known.get(&t.id).is_some_and(|k| k.awake)
    })?;
    if !c.still_closing(obs, t.id) {
        return None;
    }
    let gun = c.preferred_gun(obs, t);
    let moving = c
        .steer(obs, Some(t), &gun)
        .or_else(|| c.closing_in(obs, t, None));
    Some(Act::new(
        Move::ClosingOutOfReach,
        moving,
        format!("closing in on {} (out of reach)", t.name),
    ))
}

/// Out of reach of every gun she'd bring up, and not being closed in on: the route goes on.
fn out_of_reach(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    s.target
        .as_ref()
        .is_some_and(|t| !c.reachable(obs, t))
        .then(|| Act::new(Move::OutOfReach, None, "out of reach: going on".into()))
}

/// The only one in sight, near, and no shot at it from here: a step to where there is one. Not
/// on a floor that hurts: the step keeps her on it, and the shot can be taken on the way off.
fn stepping_for_shot(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    if c.on_hurting_floor(obs) {
        return None;
    }
    let pos = s.pos;
    let t = s.target.as_ref().filter(|t| {
        c.visible.len() == 1
            && dist((t.x, t.y), pos) < 512.0
            && !c.can_hit(obs, t, None)
            && !c.left_with_the_lot(t.id)
            && !c
                .steer
                .no_step
                .get(&t.id)
                .is_some_and(|&(till, _)| obs.tic < till)
    })?;
    // Not for ever. The step gets her where there's a shot; with a shot the route has her legs
    // again and walks her back out of it before it's taken, and she's stepped for it again:
    // every few tics, no round fired, till the clock ran out (Doom II MAP14, a shotgun guy
    // and an arachnotron across the east yard: eight runs of sixteen once she got that far).
    // Stepped for so `engage.close_give_up` without a break and it none the worse, no more
    // steps for it for `engage.given_up_tics`: the route goes on, shooting on the way when a
    // shot comes. (That she could have hit it from where she stepped to doesn't set the clock
    // back, as it does for standing with no shot: only its being hurt does.)
    if let ShotStep::Leave(cooldown) =
        c.patience
            .shot_step(t.id, t.health, obs.tic, &c.tune.engage, &c.steer.no_step)
    {
        // (left a while as one she can't get at, which the other moves go by: standing to it,
        // keeping at it out of sight; and not stepped for meanwhile, which is kept apart: one
        // given up on for another reason is stepped for as ever. Stepping passing over all
        // that are given up on lost 9 exits of 452: a demon left as out of reach wasn't stepped
        // for when it came for her.)
        c.steer.no_step.insert(t.id, cooldown);
        c.give_up(obs, t.id);
        return None;
    }
    let way = c.shot_way(obs, t)?;
    Some(Act::new(
        Move::SteppingForShot,
        Some(way),
        format!(
            "stepping for a shot at {}",
            s.target.as_ref().map_or("", |t| t.name)
        ),
    ))
}

/// Plasma up and autoaim taking it short of the target (into a ledge's lip with them down in a
/// pit, or the floor in front of them up on one): a step on to where it would get there, never
/// off the ledge. Not for rockets (see `plasma_spot`).
fn stepping_for_plasma(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    let t = s.target.as_ref().filter(|t| {
        obs.weapon == Some(6)
            && c.trigger.held_fire == Some(HeldFire::PlasmaBlocked)
            && !c
                .steer
                .no_step
                .get(&t.id)
                .is_some_and(|&(till, _)| obs.tic < till)
    });
    let Some(t) = t else {
        c.steer.plasma_to = None;
        return None;
    };
    // Not for ever, as a step for any other shot isn't (`stepping_for_shot`): stepped for so
    // `engage.close_give_up` and it none the worse, no more steps for it a while. (E4M9: a
    // Demon across a ledge's lip, stepped for and walked back from by turns for the hour.)
    if let ShotStep::Leave(cooldown) =
        c.patience
            .shot_step(t.id, t.health, obs.tic, &c.tune.engage, &c.steer.no_step)
    {
        c.steer.no_step.insert(t.id, cooldown);
        c.steer.plasma_to = None;
        c.give_up(obs, t.id);
        return None;
    }
    let way = c.plasma_step_way(obs, t)?;
    Some(Act::new(
        Move::SteppingForShot,
        Some(way),
        format!("stepping for a shot at {} (its way blocked)", t.name),
    ))
}

/// Fought where it stands, whatever else: a sniper she'd see off first (`takes_on`), or,
/// outmatched, a hitscan shooter she'd see off quick (`quick_hitscan`): kept clear of or walked
/// on past, its bullets reach her all the same.
fn fought_where_it_stands(c: &Combat, obs: &Observation, t: &Thing) -> bool {
    c.takes_on(obs, t.name) || (c.now.outmatched && c.quick_hitscan(obs, t.name))
}

/// Two bosses about, one with a gun: set on each other (`Combat::set_on`). To where the other's
/// between her and the gun, the trigger let go (a shot of hers turns them on her); the two at
/// each other, left to it: on along the route, the trigger let go still.
fn setting_on(c: &mut Combat, obs: &Observation, _s: &Situation) -> Option<Act> {
    let (gun, other, lure) = c.set_on(obs)?;
    let mut a = match lure {
        BossLure::DrawFire(way) => Act::new(
            Move::SettingOn,
            way,
            format!(
                "getting the {} between her and the {}",
                other.name, gun.name
            ),
        ),
        BossLure::LeaveToIt => Act::new(
            Move::LeavingToIt,
            None,
            format!(
                "leaving the {} and the {} to each other",
                gun.name, other.name
            ),
        ),
    };
    a.hold_fire = true;
    Some(a)
}

/// Outmatched by something awake within `engage.keep_clear` that she wouldn't fight where it
/// stands (`fought`): her distance kept, by the fight's steering. Still shooting, unless all the
/// ammo she has couldn't kill it.
///
/// Not on a floor that hurts unless it's in the route's way (as `standing`): her distance kept there is
/// more of the floor, and with the route going on whenever it's out of her guns' reach she went
/// to and fro between the two at that reach's edge till the floor had her. The route's way off
/// the floor is the way clear of it too: getting past, shooting as she goes.
fn outmatched_keep_clear(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    if c.on_hurting_floor(obs) && !s.target.as_ref().is_some_and(|t| c.in_her_way(obs, t)) {
        return None;
    }
    let pos = s.pos;
    let t = s.target.as_ref().filter(|t| {
        c.now.outmatched
            && !fought_where_it_stands(c, obs, t)
            && c.known.get(&t.id).is_some_and(|k| k.awake)
            && dist((t.x, t.y), pos) < c.tune.engage.keep_clear
            && !c.given_up_on(obs, t.id)
    })?;
    // Not for ever, of one that shoots and doesn't. In her sight `engage.clear_give_up` with
    // nothing thrown at her and nothing hurting her, it isn't going to (E3M7's cacodemons in
    // their windows: awake, in plain sight, not a ball in fifty minutes, and her out of ammo
    // keeping clear of them for the hour). Left a while, and the route goes on. One that only
    // claws isn't judged so: kept clear of, it never gets its attack in. Only with her fire held
    // (the ammo kept, below): shooting at it, the fight gets somewhere by itself, and one she has
    // put out of its own sight for a while throws nothing either.
    let attack = mon(t.name).attack;
    let keep_ammo = c.ammo_short_against(obs, t) && !c.in_her_way(obs, t);
    if keep_ammo
        && matches!(attack, Attack::Hitscan | Attack::Missile)
        && c.visible.iter().any(|v| v.id == t.id)
        && c.patience.quiet_shooter_expired(
            t.id,
            obs.tic,
            c.now.health,
            t.attack >= 0 || !s.missiles.is_empty(),
            c.tune.engage.clear_give_up,
        )
    {
        c.give_up(obs, t.id);
        return None;
    }
    let gun = c.preferred_gun(obs, t);
    let moving = c.steer(obs, Some(t), &gun);
    let mut a = Act::new(
        Move::KeepingClear,
        moving,
        format!("outmatched: keeping clear of {}", t.name),
    );
    // No ammo is spent on it when all she has couldn't kill it, unless it is in her way: every
    // round would be a round short for what she can kill.
    if keep_ammo {
        a.hold_fire = true;
        a.why = format!("outmatched: keeping clear of {} (ammo kept)", t.name);
        // A hitscanner's bullets reach her at any range, so with no shot to take she goes out of
        // its sight, not further off in it: unless the route's way on takes her out of it soon
        // anyway, or to where she's going, for what she can take of its fire on the way. Hiding
        // from one that holds its ground over the way on is never getting there (a spider
        // mastermind watching the only way to a switch): a run for it, as a player makes one.
        if attack == Attack::Hitscan && c.dash_past(obs, t) {
            a.moving = None;
            a.route_keeps_legs = true;
            a.why = format!("outmatched: making a run for it past {}", t.name);
            return Some(a);
        }
        if attack == Attack::Hitscan
            && let Some(way) = c.out_of_sight_of(obs, t)
        {
            a.moving = Some(way);
            a.kind = Move::HidingFromOutmatcher;
            a.why = format!("outmatched: out of {}'s sight (ammo kept)", t.name);
            return Some(a);
        }
    }
    // The route is walking her away from it already: on along the route, further each step.
    // The steering would hold her at a distance, still in its fire.
    if c.route_way
        .is_some_and(|way| norm(way - heading((t.x, t.y), pos)).abs() < 90.0)
    {
        a.moving = None;
        a.route_keeps_legs = true;
        a.why.push_str(": on along the route, away");
    }
    Some(a)
}

/// What outmatches her is under a crusher she knows is at work on it (`Combat::being_crushed`):
/// out of its sight (with nothing in sight she's held there till it's dead), her distance kept
/// if there's nowhere. Its sight is all there is to keep out of: the crusher does the rest, and
/// what she has to shoot is kept for what she can kill.
fn waiting_out_crusher(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    let t = s.target.as_ref()?;
    if c.being_crushed(obs)?.id != t.id {
        return None;
    }
    let moving = match c.out_of_sight_of(obs, t) {
        Some(way) => Some(way),
        None => {
            let gun = c.preferred_gun(obs, t);
            c.steer(obs, Some(t), &gun)
        }
    };
    let mut a = Act::new(
        Move::WaitingOutCrusher,
        moving,
        format!("waiting out the crusher on {}", t.name),
    );
    a.hold_fire = c.ammo_short_against(obs, t);
    Some(a)
}

/// Hemmed in: surrounded, bodies close round her and one across the way she's going. Out by
/// the widest gap between them she'd fit through, the nearest to her way: pushing on at a body
/// gets her nowhere while the rest close up.
fn through_gap(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    if !c.now.surrounded || c.now.invulnerable {
        return None;
    }
    let (way, count) = c.gap_in_crowd(obs, s.pos)?;
    Some(Act::new(
        Move::KeepingClear,
        Some(way),
        format!("hemmed in by {count}: out by a gap"),
    ))
}

/// Outmatched: shooting on the way, the route going on.
fn outmatched_get_past(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    (c.now.outmatched
        && !s
            .target
            .as_ref()
            .is_some_and(|t| fought_where_it_stands(c, obs, t)))
    .then(|| Act::new(Move::GettingPast, None, "getting past".into()))
}

/// Nearer the target than the gun she'd fight it with wants (`style::window`): back out to it.
fn keeping_off(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    // Nothing can hurt her: nothing to keep off from.
    if c.now.invulnerable {
        return None;
    }
    let pos = s.pos;
    let near = s.target.as_ref().filter(|t| {
        mon(t.name).attack != Attack::None
            && !c.left_with_the_lot(t.id)
            && !c
                .steer
                .no_keep
                .get(&t.id)
                .is_some_and(|&(till, _)| obs.tic < till)
            && dist((t.x, t.y), pos)
                < window(&c.preferred_gun(obs, t), t, c.tune.steer.near_by_gun).0
    })?;
    // Not for ever, as backing off and stepping aren't. The gun she'd fight it with wants
    // more room than there is: kept off from it, the route's legs taken every few tics, no
    // round fired, and whatever she was going for never got to. (Doom E3M2: nothing left
    // but ten rockets, a Spectre 150 to 270 off in a room too small to get a rocket's
    // distance from it, and it not coming for her; "keeping off" 590 times and each errand
    // given up as taking too long, from 546 s to the hour.) Kept off from so
    // `engage.close_give_up` without a break and it none the worse, left a while, twice as
    // long each time: the route goes on, shooting on the way when a shot comes.
    if let Some(left) = c.patience.movement_cooldown(
        Effort::KeptOff,
        near.id,
        obs.tic,
        Some(near.health),
        &c.tune.engage,
        c.steer.no_keep.get(&near.id),
    ) {
        c.steer.no_keep.insert(near.id, left);
        c.give_up(obs, near.id);
        return None;
    }
    let gun = c.preferred_gun(obs, near);
    let way = c
        .steer(obs, Some(near), &gun)
        .or_else(|| c.keeping_off(obs, near, s.aim))?;
    Some(Act::new(
        Move::KeepingOff,
        Some(way),
        format!("keeping off from {}", near.name),
    ))
}

/// A step counts as towards something when it's within about 70 degrees of the way to it (the
/// cosine of the angle between them is over this).
const NEARER: f64 = 0.3;

/// The route waits and she fights from where she is: when the threat in sight is enough, or she
/// is low, or the target is one she'd fight where it stands (`fought`), or it is in her way, or
/// her route is about to take her onto ground she's never been on. She moves into the gun's
/// window ("closing in"), else across the line of fire.
///
/// Not on a floor that hurts unless the target is in her way: holding the route there costs a
/// hit every 32 tics, and the route's way off the floor is the fight's way too.
fn standing(c: &mut Combat, obs: &Observation, s: &Situation) -> Option<Act> {
    if c.on_hurting_floor(obs) && !c.blocking(obs, s.target.as_ref()) {
        return None;
    }
    // Nor for one that can't get at her and that she has no shot at: nothing comes of standing.
    if s.target
        .as_ref()
        .is_some_and(|t| c.cant_reach(obs, t) && !c.can_hit(obs, t, None))
    {
        return None;
    }
    let duel = s
        .target
        .as_ref()
        .is_some_and(|t| fought_where_it_stands(c, obs, t));
    // Her route is about to take her onto ground she's never been on, with something to shoot
    // from here: from here, then.
    let hold = c.tune.engage.hold_known
        && c.route_into_new(obs)
        && s.target.as_ref().is_some_and(|t| c.reachable(obs, t));
    let low = c.now.health < c.tune.engage.low_health;
    let others = c.now.threat >= c.tune.engage.stand_threat
        || duel
        || hold
        || c.blocking(obs, s.target.as_ref());
    c.decided("engage.low_health: standing", obs.tic, low, others);
    if !(others || low) {
        return None;
    }
    // Not for one she's had no shot at for a long while (`no_shot_long`), in front of her or
    // not: standing gets her no shot either way. Asked only once she'd stand: the clock is of
    // her standing for it with no shot, and one she was never held by isn't given up on by it
    // (given up is read elsewhere: what's fought out of sight, what the fist goes for).
    if s.target.as_ref().is_some_and(|t| c.no_shot_long(obs, t)) {
        return None;
    }
    let mut kind = Move::Standing;
    let mut why = "standing and fighting".to_string();
    let moving = if let Some(t) = &s.target {
        let gun = c.preferred_gun(obs, t);
        let d = dist((t.x, t.y), s.pos);
        let mut moving = c.steer(obs, Some(t), &gun);
        // Closed in on this long already without getting it where she wants it: left a while,
        // as `closing_out_of_reach` leaves it.
        let in_reach = c.in_reach(&gun, t, d);
        if !in_reach || d > window(&gun, t, c.tune.steer.near_by_gun).1 {
            if !c.still_closing(obs, t.id) {
                return None;
            }
            if !in_reach {
                let to = ((t.x - s.pos.0) / d.max(1.0), (t.y - s.pos.1) / d.max(1.0));
                let nearer =
                    |m: &Point| (m.0 * to.0 + m.1 * to.1) / m.0.hypot(m.1).max(1e-6) > NEARER;
                moving = moving
                    .filter(nearer)
                    .or_else(|| c.closing_in(obs, t, None).filter(nearer));
            } else {
                moving = moving.or_else(|| c.closing_in(obs, t, None));
            }
            // Out of reach with no safe step towards it: standing there she neither shoots nor
            // closes, so the route goes on, and a shot is taken on the way when there is one.
            if moving.is_none() && !in_reach {
                return None;
            }
            kind = Move::ClosingIn;
            why = format!("closing in on {}", t.name);
        }
        moving
    } else {
        c.strafe_dir(obs, s.aim)
    };
    Some(Act::new(kind, moving, why))
}

/// Nothing above applies: the route goes on and she shoots as she goes.
fn shooting_on_the_way(_c: &mut Combat, _obs: &Observation, _s: &Situation) -> Option<Act> {
    Some(Act::shooting_on_the_way())
}

// --- nothing in sight --------------------------------------------------------------------------

impl Combat {
    /// Nothing in sight, nothing flying at her: hidden from an arch-vile's fire (staying hidden
    /// comes first), an awake monster just out of sight fought where it was, else the fight's
    /// over.
    pub(super) fn no_target(
        &mut self,
        obs: &Observation,
        busy: bool,
        errand: &str,
    ) -> Option<Decision> {
        // Out from under a crusher at work when there is no fight and no route under way:
        // between objectives nothing else moves her. A route under way is left alone: it has
        // its own crusher rules, and taking over from it turns a timed crossing back.
        if !busy && !self.route_under_way && self.under_crusher(obs) {
            let gun = self.gun(obs);
            let moving = self.steer(obs, None, &gun);
            let why = "out from under a crusher".to_string();
            self.announce(obs, &why);
            return Some(Decision::without_shot(Move::OffCrusher, None, moving, why));
        }
        if !busy && errand.is_empty() {
            if let Some((name, way)) = self.vile_fire(obs) {
                let why = format!("out of the {name}'s sight");
                self.announce(obs, &why);
                let aim = self.vile_face().map(|v| heading(obs.pos(), v));
                return Some(Decision {
                    urgent: true,
                    ..Decision::without_shot(Move::OutOfVileSight, aim, way, why)
                });
            }
            if let Some((_, way)) = self.duck(obs) {
                // Out of its sight now: held there till its fire is broken off.
                let why = "ducked: waiting out its fire".to_string();
                self.announce(obs, &why);
                return Some(Decision::without_shot(Move::Ducked, None, way, why));
            }
            // Out of its sight, with a crusher at work on what outmatches her: held there till it's
            // dead, not off about her business into its sight again.
            if let Some(t) = self.being_crushed(obs) {
                let why = format!("waiting out the crusher on {}", t.name);
                self.announce(obs, &why);
                return Some(Decision::without_shot(
                    Move::WaitingOutCrusher,
                    None,
                    None,
                    why,
                ));
            }
            // Hit from where she isn't looking: she turns to that before going after a monster
            // she has lost sight of.
            if let Some(way) = self.look(obs, true) {
                return Some(Decision::looking(way));
            }
            if let Some(d) = self.lost_sight(obs) {
                return Some(d);
            }
        }
        // Nothing to fight that she can see: she turns to what she heard, was hit from or
        // bumped into, or takes a look about as she walks.
        self.glance(obs);
        if let Some(way) = self.look(obs, false) {
            return Some(Decision::looking(way));
        }
        if !self.announced.is_empty() {
            self.log.push(format!(
                "tic {}: fight over ({} kills; {:.0} rounds spent, {:.0} damage done)",
                obs.tic, self.kills, self.spent, self.dealt
            ));
            (self.spent, self.dealt) = (0.0, 0.0);
        }
        self.announced.clear();
        self.target = None;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        tactical::tuning::Tuning,
        test_support::{observed_room, Wall},
    };
    use std::rc::Rc;

    fn lone_monster(obs: &Observation, name: &'static str, dx: f64, z: f64) -> Situation<'static> {
        let target = Thing {
            id: 42,
            name,
            category: "Monster",
            x: obs.x + dx,
            y: obs.y,
            z,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            health: mon(name).health,
            angle: 180.0,
            owner: -1,
            state: 0,
            after_her: true,
            attack: -1,
        };
        Situation {
            pos: obs.pos(),
            busy: false,
            errand: "",
            missiles: vec![],
            target: Some(target),
            aim: Some(0.0),
            close: vec![],
            barrel_away: None,
            barrel_lit: None,
            vile: None,
            duck: None,
        }
    }

    #[test]
    fn a_hit_can_take_the_aim_of_a_committed_rocket_and_hold_its_shot() {
        let (nav, obs) = observed_room([Wall::PLAIN; 4]);
        let mut c = Combat::new(nav, Rc::default());
        let mut s = lone_monster(&obs, "DoomImp", 96.0, 0.0);
        c.now.invulnerable = true;
        c.trigger.last_shot = Some((5, obs.tic - 1));
        c.trigger.rocket_facing = Some(25.0);
        let mut act = Act::shooting_on_the_way();
        c.apply_aim_overrides(&obs, &s, &mut act);
        assert_eq!(act.aim, Some(25.0));
        assert!(!act.hold_fire);
        c.alerted(&obs, vec![90.0], true, "a hit");
        c.apply_aim_overrides(&obs, &s, &mut act);
        assert_eq!(act.aim, Some(90.0));
        assert!(act.hold_fire);
        assert!(!c.approve_fire(&s, &act, true).0);
        s.vile = Some(("Archvile", None));
        let mut escape = Act::shooting_on_the_way();
        c.apply_aim_overrides(&obs, &s, &mut escape);
        assert!(escape.aim.is_none() && !escape.hold_fire);
    }

    #[test]
    fn a_route_shot_under_a_fire_hold_still_obeys_release_and_teammate_checks() {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        let mut c = Combat::new(nav, Rc::default());
        c.ordered_hold_fire = true;
        c.baiting = true;
        let s = lone_monster(&obs, "DoomImp", 180.0, 0.0);
        let (fire, why) = c.approve_fire(&s, &Act::shooting_on_the_way(), true);
        assert_eq!((fire, why), (false, Some(HeldFire::Ordered)));
        let mut d = Decision::without_shot(Move::ShootingOnTheWay, None, None, String::new());
        d.held_fire = why;
        let route = crate::domain::Controls {
            attack: true,
            ..Default::default()
        };
        for slot in [5, 7] {
            obs.weapon = Some(slot);
            obs.ammo = Some(vec![(slot, 100)]);
            c.trigger.held = false;
            for expected in [true, false, true] {
                let out = c.compose(&obs, &d, Some(&route), false, false);
                assert_eq!((out.controls.attack, c.trigger.held), (expected, expected));
                assert_eq!(out.choice.held_fire, if expected { None } else { why });
                obs.tic += 1;
            }
            c.trigger.held = false;
            obs.mates.push(crate::domain::Mate {
                index: 1,
                x: obs.x + 32.0,
                y: obs.y,
                z: 0.0,
                angle: 0.0,
                vx: 0.0,
                vy: 0.0,
                alive: true,
            });
            let blocked = c.compose(&obs, &d, Some(&route), false, false);
            assert_eq!(blocked.choice.held_fire, Some(HeldFire::Teammate));
            assert!(!blocked.controls.attack && !c.trigger.held);
            obs.mates.clear();
            obs.tic += 1;
            assert!(
                c.compose(&obs, &d, Some(&route), false, false)
                    .controls
                    .attack
            );
        }
    }

    fn outmatched_cacodemon() -> (Combat, Observation, Situation<'static>) {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        obs.ammo = Some(vec![(2, 1)]);
        let mut s = lone_monster(&obs, "Cacodemon", 192.0, 0.0);
        let t = s.target.as_mut().unwrap();
        t.vx = 4.0;
        obs.things = Some(vec![t.clone()]);
        let mut tune = Tuning::default();
        tune.engage.clear_give_up = 2;
        tune.engage.given_up_tics = 35;
        let mut c = Combat::new(nav, Rc::new(tune));
        c.observe(&obs);
        assert!(c.now.outmatched && c.known[&42].awake);
        (c, obs, s)
    }

    #[test]
    fn backing_off_uses_one_cooldown_for_the_unarmed_group() {
        for armed in [false, true] {
            let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
            obs.ammo = Some(vec![(2, if armed { 50 } else { 0 })]);
            let mut tune = Tuning::default();
            tune.engage.close_give_up = 1;
            tune.engage.given_up_tics = 35;
            let mut c = Combat::new(nav, Rc::new(tune));
            c.now.health = 10.0;
            let mut s = lone_monster(&obs, "Demon", 56.0, 0.0);
            s.close = vec![s.target.clone().unwrap()];
            assert_eq!(c.armed(&obs), armed);
            assert!(backing_off(&mut c, &obs, &s).is_some());
            obs.tic += 1;
            if !armed {
                s.close[0].id += 1;
            }
            assert!(backing_off(&mut c, &obs, &s).is_some());
            obs.tic += 1;
            assert!(backing_off(&mut c, &obs, &s).is_none());
            let who = if armed { 42 } else { -1 };
            assert_eq!(c.steer.no_back.get(&who), Some(&(obs.tic + 35, 1)));
            assert_eq!(c.given_up_on(&obs, s.close[0].id), armed);
            obs.tic += 34;
            assert!(backing_off(&mut c, &obs, &s).is_none());
            obs.tic += 1;
            assert!(backing_off(&mut c, &obs, &s).is_some());
        }
    }

    #[test]
    fn standing_steers_before_passing_on_a_stalled_close() {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        let mut tune = Tuning::default();
        tune.engage.range = 80.0;
        tune.engage.close_stall = 0;
        let mut c = Combat::new(nav, Rc::new(tune));
        let s = lone_monster(&obs, "Cacodemon", 160.0, 0.0);
        c.now.health = 1.0;
        assert!(c.can_hit(&obs, s.target.as_ref().unwrap(), None));
        let _ = standing(&mut c, &obs, &s);
        assert!(!c.given_up_on(&obs, 42));
        obs.tic += 1;
        assert!(standing(&mut c, &obs, &s).is_none());
        assert!(c.given_up_on(&obs, 42));
        assert_eq!(c.steer.tic, obs.tic);
        obs.tic += 1;
        assert!(standing(&mut c, &obs, &s).is_none());
        assert_eq!(c.steer.tic, obs.tic - 1);
    }

    #[test]
    fn melee_distinguishes_stalled_approach_from_no_damage() {
        for approach in [false, true] {
            let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
            obs.weapon = Some(1);
            obs.weapons = Some(vec![1]);
            obs.berserk = Some(true);
            let mut tune = Tuning::default();
            tune.engage.close_give_up = if approach { 35 } else { 1 };
            tune.engage.melee_stall = 1;
            let mut c = Combat::new(nav, Rc::new(tune));
            let s = lone_monster(&obs, "Demon", if approach { 144.0 } else { 20.0 }, 0.0);
            let expected = if approach {
                Move::MeleeClosing
            } else {
                Move::MeleeAt
            };
            assert_eq!(melee(&mut c, &obs, &s).unwrap().kind, expected);
            obs.tic += 1;
            assert_eq!(melee(&mut c, &obs, &s).unwrap().kind, expected);
            obs.tic += 1;
            assert!(melee(&mut c, &obs, &s).is_none());
            assert_eq!(c.fist_stalled.contains_key(&42), approach);
            assert!(c.given_up_on(&obs, 42));
        }
    }

    #[test]
    fn flinch_lasts_through_its_deadline() {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        let mut c = Combat::new(nav, Rc::new(Tuning::default()));
        let s = lone_monster(&obs, "Demon", 80.0, 0.0);
        c.senses.flinch = Some((obs.tic, (1.0, 0.0)));
        assert_eq!(
            flinching(&mut c, &obs, &s).unwrap().moving,
            Some((1.0, 0.0))
        );
        assert!(c.senses.flinch.is_some());
        obs.tic += 1;
        assert!(flinching(&mut c, &obs, &s).is_none());
        assert!(c.senses.flinch.is_none());
    }

    #[test]
    fn crusher_wait_updates_before_the_target_match_and_remembers_expiry() {
        let (mut c, mut obs, mut s) = outmatched_cacodemon();
        let t = s.target.clone().unwrap();
        c.last_seen.insert(t.id, t.clone());
        c.movers
            .crushers
            .insert(0, crate::specials::crusher_kind(25).unwrap());
        c.movers.ceiling_down = vec![obs.tic];
        let since = obs.tic;
        s.target.as_mut().unwrap().id += 1;
        assert!(waiting_out_crusher(&mut c, &obs, &s).is_none());
        assert_eq!(c.crush_wait, Some((t.id, since)));
        s.target = Some(t.clone());
        assert_eq!(
            waiting_out_crusher(&mut c, &obs, &s).unwrap().kind,
            Move::WaitingOutCrusher
        );
        obs.tic += c.tune.engage.crush_hold;
        c.movers.ceiling_down[0] = obs.tic;
        assert!(waiting_out_crusher(&mut c, &obs, &s).is_none());
        assert_eq!(c.crush_wait, Some((t.id, since)));
        c.dead.insert(t.id);
        assert!(waiting_out_crusher(&mut c, &obs, &s).is_none());
        assert!(c.crush_wait.is_none());
    }

    #[test]
    fn barred_dodge_keeps_the_failed_shelter_probe_and_direction() {
        let (nav, obs) = observed_room([Wall::PLAIN; 4]);
        let mut c = Combat::new(nav, Rc::new(Tuning::default()));
        let mut s = lone_monster(&obs, "Demon", 96.0, 24.0);
        let mut tracer = s.target.take().unwrap();
        tracer.name = "RevenantTracer";
        tracer.category = "Projectile";
        tracer.vx = -10.0;
        c.dodge
            .homing_since
            .insert(tracer.id, obs.tic - c.tune.hide.shake_after);
        s.missiles.push(tracer);
        c.barred.push(Move::Dodging);
        assert_ne!(engage(&mut c, &obs, &s).kind, Move::Dodging);
        assert_eq!(c.dodge.shake_spot, Some((42, None)));
        assert!(c.dodge.way.is_some());
        c.barred.clear();
        let act = engage(&mut c, &obs, &s);
        assert_eq!(act.kind, Move::Dodging);
        assert_eq!(act.moving, c.dodge.way);
    }

    #[test]
    fn unhurt_approach_times_out_without_giving_up_the_target() {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        obs.ammo = Some(vec![(2, 50)]);
        let mut tune = Tuning::default();
        tune.engage.melee_stall = 1;
        tune.engage.unhurt_close = 32.0;
        let mut c = Combat::new(nav, Rc::new(tune));
        c.now.invulnerable = true;
        let s = lone_monster(&obs, "Demon", 144.0, 0.0);
        for expected in [true, true, false, true] {
            assert_eq!(unhurt_at_it(&mut c, &obs, &s).is_some(), expected);
            assert!(!c.patience.given_up(42, obs.tic));
            obs.tic += 1;
        }
    }

    #[test]
    fn boss_lure_distinguishes_holding_position_from_leaving_a_fight() {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        obs.x = 486.0;
        obs.angle = 180.0;
        let s = lone_monster(&obs, "SpiderMastermind", -256.0, 0.0);
        let mut gun = s.target.clone().unwrap();
        gun.vx = 1.0;
        let mut other = gun.clone();
        other.id += 1;
        other.name = "Cyberdemon";
        other.x = 55.0;
        obs.things = Some(vec![gun, other]);
        let mut c = Combat::new(nav, Rc::new(Tuning::default()));
        c.observe(&obs);
        let at_spot = setting_on(&mut c, &obs, &s).unwrap();
        assert_eq!(at_spot.kind, Move::SettingOn);
        assert!(at_spot.hold_fire && at_spot.moving.is_none());

        obs.tic += 1;
        obs.x -= 40.0;
        let to_spot = setting_on(&mut c, &obs, &s).unwrap();
        assert_eq!(to_spot.kind, Move::SettingOn);
        assert!(to_spot.hold_fire && to_spot.moving.is_some());

        for boss in &mut c.now.about {
            boss.after_her = false;
        }
        let distracted = setting_on(&mut c, &obs, &s).unwrap();
        assert_eq!(distracted.kind, Move::LeavingToIt);
        assert!(distracted.hold_fire && distracted.moving.is_none());

        c.now.about.pop();
        assert!(setting_on(&mut c, &obs, &s).is_none());
    }

    #[test]
    fn barred_keep_clear_times_out_before_steering() {
        let (mut c, mut obs, s) = outmatched_cacodemon();
        c.barred = Move::ALL
            .into_iter()
            .filter(|m| *m != Move::ShootingOnTheWay)
            .collect();
        assert_eq!(engage(&mut c, &obs, &s).kind, Move::ShootingOnTheWay);

        // In the route's way, keep firing. This tic leaves the old quiet clock alone.
        obs.tic += 1;
        c.route_way = Some(0.0);
        let blocking = outmatched_keep_clear(&mut c, &obs, &s).unwrap();
        assert!(!blocking.hold_fire && !blocking.route_keeps_legs);

        obs.tic += 1;
        c.route_way = Some(180.0);
        let away = outmatched_keep_clear(&mut c, &obs, &s).unwrap();
        assert_eq!(away.kind, Move::KeepingClear);
        assert!(away.hold_fire && away.route_keeps_legs);
        assert_eq!(away.moving, None);
        assert_eq!(c.steer.tic, obs.tic);

        obs.tic += 1;
        assert!(outmatched_keep_clear(&mut c, &obs, &s).is_none());
        assert_eq!(c.steer.tic, obs.tic - 1);
        assert!(c.patience.given_up(42, obs.tic + 34));
        obs.tic += 35;
        assert!(outmatched_keep_clear(&mut c, &obs, &s).is_some());
    }

    #[test]
    fn keep_clear_restarts_the_quiet_clock_for_attacks_missiles_and_damage() {
        let (mut c, mut obs, mut s) = outmatched_cacodemon();
        let start = obs.tic;
        for offset in 0..=12 {
            obs.tic = start + offset;
            s.target.as_mut().unwrap().attack = if offset == 3 { 0 } else { -1 };
            if offset == 7 {
                let mut ball = s.target.clone().unwrap();
                ball.name = "CacodemonBall";
                ball.category = "Projectile";
                s.missiles.push(ball);
            } else {
                s.missiles.clear();
            }
            if offset == 10 {
                obs.health = Some(90.0);
                c.observe(&obs);
            }
            assert!(
                outmatched_keep_clear(&mut c, &obs, &s).is_some(),
                "tic {offset}"
            );
        }
        obs.tic += 1;
        assert!(outmatched_keep_clear(&mut c, &obs, &s).is_none());
        assert!(c.given_up_on(&obs, 42));
    }

    #[test]
    fn barred_shot_step_still_spends_patience_and_expiry_passes() {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        let mut tune = Tuning::default();
        tune.engage.close_give_up = 1;
        tune.engage.given_up_tics = 35;
        let mut c = Combat::new(nav, Rc::new(tune));
        assert!(c.decide(&obs, false, "").is_none());
        // A lost soul directly overhead is above autoaim. Backing away gives a shot.
        let s = lone_monster(&obs, "LostSoul", 12.0, 72.0);
        let t = s.target.as_ref().unwrap();
        c.visible.push(t.clone());
        assert!(!c.can_hit(&obs, t, None));
        // Make decline and dispatch visible independently of the preceding nodes' proposals.
        c.barred = Move::ALL
            .into_iter()
            .filter(|m| *m != Move::ShootingOnTheWay)
            .collect();
        assert_eq!(engage(&mut c, &obs, &s).kind, Move::ShootingOnTheWay);
        c.barred.retain(|m| *m != Move::SteppingForShot);
        obs.tic += 1;
        assert_eq!(engage(&mut c, &obs, &s).kind, Move::SteppingForShot);
        assert!(!c.steer.no_step.contains_key(&42));
        obs.tic += 1;
        assert_eq!(engage(&mut c, &obs, &s).kind, Move::ShootingOnTheWay);
        assert_eq!(c.steer.no_step.get(&42), Some(&(obs.tic + 35, 1)));
        assert!(c.patience.given_up(42, obs.tic));
        obs.tic += 1;
        assert_eq!(engage(&mut c, &obs, &s).kind, Move::ShootingOnTheWay);
        assert_eq!(c.steer.no_step.get(&42), Some(&(obs.tic + 34, 1)));
        assert!(!c.patience.given_up(42, obs.tic + 34));
    }

    #[test]
    fn barred_plasma_step_keeps_its_spot_and_spends_the_shared_shot_clock() {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        obs.weapon = Some(6);
        obs.weapons = Some(vec![1, 2, 6]);
        obs.ammo = Some(vec![(2, 50), (6, 40)]);
        let mut tune = Tuning::default();
        tune.engage.close_give_up = 1;
        tune.engage.given_up_tics = 35;
        let mut c = Combat::new(nav, Rc::new(tune));
        let mut s = lone_monster(&obs, "LostSoul", 112.0, 0.0);
        c.visible.push(s.target.clone().unwrap());
        c.trigger.held_fire = Some(HeldFire::PlasmaBlocked);
        c.steer.no_step.insert(42, (obs.tic - 1, 1));
        c.barred = Move::ALL
            .into_iter()
            .filter(|m| *m != Move::ShootingOnTheWay)
            .collect();
        assert_eq!(engage(&mut c, &obs, &s).kind, Move::ShootingOnTheWay);
        let spot = (42, (obs.x + 16.0, obs.y));
        assert_eq!(c.steer.plasma_to, Some(spot));

        // A fresh search from one unit further on would choose a different spot.
        obs.tic += 1;
        obs.x += 1.0;
        s.pos = obs.pos();
        c.barred.retain(|m| *m != Move::SteppingForShot);
        let step = engage(&mut c, &obs, &s);
        assert_eq!(step.kind, Move::SteppingForShot);
        assert_eq!(step.moving, Some((1.0, 0.0)));
        assert_eq!(c.steer.plasma_to, Some(spot));

        obs.tic += 1;
        assert_eq!(engage(&mut c, &obs, &s).kind, Move::ShootingOnTheWay);
        assert!(c.steer.plasma_to.is_none());
        let until = obs.tic + 70;
        assert_eq!(c.steer.no_step.get(&42), Some(&(until, 2)));
        assert!(c.patience.given_up(42, obs.tic + 34));
        assert!(!c.patience.given_up(42, obs.tic + 35));

        obs.tic = until - 1;
        assert!(stepping_for_plasma(&mut c, &obs, &s).is_none());
        obs.tic = until;
        assert!(stepping_for_plasma(&mut c, &obs, &s).is_some());

        // Switching to a pistol still spends the effort just started by the plasma step.
        obs.tic += 2;
        obs.weapon = Some(2);
        let overhead = lone_monster(&obs, "LostSoul", 12.0, 72.0);
        c.visible = vec![overhead.target.clone().unwrap()];
        assert!(stepping_for_shot(&mut c, &obs, &overhead).is_none());
        assert_eq!(c.steer.no_step.get(&42), Some(&(obs.tic + 140, 3)));
    }

    #[test]
    fn plasma_spot_survives_a_failed_search_but_clears_when_ineligible() {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        let mut c = Combat::new(nav, Rc::new(Tuning::default()));
        obs.weapon = Some(6);
        c.trigger.held_fire = Some(HeldFire::PlasmaBlocked);
        let mut s = lone_monster(&obs, "LostSoul", 1024.0, 0.0); // Beyond the wall of the room.
        let old_spot = (41, (obs.x, obs.y + 32.0));
        c.steer.plasma_to = Some(old_spot);
        assert!(stepping_for_plasma(&mut c, &obs, &s).is_none());
        assert_eq!(c.steer.plasma_to, Some(old_spot));
        s.target = None;
        assert!(stepping_for_plasma(&mut c, &obs, &s).is_none());
        assert!(c.steer.plasma_to.is_none());
    }
}
