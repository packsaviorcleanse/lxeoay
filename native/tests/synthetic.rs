// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Levels made in memory (`evilboom::test_support`): the level read, meshed, analysed and
//! planned with no IWAD and no game, so these run in CI, where tests/levels.rs skips itself.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use evilboom::control::directed::{Director, Topic};
use evilboom::domain::Observation;
use evilboom::knowledge::explorer::Kind;
use evilboom::navigator::Navigator;
use evilboom::play::Agent;
use evilboom::test_support::{room, wad_bytes, Wall};
use evilboom::wad::{load_map, Wad};
use evilboom::walkthrough::plan_level;

fn level(walls: [Wall; 4]) -> Arc<evilboom::map::MapData> {
    let w = Wad::from_bytes(Path::new("room.wad"), wad_bytes(&room(512, walls))).expect("a WAD");
    Arc::new(load_map(&w, "MAP01", &[]).expect("a map"))
}

/// A room whose east wall is the exit switch: the plan is to walk to it and press it.
#[test]
fn a_room_with_an_exit_switch_is_planned_out_of() {
    let m = level([Wall::PLAIN, Wall::PLAIN, Wall::EXIT_SWITCH, Wall::PLAIN]);
    let nav = Rc::new(Navigator::new(Arc::clone(&m), 3).expect("the analysis"));
    let start = m.player_start().map(|t| (t.x, t.y)).expect("a start");
    assert!(nav.poly_at(start).is_some(), "the start is on the mesh");
    let view = nav.full_view();
    let plan = plan_level(&view, start, 10.0, 20000);
    assert!(plan.complete, "{}", plan.problem);
    let last = plan.steps.last().expect("a step");
    assert!(
        last.trigger
            .as_ref()
            .is_some_and(|t| t.linedef() == Some(2)),
        "the last step presses the exit switch (line 2): {}",
        last.label
    );
}

/// The same room with no exit: the plan says so, and nothing panics for it.
#[test]
fn a_room_with_no_exit_has_no_plan() {
    let m = level([Wall::PLAIN; 4]);
    let nav = Rc::new(Navigator::new(Arc::clone(&m), 3).expect("the analysis"));
    let start = m.player_start().map(|t| (t.x, t.y)).expect("a start");
    let plan = plan_level(&nav.full_view(), start, 5.0, 20000);
    assert!(!plan.complete);
    assert!(!plan.problem.is_empty());
}

fn known_exit_room() -> (Agent, Observation) {
    use evilboom::knowledge::model::Knowledge;
    use evilboom::nav::Heights;

    let map = level([Wall::PLAIN, Wall::PLAIN, Wall::EXIT_SWITCH, Wall::PLAIN]);
    let start = map.player_start().expect("a start");
    let obs = Observation {
        tic: 10,
        x: start.x,
        y: start.y,
        heights: vec![Heights {
            floor: 0.0,
            ceiling: 128.0,
        }],
        health: Some(100.0),
        ..Observation::default()
    };
    let nav = Rc::new(Navigator::new(map, 3).expect("the analysis"));
    let mut knowledge = Knowledge::new(Rc::clone(&nav), false, false);
    knowledge.mapped.extend(0..4);
    knowledge.seen_front.extend(0..4);
    knowledge.sectors.insert(0);
    let mut agent = Agent::new(&nav, knowledge, 0, false, 1, Rc::default());
    agent.x_mut().sense(&obs, None);
    (agent, obs)
}

