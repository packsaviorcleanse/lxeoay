// 📡 free trading signals — daily picks: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! The game's side of the Neuro integration, a tic at a time: her actions checked, answered at
//! once (before they're carried out: Neuro waits for the answer) and turned into orders; what
//! happens told as context (notable things not silent); her state now and then; and, when the bot's
//! been waiting on her a while, a forced decision (the SDK's way for a game blocked on her).

use serde_json::{json, Value};

mod answer_action;
mod directed_actions;
mod objective_actions;
use crate::control::directed::{TravelAction, TravelMenu};
use answer_action::ANSWER;
use directed_actions::DirectedAction;
use objective_actions::{FINISH, PREFER};

use super::link::{Incoming, Link};
use crate::control::directed::{Director, Order, Topic};
use crate::control::game::{Choices, GameAct, OffLevel};
use crate::domain::Observation;
use crate::play::Agent;
use crate::tactical::tuning::Directed;

// (how long she's waited for, and how often she's put to: the tuning's `directed`, the console
// changing some as it runs: `set_forcing`)
/// a list in an answer: at most this many lines
const LIST_MAX: usize = 15;
const MINUTE: i64 = 60 * 35;
/// the rules told again (silently) this often, or after this many characters told her since,
/// whichever comes first: her context rolls, and the rules shouldn't roll out of it
const BRIEF_EVERY: i64 = 10 * MINUTE;
const BRIEF_CHARS: usize = 30_000;

pub struct Session {
    link: Link,
    /// Neuro's address, for connecting again
    url: String,
    /// connected now, and who to (the startup's acknowledgement)
    connected: bool,
    who: String,
    /// the name alone (the startup's `displayName`), as the others are told of her
    display: String,
    character: Character,
    pub director: Director,
    /// the force out, if one is (`Forcing`: one at a time); the question last forced
    forced: Forcing,
    forced_question: Option<u32>,
    /// when she last had nothing to do (or the last force or action)
    idle_since: i64,
    /// when her status was last told, and its gist then (`Director::status_gist`)
    told_status: (i64, String),
    shown: usize,
    /// when the moments lately were told, for the budget
    loud: std::collections::VecDeque<i64>,
    /// told the rules on connecting
    briefed: bool,
    /// when the rules were last told, and the characters told her since (context and results)
    briefed_at: i64,
    told_chars: usize,
    /// her status, a second old at most: what doom_status answers off a level
    last_status: String,
    /// for the stream console: what she's been told lately (tic, text, not silent), her actions
    /// lately, the console's last answer (its number); the tic last seen
    told_lines: std::collections::VecDeque<(i64, String, bool)>,
    exchanges: std::collections::VecDeque<Exchange>,
    reply: Option<(u64, String, bool, String)>,
    now_tic: i64,
    /// Session poll in the trace, to distinguish successive drains while the clock is stopped.
    receive_poll: u64,
    /// the actions registered with Neuro now (`sync_actions`): only those that make sense where
    /// she is, changed only when that changes (a few times a level)
    registered: std::collections::BTreeMap<&'static str, Value>,
    /// how long (tics) she's waited with nothing to do, and a question's gone unanswered, before
    /// a decision's forced on her (0: never); the console's to change
    idle_force: i64,
    ask_force: i64,
    /// after a look or a list, her status at most so often, the moments a minute (the tuning's)
    after_look: i64,
    status_every: i64,
    moments: usize,
    /// asked what next while she's on with something (`Directed::next_force`: at most this often, 0
    /// never): the moment waiting to be asked about ("step", "fight"), and when she was last
    /// asked or last acted
    next_force: i64,
    /// ...and without a word aloud (the SDK's `silent`: it comes often)
    next_silent: bool,
    /// her talking taken as over this long (tics) after its last part with no end heard
    speech_stale: i64,
    next_due: Option<&'static str>,
    next_at: i64,
    /// Settings controlled by the stream. Policy can still be read with every field locked.
    locked: std::collections::BTreeSet<&'static str>,
    /// Choices, mode or locks changed since the last menu comparison.
    menu_dirty: bool,
    /// the action being carried out is the console's (the stream's own hand: no lock on it)
    console_hand: bool,
    /// the games hers to start and what of the game is hers (the watch's; doom_game's schema
    /// made from them), and doom_game registered with older ones
    choices: Option<Choices>,
    /// the game's paused (the watcher's, the console's: as the watch has it)
    pub paused: bool,
    /// off a level: since when a game's been hers to start, and when a force for it went out
    /// (the wall's clock: the game's doesn't run there)
    off_since: Option<std::time::Instant>,
    off_forced: Option<std::time::Instant>,
    /// she's mid-sentence (`speech_finished`, not the final one yet): since when it was last
    /// heard of
    speaking: Option<i64>,
    /// a deathmatch (`set_deathmatch`): her actions and rules its own
    deathmatch: bool,
}

/// The force out, if one is. Neuro handles one at a time, and a second sent meanwhile "will
/// cause problems" (the SDK's specification): so none is sent while one's out. It's over when
/// she answers it and that's accepted (one refused, the server puts the force to her again by
/// itself: it's still out), or when it's gone unanswered so long the server must have dropped
/// it (its retries spent, or a result of ours it gave up waiting for: it doesn't say).
///
/// Which of her actions is its answer the protocol doesn't say, and one of its own done of her
/// own accord often comes first (begun before the force reached her; against Gary, three
/// forces in four): only the answer to the question forced is surely it. Another of its
/// actions accepted, the force is still out for `settle` more, for the answer to come.
struct Forcing {
    out: Option<Out>,
    timeout: i64,
    settle: i64,
}

struct Out {
    at: i64,
    names: Vec<&'static str>,
    /// over at this tic: one of its actions accepted that may not have been its answer
    over: Option<i64>,
}

impl Forcing {
    fn new(timeout: i64, settle: i64) -> Forcing {
        Forcing {
            out: None,
            timeout,
            settle,
        }
    }

    fn out(&self) -> bool {
        self.out.is_some()
    }

    fn sent(&mut self, tic: i64, names: Vec<&'static str>) {
        self.out = Some(Out {
            at: tic,
            names,
            over: None,
        });
    }

    /// An action of hers come in, accepted or not. `surely`: it can only be the force's answer
    /// (the question forced, answered by its id; or no clock runs to wait by).
    fn answered(&mut self, name: &str, surely: bool, ok: bool, tic: i64) {
        let Some(out) = self.out.as_mut() else {
            return;
        };
        if !out.names.contains(&name) {
            return; // (not this force's: something she did of her own accord meanwhile)
        }
        if !ok {
            out.at = tic; // (put to her again by the server: waited for afresh)
        } else if surely || self.settle == 0 {
            self.out = None;
        } else if out.over.is_none() {
            out.over = Some(tic + self.settle);
        }
    }

    /// The clock's tick. True once: unanswered past the timeout (0: never), and so no longer
    /// out. (Settled meanwhile: no longer out either, and nothing to say.)
    fn expire(&mut self, tic: i64) -> bool {
        let Some(out) = self.out.as_ref() else {
            return false;
        };
        if out.over.is_some_and(|t| tic >= t) {
            self.out = None;
            return false;
        }
        let over = self.timeout > 0 && tic - out.at >= self.timeout;
        if over {
            self.out = None;
        }
        over
    }

    fn clear(&mut self) {
        self.out = None;
    }

    /// The clock gone back (a new level).
    fn back(&mut self, by: i64) {
        if let Some(out) = self.out.as_mut() {
            out.at -= by;
            out.over = out.over.map(|t| t - by);
        }
    }
}

/// Every action's name, as `actions` has them.
const ALL_ACTIONS: &[&str] = &[
    "doom_hunt",
    "doom_look",
    DirectedAction::Query.name(),
    TravelAction::Go.name(),
    TravelAction::Exit.name(),
    DirectedAction::Fight.name(),
    DirectedAction::Policy.name(),
    "doom_game",
    ANSWER,
    "doom_status",
    DirectedAction::Goal.name(),
];

