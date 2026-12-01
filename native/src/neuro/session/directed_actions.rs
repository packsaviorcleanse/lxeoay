// 📡 Trading signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Directed action contracts for the SDK and console. Registration and
//! repair use the same descriptor. Execution consumes its fields in director order.

use super::{json, Agent, Directed, Observation, Session, Value};
use crate::control::directed::{policy_help_for, Setting, SettingChange};
use crate::tactical::styles::FIGHT_STYLES;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DirectedAction {
    Policy,
    Fight,
    Goal,
    Go,
    Query,
    Answer,
}

impl DirectedAction {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Answer => super::ANSWER,
            Self::Query => "doom_query",
            Self::Goal => "doom_goal",
            Self::Go => super::TravelAction::Go.name(),
            Self::Policy => "doom_policy",
            Self::Fight => "doom_fight",
        }
    }
    pub fn named(name: &str) -> Option<Self> {
        [
            Self::Policy,
            Self::Fight,
            Self::Goal,
            Self::Go,
            Self::Query,
            Self::Answer,
        ]
        .into_iter()
        .find(|a| a.name() == name)
    }
    /// Questions, queries and unlocked settings remain available while the game is paused.
    pub const fn available_while_paused(self) -> bool {
        matches!(self, Self::Policy | Self::Goal | Self::Query | Self::Answer)
    }
    pub fn descriptor(self, dm: bool, clocks: &Directed) -> Value {
        let (description,fields) = match self {
            Self::Answer => return super::answer_action::descriptor(),
            Self::Goal => return super::objective_actions::goal_descriptor(),
            Self::Query => return super::objective_actions::query_descriptor(),
            Self::Go => return super::objective_actions::go_descriptor(),
            Self::Policy => ("Your settings, kept till you change them. Give any to change them; none to hear them all and what each does.".to_owned(),Setting::for_mode(dm)
                .iter()
                .map(|s| {
                    (
                        s.name().to_owned(),
                        json!({"type":"string", "enum":s.values()}),
                    )
                })
                .collect()),
            Self::Fight => {
                let description = {
                let (tactic, stance) = (clocks.tactic, clocks.stance);
                let target = if dm { "a rival in sight (rival) or a monster, to shoot first" }
                    else { "a monster id or kind to shoot first" };
                let how = if dm { "how you fight" } else { "how hard you fight" };
                format!("Your say in the fight, for a while; give any together. target: {target} ({tactic:.0}s; none ends it). weapon: a gun you hold, used while it has a shot ({tactic:.0}s; auto ends it). fire: hold against enemies, or free ({tactic:.0}s). You can still shoot switches and blocking barrels. override_stance: {how}, over your policy's ({stance:.0}s). retreat: fall back to cover now. cancel: drop all of these. seconds: a different length. None given: what's holding now.")
};
                (description,FightField::ALL
                .iter()
                .map(|f| (f.name().to_owned(), f.schema(dm)))
                .collect())
            }
        };
        json!({"name":self.name(),"description":description,"schema":{"type":"object","properties":Value::Object(fields),"required":[]}})
    }
}

#[derive(Clone, Copy)]
enum FightField {
    Cancel,
    Target,
    Weapon,
    Fire,
    Stance,
    Retreat,
    Seconds,
}

impl FightField {
    const ALL: [Self; 7] = [
        Self::Cancel,
        Self::Target,
        Self::Weapon,
        Self::Fire,
        Self::Stance,
        Self::Retreat,
        Self::Seconds,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::Cancel => "cancel",
            Self::Target => "target",
            Self::Weapon => "weapon",
            Self::Fire => "fire",
            Self::Stance => "override_stance",
            Self::Retreat => "retreat",
            Self::Seconds => "seconds",
        }
    }
    fn stances(dm: bool) -> &'static [&'static str] {
        if dm {
            &FIGHT_STYLES
        } else {
            &["bold", "careful", "avoid", "steady"]
        }
    }
    fn schema(self, dm: bool) -> Value {
        match self {
            Self::Cancel | Self::Retreat => json!({"type":"boolean"}),
            Self::Seconds => json!({"type":"integer"}),
            Self::Stance => json!({"type":"string","enum":Self::stances(dm)}),
            Self::Fire => json!({"type":"string","enum":["hold","free"]}),
            Self::Target | Self::Weapon => json!({"type":"string"}),
        }
    }
}

