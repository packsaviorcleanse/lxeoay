// 📡 Signals → https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Drive the session at fixed game tics. The game's ordinary outgoing channel is an
//! independent witness for the decision trace, including full schemas and message order.

use super::{channel, parse, Incoming, Link};
use crate::control::directed::Director;
use crate::control::game::{Choices, OffLevel};
use crate::domain::Observation;
use crate::knowledge::model::Knowledge;
use crate::nav::Heights;
use crate::navigator::Navigator;
use crate::neuro::{mock, session::Session};
use crate::play::Agent;
use crate::tactical::tuning::{Directed, Tuning};
use crate::test_support::{room, wad_bytes, Wall};
use crate::wad::{load_map, Wad};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::Path, rc::Rc, sync::Arc};

fn action(id: &str, name: &str, args: Value) -> Incoming {
    let wire = json!({"command":"action","data":{"id":id,"name":name,"data":args.to_string()}});
    parse(&wire.to_string()).expect("a Neuro action")
}

#[test]
fn fixed_tic_sdk_transcript() {
    let wad = Wad::from_bytes(
        Path::new("room.wad"),
        wad_bytes(&room(512, [Wall::PLAIN; 4])),
    )
    .unwrap();
    let map = Arc::new(load_map(&wad, "MAP01", &[]).unwrap());
    let pos = map.player_start().map(|s| (s.x, s.y)).unwrap();
    let nav = Rc::new(Navigator::new(map, 3).unwrap());
    let known = Knowledge::new(Rc::clone(&nav), false, false);
    let mut agent = Agent::new(&nav, known, 3, false, 1, Rc::new(Tuning::default()));
    Director::take_over(&mut agent);
    let mut obs = Observation {
        tic: 20,
        me: 1,
        x: pos.0,
        y: pos.1,
        health: Some(100.0),
        weapons: Some(vec![1, 2]),
        heights: vec![Heights {
            floor: 0.0,
            ceiling: 128.0,
        }],
        ..Default::default()
    };
    agent.x_mut().sense(&obs, None);

    let (out, wire) = channel();
    let (inputs, incoming) = channel();
    let link = Link {
        out,
        incoming,
        trace_at: (0, obs.me),
    };
    let clocks = Directed {
        idle_force: 1.0,
        ..Default::default()
    };
    let mut session = Session::with_link("", &clocks, link);
    session.set_instinct(false);
    inputs.send(Incoming::Connected).unwrap();
    inputs
        .send(parse(&mock::hello().to_string()).unwrap())
        .unwrap();
    session.tic(&mut agent, &obs);
    obs.tic = 56;
    session.tic(&mut agent, &obs); // waiting long enough to be asked what next
    obs.tic = 60;
    inputs
        .send(action(
            "mix",
            "doom_fight",
            json!({"weapon":"bfg","fire":"hold"}),
        ))
        .unwrap();
    session.tic(&mut agent, &obs);
    obs.tic = 61;
    inputs
        .send(action("hold", "doom_fight", json!({"fire":"hold"})))
        .unwrap();
    session.tic(&mut agent, &obs);
    session.set_paused(true, obs.tic);
    inputs
        .send(action("paused", "doom_fight", json!({"fire":"free"})))
        .unwrap();
    session.tic_paused(&mut agent, &obs);
    inputs.send(Incoming::Speech { last: true }).unwrap();
    session.tic_paused(&mut agent, &obs); // same tic and phase, a later poll
    inputs
        .send(action("off", "doom_fight", json!({"fire":"free"})))
        .unwrap();
    session.off_level(0, &mut OffLevel::waiting("At the title."));

    let messages: Vec<Value> = wire.try_iter().collect();
    let replies: Vec<_> = messages
        .iter()
        .filter(|m| m["command"] == "action/result")
        .map(|m| {
            (
                &m["data"]["id"],
                &m["data"]["success"],
                m["data"]["message"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(replies.len(), 4);
    assert_eq!((replies[0].0, replies[0].1), (&json!("mix"), &json!(true)));
    assert!(replies[0].2.contains("Holding fire"), "{replies:?}");
    assert_eq!((replies[1].0, replies[1].1), (&json!("hold"), &json!(true)));
    assert!(replies[1].2.contains("Holding fire"));
    assert_eq!(
        (replies[2].0, replies[2].1),
        (&json!("paused"), &json!(false))
    );
    assert!(replies[2].2.contains("paused"));
    assert_eq!(replies[3], (&json!("off"), &json!(false), "At the title."));
    assert!(messages
        .iter()
        .any(|m| m["command"] == "context" && m["data"]["silent"] == true));
    assert!(messages.iter().any(|m| m["command"] == "actions/register"));
    assert!(messages
        .iter()
        .any(|m| m["command"] == "actions/force" && m["data"]["priority"] == "medium"));

    // With --nocapture this can be compared across builds and against the sdk_send payloads.
    let digest = Sha256::digest(serde_json::to_vec(&messages).unwrap());
    println!("SDK transcript {} messages {digest:x}", messages.len());
    assert_eq!(
        format!("{digest:x}"),
        "9b928f689e6b4838b6a4faa620f85e0c243d71465ec1f2f3aee58912c1185ddd"
    );
}

/// Apply the wire deltas as an SDK client would. Duplicate registration and removing
/// an unknown action both indicate that the two ends disagree about the current menu.
fn update_menu(menu: &mut std::collections::BTreeMap<String, Value>, messages: &[Value]) {
    for message in messages {
        let data = &message["data"];
        match message["command"].as_str().unwrap() {
            "actions/register" => {
                for descriptor in data["actions"].as_array().unwrap() {
                    let name = descriptor["name"].as_str().unwrap();
                    assert!(
                        menu.insert(name.into(), descriptor.clone()).is_none(),
                        "{name}"
                    );
                }
            }
            "actions/unregister" => {
                for name in data["action_names"].as_array().unwrap() {
                    assert!(menu.remove(name.as_str().unwrap()).is_some(), "{name}");
                }
            }
            _ => {}
        }
    }
}

#[test]
fn off_level_menu_and_orders() {
    let (out, wire) = channel();
    let (inputs, incoming) = channel();
    let mut session = Session::with_link(
        "",
        &Directed::default(),
        Link {
            out,
            incoming,
            trace_at: (0, 0),
        },
    );
    let mut menu = std::collections::BTreeMap::new();
    let drain = |menu: &mut _| {
        let messages: Vec<_> = wire.try_iter().collect();
        update_menu(menu, &messages);
        messages
    };
    let send = |id, name, args| inputs.send(action(id, name, args)).unwrap();
    let replies = |messages: &[Value]| -> Vec<(Value, Value)> {
        messages
            .iter()
            .filter(|m| m["command"] == "action/result")
            .map(|m| (m["data"]["id"].clone(), m["data"]["success"].clone()))
            .collect()
    };
    let configured =
        Choices::parse("next=on;restart=on", &["MAP01".into()], ("MAP01", 3, true)).unwrap();
    inputs.send(Incoming::Connected).unwrap();
    for choices in [
        Choices::none(),
        Choices {
            maps: vec![],
            ..configured.clone()
        },
    ] {
        session.off_level(0, &mut OffLevel::title(&choices));
        drain(&mut menu);
        assert!(menu.is_empty());
    }

    let mut title = OffLevel::title(&configured);
    session.off_level(0, &mut title);
    let messages = drain(&mut menu);
    assert_eq!(menu.keys().collect::<Vec<_>>(), ["doom_game"]);
    let props = menu["doom_game"]["schema"]["properties"].clone();
    assert_eq!(props["do"]["enum"], json!(["start"]));
    assert_eq!(props["map"]["enum"], json!(["MAP01"]));
    assert_eq!(props["skill"]["enum"], json!([3]));
    assert_eq!(props["play"]["enum"], json!(["continuous"]));
    let register = messages
        .iter()
        .position(|m| m["command"] == "actions/register")
        .unwrap();
    assert!(messages[register + 1..]
        .iter()
        .any(|m| m["command"] == "context"
            && m["data"]["message"].as_str().unwrap().contains("MAP01")));
    session.off_level(0, &mut title);
    assert!(drain(&mut menu).is_empty());

    for name in ["doom_status", "doom_policy", "doom_goal", "doom_answer"] {
        send(name, name, json!({}));
    }
    send("wrong-phase", "doom_game", json!({"do":"next"}));
    send("bad-map", "doom_game", json!({"do":"start","map":"MAP02"}));
    send("start", "doom_game", json!({"do":"start"}));
    send("repeat", "doom_game", json!({"do":"start"}));
    session.off_level(0, &mut title);
    let messages = drain(&mut menu);
    assert_eq!(
        json!(replies(&messages)),
        json!([
            ["doom_status", false],
            ["doom_policy", false],
            ["doom_goal", false],
            ["doom_answer", false],
            ["wrong-phase", false],
            ["bad-map", false],
            ["start", true],
            ["repeat", false]
        ])
    );
    assert_eq!(
        title.start_wanted,
        Some(configured.check(None, None, None).unwrap())
    );
    assert!(!title.next_wanted);
    assert!(menu.is_empty());

    let (nav, mut obs) = crate::test_support::observed_room([Wall::PLAIN; 4]);
    let mut agent = Agent::new(
        &nav,
        Knowledge::new(nav.clone(), false, false),
        3,
        false,
        1,
        Rc::new(Tuning::default()),
    );
    Director::take_over(&mut agent);
    obs.tic = 35;
    agent.x_mut().sense(&obs, None);
    session.set_choices(&configured);
    session.tic(&mut agent, &obs);
    drain(&mut menu);
    assert!(menu.contains_key("doom_fight"));
    session.director.on_screen(obs.tic, "A report during play.");
    session.screen_news(obs.tic);
    assert!(drain(&mut menu).iter().all(|m| m["command"] == "context"));

    send("cached", "doom_status", json!({}));
    send("too-early", "doom_game", json!({"do":"next"}));
    session.off_level(35, &mut OffLevel::waiting("The tally is counting."));
    let messages = drain(&mut menu);
    assert_eq!(menu.keys().collect::<Vec<_>>(), ["doom_status"]);
    assert_eq!(
        json!(replies(&messages)),
        json!([["cached", true], ["too-early", false]])
    );
    assert!(messages.iter().any(|m| m["data"]["message"]
        .as_str()
        .is_some_and(|s| s.starts_with("The tally is counting. Last: "))));

    let mut tally = OffLevel::next();
    session.off_level(35, &mut tally);
    drain(&mut menu);
    let expected = menu.clone();
    assert_eq!(
        menu.keys().collect::<Vec<_>>(),
        ["doom_game", "doom_status"]
    );
    assert_eq!(
        menu["doom_game"]["schema"]["properties"],
        json!({"do":{"type":"string","enum":["next"]}})
    );
    session.off_level(35, &mut tally);
    assert!(drain(&mut menu).is_empty());
    inputs.send(Incoming::Lost("fixture".into())).unwrap();
    inputs.send(Incoming::Connected).unwrap();
    menu.clear(); // new connection starts with no registrations
    session.off_level(35, &mut tally);
    drain(&mut menu);
    assert_eq!(menu, expected);
    send("stale-start", "doom_game", json!({"do":"start"}));
    send("restart", "doom_game", json!({"do":"restart"}));
    send("next", "doom_game", json!({"do":"next"}));
    send("tally-status", "doom_status", json!({}));
    session.off_level(35, &mut tally);
    assert_eq!(
        json!(replies(&drain(&mut menu))),
        json!([
            ["stale-start", false],
            ["restart", false],
            ["next", true],
            ["tally-status", true]
        ])
    );
    assert_eq!(menu.keys().collect::<Vec<_>>(), ["doom_status"]);
    assert!(tally.next_wanted);
    assert!(tally.start_wanted.is_none());

    session.off_level(0, &mut OffLevel::title(&configured));
    drain(&mut menu);
    assert_eq!(
        menu.keys().collect::<Vec<_>>(),
        ["doom_game", "doom_status"]
    );
    assert_eq!(menu["doom_game"]["schema"]["properties"], props);
    session.set_choices(&configured);
    session.tic(&mut agent, &obs);
    drain(&mut menu);
    let playing = menu.clone();
    send("during-rebirth", "doom_status", json!({}));
    session.dead(obs.tic);
    assert!(replies(&drain(&mut menu)).is_empty());
    assert_eq!(menu, playing);
    agent.reborn();
    session.director.reborn(&agent, &obs, None);
    session.tic(&mut agent, &obs);
    assert_eq!(
        json!(replies(&drain(&mut menu))),
        json!([["during-rebirth", true]])
    );
    session.between(0);
    drain(&mut menu);
    assert!(menu.is_empty());
}

/// The trace switch is read once per process. Exercise both settings on the same binary
/// and check the file against what the mock transport actually received.
#[test]
fn trace_matches_the_sdk_channel() {
    use std::{fs, process::Command, time::SystemTime};
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("evil-sdk-{}-{stamp}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("trace.jsonl");
    let run = |capture: bool| {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "neuro::link::characterization::fixed_tic_sdk_transcript",
                "--nocapture",
            ])
            .env_remove("EVIL_DECISION_TRACE");
        if capture {
            child.env("EVIL_DECISION_TRACE", &path);
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .find(|s| s.starts_with("SDK transcript "))
            .expect("mock transcript digest")
            .to_owned()
    };
    let off = run(false);
    let on = run(true);
    let text = fs::read_to_string(&path).unwrap();
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
    assert_eq!(off, on);
    let events: Vec<Value> = text
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let messages: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "sdk_send")
        .map(|e| &e["data"])
        .collect();
    let digest = Sha256::digest(serde_json::to_vec(&messages).unwrap());
    assert_eq!(
        on,
        format!("SDK transcript {} messages {digest:x}", messages.len())
    );
    assert!(events.iter().all(|e| e["seat"] == 1));
    let inputs: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "sdk_receive")
        .map(|e| {
            let d = &e["data"];
            json!([e["tic"], d["phase"], d["poll"], d["input"]])
        })
        .collect();
    assert_eq!(
        json!(inputs),
        json!([
            [20, "level", 1, "Connected"],
            [20, "level", 1, {"Hello": {"character":"evil","display":"Evil Neuro"}}],
            [60, "level", 3, action("mix", "doom_fight", json!({"weapon":"bfg", "fire":"hold"}))],
            [61, "level", 4, action("hold", "doom_fight", json!({"fire":"hold"}))],
            [61, "paused", 5, action("paused", "doom_fight", json!({"fire":"free"}))],
            [61, "paused", 6, {"Speech": {"last":true}}],
            [0, "off_level", 7, action("off", "doom_fight", json!({"fire":"free"}))]
        ])
    );
}

#[test]
fn policy_and_fight_lifecycle_transcript() {
    use std::collections::BTreeSet;
    for dm in [false, true] {
        let (nav, mut obs) = crate::test_support::observed_room([Wall::PLAIN; 4]);
        let mut agent = Agent::new(
            &nav,
            Knowledge::new(nav.clone(), false, false),
            3,
            false,
            1,
            Rc::new(Tuning::default()),
        );
        Director::take_over(&mut agent);
        agent.x_mut().sense(&obs, None);
        let (out, wire) = channel();
        let (inputs, incoming) = channel();
        let mut session = Session::with_link(
            "",
            &Directed::default(),
            Link {
                out,
                incoming,
                trace_at: (0, 0),
            },
        );
        session.set_deathmatch(dm);
        session.set_locked(&["risk"]);
        inputs.send(Incoming::Connected).unwrap();
        session.tic(&mut agent, &obs);
        for (id, name, args) in [
            ("settings", "doom_policy", json!({})),
            ("locked", "doom_policy", json!({"risk":"bold"})),
            (
                "set",
                "doom_policy",
                if dm {
                    json!({"fight":"evasive","hunt":"eager"})
                } else {
                    json!({"stance":"steady","save":"none"})
                },
            ),
            (
                "mix",
                "doom_fight",
                json!({"weapon":"bfg","fire":"hold","seconds":"60"}),
            ),
            ("held", "doom_fight", json!({})),
            (
                "stance",
                "doom_fight",
                json!({"override_stance":if dm {"evasive"} else {"careful"}}),
            ),
        ] {
            obs.tic += 1;
            inputs.send(action(id, name, args)).unwrap();
            session.tic(&mut agent, &obs);
        }
        assert!(
            session
                .console_action(&mut agent, &obs, "doom_policy", Some(r#"{"risk":"bold"}"#))
                .0
        );
        assert_eq!(session.director.policy.risk, "bold");
        session.set_paused(true, obs.tic);
        inputs
            .send(action("paused", "doom_fight", json!({"cancel":true})))
            .unwrap();
        session.tic_paused(&mut agent, &obs);
        session.set_paused(false, obs.tic);
        let q = session.director.ask_next(&obs, "Carry on?".into()).unwrap();
        let id = session.director.question().unwrap().id;
        assert!(q.contains(&format!("q{id}")));
        inputs.send(Incoming::Lost("fixture".into())).unwrap();
        session.tic(&mut agent, &obs);
        inputs.send(Incoming::Connected).unwrap();
        session.tic(&mut agent, &obs);
        agent.start_over();
        session.director.restarted(0);
        obs.tic = 0;
        inputs
            .send(action(
                "late",
                "doom_answer",
                json!({"id":format!("q{id}"),"choice":"a"}),
            ))
            .unwrap();
        session.tic(&mut agent, &obs);
        agent.reborn();
        session.director.reborn(&agent, &obs, None);
        inputs
            .send(action("new-life", "doom_fight", json!({})))
            .unwrap();
        session.tic(&mut agent, &obs);
        let messages: Vec<Value> = wire.try_iter().collect();
        let mut menu = BTreeSet::new();
        for m in &messages {
            let d = &m["data"];
            match m["command"].as_str().unwrap() {
                "actions/register" => {
                    for a in d["actions"].as_array().unwrap() {
                        menu.insert(a["name"].as_str().unwrap());
                    }
                }
                "actions/unregister" => {
                    for n in d["action_names"].as_array().unwrap() {
                        menu.remove(n.as_str().unwrap());
                    }
                }
                "actions/force" => assert!(d["action_names"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|n| menu.contains(n.as_str().unwrap()))),
                _ => {}
            }
        }
        let reply = |id: &str| {
            &messages
                .iter()
                .find(|m| m["command"] == "action/result" && m["data"]["id"] == id)
                .unwrap()["data"]
        };
        assert_eq!(reply("locked")["success"], false);
        assert_eq!(reply("mix")["success"], true);
        assert!(reply("held")["message"].as_str().unwrap().contains("fire"));
        assert_eq!(reply("stance")["success"], true);
        assert_eq!(reply("paused")["success"], false);
        assert_ne!(reply("new-life")["message"], reply("held")["message"]);
        assert!(messages.iter().any(|m| m["command"] == "context"
            && m["data"]["message"]
                .as_str()
                .is_some_and(|s| s.contains("Carry on?"))));
        assert_eq!(
            reply("late")["message"],
            "Too late: q1 is closed (overtaken by the level begun again)."
        );
        // Reinstall the answer action before repeating the pending question on reconnect.
        let question = messages
            .iter()
            .position(|m| {
                m["command"] == "context"
                    && m["data"]["message"]
                        .as_str()
                        .is_some_and(|s| s.contains("Carry on?"))
            })
            .unwrap();
        assert_eq!(messages[question - 1]["command"], "actions/register");
        assert!(messages[question - 1]["data"]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["name"] == "doom_answer"));
        // Pin the complete current exchange, including ordering, descriptions and silence.
        let expected = if dm {
            "56052cae16663d55c35be2becebc6379326e486ff9f02240aa40c6b0ee03b468"
        } else {
            "eee80e3e7b0638c9fd4c853b9517223a4875370d54f30abf1e8481faad29e54f"
        };
        assert_eq!(
            format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&messages).unwrap())
            ),
            expected
        );
    }
}

