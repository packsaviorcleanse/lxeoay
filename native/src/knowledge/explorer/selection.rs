// 📡 Signals → https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Suspecting walls and choosing the next objective when ordinary exploration stalls.

use super::{
    route_length, EndKind, Explorer, Hooks, Kind, Objective, RankingHooks, Resort, SearchPass,
    Spots, Suspecting, GIVE_UP_TICS, JUMP_MISSES, STUCK_TIMES, WHILE_OPEN,
};
use crate::domain::Observation;
use crate::geom::{dist, segments_cross, Point};
use crate::knowledge::model::{Behind, Note, Wall, SUSPICION_MIN, THOROUGHNESS};
use crate::motor::follower::RouteFollower;
use crate::nav::{can_cross, Heights};
use crate::navigator::TriggerLine;
use crate::walkthrough::Step;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// objectives routed and compared by the way there, each pick
const COMPARED: usize = 4;
/// pickups nearer than a first-priority objective that are routed to see if they come first
const ON_THE_WAY: usize = 4;
/// going on to another level: of what she'd take with her, the nearest by her way is chosen
/// from this many with ways there (the nearest as the crow flies, down the list)
const STOCK_TRIES: usize = 4;

/// a "close, wait 30s, open" door's wait, and a little (tics)
const REOPEN_TICS: i64 = 32 * 35;

/// ...or by the time it takes to walk its route at this (units a tic)
const ROUTE_SPEED: f64 = 8.0;

/// ...and this
const ROUTE_SLACK: i64 = 15 * 35;

/// suspected walls offered at a time (the most suspicious)
const SUSPECTS: usize = 6;

/// ...and in a panic, the nearest walls of all
const PANIC_WALLS: usize = 12;

/// ...and offered again after this
const RETRY_TICS: i64 = 30 * 35;

/// Ranked candidates kept for the first probes, for detours, and for stocking before an exit.
struct Shortlist {
    options: Vec<Objective>,
    rest: Vec<Objective>,
    stock_pool: Vec<Objective>,
    exit_first: bool,
}

struct RoutedObjective {
    cost: f64,
    obj: Objective,
    steps: Vec<Step>,
}

impl Explorer {
    /// Walls she suspects, to press use on: tried once nothing else is left (as a player humps
    /// walls for secrets).
    pub(super) fn walls(
        &mut self,
        obs: &Observation,
        reach: &BTreeSet<usize>,
        panic: bool,
    ) -> Vec<Objective> {
        let mut found = self.suspected(obs, reach, panic);
        if panic {
            // All of them, those with somewhere she can't get to behind them first, nearest first. But
            // before those, the ones she can get to without a floor that hurts (when unsuited): her
            // reach runs on over such floors, but once the health it takes is gone the routes there
            // are refused, and a round of far walls would leave the walls of the dry floor she stands
            // on never tried.
            let dry = self.dry_reach(obs, reach);
            let mesh = &self.nav.mesh;
            let wet = |p: Point| !mesh.poly_at(p).is_some_and(|pi| dry.contains(&pi));
            found.sort_by(|a, b| {
                wet(a.2)
                    .cmp(&wet(b.2))
                    .then((-a.0).total_cmp(&-b.0))
                    .then(dist(a.2, obs.pos()).total_cmp(&dist(b.2, obs.pos())))
            });
        }
        // One wall stands for all the walls with the same thing behind them, and the one
        // chosen may be one she can't stand before (a short facet in a corner): then another
        // of them she can, no less suspect. (TNT MAP02: the start room's only way out is a
        // block of rock in its corner, a lift; its three faces one thing, the one chosen a
        // facet wedged against the room's wall. Never offered, and nothing else to do: stood
        // in the first room, every run.)
        if found.iter().any(|w| !self.standable(w.2, false)) {
            use crate::knowledge::model::Wall;
            let survey = self.wall_survey(obs);
            let behind_of = |li: usize| {
                survey
                    .iter()
                    .find(|(l, _)| *l == li)
                    .and_then(|(_, w)| match w {
                        Wall::Suspect { behind, .. } => *behind,
                        Wall::Skip(_) => None,
                    })
            };
            let pos = obs.pos();
            for w in found.iter_mut() {
                if self.standable(w.2, false) {
                    continue;
                }
                let Some(behind) = behind_of(w.1) else {
                    continue;
                };
                let other = survey
                    .iter()
                    .filter_map(|(li, x)| match x {
                        Wall::Suspect {
                            signs,
                            behind: b,
                            stand,
                            aim,
                        } if *b == Some(behind)
                            && signs.score() >= w.0
                            && self.standable(*stand, false) =>
                        {
                            Some((signs.score(), *li, *stand, *aim))
                        }
                        _ => None,
                    })
                    .min_by(|a, b| dist(a.2, pos).total_cmp(&dist(b.2, pos)));
                if let Some(o) = other {
                    *w = o;
                }
            }
        }
        found
            .into_iter()
            // The ones with more to go on, then the nearest of them: not the nearest first and then
            // those with more to go on, or a round of weak walls near her comes before a strong one
            // further off.
            .filter(|(score, _, stand, _)| {
                !(self.strong_only && *score <= SUSPICION_MIN) && self.standable(*stand, false)
            })
            .take(if panic { PANIC_WALLS } else { SUSPECTS })
            .map(|(score, li, stand, mid)| wall_objective(score, li, stand, mid, true))
            .collect()
    }

    /// The part of her reach she can walk to from where she stands without setting foot on a
    /// floor that hurts (empty if she's on one, suited, or immortal: then every floor's alike).
    fn dry_reach(&self, obs: &Observation, reach: &BTreeSet<usize>) -> BTreeSet<usize> {
        let mesh = &self.nav.mesh;
        let k = &self.knowledge;
        let mut dry = BTreeSet::new();
        let Some(here) = mesh.poly_at(obs.pos()) else {
            return dry;
        };
        if !k.mortal || k.protected(obs.tic) || k.damaging(mesh.poly(here).sector) {
            return dry;
        }
        let mut todo = vec![here];
        dry.insert(here);
        while let Some(p) = todo.pop() {
            for &q in &mesh.poly(p).portals {
                let n = mesh.portals[q].other(p);
                if reach.contains(&n) && !k.damaging(mesh.poly(n).sector) && dry.insert(n) {
                    todo.push(n);
                }
            }
        }
        dry
    }

    /// The walls worth pressing in a search for secrets that was asked for (an explore with
    /// secrets): every one with more to go on than one weak sign, not just the few best that a
    /// round of the walls takes when there's nothing else. Pressed; and bumped and shot too
    /// only where the wall's face stands out, as a mapper marks a switch or a gun line. Not
    /// every wall with a blank behind it. Her reach is as last brought up to date.
    /// At `thoroughness` 1-3 (0: none): pressed from a `secret_score` of THOROUGHNESS's first,
    /// shot too (a round's) from its second; the objective's suspicion is its secret score.
    pub fn suspected_walls(&mut self, obs: &Observation, thoroughness: u8) -> Vec<Objective> {
        let Some(&(press, shoot)) = usize::from(thoroughness)
            .checked_sub(1)
            .and_then(|i| THOROUGHNESS.get(i))
        else {
            return Vec::new();
        };
        let found: Vec<(f64, usize, Point, Point)> = self
            .secret_suspects(obs)
            .into_iter()
            .filter(|w| w.0 >= press && self.standable(w.2, false))
            .collect();
        found
            .into_iter()
            .map(|(score, li, stand, mid)| wall_objective(score, li, stand, mid, score >= shoot))
            .collect()
    }

    /// The walls a search for secrets might press, best first (one for each place behind):
    /// those with a `secret_score` the most thorough search goes to. This is the survey's
    /// score, not the rounds'. Her reach is as last brought up to date.
    fn secret_suspects(&mut self, obs: &Observation) -> Vec<(f64, usize, Point, Point)> {
        let reach = self.reach.clone();
        let known = self.knowledge.known_polys();
        let unreached = self.unreached_items(obs, &reach);
        let key = self.suspect_key(&reach, &known, &unreached, false);
        if let Some((_, found)) = self.secret_suspects.as_ref().filter(|(k, _)| *k == key) {
            return found.clone();
        }
        let mut best: BTreeMap<Behind, (f64, usize, Point, Point)> = BTreeMap::new();
        for (li, w) in self.wall_survey(obs) {
            let Wall::Suspect {
                signs,
                behind,
                stand,
                aim,
            } = w
            else {
                continue;
            };
            let score = signs.secret_score();
            let key = behind.unwrap_or(Behind::Line(li));
            if score >= THOROUGHNESS[2].0 && best.get(&key).is_none_or(|b| b.0 < score) {
                best.insert(key, (score, li, stand, aim));
            }
        }
        let mut found: Vec<(f64, usize, Point, Point)> = best.into_values().collect();
        found.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        self.secret_suspects = Some((key, found.clone()));
        found
    }

    /// What the walls' suspicion goes by, hashed: the same, the same walls suspected.
    fn suspect_key(
        &self,
        reach: &BTreeSet<usize>,
        known: &BTreeSet<usize>,
        unreached: &[Point],
        panic: bool,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let k = &self.knowledge;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        k.mapped.hash(&mut h);
        k.tried_walls.hash(&mut h);
        for (s, x) in &k.seen_heights {
            (s, x.key()).hash(&mut h);
        }
        k.last
            .as_ref()
            .and_then(|l| l.keys)
            .unwrap_or_default()
            .hash(&mut h);
        known.hash(&mut h);
        reach.hash(&mut h);
        for p in unreached {
            (p.0.to_bits(), p.1.to_bits()).hash(&mut h);
        }
        panic.hash(&mut h);
        h.finish()
    }

    /// Every wall she's mapped as the rubric sees it now, from where she can get to: its signs,
    /// or why it's none to try (`evil-boom secret-survey`).
    pub fn wall_survey(&self, obs: &Observation) -> Vec<(usize, crate::knowledge::model::Wall)> {
        let mesh = Arc::clone(&self.nav.mesh);
        let known = self.knowledge.known_polys();
        let unreached = self.unreached_items(obs, &self.reach);
        let places = Spots::new(known.difference(&self.reach).map(|&p| mesh.poly(p).center));
        let near = |q: Point, r: f64| places.near(q, r);
        self.knowledge
            .wall_survey(&self.reach, &unreached, Some(&near))
    }

