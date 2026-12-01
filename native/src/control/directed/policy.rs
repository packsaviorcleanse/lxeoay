// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Her standing settings (`doom_policy`; the SDK plan's stage 7, `docs/design/policy-survey.md`): how
//! she fights (`stance`), what ammo she keeps for bosses (`save`), how readily she takes a
//! floor that hurts (`risk`), when the big powerups are taken (`powerups`). Each is numbers over
//! the run's own tuning, applied as her standing numbers; a stance taken for a while with
//! `doom_fight` goes on top of them, and ends with any change here.

use serde_json::{json, Map, Value};

/// How she fights, as numbers over the tuning (None: not a stance).
pub fn stance_tuning(name: &str) -> Option<Value> {
    Some(match name {
        // (careful is the default since 2026-11-11: its numbers are the tuning's
        // own, given all the same, so that over another standing stance, for a while, it's
        // careful; steady the old middle)
        "careful" => json!({ "engage": { "stand_threat": 9.0, "low_health": 50.0 },
            "retreat": { "health": 55.0 }, "guns": { "outmatched": 20.0 },
            "steer": { "near_by_gun": false } }),
        "steady" => json!({ "engage": { "stand_threat": 6.0, "low_health": 35.0 },
            "retreat": { "health": 40.0 }, "guns": { "outmatched": 30.0 },
            "steer": { "near_by_gun": false } }),
        "bold" => json!({ "engage": { "stand_threat": 3.0, "low_health": 25.0 },
            "retreat": { "health": 30.0 }, "guns": { "outmatched": 45.0 },
            "steer": { "near_by_gun": false } }),
        // (avoid keeps each gun's own nearest too, backing away from what walks at her: the
        // others stand their ground at a monster's reach)
        "avoid" => json!({ "engage": { "stand_threat": 9.0, "low_health": 50.0,
            "keep_clear": 1536.0, "leave_be": 8.0 }, "retreat": { "health": 55.0 },
            "guns": { "outmatched": 20.0 }, "errands": { "danger_near": 1024.0 },
            "steer": { "near_by_gun": true } }),
        // (everything fought, head on, never fallen back from: dodging stays, a reflex)
        "yolo" => json!({ "engage": { "stand_threat": 0.0, "low_health": 0.0,
            "leave_be": 1000.0 }, "retreat": { "health": 0.0 },
            "guns": { "outmatched": 1000.0 }, "steer": { "near_by_gun": false } }),
        _ => return None,
    })
}

/// Her settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub stance: &'static str,
    /// the guns kept for bosses: "cells" (the plasma rifle and the BFG), "none"
    pub save: &'static str,
    /// floors that hurt: "careful", "normal", "bold"
    pub risk: &'static str,
    /// soulspheres, megaspheres, invulnerability: "need" (when they'd add enough, or a fight
    /// needs it), "now" (as they come)
    pub powerups: &'static str,
    /// exploring on instinct, and her explore orders: "normal" (new ground first, going back
    /// over what's done after), "methodical" (everything as it comes), "speedy" (new ground only)
    pub explore: &'static str,
    /// a deathmatch: how she fights her rivals and how she hunts them (`tactical::styles`), in
    /// place of the stance; saving for bosses and exploring aren't hers there
    pub deathmatch: bool,
    pub fight: &'static str,
    pub hunt: &'static str,
}

impl Default for Policy {
    fn default() -> Policy {
        Policy {
            stance: "careful",
            save: "cells",
            risk: "normal",
            powerups: "need",
            explore: "normal",
            deathmatch: false,
            fight: "steady",
            hunt: "steady",
        }
    }
}

