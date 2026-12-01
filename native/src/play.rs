// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Who plays a level: the explorer alone, the explorer after every item (the expert's run), or
//! the player with monsters about (the fight).

use std::rc::Rc;

use crate::domain::{Controls, Observation};
use crate::knowledge::completion::Completionist;
use crate::knowledge::explorer::{Explorer, NoHooks, Objective, SearchPass};
use crate::knowledge::model::Knowledge;
use crate::navigator::Navigator;
use crate::tactical::arbiter::Legs;
use crate::tactical::combat::CombatChoice;
use crate::tactical::player::{MovementOwner, Player, PlayerCommand};
use crate::tactical::tuning::Tuning;

/// What this seat actually did at the end of its last `act`. Reading this
/// record neither senses the map nor asks the bot to choose again.
#[derive(Clone, Debug)]
pub struct CompletedDecision {
    pub tic: i64,
    pub seat: usize,
    pub objective: Option<Rc<Objective>>,
    pub movement: MovementOwner,
    pub combat: Option<CombatChoice>,
}
pub struct Agent {
    mode: Mode,
    completed: Option<CompletedDecision>,
}
enum Mode {
    Plain(Box<Explorer>),
    Expert(Box<Explorer>, Completionist),
    Fight(Box<Player>),
}

/// Working data for a director reading this seat's options between decisions.
#[derive(Default)]
pub(crate) struct QueryWork {
    planning: crate::knowledge::explorer::QueryPlanning,
    supplies: crate::tactical::player::RankedSupplies,
    wanted_dead: std::collections::BTreeSet<i32>,
}

impl QueryWork {
    pub(crate) fn begin(&mut self, agent: &mut Agent) -> crate::knowledge::explorer::LiveSearch {
        self.planning.begin(agent.x());
        let live = agent.x_mut().begin_query();
        self.swap_with(agent);
        live
    }

    pub(crate) fn end(&mut self, agent: &mut Agent, live: crate::knowledge::explorer::LiveSearch) {
        self.swap_with(agent);
        agent.x_mut().end_query(live);
    }

    fn swap_with(&mut self, agent: &mut Agent) {
        self.planning.swap_with(agent.x_mut());
        if let Some(p) = agent.player_mut() {
            p.swap_query_supplies(&mut self.supplies, &mut self.wanted_dead);
        }
    }
}

impl Agent {
    /// `fight`: monsters in at that skill (0: none); `expert`: every item, then out (`lives - 1`
    /// levels again she may ask for); `tune`: the numbers she judges a fight by.
    pub fn new(
        nav: &Rc<Navigator>,
        knowledge: Knowledge,
        fight: i32,
        expert: bool,
        lives: i32,
        tune: Rc<Tuning>,
    ) -> Agent {
        let mode = if fight > 0 {
            let mut p = Player::new(Rc::clone(nav), knowledge, tune);
            if expert {
                p.complete(lives - 1); // (every item as well as fighting: --complete)
            }
            Mode::Fight(Box::new(p))
        } else if expert {
            let mut x = Explorer::new(Rc::clone(nav), knowledge);
            let c = Completionist::new(&mut x, lives - 1);
            Mode::Expert(Box::new(x), c)
        } else {
            Mode::Plain(Box::new(Explorer::new(Rc::clone(nav), knowledge)))
        };
        Self {
            mode,
            completed: None,
        }
    }

    pub fn completed(&self) -> Option<&CompletedDecision> {
        self.completed.as_ref()
    }

    pub fn x(&self) -> &Explorer {
        match &self.mode {
            Mode::Plain(x) | Mode::Expert(x, _) => x,
            Mode::Fight(p) => &p.explorer,
        }
    }

    pub fn x_mut(&mut self) -> &mut Explorer {
        match &mut self.mode {
            Mode::Plain(x) | Mode::Expert(x, _) => x,
            Mode::Fight(p) => &mut p.explorer,
        }
    }

