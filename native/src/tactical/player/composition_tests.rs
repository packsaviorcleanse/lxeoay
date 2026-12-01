// 📡 Trading signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

use super::*;
use crate::{
    domain::Mate,
    test_support::{observed_room, Wall},
};

#[test]
fn retreat_follower_advances_during_a_dodge_and_keeps_control_in_a_barrel_run() {
    for kind in [RetreatKind::Out, RetreatKind::OutOfBarrels] {
        let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
        let mut p = Player::new(
            nav.clone(),
            Knowledge::new(nav, false, false),
            Rc::new(Tuning::default()),
        );
        obs.things = Some(vec![incoming_fireball(&obs)]);

        // She reaches the end of the first walk on the tic the fireball arrives.
        let turn_at = obs.pos();
        let end = (obs.x - 128.0, obs.y);
        let view = p.explorer.view();
        let states = view.initial_states();
        let steps = [((obs.x, obs.y - 96.0), turn_at), (turn_at, end)].map(|(from, to)| Step {
            path: Some(view.find_path(from, to, &states, None).unwrap()),
            action: Action::Walk,
            trigger: None,
            key: None,
            barrel: None,
            label: "retreat".into(),
            expects: vec![],
        });
        let follower = || {
            let mut f = RouteFollower::new(
                view.clone(),
                steps.to_vec(),
                Default::default(),
                None,
                false,
                obs.tic,
            );
            f.barrel_run = kind == RetreatKind::OutOfBarrels;
            f
        };
        let mut reference = follower();
        p.retreat = Some(Retreat {
            kind,
            route: follower(),
        });
        p.retreat_tic = obs.tic;
        assert_eq!(reference.planned_path(None).last(), Some(&Some(turn_at)));
        let route_command = reference.act(&obs);
        assert_ne!(route_command, Controls::default());

        p.fight.combat.observe(&obs);
        let command = p.decide_on(&obs, None, None);
        assert_eq!(p.fight.combat.last_move, Some(Move::Dodging));
        assert_eq!(p.legs(), Legs::Fight);
        let remaining = p.retreat.as_ref().unwrap().route.planned_path(None);
        assert_eq!(remaining.last(), Some(&Some(end)));
        assert_eq!(remaining, reference.planned_path(None));
        if kind == RetreatKind::OutOfBarrels {
            assert_eq!(command.owner, MovementOwner::Legs(Legs::Retreat));
            assert!(command.combat.is_none());
            assert_eq!(command.controls, route_command);
        } else {
            assert_eq!(command.owner, MovementOwner::Legs(Legs::Fight));
            assert_eq!(command.combat.unwrap().kind, Move::Dodging);
            assert_ne!(command.controls, route_command);
        }

        // The fireball has gone. Both retreats continue the second walk on the next tic.
        obs.tic += 1;
        obs.things = Some(vec![]);
        p.fight.combat.observe(&obs);
        let next = p.decide_on(&obs, Some(&command.controls), None);
        assert_eq!(next.owner, MovementOwner::Legs(Legs::Retreat));
        assert_eq!(next.controls, reference.act(&obs));
    }
}