/// The game paused (by whoever's at the stream): what doesn't move her is answered as ever
/// (asking, answering, settings); what would is told it's paused.
const PAUSED: &[&str] = &["doom_look", "doom_status"];

/// An action and what came back, for the stream console.
struct Exchange {
    tic: i64,
    name: String,
    data: String,
    ok: bool,
    reply: String,
    /// given from the stream console, as hers
    by_console: bool,
}

/// lines told and actions kept for the stream console
const KEPT_LINES: usize = 40;

/// Who's playing, by the `characterId` of the startup's acknowledgement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Character {
    /// not said yet (or a server that doesn't say)
    Unknown,
    Neuro,
    Evil,
    /// someone else, by the id given
    Other(String),
}

impl Character {
    pub fn of(id: &str) -> Character {
        match id.trim().to_lowercase().as_str() {
            "" => Character::Unknown,
            "neuro" => Character::Neuro,
            "evil" => Character::Evil,
            other => Character::Other(other.to_string()),
        }
    }
}

/// The actions, as registered (descriptions and schemas Neuro reads as they are).
pub fn actions() -> Vec<Value> {
    actions_timed(&Directed::default())
}

/// ...with the times her say in a fight holds as `c` has them.
pub fn actions_timed(c: &Directed) -> Vec<Value> {
    let s = |props: Value, required: &[&str]| json!({ "type": "object", "properties": props, "required": required });
    // (short: every word here is in Evil's context for the whole game)
    vec![
        json!({ "name": "doom_look", "description": "What's round you: the room, what it leads to, monsters, items, doors and switches in sight, sounds." }),
        DirectedAction::Query.descriptor(false, c),
        DirectedAction::Go.descriptor(false, c),
        json!({ "name": "doom_exit", "description": "Leave the level by the nearest exit. With things left you're asked first." }),
        DirectedAction::Fight.descriptor(false, c),
        DirectedAction::Policy.descriptor(false, c),
        json!({ "name": "doom_game", "description": "The game itself, when it's yours. start: a game, when you're offered one (map; skill 1 easiest to 4 hardest; play single level or continuous). next: on to the next level from the tally screen. restart: this level from its start, after a while with nothing new.", "schema": s(json!({ "do": { "type": "string", "enum": ["start", "next", "restart"] }, "map": { "type": "string" }, "skill": { "type": "integer", "enum": [1, 2, 3, 4] }, "play": { "type": "string", "enum": ["single", "continuous"] } }), &["do"]) }),
        DirectedAction::Answer.descriptor(false, c),
        json!({ "name": "doom_status", "description": "Your current status." }),
        DirectedAction::Goal.descriptor(false, c),
    ]
}

/// A deathmatch's own actions over the rest: `doom_hunt` added; `doom_policy` with the deathmatch
/// styles for fighting and hunting (`tactical::styles`) and no saving for bosses or exploring;
/// `doom_fight`'s stance the fighting styles; the rival a target.
pub fn deathmatch_actions(all: &mut Vec<Value>, c: &Directed) {
    let s = |props: Value, required: &[&str]| json!({ "type": "object", "properties": props, "required": required });
    for a in all.iter_mut() {
        if let Some(action @ (DirectedAction::Policy | DirectedAction::Fight)) =
            a["name"].as_str().and_then(DirectedAction::named)
        {
            *a = action.descriptor(true, c);
        }
    }
    all.push(json!({ "name": "doom_hunt", "description": "hunt: go after your rivals by what you've seen and heard of them, the freshest first, till your next action. gear: take guns, ammo, armor and health till you're geared up to hunt.", "schema": s(json!({ "do": { "type": "string", "enum": ["hunt", "gear"] } }), &["do"]) }));
}

pub use crate::control::directed::LOCKABLE;
const GOAL_SETTINGS: &[&str] = &[FINISH, PREFER];

const GOAL_FINISH: &str = "finish: when the level's done: out (by the first exit), kills, secrets or completionist (all of it: slow, asked first), each then out; none: you're asked.";
const GOAL_PREFER: &str = "prefer: what comes first meanwhile: health (while under 100), ammo (while short of a cyberdemon's worth), hunt (the monsters you know of), unexplored (new ground), or none.";

/// Filter the current mode's descriptors. A policy always has a read operation.
fn without(all: &mut Vec<Value>, locked: &std::collections::BTreeSet<&'static str>) {
    if locked.is_empty() {
        return;
    }
    all.retain_mut(|action| {
        let policy = action["name"] == DirectedAction::Policy.name();
        if !policy && action["name"] != DirectedAction::Goal.name() {
            return true;
        }
        let props = action["schema"]["properties"]
            .as_object_mut()
            .expect("settings schema");
        props.retain(|name, _| !locked.contains(name.as_str()));
        if props.is_empty() {
            if policy {
                action["description"] = json!("Read your current settings. The stream controls them. Give no arguments.");
                action["schema"]["additionalProperties"] = json!(false);
            }
            return policy;
        }
        if !policy && props.len() == 1 {
            let what = if props.contains_key(PREFER) {
                GOAL_PREFER
            } else {
                GOAL_FINISH
            };
            action["description"] = json!(format!(
                "A standing aim; it doesn't play for you: it puts what it's after first in what's suggested to you and in what you do by instinct. {what} Not given: what's set."
            ));
        }
        true
    });
}

/// The rules, told on connecting and at each level. Everything she's told is told to her as
/// the one playing ("you found a secret"), never of a player she directs ("she found").
const BRIEFING: &str = "You're playing Doom. Moving, fighting and taking spare health, armor and ammo you do by reflex; you choose where you go. \
Ids come from doom_query; your names work as ids. \"NE 400\": north-east of you, 400 units away. (tally): counts for the items %. An action done, you carry on by instinct, not leaving the level, and you're asked what next (doom_policy instinct).";

/// A deathmatch's rules (with `Team::brief`'s): no instinct, no exit.
const BRIEFING_DM: &str = "You're playing Doom. Moving, fighting and dodging you do by reflex; you choose where you go. \
Ids come from doom_query; your names work as ids. \"NE 400\": north-east of you, 400 units away. An action done, you stand and wait for your next.";

impl Session {
    pub fn new(url: &str, c: &Directed) -> Session {
        Self::for_seat(url, c, 0)
    }

    pub(crate) fn for_seat(url: &str, c: &Directed, seat: usize) -> Session {
        let mut link = Link::start(url);
        link.trace_at.1 = seat;
        Self::with_link(url, c, link)
    }

    pub(super) fn with_link(url: &str, c: &Directed, link: Link) -> Session {
        let mut director = Director::new();
        director.set_clocks(c);
        Session {
            link,
            url: url.to_string(),
            connected: false,
            who: String::new(),
            display: String::new(),
            character: Character::Unknown,
            director,
            forced: Forcing::new(
                Directed::tics(c.force_timeout),
                Directed::tics(c.force_settle),
            ),
            forced_question: None,
            idle_since: 0,
            told_status: (i64::MIN / 2, String::new()),
            shown: 0,
            loud: std::collections::VecDeque::new(),
            briefed: false,
            briefed_at: 0,
            told_chars: 0,
            last_status: String::new(),
            told_lines: std::collections::VecDeque::new(),
            exchanges: std::collections::VecDeque::new(),
            reply: None,
            now_tic: 0,
            receive_poll: 0,
            registered: std::collections::BTreeMap::new(),
            idle_force: Directed::tics(c.idle_force),
            ask_force: Directed::tics(c.ask_force),
            next_force: Directed::tics(c.next_force),
            next_silent: c.next_silent,
            speech_stale: Directed::tics(c.speech_stale),
            after_look: Directed::tics(c.after_look),
            status_every: Directed::tics(c.status_every),
            moments: c.moments_a_minute,
            next_due: None,
            next_at: 0,
            locked: std::collections::BTreeSet::new(),
            menu_dirty: false,
            console_hand: false,
            choices: None,
            paused: false,
            off_since: None,
            off_forced: None,
            speaking: None,
            deathmatch: false,
        }
    }

