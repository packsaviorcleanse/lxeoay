// 📡 free trading signals — daily picks: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Playing a level on what Evil knows: the objectives open to her now, and an explorer that
//! picks one, plans a way there through the known map, and follows it.
//!
//! Objectives: the exit, once she has seen it and can get to it; keys she has seen; switches
//! and doors she has seen and not tried (what they do is learned by trying); the edge of the
//! known map (places she can get to next to ones she hasn't seen); and, with nothing else,
//! walls that might hide something.

mod cut_off;
mod ending;
mod execution;
mod objectives;
mod positions;
mod routing;
mod selection;
mod world;

mod viewpoints;

use super::model::{Heard, Knowledge, Note};
use crate::domain::{Controls, Observation};
use crate::geom::{dist, Point};
use crate::motor::follower::RouteFollower;
use crate::navigator::{Navigator, States, TriggerLine, View};
use crate::specials::{classify_line, Key, Keys, Lock};
use crate::walkthrough::Step;
pub use ending::Why;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// the most plan steps a route is searched for in
const PLAN_EXPANSIONS: usize = 20000;

/// an objective not done by then is dropped for a while...
const GIVE_UP_TICS: i64 = 20 * 35;

/// a route failing stuck in the same poly this often: not through there again
pub const STUCK_TIMES: i32 = 2;

/// a run-jump missed this often isn't tried again; missed once, only when there's nothing else
pub const JUMP_MISSES: i32 = 2;
/// A run-jump she was hit out of is left out of her plans this long (tics).
const JUMP_KNOCKED_TICS: i64 = 30 * 35;

/// with nothing to do, look for something again this often
/// what she needs counts as this much of its way (`Objective::nearer`)
const NEEDED_NEARER: f64 = 0.25;

const IDLE_RETRY: i64 = 35;

/// a turn on the spot, at the edge of the known map
const LOOK_TICS: i64 = 35;

/// how far from a pickup spot she may stop (the follower's PICKUP_REACHED)
const ARRIVE_SLACK: f64 = 6.0;
/// degrees a tic, turning to look at something
const TURN_RATE: f64 = 20.0;

/// an objective to be had only while something she set off is open
const WHILE_OPEN: &str = " (while it's open)";

/// an objective mustn't leave less than this share reachable
const KEEP_REACH: f64 = 0.75;

/// Which set of objectives the explorer ranks in this pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchPass {
    Safe,
    Risky,
}

impl From<bool> for SearchPass {
    fn from(risky: bool) -> Self {
        if risky {
            Self::Risky
        } else {
            Self::Safe
        }
    }
}

impl SearchPass {
    pub(crate) fn risky(self) -> bool {
        self == Self::Risky
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Exit,
    Key,
    Switch,
    Door,
    Frontier,
    Room,
    Visit,
    Noise,
    Teleporter,
    Recheck,
    Item,
    Hunt,
    Wall,
    /// a sector she found a secret in, another life: back into it
    Secret,
    /// a barrel she's seen: shot from out of its chain's blasts, before a shot (hers or a
    /// monster's) sets it off by her
    Barrel,
}

impl Kind {
    /// how much nearer an objective of each kind counts as (keys, switches first; looking again
    /// last)
    fn weight(self) -> f64 {
        match self {
            Kind::Exit => 0.5,
            Kind::Key | Kind::Item | Kind::Secret => 0.6,
            Kind::Switch | Kind::Door => 0.8,
            Kind::Frontier | Kind::Wall => 1.0,
            Kind::Room => 1.1,
            Kind::Visit => 2.0,
            Kind::Noise => 0.7,
            Kind::Teleporter => 1.2,
            Kind::Recheck => 3.0,
            Kind::Hunt => 1.5,
            Kind::Barrel => 0.7,
        }
    }
}

/// "to the NE" and so on.
fn compass(bearing: f64) -> &'static str {
    const NAMES: [&str; 8] = [
        "to the E",
        "to the NE",
        "to the N",
        "to the NW",
        "to the W",
        "to the SW",
        "to the S",
        "to the SE",
    ];
    NAMES[((bearing / 45.0).round_ties_even() as i64).rem_euclid(8) as usize]
}

/// Something to go and do.
#[derive(Clone, Debug)]
pub struct Objective {
    pub kind: Kind,
    pub goal: Point,
    pub label: String,
    pub trigger: Option<TriggerLine>,
    pub key: Option<Key>,
    /// frontier: the unseen polys it looks into (rooms: lines; rechecks: sectors; noises: tics)
    pub reveals: BTreeSet<i64>,
    /// noise: the sound
    pub heard: Option<Heard>,
    /// room, wall: the wall to face once there
    pub look_at: Option<Point>,
    /// wall: the line to press use on, and how suspicious it is
    pub wall: Option<usize>,
    pub suspicion: f64,
    /// a wall tried in a round of them (nothing else to do), not one by the way: gone right up
    /// to if it stands out
    pub round: bool,
    /// nothing safer left: one-way drops, nukage are all right
    pub risky: bool,
    /// something she needs badly: with the doors a key opens, not after them (a megaarmor in
    /// the room the key was in isn't left for a door across the level)
    pub needed: bool,
    /// teleporter: all the lines of its pad (one objective)
    pub pad: BTreeSet<usize>,
    /// item, hunt: the thing's id (the engine's)
    pub thing: Option<i32>,
    /// noise: just after she set something off; go now
    pub urgent: bool,
    /// urgent only by a route no longer than this (further: in its turn)
    pub worth: Option<f64>,
    /// it would cut her off from where other objectives are, as far as she knows: those first
    pub later: bool,
    /// going on to another level: something she'd take with her (health, armor, ammo she'd
    /// start the next one short of), had before the exit (`RankingHooks::stocking`)
    pub stock: bool,
    /// and wanted only for that: not one of her choices otherwise, only weighed when the exit's
    /// what she'd do next
    pub stock_only: bool,
}

/// An objective's identity, for dropping it a while.
pub type Ident = (
    Kind,
    Option<i64>,
    BTreeSet<usize>,
    Option<Key>,
    BTreeSet<i64>,
    bool,
    Option<i32>,
);

impl Objective {
    pub fn new(kind: Kind, goal: Point, label: impl Into<String>) -> Objective {
        Objective {
            kind,
            goal,
            label: label.into(),
            trigger: None,
            key: None,
            reveals: BTreeSet::new(),
            heard: None,
            look_at: None,
            wall: None,
            risky: false,
            needed: false,
            pad: BTreeSet::new(),
            thing: None,
            urgent: false,
            worth: None,
            later: false,
            suspicion: 0.0,
            round: false,
            stock: false,
            stock_only: false,
        }
    }

    pub fn ident(&self) -> Ident {
        // A wall is itself by its line: a wall given up on for want of a way there doesn't take
        // every other wall with it.
        let line = if self.pad.is_empty() {
            self.trigger
                .as_ref()
                .map(|t| t.line)
                .or(self.wall.map(|w| w as i64))
        } else {
            None
        };
        (
            self.kind,
            line,
            self.pad.clone(),
            self.key,
            self.reveals.clone(),
            self.risky,
            self.thing,
        )
    }