/// A standing setting, in the order compound commands apply it. Instinct belongs to
/// the director's idle timer. The other settings compile to the player's tuning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Stance,
    Save,
    Risk,
    Powerups,
    Explore,
    Instinct,
    Fight,
    Hunt,
}
impl Setting {
    pub const ALL: [Self; 8] = [
        Self::Stance,
        Self::Save,
        Self::Risk,
        Self::Powerups,
        Self::Explore,
        Self::Instinct,
        Self::Fight,
        Self::Hunt,
    ];
    pub fn for_mode(deathmatch: bool) -> &'static [Self] {
        if deathmatch {
            &[Self::Fight, Self::Hunt, Self::Risk, Self::Powerups]
        } else {
            &[
                Self::Stance,
                Self::Save,
                Self::Risk,
                Self::Powerups,
                Self::Explore,
                Self::Instinct,
            ]
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stance => "stance",
            Self::Save => "save",
            Self::Risk => "risk",
            Self::Powerups => "powerups",
            Self::Explore => "explore",
            Self::Instinct => "instinct",
            Self::Fight => "fight",
            Self::Hunt => "hunt",
        }
    }
    pub fn values(self) -> &'static [&'static str] {
        match self {
            Self::Stance => &["careful", "steady", "bold", "avoid", "yolo"],
            Self::Save => &["cells", "none"],
            Self::Risk => &["careful", "normal", "bold"],
            Self::Powerups => &["need", "now"],
            Self::Explore => &["normal", "methodical", "speedy"],
            Self::Instinct => &["on", "off"],
            Self::Fight => &crate::tactical::styles::FIGHT_STYLES,
            Self::Hunt => &crate::tactical::styles::HUNT_STYLES,
        }
    }
}

/// Values accepted by the script director; instinct has its own SDK handler.
pub fn value(setting: &str, v: &str) -> Option<&'static str> {
    let setting = Setting::ALL
        .into_iter()
        .find(|s| *s != Setting::Instinct && s.name() == setting)?;
    let v = v.trim().to_lowercase();
    setting.values().iter().copied().find(|o| *o == v)
}

/// One setting's line of `SETTINGS_HELP` ("explore: normal (...), methodical (...), speedy (...).").
pub fn help_for(setting: &str) -> &'static str {
    let Some(start) = SETTINGS_HELP.find(&format!("{setting}: ")) else {
        return SETTINGS_HELP;
    };
    let rest = &SETTINGS_HELP[start..];
    let end = Setting::ALL
        .iter()
        .map(|s| s.name())
        .filter_map(|o| rest[1..].find(&format!(". {o}: ")).map(|i| i + 2))
        .min()
        .unwrap_or(rest.len());
    rest[..end].trim()
}

pub const SETTINGS_HELP: &str = "stance: careful (the default: backs off sooner); steady (stands and fights more); bold (fights more still, finishes fewer levels); avoid (keeps clear of fights, backing away from what comes close: to get past one, not to leave on); yolo (fights everything head on; asked first). save: cells (plasma and BFG kept for bosses), none. risk: careful, normal, bold (floors that hurt). powerups: need (spheres and invulnerability when they'd help), now (as they come). explore: normal (new ground first, back over what's done after), methodical (everything as it comes, secrets too: slow), speedy (new ground only, never back). fight: berserk (never falls back; rockets and plasma sprayed widest), aggressive, steady (the default), careful, evasive (keeps clear, falls back early, every shot aimed). hunt: when you're geared up enough to hunt and how far you go for word of a rival: relentless (any gun, any clue), eager, steady (the default), careful (well armed and armored first), passive (never on your own).";

impl Policy {
    /// Going back over what's done, on instinct, as `explore` has it.
    pub fn going_back(&self) -> crate::knowledge::explorer::GoingBack {
        use crate::knowledge::explorer::GoingBack;
        match self.explore {
            "methodical" => GoingBack::AsItComes,
            "speedy" => GoingBack::Never,
            _ => GoingBack::After,
        }
    }

    /// How many walls exploring searches as it goes, as `explore` has it (`doom_go`'s `explore` for
    /// more).
    pub fn explore_secrets(&self) -> u8 {
        match self.explore {
            "methodical" => 2,
            "speedy" => 0,
            _ => 1,
        }
    }

