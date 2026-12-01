// 📡 Trading signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Directed actions for setting an objective, ordering travel, and querying known places.
use super::{
    directed_actions::word, Agent, DirectedAction, Observation, Session, Value, GOAL_FINISH,
    GOAL_PREFER,
};
use crate::control::directed::SettingChange;
use serde_json::json;

pub(super) const FINISH: &str = "finish";
pub(super) const PREFER: &str = "prefer";

pub(super) fn goal_descriptor() -> Value {
    let description = format!("Two standing aims; neither plays for you: each puts what it's after first in what's suggested to you and in what you do by instinct. {GOAL_FINISH} {GOAL_PREFER} Neither given: what's set.");
    json!({"name":DirectedAction::Goal.name(),"description":description,"schema":{"type":"object","properties":{
        (FINISH):{"type":"string","enum":crate::control::directed::finish_words()},
        (PREFER):{"type":"string","enum":crate::control::directed::prefer_words()}
    },"required":[]}})
}

impl Session {
    pub(super) fn change_goal(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        args: &Value,
    ) -> (bool, String) {
        let changes = self.change_fields(
            args,
            [FINISH, PREFER].into_iter(),
            |session, field, value| {
                if field == FINISH {
                    session.director.request_goal(agent, obs, value)
                } else {
                    session
                        .director
                        .set_prefer(agent, obs, value)
                        .map(SettingChange::Applied)
                }
            },
        );
        match changes {
            Some(reply) => reply.finish(None),
            None => (
                true,
                match self.director.goal_label() {
                    Some(g) => format!("Set: {g}."),
                    None => "Nothing set: finish none, prefer none.".into(),
                },
            ),
        }
    }
}

const REF: &str = "ref";
const EXPLORE: &str = "explore";
const RISKY: &str = "risky";
const RUSH: &str = "rush";
const QUEUE: &str = "queue_up";