/// Reporting a held exit must preserve the offer made by the explorer's fallback.
#[test]
fn exit_queries_preserve_the_next_ranking_and_committed_objective() {
    for (held, offered) in [(true, false), (true, true), (false, true), (false, false)] {
        let setup = || {
            let (mut agent, obs) = known_exit_room();
            agent.x_mut().hold_exits(!offered);
            agent.x_mut().exit_held_back = held;
            (agent, obs)
        };
        let (mut control, obs) = setup();
        let (mut queried, _) = setup();
        let mut director = Director::new();
        // A cold exit query and a repeat on the same tic, including the SDK suggestion.
        let rank = |agent: &mut Agent| {
            agent
                .ranked(&obs, false)
                .into_iter()
                .map(|o| o.ident())
                .collect::<Vec<_>>()
        };
        let before = queried.x().stats.listed;
        let first = director.listing(&mut queried, &obs, Topic::Exits, false, 8);
        assert_eq!(first.known, 1);
        assert!(first.lines[0].starts_with("exit-l2"));
        assert!(queried.x().stats.listed > before);
        let warm = queried.x().stats.listed;
        let repeat = director.listing(&mut queried, &obs, Topic::Exits, false, 8);
        assert_eq!(first.lines, repeat.lines);
        assert_eq!(queried.x().stats.listed, warm);
        assert_eq!(queried.x().exit_held_back, held);
        assert_eq!(
            queried.x().reach,
            control.x().reach,
            "query published its reach"
        );
        // Compare the rankings on a separate pair so ranking itself cannot repair the
        // state of the pair whose very next operation commits a route.
        let (mut ranked_control, _) = setup();
        let (mut ranked_query, _) = setup();
        Director::new().listing(&mut ranked_query, &obs, Topic::Exits, false, 8);
        let options = rank(&mut ranked_query);
        assert_eq!(options, rank(&mut ranked_control));
        assert_eq!(options.iter().any(|id| id.0 == Kind::Exit), offered);
        let committed = |agent: &mut Agent| {
            let command = agent.act(&obs, None);
            let objective = agent.x().current.as_ref().expect("committed objective");
            (objective.ident(), objective.goal, command)
        };
        assert_eq!(committed(&mut queried), committed(&mut control));
    }
}

/// The director caches by pass and visible exits. New knowledge, unchanged knowledge,
/// and a teammate taking an objective each have a different refresh rule.
#[test]
fn exit_listing_keeps_its_cache_deadlines_and_claim_invalidation() {
    use evilboom::specials::{Key, Keys};
    let (mut agent, mut obs) = known_exit_room();
    let mut director = Director::new();
    let mut list = |agent: &mut Agent, obs: &Observation| {
        let before = agent.x().stats.listed;
        assert_eq!(director.list(agent, obs, Topic::Exits).len(), 1);
        agent.x().stats.listed - before
    };
    assert_eq!(list(&mut agent, &obs), 2);
    obs.keys = Some(Keys::default().with(Key::BlueCard));
    obs.tic += 11;
    assert_eq!(list(&mut agent, &obs), 0);
    obs.tic += 1;
    assert_eq!(list(&mut agent, &obs), 2);
    obs.tic += 34;
    assert_eq!(list(&mut agent, &obs), 0);
    obs.tic += 1;
    assert_eq!(list(&mut agent, &obs), 2);
    agent.x_mut().claimed.push((Kind::Switch, obs.pos(), None));
    assert_eq!(
        list(&mut agent, &obs),
        2,
        "a new claim matters this same tic"
    );
}

/// Either scheduled news pass can discover a held exit. The following pass must not
/// announce the same exit again.
#[test]
fn news_announces_a_held_exit_once() {
    use evilboom::control::directed::Event;
    for (first, next) in [(35, 50), (50, 70)] {
        let (mut agent, mut obs) = known_exit_room();
        agent.x_mut().hold_exits(true);
        Director::take_over(&mut agent);
        let mut director = Director::new();
        director.idle_auto = None;
        for tic in [first - 5, first, next] {
            obs.tic = tic;
            director.tick(&mut agent, &obs);
            assert!(agent.x().exit_held_back);
        }
        let announced: Vec<_> = director
            .reports
            .iter()
            .filter(|r| r.event == Event::ExitFound)
            .map(|r| r.tic)
            .collect();
        assert_eq!(announced, [first]);
    }
}