    /// Taken up before anything nearer of a lower one: the exit, then the doors and switches a
    /// key she has opens (what the key was got for), and what can't wait; last, what would cut
    /// her off from other things to do.
    ///
    /// And new ground before going back over old: somewhere she hasn't seen into, though the
    /// way there shuts behind her, comes before a walk across floor she's seen, a wall to
    /// try, another look, a hunt. (Doom II MAP19: a switch opens two doors that shut again;
    /// through one, a line underfoot opens the way to the yellow skull. What's through it
    /// was left till nothing else at all was, seventeen minutes of walls and second looks
    /// after the switch was first pressed.)
    pub fn priority(&self) -> i32 {
        if self.kind == Kind::Exit {
            return 0;
        }
        if self.later && !self.urgent {
            // (first what it would cut her off from; but not what's to be had only now)
            return if self.kind == Kind::Frontier { 3 } else { 4 };
        }
        if matches!(self.kind, Kind::Door | Kind::Switch)
            && self
                .trigger
                .as_ref()
                .is_some_and(|t| t.info.lock != Lock::None)
        {
            return 1;
        }
        if self.urgent || self.needed {
            return 1;
        }
        2
    }

    /// Where it comes in what she takes up next: the exit (0), then everything by how far
    /// it is by her way and how much she needs it (`nearer`), then what would cut her off
    /// from other things to do (3, 4).
    ///
    /// Going anywhere is risk, so what she needs doesn't come first whatever the walk: it
    /// counts as that much nearer, and the walk still tells. (Doom II MAP14: the red skull 55
    /// off beside the plasma rifle she'd just picked up, passed over for a cell pack 519 off
    /// that she "needed", when what she needed came before everything else; that walk took
    /// her across the level, and she had the key six and a half minutes later. The
    /// maintainer watching.)
    pub fn tier(&self) -> i32 {
        match self.priority() {
            1 => 2,
            p => p,
        }
    }

    /// How much nearer than its way it counts for being needed: what can't wait, what she's
    /// short of, a door or a switch a key she has opens, a key.
    pub fn nearer(&self) -> f64 {
        if self.priority() == 1 || self.kind == Kind::Key {
            NEEDED_NEARER
        } else {
            1.0
        }
    }
}

/// Other things to do, from elsewhere (the fight: what to pick up, monsters to hunt down; the
/// 100% runs: items, secrets).
pub trait RankingHooks {
    /// offered with the rest
    fn wanted(
        &mut self,
        _x: &Explorer,
        _obs: &Observation,
        _reach: &BTreeSet<usize>,
        _pos: Point,
    ) -> Vec<Objective> {
        Vec::new()
    }
    /// only once there's nothing else
    fn last_resort(
        &mut self,
        _x: &Explorer,
        _obs: &Observation,
        _reach: &BTreeSet<usize>,
        _pos: Point,
    ) -> Vec<Objective> {
        Vec::new()
    }
    /// too dangerous to go for unless nothing else
    fn dangerous(&mut self, _obs: &Observation, _obj: &Objective) -> bool {
        false
    }
    /// worth going for even where she knows no way back from (as the exit, a key)
    fn worth_cut_off(&mut self, _obs: &Observation, _obj: &Objective) -> bool {
        false
    }
    /// how much further than it is it counts as (1: as far as it is)
    fn weigh(&mut self, _obs: &Observation, _obj: &Objective) -> f64 {
        1.0
    }
    /// has she nothing to shoot with (no gun with a round in it, no fists that would do)?
    fn unarmed(&self, _obs: &Observation) -> bool {
        false
    }
    /// Going on to another level after this one: what she'd take with her had before the exit,
    /// all of it she can get to (`Objective::stock`).
    fn stocking(&self) -> bool {
        false
    }
}

/// Events during an active objective and restart requests before an exit.
pub trait ExecutionHooks {
    /// she's where a hunt took her, and what it was after is neither there nor dead
    fn hunted_in_vain(&mut self, _obj: &Objective) {}
    /// it's no longer there to be done
    fn gone(&mut self, _obs: &Observation, _obj: &Objective) -> bool {
        false
    }
    /// something better to do turned up: choose again
    fn interrupt(&mut self, _x: &Explorer, _obs: &Observation, _obj: &Objective) -> bool {
        false
    }
    /// Request a restart before releasing a held exit.
    fn before_exit(&mut self, _x: &Explorer, _obs: &Observation) -> bool {
        false
    }
}

/// Running the explorer needs both ranking and execution hooks from the same player.
pub trait Hooks: RankingHooks + ExecutionHooks {}
impl<T: RankingHooks + ExecutionHooks> Hooks for T {}

/// No hooks: plain exploring.
pub struct NoHooks;

impl RankingHooks for NoHooks {}
impl ExecutionHooks for NoHooks {}

/// Which tier of last resorts objectives are offered from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Suspecting {
    No,
    Walls,
    EveryWall,
}

/// Points bucketed by a grid, for "is there one near here".
struct Spots(BTreeMap<(i64, i64), Vec<Point>>);

impl Spots {
    const CELL: f64 = 128.0;

    fn new(points: impl Iterator<Item = Point>) -> Spots {
        let mut cells: BTreeMap<(i64, i64), Vec<Point>> = BTreeMap::new();
        for p in points {
            cells
                .entry((
                    (p.0 / Self::CELL).floor() as i64,
                    (p.1 / Self::CELL).floor() as i64,
                ))
                .or_default()
                .push(p);
        }
        Spots(cells)
    }

    fn near(&self, q: Point, r: f64) -> bool {
        let (cx, cy) = (
            (q.0 / Self::CELL).floor() as i64,
            (q.1 / Self::CELL).floor() as i64,
        );
        let reach = (r / Self::CELL).floor() as i64 + 1;
        (-reach..=reach).any(|dx| {
            (-reach..=reach).any(|dy| {
                self.0
                    .get(&(cx + dx, cy + dy))
                    .is_some_and(|ps| ps.iter().any(|&p| dist(p, q) < r))
            })
        })
    }
}

/// How an objective she was given ended (directed play: reported to whoever gave it).
#[derive(Clone, Debug)]
pub struct Ended {
    pub label: String,
    /// done (got there, did it, or it came to nothing to do: seen on the way)
    pub ok: bool,
    pub why: String,
    /// the same plainly, for whoever's playing
    pub plain: String,
    /// a switch or door pressed with nothing seen to go off (pressed all the same)
    pub pressed: bool,
}

/// What an objective's ending means for what's next, besides its words for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndKind {
    Plain,
    /// pressed, and nothing seen to go off
    PressedNothing,
}

/// With nothing to do: one look all round (what's behind her may be something to do), then
/// looking about as someone waiting does, not spinning on the spot: round to one side by so
/// much, a pause, back to the other by so much, a pause, each as far, as fast and as long as
/// it happens to be. The same every time on a run's seed: its own numbers, begun from the
/// tic and the spot.
#[derive(Clone, Debug)]
struct IdleLook {
    /// the look all round's tics left
    round: i64,
    /// turning now: degrees left of it and degrees a tic (positive: to her right)
    turning: (f64, f64),
    /// ...or stood: tics left
    pause: i64,
    /// which way the next turn goes
    right: bool,
    seed: u64,
}

impl IdleLook {
    /// the look all round, a tic's turn and how many
    const ROUND: (f64, i64) = (10.0, 36);
    /// a turn's size (degrees), its pace (degrees a tic) and a pause's length (tics)
    const TURN: (f64, f64) = (25.0, 120.0);
    const PACE: (f64, f64) = (1.5, 6.0);
    const PAUSE: (f64, f64) = (12.0, 90.0);

