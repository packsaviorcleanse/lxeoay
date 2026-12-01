// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! The game itself, as hers: which level to start, at which skill, and whether just that level
//! or on through its episode (Doom II: through the game), offered at the title and again once
//! what she chose is over; on through, the next level when she says so at the tally screen; the
//! level again from its start once she's made no progress for a while. What's hers is the
//! stream console's to say (`--choices`), and may be no more than one level at one skill.

/// What she may choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choices {
    /// the levels she may start at (none: she isn't offered a game)
    pub maps: Vec<String>,
    /// the skills, 1-5
    pub skills: Vec<i32>,
    /// just the level chosen
    pub single: bool,
    /// on from it through its episode (Doom II: through the game)
    pub continuous: bool,
    /// a game hers to start at all (off: only next and restart, as set)
    pub start: bool,
    /// on through, the next level hers to go on to from the tally screen
    pub next: bool,
    /// the level again from its start hers, once she's made no progress for a while
    pub restart: bool,
}

/// What she asks of the game (`doom_game`'s `do`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GameAct {
    Start {
        map: Option<String>,
        skill: Option<i32>,
        play: Option<String>,
    },
    Next,
    Restart,
}

impl GameAct {
    /// From `doom_game`'s data.
    pub fn of_json(args: &serde_json::Value) -> Result<GameAct, String> {
        let s = |k: &str| {
            args.get(k)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        };
        match s("do").as_deref() {
            Some("start") => Ok(GameAct::Start {
                map: s("map"),
                skill: args
                    .get("skill")
                    .and_then(serde_json::Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok()),
                play: s("play"),
            }),
            Some("next") => Ok(GameAct::Next),
            Some("restart") => Ok(GameAct::Restart),
            _ => Err("do: start, next or restart.".into()),
        }
    }

    /// From a script's words after `game`: `start [MAP] [SKILL] [single|continuous]`, `next`,
    /// `restart`.
    pub fn of_words(w: &[&str]) -> Result<GameAct, String> {
        match w.first().copied() {
            Some("start") => {
                let play = w
                    .iter()
                    .copied()
                    .find(|v| matches!(*v, "single" | "continuous"));
                Ok(GameAct::Start {
                    skill: w.iter().find_map(|v| v.parse::<i32>().ok()),
                    map: w[1..]
                        .iter()
                        .copied()
                        .find(|v| v.parse::<i32>().is_err() && Some(*v) != play)
                        .map(str::to_string),
                    play: play.map(str::to_string),
                })
            }
            Some("next") => Ok(GameAct::Next),
            Some("restart") => Ok(GameAct::Restart),
            _ => Err(
                "game start [MAP] [SKILL] [single|continuous] | game next | game restart".into(),
            ),
        }
    }
}

/// What she chose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub map: String,
    pub skill: i32,
    pub continuous: bool,
}

/// Maximum wait for a directed player at a ready tally, in game tics.
pub const NEXT_WAIT: i64 = 30 * 35;

/// One off-level poll. Both the SDK menu and the orders accepted by the viewer use
/// these choices. Accepted orders are picked up by the presentation loop after the poll.
pub struct OffLevel<'a> {
    pub choices: Choices,
    pub idle: &'a str,
    pub start_wanted: Option<Start>,
    pub next_wanted: bool,
}

impl<'a> OffLevel<'a> {
    pub fn waiting(why: &'a str) -> Self {
        Self {
            choices: Choices::none(),
            idle: why,
            start_wanted: None,
            next_wanted: false,
        }
    }

    pub fn title(configured: &Choices) -> Self {
        let mut screen = Self::waiting("Not in a level now.");
        if configured.offered() {
            screen.choices = configured.clone();
            screen.choices.next = false;
            screen.choices.restart = false;
            screen.idle = "Not in a level now: start a game first (doom_game).";
        }
        screen
    }

    /// A continuous game's tally, once it is waiting for the player's press.
    pub fn next() -> Self {
        let mut screen = Self::waiting("Not in a level now.");
        screen.choices.next = true;
        screen
    }

    pub fn has_game(&self) -> bool {
        self.choices.offered() || self.choices.next
    }

    pub fn offer(&self) -> Option<String> {
        if self.choices.offered() {
            Some(self.choices.offer())
        } else if self.choices.next {
            Some(format!(
                "On the tally screen: doom_game next to go on (it goes on by itself in {} s).",
                NEXT_WAIT / 35
            ))
        } else {
            None
        }
    }