#[test]
fn pressing_uses_the_trigger_after_the_teammate_check() {
    let (nav, mut obs) = observed_room([Wall::PLAIN; 4]);
    obs.ready = Some(1);
    let mut p = Player::new(
        nav.clone(),
        Knowledge::new(nav, false, false),
        Rc::new(Tuning::default()),
    );
    let mut route = Controls {
        forward: 15.0,
        turn: 22.0,
        use_: true,
        ..Controls::default()
    };
    let mut shot = Decision {
        target: None,
        held_fire: None,
        kind: Move::ShootingOnTheWay,
        aim: Some(obs.angle),
        fire: true,
        weapon: 0,
        moving: None,
        urgent: false,
        route_keeps_legs: true,
        why: String::new(),
    };
    let clear = p.aim_over_route(&obs, &shot, route, true);
    assert_eq!(clear.choice.held_fire, None);
    let clear = clear.controls;
    assert!(clear.attack && clear.use_);
    assert_ne!(clear.turn, route.turn);

    obs.tic += 1;
    obs.mates.push(Mate {
        index: 1,
        x: obs.x + 64.0,
        y: obs.y,
        z: 0.0,
        angle: 0.0,
        vx: 0.0,
        vy: 0.0,
        alive: true,
    });
    let blocked = p.aim_over_route(&obs, &shot, route, true);
    assert_eq!(
        blocked.choice.held_fire,
        Some(super::super::combat::HeldFire::Teammate)
    );
    let blocked = blocked.controls;
    assert!(!blocked.attack && blocked.use_);
    assert_eq!(blocked.turn, route.turn);
    assert_eq!(
        (blocked.forward, blocked.strafe),
        (clear.forward, clear.strafe)
    );

    // The next tic the lane opens. A progression shot is carried through even when
    // combat asks for no shot of its own.
    obs.tic += 1;
    obs.mates.clear();
    shot.fire = false;
    route.attack = true;
    let progression = p.aim_over_route(&obs, &shot, route, true);
    assert_eq!(progression.choice.held_fire, None);
    let progression = progression.controls;
    assert!(progression.attack && progression.use_);
    assert_eq!(progression.turn, clear.turn);
}

fn player_in_room() -> (Player, Observation) {
    let (nav, obs) = observed_room([Wall::PLAIN; 4]);
    let player = Player::new(
        nav.clone(),
        Knowledge::new(nav, false, false),
        Rc::new(Tuning::default()),
    );
    (player, obs)
}

fn monster_at(name: &'static str, pos: Point) -> Thing {
    Thing {
        id: 42,
        name,
        category: "Monster",
        x: pos.0,
        y: pos.1,
        z: 0.0,
        vx: 4.0,
        vy: 0.0,
        vz: 0.0,
        angle: 180.0,
        health: 100,
        owner: -1,
        state: 0,
        after_her: true,
        attack: -1,
    }
}

#[test]
fn fight_brakes_at_a_firing_snipers_edge_unless_escaping() {
    use crate::domain::{Heard, Sound};
    use crate::map::Vertex;
    let (mut p, mut obs) = player_in_room();
    // A short wall between the gunner and the player hides her until she steps north.
    let mut map = (*p.explorer.nav.map).clone();
    let (x, y) = obs.pos();
    let first = map.vertexes.len();
    map.vertexes.extend([
        Vertex {
            x: x + 64.0,
            y: y - 80.0,
        },
        Vertex {
            x: x + 64.0,
            y: y + 12.0,
        },
    ]);
    map.linedefs.push(crate::map::Linedef {
        index: map.linedefs.len(),
        v1: first,
        v2: first + 1,
        ..map.linedefs[0].clone()
    });
    p.fight.combat.los = crate::los::LineOfSight::new(&map);
    obs.y += 96.0;
    obs.velocity = Some((0.0, 0.0));
    obs.things = Some(vec![monster_at("SpiderMastermind", (x + 128.0, y))]);
    p.fight.combat.observe(&obs);
    obs.tic += p.fight.tune.senses.instinct_tics + 1;
    obs.y = y;
    obs.sounds.push(Sound {
        name: "dsshotgn",
        what: Heard::Attack,
        kinds: &["SpiderMastermind"],
        own: false,
        volume: 127,
        separation: 128,
        from: None,
        at: (x + 128.0, y),
    });
    p.fight.combat.observe(&obs);
    let mut move_north = Decision {
        target: None,
        held_fire: None,
        kind: Move::KeepingOff,
        aim: None,
        fire: false,
        weapon: 0,
        moving: Some((0.0, 1.0)),
        urgent: false,
        route_keeps_legs: false,
        why: String::new(),
    };
    let braked = p.fight_command(&obs, None, &move_north);
    assert_eq!(braked.owner, MovementOwner::Legs(Legs::Fight));
    assert_eq!(
        (braked.controls.forward, braked.controls.strafe),
        (0.0, 0.0)
    );
    move_north.kind = Move::Dodging;
    let escape = p.fight_command(&obs, None, &move_north);
    assert!(escape.controls.strafe < -40.0);
    assert!(p.hold_at_edge(&obs, &escape.controls));
}