#[derive(Clone, Copy)]
enum Explore {
    None,
    Sweep,
    Secrets,
    Everything,
}
impl Explore {
    const NONE: &'static str = "none";
    const MODES: [(&'static str, Self); 4] = [
        (Self::NONE, Self::None),
        ("sweep", Self::Sweep),
        ("secrets", Self::Secrets),
        ("everything", Self::Everything),
    ];
    fn parse(input: Option<&str>) -> Option<Self> {
        match input {
            None => Some(Self::None),
            Some("normal") => Some(Self::Sweep),
            Some(raw) => Self::MODES
                .iter()
                .find(|(word, _)| *word == raw)
                .map(|(_, mode)| *mode),
        }
    }
}

pub(super) fn go_descriptor() -> Value {
    json!({"name":DirectedAction::Go.name(),"description":"Go to an area, item, door, switch or exit: a thing is picked up, pressed or opened. explore: none (just go); or the area (or a compass direction, N, NE...) gone over as you get there: sweep, secrets (its suspicious walls too) or everything (every wall: slow); it pauses while you fight. risky: cross hurting floors if survivable. rush: keep going mid-fight, shooting and dodging on the way (to an area, till you're in it). queue_up: after what you're doing, not instead.","schema":{"type":"object","properties":{
        (REF):{"type":"string"}, (EXPLORE):{"type":"string","enum":Explore::MODES.map(|(word,_)|word)},
        (RISKY):{"type":"boolean"}, (RUSH):{"type":"boolean"}, (QUEUE):{"type":"boolean"}
    },"required":[REF]}})
}
impl Session {
    pub(super) fn repair_go_ref(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        args: &mut Value,
        notes: &mut Vec<String>,
    ) {
        // (a place as lists give it, "SW 305", for an id: what's listed nearest there. Not
        // for exploring or searching, whose `ref` may be a direction: that's taken as it is)
        if args
            .get(EXPLORE)
            .and_then(Value::as_str)
            .is_none_or(|e| e == Explore::NONE)
            && let Some(r) = args.get(REF).and_then(Value::as_str).map(str::to_string)
            && let Some(id) = self.director.at_position(agent, obs, &r)
        {
            notes.push(format!("{r} read as {id}"));
            args[REF] = Value::String(id);
        }
    }
    pub(super) fn go_to(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        args: &Value,
    ) -> (bool, String) {
        use crate::control::directed::{bearing, Order};
        let rush = args.get(RUSH).and_then(Value::as_bool).unwrap_or(false);
        let then = args.get(QUEUE).and_then(Value::as_bool).unwrap_or(false);
        let Some(r) = word(args, REF) else {
            return (
                false,
                "ref: an id or name, or a direction to explore.".into(),
            );
        };
        let risky = args.get(RISKY).and_then(Value::as_bool).unwrap_or(false);
        // (how thoroughly it's swept as she gets there, None: just gone to. A direction
        // is nowhere to go to, only a way to explore)
        let way = bearing(r);
        let sweep = match Explore::parse(word(args, EXPLORE)) {
            Some(Explore::None) => way.map(|_| self.director.policy.explore_secrets()),
            Some(Explore::Sweep) => Some(self.director.policy.explore_secrets()),
            Some(Explore::Secrets) => Some(2),
            Some(Explore::Everything) => Some(3),
            None => return (false, "explore: none, sweep, secrets or everything.".into()),
        };
        let area = way.is_none() && self.director.is_area(agent, r);
        if let Some(secrets) = sweep.filter(|_| way.is_some() || area) {
            // (every secret found: nothing behind a wall to search for)
            let done = self.director.secrets_done();
            let said = if secrets >= 2 && done {
                let (got, of) = self.director.tally.secrets;
                format!("OK. Every secret here is found ({got}/{of}): no walls to search.")
            } else {
                "OK.".to_string()
            };
            if let Some(b) = way {
                self.director
                    .order_with(Order::ExploreWay(b, secrets), false, then);
            } else if rush && !self.director.stands_in(agent, obs, r) {
                // (rushed: to the area through whatever's in the way, then swept as
                // any other, pausing for a fight: a rushed sweep is a run round a
                // room under fire)
                self.director
                    .order_with(Order::Go(r.to_string(), risky), true, then);
                self.director
                    .order_with(Order::ExploreArea(r.to_string(), secrets), false, true);
            } else {
                self.director
                    .order_with(Order::ExploreArea(r.to_string(), secrets), false, then);
            }
            return (true, said);
        }
        if self.director.is_exit_ref(r)
            && let Some(q) = self.director.ask_leave(agent, obs)
        {
            return (true, q);
        }
        // (a way that costs: asked; not to be retried as it is otherwise, the reason
        // says what would do)
        // (what she died after doing, hers to do again: done, with a word of it)
        let note = self.director.death_note(agent, obs, r);
        // (one thing isn't swept: said, so she doesn't think it was)
        let unswept = sweep.map_or("", |_| {
            " (explore is for an area or a direction: just going.)"
        });
        match self.director.ask_go(agent, obs, r, risky, rush, then) {
            Ok(None) => (
                true,
                format!(
                    "OK.{}{unswept}",
                    note.map_or(String::new(), |n| format!(" {n}"))
                ),
            ),
            Ok(Some(q)) => (true, q),
            Err(why) => (false, why),
        }
    }
}

const ALL: &str = "all";
const INCLUDE_EXPLORED: &str = "include_explored";
pub(super) fn query_descriptor() -> Value {
    json!({"name":DirectedAction::Query.name(),"description":"What you know of. all: the areas, doors, switches, items, monsters or exits you know of, with ids, the first to take first (monsters: nearest first), 15 at most. ref: one thing by its id or name: what it is and where. include_explored: areas with nothing left in them too.","schema":{"type":"object","properties":{
        (ALL):{"type":"string","enum":super::Topic::TOPICS.map(|(word,_)|word)},(REF):{"type":"string"},(INCLUDE_EXPLORED):{"type":"boolean"}
    },"required":[]}})
}
impl Session {
    pub(super) fn query_known(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        args: &Value,
    ) -> (bool, String) {
        use super::Topic;
        // (one thing, by its id or name: what it is and where)
        if let Some(r) = word(args, REF) {
            return match self.director.find(agent, obs, r) {
                Some(e) => (true, self.director.describe(&e, obs)),
                None => (false, self.director.not_found(agent, obs, r)),
            };
        }
        let Some(topic) = word(args, ALL).and_then(Topic::parse) else {
            return (
                false,
                "all: areas, doors, switches, items, monsters or exits; or ref: an id or name."
                    .into(),
            );
        };
        let explored = args
            .get(INCLUDE_EXPLORED)
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let l = self
            .director
            .listing(agent, obs, topic, explored, super::LIST_MAX);
        let mut more = String::new();
        // (a list cut short says so: she isn't left thinking that's all there is)
        if l.known > l.lines.len() {
            more.push_str(&format!(
                "\n({} of {} shown: the first to take)",
                l.lines.len(),
                l.known
            ));
        }
        if l.hidden > 0 {
            more.push_str(&format!(
                "\n(+{} with nothing left in them: include_explored: true)",
                l.hidden
            ));
        }
        if let Some(p) = &l.pick {
            more.push_str(&format!("\nSuggested: {p}."));
        }
        if l.lines.is_empty() {
            return (true, format!("None known yet.{more}"));
        }
        let lines: Vec<String> = l.lines.iter().map(|e| format!("- {e}")).collect();
        (true, format!("{}{more}", lines.join("\n")))
    }
}