    pub fn act(&mut self, obs: &Observation, last: Option<&Controls>) -> Controls {
        let route = MovementOwner::Legs(Legs::Route);
        let command = match &mut self.mode {
            Mode::Plain(x) => PlayerCommand::movement(x.act(obs, last, &mut NoHooks), route),
            Mode::Expert(x, c) => PlayerCommand::movement(x.act(obs, last, c), route),
            Mode::Fight(p) => p.command(obs, last),
        };
        // (`--keys`: whatever she'd do, done with the keys a keyboard has)
        let c = command.controls;
        let c = match self.x_mut().keys.as_mut() {
            Some(k) => {
                let got = k.press(obs.tic, c);
                if crate::debug::on().keys {
                    eprintln!(
                        "tic {}: at ({:.0}, {:.0}) facing {:.0} going {:?}: asked ({:.0}, {:.0}) turn {:.1}, keys ({:.0}, {:.0})",
                        obs.tic, obs.x, obs.y, obs.angle,
                        obs.velocity.map(|v| (v.0.round(), v.1.round())),
                        c.forward * if c.run { 1.0 } else { 0.5 }, c.strafe * if c.run { 1.0 } else { 0.5 }, c.turn, got.forward, got.strafe
                    );
                }
                got
            }
            None => c,
        };
        self.completed = Some(CompletedDecision {
            tic: obs.tic,
            seat: obs.me,
            objective: self.x().current.clone(),
            movement: command.owner,
            combat: command.combat,
        });
        c
    }

    /// Her movement by keys from here on (`--keys`, `motor::keys`): her hand as fast as her
    /// tuning has it.
    pub fn keys_only(&mut self) {
        let hand = match &mut self.mode {
            Mode::Fight(p) => p.hand(),
            _ => crate::tactical::tuning::Hand::default(),
        };
        crate::motor::keys::set_on();
        self.x_mut().keys = Some(crate::motor::keys::Keys::new(hand));
    }

    /// The objectives she last chose from, for showing (`Explorer::objectives_shown`: asking
    /// changes nothing she does).
    pub fn objectives(&mut self) -> Vec<Objective> {
        self.x_mut().objectives_shown()
    }

    /// Her options now, best first, with whoever's playing's own wants in (evil-boom drive).
    pub fn ranked(&mut self, obs: &Observation, pass: impl Into<SearchPass>) -> Vec<Objective> {
        self.ranked_with_exits(obs, pass.into(), self.x().exits_offered())
    }

    pub(crate) fn ranked_with_exits(
        &mut self,
        obs: &Observation,
        pass: SearchPass,
        exits_offered: bool,
    ) -> Vec<Objective> {
        match &mut self.mode {
            Mode::Plain(x) => x.ranked_with_exits(obs, pass, &mut NoHooks, exits_offered),
            Mode::Expert(x, c) => x.ranked_with_exits(obs, pass, c, exits_offered),
            Mode::Fight(p) => p.ranked_with_exits(obs, pass, exits_offered),
        }
    }

    /// The watcher restored an earlier game state. Its discarded command no longer describes this seat.
    pub fn gone_back(&mut self, since: i64, tic: i64) {
        self.completed = None;
        self.x_mut().gone_back(since, tic);
    }

    /// The level begun again with no death to note.
    pub fn start_over(&mut self) {
        self.completed = None;
        match &mut self.mode {
            Mode::Plain(x) | Mode::Expert(x, _) => x.restart(),
            Mode::Fight(p) => p.start_over(),
        }
    }

    pub fn restart(&mut self) {
        self.completed = None;
        match &mut self.mode {
            Mode::Plain(x) | Mode::Expert(x, _) => x.restart(),
            Mode::Fight(p) => p.restart(),
        }
    }

    /// Dead in a co-op game and born again at her start, the level going on as it is.
    pub fn reborn(&mut self) {
        self.completed = None;
        match &mut self.mode {
            Mode::Plain(x) | Mode::Expert(x, _) => x.reborn(),
            Mode::Fight(p) => p.reborn(),
        }
    }

