// 📡 free trading signals — daily picks: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! `evil-boom console`: the supervisor. Serves the page (`page.html`, baked in) and its API over
//! HTTP; keeps the settings; starts the game (`evil-boom watch ... --control ADDR`) as a child,
//! stops and restarts it; relays the page's commands to it and its state and log to the page.
//!
//! Every API call carries the token (`?t=`), from this machine too: without it any web page open
//! in the browser of whoever runs the console could post to the console. It's made once and kept, with the
//! settings, in config/console.local.json (not committed). The page polls (`/api/poll`) a few
//! times a second: one or two pages, on a LAN, need nothing cleverer.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command as Process, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, Server};

use super::{Command, FromGame, GameState, PROTOCOL};

const PAGE: &str = include_str!("page.html");
/// log lines kept for pages that come late
const LOG_KEEP: usize = 3000;
/// at most this many lines in one poll's answer
const POLL_LINES: usize = 500;
/// a request's body: at most this (settings and commands are small)
const BODY_MAX: u64 = 64 * 1024;
/// a game asked to quit given this long before it's killed
const QUIT_WAIT: Duration = Duration::from_secs(3);
/// a connected game silent this long is taken for hung and killed (generous: a level change
/// works out the new level's analysis in the game's own loop, seconds on a big map)
const HANG: Duration = Duration::from_secs(45);
/// a game not connected this long after it was started: hung too (the first level's analysis,
/// and DSDA's start, come first)
/// a page's asking for a picture holds this long (it asks with each poll, 2.5 a second)
const VIEWS_ASKED: Duration = Duration::from_secs(2);
/// the game's told again this often while pages want pictures (it lets them go after 3 s)
const VIEWS_RETELL: Duration = Duration::from_secs(1);
const HELLO_WAIT: Duration = Duration::from_secs(90);
/// a crashed game is started again after this long...
const RESTART_DELAY: Duration = Duration::from_secs(2);
/// ...unless it's crashed this many times in this long: then it's left to whoever runs the console
const CRASH_LIMIT: usize = 3;
const CRASH_WINDOW: Duration = Duration::from_secs(120);

/// How the game's started: what changing needs a new game process.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// an IWAD by its short name: "doom", "doom2", "tnt", "plutonia" (never a path)
    pub wad: String,
    pub map: String,
    /// 1-5 (3 Hurt Me Plenty, 4 Ultra-Violence); 0: no monsters
    pub skill: i32,
    /// damage hurts her (off: god mode, for rehearsing)
    pub mortal: bool,

    /// a fixed seed (testing); none: a random one each start (real play)
    pub seed: Option<u32>,
    /// on through the episode, level after level (one life)
    pub episode: bool,
    /// who directs her: "bot" (on her own), "neuro" (Neuro at `neuro_url`), "gpt" (the GPT stand-in)
    pub mode: String,
    pub neuro_url: String,
    /// who's at the console, as Evil's told of what's done and said from it
    pub console_name: String,
    /// the game's sound muted at the start (and unmutable from the page: the sound's still there)
    pub muted: bool,
    /// the loudness each game's given as it starts: sfx, music (0-15), master (0-100); none: as
    /// the game's own settings have it. Changed from the page as it plays.
    pub sfx_volume: Option<i32>,
    pub music_volume: Option<i32>,
    pub master_volume: Option<i32>,
    /// the picture each game's given as it starts: how bright (0-10) and how wide the view
    /// (60-120 degrees); none: as the game has it (0, 90). Changed from the page as it plays.
    pub brightness: Option<i32>,
    pub fov: Option<i32>,
    /// how strong the game's flashes are shown (0-100; none: 50): red, gold, green
    pub flash_red: Option<i32>,
    pub flash_gold: Option<i32>,
    pub flash_green: Option<i32>,
    /// how soon a decision's forced on Evil, in seconds: waiting with nothing to do, a question
    /// unanswered, asked what next while she's on with something (at most that often); 0:
    /// never; none: the game's own (6, 3 and 15). Changed from the page as it plays.
    pub force_idle: Option<f64>,
    pub force_ask: Option<f64>,
    pub force_next: Option<f64>,
    /// instinct hers to turn off (`doom_policy instinct: off`: she stands and waits when an
    /// action's done); off: it stays on whatever she says. Changed from the page as it plays.
    pub evil_instinct: bool,
    /// the settings not hers to change (`Command::Lock`), given to each game as it starts
    pub evil_locked: Vec<String>,
    /// what Evil starts each game with, set from the page with no game running: her settings
    /// (`doom_policy`'s data, JSON) and her goal (`doom_goal`'s); none: the game's own. Given
    /// to a directed game as it starts, as the console's orders (she's told of them).
    #[serde(default)]
    pub evil_policy: Option<String>,
    #[serde(default)]
    pub evil_goal: Option<String>,
    /// Evil asked what next without a word aloud (none: the game's own, on)
    #[serde(default)]
    pub next_silent: Option<bool>,
    /// seconds a question waits for Evil's answer before its default's taken (0: till she
    /// answers; none: the game's own, 8). Changed from the page as it plays.
    pub answer_wait: Option<f64>,
    /// a game that crashes (or hangs) started again, at the level she was on
    pub auto_restart: bool,
    /// Doom's own screens: the title card, the menu, the melt, the tally, the finales
    pub present: bool,
    /// with them: the game waits at the title card till it's begun from the page
    pub title_wait: bool,
    /// the game's window: "stream" (16:9, the game and a column for the viewers) or "watcher"
    /// (the game, the map and her log, for watching her work)
    pub layout: String,
    /// the stream window's column: "right" or "left"
    pub panel_side: String,
    /// the column's items not shown (`COLUMN_ITEMS`); changed from the page as it plays
    pub column_hide: Vec<String>,
    /// the column's box for chat's height in the 1920x1080 picture, and its map's; changed
    /// from the page as it plays
    pub chat_height: u32,
    pub map_height: u32,
    /// the game's window that size ("1280x720"), the picture scaled to it; "": the picture's
    /// own (1920x1080 for the stream)
    pub window_size: String,
    /// the game drawn at this size ("1440x1080"); "": its own (640x480)
    pub render_size: String,
    /// the songs as recorded: "sc55" or "idkfa" (the Steam re-release's), "": all as MIDI
    pub music: String,
    /// the MIDI played with this SoundFont, by its name in soundfonts/; "opl": by the OPL synth;
    /// "": the default (soundfonts/SC-55.sf2 if it's there, else OPL)
    pub soundfont: String,
    /// the ultra instinct (`--ultra-after`): hers on a level once she's died `ultra_after`
    /// times there (0: from its start); a death then is undone `ultra_back` seconds and the
    /// fight searched for her, the game at `ultra_speed` of its pace meanwhile, by
    /// `ultra_workers` worker processes (0: the game's own, which stops the picture for each
    /// look). Off: no such thing.
    pub ultra: bool,
    pub ultra_after: i32,
    pub ultra_back: f64,
    pub ultra_speed: f64,
    pub ultra_workers: usize,
    /// frames shown at the screen's refresh
    pub vsync: bool,
    /// the window the whole screen (the desktop's resolution, borderless)
    pub fullscreen: bool,
    /// a game hers to start (Neuro's): at the title card, and when what she chose is over
    pub evil_starts: bool,
    /// the levels she may start at: "" the map above, "all", or a list ("E1M1, E2M1")
    pub evil_maps: String,
    /// the skills she may choose: "" the skill above, or a list ("3, 4")
    pub evil_skills: String,
    /// "" as "Whole episode" above, or "single", "continuous", "both"
    pub evil_play: String,
    /// on through, the next level hers from the tally screen (else the game goes on itself)
    pub evil_next: bool,
    /// the level again from its start hers, after a while with nothing new
    pub evil_restart: bool,
    /// instinct off from the start (`--instinct off`): she stands and waits when an action's
    /// done, till she's told what next
    pub instinct_off: bool,
    /// players in the game (1 to 4): more than one, a co-op or deathmatch game, each a bot of
    /// her own (`--players`), directed, in co-op, each by her own Neuro: player 1 at
    /// `neuro_url`, the next at its port and one, and so on
    pub players: usize,
    /// with them: "coop", "deathmatch" (Doom's classic) or "altdeath" (its second kind)
    pub multi: String,
    /// a deathmatch over at this many frags, or after this many minutes (0: no limit)
    pub frag_limit: i32,
    pub minutes: f64,
    /// with them: player 1 is whoever's at the game's window, its keyboard and mouse
    /// (`--human`); the rest the bots, or Neuros
    pub human: bool,
    /// ...in a window of their own, the game's main window the stream's (`--human-window`)
    pub human_window: bool,
    /// ...that window's size ("" 960x720) and whether it's the whole screen
    /// (`--human-window-size`, `--human-fullscreen`)
    pub human_window_size: String,
    pub human_fullscreen: bool,
    /// a deathmatch's bots, a player each in order (1 the first), comma-separated: how each
    /// hunts and fights (`tactical::styles`; "" the first's default, steady), and which don't
    /// hunt at all (their numbers)
    pub hunt_styles: String,
    pub fight_styles: String,
    pub no_hunt: String,
    /// the camera a co-op or deathmatch game begins with: "grid" (every view), or a player's
    /// number (their view filling the window, the sound theirs)
    pub camera: String,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            wad: "doom2".into(),
            map: "MAP01".into(),
            skill: 3,
            mortal: true,
            seed: None,
            episode: true,
            mode: "bot".into(),
            neuro_url: "ws://127.0.0.1:8000".into(),
            console_name: super::CONSOLE_NAME.into(),
            muted: false,
            sfx_volume: None,
            music_volume: None,
            master_volume: None,
            brightness: None,
            fov: None,
            flash_red: None,
            flash_gold: None,
            flash_green: None,
            force_idle: None,
            force_ask: None,
            force_next: None,
            evil_instinct: true,
            evil_locked: Vec::new(),
            evil_policy: None,
            evil_goal: None,
            next_silent: None,
            answer_wait: None,
            auto_restart: true,
            present: true,
            title_wait: true,
            layout: "stream".into(),
            panel_side: "right".into(),
            column_hide: Vec::new(),
            chat_height: 400,
            map_height: 444,
            window_size: String::new(),
            render_size: String::new(),
            music: String::new(),
            soundfont: String::new(),
            ultra: true,
            ultra_after: 3,
            ultra_back: crate::run::ULTRA_BACK as f64 / 35.0,
            ultra_speed: crate::run::ULTRA_SPEED,
            ultra_workers: 8,
            vsync: true,
            fullscreen: false,
            evil_starts: true,
            evil_maps: String::new(),
            evil_skills: String::new(),
            evil_play: String::new(),
            evil_next: true,
            evil_restart: true,
            instinct_off: false,
            players: 1,
            multi: "coop".into(),
            frag_limit: 20,
            minutes: 10.0,
            human: false,
            human_window: false,
            human_window_size: String::new(),
            human_fullscreen: false,
            hunt_styles: String::new(),
            fight_styles: String::new(),
            no_hunt: String::new(),
            camera: "grid".into(),
        }
    }
}