    pub fn take(&mut self, act: GameAct) -> (bool, String) {
        match act {
            GameAct::Start { map, skill, play } if self.choices.offered() => {
                match self.choices.check(map.as_deref(), skill, play.as_deref()) {
                    Ok(s) => {
                        let msg = format!(
                            "Starting {} at skill {}, {}.",
                            s.map,
                            s.skill,
                            if s.continuous {
                                "on through its episode"
                            } else {
                                "just that level"
                            }
                        );
                        *self = Self::waiting("The game's starting: a moment.");
                        self.start_wanted = Some(s);
                        (true, msg)
                    }
                    Err(e) => (false, e),
                }
            }
            GameAct::Next if self.choices.next => {
                *self = Self::waiting("Going on to the next level.");
                self.next_wanted = true;
                (true, "On to the next level.".into())
            }
            GameAct::Start { .. } => (false, self.idle.into()),
            GameAct::Next => (false, "Not now: no level to go on to.".into()),
            GameAct::Restart => (false, "Not in a level now.".into()),
        }
    }
}

impl Choices {
    /// None on offer.
    pub fn none() -> Choices {
        Choices {
            maps: Vec::new(),
            skills: Vec::new(),
            single: false,
            continuous: false,
            start: false,
            next: false,
            restart: false,
        }
    }

    /// From the console's words: "maps=E1M1,E1M2;skills=3,4;play=single,continuous" (`all`
    /// for maps: every one in `wad_maps`). What's left out of it: the game as started
    /// (`map`, `skill`, `episode`), the only choice.
    pub fn parse(
        s: &str,
        wad_maps: &[String],
        (map, skill, episode): (&str, i32, bool),
    ) -> Result<Choices, String> {
        let mut c = Choices {
            maps: vec![map.to_uppercase()],
            skills: vec![skill],
            single: !episode,
            continuous: episode,
            start: true,
            next: false,
            restart: false,
        };
        for part in s.split(';').map(str::trim).filter(|p| !p.is_empty()) {
            let (key, value) = part
                .split_once('=')
                .ok_or_else(|| format!("--choices: \"{part}\" isn't key=value"))?;
            let list: Vec<String> = value
                .split(',')
                .map(|v| v.trim().to_uppercase())
                .filter(|v| !v.is_empty())
                .collect();
            match key.trim() {
                "maps" if list == ["ALL"] => c.maps = wad_maps.to_vec(),
                "maps" => {
                    if let Some(m) = list.iter().find(|m| !wad_maps.contains(m)) {
                        return Err(format!("--choices: no level {m} in this WAD"));
                    }
                    c.maps = list;
                }
                "skills" => {
                    c.skills = list
                        .iter()
                        .map(|v| v.parse::<i32>().ok().filter(|n| (1..=4).contains(n)))
                        .collect::<Option<Vec<i32>>>()
                        .ok_or("--choices: skills are 1-4 (nightmare is never hers)")?;
                }
                "start" | "next" | "restart" => {
                    let on = match list.as_slice() {
                        [v] if v == "ON" => true,
                        [v] if v == "OFF" => false,
                        _ => return Err(format!("--choices: {} is on or off", key.trim())),
                    };
                    match key.trim() {
                        "start" => c.start = on,
                        "next" => c.next = on,
                        _ => c.restart = on,
                    }
                }
                "play" => {
                    c.single = list.iter().any(|p| p == "SINGLE");
                    c.continuous = list.iter().any(|p| p == "CONTINUOUS");
                    if !c.single && !c.continuous {
                        return Err("--choices: play is single, continuous or both".into());
                    }
                }
                other => {
                    return Err(format!(
                        "--choices: no \"{other}\" (maps, skills, play, start, next, restart)"
                    ))
                }
            }
        }
        Ok(c)
    }

    /// Anything to choose from at all.
    pub fn offered(&self) -> bool {
        self.start
            && !self.maps.is_empty()
            && !self.skills.is_empty()
            && (self.single || self.continuous)
    }