    /// Waiting for an order: the looking about only, no look all round first (she's just
    /// done what she was told, and has seen where she is).
    fn waiting(obs: &Observation) -> IdleLook {
        IdleLook {
            round: 0,
            ..IdleLook::new(obs)
        }
    }

    fn new(obs: &Observation) -> IdleLook {
        let seed = (obs.tic as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ obs.x.to_bits().rotate_left(17)
            ^ obs.y.to_bits().rotate_left(41);
        IdleLook {
            round: Self::ROUND.1,
            turning: (0.0, 0.0),
            pause: 0,
            right: seed & 1 == 0,
            seed: seed | 1,
        }
    }

    /// A number in `range`, the next of hers (xorshift).
    fn pick(&mut self, range: (f64, f64)) -> f64 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        let unit = (self.seed >> 11) as f64 / (1u64 << 53) as f64;
        range.0 + (range.1 - range.0) * unit
    }

    /// This tic's turn (degrees, positive to her right).
    fn turn(&mut self) -> f64 {
        if self.round > 0 {
            self.round -= 1;
            return Self::ROUND.0;
        }
        if self.pause > 0 {
            self.pause -= 1;
            return 0.0;
        }
        if self.turning.0 <= 0.0 {
            // (the next turn: the other way, and a pause after it)
            let size = self.pick(Self::TURN);
            let pace = self.pick(Self::PACE);
            self.turning = (size, if self.right { pace } else { -pace });
            self.right = !self.right;
        }
        let step = self.turning.1.abs().min(self.turning.0);
        self.turning.0 -= step;
        if self.turning.0 <= 0.0 {
            self.pause = self.pick(Self::PAUSE) as i64;
        }
        step.copysign(self.turning.1)
    }
}

/// On instinct for whoever directs her: going back over what she's done (a walk across floor
/// she's seen, walls pressed for secrets, another look, a hunt, a spare pickup a way off), and
/// when (her `explore` setting).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GoingBack {
    /// once there's no new ground left ("normal")
    #[default]
    After,
    /// as it comes, in the run's own order ("methodical")
    AsItComes,
    /// never: new ground only ("speedy")
    Never,
}

/// On instinct for whoever directs her, what they'd have first (a goal of theirs, or what
/// they've said to prefer): which objectives come before the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    None,
    /// what's left alive
    Kills,
    /// walls to search
    Secrets,
    /// things to pick up
    Supplies,
    /// these things, of those to pick up (`Explorer::focus_things`: health, or ammo)
    Things,
    /// ground not yet seen
    Unexplored,
}

/// What a plan's signature can move with inside one tic (`plan_signature`): the tic, what she
/// can reach (how many polys, the first, the last), the jumps left out, and two last resorts.
type SignatureAt = (i64, usize, Option<usize>, Option<usize>, usize, bool, bool);

/// An errand a barrel stopped: what it was for, the barrel, and what she had to clear it with
/// then (`motor::follower::barrel_means`).
#[derive(Clone, Debug)]
struct BarrelBlock {
    kind: Kind,
    thing: Option<i32>,
    goal: Point,
    barrel: Point,
    means: [bool; 3],
}

impl BarrelBlock {
    /// Still so: the barrel there, and nothing she has to clear it with that she hadn't.
    fn stands(&self, obs: &Observation) -> bool {
        let now = crate::motor::follower::barrel_means(obs);
        obs.barrels
            .iter()
            .flatten()
            .any(|&p| dist(p, self.barrel) < 1.0)
            && !(0..3).any(|i| now[i] && !self.means[i])
    }
}

#[cfg(test)]
mod barrel_block_tests {
    use super::*;

    /// An errand a barrel stopped stays stopped till the barrel's gone or she's better able
    /// to clear it (here: the health to shoot it from a floor that hurts).
    #[test]
    fn a_barrel_block_stands_till_something_changes() {
        let mut obs = Observation {
            health: Some(30.0),
            weapons: Some(vec![2, 3]),
            ammo: Some(vec![(2, 50), (3, 20)]),
            barrels: Some(vec![(1408.0, -448.0), (0.0, 0.0)]),
            ..Default::default()
        };
        let b = BarrelBlock {
            kind: Kind::Item,
            thing: Some(119),
            goal: (1312.0, -464.0),
            barrel: (1408.0, -448.0),
            means: crate::motor::follower::barrel_means(&obs),
        };
        assert_eq!(b.means, [true, true, false]);
        assert!(b.stands(&obs));
        // (fewer shells: no better able)
        obs.ammo = Some(vec![(2, 50), (3, 4)]);
        assert!(b.stands(&obs));
        // (health enough now: worth another go)
        obs.health = Some(80.0);
        assert!(!b.stands(&obs));
        // (or the barrel gone)
        obs.health = Some(30.0);
        obs.barrels = Some(vec![(0.0, 0.0)]);
        assert!(!b.stands(&obs));
    }
}

impl Explorer {
    /// Was this stopped by a barrel that's still there, with her no better able to clear it
    /// than she was? For whoever directs her: an order for it is answered at once, and it isn't
    /// suggested. Her own choice doesn't go by it: where a barrel can be shot from depends on
    /// where she comes at it from, and held to it on instinct she did worse (three-lives:
    /// 292 exits to 289, 8 more deaths, in the 14 runs it touched).
    /// (E2M4's megaarmor, end to end: eight trips into the nukage before it, each "nowhere to
    /// shoot it from".)
    pub fn barrel_blocked(&self, o: &Objective, obs: &Observation) -> bool {
        if self.barrel_blocks.is_empty() {
            return false;
        }
        self.barrel_blocks.iter().any(|b| {
            b.kind == o.kind && b.thing == o.thing && dist(b.goal, o.goal) < 1.0 && b.stands(obs)
        })
    }

    /// A route failed at a barrel: remembered.
    pub(super) fn note_barrel(&mut self, o: &Objective, obs: &Observation, barrel: Point) {
        self.barrel_blocks
            .retain(|b| !(b.kind == o.kind && b.thing == o.thing && dist(b.goal, o.goal) < 1.0));
        self.barrel_blocks.push(BarrelBlock {
            kind: o.kind,
            thing: o.thing,
            goal: o.goal,
            barrel,
            means: crate::motor::follower::barrel_means(obs),
        });
    }
}

impl Focus {
    /// Is o what's wanted first? (`things`: the pickups meant, for `Things`.)
    pub fn wants(self, o: &Objective, things: &BTreeSet<i32>) -> bool {
        match self {
            Focus::None => false,
            Focus::Kills => o.kind == Kind::Hunt,
            Focus::Secrets => matches!(o.kind, Kind::Wall | Kind::Secret),
            Focus::Supplies => o.kind == Kind::Item && o.thing.is_none_or(|t| things.contains(&t)),
            Focus::Things => o.kind == Kind::Item && o.thing.is_some_and(|t| things.contains(&t)),
            Focus::Unexplored => matches!(o.kind, Kind::Frontier | Kind::Room | Kind::Visit),
        }
    }
}