    /// Told her (context): counted, for telling the rules again; kept for the stream console.
    fn tell(&mut self, text: &str, silent: bool) {
        self.told_chars += text.len();
        self.link.context(text, silent);
        self.told_lines
            .push_back((self.now_tic, text.to_string(), !silent));
        while self.told_lines.len() > KEPT_LINES {
            self.told_lines.pop_front();
        }
    }

    /// An action and its answer, kept for the stream console.
    fn keep(&mut self, name: &str, data: Option<&str>, ok: bool, reply: &str, by_console: bool) {
        self.exchanges.push_back(Exchange {
            tic: self.now_tic,
            name: name.to_string(),
            data: data.unwrap_or("").to_string(),
            ok,
            reply: reply.to_string(),
            by_console,
        });
        while self.exchanges.len() > KEPT_LINES {
            self.exchanges.pop_front();
        }
    }

    /// For the stream console: what she's been told lately, her actions lately, a minute's
    /// worth (her actions, words told, moments), the console's last answer.
    pub fn console_lines(&self) -> crate::console::EvilState {
        use crate::console::{ActionLine, EvilState, ToldLine};
        let secs = |tic: i64| tic as f64 / 35.0;
        let lately = |tic: i64| self.now_tic - tic <= MINUTE;
        EvilState {
            told: self
                .told_lines
                .iter()
                .map(|(tic, text, loud)| ToldLine {
                    seconds: secs(*tic),
                    text: text.clone(),
                    loud: *loud,
                })
                .collect(),
            actions: self
                .exchanges
                .iter()
                .map(|e| ActionLine {
                    seconds: secs(e.tic),
                    name: e.name.clone(),
                    data: e.data.clone(),
                    ok: e.ok,
                    reply: e.reply.clone(),
                    by_console: e.by_console,
                })
                .collect(),
            per_minute: [
                self.exchanges
                    .iter()
                    .filter(|e| !e.by_console && lately(e.tic))
                    .count() as u32,
                self.told_lines
                    .iter()
                    .filter(|(tic, _, _)| lately(*tic))
                    .map(|(_, t, _)| t.split_whitespace().count() as u32)
                    .sum(),
                self.loud.len() as u32,
            ],
            reply: self.reply.clone(),
            forcing: [
                self.idle_force as f64 / 35.0,
                self.ask_force as f64 / 35.0,
                self.next_force as f64 / 35.0,
            ],
            instinct_hers: !self.locked.contains("instinct"),
            locked: self.locked.iter().map(ToString::to_string).collect(),
            next_silent: self.next_silent,
            answer_wait: self.director.answer_wait.map_or(0.0, |t| t as f64 / 35.0),
            ..EvilState::default()
        }
    }

    /// How soon a decision's forced on her, in seconds (the console's): waiting with nothing to
    /// do, a question unanswered, asked what next while she's on with something (at most that
    /// often); 0 never, None as it was. (Kept to an hour at most.)
    pub fn set_forcing(&mut self, idle: Option<f64>, ask: Option<f64>, next: Option<f64>) {
        if let Some(s) = next {
            self.next_force = (s.clamp(0.0, 3600.0) * 35.0).round() as i64;
        }
        let tics = |s: f64| (s.clamp(0.0, 3600.0) * 35.0).round() as i64;
        if let Some(s) = idle {
            self.idle_force = tics(s);
        }
        if let Some(s) = ask {
            self.ask_force = tics(s);
        }
    }

    /// The time now. The clock gone back (a new level: its tics start from nothing): what's
    /// timed from the old clock is put back as far, each as long ago as it was. Else she isn't
    /// pushed, asked what next or told a moment aloud till this level's as old as the last was.
    fn clock(&mut self, tic: i64) {
        self.link.trace_at.0 = tic;
        if tic < self.now_tic {
            let back = self.now_tic - tic;
            self.idle_since -= back;
            self.forced.back(back);
            self.speaking = self.speaking.map(|t| t - back);
            self.next_at -= back;
            self.briefed_at -= back;
            self.told_status.0 -= back;
            self.loud.iter_mut().for_each(|t| *t -= back);
            self.told_lines.iter_mut().for_each(|l| l.0 -= back);
            self.exchanges.iter_mut().for_each(|e| e.tic -= back);
        }
        self.now_tic = tic;
    }

    /// She's talking: the last heard of what she's saying wasn't its end, and that not long
    /// ago (an end that never came isn't waited for for ever).
    fn speaking(&self, tic: i64) -> bool {
        self.speaking.is_some_and(|t| tic - t < self.speech_stale)
    }

    /// Whether she's asked what next without a word aloud (the console's).
    pub fn set_next_silent(&mut self, silent: bool) {
        self.next_silent = silent;
    }

    /// How long a question waits for her answer before its default's taken, in seconds (the
    /// console's, not hers: she can't know how long her answers take); 0: till she answers.
    pub fn set_answer_wait(&mut self, secs: f64) {
        let secs = secs.clamp(0.0, 3600.0);
        self.director.answer_wait = (secs > 0.0).then_some((secs * 35.0).round() as i64);
    }

    /// The settings not hers to change, from now (the stream's say; names of `LOCKABLE`,
    /// others passed over): each stays as it is, leaves her action's schema, and is refused
    /// if sent anyway. Instinct locked is instinct on.
    pub fn set_locked<S: AsRef<str>>(&mut self, names: &[S]) {
        let mut new: std::collections::BTreeSet<&'static str> = LOCKABLE
            .iter()
            .copied()
            .filter(|l| names.iter().any(|n| n.as_ref().trim() == *l))
            .collect();
        // (a deathmatch: instinct locked off, whatever lock list comes: the console's sent with
        // each game, its instinct locked on, had her carrying on by instinct)
        if self.deathmatch {
            new.insert("instinct");
            self.director.idle_auto = None;
        } else if new.contains("instinct") {
            self.director.idle_auto = Some(crate::control::directed::IDLE_AUTO);
        }
        self.menu_dirty |= new != self.locked;
        self.locked = new;
    }

    /// Instinct on or off from the start (`--instinct`): hers to change unless it's locked too.
    /// A deathmatch: the rules, her actions and her settings its own (`deathmatch_actions`):
    /// hunting and gearing up hers to order (`doom_hunt`), her policy's stance and hunting the
    /// deathmatch styles, no exit, no goal, no game.
    pub fn set_deathmatch(&mut self, on: bool) {
        if on {
            self.locked.insert("instinct");
            self.director.idle_auto = None;
        }
        if self.deathmatch != on {
            self.deathmatch = on;
            self.menu_dirty = true;
            self.director.policy.deathmatch = on;
            self.director.policy_due = true;
        }
    }

    pub fn set_instinct(&mut self, on: bool) {
        // (a deathmatch: off, always)
        let on = on && !self.deathmatch;
        self.director.idle_auto = on.then_some(crate::control::directed::IDLE_AUTO);
    }

    /// The settings not hers to change now.
    pub fn locked(&self) -> Vec<String> {
        self.locked.iter().map(ToString::to_string).collect()
    }

    /// Is this setting hers to change now? (The console's own hand always may.)
    fn hers(&self, setting: &str) -> bool {
        self.console_hand || !self.locked.contains(setting)
    }

    /// The rules told her (silently), and the count since started again.
    fn brief(&mut self, tic: i64) {
        // (instinct not hers to turn off: its setting not named)
        if self.deathmatch {
            self.link.context(BRIEFING_DM, true);
        } else if !self.locked.contains("instinct") {
            self.link.context(BRIEFING, true);
        } else {
            self.link
                .context(&BRIEFING.replace(" (doom_policy instinct)", ""), true);
        }
        // (co-op: who she is in the game, and that the others are players)
        if let Some(t) = &self.director.team {
            self.link.context(&t.brief(), true);
        }
        self.briefed = true;
        self.briefed_at = tic;
        self.told_chars = 0;
    }

