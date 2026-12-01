// 📡 Signals → https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Following objectives, looking around, and recording arrival or failure.

use super::Why;
use super::{
    turn_to, EndKind, ExecutionHooks, Explorer, Kind, Objective, ARRIVE_SLACK, JUMP_MISSES,
    LOOK_TICS, STUCK_TIMES,
};
use crate::domain::{Controls, Observation};
use crate::geom::dist;
use crate::knowledge::model::{Heard, How, Note};
use crate::motor::follower::{RouteFollower, Trouble};
use std::collections::BTreeSet;

/// a suspected wall pressed: watched this long for something to happen
const WALL_TICS: i64 = 25;
/// a wall's pressed from within this of where she was to stand for it
const WALL_AT: f64 = 24.0;

/// a wall tried: walked up to till this near (past the box's edge), at this speed, giving up
/// on it this many tics before the press is due
const WALL_BUMP_GAP: f64 = 3.0;

const WALL_BUMP_SPEED: f64 = 25.0;

const WALL_BUMP_LAST: i64 = 4;

/// stuck this near the last time, so many objectives running, with nothing new known: stranded
const STUCK_SAME: f64 = 32.0;

const STUCK_RUN: usize = 3;

/// an item still there on arrival: shuffled over this long
const SHUFFLE_TICS: i64 = 35;

/// sounds from about the same place...
const AMBIENT_RADIUS: f64 = 96.0;

/// ...heard more often than this are background
const AMBIENT_REPEATS: usize = 4;

/// at most one look round this often (stairs build in many steps)
const GLANCE_GAP: i64 = 5 * 35;

/// tics after a walk-over line goes off unseen, before looking
const GLANCE_AFTER: i64 = 8;

/// a wall-looking trip whose wall's been seen ends this near its spot
const ROOM_NEAR: f64 = 160.0;