#[test]
fn waiting_faces_the_nearest_awake_threat_only_before_the_deadline() {
    let (mut p, mut obs) = player_in_room();
    let near = monster_at("DoomImp", (obs.x + 72.0, obs.y + 48.0));
    let mut far = monster_at("DoomImp", (obs.x + 160.0, obs.y - 80.0));
    far.id += 1;
    // Remember both monsters without marking their ground as visited by this player.
    obs.things = Some(vec![far.clone(), near.clone()]);
    let mut witness = Combat::new(p.explorer.nav.clone(), p.fight.tune.clone());
    witness.observe(&obs);
    p.fight.combat.known = witness.known;
    p.fight.combat.now.about = vec![far, near.clone()];
    obs.things = None;
    obs.velocity = Some((4.0, -2.0));
    p.wait_until = obs.tic + 1;
    let command = p.decide_on(&obs, None, None);
    assert_eq!(command.owner, MovementOwner::Waiting);
    assert_eq!(
        command.controls.turn,
        -p.fight
            .tune
            .aim
            .hand_turn
            .min(crate::domain::heading(obs.pos(), (near.x, near.y)))
    );
    assert_eq!(
        (command.controls.forward, command.controls.strafe),
        crate::motor::brake(&obs, obs.angle - command.controls.turn)
    );
    obs.tic += 1;
    assert!(p.wait_after_retreat(&obs, None).is_none());
    p.wait_until += 1;
    p.fight.combat.now.against_her.push(near);
    assert!(p.wait_after_retreat(&obs, None).is_none());
    p.fight.combat.now.against_her.clear();
    p.fight.combat.now.about.clear();
    assert!(p.wait_after_retreat(&obs, None).is_none());
}

fn room_follower(p: &mut Player, obs: &Observation, action: Action, to: Point) -> RouteFollower {
    let view = p.explorer.view();
    let path = view
        .find_path(obs.pos(), to, &view.initial_states(), None)
        .unwrap();
    let step = Step {
        action,
        path: Some(path),
        trigger: None,
        key: None,
        barrel: None,
        label: "test route".into(),
        expects: vec![],
    };
    RouteFollower::new(view, vec![step], Default::default(), None, false, obs.tic)
}