/// A last resort of `next`'s that whoever directs her may hold back (to ask her about first).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Resort {
    /// what only a strafing run-jump gets to
    Strafing,
    /// the places she got stuck, another go
    StuckAgain,
    /// every wall round her pressed
    EveryWall,
    /// the exit, where it's being held back
    Exit,
    /// the run-jumps missed once, another go
    MissedJumps,
    /// switches and walls from a floor that hurts
    Harm,
}

/// the run-jumps kept for whoever's directing
const JUMPS_KEPT: usize = 8;

/// Each planner remembers its failed searches and the budget left for its next attempt.
struct RouteSearch {
    /// the goals the planner found no way to, and the plan signature then
    no_route: BTreeMap<GoalKey, (u64, i64)>,
    /// the plan's signature as last worked out, and what it was worked out at
    /// (`plan_signature`)
    signature_kept: Option<(SignatureAt, u64)>,
    /// times the budget's been halved, and the tic a search last used it up
    budget_cuts: u32,
    maxed_tic: i64,
}

impl Default for RouteSearch {
    fn default() -> Self {
        Self {
            no_route: BTreeMap::new(),
            signature_kept: None,
            budget_cuts: 0,
            maxed_tic: i64::MIN / 2,
        }
    }
}

/// Permissions granted while choosing a route. A successful fallback can keep its grants
/// for the follower. The next objective choice starts with the default permissions.
#[derive(Default)]
struct FallbackPermissions {
    /// strafing run-jumps allowed (nothing else to do)
    strafing_allowed: bool,
    /// switches pressed from a floor that hurts allowed (nothing else at all to do)
    harm_allowed: bool,
    /// ...for ways on only (a line to set off, a look into somewhere not seen): the pass
    /// before the walls (`ways_on_hurt`)
    harm_ways_only: bool,
    /// with nothing at all left to do: a way on taken whatever it's reckoned to cost her
    /// (`way_on_whatever`)
    harm_whatever: bool,
    /// ...and for anything at all she hasn't tried, a wall too (`anything_whatever`)
    harm_anything: bool,
    /// a switch she can see may be pressed from a floor that hurts (nothing else but walls:
    /// `switches_waded_for`)
    wade_switches: bool,
    /// the last resort `floors_waded_across`: floors that hurt are walked across too
    wade_floors: bool,
    /// the teleporters on the pads that others put her on may be taken (nothing else but
    /// walls: `pads_come_out_on`)
    pads_back: bool,
    /// this choice is down to the last resort of all: the switches she knows, pressed again
    /// (`known_switches_again`)
    known_again: bool,
    /// this pass, the faces of lifts she's seen move pressed from below too (`lift_faces`)
    lift_faces: bool,
    /// the last resort `dead_ends_gone_into`: a drop into ground she knows all of, with no
    /// way back, isn't refused
    dead_ends_whatever: bool,
}

/// Refused routes that the explorer's fallbacks can reconsider.
#[derive(Clone, Default)]
struct RouteRefusals {
    /// (mortal runs) when a route last cost more health than she had to spare (floors that hurt:
    /// healing or a suit would do)
    short_of_health: Option<i64>,
    /// what's been turned down for want of health, this life: what `anything_whatever` has
    /// back in
    health_refused: BTreeSet<Ident>,
    /// the first switch of each way of several legs turned down this think for want of health
    /// (`way_on_by_legs`)
    short_legs: Vec<TriggerLine>,
}

/// Geometry and reach retained between display queries. A query that reuses a
/// ranking can still describe areas and try a suggested route using its own reach.
#[derive(Default)]
pub(crate) struct QueryPlanning {
    search: RouteSearch,
    suspects: Option<(u64, Vec<Suspect>)>,
    secret_suspects: Option<(u64, Vec<Suspect>)>,
    reach: BTreeSet<usize>,
    reach_states: States,
    view: Option<(Rc<View>, ViewKey)>,
    ways_back: BTreeMap<(String, usize), (String, bool)>,
    crusher_out: BTreeMap<usize, f64>,
}

impl QueryPlanning {
    pub(crate) fn begin(&mut self, x: &Explorer) {
        // A read respects a live search that just exhausted its budget. Its own failed
        // searches and budget carry from one query to the next, until the usual expiry.
        if x.route_search.maxed_tic > self.search.maxed_tic {
            self.search.maxed_tic = x.route_search.maxed_tic;
            self.search.budget_cuts = x.route_search.budget_cuts;
        }
        self.search.signature_kept = None;
    }

    pub(crate) fn swap_with(&mut self, x: &mut Explorer) {
        use std::mem::swap;
        swap(&mut self.search, &mut x.route_search);
        swap(&mut self.suspects, &mut x.suspects);
        swap(&mut self.secret_suspects, &mut x.secret_suspects);
        swap(&mut self.reach, &mut x.reach);
        swap(&mut self.reach_states, &mut x.reach_states);
        swap(&mut self.view, &mut x.view);
        swap(&mut self.ways_back, &mut x.ways_back);
        swap(&mut self.crusher_out, &mut x.crusher_out);
    }
}

/// What a display-only ranking or route probe would otherwise publish to play.
pub(crate) struct LiveSearch {
    refusals: RouteRefusals,
    lapsing_jumps: (BTreeSet<String>, usize),
    show_options: bool,
    log_len: usize,
}

impl Explorer {
    pub(crate) fn begin_query(&mut self) -> LiveSearch {
        LiveSearch {
            refusals: self.route_refusals.clone(),
            lapsing_jumps: self.lapsing_jumps.clone(),
            show_options: std::mem::take(&mut self.show_options),
            log_len: self.log.len(),
        }
    }

    pub(crate) fn end_query(&mut self, live: LiveSearch) {
        self.route_refusals = live.refusals;
        self.lapsing_jumps = live.lapsing_jumps;
        self.show_options = live.show_options;
        self.log.truncate(live.log_len);
    }
}

/// Glancing and deciding whether to interrupt a route read the same sound log independently.
#[derive(Default)]
struct AttentionCursors {
    heard: usize,
    fired: usize,
    urgent: usize,
}

impl AttentionCursors {
    fn at_end(knowledge: &Knowledge) -> Self {
        Self {
            heard: knowledge.heard.len(),
            fired: knowledge.fired.len(),
            urgent: knowledge.heard.len(),
        }
    }
}