impl Explorer {
    /// Stop and look: towards a sound she couldn't see the source of, or round about when
    /// something went off underfoot and nothing's been seen or heard to happen.
    pub(super) fn glance(&mut self, obs: &Observation) -> Option<Controls> {
        if let Some(until) = self.glance_until {
            if obs.tic < until {
                return Some(turn_to(obs, self.glance_at));
            }
            self.glance_until = None;
            if let Some(f) = &mut self.follower {
                f.resume(obs.tic); // else the look round counts as time stuck
            }
        }
        // Not standing on a floor that hurts: the look waits till she's off it, since each second
        // there is a hit. Unless the floor can't hurt her (a suit, or nothing able to): then she
        // looks, or what a switch pressed from such a floor does would never be learned.
        if self.on_hurting_floor(obs)
            && !self.knowledge.immune
            && !self.knowledge.protected(obs.tic)
        {
            return None;
        }
        while self.attention.heard < self.knowledge.heard.len() {
            let h = self.knowledge.heard[self.attention.heard];
            self.attention.heard += 1;
            if self.worth_a_look(&h) && obs.tic - self.last_glance >= GLANCE_GAP {
                return Some(self.start_glance(
                    obs,
                    Some(h.bearing),
                    &format!("heard something, bearing {:.0}", h.bearing),
                ));
            }
        }
        let learned: BTreeSet<i64> = self
            .knowledge
            .learned
            .iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(&i, _)| self.nav.triggers[i].line)
            .collect();
        while self.attention.fired < self.knowledge.fired.len() {
            let f = self.knowledge.fired[self.attention.fired];
            // Not a teleporter whose destination she knows: there's nothing to look for, and the stop
            // costs time on the way through.
            // Nor a line she has set off and looked round for so many times with nothing ever
            // seen to come of it: there's nothing to see, this time either. (Doom II MAP13: the
            // line that stops a lift, across the doorway of the lift's room, the lift not yet
            // started: 378 looks round in 25 minutes of going in and out, every errand in
            // there broken off by one, and the line beyond that starts the lift never walked
            // over till the fiftieth minute.)
            /// a walked line looked round for this many times, nothing learned: no more
            const LOOKS_A_LINE: usize = 3;
            let looked = self.knowledge.fired[..self.attention.fired]
                .iter()
                .filter(|g| g.line == f.line && g.how == How::Walk && g.life == f.life)
                .count();
            let unknown = f.how == How::Walk
                && !learned.contains(&(f.line as i64))
                && !self.knowledge.teleports.contains_key(&f.line)
                && looked < LOOKS_A_LINE;
            if unknown && obs.tic - f.tic < GLANCE_AFTER {
                return None; // (give it a moment to be seen first)
            }
            self.attention.fired += 1;
            if unknown {
                return Some(self.start_glance(
                    obs,
                    None,
                    &format!("set off line {} walking", f.line),
                ));
            }
        }
        None
    }

    /// A sound she couldn't see the source of, not one she'd expect, not background.
    pub(crate) fn worth_a_look(&self, h: &Heard) -> bool {
        !h.seen && !self.knowledge.expected(h) && !self.ambient(h)
    }

    fn start_glance(&mut self, obs: &Observation, bearing: Option<f64>, why: &str) -> Controls {
        self.last_glance = obs.tic;
        // A wall's try not yet pressed starts again after: the look takes the time it had.
        if let Some(wall) = self
            .current
            .as_ref()
            .filter(|o| o.kind == Kind::Wall)
            .and_then(|o| o.wall)
            && !self.knowledge.tried_walls.contains_key(&wall)
        {
            self.look_until = None;
        }
        self.log.push(format!(
            "tic {}: {why}: looking {}",
            obs.tic,
            if bearing.is_none() {
                "round"
            } else {
                "that way"
            }
        ));
        self.glance_until = Some(obs.tic + LOOK_TICS);
        self.glance_at = bearing;
        turn_to(obs, bearing)
    }

    /// A sound heard again and again from the same place (a lift going up and down for ever):
    /// tuned out.
    fn ambient(&self, h: &Heard) -> bool {
        self.knowledge
            .heard
            .iter()
            .filter(|o| dist(o.origin, h.origin) < AMBIENT_RADIUS && o.tic <= h.tic)
            .count()
            > AMBIENT_REPEATS
    }

    /// Has what the objective was to look at been seen?
    fn seen_to(&self, obj: &Objective) -> bool {
        let k = &self.knowledge;
        match obj.kind {
            Kind::Frontier => {
                let known = k.known_polys();
                obj.reveals.iter().any(|&p| known.contains(&(p as usize)))
            }
            Kind::Recheck => obj
                .reveals
                .iter()
                .all(|&s| k.seen_tic.get(&(s as usize)).copied().unwrap_or(-1) >= self.since),
            Kind::Noise => obj.heard.as_ref().is_some_and(|h| self.noise_seen(h)),
            Kind::Room => obj
                .reveals
                .iter()
                .all(|&l| k.mapped.contains(&(l as usize))),
            Kind::Visit => obj
                .reveals
                .iter()
                .all(|&p| k.visited.contains(&(p as usize))),
            Kind::Secret => obj
                .reveals
                .iter()
                .all(|&s| self.secrets_had.contains(&(s as usize))),
            _ => false,
        }
    }

    /// The route to the objective is done: check a press went off, and look round where there's
    /// something to look for. Controls while still looking, else None (a new objective's wanted).
    pub(super) fn arrived(
        &mut self,
        obs: &Observation,
        hooks: &mut dyn ExecutionHooks,
    ) -> Option<Controls> {
        let obj = self.current.clone()?;
        let k = &self.knowledge;
        // This time: one pressed long ago doesn't count.
        let pressed_now = |li: i64| {
            usize::try_from(li).is_ok_and(|li| {
                k.fired
                    .iter()
                    .any(|f| k.tried_key(f.line) == k.tried_key(li) && f.tic >= self.since)
            })
        };
        if matches!(obj.kind, Kind::Switch | Kind::Door)
            && !obj.trigger.as_ref().is_some_and(|t| pressed_now(t.line))
        {
            self.drop_objective(&obj, obs, Why::PressedNothing);
            self.end_kind = EndKind::PressedNothing;
        } else if matches!(
            obj.kind,
            Kind::Frontier | Kind::Switch | Kind::Recheck | Kind::Noise | Kind::Room
        ) && !self.seen_to(&obj)
        {
            let until = *self.look_until.get_or_insert(obs.tic + LOOK_TICS);
            if obs.tic < until {
                let at = if obj.kind == Kind::Noise {
                    obj.heard.map(|h| h.origin)
                } else {
                    obj.look_at
                };
                return Some(match at {
                    Some(at) => turn_to(obs, Some((at.1 - obs.y).atan2(at.0 - obs.x).to_degrees())),
                    None => Controls {
                        turn: 360.0 / LOOK_TICS as f64,
                        ..Controls::default()
                    },
                });
            }
            if obj.kind != Kind::Switch && !self.seen_to(&obj) {
                self.drop_objective(&obj, obs, Why::NothingToSee);
            }
        } else if obj.kind == Kind::Visit && !self.seen_to(&obj) {
            self.drop_objective(&obj, obs, Why::NotInIt);
        } else if obj.kind == Kind::Teleporter
            && !obj.trigger.as_ref().is_some_and(|t| {
                usize::try_from(t.line).is_ok_and(|li| self.knowledge.teleports.contains_key(&li))
            })
        {
            self.drop_objective(&obj, obs, Why::TeleportedNowhere);
        } else if obj.kind == Kind::Wall {
            // face it, press use, watch a moment (what it does, if anything, the knowledge sees)
            let wall = obj.wall.unwrap_or(0);
            // Taken off from it before its press (the fight had her, a look round): left for
            // later, as anything interrupted is. A press from wherever she'd been taken to is at
            // nothing, and the wall then counted as tried (the face that calls MAP06's lift back
            // down, pressed from 330 off).
            let pressed =
                self.look_until.is_some() && self.knowledge.tried_walls.contains_key(&wall);
            if !pressed && dist(obs.pos(), obj.goal) > WALL_AT {
                self.look_until = None;
                self.drop_objective(&obj, obs, Why::Interrupted);
                self.follower = None;
                return None;
            }
            // Tried once pressed, or once the time for it is up unpressed. Not on arrival: a look round
            // can take the time to press it, and the wall would then count as tried without ever being
            // pressed.
            if self.look_until.is_none() {
                self.look_until = Some(obs.tic + WALL_TICS + 20);
                self.wall_faced = false;
            }
            let at = obj.look_at.unwrap_or(obj.goal);
            let bearing = (at.1 - obs.y).atan2(at.0 - obs.x).to_degrees();
            let off = crate::domain::norm(bearing - obs.angle).abs();
            let until = self.look_until.unwrap_or(obs.tic);
            if obs.tic < until {
                let mut c = turn_to(obs, Some(bearing));
                // (in front of her while the press is still to make: later in the wait, it's
                // only watched)
                self.wall_faced |= off < 4.0 && obs.tic < until - WALL_TICS;
                // Not where the press would reach an exit behind it, while the exit is held back.
                let exit = self.exit_held_back
                    && self
                        .knowledge
                        .use_hits(obs.pos(), obs.angle, &obs.heights)
                        .is_some_and(|li| self.knowledge.is_exit(li));
                // A wall that stands out is gone right up to first, as a player goes up to a mark, over
                // anything on the floor in front of it. Not every wall, nor one tried by the way: the last
                // steps can be over a trap's line.
                let (wa, wb) = self.nav.map.line_seg(wall);
                let gap = crate::geom::segment_distance(wa, wb, obs.pos(), obs.pos());
                if off < 4.0
                    && obs.tic < until - WALL_TICS - WALL_BUMP_LAST
                    && gap > crate::geom::PLAYER_RADIUS + WALL_BUMP_GAP
                    && obj.round
                    && self.knowledge.marked(wall)
                {
                    c.forward = WALL_BUMP_SPEED;
                } else if off < 4.0 && obs.tic < until - WALL_TICS && !exit {
                    c.use_ = true;
                    self.look_until = Some(obs.tic + WALL_TICS); // (pressed: now watch)
                    self.knowledge
                        .note(Note::TriedWall(wall, obs.keys.unwrap_or_default()));
                    self.log.push(format!(
                        "tic {}: pressing the wall (line {wall}) from ({:.0}, {:.0})",
                        obs.tic, obs.x, obs.y
                    ));
                } else if off < 4.0
                    && obs.tic > until - WALL_TICS + 4
                    && obs.tic < until - 8
                    && obj.round
                {
                    // And a few shots: some walls answer to a gun, not a hand. With the pistol, in single taps
                    // (a rocket sets off no wall and blows up in her face). Only in a round of walls, coming
                    // back to search, not for one tried on the way: a gun line is rare, and a shot wakes what
                    // hears it.
                    let gun = crate::motor::follower::tap_gun(obs);
                    if obs.weapon != Some(gun) {
                        c.weapon = gun;
                    } else if obs.tic - self.wall_shot >= crate::motor::follower::BARREL_TAP {
                        c.attack = true;
                        self.wall_shot = obs.tic;
                    }
                }
                if c.use_ && obj.round {
                    // Out with the pistol as she presses, ready to shoot after.
                    c.weapon = crate::motor::follower::tap_gun(obs);
                }
                return Some(c);
            }
            // (the time up with the wall never in front of her: the fight had her, her legs or
            // her facing, from getting there. Not tried, then, and not for good: another go
            // later, as anything interrupted has. The lift down into MAP06's big room is called
            // back by its face, a wall to her till it's pressed; marked tried unpressed, the way
            // back up was gone for the level)
            if self.wall_faced {
                if !self.knowledge.tried_walls.contains_key(&wall) {
                    self.log.push(format!(
                        "tic {}: the wall (line {wall}) in front of her and not pressed: left",
                        obs.tic
                    ));
                }
                self.knowledge
                    .note(Note::TriedWall(wall, obs.keys.unwrap_or_default()));
            } else {
                self.drop_objective(&obj, obs, Why::Interrupted);
            }
        } else if matches!(obj.kind, Kind::Item | Kind::Hunt) && !hooks.gone(obs, &obj) {
            if obj.kind == Kind::Item {
                // Doom picks things up only when she moves onto them: come down on one from a ledge and
                // stand still, and it stays. So a shuffle first, and back to the spot first if her run
                // carried her off it.
                let until = *self.look_until.get_or_insert(obs.tic + SHUFFLE_TICS);
                if obs.tic < until {
                    let a = (obj.goal.1 - obs.y).atan2(obj.goal.0 - obs.x) - obs.angle.to_radians();
                    let off = dist(obs.pos(), obj.goal) > ARRIVE_SLACK;
                    let push = if off || (obs.tic / 4) % 2 == 0 {
                        20.0
                    } else {
                        -20.0
                    };
                    return Some(Controls {
                        forward: push * a.cos(),
                        strafe: -push * a.sin(),
                        ..Controls::default()
                    });
                }
            }
            if obj.kind == Kind::Hunt {
                hooks.hunted_in_vain(&obj);
            }
            self.drop_objective(
                &obj,
                obs,
                if obj.kind == Kind::Hunt {
                    Why::NotThere
                } else {
                    Why::CouldntPickUp
                },
            );
        }
        // A line to walk over: tried, whichever way the trip went.
        if let Some(li) = obj.wall.filter(|_| obj.kind == Kind::Visit) {
            self.knowledge.crossed.insert(li);
        }
        self.look_until = None;
        self.follower = None;
        None
    }

    /// Presses that did nothing: what's in their way is worth trying.
    fn note_presses(&mut self, obs: &Observation) {
        let Some(f) = &mut self.follower else { return };
        let presses = std::mem::take(&mut f.failed_presses);
        for (at, li) in presses {
            for other in self.knowledge.note(Note::FailedPress(at, li)) {
                self.log.push(format!(
                    "tic {}: line {li} did nothing: line {other} is in the way of it",
                    obs.tic
                ));
            }
        }
    }

    /// Run-jumps the follower missed: counted (for the level, across lives), and left out from
    /// now on. True if one was.
    fn note_misses(&mut self, obs: &Observation) -> bool {
        self.clock = obs.tic;
        let Some(f) = &mut self.follower else {
            return false;
        };
        // A floor she's stood waiting at is as she found it, whichever way she was turned: a
        // fence that's a lift, back up beside her while she looked the other way, was planned
        // across as down (as last seen) time after time, and waited at each time.
        for s in std::mem::take(&mut f.felt) {
            self.knowledge.felt(s, obs.heights[s], obs.tic);
        }
        // A line she was to walk over and couldn't get to the far side of, three times: it
        // isn't to be got over from the ground she's on, whatever the plan has. The game
        // wants her middle past it, and something stops her body short. No plan of hers has
        // it walked over from that ground after (`build_view`), in this life or the next,
        // till she does walk over it. (Doom II MAP14, the yard past the red bars: the door
        // out opens for a line sixteen inside the bars, the bars shut, her middle can't pass
        // it. Every errand she had went by that line: 471 goes at it, each given up as
        // taking too long, to the hour, never once "nothing left to do" and so never begun
        // again; and jumped into afresh every life.)
        /// could not cross it this many times: not from here
        const UNCROSSED: u32 = 3;
        // (walked over after all, wherever from: what was found of it no longer holds)
        let crossed: Vec<usize> = self
            .knowledge
            .fired
            .iter()
            .rev()
            .take_while(|g| g.tic >= obs.tic - 1)
            .filter(|g| g.how == How::Walk)
            .map(|g| g.line)
            .collect();
        for line in crossed {
            if self.uncrossable.remove(&line).is_some() {
                self.uncrossed.remove(&line);
                self.view = None;
            }
        }
        let uncrossed = std::mem::take(&mut f.uncrossed);
        for line in uncrossed {
            let n = self.uncrossed.entry(line).or_insert(0);
            *n += 1;
            if *n != UNCROSSED {
                continue;
            }
            let seen: crate::navigator::States = self
                .as_seen()
                .iter()
                .map(|&(floor, ceiling)| vec![crate::nav::Heights { floor, ceiling }])
                .collect();
            let ground = self
                .nav
                .poly_at(obs.pos())
                .map_or_else(BTreeSet::new, |p| self.view().reachable(p, &seen, None));
            self.log.push(format!(
                "tic {}: line {line} isn't to be walked over from here ({UNCROSSED} goes at it): no way by it from this ground",
                obs.tic
            ));
            self.uncrossable.insert(line, ground);
            self.view = None;
        }
        let Some(f) = &mut self.follower else {
            return false;
        };
        if f.missed.is_empty() && f.knocked.is_empty() {
            return false;
        }
        for j in std::mem::take(&mut f.knocked) {
            self.knocked_jumps
                .insert(j.key(), obs.tic + super::JUMP_KNOCKED_TICS);
            self.log.push(format!(
                "tic {}: hit out of the jump off ({:.0}, {:.0}): left a while",
                obs.tic, j.takeoff.0, j.takeoff.1
            ));
        }
        let missed = std::mem::take(&mut f.missed);
        for j in missed {
            let n = self
                .knowledge
                .missed_jumps
                .get(&j.key())
                .copied()
                .unwrap_or(0)
                + 1;
            self.knowledge.note(Note::MissedJump(j.key(), n));
            self.log.push(format!(
                "tic {}: missed the jump off ({:.0}, {:.0}) {}",
                obs.tic,
                j.takeoff.0,
                j.takeoff.1,
                if n >= JUMP_MISSES {
                    "for good: not trying it again"
                } else {
                    "once: another way first"
                }
            ));
        }
        self.set_jumps(false);
        true
    }

    /// A route failed stuck: where is counted, for the level across lives; stuck there
    /// STUCK_TIMES times, it's left out of the way.
    fn note_stuck(&mut self, obs: &Observation) {
        let Some(p) = self.nav.poly_at(obs.pos()) else {
            return;
        };
        let n = self.knowledge.stuck_at.get(&p).copied().unwrap_or(0) + 1;
        self.knowledge.note(Note::Stuck(p, n));
        if n == STUCK_TIMES {
            self.log.push(format!(
                "tic {}: stuck at ({:.0}, {:.0}) {STUCK_TIMES} times: not going that way again",
                obs.tic, obs.x, obs.y
            ));
        }
    }

    /// Stuck once more: at one spot whatever she sets out for, she's wedged, in a trap she
    /// couldn't know of, and as stranded as with nothing to do.
    fn stuck_again(&mut self, obs: &Observation) {
        let here = obs.pos();
        let same = self
            .stuck_run
            .is_some_and(|(at, _)| dist(at, here) < STUCK_SAME);
        let n = if same {
            self.stuck_run.map_or(0, |(_, n)| n) + 1
        } else {
            1
        };
        self.stuck_run = Some((here, n));
        if n >= STUCK_RUN && self.knowledge.summary() == self.stuck_known {
            self.log.push(format!(
                "tic {}: stuck here {n} times over, whatever for: stranded",
                obs.tic
            ));
            self.restart_wanted = true;
            self.wedged = true;
            // (where she's wedged, and the pieces of the mesh next to it, are a trap for the
            // go after: the same way taken, she's wedged at the same spot)
            if let Some(p) = self.nav.poly_at(here) {
                let mesh = &self.nav.mesh;
                let mut trap: BTreeSet<usize> = BTreeSet::from([p]);
                trap.extend(
                    mesh.poly(p)
                        .portals
                        .iter()
                        .map(|&pi| mesh.portals[pi].other(p)),
                );
                // (and no jump lands her there again, whatever it's for: a wall to try at
                // the fall's foot took her back up it the life after)
                let into: Vec<String> = self
                    .nav
                    .jumps
                    .iter()
                    .filter(|j| trap.contains(&j.dest_poly))
                    .map(crate::navigator::Jump::key)
                    .collect();
                self.wedge_jumps.extend(into);
                // (wedged is wedged, whatever she holds)
                self.trapped = Some((trap, crate::specials::Keys(u8::MAX)));
            }
        }
        self.stuck_known = self.knowledge.summary();
    }

    pub(super) fn need_new(&mut self, obs: &Observation, hooks: &mut dyn ExecutionHooks) -> bool {
        self.note_presses(obs);
        if self.note_misses(obs) {
            return true; // (the way it was going may take that jump again: plan anew)
        }
        let Some(obj) = self.current.clone() else {
            return true;
        };
        if self.follower_finished(obs, &obj, hooks) {
            return true;
        }
        let committed = self
            .follower
            .as_ref()
            .is_some_and(|f| f.in_jump() || f.jumps_ahead() || f.dashing(obs.tic));
        if let Some(why) = self.observed_ending(obs, &obj, committed) {
            return self.ends(obs, why);
        }
        // Gone, but she's running off a floor going down: on till she's on one that stays put,
        // rather than standing on it as it sinks.
        if hooks.gone(obs, &obj)
            && !self
                .follower
                .as_ref()
                .is_some_and(RouteFollower::running_off)
        {
            return self.ends(obs, Why::Gone);
        }
        if let Some(why) = self.route_interruption(obs, &obj, committed, hooks) {
            return self.ends(obs, why);
        }
        self.route_timed_out(obs, &obj)
    }

    /// A pickup can succeed on the same route that subsequently fails.
    fn follower_finished(
        &mut self,
        obs: &Observation,
        obj: &Objective,
        hooks: &mut dyn ExecutionHooks,
    ) -> bool {
        let Some(follower) = &self.follower else {
            return true;
        };
        // What it was for was got on the way, then she ran off a floor going down: done, not
        // failed. The run off ends as a failure, for the explorer to choose again from where she
        // has got to.
        if follower.failed && hooks.gone(obs, obj) {
            self.log.push(format!(
                "tic {}: '{}' got on the way, then off a floor going down",
                obs.tic, obj.label
            ));
            return self.ends(obs, Why::Gone);
        }
        if follower.done || follower.failed {
            if follower.failed {
                let (line, trouble) = follower.failure_reason();
                self.drop_objective(obj, obs, Why::Route(line, trouble));
                if self.follower.as_ref().is_some_and(|f| f.failed_stuck) {
                    self.note_stuck(obs);
                    self.stuck_again(obs);
                } else {
                    self.stuck_run = None;
                }
            } else {
                self.stuck_run = None;
            }
            return true;
        }
        false
    }

    /// Evidence which ends an objective before the fight is asked whether it is gone.
    fn observed_ending(&self, obs: &Observation, obj: &Objective, committed: bool) -> Option<Why> {
        let k = &self.knowledge;
        if obj.kind == Kind::Frontier && !committed {
            let known = k.known_polys();
            if obj.reveals.iter().any(|&p| known.contains(&(p as usize))) {
                return Some(Why::SeenOnTheWay);
            }
        }
        if obj.kind == Kind::Room
            && !committed
            && self.seen_to(obj)
            && dist(obs.pos(), obj.goal) < ROOM_NEAR
        {
            // The wall seen already and she's nearly there: on, not up to the spot to stop and look.
            // Only when nearly there: the way there shows more, and ending as soon as the wall is seen
            // misses it.
            return Some(Why::SeenOnTheWay);
        }
        if obj.kind == Kind::Teleporter
            && obj.trigger.as_ref().is_some_and(|t| {
                usize::try_from(t.line).is_ok_and(|li| k.teleports.contains_key(&li))
            })
        {
            return Some(Why::BeenThrough);
        }
        // A door to try that she finds standing open as she comes up to it (opened from
        // elsewhere since she last saw it: the switch she pressed the moment before): not
        // pressed.
        if obj.kind == Kind::Door
            && !self.directed
            && !committed
            && obj.trigger.as_ref().is_some_and(|t| self.stands_open(t))
        {
            return Some(Why::StandsOpen);
        }
        // Given objectives aren't ended by her own wants (an exit seen, a noise, a gun spotted):
        // whoever gave it hears of those.
        if !self.directed
            && obj.kind != Kind::Exit
            && !committed
            && !self.exit_held_back
            && k.exits().len() > self.exits_seen
        {
            return Some(Why::ExitInView);
        }
        None
    }

    fn route_interruption(
        &mut self,
        obs: &Observation,
        obj: &Objective,
        committed: bool,
        hooks: &mut dyn ExecutionHooks,
    ) -> Option<Why> {
        // Consume the new sounds on a directed route or committed crossing as well. They
        // mustn't become fresh interruptions when control returns on a later tic.
        let first = self.attention.urgent.min(self.knowledge.heard.len());
        self.attention.urgent = self.knowledge.heard.len();
        if self.directed || committed {
            return None;
        }
        if !(obj.kind == Kind::Noise && obj.urgent)
            && self.knowledge.heard[first..]
                .iter()
                .any(|h| self.urgent(h, obs.tic) && self.worth_a_look(h))
        {
            return Some(Why::HeardSomething);
        }
        if hooks.interrupt(self, obs, obj)
            || (obj.kind != Kind::Teleporter && self.teleporter_only_now(obs))
        {
            return Some(Why::Interrupted);
        }
        None
    }

    fn route_timed_out(&mut self, obs: &Observation, obj: &Objective) -> bool {
        if obs.tic - self.since > self.allowed {
            self.drop_objective(obj, obs, Why::TookTooLong);
            let stuck = self
                .follower
                .as_ref()
                .is_some_and(|f| f.log.recently_stuck());
            if stuck {
                // (timed out stuck: the same as failing stuck, and counted with it for being
                // wedged. On a step her own width under a lower roof she stuck at whatever
                // she set out for, each given up for its time and none as stuck: forty
                // minutes of Plutonia MAP22)
                self.note_stuck(obs);
                self.stuck_again(obs);
            }
            return true;
        }
        false
    }

    /// An objective given up mid-way, for whoever's tracing: why.
    pub(super) fn ends(&mut self, obs: &Observation, why: Why) -> bool {
        self.end_kind = EndKind::Plain;
        if self
            .debug_tics
            .is_some_and(|(a, b)| (a..=b).contains(&obs.tic))
        {
            self.log
                .push(format!("  (objective ends at tic {}: {why})", obs.tic));
        }
        self.end_why = Some((true, why));
        true
    }

    /// The objective under way given up because whoever directs her said not to take the jump
    /// it was lining up for: that leap left out from now on, every run-jump from the sector it
    /// leaves to the one it lands in (another run-up to the same leap is the same leap), as one
    /// missed for good is.
    pub fn decline(&mut self, obs: &Observation, jump: &crate::navigator::Jump) {
        let nav = std::rc::Rc::clone(&self.nav);
        let sector = |p: crate::geom::Point| nav.mesh.poly_at(p).map(|i| nav.sector_of_poly(i));
        let (from, to) = (sector(jump.takeoff), nav.sector_of_poly(jump.dest_poly));
        for j in &nav.jumps {
            if sector(j.takeoff) == from && nav.sector_of_poly(j.dest_poly) == to {
                self.knowledge
                    .note(Note::MissedJump(j.key(), super::JUMP_MISSES));
            }
        }
        self.view = None; // (its edges hold the jumps as they were)
        if let Some(obj) = self.current.take() {
            self.follower = None;
            self.drop_objective(&obj, obs, Why::Declined);
        }
    }

    /// The objective under way given up from outside (a fight's finding), for a fresh choice.
    pub fn give_up(&mut self, obs: &Observation, why: &str) {
        if let Some(obj) = self.current.take() {
            self.follower = None;
            self.drop_objective(&obj, obs, Why::Fight(why.to_string()));
        }
    }

    /// (co-op) The objective under way left to another player who's at it too and nearer: not a
    /// failure (no cooldown, no count against it), only not hers now.
    pub fn leave_to_mate(&mut self, obs: &Observation, mate: usize) {
        if let Some(obj) = self.current.take() {
            self.follower = None;
            self.end_kind = EndKind::Plain;
            let why = Why::Mate(mate);
            self.log
                .push(format!("tic {}: dropped '{}' ({why})", obs.tic, obj.label));
            self.end_why = Some((false, why));
        }
    }

    /// Dropped for want of a route this think: noted (`refused_now`: what the dead-end pass may
    /// take up again), then dropped as any other.
    pub(super) fn drop_no_route(&mut self, obj: &Objective, obs: &Observation) {
        if self.refused_now.0 != obs.tic {
            self.refused_now = (obs.tic, BTreeSet::new());
        }
        self.refused_now.1.insert(obj.ident());
        self.drop_objective(obj, obs, Why::NoRoute);
    }

    /// Reopen drops stamped this tic whose IDs are in the route-refusal set. Keep the
    /// set for later fallbacks and keep the failure counts even if the retry succeeds.
    pub(super) fn retry_refused_routes(&mut self, tic: i64) {
        self.dropped
            .retain(|id, dropped_at| *dropped_at != tic || !self.refused_now.1.contains(id));
    }

    pub(super) fn drop_objective(&mut self, obj: &Objective, obs: &Observation, why: Why) {
        self.end_kind = EndKind::Plain;
        let id = obj.ident();
        self.dropped.insert(id.clone(), obs.tic);
        *self.drop_count.entry(id).or_insert(0) += 1;
        if let Some(w) = obj.wall {
            *self.wall_drops.entry(w).or_insert(0) += 1;
        }
        if let Why::Route(_, Trouble::BarrelNoPost(b) | Trouble::BarrelNoGun(b)) = &why {
            self.note_barrel(obj, obs, *b);
        }
        self.log
            .push(format!("tic {}: dropped '{}' ({why})", obs.tic, obj.label));
        self.end_why = Some((false, why));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::model::Knowledge;
    use crate::test_support::{observed_room, Wall};
    use crate::walkthrough::{Action, Step};

    #[test]
    fn same_map_resets_keep_learned_geometry_but_retry_goals_in_different_worlds() {
        use crate::nav::Heights;

        for reborn in [false, true] {
            let (nav, obs) =
                observed_room([Wall::PLAIN, Wall::PLAIN, Wall::EXIT_SWITCH, Wall::PLAIN]);
            let mut x = Explorer::new(nav.clone(), Knowledge::new(nav, false, false));
            x.sense(&obs, None);
            let mapped = x.knowledge.mapped.clone();
            assert!(mapped.contains(&2));
            let wall = {
                let mut o = Objective::new(Kind::Wall, obs.pos(), "panel");
                o.wall = Some(2);
                o
            };
            x.drop_objective(&wall, &obs, Why::NoRoute);
            assert!(!x.fresh(&wall, obs.tic));
            let walk = Objective::new(Kind::Visit, (obs.x + 32.0, obs.y), "next spot");
            assert!(x.take(&obs, walk));
            assert!(x.current.is_some() && x.follower.is_some());
            let raised = Heights {
                floor: 24.0,
                ceiling: 128.0,
            };
            x.knowledge.felt(0, raised, obs.tic);
            x.knowledge.suit_until = Some(obs.tic + 100);
            if reborn {
                x.reborn();
            } else {
                x.restart();
            }

            assert_eq!(x.knowledge.mapped, mapped);
            assert_eq!(x.knowledge.lives, if reborn { 1 } else { 2 });
            assert_eq!(
                x.knowledge.seen_heights[&0],
                if reborn { raised } else { obs.heights[0] }
            );
            assert!(x.knowledge.suit_until.is_none());
            assert!(x.current.is_none() && x.follower.is_none());
            assert_eq!(x.fresh(&wall, obs.tic + 1), !reborn);
            assert_eq!(
                x.drop_count.get(&wall.ident()).copied(),
                reborn.then_some(1)
            );
            // Wall ranking remembers each line's failures even on a full restart.
            assert_eq!(x.wall_drops.get(&2), Some(&1));
        }
    }

    struct Interrupting {
        gone: bool,
        calls: Vec<&'static str>,
    }

    impl ExecutionHooks for Interrupting {
        fn gone(&mut self, _: &Observation, _: &Objective) -> bool {
            self.calls.push("gone");
            self.gone
        }
        fn interrupt(&mut self, _: &Explorer, _: &Observation, _: &Objective) -> bool {
            self.calls.push("interrupt");
            true
        }
    }

    fn active_pickup(jump_ahead: bool) -> (Explorer, Observation) {
        let (nav, obs) = observed_room([Wall::PLAIN, Wall::PLAIN, Wall::EXIT_SWITCH, Wall::PLAIN]);
        let mut x = Explorer::new(nav.clone(), Knowledge::new(nav, false, false));
        x.sense(&obs, None);
        let goal = (obs.x + 96.0, obs.y);
        assert!(x.take(&obs, Objective::new(Kind::Item, goal, "shells")));
        if jump_ahead {
            let f = x.follower.as_mut().unwrap();
            let path = f.steps[0].path.as_mut().unwrap();
            path.notes.push(crate::navigator::PathNote::RunJump {
                takeoff: obs.pos(),
                dest: goal,
            });
            assert!(f.jumps_ahead());
        }
        // An unseen effect of a line just activated, far enough away to merit a look.
        x.knowledge.fired.push(crate::knowledge::model::Fired {
            tic: obs.tic,
            line: 2,
            how: How::Use,
            life: x.knowledge.lives,
        });
        let h = Heard {
            tic: obs.tic,
            bearing: 0.0,
            distance: 1024.0,
            origin: (obs.x + 1024.0, obs.y),
            seen: false,
        };
        x.knowledge.heard.push(h);
        assert!(x.urgent(&h, obs.tic) && x.worth_a_look(&h));
        (x, obs)
    }

    #[test]
    fn respawn_restart_and_replay_skip_existing_sounds_and_line_activations() {
        let transitions: [fn(&mut Explorer); 3] =
            [Explorer::restart, Explorer::reborn, |x| x.resume(35)];
        for transition in transitions {
            let (mut x, _) = active_pickup(false);
            assert!(x.attention.heard < x.knowledge.heard.len());
            assert!(x.attention.urgent < x.knowledge.heard.len());
            assert!(x.attention.fired < x.knowledge.fired.len());
            transition(&mut x);
            assert_eq!(x.attention.heard, x.knowledge.heard.len());
            assert_eq!(x.attention.urgent, x.knowledge.heard.len());
            assert_eq!(x.attention.fired, x.knowledge.fired.len());
        }
    }

    #[test]
    fn a_committed_or_directed_route_consumes_an_urgent_sound_before_control_returns() {
        for (jump, directed) in [(false, false), (true, false), (false, true)] {
            let (mut x, mut obs) = active_pickup(jump);
            x.directed = directed;
            let mut hooks = Interrupting {
                gone: false,
                calls: vec![],
            };
            assert_eq!(x.need_new(&obs, &mut hooks), !(jump || directed));
            assert_eq!(hooks.calls, ["gone"]);
            assert_eq!(x.attention.urgent, x.knowledge.heard.len());
            if !(jump || directed) {
                assert!(matches!(x.end_why, Some((true, Why::HeardSomething))));
                continue;
            }
            assert!(x.end_why.is_none());
            x.follower.as_mut().unwrap().steps[0]
                .path
                .as_mut()
                .unwrap()
                .notes
                .clear();
            x.directed = false;
            obs.tic += 1;
            assert!(x.need_new(&obs, &mut hooks));
            assert_eq!(hooks.calls, ["gone", "gone", "interrupt"]);
            assert!(matches!(x.end_why, Some((true, Why::Interrupted))));
        }
    }

    #[test]
    fn a_committed_route_checks_collection_before_sound_and_timeout_after_it() {
        for collected in [false, true] {
            let (mut x, mut obs) = active_pickup(true);
            x.allowed = 0;
            let mut hooks = Interrupting {
                gone: collected,
                calls: vec![],
            };
            assert_eq!(x.need_new(&obs, &mut hooks), collected);
            if collected {
                assert_eq!(x.attention.urgent, 0);
                assert!(matches!(x.end_why, Some((true, Why::Gone))));
                assert!(x.dropped.is_empty());
            } else {
                assert_eq!(x.attention.urgent, 1);
                obs.tic += 1;
                assert!(x.need_new(&obs, &mut hooks));
                assert!(matches!(x.end_why, Some((false, Why::TookTooLong))));
                assert_eq!(hooks.calls, ["gone", "gone"]);
            }
        }
    }

    struct Pickup {
        collected: bool,
    }

    impl ExecutionHooks for Pickup {
        fn gone(&mut self, _obs: &Observation, _obj: &Objective) -> bool {
            self.collected
        }
    }

    #[test]
    fn route_timeout_keeps_its_own_report_unless_the_pickup_was_collected() {
        for collected in [false, true] {
            let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
            let known = Knowledge::new(nav.clone(), false, false);
            let mut x = Explorer::new(nav, known);
            let obj = Objective::new(Kind::Item, obs.pos(), "shells");
            let id = obj.ident();
            x.start(
                &obs,
                obj,
                vec![Step {
                    action: Action::Walk,
                    label: "approach shells".into(),
                    path: None,
                    trigger: None,
                    key: None,
                    barrel: None,
                    expects: Vec::new(),
                }],
            );

            // Let the follower reach its real step deadline, then move on the next tic.
            obs.tic += 61 * 35;
            obs.x = 71.6;
            obs.y = -32.3;
            let follower = x.follower.as_mut().unwrap();
            follower.act(&obs);
            assert!(follower.failed);
            let detail = "FAILED at (72, -32): step 1 taking too long (step 1: approach shells)";
            assert!(follower.log.events.last().unwrap().ends_with(detail));
            follower.log.events.clear();
            follower.log.add(obs.tic, "FAILED from a later diagnostic");
            obs.tic += 1;
            obs.x += 24.0;
            assert!(x.need_new(&obs, &mut Pickup { collected }));
            let (ok, why) = x.end_why.as_ref().unwrap();
            assert_eq!(*ok, collected);
            if collected {
                assert!(matches!(why, Why::Gone));
                assert!(!x.drop_count.contains_key(&id));
                assert!(!x.dropped.contains_key(&id));
            } else {
                assert!(matches!(why, Why::Route(line, Trouble::StepSlow(1)) if line == detail));
                assert_eq!(x.drop_count.get(&id), Some(&1));
                assert_eq!(x.dropped.get(&id), Some(&obs.tic));
            }
            x.note_end(&obs);
            let report = x.ended.unwrap();
            assert_eq!(report.ok, collected);
            if collected {
                assert_eq!(report.why, "gone");
                assert_eq!(report.plain, "it's gone");
            } else {
                assert_eq!(report.why, format!("failed: {detail}"));
                assert_eq!(report.plain, "took too long");
            }
        }
    }
}