impl Settings {
    fn check(&self) -> Result<(), String> {
        if !crate::config::iwad_names().any(|n| n == self.wad) {
            // (a name, never a path: the page can't reach for files on the PC)
            return Err(format!(
                "wad: one of {}",
                crate::config::iwad_names().collect::<Vec<_>>().join(", ")
            ));
        }
        crate::engine::episode_map(&self.map)?;
        if !(0..=5).contains(&self.skill) {
            return Err("skill: 1-5, or 0 for no monsters".into());
        }
        if !["stream", "watcher"].contains(&self.layout.as_str())
            || !["right", "left"].contains(&self.panel_side.as_str())
        {
            return Err("layout: stream or watcher; panel_side: right or left".into());
        }
        if !self.window_size.trim().is_empty() {
            crate::dsda::WindowSpec::parse_size(&self.window_size, crate::dsda::MAX_WINDOW)
                .map_err(|e| format!("window_size: {e}, or empty"))?;
        }
        if !self.render_size.trim().is_empty() {
            crate::dsda::WindowSpec::parse_size(&self.render_size, crate::dsda::MAX_RENDER)
                .map_err(|e| format!("render_size: {e}, or empty"))?;
        }
        if !self.human_window_size.trim().is_empty() {
            crate::dsda::WindowSpec::parse_size(&self.human_window_size, crate::dsda::MAX_WINDOW)
                .map_err(|e| format!("human_window_size: {e}, or empty"))?;
        }
        if !self.music.is_empty() && crate::music::Recordings::parse(&self.music).is_none() {
            return Err("music: sc55, idkfa, or empty (MIDI)".into());
        }
        // (a name in soundfonts/, never a path: the page can't reach for files on the PC)
        if !["", "opl"].contains(&self.soundfont.as_str())
            && !crate::config::soundfonts().contains(&self.soundfont)
        {
            return Err(format!(
                "soundfont: one of {}, opl, or empty (the default)",
                crate::config::soundfonts().join(", ")
            ));
        }
        if !["", "single", "continuous", "both"].contains(&self.evil_play.trim()) {
            return Err("evil_play: single, continuous, both, or empty (as Whole episode)".into());
        }
        if self
            .evil_skills
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .any(|s| !matches!(s, "1" | "2" | "3" | "4"))
        {
            return Err(
                "evil_skills: a list of 1-4 (nightmare is never hers), or empty (the skill above)"
                    .into(),
            );
        }
        // (names of levels and nothing else: it goes into the game's --choices as it is, and a
        // `;` in it would begin another setting there)
        if self
            .evil_maps
            .split(',')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .any(|m| m != "all" && crate::engine::episode_map(m).is_err())
        {
            return Err(
                "evil_maps: levels' names with commas between (E1M1, E2M1), all, or empty (the level above)"
                    .into(),
            );
        }
        if !["bot", "neuro", "gpt"].contains(&self.mode.as_str()) {
            return Err("mode: bot, neuro or gpt".into());
        }
        if self.mode == "neuro" && !self.neuro_url.starts_with("ws://") {
            return Err("neuro_url: ws://host:port".into());
        }
        if let Some(h) = self
            .column_hide
            .iter()
            .find(|h| !super::COLUMN_ITEMS.contains(&h.as_str()))
        {
            return Err(format!(
                "column_hide: no \"{h}\" ({})",
                super::COLUMN_ITEMS.join(", ")
            ));
        }
        if !(60..=800).contains(&self.chat_height) {
            return Err("chat_height: 60 to 800".into());
        }
        if !(120..=444).contains(&self.map_height) {
            return Err("map_height: 120 to 444".into());
        }
        // (as `watch` takes them: what it would refuse, refused here, not a game that won't start)
        if !(0..=99).contains(&self.ultra_after) {
            return Err("ultra_after: deaths on a level, 0 to 99".into());
        }
        if !(1.0..=20.0).contains(&self.ultra_back) {
            return Err("ultra_back: seconds, 1 to 20".into());
        }
        if !(self.ultra_speed > 0.0 && self.ultra_speed <= 1.0) {
            return Err("ultra_speed: over 0, up to 1".into());
        }
        if self.ultra_workers > 32 {
            return Err("ultra_workers: 0 to 32".into());
        }
        if !(1..=4).contains(&self.players) {
            return Err("players: 1 to 4".into());
        }
        if !["coop", "deathmatch", "altdeath"].contains(&self.multi.as_str()) {
            return Err("multi: coop, deathmatch or altdeath".into());
        }
        if !(0..=999).contains(&self.frag_limit) {
            return Err("frag_limit: 0 to 999".into());
        }
        if !(0.0..=600.0).contains(&self.minutes) {
            return Err("minutes: 0 to 600".into());
        }
        let list =
            |v: &str| -> Vec<String> { v.split(',').map(|x| x.trim().to_lowercase()).collect() };
        for (name, v, all) in [
            (
                "hunt_styles",
                &self.hunt_styles,
                &crate::tactical::styles::HUNT_STYLES[..],
            ),
            (
                "fight_styles",
                &self.fight_styles,
                &crate::tactical::styles::FIGHT_STYLES[..],
            ),
        ] {
            if let Some(bad) = list(v)
                .iter()
                .find(|x| !x.is_empty() && !all.contains(&x.as_str()))
            {
                return Err(format!("{name}: no style \"{bad}\" ({})", all.join(", ")));
            }
        }
        if list(&self.no_hunt).iter().any(|x| {
            !x.is_empty()
                && x.parse::<usize>()
                    .ok()
                    .is_none_or(|n| !(1..=4).contains(&n))
        }) {
            return Err("no_hunt: player numbers, 1 to 4".into());
        }
        if self.camera != "grid"
            && self
                .camera
                .parse::<usize>()
                .ok()
                .is_none_or(|n| !(1..=4).contains(&n))
        {
            return Err("camera: grid, or a player's number (1 to 4)".into());
        }
        if self.multiplayer() && self.mode == "gpt" {
            return Err("the GPT stand-in plays alone: one player, or the bots or Neuro".into());
        }
        let name = self.console_name.trim();
        if name.is_empty() || name.chars().count() > 32 || name.chars().any(char::is_control) {
            return Err("console_name: a name, at most 32 characters".into());
        }
        Ok(())
    }

    /// Her settings as she starts (`evil_policy`), instinct in them off if it's to start off:
    /// the settings given after the game's begun, they'd turn it on again over `--instinct off`.
    fn start_policy(&self) -> Option<String> {
        let p = self.evil_policy.clone()?;
        if !self.instinct_off {
            return Some(p);
        }
        let mut v: serde_json::Map<String, Value> = serde_json::from_str(&p).unwrap_or_default();
        v.insert("instinct".into(), Value::from("off"));
        Some(Value::Object(v).to_string())
    }

    /// More than one player (`players`).
    pub fn multiplayer(&self) -> bool {
        self.players > 1
    }