    /// Items she's seen and can't get to (what a wall in front of one is suspected for).
    fn unreached_items(&self, obs: &Observation, reach: &BTreeSet<usize>) -> Vec<Point> {
        let mesh = &self.nav.mesh;
        let known = self.knowledge.known_polys();
        obs.things
            .iter()
            .flatten()
            .filter(|t| {
                matches!(
                    t.category,
                    "Health" | "Armor" | "Ammo" | "Weapon" | "Powerup" | "Key"
                )
            })
            .filter(|t| {
                mesh.poly_at((t.x, t.y))
                    .is_some_and(|p| known.contains(&p) && !reach.contains(&p))
            })
            .map(|t| (t.x, t.y))
            .collect()
    }

    /// The walls she suspects from where she can get to now, best first: (score, line, where
    /// to stand, the wall's middle). (`drive`'s walls.)
    pub fn suspected(
        &mut self,
        obs: &Observation,
        reach: &BTreeSet<usize>,
        panic: bool,
    ) -> Vec<(f64, usize, Point, Point)> {
        let mesh = Arc::clone(&self.nav.mesh);
        let known = self.knowledge.known_polys();
        let unreached = self.unreached_items(obs, reach);
        // The same answer again while nothing it goes by has changed: it's asked for with every
        // list of what she could do, and weighing every wall of the level each time is costly.
        let key = self.suspect_key(reach, &known, &unreached, panic);
        if let Some((_, found)) = self.suspects.as_ref().filter(|(k, _)| *k == key) {
            return found.clone();
        }
        let _whole = crate::debug::Timed::new("explorer.suspicious");
        let places = Spots::new(known.difference(reach).map(|&p| mesh.poly(p).center));
        let near = |q: Point, r: f64| places.near(q, r);
        let found = self
            .knowledge
            .suspicious(reach, &unreached, panic, Some(&near));
        self.suspects = Some((key, found.clone()));
        found
    }

    /// Is a door she set off that shuts and opens again by itself (close, wait 30s, open) still
    /// within its wait?
    fn reopens_soon(&self, obs: &Observation) -> bool {
        let m = &self.nav.map;
        self.knowledge.fired.iter().any(|f| {
            [16, 76].contains(&m.linedefs[f.line].special) && obs.tic - f.tic < REOPEN_TICS
        })
    }

    /// Not dropped lately (the longer, the more often it has been).
    pub(super) fn fresh(&self, o: &Objective, tic: i64) -> bool {
        let id = o.ident();
        let times = self.drop_count.get(&id).copied().unwrap_or(0);
        tic - self.dropped.get(&id).copied().unwrap_or(-1_000_000_000)
            > (self.patience * (RETRY_TICS * 2i64.pow((times - 1).clamp(0, 5) as u32)) as f64)
                as i64
    }

    /// Choose what to do next. The ordinary objectives first; then, with nothing found, one last
    /// resort after another, in this order, each tried only if the ones before found nothing:
    ///
    /// 1. the ordinary objectives, the safe ones and then the risky ones (`ordinary`);
    /// 2. what only a strafing run-jump gets to (`strafing_runs`);
    /// 3. the places she got stuck, another go (`stuck_places_again`);
    /// 4. a switch she can see, pressed from a floor that hurts (`switches_waded_for`), then
    ///    walls that might hide something (`suspect_walls`);
    /// 5. what was given up on lately, another go (`given_up_again`);
    /// 6. every wall round her (`every_wall`);
    /// 7. the level again, if whoever plays it would rather (`ExecutionHooks::before_exit`); a wait for
    ///    a door that opens again by itself;
    /// 8. the exit, where it was being held back (`held_back_exit`);
    /// 9. the run-jumps missed once (`missed_jumps_again`);
    /// 10. switches and walls from a floor that hurts, the health margin lifted
    ///     (`with_harm_allowed`);
    /// 11. a repeatable switch at hand that she knows, pressed again (`known_switches_again`).
    /// 12. the floor that hurts walked across where she hasn't been (`floors_waded_across`).
    /// 13. a drop she'd not come back from, into ground she knows, for a wall to try there
    ///     (`dead_ends_gone_into`).
    ///
    /// With nothing at all, she stands, and where she can get to is noted as a trap.
    pub(super) fn next(&mut self, obs: &Observation, hooks: &mut dyn Hooks) {
        let _timed = crate::debug::Timed::new("explorer.next");
        self.follower = None;
        let suited = self.knowledge.protected(obs.tic);
        if suited && !self.suited && self.route_refusals.short_of_health.is_some() {
            // A suit on: what cost too much a moment ago may not now, and its minute is short.
            self.log.push(format!(
                "tic {}: suit on: what cost too much gets another go",
                obs.tic
            ));
            self.dropped.clear();
            self.forget_no_routes();
            self.route_refusals.short_of_health = None;
        }
        self.suited = suited;
        if self.missed_jumps_in {
            self.set_jumps(false); // (the jumps missed once: out again, other ways first)
        }
        self.exits_offered = !self.exit_held_back;
        let perceive = self.knowledge.perceive;
        self.fallback = Default::default();
        self.from_dead_end = false;
        self.resort_wanted = None;
        self.route_refusals.short_legs.clear();
        // Record each fallback at its actual return, including attempts that pass after writing.
        macro_rules! attempt {
            ($rule:ident) => {{
                let found = self.$rule(obs, hooks);
                crate::decisions::trace::event(obs.tic, obs.me, "fallback", || {
                    serde_json::json!({"rule": stringify!($rule), "found": found})
                });
                found
            }};
        }
        let mut found = attempt!(ordinary);
        if !found {
            found = attempt!(strafing_runs);
        }
        if !found {
            found = attempt!(stuck_places_again);
        }
        if found {
            self.panic_tries = 0;
        }
        // A way on she knows of, turned down only for want of health, before the walls: a
        // round of walls is minutes, round after round, and a wall she only suspects is no
        // better a way on than one she has seen.
        if !found {
            found = attempt!(ways_on_hurt);
        }
        if !found {
            found = attempt!(way_on_by_legs);
        }
        if !found {
            found = attempt!(switches_waded_for);
        }
        if !found {
            found = attempt!(pads_come_out_on);
        }
        if !found {
            found = attempt!(lift_faces);
        }
        if !found && perceive && self.suspecting == Suspecting::No {
            found = attempt!(suspect_walls);
        }
        if !found {
            found = attempt!(given_up_again);
        }
        // With the exit there, held back for what's left: one round of the walls with little to go
        // on, then out. A press that turns up something to do starts another round.
        self.strong_only = self.exit_held_back && self.panic_tries >= PANIC_WALLS;
        if !found && perceive && (!self.exit_held_back || !self.exits_offered) {
            found = attempt!(every_wall);
        }
        self.suspecting = Suspecting::No;
        self.strong_only = false;
        if !found && self.exit_held_back && hooks.before_exit(self, obs) {
            self.log.push(format!(
                "tic {}: nothing else to do here: the level again, for what's left",
                obs.tic
            ));
            self.restart_wanted = true;
            self.current = None;
            return;
        }
        // Not out while a door she set off that shuts for a while and opens again by itself is
        // still shut: what's past it is still to do, and a player waits for it.
        if !found && self.exit_held_back && self.reopens_soon(obs) {
            if self.current.is_some() || !self.waiting_reopen {
                self.log.push(format!(
                    "tic {}: nothing else to do till a door opens again",
                    obs.tic
                ));
            }
            self.waiting_reopen = true;
            self.current = None;
            return;
        }
        if !found && self.waiting_reopen {
            // Open again: what was given up on while it was shut gets another go, the way through it
            // being back.
            self.waiting_reopen = false;
            self.retried = None;
            self.current = None;
            return;
        }
        if !found && self.exit_held_back {
            found = attempt!(held_back_exit);
        }
        if !found {
            found = attempt!(missed_jumps_again);
        }
        if !found {
            found = attempt!(with_harm_allowed);
        }
        if !found {
            found = attempt!(known_switches_again);
        }
        if !found {
            found = attempt!(floors_waded_across);
        }
        if !found {
            found = attempt!(dead_ends_gone_into);
        }
        // (a co-op game: out of things to do, the switches the others said they'd used are tried
        // after all. She was told they were used, not what they did: what moved is seen there)
        if !found && !self.knowledge.mates_used.is_empty() {
            self.knowledge.mates_used.clear();
            self.log.push(format!(
                "tic {}: nothing else to do: the switches the others used, seen to herself",
                obs.tic
            ));
        }
        if !found {
            found = attempt!(way_on_whatever);
        }
        if !found {
            found = attempt!(anything_whatever);
        }
        if !found {
            found = attempt!(hunt_whatever);
        }
        if found {
            self.nothing_since = None;
        } else {
            self.nothing_since.get_or_insert(obs.tic);
        }
        if !found {
            if self.current.is_some() {
                self.log
                    .push(format!("tic {}: nothing left to do", obs.tic));
            }
            self.current = None;
            // The exit out of reach too: where she can get from here is a trap, if it's where she has
            // started again from. Known for the next go.
            // Not with a way on turned down lately for want of health (not this tic only: turned
            // down again and again, what's left is given up a while and isn't asked about on
            // the last go round): that's no trap but her too hurt for what's left, and the level
            // again is the health for it. (E2M4: the blood before the exit, her at 12; marked a
            // trap, most of the level was kept out of on every go after.)
            /// a way on turned down for want of health this lately: no trap
            const HURT_LATELY: i64 = 60 * 35;
            let hurt = self
                .route_refusals
                .short_of_health
                .is_some_and(|t| obs.tic - t <= HURT_LATELY);
            self.trapped = (!hurt).then(|| (self.reach.clone(), obs.keys.unwrap_or_default()));
        }
    }

    /// May she take this last resort? (Held back: noted, the first this choice, for whoever
    /// directs her to ask about.)
    fn may(&mut self, r: Resort) -> bool {
        let ok = self
            .resorts
            .as_ref()
            .is_none_or(|allowed| allowed.contains(&r));
        if !ok {
            self.resort_wanted.get_or_insert(r);
        }
        ok
    }

    /// The best objective of those offered now: of the safe ones, else of the risky ones.
    fn safe_then_risky(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        self.new_ground_first(obs, hooks)
            || self.try_objectives(obs, SearchPass::Safe, hooks)
            || self.try_objectives(obs, SearchPass::Risky, hooks)
    }

    /// On instinct for whoever directs her (exploring `new`, the default): new ground, safe or
    /// risky (a crusher's stroke timed, a floor that hurts more), before going back over what
    /// she's done. On E2M2 a corridor of crushers stopped low was the only way on, risky; walls
    /// to search, every one of them, came first, for minutes. Never when she plays alone.
    fn new_ground_first(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if self.directed || self.resorts.is_none() || self.going_back == super::GoingBack::AsItComes
        {
            return false;
        }
        self.new_ground_only = true;
        let found = self.try_objectives(obs, SearchPass::Safe, hooks)
            || self.try_objectives(obs, SearchPass::Risky, hooks);
        self.new_ground_only = false;
        found
    }