    /// The numbers over the run's tuning these settings come to.
    pub fn tuning(&self) -> Value {
        let mut all: Map<String, Value> = Map::new();
        let mut put = |over: Value| {
            for (group, fields) in over.as_object().into_iter().flatten() {
                let g = all
                    .entry(group.clone())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let (Some(g), Some(fields)) = (g.as_object_mut(), fields.as_object()) {
                    for (k, v) in fields {
                        g.insert(k.clone(), v.clone());
                    }
                }
            }
        };
        if self.deathmatch {
            put(crate::tactical::styles::fight_style(self.fight).unwrap_or_else(|| json!({})));
            put(crate::tactical::styles::hunt_style(self.hunt).unwrap_or_else(|| json!({})));
        } else {
            put(stance_tuning(self.stance).unwrap_or_else(|| json!({})));
        }
        if self.save == "none" && !self.deathmatch {
            put(json!({ "guns": { "save_from": 8 } }));
        }
        match self.risk {
            "careful" => put(json!({ "errands": { "floor_cost": 40.0 } })),
            "bold" => put(json!({ "errands": { "floor_cost": 10.0 } })),
            _ => {}
        }
        if self.powerups == "now" {
            put(json!({ "errands": { "mega_gain": 1.0, "soul_gain": 1.0,
                "invulnerability_now": true } }));
        }
        Value::Object(all)
    }

    /// In a line, as she's told it.
    pub fn line(&self) -> String {
        if self.deathmatch {
            return format!(
                "fight {}, hunt {}, risk {}, powerups {}",
                self.fight, self.hunt, self.risk, self.powerups
            );
        }
        format!(
            "stance {}, save {}, risk {}, powerups {}, explore {}",
            self.stance, self.save, self.risk, self.powerups, self.explore
        )
    }

    /// What isn't at its default, in a line ("" if all are).
    pub fn changed(&self) -> String {
        let d = Policy::default();
        let mut out = Vec::new();
        let all = if self.deathmatch {
            vec![
                ("fight", self.fight, d.fight),
                ("hunt", self.hunt, d.hunt),
                ("risk", self.risk, d.risk),
                ("powerups", self.powerups, d.powerups),
            ]
        } else {
            vec![
                ("stance", self.stance, d.stance),
                ("save", self.save, d.save),
                ("risk", self.risk, d.risk),
                ("powerups", self.powerups, d.powerups),
                ("explore", self.explore, d.explore),
            ]
        };
        for (name, now, was) in all {
            if now != was {
                out.push(format!("{name} {now}"));
            }
        }
        out.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::{stance_tuning, value, Policy};
    use crate::tactical::tuning::Tuning;

    /// Every setting's numbers are ones the tuning has.
    #[test]
    fn every_setting_applies() {
        for stance in ["steady", "bold", "careful", "avoid", "yolo"] {
            for (save, risk, powerups) in [
                ("cells", "normal", "need"),
                ("none", "bold", "now"),
                ("cells", "careful", "need"),
            ] {
                let p = Policy {
                    stance,
                    save,
                    risk,
                    powerups,
                    explore: "normal",
                    ..Policy::default()
                };
                Tuning::default()
                    .with(&p.tuning())
                    .unwrap_or_else(|e| panic!("{p:?}: {e}"));
            }
            assert!(stance_tuning(stance).is_some());
        }
        // (a deathmatch's: its fighting and hunting styles in place of the stance)
        for fight in crate::tactical::styles::FIGHT_STYLES {
            for hunt in crate::tactical::styles::HUNT_STYLES {
                let p = Policy {
                    deathmatch: true,
                    fight,
                    hunt,
                    ..Policy::default()
                };
                Tuning::default()
                    .with(&p.tuning())
                    .unwrap_or_else(|e| panic!("{p:?}: {e}"));
            }
        }
        assert_eq!(value("fight", "Berserk"), Some("berserk"));
        assert!(super::help_for("hunt").starts_with("hunt: when"));
        assert_eq!(value("stance", "YOLO"), Some("yolo"));
        assert_eq!(value("save", "rockets"), None);
        assert_eq!(Policy::default().changed(), "");
        assert!(super::help_for("explore").starts_with("explore: normal"));
        assert!(super::help_for("save").ends_with("none."));
    }
}