    /// `watch`'s arguments for these settings, its link to the console at `control`.
    /// (More than one player: what co-op and deathmatch don't have left out: Doom's own
    /// screens, the stream's window, the ultra instinct, a game hers to choose.)
    fn args(&self, control: &str) -> Vec<String> {
        let multi = self.multiplayer();
        let mut a: Vec<String> = vec!["watch".into(), self.wad.clone(), self.map.to_uppercase()];
        if self.skill > 0 {
            a.extend(["--fight".into(), self.skill.to_string()]);
        }
        if self.mortal {
            a.push("--mortal".into());
        }
        // (lives are a test's: on stream, as the game itself, again and again till it's turned off)
        a.extend(["--lives".into(), "unlimited".into()]);
        a.extend([
            "--seed".into(),
            self.seed.map_or_else(|| "random".into(), |s| s.to_string()),
        ]);
        if self.episode {
            a.push("--episode".into());
        }
        if multi {
            a.extend(["--players".into(), self.players.to_string()]);
            if self.human {
                a.push(
                    if self.human_window {
                        "--human-window"
                    } else {
                        "--human"
                    }
                    .into(),
                );
                if self.human_window {
                    if !self.human_window_size.trim().is_empty() {
                        a.extend([
                            "--human-window-size".into(),
                            self.human_window_size.trim().to_string(),
                        ]);
                    }
                    if self.human_fullscreen {
                        a.push("--human-fullscreen".into());
                    }
                }
            }
            if self.camera != "grid" {
                a.extend(["--camera".into(), self.camera.clone()]);
            }
            // (a deathmatch's bots: each one's styles, the default steady; those that hunt)
            if self.multi != "coop" {
                let each = |v: &str| -> String {
                    let mut v: Vec<String> =
                        v.split(',').map(|x| x.trim().to_lowercase()).collect();
                    v.resize(self.players, String::new());
                    v.iter()
                        .map(|x| {
                            if x.is_empty() {
                                "steady".to_string()
                            } else {
                                x.clone()
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(",")
                };
                if self.hunt_styles.split(',').any(|x| !x.trim().is_empty()) {
                    a.extend(["--hunt-style".into(), each(&self.hunt_styles)]);
                }
                if self.fight_styles.split(',').any(|x| !x.trim().is_empty()) {
                    a.extend(["--fight-style".into(), each(&self.fight_styles)]);
                }
                let off: Vec<usize> = self
                    .no_hunt
                    .split(',')
                    .filter_map(|x| x.trim().parse::<usize>().ok())
                    .collect();
                if !off.is_empty() {
                    let on: Vec<String> = (1..=self.players)
                        .filter(|p| !off.contains(p))
                        .map(|p| p.to_string())
                        .collect();
                    a.extend([
                        "--hunt".into(),
                        if on.is_empty() {
                            "none".into()
                        } else {
                            on.join(",")
                        },
                    ]);
                }
            }
            if self.multi != "coop" {
                a.extend([
                    format!("--{}", self.multi),
                    "--frags".into(),
                    self.frag_limit.to_string(),
                    "--minutes".into(),
                    self.minutes.to_string(),
                ]);
            }
        }
        if self.present && !multi {
            a.push(
                if self.title_wait {
                    "--title"
                } else {
                    "--present"
                }
                .into(),
            );
        }
        if self.layout == "stream" && !multi {
            a.extend(["--stream".into(), self.panel_side.clone()]);
        }
        if !self.window_size.trim().is_empty() {
            a.extend(["--window-size".into(), self.window_size.trim().to_string()]);
        }
        if !self.render_size.trim().is_empty() {
            a.extend(["--render".into(), self.render_size.trim().to_string()]);
        }
        if !self.music.is_empty() {
            a.extend(["--music".into(), self.music.clone()]);
        }
        if !self.soundfont.is_empty() {
            a.extend(["--soundfont".into(), self.soundfont.clone()]);
        }
        // (hers by dying, so only where she can die)
        if self.ultra && self.mortal && self.skill > 0 && !multi {
            a.extend([
                "--ultra-after".into(),
                self.ultra_after.to_string(),
                "--ultra-back".into(),
                self.ultra_back.to_string(),
                "--ultra-speed".into(),
                self.ultra_speed.to_string(),
                "--workers".into(),
                self.ultra_workers.to_string(),
            ]);
        }
        if !self.vsync {
            a.push("--no-vsync".into());
        }
        if self.fullscreen {
            a.push("--fullscreen".into());
        }
        match self.mode.as_str() {
            "neuro" => a.extend(["--neuro".into(), self.neuro_url.clone()]),
            "gpt" => a.push("--gpt".into()),
            _ => {}
        }
        if self.instinct_off && self.mode != "bot" {
            a.extend(["--instinct".into(), "off".into()]);
        }
        if let Some(c) = self.choices().filter(|_| !multi) {
            a.extend(["--choices".into(), c]);
        }
        a.extend(["--control".into(), control.to_string()]);
        a
    }

    /// The games hers to start, in `--choices`' words, every part given (what's left empty
    /// here: the game as these settings start it); None: none.
    fn choices(&self) -> Option<String> {
        let onoff = |b: bool| if b { "on" } else { "off" };
        let control = format!(
            "next={};restart={}",
            onoff(self.evil_next),
            onoff(self.evil_restart)
        );
        if !self.evil_starts {
            // (nothing to start, but on through and again hers as set: the game as the
            // console starts it)
            let play = if self.episode { "continuous" } else { "single" };
            return (self.evil_next || self.evil_restart).then(|| {
                format!(
                    "maps={};skills={};play={play};start=off;{control}",
                    self.map.to_uppercase(),
                    self.skill.clamp(1, 5)
                )
            });
        }
        let maps = match self.evil_maps.trim() {
            "" => self.map.to_uppercase(),
            m => m.replace(' ', ""),
        };
        let skills = match self.evil_skills.trim() {
            "" => self.skill.clamp(1, 4).to_string(),
            s => s.replace(' ', ""),
        };
        let play = match self.evil_play.trim() {
            "both" => "single,continuous",
            "single" => "single",
            "continuous" => "continuous",
            _ if self.episode => "continuous",
            _ => "single",
        };
        Some(format!("maps={maps};skills={skills};play={play};{control}"))
    }
}

/// What's kept between runs of the console (config/console.local.json).
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    token: String,
    settings: Settings,
    /// the Neuro addresses the page may choose among: edited in the file only, on the PC (from the
    /// page, any address would let whoever has it point the PC's connection at any host)
    neuro_urls: Vec<String>,
}

impl Default for Saved {
    fn default() -> Saved {
        Saved {
            token: String::new(),
            settings: Settings::default(),
            neuro_urls: vec!["ws://127.0.0.1:8000".into()],
        }
    }
}

/// The game process as the page sees it.
#[derive(Clone, Debug, Default, Serialize)]
struct GameProc {
    running: bool,
    pid: Option<u32>,
    /// how it last ended ("stopped", "exit status: 0", ...)
    last_exit: Option<String>,
    /// the console asked it to stop: its ending isn't a crash
    #[serde(skip)]
    stopping: bool,
    #[serde(skip)]
    started: Option<Instant>,
    /// to be muted as soon as it's connected
    #[serde(skip)]
    start_muted: bool,
    /// killed for hanging (once)
    #[serde(skip)]
    hung: bool,
}

struct Shared {
    settings: Settings,
    token: String,
    /// what the game now running was given to say back when it connects (new each start)
    game_key: String,
    neuro_urls: Vec<String>,
    saved_path: PathBuf,
    /// where the game connects back to (127.0.0.1, a port of the system's choosing)
    control_addr: String,
    /// the program the game's started from: this one's path as it was when the console started
    /// (asked later, a rebuilt binary's path reads "(deleted)" on Linux; this way a game started
    /// after a rebuild is the new build)
    exe: PathBuf,
    game: GameProc,
    child: Option<Child>,
    /// the link to the running game, once it's said hello
    to_game: Option<TcpStream>,
    hello: Option<Value>,
    state: Option<GameState>,
    log: VecDeque<(u64, String)>,
    seq: u64,
    /// the game's last word (hello or state): silence too long is a hang
    heard: Option<Instant>,
    /// when the game last crashed, the last few
    crashes: VecDeque<Instant>,
    /// a start after a crash on its way (`RESTART_DELAY`), by its number: taken back by a stop
    /// or a start of the operator's meanwhile
    restart_due: Option<u64>,
    /// how many such have been set going
    restarts: u64,
    /// the session's log, everything the page shows (out/console/)
    file: Option<std::fs::File>,
    /// the game's latest pictures (PNG) by name ("map", "game"), each with its number (the page
    /// fetches one when it's changed)
    views: BTreeMap<String, (u64, Vec<u8>)>,
    /// when a page last asked for each picture, and what the game was last told is wanted
    /// (and when): it's told again while pages go on asking
    views_asked: BTreeMap<String, Instant>,
    views_told: (Vec<String>, Option<Instant>),
    /// each IWAD that's there, and its levels (the settings' Map list)
    wad_maps: BTreeMap<String, Vec<String>>,
    began: Instant,
}

impl Shared {
    fn push(&mut self, line: String) {
        if let Some(f) = self.file.as_mut() {
            let _ = writeln!(f, "[{:8.1}s] {line}", self.began.elapsed().as_secs_f64());
        }
        self.seq += 1;
        self.log.push_back((self.seq, line));
        while self.log.len() > LOG_KEEP {
            self.log.pop_front();
        }
    }

    fn save(&self) -> Result<(), String> {
        let saved = Saved {
            token: self.token.clone(),
            settings: self.settings.clone(),
            neuro_urls: self.neuro_urls.clone(),
        };
        let text = serde_json::to_string_pretty(&saved).map_err(|e| e.to_string())?;
        if let Some(dir) = self.saved_path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        // (written beside it and moved over it: a crash half way leaves the old one whole.
        // The token's in it: hers to read and nobody else's, where the system has that)
        let tmp = self.saved_path.with_extension("json.tmp");
        let written = (|| {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut f = options.open(&tmp)?;
            #[cfg(unix)]
            {
                // (one made before this with other rights: put right)
                use std::os::unix::fs::PermissionsExt;
                f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, &self.saved_path)
        })();
        written.map_err(|e| format!("{}: {e}", self.saved_path.display()))
    }

    fn send(&mut self, c: &Command) -> Result<(), String> {
        let line = serde_json::to_string(c).map_err(|e| e.to_string())?;
        let stream = self.to_game.as_mut().ok_or("no game connected")?;
        writeln!(stream, "{line}")
            .and_then(|()| stream.flush())
            .map_err(|e| format!("the game didn't take it: {e}"))
    }
}

type Hub = Arc<Mutex<Shared>>;

fn lock(hub: &Hub) -> MutexGuard<'_, Shared> {
    // (a thread that panicked holding it left nothing half-done that matters more than going on)
    hub.lock().unwrap_or_else(PoisonError::into_inner)
}

/// the requests answered at once
const WORKERS: usize = 8;

/// One stop or restart of the game at a time: a second asked for while the first is going on
/// is told so, not set going beside it.
static CHANGING: Mutex<()> = Mutex::new(());

/// Serve the console on `bind` (host:port) till the program's stopped; `new_token`: the old token
/// no longer works (one that's got out).
pub fn serve(bind: &str, new_token_wanted: bool) -> Result<(), String> {
    let saved_path = crate::config::root()
        .join("config")
        .join("console.local.json");
    let saved: Saved = match std::fs::read_to_string(&saved_path) {
        // (a file that's there but can't be read isn't written over: it's theirs)
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{}: {e}", saved_path.display()))?,
        Err(_) => Saved::default(),
    };
    let token = if saved.token.len() >= 16 && !new_token_wanted {
        saved.token
    } else {
        new_token()
    };
    let control = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("the game's link: {e}"))?;
    let control_addr = control.local_addr().map_err(|e| e.to_string())?.to_string();
    let server = Server::http(bind).map_err(|e| format!("{bind}: {e}"))?;
    let port = server.server_addr().to_ip().map_or(0, |a| a.port());
    let hub: Hub = Arc::new(Mutex::new(Shared {
        settings: saved.settings,
        token: token.clone(),
        game_key: String::new(),
        neuro_urls: saved.neuro_urls,
        saved_path,
        control_addr,
        exe: std::env::current_exe().map_err(|e| e.to_string())?,
        game: GameProc::default(),
        child: None,
        to_game: None,
        hello: None,
        state: None,
        log: VecDeque::new(),
        seq: 0,
        heard: None,
        crashes: VecDeque::new(),
        restart_due: None,
        restarts: 0,
        file: session_log(),
        views: BTreeMap::new(),
        views_asked: BTreeMap::new(),
        views_told: (Vec::new(), None),
        wad_maps: crate::config::iwad_names()
            .filter_map(|n| {
                let w = crate::wad::Wad::open(&crate::config::resolve_wad(n)).ok()?;
                Some((n.to_string(), w.level_names()))
            })
            .collect(),
        began: Instant::now(),
    }));
    lock(&hub).save()?;
    {
        let hub = Arc::clone(&hub);
        thread::spawn(move || accept_games(&control, &hub));
    }
    {
        let hub = Arc::clone(&hub);
        thread::spawn(move || watch_child(&hub));
    }
    println!("console: http://127.0.0.1:{port}/?t={token}");
    if !bind.starts_with("127.") && !bind.starts_with("localhost") {
        if let Some(ip) = lan_ip() {
            println!("  on the LAN: http://{ip}:{port}/?t={token}");
        }
        println!("  (under WSL2 the LAN reaches it only with mirrored networking, or a port proxy on Windows)");
    }
    lock(&hub).push(format!("[console] serving on {bind}"));
    // (a few at once: one caller slow to send or to read holds up one of them, not the page
    // for everyone)
    let server = Arc::new(server);
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let (server, hub) = (Arc::clone(&server), Arc::clone(&hub));
            thread::spawn(move || {
                while let Ok(req) = server.recv() {
                    handle(&hub, req);
                }
            })
        })
        .collect();
    for w in workers {
        let _ = w.join();
    }
    Ok(())
}