pub struct Explorer {
    pub nav: Rc<Navigator>,
    pub knowledge: Knowledge,
    pub current: Option<Rc<Objective>>,
    /// a co-op game: what the other players are going for (kind, where, the wall if it's one),
    /// as they'd say; left to them while there's anything else (`ranked`)
    pub claimed: Vec<(Kind, Point, Option<usize>)>,
    /// (for measuring the stocking up before an exit) when the exit first came first of what
    /// she'd do, and what she was sent for before it, going on (`RankingHooks::stocking`)
    pub exit_first: Option<i64>,
    pub stock_chosen: Vec<String>,
    /// what `list_objectives` set aside as wanted only to take on to another level
    stock_aside: Vec<Objective>,
    /// her movement as keys (`--keys`): the keys as she holds them
    pub keys: Option<crate::motor::keys::Keys>,
    /// a watcher's asked what she's choosing from: each choice's listing is kept for it
    /// (`objectives_shown`)
    show_options: bool,
    shown: Vec<Objective>,
    /// when this life began (the level's start, or since she died): stocking up waits for the
    /// exit seen in it
    life_began: Option<i64>,
    pub follower: Option<RouteFollower>,
    /// directed play: she doesn't choose objectives herself; she's given them (`take`), and when
    /// one ends, how is kept in `ended` for whoever gave it, and she waits for the next
    pub directed: bool,
    /// (directed) the last objective's end, till it's taken
    pub ended: Option<Ended>,
    /// the follower's run-jumps lately, for whoever's directing (the last few only: nobody may
    /// be taking them)
    pub jumps: Vec<crate::motor::follower::JumpNews>,
    /// why the objective in hand ended, as `ends` or `drop_objective` had it
    /// the tic her senses last took in (`sense`)
    sensed: Option<i64>,
    end_why: Option<(bool, Why)>,
    /// ...and what kind of ending it was
    end_kind: EndKind,
    pub log: Vec<String>,
    /// what she decided and on what, if a run's asked for it (`crate::decisions`)
    pub journal: crate::decisions::Journal,
    /// the routes planned so far, and the time they took (the live status: `EVIL_STATUS`)
    pub stats: RouteStats,
    /// what was given up on for want of a route (the health margin's refusals among them) this
    /// think, and its tic: the dead-end pass's to take up again, not what was dropped for being
    /// gone or done
    refused_now: (i64, BTreeSet<Ident>),
    /// the walls she suspected last, and a hash of all that went into it (see `suspected`)
    suspects: Option<(u64, Vec<Suspect>)>,
    /// the same for a search for secrets asked for (`secret_suspects`), by its own score
    secret_suspects: Option<(u64, Vec<Suspect>)>,
    /// what standable() found, at the heights then (see `standable_at`)
    standable_cache: std::cell::RefCell<StandableCache>,
    /// each sector as she last saw it, as of the knowledge's tic and life it was made for
    /// (`as_seen`): made once a tic, not for each of the thousands of spots asked about in it
    seen_now: std::cell::RefCell<Option<SeenNow>>,
    /// the looks at unseen walls already taken (`unfinished`)
    looks: std::cell::RefCell<viewpoints::Looks>,
    /// the most plan steps a route is searched for in (`drive budget`)
    pub plan_expansions: usize,
    route_search: RouteSearch,
    fallback: FallbackPermissions,
    route_refusals: RouteRefusals,
    dropped: BTreeMap<Ident, i64>,
    /// ...and how often (each time it waits twice as long to be offered again)
    drop_count: BTreeMap<Ident, i32>,
    /// errands a barrel stopped, with nowhere to shoot it from or nothing to shoot it with: not
    /// gone for again while the barrel's there and she's no better able to clear it
    /// (`barrel_blocked`)
    barrel_blocks: Vec<BarrelBlock>,
    /// walls given up on, by line, how often: the walls share one wait (that keeps the wall
    /// tier paced), but which goes next counts each one's own failures
    wall_drops: BTreeMap<usize, i32>,
    since: i64,
    exits_seen: usize,
    allowed: i64,
    look_until: Option<i64>,
    /// the wall she's at to try: she's had it in front of her (its press hers to make, or not)
    wall_faced: bool,
    glance_until: Option<i64>,
    attention: AttentionCursors,
    last_glance: i64,
    sector: Option<usize>,
    /// how much of the follower's log has been passed on
    follower_seen: usize,
    glance_at: Option<f64>,
    idle_since: i64,
    /// nothing to do: how she's looking about meanwhile (`IdleLook`)
    idle: Option<IdleLook>,
    /// the exit only once there's nothing else to do (the 100% runs)
    pub exit_held_back: bool,
    /// ...but before anything risky (a drop she mightn't come back from, a floor that hurts):
    /// the pass before a level known beforehand
    pub exit_before_risks: bool,
    /// her waits to give something given up on another go, as a share of the usual (her run's
    /// stall clock over 300 s: her own waits fit inside it)
    pub patience: f64,
    /// for whoever runs the game: the level again, knowing what she knows
    pub restart_wanted: bool,
    /// ...and it's for being wedged (`stuck_again`): stranded, not wanting more of the level
    pub wedged: bool,
    /// per crusher sector: tics to get out of it at the worst (crush::out_tics)
    crusher_out: BTreeMap<usize, f64>,
    /// a suit on, last she looked (what cost too much then gets another go once it's on)
    suited: bool,
    /// the secrets run: every secret, then out
    pub secrets_mode: bool,
    /// sectors she's found a secret in (the tally went up as she stepped in: "A secret is
    /// revealed!"), any life; and those this life (the level again, the tally again from 0)
    secret_sectors: BTreeSet<usize>,
    secrets_had: BTreeSet<usize>,
    /// switches set out to press, and what she knew then (pressed again only knowing more)
    pressed_knowing: BTreeMap<usize, String>,
    /// what she knew when `dead_ends_gone_into` last found nothing
    dead_ends_none: Option<String>,
    /// ...found nothing, knowing this much: not looked for again till she knows more
    anything_none: Option<String>,
    /// nothing left but to stand: a monster she knows of gone for, dangerous or not
    /// (`hunt_whatever`)
    dare_hunts: bool,
    /// lines she was to walk over and couldn't: how many times each...
    uncrossed: BTreeMap<usize, u32>,
    /// ...and, three times over, the ground she could walk to from where she was then: the
    /// line isn't one to walk over from there, in any plan (`build_view`), this life or the
    /// next, till she does walk over it
    uncrossable: BTreeMap<usize, BTreeSet<usize>>,
    /// the switches pressed as a leg of such a way, by the life (once a life each: pressed
    /// again into the same refusal it's the same press for ever)
    legs_taken: BTreeSet<(i32, i64)>,
    /// since when she has had nothing at all to do (a choice that found nothing, and none
    /// since that found something)
    nothing_since: Option<i64>,
    /// where she last failed stuck, and how many objectives in a row did there
    stuck_run: Option<(Point, usize)>,
    /// what she knew when last stuck (no news since: still the same trap)
    stuck_known: String,
    held_since: Option<i64>,
    /// polys she could get to, as of the last look
    pub reach: BTreeSet<usize>,
    /// the heights the triggers she knows could give, with that reach
    reach_states: States,
    view: Option<(Rc<View>, ViewKey)>,
    /// the jumps missed once are in, for want of anything else
    missed_jumps_in: bool,
    exits_offered: bool,
    /// polys beyond walk-over exit lines, and those lines
    pads: (BTreeSet<usize>, Vec<(Point, Point)>),
    /// where she could get to, with nothing at all to do
    trapped: Option<(BTreeSet<usize>, Keys)>,
    /// things whoever directs her wants picked up whenever it's safe (directed play's own
    /// pickups: bonuses, health that won't go to waste, ammo with room for it): offered as
    /// items, past the same checks as any (danger, cut off)
    pub spares: BTreeSet<i32>,
    /// when she first had nothing else to do but try walls (the survey's moment: everything
    /// explored but for what's hidden)
    pub out_of_options: Option<i64>,
    /// the last resorts she may take (None: all, as playing alone; whoever directs her says
    /// which), and the first she'd have taken this choice and mightn't
    pub resorts: Option<BTreeSet<Resort>>,
    /// on instinct for whoever directs her, going back over what she's done: when
    pub going_back: GoingBack,
    /// every secret the level counts found (whoever directs her says, from the tally): on
    /// instinct for them, no walls pressed for more
    pub secrets_done: bool,
    /// whoever directs her is after the secrets (a goal of theirs) and one's left: on instinct
    /// for them, with a way out known, the walls a search would press come before going back
    /// over what she's done
    pub secret_search: bool,
    /// on instinct for whoever directs her, what a goal of theirs puts first
    pub focus: Focus,
    /// ...and for `Focus::Things`, which pickups
    pub focus_things: BTreeSet<i32>,
    /// (while choosing, on instinct for whoever directs her) only new ground offered: going back
    /// over what she's done left out, so new ground the risky way comes before it
    new_ground_only: bool,
    pub resort_wanted: Option<Resort>,
    /// what she knew when the places she got stuck last got another go
    pub stuck_retried: Option<String>,
    /// run-jumps that came too late in a plan for something timed they need (a door a switch
    /// opens a while, behind a lift's ride), left out of planning while she knows no more than
    /// she did (what she'd learned then: the count)
    pub lapsing_jumps: (BTreeSet<String>, usize),
    /// run-jumps that didn't come off with her hit on the way, each left out till its tic:
    /// not counted against the jump, and not gone back to at once to be hit again
    pub knocked_jumps: BTreeMap<String, i64>,
    /// the tic, as of her last think
    clock: i64,
    /// run-jumps left out of the plan being made now: over somewhere there's no getting back
    /// from, while another way is looked for (empty between plans)
    unsafe_jumps: BTreeSet<String>,
    /// a jump and a floor under its flight: is there a way back up from there to its takeoff,
    /// as she'd plan one (`falls_for_good`), and what she knew when that was worked out
    ways_back: BTreeMap<(String, usize), (String, bool)>,
    /// jumps that land where she's been wedged (`stuck_again`): not taken again, this level
    wedge_jumps: BTreeSet<String>,
    /// directed: the objective in hand is pressed on with mid-fight, shooting and dodging on
    /// the way, not stopped for the fight (a rush)
    pub press_on: bool,
    /// directed: a jump that costs is asked about first (`RouteFollower::jump_asked`), and
    /// she's held at its line-up while it is
    pub jump_asked: bool,
    pub jump_held: bool,
    suspecting: Suspecting,
    /// walls pressed round about since there was last anything else to do (the 100% runs)
    panic_tries: usize,
    /// that round is done: only the walls with more to go on
    strong_only: bool,
    /// waiting for a door that opens again by itself before anything else (logged once)
    waiting_reopen: bool,
    /// her health when she stepped onto a floor that hurts for a risky objective there (on
    /// purpose, not fallen in), while she's still down on it
    waded: Option<f64>,
    /// the objective she's on was taken up with nothing else at all to do (`harm_ok`)
    from_dead_end: bool,
    /// she waded in from a dead end (`from_dead_end`), while she's still down on it: the floor
    /// she left is where there was nothing to do
    waded_dead_end: bool,
    /// when she last shot at a wall she was trying (single taps)
    wall_shot: i64,
    /// what she knew when what was given up on last had its other go: another once she knows
    /// more, not merely when one of them is taken up again (two would go round for ever)
    retried: Option<String>,
    /// (for tracing: the tics, from EVIL_DEBUG_OBJECTIVES=from-to, whose choices are logged in full)
    debug_tics: Option<(i64, i64)>,
}

