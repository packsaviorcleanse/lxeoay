// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Constructing the navigable world from learned heights, triggers and exclusions.

use super::{Explorer, ViewKey, JUMP_MISSES, STUCK_TIMES};
use crate::geom::{dist, Point};
use crate::knowledge::model::How;
use crate::movers::cycles_back;
use crate::nav::Heights;
use crate::navigator::{add_height, Restriction, States, TriggerLine, View};
use crate::specials::{Category, Key, Trigger};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// a crusher heard stopping this long ago, and still since, has been stopped (a crusher turns at
/// each end at once: still at all is a stop)
const CRUSHER_STOPPED: i64 = 35;

impl Explorer {
    /// The heights the planner should take: as last seen where seen, else as at the start; and
    /// where she set something off she knows the effect of and hasn't looked since, as it'll
    /// have left it (a floor lowered out of sight is down).
    pub fn states(&self) -> States {
        let k = &self.knowledge;
        let nav = &self.nav;
        let now = self.now();
        let mut out: States = nav
            .movers
            .initial
            .iter()
            .enumerate()
            .map(|(s, &h)| vec![k.seen_heights.get(&s).copied().unwrap_or(h)])
            .collect();
        let known: BTreeMap<i64, (TriggerLine, BTreeSet<usize>)> = k
            .known_triggers()
            .into_iter()
            .map(|(t, s)| (t.line, (t, s)))
            .collect();
        for f in &k.fired {
            if f.life != k.lives {
                continue; // (this life's: the level's started again)
            }
            let Some((t, sectors)) = known.get(&(f.line as i64)) else {
                continue;
            };
            // (as worked out when it went off; else from the heights as they're believed now)
            let effects = k
                .fired_effects
                .get(&(t.id, f.tic))
                .cloned()
                .unwrap_or_else(|| nav.effects_now(t, &out));
            for &s in sectors {
                let Some(hs) = effects
                    .iter()
                    .find(|(x, _)| *x == s)
                    .map(|(_, hs)| hs.clone())
                    .filter(|hs| !hs.is_empty())
                else {
                    continue;
                };
                if t.permanent() && k.doubtful(f.line, s) {
                    continue; // (in doubt that it's gone for good: as seen, not built on)
                }
                // Not seen since the move should have finished: as it will have left it. Seen after: as
                // seen. Stairs rise slowly, so seen part way up is not the top.
                let h = hs[0];
                let timing = (t.line >= 0)
                    .then(|| nav.movers.timing(t.info.special, &t.info.description, s, h));
                // (how long a move that stays takes, from where it was when she set it off: a
                // door standing open that she shuts by a switch is its whole height closing,
                // and seen half way down it isn't "as seen" but shut. Reckoned from the map's
                // start, shut already, the move was done as it began, and she walked in under
                // it: E3M9's first door, both its switches outside, the exit out there too)
                let stays = (t.line >= 0 && t.permanent()).then(|| {
                    let from = k
                        .fired_rest
                        .get(&(t.id, f.tic))
                        .and_then(|r| r.iter().find(|(x, _)| *x == s))
                        .map_or(nav.movers.initial[s], |r| r.1);
                    nav.movers
                        .timing_from(t.info.special, &t.info.description, from, h)
                        .travel as i64
                });
                let done = f.tic + stays.unwrap_or_else(|| timing.map_or(0, |tm| tm.travel as i64));
                // What comes back is only as moved till it's due back (a timed door).
                let back = done
                    + timing
                        .and_then(|tm| tm.hold.map(|hold| (hold + tm.travel) as i64))
                        .unwrap_or(0);
                if !t.permanent() && timing.is_some_and(|tm| tm.hold.is_some()) && now > back {
                    // Back at rest, as far as she knows, whatever had it before: a door opened for good and
                    // then pressed open again shuts after its wait. At rest where it was when she set it off,
                    // not where the map began it: a floor she has since raised and then set going as a lift
                    // comes back to the raised height, not the level's starting one.
                    if cycles_back(t.info.special, &t.info.description)
                        && k.seen_tic.get(&s).copied().unwrap_or(-1) < back
                    {
                        let rest = k
                            .fired_rest
                            .get(&(t.id, f.tic))
                            .and_then(|r| r.iter().find(|(x, _)| *x == s))
                            .map_or(nav.movers.initial[s], |r| r.1);
                        out[s] = vec![rest];
                    }
                    continue;
                }
                if k.seen_tic.get(&s).copied().unwrap_or(-1) < done {
                    if t.permanent() {
                        out[s] = Vec::new();
                    }
                    for x in hs {
                        add_height(&mut out[s], x);
                    }
                }
            }
        }
        // A lift or a timed door she knows comes back to where it rests, wherever she last saw it.
        // Not a crusher stopped where it is: a crusher-stop line leaves it there till something
        // starts it again.
        // Nor one that something she set off this life has moved for good since: where it
        // rests is where that left it, not where the map began it. (Memento Mori MAP27: a
        // walkway raised by a switch from 72 to 256, which a line at its end also works as
        // a lift. Believed still to come to rest at 72, it was a way up from the floor
        // below: walked onto low and ridden up. 133 waits under it.)
        let for_good: BTreeSet<usize> = k
            .fired
            .iter()
            .filter(|f| f.life == k.lives)
            .filter_map(|f| known.get(&(f.line as i64)).map(|ts| (f, ts)))
            .filter(|(_, (t, _))| t.permanent())
            .flat_map(|(f, (_, sectors))| {
                sectors
                    .iter()
                    .copied()
                    .filter(|&s| !k.doubtful(f.line, s))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (t, sectors) in known.values() {
            if !t.permanent() {
                for &s in sectors {
                    if t.info.category == Category::Crusher
                        && k.stopped_for(s, now, CRUSHER_STOPPED)
                    {
                        continue;
                    }
                    if for_good.contains(&s) {
                        continue;
                    }
                    add_height(&mut out[s], nav.movers.initial[s]);
                }
            }
        }
        // While riding, the player can feel where the floor is now. Keep the
        // predicted stop for later legs and the observed height for a dismount.
        if let Some(obs) = &k.last
            && let Some(poly) = nav.poly_in(obs.pos())
        {
            let sector = nav.sector_of_poly(poly);
            if let Some(h) = obs.height(sector)
                && obs.z.is_some_and(|z| (z - h.floor).abs() <= 1.0)
                && !out[sector].contains(&h)
                && nav.jumps.iter().any(|j| {
                    j.rising
                        .is_some_and(|r| r.sector == sector && h.floor >= r.lineup_floor)
                        && j.requires
                            .iter()
                            .any(|&(s, target)| s == sector && h.floor <= target.floor + 4.0)
                })
            {
                add_height(&mut out[sector], h);
            }
        }
        // A slot narrower than the box is walked over at its sides' floor, however deep she saw
        // it, at each floor the sides can be at.
        for &tr in nav.trenches.keys() {
            let lo = nav.trench_floor(tr, |o| {
                out[o].iter().map(|h| h.floor).fold(f64::INFINITY, f64::min)
            });
            let hi = nav.trench_floor(tr, |o| {
                out[o]
                    .iter()
                    .map(|h| h.floor)
                    .fold(f64::NEG_INFINITY, f64::max)
            });
            let floors: Vec<f64> = if lo == hi { vec![lo] } else { vec![lo, hi] };
            let mut hs: Vec<Heights> = Vec::new();
            for h in &out[tr] {
                for &floor in &floors {
                    add_height(
                        &mut hs,
                        Heights {
                            floor,
                            ceiling: h.ceiling,
                        },
                    );
                }
            }
            out[tr] = hs;
        }
        out
    }

    /// The navigator as far as she knows (rebuilt when what she knows changes). `fresh`: for the
    /// level from its start (what's spent this life works again; exits open).
    pub fn view(&mut self) -> Rc<View> {
        self.view_for(false)
    }

    pub fn view_for(&mut self, fresh: bool) -> Rc<View> {
        if fresh {
            return self.fresh_view();
        }
        self.view_with_exits(self.exits_offered)
    }

    pub(super) fn view_with_exits(&mut self, exits_offered: bool) -> Rc<View> {
        let key = self.view_key(exits_offered);
        if let Some((v, vk)) = &self.view
            && *vk == key
            && self.banned_jumps() == *v.banned_jumps()
        {
            return Rc::clone(v);
        }
        let view = Rc::new(self.build_view(false, exits_offered));
        view.set_changed_floors(
            self.knowledge
                .changed_floor
                .iter()
                .map(|(&s, &hit)| (s, hit != 0))
                .collect(),
        );
        self.view = Some((Rc::clone(&view), key));
        view
    }

    /// The navigator as she knows the level from its start (what's spent this life works
    /// again; exits open).
    pub fn fresh_view(&self) -> Rc<View> {
        Rc::new(self.build_view(true, true))
    }

    /// The once-only lines she has used this life: spent, to the planner. What such a line
    /// opens is had then or not at all.
    pub(super) fn spent_once(&self) -> BTreeSet<usize> {
        let k = &self.knowledge;
        k.fired
            .iter()
            .filter(|f| {
                f.life == k.lives
                    && self
                        .nav
                        .triggers
                        .iter()
                        .any(|t| t.line == f.line as i64 && t.once())
            })
            .map(|f| f.line)
            .collect()
    }

    /// Sectors a door or lift she pressed open this life holds open for now (as `states` has
    /// them), and the tic each starts back. Pressed: what she opened to go through. Not a lift
    /// she walked onto, which takes her away from where she was.
    pub(super) fn open_for_now(&self, tic: i64) -> BTreeMap<usize, i64> {
        let (k, nav) = (&self.knowledge, &self.nav);
        let known: BTreeMap<i64, (TriggerLine, BTreeSet<usize>)> = k
            .known_triggers()
            .into_iter()
            .map(|(t, s)| (t.line, (t, s)))
            .collect();
        let mut out: BTreeMap<usize, i64> = BTreeMap::new();
        for f in k
            .fired
            .iter()
            .filter(|f| f.life == k.lives && f.how == How::Use)
        {
            let Some((t, sectors)) = known.get(&(f.line as i64)) else {
                continue;
            };
            if t.permanent() || t.line < 0 || !cycles_back(t.info.special, &t.info.description) {
                continue;
            }
            for (s, hs) in t.effects.iter().filter(|(s, _)| sectors.contains(s)) {
                let Some(&h) = hs.first() else { continue };
                let timing = nav
                    .movers
                    .timing(t.info.special, &t.info.description, *s, h);
                let Some(hold) = timing.hold else { continue };
                let until = f.tic + (timing.travel + hold) as i64;
                if tic < until {
                    let e = out.entry(*s).or_insert(until);
                    *e = (*e).max(until);
                }
            }
        }
        out
    }

    pub(super) fn spent(&self, fresh: bool) -> (BTreeSet<usize>, BTreeSet<usize>) {
        let k = &self.knowledge;
        let once_used = |pred: &dyn Fn(Trigger, Category) -> bool| -> BTreeSet<usize> {
            if fresh {
                return BTreeSet::new();
            }
            k.fired
                .iter()
                .filter(|f| {
                    f.life == k.lives
                        && k.special(f.line)
                            .is_some_and(|i| pred(i.trigger, i.category))
                })
                .map(|f| f.line)
                .collect()
        };
        // Once-only door lines used this life open nothing again.
        let spent_doors = once_used(&|t, _| t == Trigger::D1);
        // And once-only teleporters used this life send no one anywhere.
        let spent_teleports = once_used(&|t, c| t == Trigger::W1 && c == Category::Teleport);
        (spent_doors, spent_teleports)
    }

    /// The once-only walk-over lines set off this life.
    pub(super) fn spent_walks(&self, fresh: bool) -> BTreeSet<usize> {
        if fresh {
            return BTreeSet::new();
        }
        let k = &self.knowledge;
        self.spent_once()
            .into_iter()
            .filter(|&li| k.special(li).is_some_and(|i| i.trigger == Trigger::W1))
            .collect()
    }

    pub(super) fn blocked(&self) -> BTreeSet<usize> {
        self.knowledge
            .stuck_at
            .iter()
            .filter(|&(_, &n)| n >= STUCK_TIMES)
            .map(|(&p, _)| p)
            .collect()
    }

    pub(super) fn view_key(&self, exits_offered: bool) -> ViewKey {
        let k = &self.knowledge;
        let (spent_doors, spent_teleports) = self.spent(false);
        ViewKey {
            sectors: k.sectors.len(),
            seen_polys: k.seen_polys.len(),
            visited: k.visited.len(),
            learned: k.learned.values().map(BTreeSet::len).sum(),
            teleports: k.teleports.len(),
            spent_doors,
            spent_teleports,
            spent_walks: self.spent_walks(false),
            exits_offered,
            blocked: self.blocked(),
            missed_jumps_in: self.missed_jumps_in,
            changed_floors: k
                .changed_floor
                .iter()
                .map(|(&s, &hit)| (s, hit != 0))
                .collect(),
            gone_barrels: self.gone_barrels().len(),
        }
    }

    /// The barrels the level started with, in places she has seen, that aren't standing now:
    /// gone up. (As `barrels_on_landing` has them: the map's, where she knows of them, and the
    /// game's word for which still stand.)
    pub(super) fn gone_barrels(&self) -> Vec<Point> {
        use crate::domain::BARREL_RADIUS;
        let k = &self.knowledge;
        let Some(standing) = k.last.as_ref().and_then(|o| o.barrels.as_ref()) else {
            return Vec::new();
        };
        k.known_things()
            .iter()
            .filter(|t| t.kind == crate::things::BARREL)
            .map(|t| (t.x, t.y))
            .filter(|&p| !standing.iter().any(|&b| dist(b, p) < 2.0 * BARREL_RADIUS))
            .collect()
    }

    fn build_view(&self, fresh: bool, exits_offered: bool) -> View {
        let k = &self.knowledge;
        let (spent_doors, spent_teleports) = self.spent(fresh);
        let blocked = self.blocked();
        let nav = &self.nav;
        let mut triggers = Vec::new();
        for (t, sectors) in k.known_triggers() {
            if t.linedef().is_some_and(|li| spent_doors.contains(&li)) {
                continue;
            }
            // And the slots beside them: walked over at their sides' floor, they never move to be seen
            // to.
            let mut keep: BTreeSet<usize> = sectors.clone();
            for (s, _) in &t.effects {
                if nav
                    .trenches
                    .get(s)
                    .is_some_and(|around| around.iter().any(|x| sectors.contains(x)))
                {
                    keep.insert(*s);
                }
            }
            let mut known = t.clone();
            // (not to be walked over from ground she's found she can't get over it from:
            // `note_misses`)
            if let Some(ground) = t.linedef().and_then(|li| self.uncrossable.get(&li)) {
                known.activators.retain(|p| !ground.contains(p));
            }
            known.effects.retain(|(s, _)| keep.contains(s));
            known.keep = Some(keep);
            triggers.push(known);
        }
        let mut keys_at: Vec<(Key, Vec<Point>)> = Vec::new();
        for th in k.known_things() {
            if let Some(kk) = Key::from_thing(th.kind) {
                match keys_at.iter_mut().find(|(x, _)| *x == kk) {
                    Some((_, v)) => v.push((th.x, th.y)),
                    None => keys_at.push((kk, vec![(th.x, th.y)])),
                }
            }
        }
        let mut polys: BTreeSet<usize> = k.known_polys().difference(&blocked).copied().collect();
        if !exits_offered {
            polys.retain(|p| !self.pads.0.contains(p));
        }
        let teleports: BTreeSet<usize> = k
            .teleports
            .keys()
            .copied()
            .filter(|l| !spent_teleports.contains(l))
            .collect();
        let banned = if fresh {
            BTreeSet::new()
        } else {
            self.banned_jumps()
        };
        self.nav.restricted_to(
            Restriction {
                polys,
                teleports,
                spent: spent_teleports,
                spent_walks: self.spent_walks(fresh),
                gone_barrels: if fresh {
                    Vec::new()
                } else {
                    self.gone_barrels()
                },
            },
            triggers,
            keys_at,
            banned,
        )
    }

    /// The run-jumps left out: those missed too often (and, unless with nothing else to do,
    /// those missed at all).
    pub(super) fn banned_jumps(&self) -> BTreeSet<usize> {
        let limit = if self.missed_jumps_in { JUMP_MISSES } else { 1 };
        let missed = &self.knowledge.missed_jumps;
        // (asked for at every route looked for, and of every jump the level has: what doesn't
        // turn on the jump is worked out once, and a jump's key, a string made each time,
        // only when there's something to look it up in. On a big level this was a third of
        // what choosing the next thing to do cost)
        let lapsing = self.lapsing_now().then_some(&self.lapsing_jumps.0);
        let knocked = !self.knocked_jumps.is_empty();
        let by_key = !missed.is_empty()
            || lapsing.is_some_and(|l| !l.is_empty())
            || knocked
            || !self.unsafe_jumps.is_empty()
            || !self.wedge_jumps.is_empty();
        // And strafing runs, except when there's nothing else to do: they're for where a straight
        // run won't go, not for a way round.
        self.nav
            .jumps
            .iter()
            .enumerate()
            .filter(|&(i, j)| {
                if j.strafe && !self.fallback.strafing_allowed {
                    return true;
                }
                if !by_key {
                    return false;
                }
                // (the key as made when the jumps were set, not put together again here)
                let key = &self.nav.jump_keys[i];
                missed.get(key).copied().unwrap_or(0) >= limit
                    || lapsing.is_some_and(|l| l.contains(key))
                    || (knocked
                        && self
                            .knocked_jumps
                            .get(key)
                            .is_some_and(|&till| self.clock < till))
                    || self.unsafe_jumps.contains(key)
                    || self.wedge_jumps.contains(key)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Are the jumps left out for coming too late still left out (she's learned nothing since
    /// that might change it)?
    fn lapsing_now(&self) -> bool {
        self.lapsing_jumps.1
            == self
                .knowledge
                .learned
                .values()
                .map(BTreeSet::len)
                .sum::<usize>()
    }

    /// Whether the current search may take an exit, including one offered by a fallback.
    pub(crate) fn exits_offered(&self) -> bool {
        self.exits_offered
    }

    /// The exits held back (nothing of them offered or planned through) or given back, from
    /// now: whoever directs her says when she may leave.
    pub fn hold_exits(&mut self, held: bool) {
        self.exit_held_back = held;
        self.exits_offered = !held;
    }

    pub(super) fn set_jumps(&mut self, missed_jumps_in: bool) {
        self.missed_jumps_in = missed_jumps_in;
        self.view = None; // (it holds the old edges)
    }
}