#[test]
fn enemy_fire_hold_preserves_a_gun_switch_shot_in_the_engine_command() {
    use crate::control::directed::Director;
    use crate::play::Agent;

    let gun_switch = Wall {
        special: 197,
        ..Wall::EXIT_SWITCH
    };
    let (nav, mut obs) = observed_room([Wall::PLAIN, Wall::PLAIN, gun_switch, Wall::PLAIN]);
    let mut agent = Agent::new(
        &nav,
        Knowledge::new(nav.clone(), false, false),
        3,
        false,
        1,
        Default::default(),
    );
    Director::take_over(&mut agent);
    let mut director = Director::new();
    director
        .fight(&mut agent, &obs, "hold_fire", None, Some(10.0))
        .unwrap();
    obs.ready = Some(1);
    obs.things = Some(vec![monster_at("DoomImp", (obs.x + 120.0, obs.y + 72.0))]);
    let player = agent.player_mut().unwrap();
    player.fight.combat.observe(&obs);
    obs.tic += player.fight.tune.senses.instinct_tics + 1;
    director.tick(&mut agent, &obs);
    let player = agent.player_mut().unwrap();
    player.fight.combat.observe(&obs);
    let decision = player.fight.combat.decide(&obs, true, "").unwrap();
    assert_eq!(decision.target, Some(42));
    assert!(decision.aim.is_some_and(|angle| angle.abs() > 5.0));
    assert!(!decision.fire && player.fight.combat.ordered_hold_fire);
    let idle = player.aim_over_route(&obs, &decision, Controls::default(), false);
    assert_eq!(crate::engine::ticcmd(&idle.controls).encoded().3 & 1, 0);

    // Face the gun-activated exit on the east wall; the enemy is further north.
    let mut follower = room_follower(player, &obs, Action::Shoot, obs.pos());
    follower.steps[0].trigger = Some(nav.triggers.iter().find(|t| t.line == 2).unwrap().clone());
    let route = (0..35)
        .find_map(|_| {
            obs.tic += 1;
            let command = follower.act(&obs);
            command.attack.then_some(command)
        })
        .expect("the follower reached the gun switch and pulled the trigger");
    player.explorer.follower = Some(follower);
    let shot = player.aim_over_route(&obs, &decision, route, false);
    let (_, _, turn, buttons) = crate::engine::ticcmd(&shot.controls).encoded();
    assert_eq!((turn, buttons), (0, 1));

    // The imp is closer than this teammate but off the switch's firing line.
    // The imp's distance must not truncate the teammate check for the switch.
    obs.mates.push(Mate {
        index: 1,
        x: obs.x + 200.0,
        y: obs.y,
        z: 0.0,
        angle: 0.0,
        vx: 0.0,
        vy: 0.0,
        alive: true,
    });
    obs.tic += 1;
    let blocked = player.aim_over_route(&obs, &decision, route, false);
    assert_eq!(
        blocked.choice.held_fire,
        Some(super::super::combat::HeldFire::Teammate)
    );
    assert_eq!(crate::engine::ticcmd(&blocked.controls).encoded().3 & 1, 0);
    obs.mates.clear();

    agent.x_mut().follower = None;
    obs.angle = crate::domain::heading(obs.pos(), (obs.x + 120.0, obs.y + 72.0));
    for held in [true, false] {
        if !held {
            director
                .fight(&mut agent, &obs, "fire", None, None)
                .unwrap();
        }
        let fired = (0..35).any(|_| {
            obs.tic += 1;
            director.tick(&mut agent, &obs);
            crate::engine::ticcmd(&agent.act(&obs, None)).encoded().3 & 1 != 0
        });
        assert_ne!(held, fired, "enemy in the sights with hold={held}");
    }
}

#[test]
fn quiet_route_respects_the_followers_gun_and_switch_cooldown() {
    let (mut p, mut obs) = player_in_room();
    obs.tic = 200;
    obs.weapons = Some(vec![1, 2, 3]);
    obs.ammo = Some(vec![(2, 50), (3, 20)]);
    let base = Controls {
        forward: 20.0,
        turn: 10.0,
        use_: true,
        ..Default::default()
    };
    let to = (obs.x + 96.0, obs.y);
    p.explorer.follower = Some(room_follower(&mut p, &obs, Action::Shoot, to));
    assert!(p.explorer.follower.as_ref().unwrap().shooting());
    let owner = MovementOwner::Legs(Legs::Route);
    let shooting = p.quiet_route_command(&obs, base, owner);
    assert_eq!(shooting.controls, base);
    assert!(shooting.combat.is_none());
    p.explorer.follower = None;
    let explicit = Controls { weapon: 4, ..base };
    assert_eq!(
        p.quiet_route_command(&obs, explicit, owner).controls,
        explicit
    );
    let ready = p.quiet_route_command(&obs, base, owner);
    assert_eq!(ready.owner, owner);
    assert_eq!(ready.controls, Controls { weapon: 3, ..base });
    obs.tic += 1;
    assert_eq!(p.quiet_route_command(&obs, base, owner).controls, base);
}