/// The routes planned (found and not) and the seconds they took, all told.
#[derive(Clone, Copy, Default, Debug)]
pub struct RouteStats {
    pub routed: u64,
    pub routed_secs: f64,
    pub failed: u64,
    pub failed_secs: f64,
    /// no route, known already (nothing changed since)
    pub known_none: u64,
    /// the lists of what she could do made, the seconds they took, and of those in saturate
    pub listed: u64,
    pub listed_secs: f64,
    pub saturate_secs: f64,
}

/// A wall she suspects: (score, line, where to stand, the wall's middle).
type Suspect = (f64, usize, Point, Point);

/// The heights as she's seen them, and the knowledge's tic and life they're of.
type SeenNow = ((i64, i32), Rc<Vec<(f64, f64)>>);

/// standable()'s answers at a set of heights: the heights, and by (x, y, play) bits.
#[derive(Default)]
struct StandableCache {
    heights: Vec<(f64, f64)>,
    /// the list of heights as she's seen them that `heights` was last found the same as
    /// (`Explorer::seen_now`): asked with that very list again, they needn't be compared
    from: Option<Rc<Vec<(f64, f64)>>>,
    answers: crate::det::HashMap<(u64, u64, bool), bool>,
}

/// A goal planned for: where, the line to press there, and whether other spots to press it
/// from are tried.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct GoalKey {
    x_bits: u64,
    y_bits: u64,
    trigger_line: Option<i64>,
    try_other_activators: bool,
}

/// What the view's built from: rebuilt when it changes.
#[derive(PartialEq, Eq)]
struct ViewKey {
    sectors: usize,
    seen_polys: usize,
    visited: usize,
    learned: usize,
    teleports: usize,
    spent_doors: BTreeSet<usize>,
    spent_teleports: BTreeSet<usize>,
    spent_walks: BTreeSet<usize>,
    exits_offered: bool,
    blocked: BTreeSet<usize>,
    missed_jumps_in: bool,
    /// the floors seen to change, and whether each hurts now: what a way costs goes by them
    changed_floors: Vec<(usize, bool)>,
    /// barrels she knows are gone
    gone_barrels: usize,
}

impl Explorer {
    pub fn new(nav: Rc<Navigator>, knowledge: Knowledge) -> Explorer {
        Explorer {
            pads: exit_pads(&nav),
            nav,
            knowledge,
            claimed: Vec::new(),
            current: None,
            exit_first: None,
            stock_chosen: Vec::new(),
            stock_aside: Vec::new(),
            keys: None,
            show_options: false,
            shown: Vec::new(),
            life_began: None,
            follower: None,
            directed: false,
            ended: None,
            jumps: Vec::new(),
            sensed: None,
            end_why: None,
            end_kind: EndKind::Plain,
            log: Vec::new(),
            journal: crate::decisions::Journal::default(),
            stats: RouteStats::default(),
            refused_now: (i64::MIN, BTreeSet::new()),
            standable_cache: std::cell::RefCell::new(StandableCache::default()),
            seen_now: std::cell::RefCell::new(None),
            looks: std::cell::RefCell::default(),
            suspects: None,
            secret_suspects: None,
            plan_expansions: PLAN_EXPANSIONS,
            route_search: RouteSearch::default(),
            fallback: FallbackPermissions::default(),
            route_refusals: RouteRefusals::default(),
            dropped: BTreeMap::new(),
            drop_count: BTreeMap::new(),
            barrel_blocks: Vec::new(),
            wall_drops: BTreeMap::new(),
            since: 0,
            exits_seen: 0,
            allowed: GIVE_UP_TICS,
            look_until: None,
            wall_faced: false,
            glance_until: None,
            attention: AttentionCursors::default(),
            last_glance: -1_000_000_000,
            sector: None,
            follower_seen: 0,
            glance_at: None,
            idle_since: -1_000_000_000,
            idle: None,
            exit_held_back: false,
            exit_before_risks: false,
            patience: 1.0,
            restart_wanted: false,
            wedged: false,
            crusher_out: BTreeMap::new(),
            suited: false,
            pressed_knowing: BTreeMap::new(),
            dead_ends_none: None,
            anything_none: None,
            dare_hunts: false,
            uncrossed: BTreeMap::new(),
            uncrossable: BTreeMap::new(),
            legs_taken: BTreeSet::new(),
            nothing_since: None,
            secrets_mode: false,
            secret_sectors: BTreeSet::new(),
            secrets_had: BTreeSet::new(),
            stuck_run: None,
            stuck_known: String::new(),
            held_since: None,
            reach: BTreeSet::new(),
            reach_states: Vec::new(),
            view: None,
            missed_jumps_in: false,
            exits_offered: true,
            trapped: None,
            suspecting: Suspecting::No,
            spares: BTreeSet::new(),
            out_of_options: None,
            resorts: None,
            going_back: GoingBack::After,
            secrets_done: false,
            new_ground_only: false,
            secret_search: false,
            focus: Focus::None,
            focus_things: BTreeSet::new(),
            resort_wanted: None,
            stuck_retried: None,
            lapsing_jumps: (BTreeSet::new(), 0),
            knocked_jumps: BTreeMap::new(),
            clock: 0,
            unsafe_jumps: BTreeSet::new(),
            ways_back: BTreeMap::new(),
            wedge_jumps: BTreeSet::new(),
            press_on: false,
            jump_asked: false,
            jump_held: false,
            panic_tries: 0,
            strong_only: false,
            waiting_reopen: false,
            from_dead_end: false,
            waded_dead_end: false,
            waded: None,
            wall_shot: -1_000_000,
            retried: None,
            debug_tics: debug_tics(),
        }
    }

