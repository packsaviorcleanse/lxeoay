// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Characterize the reset entry points used by the watcher and co-op seats.

use crate::control::directed::{Director, Event, Order};
use crate::domain::{Observation, Thing};
use crate::knowledge::explorer::{Kind, Objective};
use crate::knowledge::model::Knowledge;
use crate::play::Agent;
use crate::test_support::{observed_room, Wall};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transition {
    Death,
    RequestedRestart,
    Rebirth,
    NewMap,
}
use Transition::*;

fn room(walls: [Wall; 4]) -> (Agent, Observation) {
    let (nav, obs) = observed_room(walls);
    let known = Knowledge::new(nav.clone(), false, false);
    let mut agent = Agent::new(&nav, known, 3, false, 1, Default::default());
    Director::take_over(&mut agent);
    (agent, obs)
}

impl Transition {
    fn apply(self, d: &mut Director, agent: &mut Agent, obs: &mut Observation) {
        match self {
            Death => {
                d.died(obs.tic, true, &[]);
                agent.restart();
                Director::take_over(agent);
            }
            RequestedRestart => {
                agent.start_over();
                d.restarted(obs.tic);
            }
            Rebirth => {
                d.died(obs.tic, false, &[]);
                agent.reborn();
                Director::take_over(agent);
                d.reborn(agent, obs, None);
            }
            NewMap => {
                d.new_map();
                (*agent, *obs) = room([Wall::PLAIN; 4]);
            }
        }
    }
}

#[test]
fn transition_keeps_map_names_and_standing_goals_at_their_own_lifetimes() {
    for change in [Death, RequestedRestart, Rebirth, NewMap] {
        let (mut agent, mut obs) = room([Wall::PLAIN, Wall::PLAIN, Wall::EXIT_SWITCH, Wall::PLAIN]);
        let mut d = Director::new();
        d.idle_auto = None;
        agent.x_mut().sense(&obs, None);
        assert!(agent.x().knowledge.mapped.contains(&2));
        d.set_goal(&mut agent, &obs, "supplies").unwrap();
        let goal = d.goal_label().unwrap();
        d.name("exit-l2", "Lift room").unwrap();
        let next = Objective::new(Kind::Visit, (obs.x + 32.0, obs.y), "look by the lift");
        assert!(agent.x_mut().take(&obs, next));
        d.order_with(Order::Exit, false, true);
        assert!(d.leaving());
        d.ask_next(&obs, "What next?".into()).unwrap();
        change.apply(&mut d, &mut agent, &mut obs);
        assert!(agent.x().current.is_none() && agent.x().follower.is_none());
        assert!(d.idle(&agent) && !d.leaving() && d.question().is_none());
        assert_eq!(d.goal_label(), Some(goal));
        assert_eq!(
            d.resolve("Lift room"),
            if change == NewMap {
                "Lift room"
            } else {
                "exit-l2"
            }
        );
        assert_eq!(agent.x().knowledge.mapped.contains(&2), change != NewMap);
        let deaths = &agent.player().unwrap().fight.deaths;
        if matches!(change, Death | Rebirth) {
            assert_eq!(deaths.len(), 1);
            assert_eq!(deaths[0].label, "look by the lift");
        } else {
            assert!(deaths.is_empty());
        }
    }
}

fn baron(obs: &Observation) -> Thing {
    Thing {
        id: 17,
        name: "BaronOfHell",
        category: "Monster",
        x: obs.x + 64.0,
        y: obs.y,
        z: 0.0,
        vx: 0.0,
        vy: 0.0,
        vz: 0.0,
        health: 1000,
        angle: 180.0,
        owner: -1,
        state: 0,
        after_her: true,
        attack: -1,
    }
}