    /// (a level again, asked for by the expert's run, counted: a run played back)
    pub fn used_restart(&mut self) {
        if let Mode::Expert(_, c) = &mut self.mode {
            c.restarts -= 1;
        }
    }

    /// (no level again to be had: out with what she has)
    pub fn no_more_restarts(&mut self) {
        if let Mode::Expert(_, c) = &mut self.mode {
            c.restarts = 0;
        }
    }

    pub fn player(&self) -> Option<&Player> {
        match &self.mode {
            Mode::Fight(p) => Some(p),
            _ => None,
        }
    }

    pub(crate) fn configure_advisor(
        &mut self,
        path: Option<&std::path::Path>,
        live: bool,
    ) -> Result<(), String> {
        if let (Some(path), Some(player)) = (path, self.player_mut()) {
            let config = crate::advisor::Config::load(path)?;
            player.advise(crate::advisor::Advisor::new(config, live)?);
        }
        Ok(())
    }

    pub fn player_mut(&mut self) -> Option<&mut Player> {
        match &mut self.mode {
            Mode::Fight(p) => Some(p),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        control::directed::Director,
        domain::Thing,
        test_support::{observed_room, Wall},
    };
    #[test]
    fn decisions_are_seat_local_completed_commands_and_end_with_the_life() {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        let new_agent = || {
            Agent::new(
                &nav,
                Knowledge::new(nav.clone(), false, false),
                3,
                false,
                1,
                Rc::new(Tuning::default()),
            )
        };
        let mut a = new_agent();
        let mut b = new_agent();
        let mut director = Director::new();
        let mut other = obs.clone();
        other.me = 1;
        b.act(&other, None);
        assert!(a.completed().is_none());
        // A lost soul in view above the pistol's autoaim. The target and the
        // aim calculation's hold belong to the same published command.
        obs.angle = 0.0;
        obs.things = Some(vec![Thing {
            id: 42,
            name: "LostSoul",
            category: "Monster",
            x: obs.x + 12.0,
            y: obs.y,
            z: 72.0,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            health: 100,
            angle: 180.0,
            owner: -1,
            state: 0,
            after_her: true,
            attack: -1,
        }]);
        let mut command = None;
        for _ in 0..70 {
            command = Some(a.act(&obs, command.as_ref()));
            if a.completed()
                .unwrap()
                .combat
                .is_some_and(|c| c.target == Some(42) && c.held_fire.is_some())
            {
                break;
            }
            obs.tic += 1;
        }
        let previous = a.completed().unwrap().clone();
        assert_eq!(previous.seat, 0);
        let fight = previous.combat.expect("a perceived monster");
        assert_eq!(fight.target, Some(42));
        assert!(fight.held_fire.is_some(), "{fight:?}");
        assert!(!command.unwrap().attack);
        obs.tic += 1;
        obs.health = Some(63.0);
        director.tick(&mut a, &obs);
        assert_eq!((director.now.tic, director.now.health), (obs.tic, 63.0));
        assert_eq!(director.now.decision.as_ref().unwrap().tic, obs.tic - 1);
        assert_eq!(
            director
                .now
                .decision
                .as_ref()
                .unwrap()
                .combat
                .unwrap()
                .held_fire,
            fight.held_fire
        );
        assert_eq!(b.completed().unwrap().seat, 1);
        assert!(b.completed().unwrap().combat.is_none());
        obs.things = Some(vec![]);
        a.act(&obs, command.as_ref());
        assert!(a
            .completed()
            .unwrap()
            .combat
            .is_none_or(|c| c.target.is_none() && c.held_fire.is_none()));
        a.reborn();
        director.reborn(&a, &obs, None);
        assert!(a.completed().is_none() && director.now.decision.is_none());
        assert_eq!(b.completed().unwrap().tic, other.tic);
        b.restart();
        assert!(b.completed().is_none());
        a.act(&obs, None);
        a.start_over();
        assert!(a.completed().is_none());
    }
}