    fn now(&self) -> i64 {
        self.knowledge.last.as_ref().map_or(0, |l| l.tic)
    }

    // --- playing ------------------------------------------------------------------------------

    /// Died: the level from the start again, keeping what's known of it. Stuck with nothing at
    /// all to do before it: that place is a trap, kept in mind.
    /// She came out of where she was alive (a time through the level beforehand, ended): what
    /// dying there would have taught isn't learned.
    pub fn left_alive(&mut self) {
        self.trapped = None;
    }

    /// An exit she knows of seen in this life: a sector by one of its lines (or a floor that
    /// ended the level) in her view since the level began or she last died. Known only from a
    /// life before, it isn't yet: she's not done with the level till she's found her way to it
    /// again.
    pub fn exit_seen_this_life(&self) -> bool {
        let began = self.life_began.unwrap_or(0);
        let k = &self.knowledge;
        let seen = |s: usize| k.seen_tic.get(&s).is_some_and(|&t| t >= began);
        let map = &self.nav.map;
        k.exits().into_iter().any(|li| {
            map.linedefs.get(li).is_some_and(|l| {
                map.front_sector(l).is_some_and(seen) || map.back_sector(l).is_some_and(seen)
            })
        }) || k.exit_floors.iter().any(|&s| seen(s))
    }

    fn release_life(&mut self) {
        if let Some(t) = self.trapped.take() {
            self.log.push(format!(
                "--- that was a trap ({} polys): not going back in",
                t.0.len()
            ));
            self.knowledge.note(Note::Trap(t.0, t.1));
        }
        self.sensed = None;
        if let Some(k) = self.keys.as_mut() {
            k.let_go();
        }
    }

    fn clear_life_route(&mut self) {
        self.current = None;
        self.follower = None;
        self.life_began = None;
        self.route_refusals.health_refused.clear();
        self.anything_none = None;
        self.look_until = None;
        self.glance_until = None;
        self.attention = AttentionCursors::at_end(&self.knowledge);
        self.sector = None;
        self.view = None;
        self.held_since = None;
        self.panic_tries = 0;
        self.retried = None;
        self.stuck_retried = None;
        self.lapsing_jumps.0.clear();
    }

    pub fn restart(&mut self) {
        self.release_life();
        self.knowledge.restart();
        self.log
            .push(format!("--- died: life {}", self.knowledge.lives));
        self.dropped.clear();
        self.drop_count.clear();
        self.barrel_blocks.clear();
        self.secrets_had.clear();
        self.clear_life_route();
    }

    /// Born again at her start in a co-op game (`restart` is for the level begun again): what
    /// she was doing is dropped, what she knows of the level and gave up on is kept.
    pub fn reborn(&mut self) {
        self.release_life();
        self.knowledge.reborn();
        self.log
            .push("--- died: born again at the start".to_string());
        self.clear_life_route();
    }

    /// The game was put back to how it was at `since`, her clock (the ultra instinct): what she
    /// did after that didn't happen (`Knowledge::undone`), and what she was on is begun again.
    pub fn gone_back(&mut self, since: i64, tic: i64) {
        self.knowledge.undone(since, tic);
        self.attention.fired = self.attention.fired.min(self.knowledge.fired.len());
        self.current = None;
        self.follower = None;
        self.view = None;
    }

    /// Taking over a run played back to here (replay): what she's heard and set off so far is
    /// old news, nothing's being done.
    pub fn resume(&mut self, tic: i64) {
        self.attention = AttentionCursors::at_end(&self.knowledge);
        self.current = None;
        self.follower = None;
        self.since = tic;
        self.log.push(format!(
            "--- played back to tic {tic}: from here, the bot as it is now"
        ));
    }

    /// Something else has the controls this tic (a fight): take in what's seen, and carry on
    /// from here afterwards.
    /// Her eyes and ears on the game as it is this tic (once a tic: `hold` and `act` do it
    /// themselves unless it's been done). The player does it first, with the game's own
    /// observation, before making what she perceives of it for everything that decides.
    pub fn sense(&mut self, obs: &Observation, last: Option<&Controls>) {
        if self.sensed != Some(obs.tic) {
            self.sensed = Some(obs.tic);
            self.knowledge.update(obs, last);
        }
    }

    pub fn hold(&mut self, obs: &Observation, last: Option<&Controls>) {
        let _timed = crate::debug::Timed::new("explorer.hold");
        self.sense(obs, last);
        if self.held_since.is_none() {
            self.held_since = Some(obs.tic);
        }
    }