    /// The ordinary objectives: the safe ones; then, where the exit is being held back but not
    /// for anything risky (`exit_before_risks`), the exit; then the risky ones.
    fn ordinary(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if self.new_ground_first(obs, hooks) {
            return true;
        }
        let mut found = self.try_objectives(obs, SearchPass::Safe, hooks);
        if !found && self.exit_held_back && self.exit_before_risks {
            // The exit is held back for everything else, but not for what she mightn't come back from:
            // with nothing safe left, it's out.
            self.hold_exits(false);
            self.log.push(format!(
                "tic {}: nothing safe left to do: for the exit",
                obs.tic
            ));
            found = self.try_objectives(obs, SearchPass::Safe, hooks);
        }
        found || self.try_objectives(obs, SearchPass::Risky, hooks)
    }

    /// Nothing else: what a strafing run-jump gets to, if the level has any.
    fn strafing_runs(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if !self.nav.jumps.iter().any(|j| j.strafe) || !self.may(Resort::Strafing) {
            return false;
        }
        self.fallback.strafing_allowed = true;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            self.log.push(format!(
                "tic {}: nothing else to do: strafing runs too",
                obs.tic
            ));
        } else {
            self.fallback.strafing_allowed = false;
        }
        found
    }

    /// The places she got stuck are given another go: two failures can be bad luck, or a goal
    /// that was the trouble rather than the way. Before the walls: a way she knows is a better
    /// bet than a guess at one. Once till she knows something more: stuck there again, it's the
    /// walls' turn.
    fn stuck_places_again(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        self.begin_stuck_retry(obs.tic) && self.safe_then_risky(obs, hooks)
    }

    /// Clear the recorded blocks once per knowledge summary, even if no route follows.
    fn begin_stuck_retry(&mut self, tic: i64) -> bool {
        let stuck: Vec<usize> = self
            .knowledge
            .stuck_at
            .iter()
            .filter(|&(_, &n)| n >= STUCK_TIMES)
            .map(|(&p, _)| p)
            .collect();
        if stuck.is_empty() {
            return false;
        }
        let known = self.knowledge.known_summary();
        if self.stuck_retried.as_ref() == Some(&known) || !self.may(Resort::StuckAgain) {
            return false;
        }
        self.stuck_retried = Some(known);
        self.log.push(format!(
            "tic {}: nothing else to do: the {} places she got stuck get another go",
            tic,
            stuck.len()
        ));
        for p in stuck {
            self.knowledge.note(Note::Stuck(p, STUCK_TIMES - 1));
        }
        true
    }

    /// Nothing else but walls: a switch she can see, pressed from a floor that hurts, with
    /// floor that doesn't to come back to. The health margin stands, and so does what's kept
    /// from being cut off (`usable`): only the rule that no switch is pressed from such a floor
    /// while there's other floor is lifted, before the walls and not after them. A switch
    /// someone built is a better guess at the way on than any plain wall. (Memento Mori MAP05:
    /// the way on is a lift called from a switch in a recess of the nukage moat. Seen in the
    /// first minutes, pressed in the 58th: every wall of the level came first.)
    fn switches_waded_for(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if !self.may(Resort::Harm) {
            return false;
        }
        self.fallback.wade_switches = true;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            self.log.push(format!(
                "tic {}: nothing else to do but walls: a switch from a floor that hurts",
                obs.tic
            ));
        } else {
            self.fallback.wade_switches = false;
        }
        found
    }

    /// Nothing else but the walls: the teleporters on the pads that other teleporters put her
    /// on. Such a pad's own lines most likely take her back where she came from, and back can
    /// be for good, so they wait for everything else she can get to, a switch waded for
    /// too; but they come before the walls, being the way back out of a far room as often.
    /// (TNT MAP07: the pad in the big yard goes back into the first one, which is shut by
    /// then; taken while a switch in the nukage was still to press, twenty minutes in.)
    fn pads_come_out_on(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        self.fallback.pads_back = true;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            self.log.push(format!(
                "tic {}: nothing else to do but walls: the teleporter on a pad she came out on",
                obs.tic
            ));
        } else {
            self.fallback.pads_back = false;
        }
        found
    }

    /// Nothing at all else: the floor that hurts, walked across where she hasn't been. What
    /// only walking sets off is found by walking, and a floor that hurts is otherwise never
    /// walked for the look of it. (Memento Mori MAP27: shut in a nukage hall whose way out
    /// is a door that a line across the hall's far end opens. Every wall pressed, then
    /// "nothing left to do", and stood there.)
    fn floors_waded_across(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if !self.may(Resort::Harm) {
            return false;
        }
        self.fallback.wade_floors = true;
        self.fallback.harm_allowed = true;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            self.log.push(format!(
                "tic {}: nothing else to do: across the floor that hurts, for what walking it sets off",
                obs.tic
            ));
        } else {
            self.fallback.wade_floors = false;
            self.fallback.harm_allowed = false;
        }
        found
    }

    /// Nothing at all else, and something still to try down a drop she'd not get back up
    /// from, into ground she knows all of: down she goes. That drop is refused while there's
    /// anything else, to keep what she has; with nothing else she has nothing to keep, and
    /// where she stands is as much a trap as where she'd land. (Memento Mori MAP21: two
    /// walls to try in a hall below, "a drop into somewhere with no way back and nothing
    /// there to try", stood above it till the level was begun again.)
    fn dead_ends_gone_into(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if !self.begin_dead_end_retry() {
            return false;
        }
        self.fallback.dead_ends_whatever = true;
        self.suspecting = Suspecting::EveryWall;
        let found = self.safe_then_risky(obs, hooks);
        self.suspecting = Suspecting::No;
        if found {
            self.log.push(format!(
                "tic {}: nothing else to do: down where there's no way back from, for what's left to try there",
                obs.tic
            ));
        } else {
            self.fallback.dead_ends_whatever = false;
        }
        found
    }

    /// Once per knowledge summary, reopen the goals and the routes to them together.
    fn begin_dead_end_retry(&mut self) -> bool {
        if !self.may(Resort::Harm) || !self.knowledge.perceive {
            return false;
        }
        // Once for what she knows: found nothing, there's nothing till she knows more.
        let known = self.knowledge.known_summary();
        if self.dead_ends_none.as_deref() == Some(known.as_str()) {
            return false;
        }
        self.dead_ends_none = Some(known);
        // (what was turned down a moment ago for being such a drop is asked about again)
        self.dropped.clear();
        self.forget_no_routes();
        true
    }

    /// Nothing else: walls that might hide something, pressed in turn. Leaves `suspecting` at
    /// `Walls` for the tiers after it, as `next` expects.
    fn suspect_walls(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        self.out_of_options.get_or_insert(obs.tic);
        self.suspecting = Suspecting::Walls;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            self.panic_tries = 0;
            self.log
                .push(format!("tic {}: nothing else to do: trying walls", obs.tic));
        }
        found
    }

    /// Nothing else: what was given up on lately gets another go with its wait cut short (it may
    /// have been dropped only because the way was shut a while). Once till she knows something
    /// more, not after each wall pressed that did nothing: that would throw goals out of reach
    /// back in every time, seconds of planning each.
    fn given_up_again(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        crate::decisions::trace::event(obs.tic, obs.me, "retry_dropped", || {
            serde_json::json!({"dropped": format!("{:?}", self.dropped),
                "retried": self.retried, "suspecting": format!("{:?}", self.suspecting)})
        });
        if !self.begin_dropped_retry(obs.tic) {
            return false;
        }
        let found = self.safe_then_risky(obs, hooks);
        crate::decisions::trace::event(obs.tic, obs.me, "retry_searched", || {
            serde_json::json!({"found": found, "dropped": format!("{:?}", self.dropped),
                "retried": self.retried, "suspecting": format!("{:?}", self.suspecting)})
        });
        found
    }

    /// Spend this retry before ranking again. Its knowledge stamp and cleared waits survive
    /// an unsuccessful search. The lifetime drop counts and no-route evidence stay in place.
    fn begin_dropped_retry(&mut self, tic: i64) -> bool {
        if self.dropped.is_empty() {
            return false;
        }
        let known = self.knowledge.known_summary();
        if self.retried.as_ref() == Some(&known) {
            return false;
        }
        self.retried = Some(known);
        self.log.push(format!(
            "tic {}: nothing else to do: the {} things given up on lately get another go",
            tic,
            self.dropped.len()
        ));
        self.dropped.clear();
        self.suspecting = Suspecting::No;
        true
    }

    /// And nothing to try either: is there a way out of here at all? Every wall round her,
    /// nearest first, as a player in a pit with no way out would.
    fn every_wall(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if !self.may(Resort::EveryWall) {
            return false;
        }
        self.suspecting = Suspecting::EveryWall;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            // Counted: walls with no more to go on than one weak sign. Those with more are all pressed.
            if self
                .current
                .as_ref()
                .is_some_and(|o| o.suspicion <= SUSPICION_MIN)
            {
                self.panic_tries += 1;
            }
            self.log.push(format!(
                "tic {}: nothing at all to do: pressing every wall round here",
                obs.tic
            ));
        }
        found
    }

    /// The exit, which was being held back for everything else.
    fn held_back_exit(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        // (directed, held back only with a way out she knows: none known, nothing to ask about)
        if self.resorts.is_some() && self.knowledge.exits().is_empty() || !self.may(Resort::Exit) {
            return false;
        }
        self.log
            .push(format!("tic {}: nothing else to do: for the exit", obs.tic));
        self.exits_offered = true;
        self.safe_then_risky(obs, hooks)
    }

    /// The run-jumps missed once (left out since) get another go, if there are any.
    fn missed_jumps_again(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if !self
            .knowledge
            .missed_jumps
            .values()
            .any(|&n| n < JUMP_MISSES)
            || !self.may(Resort::MissedJumps)
        {
            return false;
        }
        self.log.push(format!(
            "tic {}: nothing else to do: the jumps missed once get another go",
            obs.tic
        ));
        self.set_jumps(true);
        self.safe_then_risky(obs, hooks)
    }

    /// Nothing ordinary left: the face of a lift she has watched go down and come back,
    /// pressed from the floor below, though she could drop off its top (a crate in the
    /// middle of a room is no wall from above). A better bet than a wall she only suspects;
    /// offered with the rest, a press that took her another way cost 4 exits of the test's
    /// 544 runs, all to fights. (TNT MAP22's sector 99: dropped off it into the pocket it
    /// stands over, its face the one way out, she was stranded for the hour.)
    fn lift_faces(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        self.fallback.lift_faces = true;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            self.log.push(format!(
                "tic {}: nothing else to do: the face of a lift she's seen move",
                obs.tic
            ));
        } else {
            self.fallback.lift_faces = false;
        }
        found
    }

    /// Nothing at all, and about to stand: a repeatable switch at hand (`SWITCH_AT_HAND`; not
    /// a door) that she knows the working of is pressed again, as anyone shut in with a
    /// switch in front of her presses it. What she
    /// knows of it may not be all it does, or all it did that time: a press does nothing to
    /// a floor already moving. (E1M5: two pillars on one tag, hers held half up by her own
    /// head under the ledge and still rising as she pressed; the other, at rest, went down,
    /// and that was what the switch did, learned. Up on hers with the switch in front of
    /// her, a minute stood, and the level again.) Once something has moved since she
    /// last pressed it and come to rest: into the same stillness a press does the same
    /// nothing.
    ///
    /// Not till she has stood a few seconds with nothing: "nothing to do" is often only a
    /// floor she set going not there yet, and a press into that is ignored, or sets it going
    /// back (E1M5 again: the pillar's switch pressed a second after itself, her on the pillar
    /// coming down; run after run that got out, stranded).
    fn known_switches_again(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if !self.stood_without_a_goal(obs.tic) {
            return false;
        }
        self.fallback.known_again = true;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            self.log.push(format!(
                "tic {}: nothing else to do: a switch she knows, again",
                obs.tic
            ));
        } else {
            self.fallback.known_again = false;
        }
        found
    }

    /// The explorer has been without a goal for the full three-second wait.
    fn stood_without_a_goal(&self, tic: i64) -> bool {
        const WAIT: i64 = 3 * 35;
        self.nothing_since.is_some_and(|since| tic - since >= WAIT)
    }

    /// Nothing at all else, walls and all: a switch pressed from a floor that hurts is the only
    /// way on left, and shut in already, what it might shut is no worse than staying. The health
    /// margin is lifted for this pass (`harm_ok`).
    ///
    /// What the passes before refused this very think gets this pass too: it was refused under
    /// the margin that this pass lifts. Only what had no route, though, not what was dropped as
    /// gone (a monster hunted and not there): that would be taken up and dropped again every
    /// tic, each think routing every wall afresh.
    fn with_harm_allowed(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if !self.may(Resort::Harm) {
            return false;
        }
        self.retry_refused_routes(obs.tic);
        self.fallback.harm_allowed = true;
        // The walls too, every one round her: left out of this pass, a wall refused under the
        // margin would never be tried with the margin lifted.
        if self.knowledge.perceive {
            self.suspecting = Suspecting::EveryWall;
        }
        let found = self.safe_then_risky(obs, hooks);
        self.suspecting = Suspecting::No;
        if found {
            self.log.push(format!(
                "tic {}: nothing else to do: switches and walls from a floor that hurts",
                obs.tic
            ));
        }
        self.from_dead_end = found;
        if !found {
            self.fallback.harm_allowed = false;
        }
        found
    }

    /// The ways on she knows of (a line to set off, a look into somewhere she hasn't seen) that
    /// were turned down for want of health, the margin lifted for those alone: only a way that
    /// would take all she has is refused. With nothing else to do but press walls, healing
    /// there's no way to isn't waited for.
    fn ways_on_hurt(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if self.route_refusals.short_of_health.is_none() || !self.may(Resort::Harm) {
            return false;
        }
        self.retry_refused_routes(obs.tic);
        self.fallback.harm_allowed = true;
        self.fallback.harm_ways_only = true;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            self.log.push(format!(
                "tic {}: nothing else to do but walls: a way on she was too hurt for",
                obs.tic
            ));
        } else {
            self.fallback.harm_allowed = false;
            self.fallback.harm_ways_only = false;
        }
        found
    }

    /// A way on of several legs (switch after switch, each a trip over a floor that hurts),
    /// turned down for costing more health than she has: the furthest of its switches she can
    /// get to with enough health left, by itself. That much is then weighed for what it is, and
    /// after it she's where she can heal and think again, as when she found the switches one at
    /// a time. Priced whole, a way she had walked a leg at a time
    /// in the lives before was refused for good once she knew all of it, with her health full
    /// and nothing that could raise it (E2M6: four switches across the courtyard, 107 of her
    /// 100, and "nothing left to do" for the rest of the hour).
    ///
    /// Each switch once a life: pressed again into the same refusal, it's the same press for
    /// ever.
    fn way_on_by_legs(&mut self, obs: &Observation, _hooks: &mut dyn RankingHooks) -> bool {
        if self.route_refusals.short_of_health.is_none() || !self.may(Resort::Harm) {
            return false;
        }
        // A route probe can remember another switch. Only search the batch we started with.
        let legs = std::mem::take(&mut self.route_refusals.short_legs);
        self.fallback.harm_allowed = true;
        self.fallback.harm_ways_only = true;
        let Some((o, steps)) = self.shortest_untaken_leg(obs, legs) else {
            self.fallback.harm_allowed = false;
            self.fallback.harm_ways_only = false;
            return false;
        };
        if let Some(line) = o.trigger.as_ref().map(|t| t.line) {
            self.legs_taken.insert((self.knowledge.lives, line));
        }
        self.log.push(format!(
            "tic {}: nothing else to do but walls: a way on too much for her health, a leg at a time",
            obs.tic
        ));
        self.start(obs, o, steps);
        true
    }

    /// Compare the routes in discovery order. Equal lengths keep the earlier switch.
    fn shortest_untaken_leg(
        &mut self,
        obs: &Observation,
        legs: Vec<TriggerLine>,
    ) -> Option<(Objective, Vec<Step>)> {
        let pos = obs.pos();
        let mut best: Option<(f64, Objective, Vec<Step>)> = None;
        for t in legs {
            if self.legs_taken.contains(&(self.knowledge.lives, t.line)) {
                continue;
            }
            let mut o = Objective::new(
                Kind::Switch,
                self.nav.activation_point(&t, pos, &self.reach),
                format!("line {} on the way (a leg at a time)", t.line),
            );
            o.trigger = Some(t);
            // (over floors that hurt, knowingly: there's nothing safe left that this waits on)
            o.risky = true;
            if let Some(steps) = self.route_to(&o, obs).filter(|st| !st.is_empty()) {
                let length = route_length(&steps);
                if best.as_ref().is_none_or(|b| length < b.0) {
                    best = Some((length, o, steps));
                }
            }
        }
        best.map(|(_, objective, steps)| (objective, steps))
    }

    /// Nothing at all left, every resort tried, and stood a few seconds with it: a way on she
    /// knows (a line to set off, a look into somewhere she hasn't seen) is taken whatever it's
    /// reckoned to cost her. The reckoning is a guess at a floor's hits, and what it guards
    /// against is a death; standing where she is for the rest of the level is worse than
    /// one, and is all that's left. (E2M6 again: hurt, the next switch alone more than she
    /// had to spare, nothing she could get to that heals, and an hour stood.)
    fn way_on_whatever(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if self.route_refusals.short_of_health.is_none()
            || !self.may(Resort::Harm)
            || !self.stood_without_a_goal(obs.tic)
        {
            return false;
        }
        self.retry_refused_routes(obs.tic);
        self.fallback.harm_allowed = true;
        self.fallback.harm_ways_only = true;
        self.fallback.harm_whatever = true;
        let found = self.safe_then_risky(obs, hooks);
        if found {
            self.log.push(format!(
                "tic {}: nothing left to do but stand: a way on, whatever it costs her",
                obs.tic
            ));
        } else {
            self.fallback.harm_allowed = false;
            self.fallback.harm_ways_only = false;
            self.fallback.harm_whatever = false;
        }
        found
    }

    /// And no way on she knows of either: anything she hasn't tried, a wall she suspects, any
    /// wall round her, whatever it's reckoned to cost her. She may well die of it; she dies
    /// knowing what it was, and the level again has that. Stood where she is she learns
    /// nothing, and the hour goes. (The maintainer's rule, from Doom II MAP29 watched: down in
    /// the lava and out onto a ledge at 24 health, a switch there raising a bridge, the
    /// bridge's sides plain marble and never pressed; every wall left cost 2 to 12 of her
    /// health against a margin of 20, 56 refusals, and 49 minutes stood on her last life.)
    fn anything_whatever(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if self.route_refusals.health_refused.is_empty()
            || !self.may(Resort::Harm)
            || !self.stood_without_a_goal(obs.tic)
        {
            return false;
        }
        // Once for what she knows: found nothing, there's nothing till she knows more.
        let known = self.knowledge.known_summary();
        if self.anything_none.as_deref() == Some(known.as_str()) {
            return false;
        }
        // Back in: what was turned down for her health, and only that. (Everything she'd
        // given up let back in, each time: a way planned afresh to the whole list, every
        // five seconds she stood with nothing to do, whatever she stood for. Doom II MAP22
        // waiting on a door: 68 times in six minutes, a walk of 12 to look at nothing each
        // time, and half an hour of the machine for the one run.)
        let back = &self.route_refusals.health_refused;
        self.dropped.retain(|id, _| !back.contains(id));
        self.fallback.harm_allowed = true;
        self.fallback.harm_ways_only = false;
        self.fallback.harm_whatever = true;
        self.fallback.harm_anything = true;
        let mut found = false;
        for suspecting in [Suspecting::Walls, Suspecting::EveryWall] {
            self.suspecting = suspecting;
            found = self.safe_then_risky(obs, hooks);
            if found {
                break;
            }
        }
        self.suspecting = Suspecting::No;
        // (and what she's now gone for was turned down for her health, or this isn't the
        // resort's to take: something else that happened to be free is the ordinary passes')
        if found
            && let Some(o) = &self.current
            && self.route_refusals.health_refused.remove(&o.ident())
        {
            self.log.push(format!(
                "tic {}: nothing left to do but stand: anything she hasn't tried, whatever it costs her",
                obs.tic
            ));
        } else {
            self.fallback.harm_allowed = false;
            self.fallback.harm_whatever = false;
            self.fallback.harm_anything = false;
            if !found {
                self.anything_none = Some(known);
            }
        }
        found
    }

    /// And nothing of that either: a monster she knows of and where she last saw it, gone
    /// for though it's more than she'd take on. A hunt is passed over as dangerous while
    /// there's anything else; with nothing else it is all there is, and on a level that ends
    /// with something's death it is the way out. (Doom E2M8, HMP, her third life: the
    /// Cyberdemon the far side of the arena and not coming, given up as out of reach, the
    /// walls all pressed, "nothing left to do" at 794 s and stood to the hour. The same rule
    /// as `anything_whatever`: better dead of trying than stood.)
    fn hunt_whatever(&mut self, obs: &Observation, hooks: &mut dyn RankingHooks) -> bool {
        if !self.may(Resort::Harm) || !self.stood_without_a_goal(obs.tic) {
            return false;
        }
        self.dare_hunts = true;
        let found = self.try_objectives(obs, SearchPass::Safe, hooks);
        self.dare_hunts = false;
        if found {
            self.log.push(format!(
                "tic {}: nothing left to do but stand: after what she'd keep clear of",
                obs.tic
            ));
        }
        found
    }

    /// Take up the best objective there's a route to: of the nearest few as the crow flies, the
    /// one nearest by the way there (teleporters and lifts make those very different).
    fn try_objectives(
        &mut self,
        obs: &Observation,
        pass: SearchPass,
        hooks: &mut dyn RankingHooks,
    ) -> bool {
        for _ in 0..3 {
            let ranked = self.ranked(obs, pass, hooks);
            crate::decisions::trace::event(
                obs.tic,
                obs.me,
                "ranking_pass",
                || serde_json::json!({"pass": format!("{pass:?}"), "candidates": ranked.len()}),
            );
            let debug = self
                .debug_tics
                .is_some_and(|(a, b)| (a..=b).contains(&obs.tic));
            let first_ranked = if debug {
                ranked.first().map(|o| o.label.clone())
            } else {
                None
            };
            if debug {
                for o in ranked.iter().skip(COMPARED) {
                    self.log.push(format!(
                        "  (not compared) '{}' at ({:.0}, {:.0}), priority {}",
                        o.label,
                        o.goal.0,
                        o.goal.1,
                        o.priority()
                    ));
                }
            }
            let Shortlist {
                options,
                rest,
                stock_pool,
                exit_first,
            } = self.shortlist(ranked);
            if options.is_empty() {
                return false;
            }
            let mut routed = self.probe_shortlist(obs, options, exit_first, hooks, debug);
            if routed.is_empty() {
                continue;
            }
            let mut reason = "first reachable by priority tier and weighted route length";
            if self.prefer_untried_teleporter(obs, &mut routed, &rest) {
                reason = "try the teleporter before its approach is lost";
            }
            if self.prefer_nearby_pickup(obs, &mut routed, &rest, hooks) {
                reason = "pickup nearer by route than the priority objective";
            }
            if self.stock_before_exit(obs, &mut routed, &rest, &stock_pool, hooks) {
                reason = "shortest supply route before leaving the level";
            }
            if let Some(first) = first_ranked {
                self.log.push(format!(
                    "  (route choice) '{}' from first-ranked '{first}': {reason}",
                    routed[0].obj.label
                ));
            }
            self.commit_route(obs, routed);
            return true;
        }
        false
    }

    fn shortlist(&self, ranked: Vec<Objective>) -> Shortlist {
        // (what's wanted only to take on to another level: not a choice of hers till the
        // exit's first, then weighed against it; unless supplies are what she's after)
        let supplies = self.focus == super::Focus::Supplies;
        let (stock_pool, ranked): (Vec<Objective>, Vec<Objective>) =
            ranked.into_iter().partition(|o| {
                o.stock_only
                    && !(supplies && o.thing.is_none_or(|t| self.focus_things.contains(&t)))
            });
        // The exit first of all, except for something she needs that's nearer by the way than it
        // is: those are compared with it too, by their ways. A level she knows the whole of is
        // otherwise the exit from its first tic, walked for with what she started with.
        let exit_first = ranked.first().is_some_and(|o| o.kind == Kind::Exit);
        let before_exit = |o: &Objective| o.kind == Kind::Item && (o.needed || o.urgent);
        let mut rest = ranked;
        let mut options: Vec<Objective> = rest.drain(..COMPARED.min(rest.len())).collect();
        if exit_first {
            let (keep, put_back): (Vec<Objective>, Vec<Objective>) = options
                .into_iter()
                .partition(|o| o.kind == Kind::Exit || before_exit(o));
            options = keep;
            rest.splice(0..0, put_back);
            let more = COMPARED + 1 - options.len().min(COMPARED);
            for _ in 0..more {
                let Some(i) = rest.iter().position(before_exit) else {
                    break;
                };
                options.push(rest.remove(i));
            }
        }
        Shortlist {
            options,
            rest,
            stock_pool,
            exit_first,
        }
    }

    fn probe_shortlist(
        &mut self,
        obs: &Observation,
        options: Vec<Objective>,
        exit_first: bool,
        hooks: &mut dyn RankingHooks,
        debug: bool,
    ) -> Vec<RoutedObjective> {
        let mut routed: Vec<RoutedObjective> = Vec::new();
        for obj in options {
            let route = self.route_to(&obj, obs);
            if debug {
                let how = route.as_ref().map_or_else(
                    || "no route".to_string(),
                    |st| format!("{:.0} ({} steps)", route_length(st), st.len()),
                );
                self.log.push(format!(
                    "  option '{}' at ({:.0}, {:.0}), priority {}: {how}",
                    obj.label,
                    obj.goal.0,
                    obj.goal.1,
                    obj.priority()
                ));
            }
            match route {
                Some(steps) if !steps.is_empty() => {
                    let length = route_length(&steps);
                    let mut obj = obj;
                    if let Some(w) = obj.worth.filter(|&w| length > w) {
                        self.log.push(format!("tic {}: '{}' not worth {length:.0} to get to (at most {w:.0}): in its turn", obs.tic, obj.label));
                        obj.urgent = false;
                        obj.needed = false;
                        obj.worth = None;
                        obj.label = obj
                            .label
                            .trim_end_matches(WHILE_OPEN)
                            .trim_end_matches(" right away")
                            .to_string();
                    }
                    // A wall given up on before counts as twice as far for each time.
                    let tries = obj.wall.map_or(1.0, |w| {
                        2f64.powi(self.wall_drops.get(&w).copied().unwrap_or(0))
                    });
                    let needed = obj.nearer() < 1.0;
                    let weighed = hooks.weigh(obs, &obj) * obj.nearer();
                    routed.push(RoutedObjective {
                        cost: length * obj.kind.weight() * tries * weighed,
                        obj,
                        steps,
                    });
                    if needed && !exit_first {
                        // (something she needs, with a way: taken against what was
                        // nearer still, and no ways looked for to what's further. A way
                        // looked for to each of the four, those with none are put off,
                        // and that alone cost 16 exits of 461)
                        break;
                    }
                }
                _ => self.drop_no_route(&obj, obs),
            }
        }
        routed.sort_by(|a, b| {
            (a.obj.tier(), a.cost)
                .partial_cmp(&(b.obj.tier(), b.cost))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        routed
    }

    fn prefer_untried_teleporter(
        &mut self,
        obs: &Observation,
        routed: &mut Vec<RoutedObjective>,
        rest: &[Objective],
    ) -> bool {
        // Not over a line she knows takes the floor from before a teleporter she hasn't been
        // through, while there's a way to the teleporter: that first. (TNT MAP07: landed by
        // the pad on the block she'd learned a life before sinks for good, she went back
        // over its line for armour, and the way out of the yard was gone again.)
        if routed[0].obj.kind != Kind::Exit
            && let Some(li) = self.spoils_teleporter(obs, &routed[0].steps)
        {
            let is = |o: &Objective| {
                o.kind == Kind::Teleporter
                    && o.trigger.as_ref().is_some_and(|t| t.line == li as i64)
            };
            let mut at = routed.iter().position(|r| is(&r.obj));
            if at.is_none()
                && let Some(obj) = rest.iter().find(|o| is(o)).cloned()
                && let Some(steps) = self.route_to(&obj, obs).filter(|st| !st.is_empty())
                && self.spoils_teleporter(obs, &steps).is_none()
            {
                routed.push(RoutedObjective {
                    cost: route_length(&steps),
                    obj,
                    steps,
                });
                at = Some(routed.len() - 1);
            }
            if let Some(i) = at {
                self.log.push(format!(
                    "tic {}: '{}' goes over a line that takes the floor from before a teleporter not tried (line {li}): that first",
                    obs.tic, routed[0].obj.label
                ));
                routed.swap(0, i);
                return true;
            }
        }
        false
    }

    fn prefer_nearby_pickup(
        &mut self,
        obs: &Observation,
        routed: &mut Vec<RoutedObjective>,
        rest: &[Objective],
        hooks: &mut dyn RankingHooks,
    ) -> bool {
        // And on the way to anything that comes first for what it is (the exit, a gun, a keyed
        // door), what she'd pick up that's nearer by the way than it is had first. Blind, she has
        // what lies about by the time she knows of anything far; knowing the level, she'd walk past
        // it for the far thing. Not before something urgent.
        if routed[0].obj.priority() < 2 && !routed[0].obj.urgent {
            let far = routed[0].cost;
            let pos = obs.pos();
            let mut near: Vec<usize> = (0..rest.len())
                .filter(|&i| rest[i].kind == Kind::Item && dist(rest[i].goal, pos) < far)
                .collect();
            near.sort_by(|&a, &b| dist(rest[a].goal, pos).total_cmp(&dist(rest[b].goal, pos)));
            for i in near.into_iter().take(ON_THE_WAY) {
                let obj = rest[i].clone();
                if let Some(steps) = self.route_to(&obj, obs).filter(|st| !st.is_empty()) {
                    let weighed = route_length(&steps) * obj.kind.weight() * hooks.weigh(obs, &obj);
                    routed.push(RoutedObjective {
                        cost: weighed,
                        obj,
                        steps,
                    });
                }
            }
            if let Some(i) = (1..routed.len())
                .filter(|&i| routed[i].obj.kind == Kind::Item && routed[i].cost < far)
                .min_by(|&a, &b| routed[a].cost.total_cmp(&routed[b].cost))
            {
                routed.swap(0, i);
                return true;
            }
        }
        false
    }

    fn stock_before_exit(
        &mut self,
        obs: &Observation,
        routed: &mut Vec<RoutedObjective>,
        rest: &[Objective],
        stock_pool: &[Objective],
        hooks: &mut dyn RankingHooks,
    ) -> bool {
        // Going on to another level: before the exit, everything she'd take with her that she
        // can get to, the nearest by her way each time, then the exit. (The nearest few as the
        // crow flies are routed, down the list till a few have ways: the nearest by her way is
        // among them. An exit she's sent to isn't chosen here: it's taken as it's given.)
        if routed[0].obj.kind == Kind::Exit && self.exit_first.is_none() {
            self.exit_first = Some(obs.tic);
        }
        // (her done with the level but for leaving: the exit her choice, and seen in this life,
        // not only known from one before)
        if hooks.stocking() && routed[0].obj.kind == Kind::Exit && self.exit_seen_this_life() {
            let pos = obs.pos();
            let mut stock: Vec<&Objective> = rest
                .iter()
                .filter(|o| o.stock)
                .chain(stock_pool.iter())
                .collect();
            stock.sort_by(|a, b| dist(a.goal, pos).total_cmp(&dist(b.goal, pos)));
            let stock: Vec<Objective> = stock.into_iter().cloned().collect();
            let mut ways = routed.iter().filter(|r| r.obj.stock).count();
            // (at most so many tried for a way, those with none dropped as any is)
            for obj in stock.into_iter().take(2 * STOCK_TRIES) {
                if ways >= STOCK_TRIES {
                    break;
                }
                if let Some(steps) = self.route_to(&obj, obs).filter(|st| !st.is_empty()) {
                    let weighed = route_length(&steps) * obj.kind.weight() * hooks.weigh(obs, &obj);
                    routed.push(RoutedObjective {
                        cost: weighed,
                        obj,
                        steps,
                    });
                    ways += 1;
                }
            }
            if let Some(i) = (1..routed.len())
                .filter(|&i| routed[i].obj.stock)
                .min_by(|&a, &b| {
                    route_length(&routed[a].steps).total_cmp(&route_length(&routed[b].steps))
                })
            {
                self.log.push(format!(
                    "tic {}: going on: '{}' before the exit",
                    obs.tic, routed[i].obj.label
                ));
                self.stock_chosen.push(routed[i].obj.label.clone());
                routed.swap(0, i);
                return true;
            }
        }
        false
    }

    /// The winning route has already been planned. The journal uses the same comparison.
    fn commit_route(&mut self, obs: &Observation, mut routed: Vec<RoutedObjective>) {
        self.journal.selection(obs.me, || crate::decisions::Record {
            options: routed
                .iter()
                .map(|r| (r.obj.label.clone(), r.cost))
                .collect(),
            ..crate::decisions::Record::new(obs.tic, "objective", routed[0].obj.label.clone())
        });
        let winner = routed.swap_remove(0);
        self.start(obs, winner.obj, winner.steps);
    }

    /// A teleporter she hasn't been through that this way would lose her: it goes over a
    /// walk-over line she knows lowers, for good, the floor the teleporter's line is stepped
    /// over from, to where the line's no step she can take. (Its line.)
    fn spoils_teleporter(&self, obs: &Observation, steps: &[Step]) -> Option<usize> {
        let (k, nav) = (&self.knowledge, &self.nav);
        let pads: Vec<(usize, usize, usize)> = k
            .teleporters()
            .into_iter()
            .filter(|li| !k.teleports.contains_key(li))
            .filter_map(|li| match nav.map.sides(li) {
                (Some(f), Some(b)) => Some((li, f, b)),
                _ => None,
            })
            .collect();
        if pads.is_empty() {
            return None;
        }
        let states = self.states();
        let over =
            |a: &[Heights], b: &[Heights]| a.iter().any(|&x| b.iter().any(|&y| can_cross(x, y)));
        let mut way = vec![obs.pos()];
        way.extend(
            steps
                .iter()
                .filter_map(|st| st.path.as_ref())
                .flat_map(|p| p.waypoints.iter().flatten().copied()),
        );
        for (t, sectors) in k.known_triggers() {
            let Some(line) = t.linedef() else { continue };
            if !t.info.trigger.walked() || !t.permanent() {
                continue;
            }
            let (a, b) = nav.map.line_seg(line);
            if !way.windows(2).any(|w| segments_cross(w[0], w[1], a, b)) {
                continue;
            }
            let effects = nav.effects_now(&t, &states);
            for &(li, f, back) in &pads {
                if !sectors.contains(&f) || !over(&states[f], &states[back]) {
                    continue;
                }
                if effects
                    .iter()
                    .any(|(s, hs)| *s == f && !hs.is_empty() && !over(hs, &states[back]))
                {
                    return Some(li);
                }
            }
        }
        None
    }

    /// Set about `obj` by `steps` (its route).
    pub(super) fn start(&mut self, obs: &Observation, obj: Objective, steps: Vec<Step>) {
        self.since = obs.tic;
        self.end_why = None;
        self.end_kind = EndKind::Plain;
        // Time to do it: walking the route, and some.
        self.allowed = GIVE_UP_TICS.max((route_length(&steps) / ROUTE_SPEED) as i64 + ROUTE_SLACK);
        self.exits_seen = self.knowledge.exits().len();
        let n = steps.len();
        // How far it is, as the crow flies and along the way: for reading a run's ordering.
        let (along, straight) = (route_length(&steps), dist(obs.pos(), obj.goal));
        crate::decisions::trace::event(obs.tic, obs.me, "route_start", || {
            serde_json::json!({
                "objective": obj.label, "kind": format!("{:?}", obj.kind), "steps": n,
                "goal": obj.goal, "along": along, "straight": straight
            })
        });
        let states = self.states();
        let view = self.view();
        crate::decisions::trace::event(obs.tic, obs.me, "route_steps", || {
            steps
                .iter()
                .map(|s| {
                    (
                        &s.label,
                        s.action.name(),
                        s.trigger.as_ref().map(|t| t.line),
                        s.path.as_ref().map(|p| (&p.polys, &p.waypoints)),
                    )
                })
                .collect::<Vec<_>>()
        });
        let mut follower = RouteFollower::new(
            view,
            steps,
            obs.keys.unwrap_or_default(),
            Some(states),
            false,
            obs.tic,
        );
        follower.fired.extend(self.spent_once()); // (its replans: not by them either)
                                                  // The practice pass: nothing can hurt her, a barrel's blast neither.
        follower.mortal = self.knowledge.mortal && !self.knowledge.immune;
        self.follower = Some(follower);
        self.follower_seen = 0;
        self.log.push(format!(
            "tic {}: {} ({n} steps, {along:.0} along, {straight:.0} straight) | {}",
            obs.tic,
            obj.label,
            self.knowledge.summary()
        ));
        if let Some(li) = obj
            .trigger
            .as_ref()
            .filter(|_| obj.kind == Kind::Switch)
            .and_then(TriggerLine::linedef)
        {
            self.pressed_knowing
                .insert(li, self.knowledge.known_summary());
        }
        self.current = Some(obj.into());
    }

    /// Set about this objective now, whatever she'd have chosen (evil-boom drive: what if she had?).
    /// False if she has no route to it.
    pub fn take(&mut self, obs: &Observation, obj: Objective) -> bool {
        match self.route_to(&obj, obs) {
            Some(steps) if !steps.is_empty() => {
                self.start(obs, obj, steps);
                true
            }
            _ => false,
        }
    }
}

/// Pressing a suspected wall (line `li`, `score` its suspicion) from `stand`, facing `mid`; `round`:
/// searched for (bumped, shot too), not just tried on the way.
pub(super) fn wall_objective(
    score: f64,
    li: usize,
    stand: Point,
    mid: Point,
    round: bool,
) -> Objective {
    let mut o = Objective::new(
        Kind::Wall,
        stand,
        format!("try the wall (line {li}, {score:.1})"),
    );
    o.look_at = Some(mid);
    o.wall = Some(li);
    o.suspicion = score;
    o.round = round;
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        knowledge::{explorer::NoHooks, model::Knowledge},
        test_support::{observed_room, Wall},
    };

    #[test]
    fn ranking_keeps_hook_order_stable_ties_and_teammate_claims() {
        #[derive(Default)]
        struct Offers(Vec<String>);
        impl RankingHooks for Offers {
            fn wanted(
                &mut self,
                _: &Explorer,
                _: &Observation,
                _: &BTreeSet<usize>,
                pos: Point,
            ) -> Vec<Objective> {
                self.0.push("wanted".into());
                [("east", 96.0), ("west", -96.0)]
                    .into_iter()
                    .map(|(name, dx)| Objective::new(Kind::Item, (pos.0 + dx, pos.1), name))
                    .collect()
            }
            fn dangerous(&mut self, _: &Observation, o: &Objective) -> bool {
                if o.kind == Kind::Item {
                    self.0.push(format!("danger {}", o.label));
                }
                false
            }
            fn weigh(&mut self, _: &Observation, o: &Objective) -> f64 {
                if o.kind == Kind::Item {
                    self.0.push(format!("weigh {}", o.label));
                }
                1.0
            }
        }
        let (nav, obs) = observed_room([Wall::PLAIN; 4]);
        let mut known = Knowledge::new(nav.clone(), false, false);
        known.mapped.extend(0..4);
        known.seen_front.extend(0..4);
        known.sectors.insert(0);
        let mut x = Explorer::new(nav, known);
        x.sense(&obs, None);
        for pass in [SearchPass::Safe, SearchPass::Risky] {
            for claimed in [false, true] {
                x.claimed.clear();
                if claimed {
                    x.claimed.push((Kind::Item, (obs.x + 96.0, obs.y), None));
                }
                let mut hooks = Offers::default();
                let items: Vec<_> = x
                    .ranked(&obs, pass, &mut hooks)
                    .into_iter()
                    .filter(|o| o.kind == Kind::Item)
                    .map(|o| o.label)
                    .collect();
                let suffix = if pass.risky() { " (risky)" } else { "" };
                let mut expected = vec![
                    "wanted".into(),
                    format!("danger east{suffix}"),
                    format!("danger west{suffix}"),
                ];
                if !claimed {
                    expected.push(format!("weigh east{suffix}"));
                }
                expected.push(format!("weigh west{suffix}"));
                assert_eq!(hooks.0, expected);
                let names: Vec<_> = if claimed {
                    vec!["west"]
                } else {
                    vec!["east", "west"]
                };
                assert_eq!(
                    items,
                    names
                        .iter()
                        .map(|n| format!("{n}{suffix}"))
                        .collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn exit_shortlist_fills_extra_places_only_with_needed_or_urgent_items() {
        let (x, obs, _) = remembered_switches();
        let make = |kind, label| Objective::new(kind, obs.pos(), label);
        let exit = make(Kind::Exit, "exit");
        let mut candidates = vec![exit, make(Kind::Visit, "visit"), make(Kind::Wall, "wall")];
        for label in ["urgent", "second", "third", "fourth", "fifth"] {
            let mut o = make(Kind::Item, label);
            o.urgent = label == "urgent";
            o.needed = !o.urgent;
            candidates.push(o);
        }
        let mut stock = make(Kind::Item, "stock");
        stock.stock_only = true;
        candidates.insert(0, stock);
        let shortlist = x.shortlist(candidates);
        let labels = |v: Vec<Objective>| v.into_iter().map(|o| o.label).collect::<Vec<_>>();
        assert!(shortlist.exit_first);
        assert_eq!(
            labels(shortlist.options),
            ["exit", "urgent", "second", "third", "fourth"]
        );
        assert_eq!(labels(shortlist.rest), ["visit", "wall", "fifth"]);
        assert_eq!(labels(shortlist.stock_pool), ["stock"]);
    }

    #[test]
    fn exit_detours_explain_the_winner_without_another_probe() {
        struct Supplies(bool);
        impl RankingHooks for Supplies {
            fn wanted(
                &mut self,
                _: &Explorer,
                _: &Observation,
                _: &BTreeSet<usize>,
                pos: Point,
            ) -> Vec<Objective> {
                let mut o = Objective::new(Kind::Item, (pos.0 + 32.0, pos.1), "shells");
                o.stock = self.0;
                o.stock_only = self.0;
                vec![o]
            }
            fn stocking(&self) -> bool {
                self.0
            }
        }
        for stock in [false, true] {
            let choose = |debug: bool| {
                let (nav, obs) =
                    observed_room([Wall::PLAIN, Wall::PLAIN, Wall::EXIT_SWITCH, Wall::PLAIN]);
                let mut known = Knowledge::new(nav.clone(), false, false);
                known.mapped.extend(0..4);
                known.seen_front.extend(0..4);
                known.sectors.insert(0);
                let mut x = Explorer::new(nav, known);
                x.sense(&obs, None);
                x.debug_tics = debug.then_some((obs.tic, obs.tic));
                x.journal.on = true;
                assert!(x.try_objectives(&obs, SearchPass::Safe, &mut Supplies(stock)));
                assert_eq!(x.current.as_ref().unwrap().label, "shells");
                let record = x.journal.records.last().unwrap();
                assert_eq!(record.chosen, "shells");
                assert_eq!(record.options.len(), 2);
                assert_eq!(x.stats.routed, 2);
                let choice = x.log.iter().find(|l| l.contains("(route choice)"));
                assert_eq!(choice.is_some(), debug);
                if let Some(line) = choice {
                    let reason = if stock {
                        "shortest supply route before leaving"
                    } else {
                        "pickup nearer by route"
                    };
                    assert!(line.contains(reason), "{line}");
                }
                (
                    record.options.clone(),
                    x.follower.unwrap().planned_path(None),
                    x.stats.failed,
                    x.stats.known_none,
                )
            };
            assert_eq!(choose(true), choose(false));
        }
    }

    #[test]
    fn a_needed_route_stops_probing_and_a_refusal_is_remembered() {
        let (mut x, obs, _) = remembered_switches();
        let goal = |label, dx| Objective::new(Kind::Item, (obs.x + dx, obs.y), label);
        let mut first = goal("first", 40.0);
        first.needed = true;
        let later = goal("later", 80.0);
        let before = x.stats.routed;
        let routed = x.probe_shortlist(&obs, vec![first, later], false, &mut NoHooks, false);
        assert_eq!(x.stats.routed - before, 1);
        assert_eq!(routed.len(), 1);
        assert_eq!(routed[0].obj.label, "first");
        x.plan_expansions = 0;
        let missed = goal("unreachable", 130.0);
        let key = missed.ident();
        assert!(x
            .probe_shortlist(&obs, vec![missed.clone()], false, &mut NoHooks, false)
            .is_empty());
        assert_eq!(x.refused_now.0, obs.tic);
        assert!(x.refused_now.1.contains(&key));
        assert_eq!(x.drop_count.get(&key), Some(&1));
        let hits = x.stats.known_none;
        assert!(x.route_to(&missed, &obs).is_none());
        assert_eq!(x.stats.known_none, hits + 1);
    }

    fn remembered_switches() -> (Explorer, Observation, Vec<TriggerLine>) {
        let (nav, obs) = observed_room([
            Wall::EXIT_SWITCH,
            Wall::PLAIN,
            Wall::EXIT_SWITCH,
            Wall::PLAIN,
        ]);
        let legs = [2, 0]
            .map(|line| {
                nav.triggers
                    .iter()
                    .find(|t| t.line == line)
                    .unwrap()
                    .clone()
            })
            .to_vec();
        let mut known = Knowledge::new(nav.clone(), false, false);
        known.mapped.extend(0..4);
        known.seen_front.extend(0..4);
        known.sectors.insert(0);
        let mut x = Explorer::new(nav, known);
        x.sense(&obs, None);
        x.ranked(&obs, SearchPass::Safe, &mut NoHooks);
        (x, obs, legs)
    }

    #[test]
    fn remembered_legs_wait_for_permission_and_take_the_first_shortest_once_per_life() {
        let (mut x, mut obs, legs) = remembered_switches();
        x.route_refusals.short_legs = legs.clone();
        x.resorts = Some(BTreeSet::new());
        assert!(!x.way_on_by_legs(&obs, &mut NoHooks));
        assert_eq!(x.resort_wanted, None);
        x.route_refusals.short_of_health = Some(obs.tic);
        assert!(!x.way_on_by_legs(&obs, &mut NoHooks));
        assert_eq!(x.resort_wanted, Some(Resort::Harm));
        assert_eq!(x.route_refusals.short_legs.len(), 2);
        assert!(!x.fallback.harm_allowed && !x.fallback.harm_ways_only);

        x.resorts = None;
        let life = x.knowledge.lives;
        // Equidistant from the two switches. The east switch was remembered first.
        assert!(x.way_on_by_legs(&obs, &mut NoHooks));
        assert_eq!(x.stats.routed, 2);
        assert_eq!(x.legs_taken, BTreeSet::from([(life, 2)]));
        let obj = x.current.as_ref().unwrap();
        assert_eq!(obj.trigger.as_ref().unwrap().line, 2);
        assert!(obj.risky && x.fallback.harm_allowed && x.fallback.harm_ways_only);
        assert!(x.follower.is_some() && x.route_refusals.short_legs.is_empty());

        obs.tic += 1;
        x.route_refusals.short_legs = legs.clone();
        assert!(x.way_on_by_legs(&obs, &mut NoHooks));
        assert_eq!(x.stats.routed, 3);
        assert_eq!(
            x.current.as_ref().unwrap().trigger.as_ref().unwrap().line,
            0
        );
        x.route_refusals.short_legs = legs.clone();
        assert!(!x.way_on_by_legs(&obs, &mut NoHooks));
        assert!(x.route_refusals.short_legs.is_empty());
        assert_eq!(x.stats.routed, 3);
        assert!(!x.fallback.harm_allowed && !x.fallback.harm_ways_only);

        x.knowledge.lives += 1;
        obs.x = 64.0; // The west switch is now nearer, despite being remembered second.
        obs.tic += 1;
        x.route_refusals.short_legs = legs;
        assert!(x.way_on_by_legs(&obs, &mut NoHooks));
        assert_eq!(x.stats.routed, 5);
        assert!(x.legs_taken.contains(&(life + 1, 0)));
    }

    #[test]
    fn remembered_legs_consume_failed_searches_without_starting_a_route() {
        let (mut x, obs, legs) = remembered_switches();
        x.plan_expansions = 0;
        x.route_refusals.short_of_health = Some(obs.tic);
        x.route_refusals.short_legs = legs;
        assert!(!x.way_on_by_legs(&obs, &mut NoHooks));
        assert_eq!(x.stats.failed, 2);
        assert!(x.route_refusals.short_legs.is_empty() && x.legs_taken.is_empty());
        assert!(!x.fallback.harm_allowed && !x.fallback.harm_ways_only);
        assert!(x.current.is_none() && x.follower.is_none());
    }

    #[test]
    fn health_refusal_retry_distinguishes_no_route_another_goal_and_its_own_goal() {
        for (budget, refuse_exits) in [(0, false), (400, false), (400, true)] {
            let (mut x, mut obs, _) = remembered_switches();
            x.hold_exits(false);
            obs.tic = 200;
            x.nothing_since = Some(obs.tic - 105);
            let known = x.knowledge.known_summary();
            let old = Objective::new(Kind::Hunt, obs.pos(), "old hunt").ident();
            x.dropped.insert(old.clone(), obs.tic - 1);
            x.route_refusals.health_refused.insert(old.clone());
            if refuse_exits {
                for o in x.ranked(&obs, SearchPass::Safe, &mut NoHooks) {
                    x.route_refusals.health_refused.insert(o.ident());
                }
            }
            x.plan_expansions = budget;
            let found = x.anything_whatever(&obs, &mut NoHooks);
            assert_eq!(found, budget > 0);
            assert_eq!(x.suspecting, Suspecting::No);
            assert_eq!(x.fallback.harm_allowed, refuse_exits);
            assert_eq!(x.fallback.harm_whatever, refuse_exits);
            assert_eq!(x.fallback.harm_anything, refuse_exits);
            assert!(!x.fallback.harm_ways_only);
            assert!(!x.dropped.contains_key(&old));
            assert!(x.route_refusals.health_refused.contains(&old));
            if let Some(o) = &x.current {
                assert_eq!(o.kind, Kind::Exit);
                assert!(!x.route_refusals.health_refused.contains(&o.ident()));
                assert!(x.anything_none.is_none());
            } else {
                assert_eq!(x.anything_none.as_ref(), Some(&known));
                let listed = x.stats.listed;
                obs.tic += 1;
                assert!(!x.anything_whatever(&obs, &mut NoHooks));
                assert_eq!(x.stats.listed, listed);
            }
        }
    }

    #[test]
    fn exit_retries_keep_different_permissions_on_a_miss() {
        for early in [true, false] {
            let (mut x, obs, _) = remembered_switches();
            x.plan_expansions = 0;
            x.hold_exits(true);
            x.exit_before_risks = true;
            if early {
                assert!(!x.ordinary(&obs, &mut NoHooks));
            } else {
                assert!(!x.held_back_exit(&obs, &mut NoHooks));
            }
            assert_eq!(x.exit_held_back, !early);
            assert!(x.exits_offered());
        }
    }

    #[test]
    fn way_on_whatever_asks_about_harm_before_the_idle_deadline() {
        let (mut x, mut obs, _) = remembered_switches();
        obs.tic = 200;
        let retry = Objective::new(Kind::Switch, obs.pos(), "refused switch");
        x.drop_no_route(&retry, &obs);
        x.resorts = Some(BTreeSet::new());
        let listed = x.stats.listed;
        assert!(!x.way_on_whatever(&obs, &mut NoHooks));
        assert_eq!(x.resort_wanted, None);

        x.route_refusals.short_of_health = Some(obs.tic);
        assert!(!x.way_on_whatever(&obs, &mut NoHooks));
        assert_eq!(x.resort_wanted, Some(Resort::Harm));
        x.resorts = None;
        assert!(!x.way_on_whatever(&obs, &mut NoHooks));
        x.nothing_since = Some(obs.tic - 104);
        assert!(!x.way_on_whatever(&obs, &mut NoHooks));
        assert_eq!(x.stats.listed, listed);
        assert!(x.dropped.contains_key(&retry.ident()));
        assert!(
            !x.fallback.harm_allowed && !x.fallback.harm_ways_only && !x.fallback.harm_whatever
        );
    }

    #[test]
    fn way_on_whatever_reopens_current_route_refusals_on_success_and_failure() {
        for has_route in [true, false] {
            let (mut x, mut obs, _) = remembered_switches();
            x.hold_exits(false);
            obs.tic = 200;
            let older = Objective::new(Kind::Visit, obs.pos(), "earlier drop");
            x.drop_no_route(&older, &obs);
            obs.tic += 1;
            let gone = Objective::new(Kind::Item, obs.pos(), "gone item");
            x.drop_objective(&gone, &obs, crate::knowledge::explorer::Why::Gone);
            let retry = Objective::new(Kind::Switch, obs.pos(), "refused switch");
            x.drop_no_route(&retry, &obs);
            let exit = x
                .ranked(&obs, SearchPass::Safe, &mut NoHooks)
                .into_iter()
                .find(|o| o.kind == Kind::Exit)
                .unwrap();
            x.drop_no_route(&exit, &obs);
            x.route_refusals.short_of_health = Some(obs.tic);
            x.nothing_since = Some(obs.tic - 105);
            if !has_route {
                x.plan_expansions = 0;
            }

            assert_eq!(x.way_on_whatever(&obs, &mut NoHooks), has_route);
            assert!(x.refused_now.1.contains(&retry.ident()));
            assert!(!x.dropped.contains_key(&retry.ident()));
            assert_eq!(x.drop_count[&retry.ident()], 1);
            assert_eq!(x.dropped[&older.ident()], obs.tic - 1);
            assert_eq!(x.dropped[&gone.ident()], obs.tic);
            assert_eq!(x.fallback.harm_allowed, has_route);
            assert_eq!(x.fallback.harm_ways_only, has_route);
            assert_eq!(x.fallback.harm_whatever, has_route);
            assert!(!x.fallback.harm_anything);
            assert_eq!(x.follower.is_some(), has_route);
            if has_route {
                assert_eq!(x.current.as_ref().unwrap().kind, Kind::Exit);
                assert!(!x.dropped.contains_key(&exit.ident()));
            } else {
                assert_eq!(x.dropped[&exit.ident()], obs.tic);
                assert_eq!(x.drop_count[&exit.ident()], 2);
            }
        }
    }

    #[test]
    fn dead_end_retry_spends_the_summary_and_reopens_drops_on_a_miss() {
        let (mut x, obs, _) = remembered_switches();
        x.knowledge.perceive = true;
        x.plan_expansions = 0;
        let old = Objective::new(Kind::Hunt, obs.pos(), "old hunt").ident();
        x.dropped.insert(old.clone(), obs.tic);
        x.resorts = Some(BTreeSet::new());
        assert!(!x.dead_ends_gone_into(&obs, &mut NoHooks));
        assert!(x.dropped.contains_key(&old));
        assert!(x.dead_ends_none.is_none());
        let known = x.knowledge.known_summary();
        x.resorts = None;
        assert!(!x.dead_ends_gone_into(&obs, &mut NoHooks));
        assert_eq!(x.dead_ends_none.as_ref(), Some(&known));
        assert!(!x.dropped.contains_key(&old));
        assert_eq!(x.suspecting, Suspecting::No);
        assert!(!x.fallback.dead_ends_whatever);
        x.dropped.insert(old.clone(), obs.tic);
        assert!(!x.dead_ends_gone_into(&obs, &mut NoHooks));
        assert!(x.dropped.contains_key(&old));
    }

    #[test]
    fn stuck_retry_spends_the_knowledge_summary_even_on_a_miss() {
        let (mut x, obs, _) = remembered_switches();
        x.plan_expansions = 0;
        x.knowledge.note(Note::Stuck(0, STUCK_TIMES));
        x.resorts = Some(BTreeSet::new());
        assert!(!x.stuck_places_again(&obs, &mut NoHooks));
        assert_eq!(x.resort_wanted, Some(Resort::StuckAgain));
        assert_eq!(x.knowledge.stuck_at[&0], STUCK_TIMES);
        assert!(x.stuck_retried.is_none());
        x.resorts = None;
        let known = x.knowledge.known_summary();
        assert!(!x.stuck_places_again(&obs, &mut NoHooks));
        assert_eq!(x.stuck_retried.as_ref(), Some(&known));
        assert_eq!(x.knowledge.stuck_at[&0], STUCK_TIMES - 1);
        x.knowledge.note(Note::Stuck(0, STUCK_TIMES));
        let listed = x.stats.listed;
        assert!(!x.stuck_places_again(&obs, &mut NoHooks));
        assert_eq!(x.knowledge.stuck_at[&0], STUCK_TIMES);
        assert_eq!(x.stats.listed, listed);
    }

    #[test]
    fn fallback_permissions_last_only_for_the_chosen_route() {
        for found in [false, true] {
            macro_rules! check {
                ($rule:ident, $($flag:ident),+) => {{
                    let (mut x, mut obs, _) = remembered_switches();
                    x.hold_exits(false);
                    obs.tic = 200;
                    x.nothing_since = Some(0);
                    x.route_refusals.short_of_health = Some(obs.tic);
                    if !found {
                        x.plan_expansions = 0;
                    }
                    assert_eq!(x.$rule(&obs, &mut NoHooks), found, stringify!($rule));
                    $(assert_eq!(x.fallback.$flag, found, stringify!($flag));)+
                    if found {
                        obs.tic += 1;
                        x.next(&obs, &mut NoHooks);
                        assert_eq!(x.current.as_ref().unwrap().kind, Kind::Exit);
                        $(assert!(!x.fallback.$flag, stringify!($flag));)+
                    }
                }};
            }
            check!(pads_come_out_on, pads_back);
            check!(switches_waded_for, wade_switches);
            check!(lift_faces, lift_faces);
            check!(floors_waded_across, wade_floors, harm_allowed);
            check!(known_switches_again, known_again);
            check!(ways_on_hurt, harm_allowed, harm_ways_only);
            check!(with_harm_allowed, harm_allowed);
        }
    }

    #[test]
    fn wall_and_missed_jump_searches_keep_their_evidence_on_a_miss() {
        let (mut x, mut obs, _) = remembered_switches();
        x.plan_expansions = 0;
        x.panic_tries = 2;
        assert!(!x.suspect_walls(&obs, &mut NoHooks));
        assert_eq!(x.out_of_options, Some(obs.tic));
        assert_eq!(x.suspecting, Suspecting::Walls);
        assert!(!x.every_wall(&obs, &mut NoHooks));
        assert_eq!(x.suspecting, Suspecting::EveryWall);
        assert_eq!(x.panic_tries, 2);
        x.knowledge.missed_jumps.insert("missed jump".into(), 1);
        assert!(!x.missed_jumps_again(&obs, &mut NoHooks));
        assert!(x.missed_jumps_in);
        // At the start of the next choice ordinary routes get the first opportunity.
        x.plan_expansions = 400;
        x.hold_exits(false);
        x.dropped.clear();
        x.forget_no_routes();
        obs.tic += 1;
        x.next(&obs, &mut NoHooks);
        assert!(!x.missed_jumps_in);
        assert_eq!(x.suspecting, Suspecting::No);
    }

    #[test]
    fn retrying_dropped_goals_spends_the_retry_even_if_no_route_wins() {
        for (wall, has_exit) in [(Wall::PLAIN, false), (Wall::EXIT_SWITCH, true)] {
            let (nav, mut obs) = observed_room([Wall::PLAIN, Wall::PLAIN, wall, Wall::PLAIN]);
            let mut known = Knowledge::new(nav.clone(), false, false);
            known.mapped.extend(0..4);
            known.seen_front.extend(0..4);
            known.sectors.insert(0);
            let mut x = Explorer::new(nav, known);
            x.sense(&obs, None);
            x.hold_exits(false);
            let id = if has_exit {
                x.ranked(&obs, SearchPass::Safe, &mut NoHooks)
                    .into_iter()
                    .find(|o| o.kind == Kind::Exit)
                    .unwrap()
                    .ident()
            } else {
                Objective::new(Kind::Switch, obs.pos(), "dropped switch").ident()
            };
            if has_exit {
                let risky = x
                    .ranked(&obs, SearchPass::Risky, &mut NoHooks)
                    .into_iter()
                    .find(|o| o.kind == Kind::Exit)
                    .unwrap();
                x.dropped.insert(risky.ident(), obs.tic);
            }
            x.drop_count.insert(id.clone(), 2);
            x.dropped.insert(id.clone(), obs.tic);
            x.suspecting = Suspecting::Walls;
            if has_exit {
                x.next(&obs, &mut NoHooks);
            } else {
                assert!(!x.given_up_again(&obs, &mut NoHooks));
            }
            assert_eq!(x.retried, Some(x.knowledge.known_summary()));
            assert!(x.dropped.is_empty());
            assert_eq!(x.drop_count.get(&id), Some(&2));
            assert_eq!(x.suspecting, Suspecting::No);
            assert_eq!(
                x.current.as_ref().map(|o| o.kind),
                has_exit.then_some(Kind::Exit)
            );
            assert_eq!(x.follower.is_some(), has_exit);

            obs.tic += 1;
            x.dropped.insert(id.clone(), obs.tic);
            x.suspecting = Suspecting::Walls;
            let ranks = x.stats.listed;
            assert!(!x.given_up_again(&obs, &mut NoHooks));
            assert_eq!(x.stats.listed, ranks);
            assert_eq!(x.dropped.get(&id), Some(&obs.tic));
            assert_eq!(x.suspecting, Suspecting::Walls);
        }
    }
}