#[test]
fn route_aim_depends_on_the_followers_action_this_tic() {
    let (mut p, mut obs) = player_in_room();
    let runup = obs.pos();
    let takeoff = (obs.x + 56.0, obs.y);
    let dest = (obs.x + 192.0, obs.y);
    let mut d = Decision {
        kind: Move::ShootingOnTheWay,
        urgent: false,
        target: None,
        held_fire: None,
        aim: None,
        fire: false,
        weapon: 0,
        moving: None,
        route_keeps_legs: true,
        why: String::new(),
    };
    assert!(!p.route_keeps_aim(obs.tic, &d));

    let mut follower = room_follower(&mut p, &obs, Action::Walk, dest);
    follower.steps[0].barrel = Some(dest);
    obs.barrels = Some(vec![dest]);
    follower.act(&obs);
    assert!(follower.stood_to_shoot(obs.tic));
    p.explorer.follower = Some(follower);
    assert!(p.route_keeps_aim(obs.tic, &d));
    assert!(!p.route_keeps_aim(obs.tic + 1, &d));
    d.kind = Move::ToErrand;
    assert!(!p.route_keeps_aim(obs.tic, &d));

    obs.barrels = None;
    obs.tic += 1;
    let mut steps = room_follower(&mut p, &obs, Action::Walk, dest).steps;
    let path = steps[0].path.as_mut().unwrap();
    path.waypoints = vec![Some(runup), Some(takeoff), Some(dest)];
    path.jumps.push(crate::navigator::Jump {
        runup,
        takeoff,
        dest,
        src_polys: [0].into(),
        dest_poly: 0,
        speed: 8.0,
        rising: None,
        requires: vec![],
        soft: false,
        release: 0.0,
        through: false,
        sure: 1.0,
        strafe: false,
        ledge: false,
    });
    let mut follower = RouteFollower::new(
        p.explorer.view(),
        steps,
        Default::default(),
        None,
        false,
        obs.tic,
    );
    follower.jump_held = true;
    follower.act(&obs);
    assert!(follower.lining_up());
    p.explorer.follower = Some(follower);
    assert!(p.route_keeps_aim(obs.tic, &d));
    d.urgent = true;
    assert!(!p.route_keeps_aim(obs.tic, &d));
    d.urgent = false;
    d.kind = Move::Dodging;
    assert!(!p.route_keeps_aim(obs.tic, &d));

    obs.tic += 1;
    let follower = p.explorer.follower.as_mut().unwrap();
    follower.jump_held = false;
    follower.act(&obs);
    assert!(follower.sprinting());
    d.urgent = true;
    assert!(p.route_keeps_aim(obs.tic, &d));
}

fn incoming_fireball(obs: &Observation) -> Thing {
    Thing {
        id: 42,
        name: "DoomImpBall",
        category: "Projectile",
        x: obs.x + 140.0,
        y: obs.y,
        z: 24.0,
        vx: -10.0,
        vy: 0.0,
        vz: 0.0,
        angle: 180.0,
        health: 1,
        owner: -1,
        state: 0,
        after_her: false,
        attack: -1,
    }
}

#[test]
fn boss_control_advances_only_its_own_active_route() {
    use boss::Turn;
    let supplied = Controls {
        turn: 13.0,
        use_: true,
        weapon: 2,
        ..Default::default()
    };
    for (turn, has_route, done, failed, advances) in [
        (Turn::Hers(supplied), true, false, false, false),
        (Turn::Wait(supplied), true, false, false, false),
        (Turn::Stay(supplied), true, false, false, false),
        (Turn::Free(supplied), false, false, false, false),
        (Turn::Free(supplied), true, true, false, false),
        (Turn::Free(supplied), true, false, true, false),
        (Turn::Free(supplied), true, false, false, true),
        (Turn::Route, true, false, false, true),
    ] {
        let (mut p, mut obs) = player_in_room();
        obs.ready = Some(1);
        let explorer_to = (obs.x + 112.0, obs.y);
        let boss_to = (obs.x, obs.y + 112.0);
        p.explorer.follower = Some(room_follower(&mut p, &obs, Action::Walk, explorer_to));
        if has_route {
            let mut f = room_follower(&mut p, &obs, Action::Walk, boss_to);
            f.done = done;
            f.failed = failed;
            p.boss.route = Some(f);
        }
        let expected = if advances {
            let mut reference = room_follower(&mut p, &obs, Action::Walk, boss_to);
            reference.motion.any_way = true;
            reference.act(&obs)
        } else {
            supplied
        };
        let command = p.boss_command(&obs, None, turn);
        assert_eq!(command.owner, MovementOwner::Boss);
        assert_eq!(command.controls, expected);
        assert!(command.combat.is_none());
        let explorer = p.explorer.follower.as_ref().unwrap();
        assert!(!explorer.motion.any_way);
        assert_eq!(explorer.planned_path(None).last(), Some(&Some(explorer_to)));
        assert_eq!(p.boss.route.is_some(), has_route);
        if let Some(f) = &p.boss.route {
            assert_eq!(f.motion.any_way, advances);
            if !done && !failed {
                assert_eq!(f.planned_path(None).last(), Some(&Some(boss_to)));
            }
        }
    }
}