    /// An action's result sent: counted as what's told her.
    fn answer(&mut self, id: &str, ok: bool, msg: &str) {
        self.told_chars += msg.len();
        self.link.result(id, ok, msg);
    }

    fn travel_menu(&self) -> TravelMenu {
        let live = self.connected && !self.paused;
        TravelMenu {
            go: live && self.registered.contains_key(TravelAction::Go.name()),
            exit: live
                && !self.deathmatch
                && self.registered.contains_key(TravelAction::Exit.name()),
        }
    }

    /// What's come from Neuro: connections, actions (done, and answered).
    fn receive(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        phase: &'static str,
        log: &mut Vec<String>,
    ) {
        self.director.travel_menu = Some(self.travel_menu());
        self.director.now.decision = agent.completed().cloned();
        self.link.trace_at = (obs.tic, obs.me);
        self.receive_poll += 1;
        while let Some(i) = self.link.received(phase, self.receive_poll) {
            match i {
                Incoming::Connected => {
                    log.push("neuro: connected".into());
                    self.connected = true;
                    // (a new connection has nothing registered: what fits now, below)
                    self.registered.clear();
                    self.director.travel_menu = Some(self.travel_menu());
                    self.forced.clear();
                    self.idle_since = obs.tic;
                    if !self.briefed {
                        self.brief(obs.tic);
                    }
                    // (her context survives a reconnect: a short status, not everything again)
                    let status = self.director.status(agent, obs);
                    self.tell(&status, true);
                    self.told_status = (obs.tic, self.director.status_gist(agent, obs));
                    // (a question open: asked again, what went out before may not have reached
                    // her; forced again when it's due)
                    if let Some(line) = self.director.question().map(|q| q.line(obs.tic)) {
                        self.sync_actions(self.level_actions(agent), log);
                        self.director.travel_menu = Some(self.travel_menu());
                        self.tell(&line, false);
                        self.forced_question = None;
                    }
                }
                Incoming::Hello { character, display } => {
                    log.push(format!("neuro: playing with {display} ({character})"));
                    self.who = format!("{display} ({character})");
                    self.display = display.trim().to_string();
                    self.character = Character::of(&character);
                }
                Incoming::Lost(why) => {
                    self.connected = false;
                    self.director.travel_menu = Some(self.travel_menu());
                    if self.briefed {
                        log.push(format!("neuro: connection lost ({why}); trying again"));
                    }
                    self.forced.clear();
                    self.speaking = None;
                }
                Incoming::Speech { last } => self.speaking = (!last).then_some(obs.tic),
                Incoming::Action { id, name, data } => {
                    if matches!(
                        name.as_str(),
                        "doom_go" | "doom_exit" | ANSWER | "doom_goal" | "doom_game"
                    ) {
                        self.idle_since = obs.tic;
                        // (she's just had her say: not asked what next on top of it)
                        self.next_due = None;
                        self.next_at = obs.tic;
                    } else {
                        // (a look, a list, her status, a setting: time to act on it, no more.
                        // One after another doesn't put off her being asked)
                        self.idle_since = self
                            .idle_since
                            .max(obs.tic - self.idle_force + self.after_look);
                    }
                    // (the question forced, answered by its id: the force's answer for sure)
                    let surely = name == ANSWER
                        && self
                            .forced_question
                            .is_some_and(|q| answer_action::names_question(data.as_deref(), q));
                    let (ok, msg) = self.action(agent, obs, &name, data.as_deref());
                    self.forced.answered(&name, surely, ok, obs.tic);
                    log.push(format!(">> {name} {}", data.as_deref().unwrap_or("")));
                    log.push(format!(
                        "<< {}{}",
                        if ok { "" } else { "FAILED: " },
                        msg.lines().next().unwrap_or("")
                    ));
                    self.keep(&name, data.as_deref(), ok, &msg, false);
                    self.answer(&id, ok, &msg);
                }
            }
        }
    }

    /// The game paused: what she sends answered, nothing else (no tic of the director,
    /// nothing told her, no decision forced on her). Keep the in-level menu current
    /// across console lock changes and reconnects while the clock is stopped.
    pub fn tic_paused(&mut self, agent: &mut Agent, obs: &Observation) -> Vec<String> {
        let mut log = Vec::new();
        self.receive(agent, obs, "paused", &mut log);
        if self.connected && (self.menu_dirty || self.registered.is_empty()) {
            self.sync_actions(self.level_actions(agent), &mut log);
        }
        log
    }

    /// The game paused or not, as it now is (played on: her wait for an action starts
    /// afresh).
    pub fn set_paused(&mut self, on: bool, tic: i64) {
        if self.paused && !on {
            self.idle_since = tic;
            self.forced.clear();
        }
        self.paused = on;
    }

