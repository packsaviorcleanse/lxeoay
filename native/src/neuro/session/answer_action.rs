// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Answering an open question and recognizing the reply to the SDK force that offered it.
use super::{directed_actions::word, json, Agent, Observation, Session, Value};
use crate::control::directed::question_id_text;

pub(super) const ANSWER: &str = "doom_answer";
const ID: &str = "id";
const CHOICE: &str = "choice";

pub(super) fn descriptor() -> Value {
    json!({
        "name": ANSWER,
        "description": "Answer a question ([ask q3] ...): id, and choice by its letter.",
        "schema": {"type":"object", "properties":{(ID):{"type":"string"}, (CHOICE):{"type":"string"}}, "required":[ID, CHOICE]}
    })
}

/// The force is matched before schema repair. An alias can answer a question but
/// still waits for the settle timeout, as does a zero-padded ID.
pub(super) fn names_question(data: Option<&str>, question: u32) -> bool {
    let Some(args) = data.and_then(|raw| serde_json::from_str::<Value>(raw).ok()) else {
        return false;
    };
    let id = &args[ID];
    id.as_u64() == Some(u64::from(question))
        || id
            .as_str()
            .is_some_and(|text| question_id_text(text) == question.to_string())
}

impl Session {
    pub(super) fn answer_question(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        args: &Value,
    ) -> (bool, String) {
        let (Some(id), Some(choice)) = (word(args, ID), word(args, CHOICE)) else {
            return (false, "Give id and choice.".into());
        };
        match self.director.answer(agent, obs, id, choice) {
            Ok(said) => (true, said),
            Err(why) => (false, why),
        }
    }
}