#[test]
fn boss_wait_can_dodge_a_fireball_while_stay_and_exclusive_controls_hold() {
    use boss::Turn;
    let supplied = Controls {
        use_: true,
        ..Default::default()
    };
    for (turn, owner, choice) in [
        (
            Turn::Wait(supplied),
            MovementOwner::Legs(Legs::Fight),
            Some(Move::Dodging),
        ),
        (
            Turn::Stay(supplied),
            MovementOwner::Boss,
            Some(Move::Dodging),
        ),
        (
            Turn::Free(supplied),
            MovementOwner::Legs(Legs::Fight),
            Some(Move::Dodging),
        ),
        (Turn::Hers(supplied), MovementOwner::Boss, None),
    ] {
        let (mut p, mut obs) = player_in_room();
        obs.things = Some(vec![incoming_fireball(&obs)]);
        p.fight.combat.observe(&obs);
        let to = (obs.x, obs.y + 112.0);
        p.boss.route = Some(room_follower(&mut p, &obs, Action::Walk, to));
        let command = p.boss_command(&obs, None, turn);
        assert_eq!(command.owner, owner);
        assert_eq!(command.combat.map(|c| c.kind), choice);
        if choice.is_none() {
            assert_eq!(command.controls, supplied);
        }
        assert!(p.explorer.follower.is_none());
        assert!(!p.boss.route.as_ref().unwrap().motion.any_way);
    }
}

#[test]
fn returning_to_the_route_reconsiders_the_objective_once_beyond_the_threshold() {
    for (threshold, moved, rethink) in [
        (64.0, 63.0, false),
        (64.0, 64.0, false),
        (64.0, 65.0, true),
        (0.0, 65.0, false),
    ] {
        let (mut p, mut obs) = player_in_room();
        let mut tune = (*p.fight.tune).clone();
        tune.errands.rethink_moved = threshold;
        p.set_tuning(Rc::new(tune));
        p.explorer.journal.on = true;
        let start = obs.pos();
        let tic = obs.tic;
        p.track_arbitrated_legs(&obs, Legs::Fight);
        obs.tic += 1;
        obs.x += 40.0;
        p.track_arbitrated_legs(&obs, Legs::Fight);
        obs.tic += 1;
        p.track_arbitrated_legs(&obs, Legs::Retreat);
        assert_eq!(p.left_route_at, Some(start));
        assert!(!p.fight.rethink);

        obs.tic += 1;
        obs.x = start.0 + moved;
        p.track_arbitrated_legs(&obs, Legs::Route);
        assert_eq!(p.left_route_at, None);
        assert_eq!(p.fight.rethink, rethink);
        p.fight.rethink = false;
        obs.tic += 1;
        obs.x += 96.0;
        p.track_arbitrated_legs(&obs, Legs::Route);
        assert!(!p.fight.rethink);
        assert_eq!(
            p.fight
                .combat
                .tally
                .get("objectives thought again")
                .copied(),
            rethink.then_some(1.0)
        );
        assert_eq!(p.fight.combat.tally.get("changes of legs"), Some(&3.0));
        let notes: Vec<_> = p
            .explorer
            .journal
            .records
            .iter()
            .map(|r| (r.tic, r.point, r.chosen.as_str()))
            .collect();
        assert_eq!(
            notes,
            [
                (tic, "legs", "Fight"),
                (tic + 2, "legs", "Retreat"),
                (tic + 3, "legs", "Route")
            ]
        );
    }
}