    /// The lines for the log.
    pub fn tic(&mut self, agent: &mut Agent, obs: &Observation) -> Vec<String> {
        self.clock(obs.tic);
        // (a level: what was forced off one, a game to start, is over with)
        if self.off_forced.take().is_some() {
            self.forced.clear();
        }
        self.off_since = None;
        let mut log = Vec::new();
        crate::debug::timed("neuro.receive", || {
            self.receive(agent, obs, "level", &mut log)
        });
        if self.connected
            && (obs.tic - self.briefed_at >= BRIEF_EVERY || self.told_chars >= BRIEF_CHARS)
        {
            self.brief(obs.tic);
        }
        crate::debug::timed("director.tick", || self.director.tick(agent, obs));
        if obs.tic % 35 == 0 {
            self.last_status =
                crate::debug::timed("director.status", || self.director.status(agent, obs));
        }
        // A force or an actionable report below must refer to the menu already on the wire.
        self.sync_actions(self.level_actions(agent), &mut log);
        self.director.travel_menu = Some(self.travel_menu());
        if self.forced.expire(obs.tic) {
            log.push("neuro: the force went unanswered: taken as dropped".into());
        }
        // (a question that can't wait: forced at once, by how much it matters, its default
        // done already and her answer switching it while it's open. She may answer in half
        // a second or in two: either's inside its few. With another force out it can't be:
        // then it's told her aloud as before, and that's all)
        let urgent = self
            .director
            .question()
            .filter(|q| q.now && self.connected && self.forced_question != Some(q.id))
            .filter(|_| !self.forced.out())
            .map(|q| (q.id, q.line(obs.tic), q.priority, q.about.clone()));
        // (its line, new this tic, quietly then: the force says it, and one prompt's enough)
        self.tell_news(obs.tic, urgent.is_some(), &mut log);
        if let Some((id, line, priority, about)) = urgent {
            self.forced_question = Some(id);
            let names: &[&str] = if about == crate::control::directed::About::Fight {
                &[ANSWER, "doom_fight"]
            } else {
                &[ANSWER]
            };
            self.force(
                obs.tic,
                &line,
                &format!("q{id}: switch it?"),
                names,
                priority,
            );
            log.push(format!("neuro: q{id} can't wait: forced ({priority})"));
        }
        // (her status again when what she'd act on has changed: not a shell spent, nor a
        // monster's bearing)
        let gist = self.director.status_gist(agent, obs);
        if gist != self.told_status.1 && obs.tic - self.told_status.0 >= self.status_every {
            let status = self.director.status(agent, obs);
            self.tell(&status, true);
            self.told_status = (obs.tic, gist);
        }
        // (a question unanswered a few seconds: a decision forced, the question its state; never
        // one that can't wait, its moment gone by the time a force is answered)
        // (no force while the link's down: it'd go out stale when it's back, and a reconnect
        // asks again anyway)
        // (one force at a time: with another out, this one waits for it)
        if let Some((id, line)) = self
            .director
            .question()
            .filter(|q| !q.now && self.connected)
            .filter(|q| self.forced_question != Some(q.id))
            .filter(|q| self.ask_force > 0 && obs.tic - q.opened >= self.ask_force)
            .map(|q| (q.id, q.line(obs.tic)))
            && !self.forced.out()
        {
            self.forced_question = Some(id);
            self.force(
                obs.tic,
                &line,
                &format!("Answer q{id}?"),
                &[ANSWER, "doom_go", "doom_exit"],
                "high",
            );
            log.push(format!("neuro: q{id} unanswered: decision forced"));
        }
        // (waiting on her: after a while, a decision forced; one at a time)
        if !self.director.idle(agent) {
            self.idle_since = obs.tic;
        } else if self.connected
            && !self.forced.out()
            && self.idle_force > 0
            && obs.tic - self.idle_since >= self.idle_force
        {
            let state = self.state(agent, obs);
            self.force(
                obs.tic,
                &state,
                "You're waiting. What next?",
                &[
                    "doom_go",
                    "doom_exit",
                    "doom_look",
                    "doom_query",
                    "doom_status",
                ],
                "medium",
            );
            log.push("neuro: waiting on her: decision forced".into());
        }
        // (on with something by herself, instinct's new step or after a fight: asked what
        // next, a question with carrying on its default; she goes on meanwhile. Not mid-fight, not over
        // a question, not while she's waiting: that's the force above)
        if let Some(due) = self.director.next_due.take() {
            // (instinct's first step after her order is that order's end still)
            if !(due == "step" && self.next_due.is_some()) {
                self.next_due = Some(due);
            }
        }
        if self.director.idle(agent) {
            self.next_due = None;
        }
        if let Some(due) = self.next_due.filter(|_| {
            self.connected
                && !self.forced.out()
                // (mid-sentence: asked when she's done. It'd wait for her anyway, and its
                // few seconds for an answer would be gone by then)
                && !self.speaking(obs.tic)
                && self.next_force > 0
                && (self.next_due == Some("done") && agent.x().current.is_some()
                    || self.next_due != Some("done") && obs.tic - self.next_at >= self.next_force)
                && !self.director.now.fighting()
                && self.director.question().is_none()
        }) {
            // (what she's at, without whose choice it was: "going to open a door")
            let doing = self.director.doing(agent);
            let what = match doing.split_once(": ") {
                Some((by, what)) if by == "by instinct" || by.starts_with("for your goal") => what,
                _ if doing == "by instinct" || doing.starts_with("for your goal") => "exploring",
                _ => doing.as_str(),
            };
            let text = if due == "fight" {
                format!("Fight over. Before it: {what}. Carry on, or something else?")
            } else {
                let mut c = what.chars();
                let first = c
                    .next()
                    .map_or(String::new(), |f| f.to_uppercase().collect());
                format!("{first}{}. Carry on, or something else?", c.as_str())
            };
            self.next_due = None;
            self.next_at = obs.tic;
            let Some(query) = self.director.ask_next(obs, text) else {
                return log;
            };
            // (put to her here: not forced again as a question left unanswered)
            self.forced_question = self.director.question().map(|q| q.id);
            // (short: it comes often, and carrying on needs none of the lists; a look or a
            // list is among her answers)
            let mut state = format!("## Status\n{}\n", self.director.status(agent, obs));
            if let Some(p) = self.director.pick_line(agent, obs) {
                state.push_str(&format!("\nSuggested: {p}.\n"));
            }
            state.push_str("\nUnsure? doom_look, or doom_query.\n");
            self.force_as(
                obs.tic,
                &state,
                &query,
                &[ANSWER, "doom_go", "doom_exit", "doom_look", "doom_query"],
                "low",
                self.next_silent,
            );
            log.push(format!("neuro: asked what next ({due}): {query}"));
        }
        log
    }