/// The session's log file, out/console/<commit>-<time>.log (none if it can't be made: the page
/// has it all the same).
fn session_log() -> Option<std::fs::File> {
    let dir = crate::config::out_dir().join("console");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{}.log", crate::config::run_stamp()));
    println!("  log: {}", path.display());
    std::fs::File::create(path).ok()
}

/// A token: 128 bits from the standard library's randomly keyed hasher (keys from the system's
/// randomness), as hex.
fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    // (the system's own random bytes where there's a file of them; else, and on Windows, the
    // hasher's keys below, which are from the system's randomness too)
    let mut bytes = [0u8; 16];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok()
    {
        return bytes.iter().map(|b| format!("{b:02x}")).collect();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    (0..2u64)
        .map(|i| {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u64(i);
            h.write_u128(now);
            h.write_u32(std::process::id());
            format!("{:016x}", h.finish())
        })
        .collect()
}

/// This machine's address on the LAN (the one its default route goes out by; nothing is sent).
fn lan_ip() -> Option<IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

/// The game processes connecting back: each one's lines read; the one that says hello with the
/// running child's pid is the game.
fn accept_games(control: &TcpListener, hub: &Hub) {
    for stream in control.incoming().map_while(Result::ok) {
        let hub = Arc::clone(hub);
        thread::spawn(move || read_game(stream, &hub));
    }
}

fn read_game(stream: TcpStream, hub: &Hub) {
    let Ok(writer) = stream.try_clone() else {
        return;
    };
    writer.set_write_timeout(Some(Duration::from_secs(1))).ok();
    let mut writer = Some(writer);
    let mut ours = false;
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        let Ok(m) = serde_json::from_str::<FromGame>(&line) else {
            continue;
        };
        let mut s = lock(hub);
        match m {
            FromGame::Hello {
                protocol,
                pid,
                commit,
                wad,
                map,
                maps,
                key,
            } => {
                // (its process number is anyone's to read off the system; the key was handed
                // to the game this console started and to nobody else)
                if s.game.pid != Some(pid) || s.game_key.is_empty() || !same(&key, &s.game_key) {
                    s.push(format!(
                        "[console] a game not started here tried to connect (pid {pid}): refused"
                    ));
                    return;
                }
                if protocol != PROTOCOL {
                    s.push(format!("[console] the game speaks protocol {protocol}, this console {PROTOCOL}: rebuild one of them"));
                }
                s.push(format!(
                    "[console] game connected: {wad} {map}, build {commit}"
                ));
                s.hello = Some(
                    json!({ "pid": pid, "commit": commit, "wad": wad, "map": map, "maps": maps }),
                );
                s.heard = Some(Instant::now());
                s.to_game = writer.take();
                ours = true;
                if s.game.start_muted {
                    let _ = s.send(&Command::Mute { on: true });
                }
                let (sfx, music, master) = (
                    s.settings.sfx_volume,
                    s.settings.music_volume,
                    s.settings.master_volume,
                );
                if sfx.is_some() || music.is_some() || master.is_some() {
                    let _ = s.send(&Command::Volume { sfx, music, master });
                }
                // (instinct locked the old way, by `evil_instinct` off: locked still)
                let mut settings = s.settings.evil_locked.clone();
                if !s.settings.evil_instinct && !settings.iter().any(|l| l == "instinct") {
                    settings.push("instinct".into());
                }
                let _ = s.send(&Command::Lock { settings });
                let st = &s.settings;
                let picture = Command::Picture {
                    brightness: st.brightness,
                    fov: st.fov,
                    flash_red: st.flash_red,
                    flash_gold: st.flash_gold,
                    flash_green: st.flash_green,
                };
                let _ = s.send(&picture);
                let name = s.settings.console_name.trim().to_string();
                let _ = s.send(&Command::ConsoleName { name });
                let hide = s.settings.column_hide.clone();
                let _ = s.send(&Command::Column { hide });
                let (chat, map) = (s.settings.chat_height, s.settings.map_height);
                let _ = s.send(&Command::Sizes { chat, map });
                let (idle, ask, next) = (
                    s.settings.force_idle,
                    s.settings.force_ask,
                    s.settings.force_next,
                );
                let instinct = None;
                let answers = s.settings.answer_wait;
                let quiet = s.settings.next_silent;
                let _ = s.send(&Command::Forcing {
                    idle,
                    ask,
                    next,
                    instinct,
                    answers,
                    quiet,
                });
                // (what she starts with: the game does them once the level's begun)
                if s.settings.mode != "bot" {
                    let starts = [
                        ("doom_policy", s.settings.start_policy()),
                        ("doom_goal", s.settings.evil_goal.clone()),
                    ];
                    for (action, data) in starts {
                        if data.is_some() {
                            let action = action.to_string();
                            let _ = s.send(&Command::Order { action, data });
                        }
                    }
                }
                // (the pictures pages want told it on their next ask)
                s.views_told = (Vec::new(), None);
                let spec = s.settings.choices();
                let _ = s.send(&Command::Choices { spec });
            }
            _ if !ours => return,
            FromGame::State(st) => {
                s.state = Some(*st);
                s.heard = Some(Instant::now());
            }
            FromGame::Log { lines } => lines.into_iter().for_each(|l| s.push(l)),
            FromGame::Event { what } => s.push(format!("[event] {what}")),
            FromGame::View { name, png } => {
                if let Some(bytes) = super::unbase64(&png) {
                    let n = s.views.get(&name).map_or(1, |v| v.0 + 1);
                    s.views.insert(name, (n, bytes));
                }
            }
        }
    }
    if ours {
        let mut s = lock(hub);
        s.to_game = None;
        s.push("[console] the game's link closed".into());
    }
}

