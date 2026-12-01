// free signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! A seat's standing tuning and the two independently timed changes to it.

use super::{Player, Rc, Tuning};
use serde_json::Value;

pub(super) struct StanceRequest {
    name: String,
    until: i64,
    overlay: Value,
    tune: Rc<Tuning>,
}

impl StanceRequest {
    pub(super) fn new(
        name: &str,
        until: i64,
        overlay: &Value,
        base: &Tuning,
    ) -> Result<Self, String> {
        Ok(Self {
            name: name.into(),
            until,
            overlay: overlay.clone(),
            tune: Rc::new(base.with(overlay)?),
        })
    }
}

pub(super) struct Stances {
    standing: &'static str,
    pub(super) base: Rc<Tuning>,
    director: Option<StanceRequest>,
    pub(super) advisor: Option<StanceRequest>,
}

impl Stances {
    pub(super) fn new(base: Rc<Tuning>) -> Self {
        Self {
            standing: "run tuning",
            base,
            director: None,
            advisor: None,
        }
    }

    // The same choice supplies the numbers to both decision trees and the name to Neuro.
    fn active(&self, tic: i64) -> Option<(&StanceRequest, &'static str)> {
        self.director
            .as_ref()
            .filter(|s| tic < s.until)
            .map(|s| (s, "director"))
            .or_else(|| {
                self.advisor
                    .as_ref()
                    .filter(|s| tic < s.until)
                    .map(|s| (s, "advisor"))
            })
    }

    fn rebase(&mut self, name: &'static str, base: Rc<Tuning>) -> Result<(), String> {
        let reapply = |s: &StanceRequest| base.with(&s.overlay).map(Rc::new);
        let director = self.director.as_ref().map(reapply).transpose()?;
        let advisor = self.advisor.as_ref().map(reapply).transpose()?;
        if let Some((s, tune)) = self.director.as_mut().zip(director) {
            s.tune = tune;
        }
        if let Some((s, tune)) = self.advisor.as_mut().zip(advisor) {
            s.tune = tune;
        }
        self.standing = name;
        self.base = base;
        Ok(())
    }
}

impl Player {
    pub(crate) fn stance_words(&self, tic: i64, countdown: bool) -> String {
        match self.stances.active(tic) {
            Some((s, source)) => {
                let seconds = if countdown && s.until != i64::MAX {
                    format!(", {} s", (s.until - tic + 34) / 35)
                } else {
                    String::new()
                };
                format!("{} ({source}{seconds})", s.name)
            }
            None => self.stances.standing.into(),
        }
    }

    pub(super) fn use_stance(&mut self, tic: i64) {
        let tune = self
            .stances
            .active(tic)
            .map_or(&self.stances.base, |(s, _)| &s.tune);
        self.fight.combat.tune = Rc::clone(tune);
        self.fight.tune = Rc::clone(tune);
    }

    /// Retire each request on its exclusive deadline. The director announces the end of its order.
    pub(crate) fn expire_stances(&mut self, tic: i64) -> Option<String> {
        let directed = self.stances.director.take_if(|s| tic >= s.until);
        let advised = self.stances.advisor.take_if(|s| tic >= s.until);
        if directed.is_some() || advised.is_some() {
            self.use_stance(tic);
        }
        directed.map(|s| s.name)
    }

    pub(crate) fn has_directed_stance(&self, tic: i64) -> bool {
        self.stances
            .director
            .as_ref()
            .is_some_and(|s| tic < s.until)
    }

    pub(crate) fn set_standing_policy(
        &mut self,
        name: &'static str,
        over: &Value,
        tic: i64,
    ) -> Result<(), String> {
        self.stances
            .rebase(name, Rc::new(self.run_tune.with(over)?))?;
        self.use_stance(tic);
        Ok(())
    }

    pub fn set_policy(&mut self, over: &Value) -> Result<(), String> {
        self.set_standing_policy("custom policy", over, self.fight.combat.now.tic)
    }

    pub fn set_tuning(&mut self, tune: Rc<Tuning>) {
        self.run_tune = Rc::clone(&tune);
        self.stances = Stances::new(tune);
        self.use_stance(self.fight.combat.now.tic);
    }

    pub(crate) fn direct_stance(
        &mut self,
        name: &str,
        over: &Value,
        tic: i64,
        until: i64,
    ) -> Result<(), String> {
        self.stances.director = Some(StanceRequest::new(name, until, over, &self.stances.base)?);
        self.use_stance(tic);
        Ok(())
    }

    pub fn take_stance(&mut self, name: &str, over: &Value) -> Result<(), String> {
        self.direct_stance(name, over, self.fight.combat.now.tic, i64::MAX)
    }

    pub(crate) fn clear_directed_stance(&mut self, tic: i64) {
        if self.stances.director.take().is_some() {
            self.use_stance(tic);
        }
    }

    pub fn steady(&mut self) {
        self.clear_directed_stance(self.fight.combat.now.tic);
    }
}