#[test]
fn transition_distinguishes_last_sight_selection_and_kills_already_reported() {
    for change in [Death, RequestedRestart, Rebirth, NewMap] {
        let (mut agent, mut obs) = room([Wall::PLAIN; 4]);
        let mut d = Director::new();
        d.idle_auto = None;
        let mut survivor = baron(&obs);
        // The lost soul can still be alive after every counted monster is dead.
        survivor.id = 18;
        survivor.name = "LostSoul";
        survivor.health = 100;
        let start = survivor.x;
        obs.things = Some(vec![baron(&obs), survivor.clone()]);
        agent.player_mut().unwrap().combat_mut().observe(&obs);
        obs.tic += 1;
        survivor.x += 48.0;
        obs.things = Some(vec![survivor.clone()]);
        agent.player_mut().unwrap().combat_mut().observe(&obs);
        d.tally.kills = (1, 1);
        d.tick(&mut agent, &obs);
        assert!(d.reports.iter().any(|r| r.event == Event::BigKill));
        assert!(d.reports.iter().any(|r| r.event == Event::AllDead));
        d.fight(&mut agent, &obs, "target", Some("monster-18"), Some(10.0))
            .unwrap();
        // Give the director's order to the player, then let the fight select the target.
        for _ in 0..35 {
            obs.tic += 1;
            d.tick(&mut agent, &obs);
            agent.act(&obs, None);
            if agent.player().unwrap().combat().target == Some(survivor.id) {
                break;
            }
        }
        let c = agent.player().unwrap().combat();
        assert_eq!(c.target, Some(18));
        assert_eq!(c.preferred_target(obs.tic).map(|t| t.id), Some(18));
        assert!(c.known_dead(17));
        assert_eq!(c.known[&18].x, survivor.x);
        d.reports.clear();

        change.apply(&mut d, &mut agent, &mut obs);
        let c = agent.player().unwrap().combat();
        assert!(c.target.is_none() && c.visible.is_empty());
        assert_eq!(c.known_dead(17), change == Rebirth);
        match change {
            NewMap => assert!(c.known.is_empty()),
            Rebirth => {
                assert_eq!(c.known[&18].x, survivor.x);
                assert!(!c.known[&18].foreknown);
            }
            Death | RequestedRestart => {
                assert_eq!(c.known[&18].x, start);
                assert!(c.known[&18].foreknown);
            }
        }
        obs.tic += 1;
        d.tally.kills = if change == Rebirth { (1, 1) } else { (0, 1) };
        d.tick(&mut agent, &obs);
        assert!(agent
            .player()
            .unwrap()
            .combat()
            .preferred_target(obs.tic)
            .is_none());
        assert!(!d
            .reports
            .iter()
            .any(|r| matches!(r.event, Event::BigKill | Event::AllDead)));
        // The same map-local ID can die and be announced again in a restarted or new world.
        if change != Rebirth {
            obs.things = Some(vec![baron(&obs)]);
            agent.player_mut().unwrap().combat_mut().observe(&obs);
            obs.tic += 1;
            obs.things = Some(Vec::new());
            agent.player_mut().unwrap().combat_mut().observe(&obs);
            d.tally.kills = (1, 1);
            d.tick(&mut agent, &obs);
            assert_eq!(
                d.reports
                    .iter()
                    .filter(|r| r.event == Event::BigKill)
                    .count(),
                1
            );
            assert_eq!(
                d.reports
                    .iter()
                    .filter(|r| r.event == Event::AllDead)
                    .count(),
                1
            );
        }
    }
}

/// Both the player's retreat logic and the combat tree read this policy.
fn retreat_health(agent: &Agent) -> f64 {
    let player = agent.player().unwrap();
    assert!(std::rc::Rc::ptr_eq(
        &player.fight.tune,
        &player.combat().tune
    ));
    player.combat().tune.retreat.health
}