/// The child's life: its ending noticed and told; a crash restarted (unless it keeps crashing);
/// a hang killed (and so restarted).
fn watch_child(hub: &Hub) {
    loop {
        thread::sleep(Duration::from_millis(200));
        let mut s = lock(hub);
        // (Some((how, crashed)): it's ended; a crash is any end not asked for and not clean)
        let ended = match s.child.as_mut().map(Child::try_wait) {
            Some(Ok(Some(status))) => Some((status.to_string(), !status.success())),
            Some(Err(e)) => Some((e.to_string(), true)),
            _ => None,
        };
        let Some((how, crashed)) = ended else {
            check_hang(&mut s);
            continue;
        };
        let crashed = crashed && !s.game.stopping;
        let how = if s.game.stopping {
            "stopped".to_string()
        } else if s.game.hung {
            format!("{how} (hung)")
        } else {
            how
        };
        s.push(format!("[console] the game ended: {how}"));
        // (where she was, to go on from: the same WAD's level, as the game last told it)
        let same_wad = s
            .hello
            .as_ref()
            .and_then(|h| h.get("wad"))
            .and_then(Value::as_str)
            == Some(s.settings.wad.as_str());
        let at = s
            .state
            .as_ref()
            .filter(|_| same_wad)
            .map(|st| st.map.clone());
        s.child = None;
        s.to_game = None;
        s.game = GameProc {
            last_exit: Some(how),
            ..GameProc::default()
        };
        if crashed && s.settings.auto_restart {
            let now = Instant::now();
            s.crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
            s.crashes.push_back(now);
            if s.crashes.len() >= CRASH_LIMIT {
                let n = s.crashes.len();
                s.push(format!(
                    "[console] {n} crashes in {}s: not started again (start it from the page)",
                    CRASH_WINDOW.as_secs()
                ));
                s.crashes.clear();
            } else {
                s.push(format!(
                    "[console] starting it again in {}s{}",
                    RESTART_DELAY.as_secs(),
                    at.as_ref().map_or(String::new(), |m| format!(", at {m}"))
                ));
                // Its number kept: stopped from the page while it waits, or automatic restarts
                // turned off, it isn't started after all (it came back two seconds after the
                // operator had stopped it: the review of 18 November).
                s.restarts += 1;
                let due = s.restarts;
                s.restart_due = Some(due);
                let hub = Arc::clone(hub);
                thread::spawn(move || {
                    thread::sleep(RESTART_DELAY);
                    let go = {
                        let mut s = lock(&hub);
                        let mine = s.restart_due == Some(due);
                        if mine {
                            s.restart_due = None;
                        }
                        mine && s.child.is_none() && s.settings.auto_restart
                    };
                    if go && let Err(e) = start_at(&hub, at) {
                        lock(&hub).push(format!("[console] not started again: {e}"));
                    }
                });
            }
        }
    }
}

/// A game that's gone silent killed (its end then a crash's, restarted as one is).
fn check_hang(s: &mut Shared) {
    if s.child.is_none() || s.game.stopping || s.game.hung {
        return;
    }
    let silent = match (s.to_game.is_some(), s.heard, s.game.started) {
        (true, Some(t), _) => t.elapsed() > HANG,
        (false, _, Some(t)) => t.elapsed() > HELLO_WAIT,
        _ => false,
    };
    if silent {
        let waited = if s.to_game.is_some() {
            HANG
        } else {
            HELLO_WAIT
        };
        s.push(format!(
            "[console] no word from the game in {}s: killed as hung",
            waited.as_secs()
        ));
        s.game.hung = true;
        if let Some(c) = s.child.as_mut() {
            let _ = c.kill();
        }
    }
}

/// Start the game with the settings as they are now.
fn start(hub: &Hub) -> Result<(), String> {
    start_at(hub, None)
}

/// Start the game with the settings as they are now, at `map` if one's given (going on after a
/// crash) rather than the settings' own.
fn start_at(hub: &Hub, map: Option<String>) -> Result<(), String> {
    let mut s = lock(hub);
    if s.child.is_some() {
        return Err("the game's running".into());
    }
    s.restart_due = None; // (started now: nothing more is due)
    let mut settings = s.settings.clone();
    if let Some(m) = map {
        settings.map = m;
    }
    // (a SoundFont since taken out of soundfonts/: the default, not no game at all)
    if !["", "opl"].contains(&settings.soundfont.as_str())
        && !crate::config::soundfonts().contains(&settings.soundfont)
    {
        s.push(format!(
            "[console] the SoundFont {} isn't in soundfonts/ any more: the default MIDI synth",
            settings.soundfont
        ));
        settings.soundfont.clear();
    }
    settings.check()?;
    let args = settings.args(&s.control_addr);
    let exe = s.exe.clone();
    s.game_key = new_token();
    let mut child = Process::new(&exe)
        .args(&args)
        .env(super::KEY_VAR, &s.game_key)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", exe.display()))?;
    for (out, tag) in [
        (
            child
                .stdout
                .take()
                .map(|o| Box::new(o) as Box<dyn Read + Send>),
            "out",
        ),
        (
            child
                .stderr
                .take()
                .map(|o| Box::new(o) as Box<dyn Read + Send>),
            "err",
        ),
    ] {
        if let Some(out) = out {
            let hub = Arc::clone(hub);
            thread::spawn(move || {
                for l in BufReader::new(out).lines().map_while(Result::ok) {
                    lock(&hub).push(format!("[{tag}] {l}"));
                }
            });
        }
    }
    s.push(format!("[console] started: evil-boom {}", args.join(" ")));
    s.game = GameProc {
        running: true,
        pid: Some(child.id()),
        last_exit: s.game.last_exit.take(),
        stopping: false,
        started: Some(Instant::now()),
        start_muted: s.settings.muted,
        hung: false,
    };
    s.heard = None;
    s.child = Some(child);
    s.hello = None;
    s.state = None;
    s.views.clear();
    Ok(())
}

/// Stop the game: asked to quit, killed if it hasn't after a while. Waits for it. A start due
/// after a crash is taken back with it. The game that was running when it was asked is the one
/// it stops and waits for: one started meanwhile (a restart asked for beside it) is left alone.
fn stop(hub: &Hub) {
    let which = {
        let mut s = lock(hub);
        if s.restart_due.take().is_some() {
            s.push("[console] stopped: not starting it again".into());
        }
        let Some(which) = s.child.as_ref().map(Child::id) else {
            return;
        };
        s.game.stopping = true;
        if s.send(&Command::Quit).is_err()
            && let Some(c) = s.child.as_mut()
        {
            let _ = c.kill();
        }
        which
    };
    let asked = Instant::now();
    let mut killed = false;
    loop {
        thread::sleep(Duration::from_millis(100));
        let mut s = lock(hub);
        // (watch_child notices the end and clears it; another's there: not this one's to stop)
        if s.child.as_ref().map(Child::id) != Some(which) {
            return;
        }
        if !killed && asked.elapsed() > QUIT_WAIT {
            killed = true;
            s.push("[console] the game didn't quit: killed".into());
            if let Some(c) = s.child.as_mut() {
                let _ = c.kill();
            }
        }
    }
}