    pub fn act(
        &mut self,
        obs: &Observation,
        last: Option<&Controls>,
        hooks: &mut dyn Hooks,
    ) -> Controls {
        self.life_began.get_or_insert(obs.tic);
        if let Some(h) = self.held_since.take() {
            self.since += obs.tic - h;
            if let Some(f) = &mut self.follower {
                f.resume(obs.tic);
            }
        }
        self.sense(obs, last);
        if let Some(s) = self
            .nav
            .poly_at(obs.pos())
            .map(|p| self.nav.sector_of_poly(p))
        {
            if self.nav.damage[s] == 0 {
                self.waded = None;
                self.waded_dead_end = false;
            }
            if Some(s) != self.sector {
                let meant = self.current.as_ref().is_some_and(|o| {
                    o.risky
                        && self
                            .nav
                            .poly_at(o.goal)
                            .is_some_and(|p| self.knowledge.damaging(self.nav.sector_of_poly(p)))
                });
                if meant && self.waded.is_none() && self.knowledge.damaging(s) {
                    self.waded = obs.health;
                    self.waded_dead_end = self.from_dead_end;
                }
                if self.nav.damage[s] != 0 {
                    let doing = self
                        .follower
                        .as_ref()
                        .map_or("-".to_string(), RouteFollower::objective);
                    self.log.push(format!(
                        "tic {}: onto damaging floor (sector {s}) from sector {}, doing: {doing}",
                        obs.tic,
                        self.sector.map_or("None".to_string(), |x| x.to_string())
                    ));
                }
                self.sector = Some(s);
            }
        }
        // No looking round in the middle of a jump; nor with any of her under something she hears
        // moving: the route's crusher rules don't run while she stands and looks.
        let busy = self.follower.as_ref().is_some_and(RouteFollower::in_jump);
        let r = crate::navigator::PLAYER_RADIUS + 2.0;
        let under_mover = [(0.0, 0.0), (-r, -r), (r, -r), (r, r), (-r, r)]
            .iter()
            .filter_map(|(dx, dy)| self.nav.poly_at((obs.x + dx, obs.y + dy)))
            .any(|p| self.knowledge.is_moving(self.nav.sector_of_poly(p)));
        if !busy
            && !under_mover
            && let Some(g) = self.glance(obs)
        {
            return g;
        }
        if self.current.is_some()
            && self.follower.as_ref().is_some_and(|f| f.done)
            && let Some(look) = self.arrived(obs, hooks)
        {
            return look;
        }
        if self.directed {
            // Given objectives only: when the one in hand ends, how it ended is kept, and then nothing
            // till the next is given. She stays where she is, looking about as a player waiting
            // does (`IdleLook`).
            if (self.current.is_some() || self.follower.is_some()) && self.need_new(obs, hooks) {
                self.note_end(obs);
            }
            if self.current.is_none() {
                let (forward, strafe) = crate::motor::brake(obs, obs.angle);
                let turn = self
                    .idle
                    .get_or_insert_with(|| IdleLook::waiting(obs))
                    .turn();
                return Controls {
                    forward,
                    strafe,
                    turn,
                    ..Controls::default()
                };
            }
        } else if self.need_new(obs, hooks)
            && (self.current.is_some()
                || self.follower.is_some()
                || obs.tic - self.idle_since >= IDLE_RETRY)
        {
            self.next(obs, hooks);
            if self.current.is_none() {
                self.idle_since = obs.tic;
            }
        }
        let Some(f) = &mut self.follower else {
            // (nothing to do: a look all round, then looking about as someone waiting does)
            let idle = self.idle.get_or_insert_with(|| IdleLook::new(obs));
            return Controls {
                turn: idle.turn(),
                ..Controls::default()
            };
        };
        self.idle = None;
        // (on a floor she knows hurts, with no suit on: along the route at full pace whichever
        // way the fight has her facing. Backing off an imp across nukage she went at a sixth
        // of her pace, 5 health a second, 70 in all)
        f.motion.any_way = self.sector.is_some_and(|s| self.knowledge.damaging(s))
            && !self.knowledge.protected(obs.tic);
        (f.jump_asked, f.jump_held) = (self.jump_asked, self.jump_held);
        let out = f.act(obs);
        // What the follower had to say: jumps, waits, trouble.
        for ev in &f.log.events[self.follower_seen.min(f.log.events.len())..] {
            self.log.push(format!("    {ev}"));
        }
        self.follower_seen = f.log.events.len();
        self.jumps.append(&mut f.jumps);
        let over = self.jumps.len().saturating_sub(JUMPS_KEPT);
        self.jumps.drain(..over);
        out
    }
}

fn debug_tics() -> Option<(i64, i64)> {
    crate::debug::on().objectives
}

impl Explorer {
    /// (directed) The objective in hand is over: how, kept for whoever gave it; nothing in hand.
    fn note_end(&mut self, obs: &Observation) {
        let Some(obj) = self.current.take() else {
            self.follower = None;
            return;
        };
        let pressed = self.end_why.is_some() && self.end_kind == EndKind::PressedNothing;
        let (ok, why) = match (&self.follower, self.end_why.take()) {
            (_, Some((ok, w))) => (ok, Some(w)),
            // Got there and done with it: arrived() lets the route go.
            (None, None) => (true, None),
            (Some(f), None) if f.done && !f.failed => (true, None),
            _ => {
                // Not over: a plan anew is wanted (a jump missed); the same again, if there's a way.
                self.follower = None;
                if self.take(obs, (*obj).clone()) {
                    return;
                }
                (false, Some(Why::NoWayNow))
            }
        };
        let (why, plain) = why.map_or_else(
            || ("done".to_string(), "done".to_string()),
            |w| (w.to_string(), w.plain()),
        );
        self.log
            .push(format!("tic {}: '{}' over: {}", obs.tic, obj.label, why));
        self.ended = Some(Ended {
            label: obj.label.clone(),
            ok,
            why,
            plain,
            pressed,
        });
        self.follower = None;
    }
}

/// Turn towards `bearing` (or all the way round, for None).
fn turn_to(obs: &Observation, bearing: Option<f64>) -> Controls {
    let turn = match bearing {
        None => 360.0 / LOOK_TICS as f64,
        Some(b) => {
            let diff = crate::domain::norm(b - obs.angle); // (positive: anticlockwise, to the left)
            (-diff).clamp(-TURN_RATE, TURN_RATE)
        }
    };
    // Standing still while she turns: no sliding on with what momentum she had.
    let (forward, strafe) = crate::motor::brake(obs, obs.angle - turn);
    Controls {
        turn,
        forward,
        strafe,
        ..Controls::default()
    }
}

pub fn route_length(steps: &[Step]) -> f64 {
    steps
        .iter()
        .filter_map(|st| st.path.as_ref())
        .flat_map(|p| {
            p.waypoints
                .windows(2)
                .filter_map(|w| Some(dist(w[0]?, w[1]?)))
        })
        .sum()
}

/// The polys beyond walk-over exit lines (of the two sides of each, the sector more of whose
/// edge is exit lines), and those lines.
fn exit_pads(nav: &Navigator) -> (BTreeSet<usize>, Vec<(Point, Point)>) {
    let m = &nav.map;
    let exit_lines: Vec<usize> = (0..m.linedefs.len())
        .filter(|&li| {
            classify_line(m.linedefs[li].special)
                .is_some_and(|i| i.category.is_exit() && i.trigger.walked())
        })
        .collect();
    let length = |li: usize| {
        let (a, b) = m.line_seg(li);
        dist(a, b)
    };
    let share = |sec: usize| -> f64 {
        let edge: Vec<usize> = (0..m.linedefs.len())
            .filter(|&li| {
                let (f, b) = m.sides(li);
                f == Some(sec) || b == Some(sec)
            })
            .collect();
        let total: f64 = edge.iter().map(|&li| length(li)).sum();
        let total = if total == 0.0 { 1.0 } else { total };
        edge.iter()
            .filter(|li| exit_lines.contains(li))
            .map(|&li| length(li))
            .sum::<f64>()
            / total
    };
    let mut pads: BTreeSet<usize> = BTreeSet::new();
    for &li in &exit_lines {
        let (f, b) = m.sides(li);
        let sides: Vec<usize> = [f, b].into_iter().flatten().collect();
        if let Some(best) = sides
            .iter()
            .copied()
            .reduce(|x, y| if share(y) > share(x) { y } else { x })
        {
            pads.insert(best);
        }
    }
    let polys = nav
        .mesh
        .live_polys()
        .filter(|(_, p)| pads.contains(&p.sector))
        .map(|(i, _)| i)
        .collect();
    let segs = exit_lines.iter().map(|&li| m.line_seg(li)).collect();
    (polys, segs)
}