#[test]
fn timed_stance_releases_to_the_current_policy_at_reset_or_expiry() {
    for (policy, standing) in [("careful", 55.0), ("steady", 40.0)] {
        for change in [
            None,
            Some(Death),
            Some(RequestedRestart),
            Some(Rebirth),
            Some(NewMap),
        ] {
            let (mut agent, mut obs) = room([Wall::PLAIN; 4]);
            let mut d = Director::new();
            d.idle_auto = None;
            d.set_policy(&obs, "stance", policy).unwrap();
            d.tick(&mut agent, &obs);
            assert_eq!(retreat_health(&agent), standing);
            d.fight(&mut agent, &obs, "bold", None, Some(1.0)).unwrap();
            assert_eq!(retreat_health(&agent), 30.0);
            assert!(d
                .calls(&agent, obs.tic)
                .iter()
                .any(|s| s == "Stance: bold (director, 1 s)"));

            if let Some(reset) = change {
                reset.apply(&mut d, &mut agent, &mut obs);
                if reset != NewMap {
                    assert_eq!(
                        retreat_health(&agent),
                        standing,
                        "{reset:?} before the next tic"
                    );
                }
                obs.tic += 1;
            } else {
                obs.tic += 34;
                d.tick(&mut agent, &obs);
                assert_eq!(retreat_health(&agent), 30.0);
                obs.tic += 1;
            }
            d.tick(&mut agent, &obs);
            assert!(d
                .calls(&agent, obs.tic)
                .contains(&format!("Stance: {policy}")));
            assert_eq!(
                retreat_health(&agent),
                standing,
                "{change:?} before the next decision"
            );
            agent.act(&obs, None);
            assert_eq!(retreat_health(&agent), standing);
        }
    }
}

use crate::advisor::{Advisor, Config, Question, Stance};

fn first_advisor(tic: i64, point: &'static str, options: &[&str]) -> Advisor {
    let mut advisor = Advisor::new(
        Config {
            backend: "first".into(),
            base_url: String::new(),
            model: String::new(),
            api_key: String::new(),
            api_key_env: String::new(),
            latency_tics: 1,
            target_every: 35,
            stance_every: 105,
            hold_tics: 7,
            min_share: 0.5,
            stances: vec![Stance {
                name: "bold".into(),
                says: "bold".into(),
                tuning: serde_json::json!({"retreat":{"health":23.0}}),
            }],
        },
        false,
    )
    .unwrap();
    advisor.ask(Question {
        point,
        tic,
        state: String::new(),
        instructions: String::new(),
        options: options.iter().map(|&o| (o.into(), o.into())).collect(),
    });
    advisor
}

#[test]
fn same_map_reset_preserves_the_advisors_stance_and_its_own_deadline() {
    for change in [Death, RequestedRestart, Rebirth] {
        for previous_director_order in [false, true] {
            let (mut agent, mut obs) = room([Wall::PLAIN; 4]);
            let mut d = Director::new();
            d.idle_auto = None;
            d.tick(&mut agent, &obs);
            if previous_director_order {
                // The two sources can use the same name with different tuning.
                d.fight(&mut agent, &obs, "bold", None, Some(10.0)).unwrap();
            }
            agent.player_mut().unwrap().advise(first_advisor(
                obs.tic,
                "stance",
                &["bold", "steady"],
            ));
            obs.tic += 1;
            agent.act(&obs, None);
            assert_eq!(
                retreat_health(&agent),
                if previous_director_order { 30.0 } else { 23.0 }
            );
            change.apply(&mut d, &mut agent, &mut obs);
            assert_eq!(retreat_health(&agent), 23.0);
            for (tics, expected) in [(1, 23.0), (5, 23.0), (1, 55.0)] {
                obs.tic += tics;
                d.tick(&mut agent, &obs);
                agent.act(&obs, None);
                assert_eq!(retreat_health(&agent), expected, "{change:?}");
            }
        }
    }
}

// With all three tunings distinct, verify both the retreat threshold and what Neuro reads.
fn check_stance(
    agent: &Agent,
    d: &Director,
    obs: &Observation,
    health: f64,
    label: &str,
    call: &str,
) {
    assert_eq!(retreat_health(agent), health, "tic {}", obs.tic);
    assert!(
        d.status(agent, obs).contains(&format!("; stance: {label}")),
        "tic {}",
        obs.tic
    );
    assert!(
        d.calls(agent, obs.tic).contains(&format!("Stance: {call}")),
        "tic {}",
        obs.tic
    );
}