/// A real fight question offers doom_fight. A refused attempt leaves the question
/// answerable. An accepted part settles the force and has its original deadline.
#[test]
fn partially_accepted_fight_settles_the_force() {
    let (nav, mut obs) = crate::test_support::observed_room([Wall::PLAIN; 4]);
    let mut agent = Agent::new(
        &nav,
        Knowledge::new(nav.clone(), false, false),
        3,
        false,
        1,
        Rc::new(Tuning::default()),
    );
    Director::take_over(&mut agent);
    obs.owned = Some(vec![1]); // pistol
    obs.angle = 0.0;
    obs.things = Some(vec![crate::domain::Thing {
        id: 42,
        name: "Cyberdemon",
        category: "Monster",
        x: obs.x + 80.0,
        y: obs.y,
        z: 0.0,
        vx: -3.0,
        vy: 0.0,
        vz: 0.0,
        health: 4000,
        angle: 180.0,
        owner: -1,
        state: 0,
        after_her: true,
        attack: -1,
    }]);
    let (out, wire) = channel();
    let (inputs, incoming) = channel();
    let clocks = Directed {
        force_settle: 2.0,
        ask_force: 1.0,
        idle_force: 0.0,
        ..Default::default()
    };
    let mut session = Session::with_link(
        "",
        &clocks,
        Link {
            out,
            incoming,
            trace_at: (0, 0),
        },
    );
    inputs.send(Incoming::Connected).unwrap();
    let mut last = None;
    while session.director.question().is_none() && obs.tic < 80 {
        last = Some(agent.act(&obs, last.as_ref()));
        obs.tic += 1;
        session.tic(&mut agent, &obs);
    }
    assert!(wire.try_iter().any(|m| m["command"] == "actions/force"
        && m["data"]["action_names"] == json!(["doom_answer", "doom_fight"])));
    let question = session.director.question().unwrap().id;

    let send = |id, args| inputs.send(action(id, "doom_fight", args)).unwrap();
    let result = |id: &str| {
        wire.try_iter()
            .find(|m| m["command"] == "action/result" && m["data"]["id"] == id)
            .unwrap()["data"]
            .clone()
    };
    send("refused", json!({"weapon":"bfg"}));
    obs.tic += 1;
    session.tic(&mut agent, &obs);
    assert_eq!(result("refused")["success"], false);
    assert_eq!(session.director.question().map(|q| q.id), Some(question));

    send(
        "mixed",
        json!({"target":"monster-999","weapon":"bfg","fire":"hold","seconds":4}),
    );
    obs.tic += 1;
    let accepted = obs.tic;
    session.tic(&mut agent, &obs);
    let mixed = result("mixed");
    assert_eq!(mixed["success"], true);
    let message = mixed["message"].as_str().unwrap();
    assert!(
        message.contains("Holding fire against enemies, 4 s.")
            && message.contains("No monster-999 known")
            && message.contains("haven't got the BFG"),
        "{message}"
    );
    assert!(
        message.ends_with("If you retry, send only the refused fields (target, weapon). You can include seconds for the duration."),
        "{message}"
    );
    assert!(session.director.question().is_none());

    // A different force is due after one second. It must wait until exactly two
    // seconds after the mixed response. No successful intervening call can settle it.
    session.director.ask_next(&obs, "Carry on?".into()).unwrap();
    obs.tic = accepted + 69;
    session.tic(&mut agent, &obs);
    assert!(!wire.try_iter().any(|m| m["command"] == "actions/force"));
    obs.tic += 1;
    session.tic(&mut agent, &obs);
    assert!(wire.try_iter().any(|m| m["command"] == "actions/force"
        && m["data"]["query"].as_str().unwrap().starts_with("Answer q")));

    send(
        "preflight",
        json!({"cancel":true,"override_stance":"invalid"}),
    );
    obs.tic += 1;
    session.tic(&mut agent, &obs);
    let invalid = result("preflight");
    assert_eq!(invalid["success"], false);
    assert!(invalid["message"]
        .as_str()
        .unwrap()
        .starts_with("Nothing applied."));
    assert!(agent.player().unwrap().combat().ordered_hold_fire);
    send("retry", json!({"weapon":"pistol","seconds":4}));
    obs.tic += 1;
    session.tic(&mut agent, &obs);
    assert_eq!(result("retry")["success"], true);
    for (offset, held) in [(139, true), (140, false)] {
        obs.tic = accepted + offset;
        session.tic(&mut agent, &obs);
        let combat = agent.player().unwrap().combat();
        assert_eq!(combat.ordered_hold_fire, held);
        assert_eq!(combat.ordered_weapon, Some(1));
    }
}