    /// In a level: every action but the game's own (only where she may restart the level), and
    /// leaving only once she's seen an exit in this life (as stocking up waits for).
    fn level_actions(&self, agent: &Agent) -> std::collections::BTreeSet<&'static str> {
        let exit = agent.x().exit_seen_this_life();
        ALL_ACTIONS
            .iter()
            .copied()
            .filter(|&a| match a {
                // (a deathmatch: no exit, no goal for the level, no game to start; hunting hers)
                "doom_exit" | "doom_goal" | "doom_game" if self.deathmatch => false,
                "doom_hunt" => self.deathmatch,
                "doom_exit" => exit,
                "doom_game" => self.director.restart_allowed,
                _ => true,
            })
            .collect()
    }

    /// Her actions, `doom_game` as what's offered her has it.
    fn actions(&self) -> Vec<Value> {
        let mut all = self.all_actions();
        without(&mut all, &self.locked);
        all
    }

    /// ...with the settings locked from her still in them.
    fn all_actions(&self) -> Vec<Value> {
        let mut all = actions_timed(&self.director.clocks);
        if self.deathmatch {
            deathmatch_actions(&mut all, &self.director.clocks);
        }
        if let (Some(c), Some(g)) = (
            &self.choices,
            all.iter_mut().find(|a| a["name"] == "doom_game"),
        ) {
            *g = game_action(c);
        }
        all
    }

    fn input_schema(&self, name: &str) -> Option<Value> {
        self.all_actions()
            .into_iter()
            .find(|a| a["name"] == name)
            .and_then(|a| a.get("schema").cloned())
    }

    /// What's hers of the game, as the watch has it now (changed: `doom_game` registered
    /// again with its new schema).
    pub fn set_choices(&mut self, c: &Choices) {
        if self.choices.as_ref() != Some(c) {
            self.choices = Some(c.clone());
            self.menu_dirty = true;
        }
    }

    /// The actions registered with Neuro made `wanted`: those no longer wanted unregistered, the
    /// new ones registered (a change slows her answers a moment: only when where she is changes).
    fn sync_actions(
        &mut self,
        wanted: std::collections::BTreeSet<&'static str>,
        log: &mut Vec<String>,
    ) {
        if !self.connected {
            return;
        }
        let mut wanted = wanted;
        if GOAL_SETTINGS.iter().all(|k| self.locked.contains(k)) {
            wanted.remove("doom_goal");
        }
        let changed = std::mem::take(&mut self.menu_dirty);
        if !changed && self.registered.keys().eq(wanted.iter()) {
            return;
        }
        let descriptors = self.actions();
        let gone: Vec<_> = self
            .registered
            .iter()
            .filter(|(name, old)| {
                !wanted.contains(*name)
                    || descriptors.iter().find(|a| a["name"] == **name) != Some(*old)
            })
            .map(|(&name, _)| name)
            .collect();
        for n in &gone {
            self.registered.remove(n);
        }
        let mut new = Vec::new();
        for descriptor in descriptors {
            if let Some(name) = descriptor["name"]
                .as_str()
                .and_then(|n| wanted.get(n))
                .copied()
                && !self.registered.contains_key(name)
            {
                self.registered.insert(name, descriptor.clone());
                new.push(descriptor);
            }
        }
        if !gone.is_empty() {
            self.link
                .send("actions/unregister", Some(json!({ "action_names": gone })));
            log.push(format!("neuro: unregistered {}", gone.join(", ")));
        }
        if !new.is_empty() {
            let names: Vec<&str> = new.iter().filter_map(|a| a["name"].as_str()).collect();
            log.push(format!("neuro: registered {}", names.join(", ")));
            self.link
                .send("actions/register", Some(json!({ "actions": new })));
        }
    }

    /// A decision forced, of those of `names` registered now.
    /// (One at a time: the callers look at `forced.out()` first.)
    fn force(&mut self, tic: i64, state: &str, query: &str, names: &[&str], priority: &str) {
        self.force_as(tic, state, query, names, priority, false);
    }

    /// ...`silent`: picked without a word aloud.
    fn force_as(
        &mut self,
        tic: i64,
        state: &str,
        query: &str,
        names: &[&str],
        priority: &str,
        silent: bool,
    ) {
        let names: Vec<&'static str> = self
            .registered
            .keys()
            .copied()
            .filter(|n| names.contains(n))
            .collect();
        if !names.is_empty() {
            self.link.force(state, query, &names, priority, silent);
            self.forced.sent(tic, names);
        }
    }

    /// What's happened since last told: one message, not silent if any of it's notable (and
    /// the moments a minute not over).
    /// (`asked_quietly`: a question among it is being forced this tic, and isn't told aloud too.)
    fn tell_news(&mut self, tic: i64, asked_quietly: bool, log: &mut Vec<String>) {
        let news: Vec<_> = self.director.reports[self.shown..].to_vec();
        self.shown = self.director.reports.len();
        if !news.is_empty() {
            let text: Vec<String> = news.iter().map(|r| r.text.clone()).collect();
            while self.loud.front().is_some_and(|&t| tic - t >= MINUTE) {
                self.loud.pop_front();
            }
            // (a moment over the budget told quietly; one that's urgent, always, and not
            // counted against it: answers to her actions don't crowd out what she should see)
            let urgent = news.iter().any(|r| {
                r.urgent() && !(asked_quietly && r.event == crate::control::directed::Event::Asked)
            });
            let moment = news
                .iter()
                .any(|r| r.event.weight() == crate::control::directed::Weight::Moment);
            let within = moment && self.loud.len() < self.moments;
            if within {
                self.loud.push_back(tic);
            }
            let notable = urgent || within;
            log.extend(
                text.iter()
                    .map(|t| format!("<< {}{t}", if notable { "(!) " } else { "" })),
            );
            self.tell(&text.join("\n"), !notable);
        }
    }

    /// Receive orders for this screen, tell its news, and publish the actions it can answer.
    /// A game waiting to be started can force a decision on wall time (the level clock is idle).
    pub fn off_level(&mut self, tic: i64, screen: &mut OffLevel<'_>) -> Vec<String> {
        self.clock(tic);
        let start = screen.choices.offered();
        let cached_status = !self.last_status.is_empty();
        let choices_changed = self.choices.as_ref() != Some(&screen.choices);
        if choices_changed && screen.has_game() {
            self.set_choices(&screen.choices);
        }
        let mut log = Vec::new();
        let now = std::time::Instant::now();
        let waited = |since: Option<std::time::Instant>, tics: i64| {
            tics > 0
                && since.is_some_and(|t| now.duration_since(t).as_secs_f64() * 35.0 >= tics as f64)
        };
        if !start {
            self.off_since = None;
        } else if self.off_since.is_none() {
            self.off_since = Some(now);
        }
        // (a force sent here and never answered: dropped by the server by now)
        if self.forced.out() && waited(self.off_forced, self.forced.timeout) {
            self.forced.clear();
            self.off_forced = None;
            self.off_since = Some(now);
            log.push("neuro: the force went unanswered: taken as dropped".into());
        }
        self.receive_poll += 1;
        while let Some(i) = self.link.received("off_level", self.receive_poll) {
            match i {
                Incoming::Connected => {
                    log.push("neuro: connected".into());
                    self.connected = true;
                    // (a new connection has nothing registered: what fits now, below)
                    self.registered.clear();
                    self.forced.clear();
                    if !self.briefed {
                        self.brief(tic);
                    }
                }
                Incoming::Hello { character, display } => {
                    log.push(format!("neuro: playing with {display} ({character})"));
                    self.who = format!("{display} ({character})");
                    self.display = display.trim().to_string();
                    self.character = Character::of(&character);
                }
                Incoming::Lost(why) => {
                    self.connected = false;
                    if self.briefed {
                        log.push(format!("neuro: connection lost ({why}); trying again"));
                    }
                    self.forced.clear();
                    self.speaking = None;
                }
                Incoming::Speech { last } => self.speaking = (!last).then_some(tic),
                Incoming::Action { id, name, data } => {
                    let args: Value = data
                        .as_deref()
                        .and_then(|d| serde_json::from_str(d).ok())
                        .unwrap_or(Value::Null);
                    let (ok, msg) = if name == "doom_game" {
                        let (args, notes) =
                            super::repair::repair(args, self.input_schema(&name).as_ref());
                        let (ok, msg) = match GameAct::of_json(&args) {
                            Ok(act) => screen.take(act),
                            Err(e) => (false, e),
                        };
                        (ok, noted(msg, &notes))
                    } else if name == "doom_status" && cached_status {
                        // (her status still stands off a level: asked, given, with why there's
                        // nothing to do)
                        (true, format!("{} Last: {}", screen.idle, self.last_status))
                    } else {
                        (false, screen.idle.to_string())
                    };
                    // (no level's clock to wait by here)
                    self.forced.answered(&name, true, ok, tic);
                    // (whatever she did: waited for afresh)
                    self.off_since = screen.choices.offered().then_some(now);
                    log.push(format!(">> {name} {}", data.as_deref().unwrap_or("")));
                    log.push(format!("<< {}{msg}", if ok { "" } else { "FAILED: " }));
                    self.keep(&name, data.as_deref(), ok, &msg, false);
                    self.answer(&id, ok, &msg);
                }
            }
        }
        if self.connected
            && (tic - self.briefed_at >= BRIEF_EVERY || self.told_chars >= BRIEF_CHARS)
        {
            self.brief(tic);
        }
        let mut wanted = std::collections::BTreeSet::new();
        let game = screen.has_game();
        if game {
            wanted.insert("doom_game");
        }
        if cached_status {
            wanted.insert("doom_status");
        }
        let announce = game
            && self.connected
            && (choices_changed || !self.registered.contains_key("doom_game"));
        self.sync_actions(wanted, &mut log);
        if announce && let Some(offer) = screen.offer() {
            self.director.offer_game(tic, &offer);
        }
        self.tell_news(tic, false, &mut log);
        if screen.choices.offered()
            && self.connected
            && !self.forced.out()
            && waited(self.off_since, self.idle_force)
        {
            self.force(
                tic,
                &screen.choices.offer(),
                "No game's on. Start one?",
                &["doom_game"],
                "medium",
            );
            if self.forced.out() {
                self.off_forced = Some(now);
                log.push("neuro: a game's hers to start: decision forced".into());
            }
        }
        log
    }

    /// Flush a presentation event. Events can also arrive during play (e.g. Ultra Instinct).
    /// The screen polling for input owns the menu.
    pub fn screen_news(&mut self, tic: i64) -> Vec<String> {
        self.clock(tic);
        let mut log = Vec::new();
        self.tell_news(tic, false, &mut log);
        log
    }

    /// A co-op level has ended. No seat receives actions until the next level.
    pub fn between(&mut self, tic: i64) -> Vec<String> {
        let mut log = self.screen_news(tic);
        self.sync_actions(Default::default(), &mut log);
        log
    }

    /// (co-op) Dead a moment, to be born again where she started: what the director's been
    /// told passed on, her actions left as they are (they're hers again in a second or two;
    /// anything she sends meanwhile is answered then).
    pub fn dead(&mut self, tic: i64) -> Vec<String> {
        self.screen_news(tic)
    }

    /// The link dropped and made again (the stream console's): what she's been told, her orders
    /// and names kept; the old link's thread ends as it finds its channels gone.
    pub fn reconnect(&mut self) {
        let at = self.link.trace_at;
        self.link = Link::start(&self.url);
        self.link.trace_at = at;
        self.registered.clear();
        self.connected = false;
        self.forced.clear();
    }

    /// Which of the twins is playing, once the startup's been acknowledged: for what's worth
    /// telling one differently from the other.
    pub fn character(&self) -> &Character {
        &self.character
    }

    /// The name she gave on connecting (the startup's `displayName`; "" none yet).
    pub fn display_name(&self) -> &str {
        &self.display
    }

    /// (Neuro's address, connected, who's playing)
    pub fn link_state(&self) -> (&str, bool, &str) {
        (&self.url, self.connected, &self.who)
    }

    /// Her state and options, for a forced decision (Markdown, no top-level heading).
    fn state(&mut self, agent: &mut Agent, obs: &Observation) -> String {
        self.director.read(agent, |director, agent| {
            let mut s = format!("## Status\n{}\n", director.status(agent, obs));
            let mut marked = false;
            for (topic, title, n) in [
                (Topic::Areas, "Areas", 8),
                (Topic::Exits, "Exits", 3),
                (Topic::Doors, "Doors", 5),
                (Topic::Switches, "Switches", 5),
                (Topic::Items, "Items", 6),
            ] {
                let l = director.listing_with(agent, obs, topic, false, n, false);
                if l.lines.is_empty() && l.hidden == 0 {
                    continue;
                }
                s.push_str(&format!("\n## {title}\n"));
                for e in &l.lines {
                    s.push_str(&format!("- {e}\n"));
                }
                if l.hidden > 0 {
                    s.push_str(&format!("- +{} explored\n", l.hidden));
                }
                marked |= l.lines.iter().any(|e| e.contains("(suggested"));
            }
            // (the bot's pick, if no line above was it)
            if let Some(p) = director.pick_line(agent, obs).filter(|_| !marked) {
                s.push_str(&format!("\nSuggested: {p}.\n"));
            }
            s
        })
    }

    /// A line from whoever's at the stream console, told her as it is, by their name: not
    /// silent, it's for her to hear.
    pub fn say(&mut self, text: &str) {
        let line = format!("{}: {text}", self.director.console_name);
        self.tell(&line, false);
    }

    /// An action of hers given from the stream console (for when she's stuck): checked and
    /// carried out as hers is, the answer back to the console. An order (not a look: a list, an
    /// inspection, her status) she's told of, quietly, by who gave it, with what came of it: her
    /// orders may have changed under her.
    pub fn console_action(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        name: &str,
        data: Option<&str>,
    ) -> (bool, String) {
        self.clock(obs.tic);
        self.director.now.decision = agent.completed().cloned();
        let previous_menu = self.director.travel_menu.take();
        self.console_hand = true;
        let (ok, msg) = self.action(agent, obs, name, data);
        self.console_hand = false;
        self.director.travel_menu = previous_menu;
        self.keep(name, data, ok, &msg, true);
        let n = self.reply.as_ref().map_or(1, |r| r.0 + 1);
        self.reply = Some((n, name.to_string(), ok, msg.clone()));
        if !matches!(
            name,
            "doom_query" | "doom_look" | "doom_status" | "doom_why"
        ) {
            let first = msg.lines().next().unwrap_or("");
            self.tell(
                &format!(
                    "{} did {name} {}: {}{first}",
                    self.director.console_name,
                    data.unwrap_or(""),
                    if ok { "" } else { "failed: " }
                ),
                true,
            );
            self.idle_since = obs.tic;
        }
        (ok, msg)
    }

    /// An action checked, carried out (an order queued), answered: (success, message).
    fn action(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        name: &str,
        data: Option<&str>,
    ) -> (bool, String) {
        let args: Value = match data.map(serde_json::from_str::<Value>) {
            None => Value::Null,
            Some(Ok(v)) => v,
            Some(Err(_)) => return (false, "The action's data wasn't valid JSON.".into()),
        };
        let schema = self.input_schema(name);
        // A lock hides a field from registration. Keep it during repair so a submitted
        // edit can be refused by name without losing its unlocked siblings.
        let (mut args, mut notes) = if matches!(
            DirectedAction::named(name),
            Some(DirectedAction::Policy | DirectedAction::Goal)
        ) {
            let (args, notes) = super::repair::repair_settings(args, schema.as_ref());
            if !args.is_null() && !args.is_object() {
                return (
                    false,
                    "Give settings as an object, or no arguments to read them.".into(),
                );
            }
            (args, notes)
        } else {
            super::repair::repair(args, schema.as_ref())
        };
        if name == DirectedAction::Go.name() {
            self.repair_go_ref(agent, obs, &mut args, &mut notes);
        }
        let (ok, msg) = self.act(agent, obs, name, &args);
        (ok, noted(msg, &notes))
    }

    /// An action, its data mended, carried out: (success, message).
    fn act(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        name: &str,
        args: &Value,
    ) -> (bool, String) {
        let arg = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
        };
        let directed = DirectedAction::named(name);
        if self.paused
            && !directed.map_or_else(
                || PAUSED.contains(&name),
                DirectedAction::available_while_paused,
            )
        {
            return (
                false,
                "The game's paused by the stream: wait for it to go on.".into(),
            );
        }
        if let Some(action) = directed {
            return self.directed_action(action, agent, obs, args);
        }
        match name {
            "doom_look" => (true, self.director.look(agent, obs).join("\n")),
            "doom_exit" => {
                if self.director.list(agent, obs, Topic::Exits).is_empty() {
                    // (not a failure to retry: nothing to do about it but explore)
                    (true, "No exit known yet.".into())
                } else if let Some(q) = self.director.ask_leave(agent, obs) {
                    // (a question, not a failure: Neuro would send it again as it was)
                    (true, q)
                } else {
                    self.director.order(Order::Exit);
                    (true, "Going to the exit.".into())
                }
            }
            "doom_status" => (true, self.director.status(agent, obs)),
            "doom_hunt" if self.deathmatch => match arg("do") {
                Some("hunt") => {
                    self.director.order(Order::Hunt(false));
                    (true, "Hunting your rivals.".into())
                }
                Some("gear") => {
                    self.director.order(Order::Hunt(true));
                    (true, "Gearing up.".into())
                }
                _ => (false, "do: hunt or gear.".into()),
            },
            // (not one of hers any more: the stream console's "Why" button asks it)
            "doom_why" => (true, self.director.why(agent, obs)),
            "doom_game" => match crate::control::game::GameAct::of_json(args) {
                Ok(crate::control::game::GameAct::Restart) => {
                    match self.director.ask_restart(obs.tic) {
                        Ok(said) => (true, said),
                        Err(why) => (false, why),
                    }
                }
                Ok(_) => (
                    false,
                    "You're in a level: a new game, or the next level, when it's over.".into(),
                ),
                Err(why) => (false, why),
            },
            _ => (false, format!("No action \"{name}\".")),
        }
    }
}