#[test]
fn stance_priority_in_both_arrival_orders_and_at_each_deadline() {
    for (directed_at, advised_at) in [(1, 5), (5, 1), (1, 1)] {
        let director_end = directed_at + 35;
        for advisor_end in [12, director_end, 50] {
            let (mut agent, mut obs) = room([Wall::PLAIN; 4]);
            let start = obs.tic;
            let mut d = Director::new();
            d.set_policy(&obs, "stance", "steady").unwrap();
            d.tick(&mut agent, &obs);
            let mut advisor = first_advisor(start + advised_at - 1, "stance", &["bold", "steady"]);
            advisor.config.hold_tics = advisor_end - advised_at;
            agent.player_mut().unwrap().advise(advisor);
            for dt in 0..=50 {
                obs.tic = start + dt;
                if dt == directed_at {
                    d.fight(&mut agent, &obs, "careful", None, Some(1.0))
                        .unwrap();
                }
                d.tick(&mut agent, &obs);
                agent.act(&obs, None);
                if (directed_at..director_end).contains(&dt) {
                    check_stance(
                        &agent,
                        &d,
                        &obs,
                        55.0,
                        "careful (director)",
                        "careful (director, 1 s)",
                    );
                } else if (advised_at..advisor_end).contains(&dt) {
                    let remaining = (advisor_end - dt + 34) / 35;
                    check_stance(
                        &agent,
                        &d,
                        &obs,
                        23.0,
                        "bold (advisor)",
                        &format!("bold (advisor, {remaining} s)"),
                    );
                } else {
                    check_stance(&agent, &d, &obs, 40.0, "steady", "steady");
                }
            }
        }
    }
}

#[test]
fn cancelling_a_director_stance_reveals_live_advice_over_the_latest_policy() {
    for release in ["steady", "auto"] {
        let (mut agent, mut obs) = room([Wall::PLAIN; 4]);
        let start = obs.tic;
        let mut d = Director::new();
        d.tick(&mut agent, &obs);
        d.fight(&mut agent, &obs, "careful", None, Some(5.0))
            .unwrap();
        agent
            .player_mut()
            .unwrap()
            .advise(first_advisor(start, "stance", &["bold", "steady"]));
        obs.tic += 1;
        agent.act(&obs, None);
        d.set_policy(&obs, "stance", "steady").unwrap();
        d.set_policy(&obs, "save", "none").unwrap();
        d.tick(&mut agent, &obs);
        check_stance(
            &agent,
            &d,
            &obs,
            55.0,
            "careful (director)",
            "careful (director, 5 s)",
        );
        assert_eq!(agent.player().unwrap().combat().tune.guns.save_from, 8);
        d.fight(&mut agent, &obs, release, None, None).unwrap();
        check_stance(
            &agent,
            &d,
            &obs,
            23.0,
            "bold (advisor)",
            "bold (advisor, 1 s)",
        );
        assert_eq!(agent.player().unwrap().combat().tune.guns.save_from, 8);
        // Cancelling a different director order cannot erase the advisor's choice.
        d.fight(&mut agent, &obs, "hold_fire", None, Some(2.0))
            .unwrap();
        d.fight(&mut agent, &obs, "auto", None, None).unwrap();
        check_stance(
            &agent,
            &d,
            &obs,
            23.0,
            "bold (advisor)",
            "bold (advisor, 1 s)",
        );
        obs.tic = start + 8;
        d.tick(&mut agent, &obs);
        agent.act(&obs, None);
        check_stance(&agent, &d, &obs, 40.0, "steady", "steady");
    }
}

fn two_opponents() -> (Agent, Observation, Director) {
    let (mut agent, mut obs) = room([Wall::PLAIN; 4]);
    let mut first = baron(&obs);
    first.name = "ChaingunGuy";
    let mut second = first.clone();
    second.id = 18;
    second.name = "DoomImp";
    second.x += 96.0;
    obs.things = Some(vec![first, second]);
    agent.player_mut().unwrap().combat_mut().observe(&obs);
    (agent, obs, Director::new())
}