pub(super) fn word<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn retry_refused_fields<'a>(fields: impl Iterator<Item = &'a str>) -> String {
    let fields = fields.collect::<Vec<_>>().join(", ");
    format!("If you retry, send only the refused fields ({fields}).")
}

/// Per-field results, in the same order the director handled them.
#[derive(Default)]
pub(super) struct SettingReply {
    applied: Vec<String>,
    pending: Vec<String>,
    refused: Vec<(String, String)>,
}

impl SettingReply {
    pub(super) fn finish(self, all_applied: Option<String>) -> (bool, String) {
        if self.pending.is_empty() && self.refused.is_empty() {
            return (true, all_applied.unwrap_or_else(|| self.applied.join(" ")));
        }
        let ok = !self.applied.is_empty() || !self.pending.is_empty();
        let mut lines = self.applied;
        lines.extend(self.pending);
        lines.extend(self.refused.iter().map(|(_, reason)| reason.clone()));
        if ok && !self.refused.is_empty() {
            lines.push(retry_refused_fields(
                self.refused.iter().map(|(key, _)| key.as_str()),
            ));
        }
        (ok, lines.join(" "))
    }
}

impl Session {
    /// An omitted field is a query. A supplied field always gets an outcome.
    pub(super) fn change_fields(
        &mut self,
        args: &Value,
        fields: impl Iterator<Item = &'static str>,
        mut set: impl FnMut(&mut Self, &'static str, &str) -> Result<SettingChange, String>,
    ) -> Option<SettingReply> {
        let given = args.as_object().filter(|o| !o.is_empty())?;
        let mut reply = SettingReply::default();
        let mut remaining: std::collections::BTreeSet<_> =
            given.keys().map(String::as_str).collect();
        for field in fields.filter(|key| remaining.remove(key)) {
            let result = if !self.hers(field) {
                Err(format!("{field}: not yours to change."))
            } else if let Some(value) = word(args, field) {
                set(self, field, value)
            } else {
                Err(format!("{field}: give a value by name."))
            };
            match result {
                Ok(SettingChange::Applied(line)) => reply.applied.push(line),
                Ok(SettingChange::Pending(question)) => {
                    reply.pending.push(format!(
                        "Awaiting your confirmation for {field} {}. {question}",
                        given[field].as_str().unwrap_or_default()
                    ));
                }
                Err(reason) => reply.refused.push((field.to_owned(), reason)),
            }
        }
        for key in remaining {
            reply.refused.push((
                key.to_owned(),
                format!("{key}: unknown field for this action."),
            ));
        }
        Some(reply)
    }

    pub(super) fn directed_action(
        &mut self,
        action: DirectedAction,
        agent: &mut Agent,
        obs: &Observation,
        args: &Value,
    ) -> (bool, String) {
        match action {
            DirectedAction::Answer => self.answer_question(agent, obs, args),
            DirectedAction::Go => self.go_to(agent, obs, args),
            DirectedAction::Query => self.query_known(agent, obs, args),
            DirectedAction::Goal => self.change_goal(agent, obs, args),
            DirectedAction::Policy => self.change_policy(obs, args),
            DirectedAction::Fight => self.call_fight(agent, obs, args),
        }
    }

    fn change_policy(&mut self, obs: &Observation, args: &Value) -> (bool, String) {
        let instinct_name = Setting::Instinct.name();
        let settings = Setting::for_mode(self.deathmatch);
        let changes = self.change_fields(
            args,
            settings.iter().copied().map(Setting::name),
            |session, field, value| {
                if field == instinct_name {
                    match value {
                        "on" => session.set_instinct(true),
                        "off" => session.set_instinct(false),
                        _ => return Err("instinct: on or off.".into()),
                    }
                } else if let pending @ SettingChange::Pending(_) =
                    session.director.request_policy(obs, field, value)?
                {
                    return Ok(pending);
                }
                Ok(SettingChange::Applied(format!("Set {field} {value}.")))
            },
        );
        let idle = if self.director.idle_auto.is_some() {
            "carry on by instinct when an action's done"
        } else {
            "wait for the next action (instinct off)"
        };
        let now = format!("Your policy: {}. You {idle}.", self.director.policy.line());
        if let Some(reply) = changes {
            return reply.finish(Some(now));
        }
        let mut help: Vec<_> = settings
            .iter()
            .filter(|s| **s != Setting::Instinct && self.hers(s.name()))
            .map(|s| policy_help_for(s.name()))
            .collect();
        // The stream console has always included instinct in its help, including in deathmatch.
        if self.hers(instinct_name) {
            help.push(INSTINCT_HELP);
        }
        if help.is_empty() {
            return (true, format!("{now} The stream controls your settings."));
        }
        (true, format!("{now}\n{}", help.join(" ")))
    }

    fn call_fight(&mut self, agent: &mut Agent, obs: &Observation, args: &Value) -> (bool, String) {
        use FightField::*;
        let seconds = args.get(Seconds.name()).and_then(Value::as_f64);
        let flag = |f: FightField| args.get(f.name()).and_then(Value::as_bool).unwrap_or(false);
        let fire = match word(args, Fire.name()) {
            Some("hold") => Some("hold_fire"),
            Some("free") => Some("fire"),
            Some(_) => {
                return (
                    false,
                    "Nothing applied. Choose hold or free for fire and resend your request.".into(),
                )
            }
            None => None,
        };
        let stance = word(args, Stance.name());
        let stances = FightField::stances(self.deathmatch);
        if stance.is_some_and(|s| !stances.contains(&s)) {
            return (
                false,
                format!(
                    "Nothing applied. Choose {} for override_stance and resend your request.",
                    stances.join(", ")
                ),
            );
        }
        let steps = [
            flag(Cancel).then_some((Cancel, "auto", None)),
            word(args, Target.name()).map(|t| (Target, "target", Some(t))),
            word(args, Weapon.name()).map(|w| (Weapon, "weapon", Some(w))),
            fire.map(|f| (Fire, f, None)),
            stance.map(|s| (Stance, s, None)),
            flag(Retreat).then_some((Retreat, "retreat", None)),
        ];
        let mut applied = Vec::new();
        let mut refused = Vec::new();
        for (field, what, subject) in steps.into_iter().flatten() {
            match self.director.fight(agent, obs, what, subject, seconds) {
                Ok(line) => applied.push(line),
                Err(reason) => refused.push((field, reason)),
            }
        }
        if refused.is_empty() {
            return if applied.is_empty() {
                (
                    true,
                    format!(
                        "Holding now: {}.",
                        self.director.calls(agent, obs.tic).join("; ")
                    ),
                )
            } else {
                (true, applied.join(" "))
            };
        }
        let reasons = refused
            .iter()
            .map(|(_, reason)| reason.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if applied.is_empty() {
            return (false, reasons);
        }
        // A failed SDK response can prompt a replay of every field, renewing timers
        // and repeating one-shot orders. Only the refused fields still need a decision.
        let retry = retry_refused_fields(refused.iter().map(|(field, _)| field.name()));
        let duration = if seconds.is_some()
            && refused
                .iter()
                .any(|(f, _)| matches!(f, Target | Weapon | Stance))
        {
            " You can include seconds for the duration."
        } else {
            ""
        };
        (
            true,
            format!("{} {reasons} {retry}{duration}", applied.join(" ")),
        )
    }
}

const INSTINCT_HELP: &str = "instinct: on (an action done, you carry on by yourself and are asked what next), off (you stand and wait).";
