// 📡 Signals → https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! How things stand this tic, as she'd be told it: worked out once a tic and read by everything
//! that tells her (her status's gist, the look's danger line, the fight's questions), so they
//! can't disagree. From the fight's own assessment (`Combat::now`) and its move, and her health.

use std::collections::BTreeMap;

use super::{engaged, Director};
use crate::domain::Observation;
use crate::play::{Agent, CompletedDecision};
use crate::tactical::combat::Move;
use crate::tactical::{arbiter::Legs, player::MovementOwner};

#[derive(Clone, Debug, Default)]
pub struct Situation {
    pub tic: i64,
    pub health: f64,
    pub armor: f64,
    /// what's fighting her (`Combat::engaged`), by kind: how many
    pub against: BTreeMap<&'static str, usize>,
    /// the odds too long (the assessment's)
    pub outmatched: bool,
    pub surrounded: bool,
    pub short_of_ammo: bool,
    /// an arch-vile in sight she can't kill in a moment
    pub vile: bool,
    /// a boss among what's fighting her
    pub boss: bool,
    /// Published at the end of this seat's previous command. Observation fields above use `tic`.
    pub decision: Option<CompletedDecision>,
    /// A retreat is currently planned (also used when offering a retreat order).
    pub retreating: bool,
}

impl Situation {
    pub(super) fn held_fire(&self) -> Option<crate::tactical::combat::HeldFire> {
        self.decision.as_ref()?.combat?.held_fire
    }

    pub fn fighting(&self) -> bool {
        !self.against.is_empty()
    }

    /// The danger in a word, from the assessment: deadly (outmatched), dangerous (something's
    /// fighting her), safe.
    pub fn danger(&self) -> &'static str {
        if self.outmatched {
            "deadly"
        } else if self.fighting() {
            "dangerous"
        } else {
            "safe for now"
        }
    }

    /// What the fight's doing, in a few words ("falling back", "dodging", "fighting it out").
    pub fn doing(&self) -> &'static str {
        self.fight_words(false)
    }

    pub(super) fn fight_words(&self, explain: bool) -> &'static str {
        let decision = self.decision.as_ref();
        if decision.is_some_and(|d| d.movement == MovementOwner::Legs(Legs::Retreat)) {
            return "falling back";
        }
        use Move::*;
        match decision.and_then(|d| d.combat).map(|d| d.kind) {
            Some(
                Dodging | Ducking | Ducked | OutOfVileSight | OffCrusher | OffLitBarrel | OffBarrel,
            ) => {
                if explain {
                    "getting out of the way of a shot"
                } else {
                    "getting out of the way"
                }
            }
            Some(KeepingClear | HidingFromOutmatcher | BackingOff) => "keeping clear",
            Some(KeepingOff) => "keeping off them",
            Some(GettingPast | ShootingOnTheWay | ToErrand) => {
                if explain {
                    "pushing on and shooting on the way"
                } else {
                    "pushing on, shooting on the way"
                }
            }
            Some(Sneaking | LeavingToIt | SettingOn) => "letting them be",
            Some(MeleeClosing | ClosingIn | ClosingOutOfReach) => "closing in",
            Some(OutOfReach | Unarmed) => "going on past",
            None => match decision.map(|d| d.movement) {
                Some(MovementOwner::Waiting) => "waiting where you fell back",
                Some(MovementOwner::Boss) => "keeping to your objective",
                Some(MovementOwner::Legs(Legs::Route)) => "following your route",
                _ => "in a fight",
            },
            Some(
                ShakingOff | BfgHold | ThroughBarrels | MeleeAt | SteppingForShot
                | WaitingOutCrusher | Standing | LostSight | RocketHeld | RocketTurnedOff | Looking,
            ) => {
                if explain {
                    "standing and fighting"
                } else {
                    "fighting it out"
                }
            }
        }
    }
}

impl Director {
    /// How things stand now (worked out once a tic, in `tick`).
    pub(super) fn take_stock(&mut self, agent: &Agent, obs: &Observation) {
        let mut against: BTreeMap<&'static str, usize> = BTreeMap::new();
        for t in engaged(agent, obs) {
            *against.entry(t.name).or_insert(0) += 1;
        }
        let boss = against
            .keys()
            .any(|n| crate::bestiary::monster(n).is_some_and(|m| m.boss));
        let p = agent.player();
        let now = p.map(|p| &p.combat().now);
        self.now = Situation {
            tic: obs.tic,
            health: obs.health.unwrap_or(0.0),
            armor: obs.armor.unwrap_or(0.0),
            against,
            outmatched: now.is_some_and(|n| n.outmatched),
            surrounded: now.is_some_and(|n| n.surrounded),
            short_of_ammo: now.is_some_and(|n| n.short_of_ammo),
            vile: now.is_some_and(|n| n.vile),
            boss,
            decision: agent.completed().cloned(),
            retreating: p.is_some_and(crate::tactical::player::Player::falling_back),
        };
    }
}