#[test]
fn a_live_director_target_wins_and_returns_when_visible_again() {
    let (mut agent, mut obs, mut director) = two_opponents();
    director
        .fight(&mut agent, &obs, "target", Some("monster-18"), Some(10.0))
        .unwrap();
    let start = obs.tic;
    let in_sight = obs.things.as_ref().unwrap()[1].x;
    let player = agent.player_mut().unwrap();
    player.asked = (start, start);
    player.advise(first_advisor(start, "target", &["m17", "m18"]));
    // The advisor arrives at +1 and expires at +8. The order lasts through both.
    for (dt, visible, preferred, selected) in [
        (0, true, Some(18), 18),
        (1, true, Some(18), 18),
        (2, false, Some(17), 17),
        (3, true, Some(18), 18),
        (8, true, Some(18), 18),
        (9, false, None, 17),
        (10, true, Some(18), 18),
    ] {
        obs.tic = start + dt;
        obs.things.as_mut().unwrap()[1].x = if visible { in_sight } else { in_sight + 8192.0 };
        director.tick(&mut agent, &obs);
        agent.act(&obs, None);
        let combat = agent.player().unwrap().combat();
        assert_eq!(
            (
                combat.preferred_target(obs.tic).map(|t| t.id),
                combat.target
            ),
            (preferred, Some(selected)),
            "tic {dt}"
        );
        assert!(director
            .calls(&agent, obs.tic)
            .iter()
            .any(|s| s.contains("18") || s.contains("imp")));
    }
}

#[test]
fn a_director_order_ending_releases_to_unexpired_advice_then_to_reflex() {
    for cancel in [false, true] {
        let (mut agent, mut obs, mut director) = two_opponents();
        let start = obs.tic;
        let seconds = if cancel { 10.0 } else { 1.0 };
        director
            .fight(
                &mut agent,
                &obs,
                "target",
                Some("monster-17"),
                Some(seconds),
            )
            .unwrap();
        let player = agent.player_mut().unwrap();
        player.asked = (start + 33, start + 33);
        player.advise(first_advisor(start + 33, "target", &["m18", "m17"]));
        for (dt, preferred, selected) in [
            (34, Some(17), 17),
            (35, Some(18), 18),
            (40, Some(18), 18),
            (41, None, 17),
        ] {
            obs.tic = start + dt;
            if cancel && dt == 35 {
                director
                    .fight(&mut agent, &obs, "target", Some("none"), None)
                    .unwrap();
            }
            director.tick(&mut agent, &obs);
            agent.act(&obs, None);
            let combat = agent.player().unwrap().combat();
            assert_eq!(
                (
                    combat.preferred_target(obs.tic).map(|t| t.id),
                    combat.target
                ),
                (preferred, Some(selected)),
                "tic {dt}, cancel {cancel}"
            );
        }
    }
}

#[test]
fn an_unfinished_errand_can_be_tried_again_but_a_respawn_keeps_the_worlds_spheres() {
    for change in [Death, RequestedRestart, Rebirth, NewMap] {
        let (mut agent, mut obs) = room([Wall::PLAIN; 4]);
        let mut director = Director::new();
        let fight = &mut agent.player_mut().unwrap().fight;
        fight.errands.hunted_spots.insert((17, 32, 64));
        fight.errands.answered.push((32.0, 64.0));
        fight.sphere_first = Some(19);
        fight.sphere_tried = true;
        fight.offered_spheres.insert(29);

        change.apply(&mut director, &mut agent, &mut obs);
        let fight = &agent.player().unwrap().fight;
        assert!(fight.errands.hunted_spots.is_empty() && fight.errands.answered.is_empty());
        let world_continues = change == Rebirth;
        assert_eq!(fight.sphere_first, world_continues.then_some(19));
        assert_eq!(fight.sphere_tried, world_continues);
        assert_eq!(fight.offered_spheres.contains(&29), world_continues);
    }
}

#[test]
fn an_experiment_can_set_and_release_a_target_without_a_director_or_advisor() {
    let (mut agent, mut obs, _) = two_opponents();
    for (forced, selected) in [(Some(18), 18), (None, 17)] {
        agent.player_mut().unwrap().force_target(forced);
        obs.tic += 1;
        agent.act(&obs, None);
        assert_eq!(agent.player().unwrap().combat().target, Some(selected));
    }
}