    /// Her choice checked against what's offered (what she leaves out: the one on offer, when
    /// there's only one).
    pub fn check(
        &self,
        map: Option<&str>,
        skill: Option<i32>,
        play: Option<&str>,
    ) -> Result<Start, String> {
        if !self.offered() {
            return Err("Starting a game isn't yours on this stream.".into());
        }
        let map = match map.map(|m| (m.trim().to_string(), self.map_named(m))) {
            Some((_, Some(m))) => m,
            Some((said, None)) => {
                return Err(format!(
                    "\"{said}\" isn't a level on offer: {}.",
                    self.maps_line()
                ))
            }
            None if self.maps.len() == 1 => self.maps[0].clone(),
            None => return Err(format!("Which level? {}.", self.maps_line())),
        };
        let skill = match skill {
            Some(s) if self.skills.contains(&s) => s,
            Some(s) => return Err(format!("Skill {s} isn't on offer: {}.", self.skills_line())),
            None if self.skills.len() == 1 => self.skills[0],
            None => return Err(format!("Which skill? {}.", self.skills_line())),
        };
        let continuous = match play.map(|p| p.trim().to_lowercase()).as_deref() {
            Some("continuous") if self.continuous => true,
            Some("single") if self.single => false,
            Some(p @ ("continuous" | "single")) => {
                return Err(format!("{p} isn't on offer: {}.", self.play_line()))
            }
            Some(p) => return Err(format!("play: single or continuous, not \"{p}\".")),
            None if self.single != self.continuous => self.continuous,
            None => return Err(format!("Which? {}.", self.play_line())),
        };
        Ok(Start {
            map,
            skill,
            continuous,
        })
    }

    /// What's on offer, for her to choose from (short: she reads it).
    pub fn offer(&self) -> String {
        format!(
            "Start a game with doom_game. Level: {}. Skill: {}. Play: {}.",
            self.maps_line(),
            self.skills_line(),
            self.play_line()
        )
    }

    /// A level on offer as she might write it: the name in any case, with spaces or without
    /// ("e1 m1", "map 7"), a Doom II map by its number alone or unpadded ("7", "MAP7").
    fn map_named(&self, said: &str) -> Option<String> {
        let m: String = said
            .to_uppercase()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        let padded = m
            .strip_prefix("MAP")
            .unwrap_or(&m)
            .parse::<u32>()
            .ok()
            .map(|n| format!("MAP{n:02}"));
        [Some(m), padded]
            .into_iter()
            .flatten()
            .find(|c| self.maps.contains(c))
    }

    fn maps_line(&self) -> String {
        match self.maps.as_slice() {
            [one] => one.clone(),
            many if many.len() > 12 => format!(
                "any of {} ({} to {})",
                many.len(),
                many[0],
                many[many.len() - 1]
            ),
            many => many.join(", "),
        }
    }

    fn skills_line(&self) -> String {
        self.skills
            .iter()
            .map(|&s| format!("{s} ({})", crate::control::directed::skill_name(s)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn play_line(&self) -> String {
        match (self.single, self.continuous) {
            (true, true) => "single (just that level) or continuous (on through its episode)",
            (true, false) => "single (just that level)",
            _ => "continuous (on through its episode)",
        }
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{Choices, Start};

    #[test]
    fn choices_offered_and_checked() {
        let wad: Vec<String> = ["E1M1", "E1M2", "E2M1"].map(String::from).to_vec();
        let only = Choices::parse("", &wad, ("e1m1", 3, false)).unwrap();
        assert_eq!(
            only.check(None, None, None),
            Ok(Start {
                map: "E1M1".into(),
                skill: 3,
                continuous: false
            })
        );
        assert!(only.check(Some("E1M2"), None, None).is_err());
        // (a level as she might write it; one not on offer answered with what is)
        let two: Vec<String> = ["MAP01", "MAP07"].map(String::from).to_vec();
        let d2 = Choices::parse("maps=all; skills=3", &two, ("MAP01", 3, false)).unwrap();
        for said in ["map07", "MAP7", "7", "map 7", " Map07 "] {
            assert_eq!(
                d2.check(Some(said), None, None).map(|s| s.map),
                Ok("MAP07".into())
            );
        }
        assert_eq!(
            d2.check(Some("the hangar"), None, None),
            Err("\"the hangar\" isn't a level on offer: MAP01, MAP07.".into())
        );
        let wide = Choices::parse(
            "maps=all; skills=3,4; play=single,continuous",
            &wad,
            ("E1M1", 3, false),
        )
        .unwrap();
        assert_eq!(wide.maps.len(), 3);
        assert!(wide.check(Some("e2m1"), Some(4), None).is_err());
        assert_eq!(
            wide.check(Some("e2m1"), Some(4), Some("continuous")),
            Ok(Start {
                map: "E2M1".into(),
                skill: 4,
                continuous: true
            })
        );
        assert!(Choices::parse("maps=E9M9", &wad, ("E1M1", 3, false)).is_err());
        assert!(!Choices::none().offered());
    }
}
