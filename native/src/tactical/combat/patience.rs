// 📡 free trading signals — daily picks: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! How long she keeps at a monster she's getting nowhere with: one ledger for every such clock.
//! An effort (closing in on what's out of reach, standing with no shot, hitting it and not
//! hurting it, walking at it and getting no nearer, keeping at it out of sight again and again) is kept at for so long, the clock set back
//! by progress where there's a measure of it, started afresh after a break where the effort's one
//! that comes and goes; out of patience, the monster's given up on a while, whichever effort it
//! was.

use std::collections::BTreeMap;

/// Till when one left alone by a move is left this time, and how many times that makes:
/// `first` the first time, twice as long each time after (up to 32 times as long). Left for
/// the one length every time, a pit of demons was gone round for ever: twenty seconds at each,
/// and the first was hers again before she'd done with the last.
pub(super) fn left_till(before: Option<&(i64, u32)>, tic: i64, first: i64) -> (i64, u32) {
    let times = before.map_or(0, |&(_, n)| n);
    (tic + (first << times.min(5)), times + 1)
}

/// On expiry the tree records the step cooldown and gives the target up before passing.
pub(super) enum ShotStep {
    Seek,
    Leave((i64, u32)),
}

/// What she's trying, at one monster.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effort {
    /// closing in on it, out of the gun's reach
    Closing,
    /// ...and how near she's got: the measure
    ClosingStall,
    /// standing to fight it with no shot at it
    NoShot,
    /// at it in melee: its health is the measure
    MeleeUnhurt,
    /// closing in to hit it in melee: how near she's got is the measure
    MeleeNoNearer,
    /// closing in on it invulnerable: how near she's got is the measure
    UnhurtNoNearer,
    /// kept at out of sight, time and again, with no shot at it in between
    LostAgain,
    /// kept clear of, outmatched, with it in sight throwing nothing at her: her health is the
    /// measure
    KeptClear,
    /// stepped to for a shot at it, time and again: its health is the measure
    SteppedFor,
    /// backed off from, on and on: its health is the measure
    BackedFrom,
    /// kept off from, out to her gun's distance, on and on: its health is the measure
    KeptOff,
}

#[derive(Clone, Copy, Debug)]
struct Trying {
    /// since when, or since the last progress
    since: i64,
    /// when last at it
    last: i64,
    /// the measure's best yet
    best: f64,
}

/// The ledger.
#[derive(Clone, Debug, Default)]
pub struct Patience {
    trying: BTreeMap<(Effort, i32), Trying>,
    /// given up on, by id, till when
    given_up: BTreeMap<i32, i64>,
}

impl Patience {
    /// Only damage resets continuous effort to find a firing lane. On expiry the next
    /// step cooldown depends on previous attempts, even if the old cooldown has elapsed.
    pub(super) fn shot_step(
        &mut self,
        id: i32,
        health: i32,
        tic: i64,
        limits: &crate::tactical::tuning::Engage,
        no_step: &BTreeMap<i32, (i64, u32)>,
    ) -> ShotStep {
        match self.movement_cooldown(
            Effort::SteppedFor,
            id,
            tic,
            Some(health),
            limits,
            no_step.get(&id),
        ) {
            Some(cooldown) => ShotStep::Leave(cooldown),
            None => ShotStep::Seek,
        }
    }

    /// Movement kept up without a break longer than two seconds. When the clock runs
    /// out, the move's own previous cooldown determines the next one.
    pub(super) fn movement_cooldown(
        &mut self,
        effort: Effort,
        id: i32,
        tic: i64,
        health: Option<i32>,
        limits: &crate::tactical::tuning::Engage,
        previous: Option<&(i64, u32)>,
    ) -> Option<(i64, u32)> {
        const BREAK: i64 = 2 * 35;
        self.spent(
            effort,
            id,
            tic,
            limits.close_give_up,
            health.map(|hp| (f64::from(hp), 0.0)),
            Some(BREAK),
        )
        .then(|| left_till(previous, tic, limits.given_up_tics))
    }

    /// Closing to striking distance: a gain in range or a break longer than the stall
    /// interval starts the approach clock afresh. Each kind of approach has its own clock.
    pub(super) fn approach_stalled(
        &mut self,
        effort: Effort,
        id: i32,
        tic: i64,
        distance: f64,
        limits: &crate::tactical::tuning::Engage,
    ) -> bool {
        self.spent(
            effort,
            id,
            tic,
            limits.melee_stall,
            Some((distance, limits.melee_gain)),
            Some(limits.melee_stall),
        )
    }

    /// Out of patience keeping clear of a quiet shooter? An attack or incoming missile
    /// ends the quiet spell. A new low in her health restarts the wait from that tic.
    pub(super) fn quiet_shooter_expired(
        &mut self,
        id: i32,
        tic: i64,
        health: f64,
        under_fire: bool,
        limit: i64,
    ) -> bool {
        if under_fire {
            self.rest(Effort::KeptClear, id);
            return false;
        }
        self.spent(
            Effort::KeptClear,
            id,
            tic,
            limit,
            Some((health, 0.0)),
            Some(limit),
        )
    }

    /// She's at `effort` on monster `id` this tic: is she out of patience with it? Kept at for
    /// `limit` tics. `measure`: (what it's at now, how much less than its best yet counts as
    /// progress): progress sets the clock back. `stale`: not at it for longer than this, the
    /// clock starts afresh. Out of patience, the effort's forgotten (the next starts afresh):
    /// the caller gives the monster up.
    pub fn spent(
        &mut self,
        effort: Effort,
        id: i32,
        tic: i64,
        limit: i64,
        measure: Option<(f64, f64)>,
        stale: Option<i64>,
    ) -> bool {
        let fresh = Trying {
            since: tic,
            last: tic,
            best: measure.map_or(0.0, |m| m.0),
        };
        let mut t = self
            .trying
            .get(&(effort, id))
            .copied()
            .filter(|t| stale.is_none_or(|s| tic - t.last <= s))
            .unwrap_or(fresh);
        if let Some((now, _)) = measure.filter(|&(now, gain)| now < t.best - gain) {
            t.since = tic;
            t.best = now;
        }
        if tic - t.since > limit {
            self.trying.remove(&(effort, id));
            return true;
        }
        t.last = tic;
        self.trying.insert((effort, id), t);
        false
    }

    /// The effort's got somewhere, or is over: its clock from the start next time.
    pub fn rest(&mut self, effort: Effort, id: i32) {
        self.trying.remove(&(effort, id));
    }

    /// Give id up till `until`.
    pub fn give_up(&mut self, id: i32, until: i64) {
        self.given_up.insert(id, until);
    }

    /// id's no longer given up on, if it was till `until` (who gave it up takes that back:
    /// given up on since by another, till another time, it stays so).
    pub fn take_back(&mut self, id: i32, until: i64) {
        if self.given_up.get(&id) == Some(&until) {
            self.given_up.remove(&id);
        }
    }

    /// Is id given up on, at `tic`?
    pub fn given_up(&self, id: i32, tic: i64) -> bool {
        self.given_up.get(&id).is_some_and(|&until| tic < until)
    }
}