#[test]
fn locked_policy_readback() {
    use crate::control::directed::{Setting, LOCKABLE};
    for dm in [false, true] {
        let (nav, obs) = crate::test_support::observed_room([Wall::PLAIN; 4]);
        let mut agent = Agent::new(
            &nav,
            Knowledge::new(nav.clone(), false, false),
            3,
            false,
            1,
            Rc::new(Tuning::default()),
        );
        Director::take_over(&mut agent);
        let (out, wire) = channel();
        let (inputs, incoming) = channel();
        let mut session = Session::with_link(
            "",
            &Directed::default(),
            Link {
                out,
                incoming,
                trace_at: (0, 0),
            },
        );
        let mut menu = std::collections::BTreeMap::new();
        let drain = |menu: &mut _| {
            let batch: Vec<_> = wire.try_iter().collect();
            update_menu(menu, &batch);
            batch
        };
        let send = |id, args| inputs.send(action(id, "doom_policy", args)).unwrap();
        let locks: Vec<_> = Setting::for_mode(dm).iter().map(|s| s.name()).collect();
        session.set_deathmatch(dm);
        session.set_locked(&locks);
        inputs.send(Incoming::Connected).unwrap();
        session.tic(&mut agent, &obs);
        drain(&mut menu);
        let read_only = menu["doom_policy"].clone();
        assert_eq!(
            read_only["schema"],
            json!({"type":"object","properties":{},"required":[],"additionalProperties":false})
        );
        assert!(read_only["description"]
            .as_str()
            .unwrap()
            .contains("Give no arguments"));

        // Locking fields from the other mode and both goals cannot remove policy or
        // cause a redundant registration. Check through the paused receive path.
        session.set_paused(true, obs.tic);
        session.set_locked(LOCKABLE);
        session.tic_paused(&mut agent, &obs);
        let batch = drain(&mut menu);
        assert!(batch.iter().all(|m| !m.to_string().contains("doom_policy")));
        assert_eq!(menu["doom_policy"], read_only);
        assert!(!menu.contains_key("doom_goal"));

        let (ok, _) =
            session.console_action(&mut agent, &obs, "doom_policy", Some(r#"{"risk":"bold"}"#));
        assert!(ok);
        let policy = session.director.policy.clone();
        let idle = session.director.idle_auto;
        assert_eq!(policy.risk, "bold");
        send("read", json!({}));
        send("wrapped-read", json!("{}"));
        send("write", json!({"risk":"normal"}));
        send("wrapped-write", json!(r#"{"RISK":"normal"}"#));
        send("unknown", json!({"typo":"value"}));
        session.tic_paused(&mut agent, &obs);
        let batch = drain(&mut menu);
        let replies: Vec<_> = batch
            .iter()
            .filter(|m| m["command"] == "action/result")
            .map(|m| &m["data"])
            .collect();
        assert_eq!(replies.len(), 5);
        for (r, (id, ok)) in replies.iter().zip([
            ("read", true),
            ("wrapped-read", true),
            ("write", false),
            ("wrapped-write", false),
            ("unknown", false),
        ]) {
            assert_eq!(r["id"], id);
            assert_eq!(r["success"], ok, "{r}");
        }
        let msg = replies[0]["message"].as_str().unwrap();
        assert!(msg.contains(&policy.line()) && msg.contains("The stream controls your settings."));
        assert!(msg.contains(if dm {
            "instinct off"
        } else {
            "carry on by instinct"
        }));
        assert_eq!(replies[0]["message"], replies[1]["message"]);
        assert_eq!(session.director.policy, policy);
        assert_eq!(session.director.idle_auto, idle);

        inputs.send(Incoming::Lost("fixture".into())).unwrap();
        inputs.send(Incoming::Connected).unwrap();
        menu.clear();
        session.tic_paused(&mut agent, &obs);
        drain(&mut menu);
        assert_eq!(menu["doom_policy"], read_only);
        session.set_locked(
            &locks
                .into_iter()
                .filter(|&k| k != "risk")
                .collect::<Vec<_>>(),
        );
        session.tic_paused(&mut agent, &obs);
        drain(&mut menu);
        let props = menu["doom_policy"]["schema"]["properties"]
            .as_object()
            .unwrap();
        assert_eq!(props.keys().collect::<Vec<_>>(), ["risk"]);
        assert!(menu["doom_policy"]["schema"]
            .get("additionalProperties")
            .is_none());
        send("change", json!({"risk":"careful"}));
        session.tic_paused(&mut agent, &obs);
        let batch = drain(&mut menu);
        assert!(batch.iter().any(|m| m["command"] == "action/result"
            && m["data"]["id"] == "change"
            && m["data"]["success"] == true));
        assert_eq!(session.director.policy.risk, "careful");
    }
}

#[test]
fn every_registered_setting_and_fight_field_reaches_its_handler() {
    let (nav, obs) = crate::test_support::observed_room([Wall::PLAIN; 4]);
    let mut agent = Agent::new(
        &nav,
        Knowledge::new(nav.clone(), false, false),
        3,
        false,
        1,
        Rc::new(Tuning::default()),
    );
    Director::take_over(&mut agent);
    let (out, wire) = channel();
    let (inputs, incoming) = channel();
    let mut session = Session::with_link(
        "",
        &Directed::default(),
        Link {
            out,
            incoming,
            trace_at: (0, 0),
        },
    );
    inputs.send(Incoming::Connected).unwrap();
    for dm in [false, true, false] {
        session.set_deathmatch(dm);
        session.set_locked::<&str>(&[]);
        session.tic(&mut agent, &obs);
        let batch: Vec<_> = wire.try_iter().collect();
        let registered: Vec<_> = batch
            .iter()
            .filter(|m| m["command"] == "actions/register")
            .flat_map(|m| m["data"]["actions"].as_array().unwrap())
            .collect();
        assert!(registered.iter().all(|a| a["name"] != "doom_why"));
        let props = |name: &str| {
            registered.iter().find(|a| a["name"] == name).unwrap()["schema"]["properties"]
                .as_object()
                .unwrap()
        };
        let mut call = |name: &str, args: Value| {
            let id = "matrix";
            inputs.send(action(id, name, args)).unwrap();
            session.tic(&mut agent, &obs);
            wire.try_iter()
                .find(|m| m["command"] == "action/result")
                .unwrap()["data"]
                .clone()
        };
        for (field, schema) in props("doom_policy") {
            for v in schema["enum"].as_array().unwrap() {
                let result = call("doom_policy", json!({(field):v}));
                assert_eq!(result["success"], true, "{field} {v} {result}");
                let msg = result["message"].as_str().unwrap();
                match (field.as_str(), v.as_str().unwrap()) {
                    ("stance", "yolo") => {
                        assert!(msg.contains("Awaiting your confirmation for stance yolo. [ask"));
                        let q = msg
                            .split(']')
                            .next()
                            .unwrap()
                            .split_whitespace()
                            .last()
                            .unwrap();
                        call("doom_answer", json!({"id":q,"choice":"b"}));
                    }
                    ("instinct", "off") => assert!(msg.contains("instinct off")),
                    ("instinct", "on") => assert!(msg.contains("carry on by instinct")),
                    (k, v) => assert!(msg.contains(&format!("{k} {v}")), "{msg}"),
                }
            }
        }
        for (field, schema) in props("doom_fight") {
            let cases: Vec<(Value, &str)> = match field.as_str() {
                "target" => vec![(json!("none"), "Target order cleared")],
                "weapon" => vec![(json!("auto"), "gun by reflex")],
                "fire" => vec![
                    (json!("hold"), "Holding fire"),
                    (json!("free"), "Firing at will"),
                ],
                "cancel" => vec![(json!(true), "fight orders")],
                "retreat" => vec![(json!(true), "retreat")],
                "override_stance" => schema["enum"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| (s.clone(), "Fighting"))
                    .collect(),
                "seconds" => {
                    let result = call("doom_fight", json!({"seconds":7,"fire":"hold"}));
                    assert!(result["message"].as_str().unwrap().contains("7 s"));
                    continue;
                }
                other => panic!("unexercised fight field {other}"),
            };
            for (v, expected) in cases {
                let r = call("doom_fight", json!({(field):v}));
                if field != "retreat" {
                    assert_eq!(r["success"], true, "{r}");
                }
                assert!(
                    r["message"]
                        .as_str()
                        .unwrap()
                        .to_lowercase()
                        .contains(&expected.to_lowercase()),
                    "{field}: {r}"
                );
            }
        }
    }
    assert!(session.console_action(&mut agent, &obs, "doom_why", None).0);
}

/// Paused polls can ask about the same exit several times without advancing play.
#[test]
fn exit_query_replies_preserve_the_fallback_offer_and_combat_targets() {
    let (nav, obs) = crate::test_support::observed_room([
        Wall::PLAIN,
        Wall::PLAIN,
        Wall::EXIT_SWITCH,
        Wall::PLAIN,
    ]);
    let first_decision = |ask: bool| {
        let mut known = Knowledge::new(nav.clone(), false, false);
        known.mapped.extend(0..4);
        known.seen_front.extend(0..4);
        known.sectors.insert(0);
        let mut agent = Agent::new(&nav, known, 3, false, 1, Rc::default());
        agent.x_mut().sense(&obs, None);
        agent.x_mut().hold_exits(false);
        agent.x_mut().exit_held_back = true;
        agent
            .player_mut()
            .unwrap()
            .combat_mut()
            .wanted_dead
            .insert(42);
        let (out, wire) = channel();
        let (inputs, incoming) = channel();
        let mut session = Session::with_link(
            "",
            &Directed::default(),
            Link {
                out,
                incoming,
                trace_at: (0, 0),
            },
        );
        inputs.send(Incoming::Connected).unwrap();
        session.set_paused(true, obs.tic);
        session.tic_paused(&mut agent, &obs);
        let reach = agent.x().reach.clone();
        assert!(agent.objectives().is_empty());
        for (id, args) in [
            ("list", json!({"all":"exits"})),
            ("repeat", json!({"all":"exits"})),
            ("ref", json!({"ref":"exit-l2"})),
        ] {
            if ask {
                inputs.send(action(id, "doom_query", args)).unwrap();
            }
            session.tic_paused(&mut agent, &obs);
            if !ask {
                continue;
            }
            let reply = wire
                .try_iter()
                .find(|m| m["command"] == "action/result" && m["data"]["id"] == id)
                .unwrap();
            assert_eq!(reply["data"]["success"], true, "{reply}");
            assert!(reply["data"]["message"]
                .as_str()
                .unwrap()
                .contains("exit-l2"));
            assert!(agent.x().exit_held_back && agent.x().exits_offered());
            assert_eq!(agent.x().reach, reach);
            assert!(
                agent.objectives().is_empty(),
                "query replaced the watcher's last choice"
            );
            assert_eq!(agent.player().unwrap().combat().wanted_dead, [42].into());
        }

        let mut next = obs.clone();
        next.tic += 1;
        let controls = agent.act(&next, None);
        let chosen = agent.x().current.as_ref().unwrap().ident();
        let path = agent.x().follower.as_ref().unwrap().planned_path(None);
        (chosen, path, controls)
    };
    assert_eq!(first_decision(true), first_decision(false));
}

/// Registrations, repair notes, replies and force settlement for choosing and inspecting objectives.
#[test]
fn objective_actions_wire_transcript() {
    let (nav, mut obs) = crate::test_support::observed_room([
        Wall::PLAIN,
        Wall::PLAIN,
        Wall::EXIT_SWITCH,
        Wall::PLAIN,
    ]);
    let mut agent = Agent::new(
        &nav,
        Knowledge::new(nav.clone(), false, false),
        3,
        false,
        1,
        Rc::default(),
    );
    Director::take_over(&mut agent);
    agent.x_mut().sense(&obs, None);
    let (out, wire) = channel();
    let (inputs, incoming) = channel();
    let mut session = Session::with_link(
        "",
        &Directed {
            idle_force: 1.0,
            ..Default::default()
        },
        Link {
            out,
            incoming,
            trace_at: (0, 0),
        },
    );
    session.set_instinct(false);
    inputs.send(Incoming::Connected).unwrap();
    session.tic(&mut agent, &obs);
    obs.tic += 40;
    session.tic(&mut agent, &obs);
    let mut messages: Vec<_> = wire.try_iter().collect();
    for (name, args, paused, expected) in [
        ("doom_query", json!({"what":"Doors"}), false, true),
        (
            "doom_query",
            json!({"all":"items","include_explored":true}),
            false,
            true,
        ),
        (
            "doom_query",
            json!({"all":"items","ref":"no-such-id"}),
            false,
            false,
        ),
        ("doom_query", json!({}), true, false),
        (
            "doom_goal",
            json!({"finish":"out","prefer":"ammo"}),
            true,
            true,
        ),
        ("doom_goal", json!({}), true, true),
        (
            "doom_go",
            json!({"ref":"north","explore":"sweep"}),
            true,
            false,
        ),
        ("doom_go", json!({}), false, false),
        (
            "doom_go",
            json!({"id":"north","explore":"secrets","risky":true,"rush":true,"queue_up":true}),
            false,
            true,
        ),
        (
            "doom_go",
            json!({"ref":"east","explore":"everything"}),
            false,
            true,
        ),
        (
            "doom_go",
            json!({"ref":"west","explore":"normal"}),
            false,
            true,
        ),
        (
            "doom_go",
            json!({"ref":"no-such-id","explore":"none"}),
            false,
            false,
        ),
        (
            "doom_goal",
            json!({"finish":"kills","prefer":"bad"}),
            false,
            true,
        ),
        ("doom_goal", json!({"prefer":"none"}), false, true),
        ("doom_query", json!({"all":"areas"}), false, true),
    ] {
        session.set_paused(paused, obs.tic);
        let id = format!("objective-{}", messages.len());
        inputs.send(action(&id, name, args)).unwrap();
        if paused {
            session.tic_paused(&mut agent, &obs);
        } else {
            session.tic(&mut agent, &obs);
        }
        let batch: Vec<_> = wire.try_iter().collect();
        let result = batch
            .iter()
            .find(|m| m["command"] == "action/result" && m["data"]["id"] == id)
            .unwrap();
        assert_eq!(result["data"]["success"], expected, "{name}: {result}");
        messages.extend(batch);
    }
    session.set_locked(&["finish", "prefer"]);
    session.tic(&mut agent, &obs);
    inputs
        .send(action("locked", "doom_goal", json!({"finish":"out"})))
        .unwrap();
    session.tic(&mut agent, &obs);
    let console =
        session.console_action(&mut agent, &obs, "doom_goal", Some(r#"{"finish":"out"}"#));
    assert!(console.0);
    messages.extend(wire.try_iter());
    for name in ["doom_goal", "doom_go", "doom_query"] {
        inputs.send(action("off-level", name, json!({}))).unwrap();
        session.off_level(0, &mut OffLevel::waiting("At the title."));
    }
    messages.extend(wire.try_iter());
    let digest = Sha256::digest(serde_json::to_vec(&messages).unwrap());
    println!(
        "objective transcript {} messages {digest:x}",
        messages.len()
    );
    assert_eq!(
        format!("{digest:x}"),
        "73b5edf04ae85d108724ac9fe1736d13ad1a76ed846611f4b4f63af78a648923"
    );
}

#[test]
fn compound_settings_report_applied_refused_and_pending_fields_on_the_wire() {
    let (nav, obs) = crate::test_support::observed_room([Wall::PLAIN; 4]);
    let mut agent = Agent::new(
        &nav,
        Knowledge::new(nav.clone(), false, false),
        3,
        false,
        1,
        Default::default(),
    );
    Director::take_over(&mut agent);
    let (out, wire) = channel();
    let (inputs, incoming) = channel();
    let mut session = Session::with_link(
        "",
        &Directed::default(),
        Link {
            out,
            incoming,
            trace_at: (0, 0),
        },
    );
    inputs.send(Incoming::Connected).unwrap();
    session.set_paused(true, obs.tic);
    session.tic_paused(&mut agent, &obs);
    let mut call = |session: &mut Session, name, args, ok| {
        inputs.send(action("edit", name, args)).unwrap();
        session.tic_paused(&mut agent, &obs);
        let messages: Vec<_> = wire
            .try_iter()
            .filter(|m| m["command"] == "action/result")
            .collect();
        assert_eq!(messages.len(), 1);
        let reply = &messages[0]["data"];
        assert_eq!(reply["success"], ok, "{reply}");
        reply["message"].as_str().unwrap().to_owned()
    };

    // A locked field survives alias repair, including inside a JSON-encoded object.
    session.set_locked(&["finish", "risk"]);
    let msg = call(
        &mut session,
        "doom_goal",
        json!(r#"{"Goal":"kills","first":"ammo"}"#),
        true,
    );
    assert!(
        msg.contains("ammo first")
            && msg.contains("finish: not yours")
            && msg.contains("only the refused fields (finish)"),
        "{msg}"
    );
    assert_eq!(session.director.goal_label().as_deref(), Some("ammo first"));
    let msg = call(
        &mut session,
        "doom_policy",
        json!({"risk":"bold","instinct":"off"}),
        true,
    );
    assert!(
        msg.contains("Set instinct off.") && msg.contains("only the refused fields (risk)"),
        "{msg}"
    );
    assert_eq!(session.director.policy.risk, "normal");
    assert!(session.director.idle_auto.is_none());

    session.set_locked(&["prefer"]);
    let msg = call(
        &mut session,
        "doom_goal",
        json!({"finish":"kills","prefer":"health"}),
        true,
    );
    assert!(
        msg.contains("Goal: kill everything") && msg.contains("prefer: not yours"),
        "{msg}"
    );
    let before = session.director.goal_label();
    session.set_locked::<&str>(&[]);
    let msg = call(
        &mut session,
        "doom_goal",
        json!({"finish":{},"prefer":null}),
        false,
    );
    assert!(msg.contains("finish: give a value") && msg.contains("prefer: give a value"));
    assert_eq!(session.director.goal_label(), before);

    // Pending is a successful request for confirmation, irrespective of the siblings.
    let msg = call(
        &mut session,
        "doom_policy",
        json!({"stance":"yolo","risk":"bold","instinct":"bad"}),
        true,
    );
    assert!(
        msg.contains("Set risk bold.")
            && msg.contains("Awaiting your confirmation for stance yolo.")
            && msg.contains("only the refused fields (instinct)"),
        "{msg}"
    );
    assert_eq!(
        (session.director.policy.stance, session.director.policy.risk),
        ("careful", "bold")
    );
    let q = session.director.question().unwrap().id;
    assert!(msg.contains(&format!("[ask q{q}]")));
    let msg = call(
        &mut session,
        "doom_goal",
        json!({"finish":"completionist","prefer":"hunt"}),
        true,
    );
    assert!(
        msg.contains("answer the open question")
            && msg.contains("only the refused fields (finish)"),
        "{msg}"
    );
    assert_eq!(session.director.question().unwrap().id, q);
    assert!(session
        .director
        .goal_label()
        .unwrap()
        .contains("kill everything"));
    call(
        &mut session,
        "doom_answer",
        json!({"id":format!("q{q}"),"choice":"b"}),
        true,
    );
    assert!(session.director.question().is_none());
    assert_eq!(session.director.policy.stance, "careful");

    let msg = call(
        &mut session,
        "doom_goal",
        json!({"finish":"completionist","prefer":"ammo"}),
        true,
    );
    let q = session.director.question().unwrap().id;
    assert!(
        msg.contains("Awaiting your confirmation for finish completionist.")
            && msg.contains(&format!("[ask q{q}]"))
            && msg.contains("ammo first"),
        "{msg}"
    );
    assert_eq!(
        session.director.goal_label().as_deref(),
        Some("kill everything, then leave; ammo first")
    );
    call(
        &mut session,
        "doom_answer",
        json!({"id":format!("q{q}"),"choice":"a"}),
        true,
    );
    assert_eq!(
        session.director.goal_label().as_deref(),
        Some("completionist (100%), then leave; ammo first")
    );
    let msg = call(
        &mut session,
        "doom_policy",
        json!({"stance":"yolo","risk":"bad"}),
        true,
    );
    assert!(
        msg.contains("Awaiting your confirmation")
            && msg.contains("only the refused fields (risk)"),
        "{msg}"
    );
    let q = session.director.question().unwrap().id;
    call(
        &mut session,
        "doom_answer",
        json!({"id":format!("q{q}"),"choice":"a"}),
        true,
    );
    assert_eq!(session.director.policy.stance, "yolo");
    let msg = call(
        &mut session,
        "doom_policy",
        json!({"stance":"bad","powerups":"now","typo":1}),
        true,
    );
    assert!(
        msg.contains("Set powerups now.") && msg.contains("only the refused fields (stance, typo)"),
        "{msg}"
    );
    assert_eq!(session.director.policy.powerups, "now");
    call(&mut session, "doom_policy", json!({"typo":"value"}), false);
    call(&mut session, "doom_policy", json!({}), true);

    session.set_deathmatch(true);
    let msg = call(
        &mut session,
        "doom_policy",
        json!({"fight":"evasive","instinct":"on"}),
        true,
    );
    assert!(
        msg.contains("Set fight evasive.") && msg.contains("only the refused fields (instinct)"),
        "{msg}"
    );
    assert_eq!(session.director.policy.fight, "evasive");
    assert!(session.director.idle_auto.is_none());

    session.set_deathmatch(false);
    call(
        &mut session,
        "doom_policy",
        json!({"stance":"careful"}),
        true,
    );
    call(
        &mut session,
        "doom_policy",
        json!({"stance":"yolo","risk":"careful"}),
        true,
    );
    let question = session.director.question().unwrap();
    let (id, deadline) = (question.id, question.deadline.unwrap());
    let mut later = obs.clone();
    later.tic = deadline;
    session.set_paused(false, later.tic);
    session.tic(&mut agent, &later);
    assert_ne!(session.director.question().map(|q| q.id), Some(id));
    assert_eq!(
        (session.director.policy.stance, session.director.policy.risk),
        ("careful", "careful")
    );
}

#[test]
fn answers_match_the_question_and_settle_its_force_at_the_original_tic() {
    let mut transcript = vec![];
    for (repaired, paused) in [(false, false), (true, false), (false, true)] {
        let (nav, mut obs) = crate::test_support::observed_room([Wall::PLAIN; 4]);
        let mut agent = Agent::new(
            &nav,
            Knowledge::new(nav.clone(), false, false),
            3,
            false,
            1,
            Rc::default(),
        );
        Director::take_over(&mut agent);
        let (out, wire) = channel();
        let (inputs, incoming) = channel();
        let mut session = Session::with_link(
            "",
            &Directed {
                ask_force: 1.0,
                force_settle: 2.0,
                idle_force: 0.0,
                ..Default::default()
            },
            Link {
                out,
                incoming,
                trace_at: (0, 0),
            },
        );
        inputs.send(Incoming::Connected).unwrap();
        session.tic(&mut agent, &obs);
        session.director.ask_next(&obs, "Carry on?".into()).unwrap();
        let q = session.director.question().unwrap().id;
        obs.tic += 35;
        session.tic(&mut agent, &obs);
        let first: Vec<_> = wire.try_iter().collect();
        assert!(first.iter().any(|m| m["command"] == "actions/force"));
        transcript.extend(first);
        session.set_paused(paused, obs.tic);
        let answer = if repaired {
            json!({"question_id":q,"letter":"a"})
        } else {
            json!({"id":format!("Q{q}"),"choice":"a"})
        };
        for (id, args, ok) in [
            (
                "wrong",
                json!({"id":format!("q{}",q+17),"choice":"a"}),
                false,
            ),
            ("invalid", json!({"id":q,"choice":"zzz"}), false),
            ("valid", answer, true),
        ] {
            inputs.send(action(id, "doom_answer", args)).unwrap();
            if paused {
                session.tic_paused(&mut agent, &obs);
            } else {
                session.tic(&mut agent, &obs);
            }
            let batch: Vec<_> = wire.try_iter().collect();
            let result = batch
                .iter()
                .find(|m| m["command"] == "action/result" && m["data"]["id"] == id)
                .unwrap();
            assert_eq!(result["data"]["success"], ok, "{result}");
            assert_eq!(
                session.director.question().map(|open| open.id),
                (!ok).then_some(q)
            );
            transcript.extend(batch);
        }
        session.set_paused(false, obs.tic);
        session
            .director
            .ask_next(&obs, "What next?".into())
            .unwrap();
        let next = session.director.question().unwrap().id;
        obs.tic += 35;
        session.tic(&mut agent, &obs);
        let due: Vec<_> = wire.try_iter().collect();
        // Repair accepts an alias for execution. Only an explicit matching wire ID settles immediately.
        assert_eq!(
            due.iter().any(|m| m["command"] == "actions/force"),
            !repaired
        );
        transcript.extend(due);
        if repaired {
            obs.tic += 35;
            session.tic(&mut agent, &obs);
            let settled: Vec<_> = wire.try_iter().collect();
            assert!(settled.iter().any(|m| m["command"] == "actions/force"));
            transcript.extend(settled);
        }
        inputs
            .send(action("late", "doom_answer", json!({"id":q,"choice":"a"})))
            .unwrap();
        session.tic(&mut agent, &obs);
        assert_eq!(session.director.question().map(|open| open.id), Some(next));
        let late: Vec<_> = wire.try_iter().collect();
        let result = late
            .iter()
            .find(|m| m["command"] == "action/result")
            .unwrap();
        assert_eq!(result["data"]["success"], true);
        assert!(result["data"]["message"]
            .as_str()
            .unwrap()
            .contains("Too late"));
        transcript.extend(late);
    }
    let digest = Sha256::digest(serde_json::to_vec(&transcript).unwrap());
    assert_eq!(transcript.len(), 30);
    assert_eq!(
        format!("{digest:x}"),
        "af5386402adeb98590ad0d0b383651298cc95d6f1231d5612c432bf31195e57a"
    );
}