fn handle(hub: &Hub, mut req: Request) {
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((url.as_str(), ""));
    let param = |k: &str| {
        query
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(n, _)| *n == k)
            .map(|(_, v)| v.to_string())
    };
    let method = req.method().clone();
    // (behind someone's proxy or tunnel it may be under a path of theirs, /doom/: what's from
    // /api/ on is the call, and the page asks by paths relative to itself)
    let Some(path) = path.find("/api/").map(|i| &path[i..]) else {
        // (the page's own pictures and lettering: the stream's, nothing secret in them)
        let asset = path.rsplit('/').next().and_then(asset);
        if let Some((bytes, kind)) = asset.filter(|_| method == Method::Get) {
            let _ = req.respond(with_header(
                with_header(Response::from_data(bytes), "Content-Type", kind),
                "Cache-Control",
                "max-age=3600",
            ));
            return;
        }
        let file = path
            .rsplit('/')
            .next()
            .is_some_and(|last| last.contains('.') && last != "index.html");
        // (`//somewhere` and `/\somewhere` are another site's address to a browser: never
        // sent back as where to go)
        let elsewhere = path.starts_with("//") || path.contains('\\');
        let _ = req.respond(if method != Method::Get || file || elsewhere {
            Response::from_string("not found").with_status_code(404)
        } else if path.ends_with('/') || path.ends_with("/index.html") {
            // (the page is the same for anyone: nothing in it is secret, the API is)
            with_header(
                Response::from_string(PAGE),
                "Content-Type",
                "text/html; charset=utf-8",
            )
        } else {
            // (/doom to /doom/, so the page's relative calls go under it)
            let to = if query.is_empty() {
                format!("{path}/")
            } else {
                format!("{path}/?{query}")
            };
            with_header(
                Response::from_string("").with_status_code(308),
                "Location",
                &to,
            )
        });
        return;
    };
    let token = lock(hub).token.clone();
    // (in the address, as the page has it, or in a header, for a caller that would sooner
    // keep it out of logs)
    let given = param("t").or_else(|| {
        req.headers()
            .iter()
            .find(|h| h.field.equiv("X-Evil-Token"))
            .map(|h| h.value.as_str().to_string())
    });
    if !given.is_some_and(|t| same(&t, &token)) {
        let _ = req.respond(json_response(
            401,
            &json!({ "error": "the console's token is needed (?t=, as printed when it started)" }),
        ));
        return;
    }
    // (who's asking, for the log: the login a tunnel in front vouches for, else where it's from)
    // (the tunnel runs on this machine: from anywhere else the header is anyone's to write)
    let local = req.remote_addr().is_some_and(|a| a.ip().is_loopback());
    let who = req
        .headers()
        .iter()
        .find(|h| local && h.field.equiv("Cf-Access-Authenticated-User-Email"))
        .map(|h| h.value.as_str().to_string())
        .or_else(|| req.remote_addr().map(|a| a.ip().to_string()))
        .unwrap_or_else(|| "?".into());
    let mut body = String::new();
    if method == Method::Post
        && req
            .as_reader()
            .take(BODY_MAX)
            .read_to_string(&mut body)
            .is_err()
    {
        let _ = req.respond(json_response(
            400,
            &json!({ "error": "the body wasn't text" }),
        ));
        return;
    }
    if method == Method::Post
        && !body.starts_with(r#"{"cmd":"volume""#)
        && !body.starts_with(r#"{"cmd":"picture""#)
    {
        // (what each did, and who; not the volume, a slider sends many)
        let what = path.trim_start_matches("/api/");
        lock(hub).push(format!(
            "[console] {who}: {what} {}",
            body.chars().take(300).collect::<String>()
        ));
    }
    if let Some(name) = path
        .strip_prefix("/api/view/")
        .and_then(|n| n.strip_suffix(".png"))
        .filter(|_| method == Method::Get)
    {
        let png = lock(hub).views.get(name).map(|v| v.1.clone());
        let _ = match png {
            Some(bytes) => req.respond(with_header(
                with_header(Response::from_data(bytes), "Content-Type", "image/png"),
                "Cache-Control",
                "no-store",
            )),
            None => req.respond(json_response(
                404,
                &json!({ "error": "no such picture yet" }),
            )),
        };
        return;
    }
    let (code, answer) = match (method, path) {
        (Method::Get, "/api/poll") => (
            200,
            poll(
                hub,
                param("since").and_then(|v| v.parse().ok()).unwrap_or(0),
                &param("views").unwrap_or_default(),
            ),
        ),
        (Method::Post, "/api/game/start") => done(start(hub)),
        (Method::Post, "/api/game/stop") => {
            let hub = Arc::clone(hub);
            thread::spawn(move || {
                // (after a restart that's going on: the game it starts is the one stopped)
                let _one = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
                stop(&hub);
            });
            done(Ok(()))
        }
        (Method::Post, "/api/game/restart") => {
            let hub = Arc::clone(hub);
            thread::spawn(move || {
                let Ok(_one) = CHANGING.try_lock() else {
                    lock(&hub).push("[console] restarting already: asked once is enough".into());
                    return;
                };
                stop(&hub);
                if let Err(e) = start(&hub) {
                    lock(&hub).push(format!("[console] not started: {e}"));
                }
            });
            done(Ok(()))
        }
        (Method::Post, "/api/cmd") => match serde_json::from_str::<Command>(&body) {
            Ok(c) => {
                let mut s = lock(hub);
                if let Command::Volume { sfx, music, master } = c {
                    // (kept for the next game as well; not logged, a slider sends many)
                    let st = &mut s.settings;
                    st.sfx_volume = sfx.map(|v| v.clamp(0, 15)).or(st.sfx_volume);
                    st.music_volume = music.map(|v| v.clamp(0, 15)).or(st.music_volume);
                    st.master_volume = master.map(|v| v.clamp(0, 100)).or(st.master_volume);
                    let saved = s.save();
                    let sent = if s.to_game.is_some() { s.send(&c) } else { Ok(()) };
                    done(saved.and(sent))
                } else if let Command::Lock { settings } = &c {
                    // (kept for the next game as well)
                    let st = &mut s.settings;
                    st.evil_locked = settings.clone();
                    st.evil_instinct = !settings.iter().any(|l| l == "instinct");
                    let saved = s.save();
                    let sent = if s.to_game.is_some() { s.send(&c) } else { Ok(()) };
                    done(saved.and(sent))
                } else if let Command::Picture {
                    brightness,
                    fov,
                    flash_red,
                    flash_gold,
                    flash_green,
                } = c
                {
                    // (kept for the next game as well; not logged, as the volume isn't)
                    let st = &mut s.settings;
                    st.brightness = brightness.map(|v| v.clamp(0, 10)).or(st.brightness);
                    st.fov = fov.map(|v| v.clamp(60, 120)).or(st.fov);
                    st.flash_red = flash_red.map(|v| v.clamp(0, 100)).or(st.flash_red);
                    st.flash_gold = flash_gold.map(|v| v.clamp(0, 100)).or(st.flash_gold);
                    st.flash_green = flash_green.map(|v| v.clamp(0, 100)).or(st.flash_green);
                    let saved = s.save();
                    let sent = if s.to_game.is_some() { s.send(&c) } else { Ok(()) };
                    done(saved.and(sent))
                } else if matches!(
                    c,
                    Command::Column { .. } | Command::Panel { .. } | Command::Sizes { .. }
                ) {
                    // (the stream's column: shown at once, kept for the next game as well)
                    let mut st = s.settings.clone();
                    match &c {
                        Command::Column { hide } => st.column_hide.clone_from(hide),
                        Command::Panel { side } => st.panel_side.clone_from(side),
                        Command::Sizes { chat, map } => {
                            (st.chat_height, st.map_height) = (*chat, *map);
                        }
                        _ => {}
                    }
                    match st.check() {
                        Ok(()) => {
                            s.settings = st;
                            let saved = s.save();
                            let sent = if s.to_game.is_some() { s.send(&c) } else { Ok(()) };
                            done(saved.and(sent))
                        }
                        Err(e) => (400, json!({ "error": e })),
                    }
                } else if let Command::Forcing {
                    idle,
                    ask,
                    next,
                    instinct,
                    answers,
                    quiet,
                } = c
                {
                    // (kept for the next game as well)
                    let st = &mut s.settings;
                    st.force_idle = idle.map(|v| v.clamp(0.0, 3600.0)).or(st.force_idle);
                    st.force_ask = ask.map(|v| v.clamp(0.0, 3600.0)).or(st.force_ask);
                    st.force_next = next.map(|v| v.clamp(0.0, 3600.0)).or(st.force_next);
                    st.evil_instinct = instinct.unwrap_or(st.evil_instinct);
                    st.answer_wait = answers.map(|v| v.clamp(0.0, 3600.0)).or(st.answer_wait);
                    st.next_silent = quiet.or(st.next_silent);
                    let saved = s.save();
                    let sent = if s.to_game.is_some() { s.send(&c) } else { Ok(()) };
                    done(saved.and(sent))
                } else if let Command::Order { action, data } = &c
                    && s.to_game.is_none()
                    && matches!(action.as_str(), "doom_policy" | "doom_goal")
                {
                    // (no game: her settings or goal for the next one to start with)
                    match start_value(data.as_deref()) {
                        Ok(v) => {
                            if action == "doom_policy" {
                                s.settings.evil_policy = v;
                            } else {
                                s.settings.evil_goal = v;
                            }
                            done(s.save())
                        }
                        Err(e) => (400, json!({ "error": e })),
                    }
                } else {
                    done(s.send(&c))
                }
            }
            Err(e) => (400, json!({ "error": format!("not a command: {e}") })),
        },
        (Method::Post, "/api/settings") => match serde_json::from_str::<Settings>(&body) {
            Ok(new) => match new.check().and_then(|()| {
                let urls = lock(hub).neuro_urls.clone();
                if new.mode == "neuro" && !urls.contains(&new.neuro_url) {
                    return Err(format!("neuro_url: one of {} (the console's list: neuro_urls in config/console.local.json)", urls.join(", ")));
                }
                Ok(())
            }) {
                Ok(()) => {
                    let mut s = lock(hub);
                    // (the column's side and items change now, and who's at the console; the
                    // rest is for the next game)
                    if s.settings.panel_side != new.panel_side && s.to_game.is_some() {
                        let _ = s.send(&Command::Panel { side: new.panel_side.clone() });
                    }
                    if s.settings.column_hide != new.column_hide && s.to_game.is_some() {
                        let _ = s.send(&Command::Column { hide: new.column_hide.clone() });
                    }
                    if (s.settings.chat_height, s.settings.map_height)
                        != (new.chat_height, new.map_height)
                        && s.to_game.is_some()
                    {
                        let (chat, map) = (new.chat_height, new.map_height);
                        let _ = s.send(&Command::Sizes { chat, map });
                    }
                    if s.settings.console_name != new.console_name && s.to_game.is_some() {
                        let name = new.console_name.trim().to_string();
                        let _ = s.send(&Command::ConsoleName { name });
                    }
                    // (and what's hers to start: at once too)
                    if s.settings.choices() != new.choices() && s.to_game.is_some() {
                        let _ = s.send(&Command::Choices { spec: new.choices() });
                    }
                    let unchanged = Settings {
                        panel_side: new.panel_side.clone(),
                        column_hide: new.column_hide.clone(),
                        chat_height: new.chat_height,
                        map_height: new.map_height,
                        console_name: new.console_name.clone(),
                        evil_starts: new.evil_starts,
                        evil_maps: new.evil_maps.clone(),
                        evil_skills: new.evil_skills.clone(),
                        evil_play: new.evil_play.clone(),
                        evil_next: new.evil_next,
                        evil_restart: new.evil_restart,
                        ..s.settings.clone()
                    };
                    let changed = unchanged != new;
                    s.settings = new;
                    let running = s.child.is_some();
                    match s.save() {
                        Ok(()) => (200, json!({ "ok": true, "restart_needed": changed && running })),
                        Err(e) => (500, json!({ "error": e })),
                    }
                }
                Err(e) => (400, json!({ "error": e })),
            },
            Err(e) => (400, json!({ "error": format!("not settings: {e}") })),
        },
        _ => (404, json!({ "error": "no such call" })),
    };
    let _ = req.respond(json_response(code, &answer));
}

/// How things stand, and the log after line `since`; `views`: the pictures the page is showing
/// ("map,stream"), which the game's told it's to make (only those, only while a page asks).
fn poll(hub: &Hub, since: u64, views: &str) -> Value {
    let mut s = lock(hub);
    let now = Instant::now();
    for v in views
        .split(',')
        .filter(|v| matches!(*v, "map" | "game" | "stream"))
    {
        s.views_asked.insert(v.to_string(), now);
    }
    let wanted: Vec<String> = s
        .views_asked
        .iter()
        .filter(|(_, t)| now.duration_since(**t) < VIEWS_ASKED)
        .map(|(v, _)| v.clone())
        .collect();
    let stale = s
        .views_told
        .1
        .is_none_or(|t| now.duration_since(t) >= VIEWS_RETELL);
    if s.to_game.is_some() && (wanted != s.views_told.0 || (!wanted.is_empty() && stale)) {
        let _ = s.send(&Command::Views {
            names: wanted.clone(),
        });
        s.views_told = (wanted, Some(now));
    }
    // (a page from before the console was restarted: everything kept, from the start)
    let since = if since > s.seq { 0 } else { since };
    let log: Vec<&(u64, String)> = s
        .log
        .iter()
        .filter(|(n, _)| *n > since)
        .take(POLL_LINES)
        .collect();
    let seq = log.last().map_or(s.seq, |(n, _)| *n);
    json!({
        "settings": s.settings,
        "neuro_urls": s.neuro_urls,
        "soundfonts": crate::config::soundfonts(),
        "wad_maps": s.wad_maps,
        "rerelease": crate::music::rerelease_dir().is_some(),
        "views": s.views.iter().map(|(k, v)| (k.clone(), v.0)).collect::<BTreeMap<String, u64>>(),
        "game": s.game,
        "uptime": s.game.started.map(|t| t.elapsed().as_secs()),
        "connected": s.to_game.is_some(),
        "hello": s.hello,
        "state": s.state,
        "log": log,
        "seq": seq,
    })
}

/// A file the page asks for by name: the logo and the lettering the stream's window has, and
/// the program's icon.
fn asset(name: &str) -> Option<(&'static [u8], &'static str)> {
    Some(match name {
        "evil-boom-logo.png" => (include_bytes!("../../assets/logo.png"), "image/png"),
        "evil-boom-icon.png" => (include_bytes!("../../assets/icon.png"), "image/png"),
        "evil-boom-font.ttf" => (
            include_bytes!("../../assets/fonts/BarlowCondensed-SemiBold.ttf"),
            "font/ttf",
        ),
        _ => return None,
    })
}

/// An order's data as kept for a game's start: a JSON object of words, what says "none" left
/// out; nothing left: none kept. (The game checks the words themselves when it's given them.)
fn start_value(data: Option<&str>) -> Result<Option<String>, String> {
    let Some(data) = data.filter(|d| !d.trim().is_empty()) else {
        return Ok(None);
    };
    let v: Value = serde_json::from_str(data).map_err(|e| format!("not JSON: {e}"))?;
    let o = v
        .as_object()
        .ok_or("an object of settings, as she sends it")?;
    let mut kept = serde_json::Map::new();
    for (k, v) in o {
        let w = v.as_str().ok_or_else(|| format!("{k}: a word"))?;
        if w.len() > 32 || k.len() > 32 {
            return Err(format!("{k}: too long"));
        }
        if w != "none" || k == "save" {
            kept.insert(k.clone(), v.clone());
        }
    }
    // (a goal with nothing to finish is no goal)
    if kept.is_empty() || (o.contains_key("finish") && !kept.contains_key("finish")) {
        return Ok(None);
    }
    Ok(Some(Value::Object(kept).to_string()))
}

fn done(r: Result<(), String>) -> (u16, Value) {
    match r {
        Ok(()) => (200, json!({ "ok": true })),
        Err(e) => (409, json!({ "error": e })),
    }
}

fn json_response(code: u16, v: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    let r = with_header(
        Response::from_string(v.to_string()).with_status_code(code),
        "Content-Type",
        "application/json",
    );
    with_header(r, "Cache-Control", "no-store")
}

fn with_header<R: Read>(r: Response<R>, name: &str, value: &str) -> Response<R> {
    // (the names and values here are fixed ASCII: never refused)
    match Header::from_bytes(name.as_bytes(), value.as_bytes()) {
        Ok(h) => r.with_header(h),
        Err(()) => r,
    }
}

/// The same token, compared without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {

    /// More than one player: co-op or a deathmatch passed as set, what they don't have left
    /// out, what `watch` would refuse refused.
    #[test]
    fn multiplayer_settings() {
        let line = |s: &super::Settings| s.args("x").join(" ");
        let mut s = super::Settings {
            players: 3,
            mode: "neuro".into(),
            instinct_off: true,
            ..Default::default()
        };
        assert!(s.check().is_ok());
        let a = line(&s);
        assert!(
            a.contains("--players 3") && a.contains("--neuro ws://127.0.0.1:8000"),
            "{a}"
        );
        assert!(a.contains("--instinct off"), "{a}");
        for gone in [
            "--present",
            "--title",
            "--stream",
            "--ultra-after",
            "--choices",
            "--frags",
        ] {
            assert!(!a.contains(gone), "{gone}: {a}");
        }
        s.multi = "deathmatch".into();
        assert!(s.check().is_ok(), "Neuro in a deathmatch");
        assert!(
            line(&s).contains("--deathmatch") && line(&s).contains("--neuro"),
            "{}",
            line(&s)
        );
        s.mode = "bot".into();
        assert!(s.check().is_ok());
        let a = line(&s);
        assert!(a.contains("--deathmatch --frags 20 --minutes 10"), "{a}");
        assert!(!a.contains("--instinct"), "{a}");
        s.human = true;
        assert!(line(&s).contains("--players 3 --human"), "{}", line(&s));
        s.human_window = true;
        assert!(
            line(&s).contains("--players 3 --human-window"),
            "{}",
            line(&s)
        );
        s.human_window_size = "1280x960".into();
        s.human_fullscreen = true;
        assert!(
            line(&s).contains("--human-window --human-window-size 1280x960 --human-fullscreen"),
            "{}",
            line(&s)
        );
        s.human_window_size = "10x10".into();
        assert!(s.check().is_err());
        s.human_window_size = String::new();
        s.human_fullscreen = false;
        s.human_window = false;
        assert!(!line(&s).contains("--human-fullscreen"), "{}", line(&s));
        s.mode = "bot".into();
        s.fight_styles = "berserk,,evasive".into();
        s.no_hunt = "2".into();
        s.camera = "2".into();
        assert!(s.check().is_ok());
        let a = line(&s);
        assert!(a.contains("--fight-style berserk,steady,evasive"), "{a}");
        assert!(a.contains("--hunt 1,3") && a.contains("--camera 2"), "{a}");
        assert!(!a.contains("--hunt-style"), "{a}");
        s.fight_styles = "bezerk".into();
        assert!(s.check().is_err());
        s.fight_styles = String::new();
        s.players = 5;
        assert!(s.check().is_err());
        s.evil_policy = Some(r#"{"instinct":"on","stance":"steady"}"#.into());
        let p: serde_json::Value =
            serde_json::from_str(&s.start_policy().unwrap_or_default()).unwrap_or_default();
        assert_eq!(
            (p["instinct"].as_str(), p["stance"].as_str()),
            (Some("off"), Some("steady"))
        );
        s.evil_policy = None;
        assert_eq!(s.start_policy(), None);
        s.players = 1;
        let a = line(&s);
        assert!(
            !a.contains("--players") && !a.contains("--deathmatch"),
            "{a}"
        );
    }

    /// The ultra instinct: passed to a game she can die in, as set; off, or where she can't,
    /// not at all; what `watch` would refuse, refused.
    #[test]
    fn ultra_settings() {
        let after = |s: &super::Settings| {
            let a = s.args("x");
            let i = a.iter().position(|x| x == "--ultra-after")?;
            Some(a[i + 1..i + 8].join(" "))
        };
        let mut s = super::Settings {
            mortal: true,
            skill: 3,
            ..Default::default()
        };
        assert!(s.check().is_ok());
        assert_eq!(
            after(&s).as_deref(),
            Some("3 --ultra-back 5 --ultra-speed 0.5 --workers 8")
        );
        s.ultra_after = 0;
        s.ultra_speed = 0.75;
        assert!(s.check().is_ok());
        assert_eq!(
            after(&s).as_deref(),
            Some("0 --ultra-back 5 --ultra-speed 0.75 --workers 8")
        );
        s.ultra = false;
        assert_eq!(after(&s), None);
        s.ultra = true;
        s.mortal = false;
        assert_eq!(after(&s), None);
        for bad in [0.0, 1.5, -1.0] {
            s.ultra_speed = bad;
            assert!(s.check().is_err(), "{bad}");
        }
        s.ultra_speed = 0.5;
        s.ultra_back = 30.0;
        assert!(s.check().is_err());
    }

    /// The window's size, vsync and full screen: checked, and passed to the game.
    #[test]
    fn window_settings() {
        let has = |s: &super::Settings, a: &str| s.args("x").iter().any(|x| x == a);
        let mut s = super::Settings::default();
        assert!(s.check().is_ok());
        assert!(!has(&s, "--window-size") && !has(&s, "--no-vsync") && !has(&s, "--fullscreen"));
        s.window_size = "1280x720".into();
        s.render_size = "1440x1080".into();
        s.vsync = false;
        s.fullscreen = true;
        assert!(s.check().is_ok());
        let a = s.args("x");
        let i = a.iter().position(|x| x == "--window-size").unwrap_or(0);
        assert_eq!(a.get(i + 1).map(String::as_str), Some("1280x720"));
        assert!(has(&s, "--no-vsync") && has(&s, "--fullscreen"));
        let i = a.iter().position(|x| x == "--render").unwrap_or(0);
        assert_eq!(a.get(i + 1).map(String::as_str), Some("1440x1080"));
        for bad in ["1280", "big", "100x100", "9000x5000"] {
            s.window_size = bad.into();
            assert!(s.check().is_err(), "{bad}");
        }
        s.window_size = String::new();
        s.render_size = "7680x4320".into();
        assert!(s.check().is_err(), "a render bigger than there's room for");
        s.render_size = String::new();
        s.music = "sc55".into();
        assert!(s.check().is_ok() && has(&s, "--music"));
        s.music = "cd".into();
        assert!(s.check().is_err(), "music: unknown");
        s.music = String::new();
        s.soundfont = "opl".into();
        assert!(s.check().is_ok() && has(&s, "--soundfont"), "opl");
        for path in ["../../etc/passwd", "/tmp/x.sf2", "nothing-here.sf2"] {
            s.soundfont = path.into();
            assert!(s.check().is_err(), "{path}");
        }
    }

    /// What's hers to start: the console's own map, skill and play unless she's given more.
    #[test]
    fn evil_choices_from_settings() {
        let mut s = super::Settings {
            map: "e1m1".into(),
            skill: 4,
            episode: false,
            ..super::Settings::default()
        };
        assert_eq!(
            s.choices().as_deref(),
            Some("maps=E1M1;skills=4;play=single;next=on;restart=on")
        );
        s.evil_maps = "all".into();
        s.evil_skills = "3, 4".into();
        s.evil_play = "both".into();
        assert_eq!(
            s.choices().as_deref(),
            Some("maps=all;skills=3,4;play=single,continuous;next=on;restart=on")
        );
        s.evil_starts = false;
        s.evil_next = false;
        s.evil_restart = false;
        assert_eq!(s.choices(), None);
    }

    use super::*;

    /// The levels she may start: names and `all`, nothing that would begin another setting in
    /// the game's --choices.
    #[test]
    fn evil_maps_are_names_only() {
        let with = |maps: &str| Settings {
            evil_maps: maps.into(),
            ..Settings::default()
        };
        for ok in ["", "all", "E1M1", " E1M1, E2M1 ", "e1m1,all"] {
            assert!(with(ok).check().is_ok(), "{ok:?}");
        }
        for bad in [
            "E1M1;restart=on",
            "MAP99X",
            "all;play=continuous",
            "E1M1|all",
        ] {
            assert!(with(bad).check().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn settings_checked() {
        assert!(Settings::default().check().is_ok());
        assert!(Settings {
            map: "MAP99X".into(),
            ..Settings::default()
        }
        .check()
        .is_err());
        assert!(Settings {
            skill: 6,
            ..Settings::default()
        }
        .check()
        .is_err());
        assert!(Settings {
            wad: "/etc/passwd".into(),
            ..Settings::default()
        }
        .check()
        .is_err());
        assert!(Settings {
            wad: "doom".into(),
            map: "E1M1".into(),
            ..Settings::default()
        }
        .check()
        .is_ok());
        assert!(Settings {
            mode: "chaos".into(),
            ..Settings::default()
        }
        .check()
        .is_err());
        assert!(Settings {
            mode: "neuro".into(),
            neuro_url: "http://x".into(),
            ..Settings::default()
        }
        .check()
        .is_err());
    }

    #[test]
    fn settings_make_watch_args() {
        let a = (Settings {
            skill: 4,
            seed: Some(7),
            mode: "neuro".into(),
            ..Settings::default()
        })
        .args("127.0.0.1:1");
        let line = a.join(" ");
        assert!(line.starts_with("watch doom2 MAP01 --fight 4 --mortal --lives unlimited --seed 7 --episode --title --stream right --ultra-after 3 --ultra-back 5 --ultra-speed 0.5 --workers 8 --neuro ws://127.0.0.1:8000"), "{line}");
        assert!(line.ends_with("--control 127.0.0.1:1"), "{line}");
        let none = (Settings {
            skill: 0,
            mortal: false,
            muted: true,
            ..Settings::default()
        })
        .args("127.0.0.1:1")
        .join(" ");
        assert!(
            !none.contains("--fight")
                && !none.contains("--mortal")
                && none.contains("--seed random"),
            "{none}"
        );
        // (muted by a command once it's up, not --mute: that takes the sound away for the run)
        assert!(!none.contains("--mute"), "{none}");
    }

    #[test]
    fn tokens_compared() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
        assert_eq!(new_token().len(), 32);
        assert_ne!(new_token(), new_token());
    }

    #[test]
    fn partial_settings_take_defaults() {
        let s: Settings =
            serde_json::from_str(r#"{"map":"E1M1","wad":"doom"}"#).unwrap_or_default();
        assert_eq!(
            (s.wad.as_str(), s.map.as_str(), s.skill),
            ("doom", "E1M1", 3)
        );
    }
}