/// `doom_game` as `c` has it: only the moves hers, the levels (by name, up to a dozen), skills
/// and play on offer, in its schema and its description.
fn game_action(c: &Choices) -> Value {
    let skill_names: Vec<String> = c
        .skills
        .iter()
        .map(|&k| format!("{k} ({})", crate::control::directed::skill_name(k)))
        .collect();
    let plays: Vec<&str> = [("single", c.single), ("continuous", c.continuous)]
        .into_iter()
        .filter_map(|(p, on)| on.then_some(p))
        .collect();
    let mut moves: Vec<&str> = Vec::new();
    let mut said: Vec<String> = Vec::new();
    if c.offered() {
        moves.push("start");
        let play = match (c.single, c.continuous) {
            (true, true) => "play single level or continuous",
            (true, false) => "play single level",
            _ => "play continuous (on through the episode)",
        };
        let map = if c.maps.len() == 1 {
            format!("map {}", c.maps[0])
        } else {
            "map".to_string()
        };
        said.push(format!(
            "start: a game, when you're offered one ({map}; skill {}; {play}).",
            skill_names.join(" or ")
        ));
    }
    if c.next {
        moves.push("next");
        said.push("next: on to the next level from the tally screen.".into());
    }
    if c.restart {
        moves.push("restart");
        said.push("restart: this level from its start, after a while with nothing new.".into());
    }
    if moves.is_empty() {
        moves = vec!["start", "next", "restart"];
    }
    let map = if (1..=12).contains(&c.maps.len()) {
        json!({ "type": "string", "enum": c.maps })
    } else {
        json!({ "type": "string" })
    };
    let skill = if c.skills.is_empty() {
        json!({ "type": "integer", "enum": [1, 2, 3, 4] })
    } else {
        json!({ "type": "integer", "enum": c.skills })
    };
    let play = if plays.is_empty() {
        json!({ "type": "string", "enum": ["single", "continuous"] })
    } else {
        json!({ "type": "string", "enum": plays })
    };
    let description = format!("The game itself, when it's yours. {}", said.join(" "));
    let mut properties = json!({ "do": { "type": "string", "enum": moves } });
    if moves != ["next"] {
        properties["map"] = map;
        properties["skill"] = skill;
        properties["play"] = play;
    }
    json!({
        "name": "doom_game",
        "description": description.trim_end(),
        "schema": {
            "type": "object",
            "properties": properties,
            "required": ["do"],
        },
    })
}

/// A result's message with what was mended in her data, so she gives it right next time.
fn noted(msg: String, notes: &[String]) -> String {
    if notes.is_empty() {
        msg
    } else {
        format!("{msg} ({})", notes.join(", "))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn menu_refresh_replaces_a_changed_query_and_leaves_the_rest_registered() {
        let (link, wire) = super::Link::test_wire();
        let mut session = super::Session::with_link("", &Default::default(), link);
        session.connected = true;
        let wanted = || ["doom_query", "doom_go"].into_iter().collect();
        session.sync_actions(wanted(), &mut Vec::new());
        let initial = wire.try_recv().unwrap();
        let query = initial["data"]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == "doom_query")
            .unwrap()
            .clone();
        session.registered.get_mut("doom_query").unwrap()["description"] = "old wording".into();
        session.menu_dirty = true;
        session.sync_actions(wanted(), &mut Vec::new());
        let remove = wire.try_recv().unwrap();
        assert_eq!(remove["command"], "actions/unregister");
        assert_eq!(
            remove["data"]["action_names"],
            serde_json::json!(["doom_query"])
        );
        let register = wire.try_recv().unwrap();
        assert_eq!(register["command"], "actions/register");
        assert_eq!(register["data"]["actions"], serde_json::json!([query]));
        session.menu_dirty = true;
        session.sync_actions(wanted(), &mut Vec::new());
        assert!(wire.try_recv().is_err());
    }

    /// Locked fields disappear. A fully locked policy is readable and a fully locked goal is hidden.
    #[test]
    fn locked_settings_out_of_her_actions() {
        let set = |l: &[&'static str]| l.iter().copied().collect();
        let mut all = super::actions();
        super::without(&mut all, &set(&["instinct", "stance", "finish"]));
        let p = all.iter().find(|a| a["name"] == "doom_policy").unwrap();
        assert!(
            !p.to_string().contains("instinct") && !p.to_string().contains("stance"),
            "{p}"
        );
        assert!(p["schema"]["properties"]["explore"].is_object());
        // (and what each does isn't in the description at all: it's what an empty call answers)
        assert!(p["description"].as_str().unwrap().len() < 160);
        let g = all.iter().find(|a| a["name"] == "doom_goal").unwrap();
        assert!(!g.to_string().contains("finish"), "{g}");
        assert!(g["schema"]["properties"]["prefer"].is_object());
        // Applying deathmatch overrides to a filtered menu keeps its goal locks.
        let goal = g.clone();
        super::deathmatch_actions(&mut all, &Default::default());
        assert_eq!(all.iter().find(|a| a["name"] == "doom_goal"), Some(&goal));
        let mut all = super::actions();
        super::without(&mut all, &set(super::LOCKABLE));
        let p = all.iter().find(|a| a["name"] == "doom_policy").unwrap();
        assert_eq!(p["schema"]["properties"], serde_json::json!({}));
        assert_eq!(p["schema"]["additionalProperties"], false);
        assert!(!all.iter().any(|a| a["name"] == "doom_goal"));
        assert!(all.iter().any(|a| a["name"] == "doom_go"));
    }

    /// One force at a time: out till it's answered for sure, a while after another of its own
    /// actions is accepted, or it's timed out.
    #[test]
    fn one_force_at_a_time() {
        let mut f = super::Forcing::new(30 * 35, 5 * 35);
        assert!(!f.out());
        f.sent(100, vec!["doom_answer", "doom_go"]);
        // (something else of hers meanwhile: still out)
        f.answered("doom_status", false, true, 110);
        assert!(f.out());
        // (one of its own, refused: the server asks again, still out, the wait afresh)
        f.answered("doom_go", false, false, 120);
        assert!(f.out());
        assert!(!f.expire(100 + 30 * 35));
        // (one of its own accepted, maybe of her own accord: out a while yet, then not)
        f.answered("doom_go", false, true, 130);
        f.answered("doom_go", false, true, 200);
        assert!(!f.expire(130 + 5 * 35 - 1) && f.out());
        assert!(!f.expire(130 + 5 * 35) && !f.out());
        // (the question forced answered: over at once)
        f.sent(400, vec!["doom_answer", "doom_go"]);
        f.answered("doom_answer", true, true, 410);
        assert!(!f.out());
        // (never answered: dropped after the timeout, said once)
        f.sent(500, vec!["doom_answer"]);
        assert!(!f.expire(500 + 30 * 35 - 1));
        assert!(f.expire(500 + 30 * 35));
        assert!(!f.out() && !f.expire(500 + 31 * 35));
        assert!(super::answer_action::names_question(
            Some(r#"{"id":"q4"}"#),
            4
        ));
        assert!(super::answer_action::names_question(Some(r#"{"id":4}"#), 4));
        assert!(!super::answer_action::names_question(
            Some(r#"{"id":"q04"}"#),
            4
        ));
    }

    /// Every action named for registering is one `actions` has, and every one it has is named.
    #[test]
    fn all_actions_named() {
        let named: std::collections::BTreeSet<&str> = super::ALL_ACTIONS.iter().copied().collect();
        // (a deathmatch's actions are all of them: the others' with doom_hunt beside)
        let mut all = super::actions();
        super::deathmatch_actions(&mut all, &crate::tactical::tuning::Directed::default());
        let had: Vec<String> = all
            .iter()
            .filter_map(|a| a["name"].as_str().map(str::to_string))
            .collect();
        assert_eq!(had.len(), named.len());
        assert!(had.iter().all(|n| named.contains(n.as_str())));
    }

    #[test]
    fn game_action_as_offered() {
        use crate::control::game::Choices;
        use serde_json::json;
        // (two levels, two skills, one level at a time, no restarting)
        let c = Choices {
            maps: vec!["E1M1".into(), "E1M2".into()],
            skills: vec![3, 4],
            single: true,
            continuous: false,
            start: true,
            next: true,
            restart: false,
        };
        let g = super::game_action(&c);
        let p = &g["schema"]["properties"];
        assert_eq!(p["do"]["enum"], json!(["start", "next"]));
        assert_eq!(p["map"]["enum"], json!(["E1M1", "E1M2"]));
        assert_eq!(p["skill"]["enum"], json!([3, 4]));
        assert_eq!(p["play"]["enum"], json!(["single"]));
        let d = g["description"].as_str().unwrap_or("");
        assert!(
            d.contains("skill 3 (Hurt me plenty) or 4 (Ultra-Violence)"),
            "{d}"
        );
        assert!(!d.contains("restart"), "{d}");
        // (a whole IWAD's levels: named in the offer, not listed in the schema)
        let all = Choices {
            maps: (1..=32).map(|n| format!("MAP{n:02}")).collect(),
            ..c
        };
        assert!(super::game_action(&all)["schema"]["properties"]["map"]
            .get("enum")
            .is_none());
    }
}
