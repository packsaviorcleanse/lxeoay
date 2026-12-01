// 📡 Signals → https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! The watcher under the stream console (`watch --control ADDR`, docs/CONSOLE.md): the
//! console's commands applied at the top of a frame, as the window's own keys are; the game's
//! state, log and events sent back. A child of the viewer for `Watch`'s insides.

use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::{Duration, Instant};

use super::{enter_level, load_level, Rect, Watch, WatchOptions, GAME, H, MAP, W};
use crate::console::game::Link;
use crate::console::{Command, FromGame, GameState, NeuroState};
use crate::wad::Wad;

/// a line to Evil from the console: at most this long (her context is precious)
const SAY_MAX: usize = 300;

/// the window's pictures sent this often
const VIEW_EVERY: Duration = Duration::from_millis(500);
/// a page's asking for pictures holds this long (the console says again while it goes on)
const VIEWS_HOLD: Duration = Duration::from_secs(3);

/// A picture to send, by name.
/// the pictures waiting to be made PNGs, at most: a round of them (the stream's, the game's)
const PICTURES_WAITING: usize = 4;

enum Picture {
    /// pixels as RGB
    Rgb(&'static str, usize, usize, Vec<u8>),
    /// the game's own frame: palette indices, and the palette (RGB, 256 of them)
    Indexed(&'static str, usize, usize, Vec<u8>, Vec<u8>),
}

/// The link and what's been sent over it.
pub(super) struct Console {
    link: Link,
    /// to the thread that makes the pictures PNGs (not the window's: it'd stall a frame)
    pictures: SyncSender<Picture>,
    last_view: Option<Instant>,
    /// the pictures a page is showing, and till when they're wanted (`Command::Views`)
    wanted: Vec<String>,
    wanted_until: Option<Instant>,
    /// her log's lines sent so far
    shown: usize,
    /// (map, dead, exited) as last told: what's changed is an event
    told: (String, bool, bool),
    /// orders given before the level had begun (what the console starts her with): done once
    /// it has
    held: Vec<(String, Option<String>)>,
}

impl Console {
    pub(super) fn connect(addr: &str, wad: &str, map: &str, w: &Wad) -> Result<Console, String> {
        let link = Link::connect(addr, wad, map, maps(w))?;
        // (a few at most waiting: with the PNGs or the link behind, a picture is dropped, not
        // kept, megabytes each, for a page that will be sent a newer one anyway)
        let (pictures, todo) = sync_channel::<Picture>(PICTURES_WAITING);
        let out = link.sender();
        std::thread::spawn(move || {
            for picture in todo {
                let (name, png) = match picture {
                    Picture::Rgb(name, w, h, rgb) => (name, png(w, h, &rgb, None)),
                    Picture::Indexed(name, w, h, px, palette) => {
                        (name, png(w, h, &px, Some(&palette)))
                    }
                };
                if let Some(png) = png
                    && out
                        .send(FromGame::View {
                            name: name.to_string(),
                            png: crate::console::base64(&png),
                        })
                        .is_err()
                {
                    return;
                }
            }
        });
        Ok(Console {
            link,
            pictures,
            last_view: None,
            wanted: Vec::new(),
            wanted_until: None,
            shown: 0,
            told: (String::new(), false, false),
            held: Vec::new(),
        })
    }

    /// The stream's window as drawn (`px`, `w` by `h`), at half its size: what OBS shows.
    pub(super) fn stream_view(&mut self, px: &[u32], w: usize, h: usize) {
        let (hw, hh) = (w / 2, h / 2);
        let mut rgb = Vec::with_capacity(hw * hh * 3);
        for y in 0..hh {
            for x in 0..hw {
                let at = [
                    (2 * y) * w + 2 * x,
                    (2 * y) * w + 2 * x + 1,
                    (2 * y + 1) * w + 2 * x,
                    (2 * y + 1) * w + 2 * x + 1,
                ];
                for shift in [16, 8, 0] {
                    let sum: u32 = at.iter().map(|&i| (px[i] >> shift) & 0xff).sum();
                    rgb.push((sum / 4) as u8);
                }
            }
        }
        let _ = self.pictures.try_send(Picture::Rgb("stream", hw, hh, rgb));
    }

    /// The pictures sent: due again in VIEW_EVERY.
    pub(super) fn viewed(&mut self) {
        self.last_view = Some(Instant::now());
    }

    /// Whether a page is showing this picture.
    pub(super) fn wants(&self, name: &str) -> bool {
        self.wanted_until.is_some_and(|t| Instant::now() < t)
            && self.wanted.iter().any(|w| w == name)
    }

    /// The pictures are due again, and a page is showing one.
    pub(super) fn views_due(&self) -> bool {
        ["map", "game", "stream"].iter().any(|n| self.wants(n))
            && self.last_view.is_none_or(|t| t.elapsed() >= VIEW_EVERY)
    }

    /// The window as drawn (`px`, the whole of it) and the game's frame (palette indices, and
    /// the palette): the map side and the game's view sent, every so often. The game's own frame
    /// as it is (a few times smaller as a PNG than the window's scaled copy of it).
    pub(super) fn views(
        &mut self,
        px: &[u32],
        frame: Option<&(usize, usize, Vec<u8>)>,
        palette: &[u32],
    ) {
        if !self.views_due() {
            return;
        }
        self.viewed();
        // (the map as she knows it and the panel under it: the window's right side)
        if self.wants("map") {
            let right: Rect = (MAP.0, 0, W - MAP.0, H);
            let _ = self
                .pictures
                .try_send(Picture::Rgb("map", right.2, right.3, crop(px, right)));
        }
        self.game_view(px, frame, palette);
    }

    /// The game's frame (palette indices, and the palette), if a page is showing it; none yet,
    /// the window's part where it's drawn.
    pub(super) fn game_view(
        &mut self,
        px: &[u32],
        frame: Option<&(usize, usize, Vec<u8>)>,
        palette: &[u32],
    ) {
        if !self.wants("game") {
            return;
        }
        let game = match frame {
            Some((w, h, f)) => Picture::Indexed(
                "game",
                *w,
                *h,
                f.clone(),
                palette
                    .iter()
                    .take(256)
                    .flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8])
                    .collect(),
            ),
            None => Picture::Rgb("game", GAME.2, GAME.3, crop(px, GAME)),
        };
        let _ = self.pictures.try_send(game);
    }

    /// The pictures a page is showing, for a while (`Command::Views`).
    pub(super) fn want(&mut self, names: Vec<String>) {
        self.wanted = names;
        self.wanted_until = Some(Instant::now() + VIEWS_HOLD);
    }

    /// The link itself (a co-op game's, which has its own players and commands).
    pub(super) fn link(&mut self) -> &mut Link {
        &mut self.link
    }

    /// A new level: her log starts again (a new agent's).
    pub(super) fn new_level(&mut self) {
        self.shown = 0;
    }
}

/// What the window's loop is to do after the console's commands.
pub(super) enum Frame {
    Go,
    Quit,
    /// another level of the WAD (`carry`: what she has, else as the run started)
    Goto {
        map: String,
        carry: bool,
    },
}

/// A part of the window, as RGB.
fn crop(px: &[u32], (x0, y0, w, h): Rect) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 3);
    for y in y0..y0 + h {
        for &p in &px[y * W + x0..y * W + x0 + w] {
            out.extend([(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
    }
    out
}

/// Pixels as a PNG: RGB, or palette indices with their `palette` (fast to make: they're sent
/// twice a second).
fn png(w: usize, h: usize, px: &[u8], palette: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, u32::try_from(w).ok()?, u32::try_from(h).ok()?);
        match palette {
            Some(p) => {
                enc.set_color(png::ColorType::Indexed);
                enc.set_palette(p.to_vec());
            }
            None => enc.set_color(png::ColorType::Rgb),
        }
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(px).ok()?;
    }
    Some(out)
}

/// The WAD's levels, in its order (E1M1 ..., MAP01 ...).
pub(super) fn maps(w: &Wad) -> Vec<String> {
    w.level_names()
}

/// The console's other level, in the same game process: the map made ready first, so one that
/// can't be (no such level in the WAD) leaves her playing on where she is, told why.
pub(super) fn goto(
    mut watch: Watch,
    game: Option<(&Wad, &WatchOptions)>,
    map: &str,
    carry: bool,
) -> Result<Watch, String> {
    let map = map.trim().to_uppercase();
    let Some((w, o)) = game else {
        watch
            .agent
            .x_mut()
            .log
            .push("console: no other level here".into());
        return Ok(watch);
    };
    match load_level(w, &map, o) {
        Ok(loaded) => {
            let carried = carry.then(|| watch.engine.loadout());
            let mut next = enter_level(watch, w, o, &map, loaded, carried)?;
            if let Some(p) = next.present.as_mut() {
                // (the console's level, played now whatever was on)
                p.stage = super::present::Stage::Level;
            }
            next.agent.x_mut().log.push(format!(
                "console: on to {map}{}",
                if carry { ", what she had carried" } else { "" }
            ));
            Ok(next)
        }
        Err(e) => {
            watch
                .agent
                .x_mut()
                .log
                .push(format!("console: not to {map}: {e}"));
            Ok(watch)
        }
    }
}

impl Watch {
    /// An action as if Evil's, from the console (`Command::Order`), and what came of it logged.
    fn order(&mut self, action: &str, data: Option<&str>) {
        let lines = match (self.neuro.as_mut(), self.obs.as_ref()) {
            (Some(n), Some(obs)) => {
                let (ok, msg) = n.console_action(&mut self.agent, obs, action, data);
                vec![
                    format!(
                        ">> ({}) {action} {}",
                        n.director.console_name,
                        data.unwrap_or("")
                    ),
                    format!(
                        "<< {}{}",
                        if ok { "" } else { "FAILED: " },
                        msg.lines().next().unwrap_or("")
                    ),
                ]
            }
            (None, _) => vec!["console: not directed by Neuro: no orders to give".into()],
            (_, None) => vec!["console: the game hasn't started yet".into()],
        };
        self.agent.x_mut().log.extend(lines);
    }

    /// The console's commands carried out; what's new sent to it; what the loop's to do.
    pub(super) fn console_frame(&mut self) -> Frame {
        let Some(mut c) = self.console.take() else {
            return Frame::Go;
        };
        let mut frame = Frame::Go;
        if self.obs.is_some() {
            for (action, data) in std::mem::take(&mut c.held) {
                self.order(&action, data.as_deref());
            }
        }
        // (till one that ends the frame: another level or quitting; what's after it waits for the
        // next frame, the level it's for then the one there)
        while matches!(frame, Frame::Go) {
            let Some(cmd) = c.link.command() else { break };
            match cmd {
                Command::Pause => self.paused = true,
                Command::Views { names } => {
                    c.wanted = names;
                    c.wanted_until = Some(Instant::now() + VIEWS_HOLD);
                }
                Command::Resume => self.paused = false,
                Command::Speed { x } => self.speed = x.clamp(0.25, 16.0),
                Command::Mute { on } => self.muted = on,
                Command::RestartLevel => {
                    // (as she'd ask for it, no life spent: the console's call, told her as
                    // theirs; from any screen, the level's again, Doom's own screens with it)
                    self.engine.restart(true);
                    self.agent.start_over();
                    self.controls = None;
                    if let Some(p) = self.present.as_mut() {
                        p.stage = super::present::Stage::Level;
                    }
                    let tic = self.engine.tic;
                    if let Some(f) = self.feed.as_mut() {
                        f.director.console_restarted(tic);
                    }
                    if let Some(n) = self.neuro.as_mut() {
                        n.director.console_restarted(tic);
                    }
                    self.agent
                        .x_mut()
                        .log
                        .push("console: the level restarted".into());
                }
                Command::NeuroReconnect => match self.neuro.as_mut() {
                    Some(n) => {
                        n.reconnect();
                        self.agent
                            .x_mut()
                            .log
                            .push("console: reconnecting to Neuro".into());
                    }
                    None => self
                        .agent
                        .x_mut()
                        .log
                        .push("console: not directed by Neuro: nothing to reconnect".into()),
                },
                Command::GotoMap { map, carry } => frame = Frame::Goto { map, carry },
                Command::Volume { sfx, music, master } => {
                    self.engine.set_volume(sfx, music, master)
                }
                Command::Lock { settings } => match self.neuro.as_mut() {
                    Some(n) => n.set_locked(&settings),
                    None => self
                        .agent
                        .x_mut()
                        .log
                        .push("console: not directed by Neuro: no settings to lock".into()),
                },
                Command::Picture {
                    brightness,
                    fov,
                    flash_red,
                    flash_gold,
                    flash_green,
                } => {
                    if let Some(b) = brightness {
                        super::set_brightness(b);
                    }
                    super::set_flashes([flash_red, flash_gold, flash_green]);
                    self.set_palette();
                    if let Some(f) = fov {
                        self.engine.set_fov(f);
                    }
                }
                Command::ConsoleName { name } => {
                    if let Some(f) = self.feed.as_mut() {
                        f.director.console_name.clone_from(&name);
                    }
                    if let Some(n) = self.neuro.as_mut() {
                        n.director.console_name = name;
                    }
                }
                Command::Forcing {
                    idle,
                    ask,
                    next,
                    instinct,
                    answers,
                    quiet,
                } => match self.neuro.as_mut() {
                    Some(n) => {
                        n.set_forcing(idle, ask, next);
                        // (the old form of the instinct lock: only ever locks)
                        if instinct == Some(false) {
                            let mut l = n.locked();
                            l.push("instinct".into());
                            n.set_locked(&l);
                        }
                        if let Some(secs) = answers {
                            n.set_answer_wait(secs);
                        }
                        if let Some(q) = quiet {
                            n.set_next_silent(q);
                        }
                    }
                    None => self
                        .agent
                        .x_mut()
                        .log
                        .push("console: not directed by Neuro: nothing to force".into()),
                },
                Command::God { on } => {
                    self.engine.set_god(on);
                    self.agent.x_mut().log.push(format!(
                        "console: god mode {}",
                        if on { "on" } else { "off" }
                    ));
                }
                Command::Say { text } => {
                    let text: String = text.trim().chars().take(SAY_MAX).collect();
                    let line = match self.neuro.as_mut() {
                        Some(n) if !text.is_empty() => {
                            n.say(&text);
                            format!("console to Evil: {text}")
                        }
                        Some(_) => "console: nothing to say".into(),
                        None => "console: not directed by Neuro: no one to tell".into(),
                    };
                    self.agent.x_mut().log.push(line);
                }
                Command::Order { action, data } => {
                    // (before the level's begun, with Neuro to direct her: kept till it has)
                    if self.neuro.is_some() && self.obs.is_none() {
                        c.held.push((action, data));
                    } else {
                        self.order(&action, data.as_deref());
                    }
                }
                Command::ExitLevel { secret } => {
                    let line = if self.engine.exit_level(secret) {
                        format!(
                            "console: out by the {}exit",
                            if secret { "secret " } else { "" }
                        )
                    } else {
                        "console: this engine can't leave a level by itself".into()
                    };
                    self.agent.x_mut().log.push(line);
                }
                Command::Sizes { chat, map } => {
                    if let Some(st) = self.stream.as_mut() {
                        st.chat_height = usize::try_from(chat).unwrap_or(0);
                        st.map_height = usize::try_from(map).unwrap_or(0);
                    }
                }
                Command::Column { hide } => match self.stream.as_mut() {
                    Some(st) => st.hidden = hide,
                    None => self
                        .agent
                        .x_mut()
                        .log
                        .push("console: not the stream's window: no column".into()),
                },
                Command::Panel { side } => {
                    match (self.stream.as_mut(), super::StreamSide::parse(&side)) {
                        (Some(st), Some(s)) => st.side = s,
                        (None, _) => self
                            .agent
                            .x_mut()
                            .log
                            .push("console: not the stream's window: no column to move".into()),
                        (_, None) => self
                            .agent
                            .x_mut()
                            .log
                            .push(format!("console: no side \"{side}\" (left, right)")),
                    }
                }
                Command::Choices { spec } => {
                    let line = match spec {
                        None => {
                            self.choices = crate::control::game::Choices::none();
                            "console: no game hers to start".to_string()
                        }
                        Some(spec) => {
                            let started = (self.map_name.clone(), self.engine.skill(), false);
                            match crate::control::game::Choices::parse(
                                &spec,
                                &self.wad_maps,
                                (&started.0, started.1, started.2),
                            ) {
                                Ok(c) => {
                                    self.choices = c;
                                    format!("console: hers to start: {spec}")
                                }
                                Err(e) => format!("console: not hers to start: {e}"),
                            }
                        }
                    };
                    self.agent.x_mut().log.push(line);
                }
                Command::Begin => match self.present.take() {
                    Some(mut p) => {
                        p.begin(self);
                        self.present = Some(p);
                        self.agent
                            .x_mut()
                            .log
                            .push("console: begun from the title card".into());
                    }
                    None => self
                        .agent
                        .x_mut()
                        .log
                        .push("console: Doom's own screens are off: nothing to begin".into()),
                },
                Command::Quit => frame = Frame::Quit,
                Command::Camera { .. } => self
                    .agent
                    .x_mut()
                    .log
                    .push("console: one player: no camera to switch".into()),
            }
        }
        if let Some(why) = c.link.lost() {
            self.agent
                .x_mut()
                .log
                .push(format!("console: the link's gone ({why}); playing on"));
        }
        // (her log since: a new agent, a new level's or a restart's, starts it again)
        let log = &self.agent.x().log;
        if log.len() < c.shown {
            c.shown = 0;
        }
        if log.len() > c.shown {
            c.link.send(FromGame::Log {
                lines: log[c.shown..].to_vec(),
            });
            c.shown = log.len();
        }
        let now = (
            self.map_name.clone(),
            self.engine.dead(),
            self.engine.exited(),
        );
        if now.0 != c.told.0 {
            c.link.send(FromGame::Event {
                what: format!("level {}", now.0),
            });
        }
        if now.1 && !c.told.1 {
            c.link.send(FromGame::Event {
                what: "died".into(),
            });
        }
        if now.2 && !c.told.2 {
            c.link.send(FromGame::Event {
                what: "exited".into(),
            });
        }
        c.told = now;
        if c.link.state_due() {
            c.link.send(FromGame::State(Box::new(self.console_state())));
        }
        self.console = Some(c);
        frame
    }

    fn console_state(&mut self) -> GameState {
        let t = self.engine.tally();
        let mut s = GameState {
            map: self.map_name.clone(),
            seconds: self.engine.tic as f64 / crate::domain::TICRATE,
            items: t[0],
            kills: t[1],
            secrets: t[2],
            dead: self.engine.dead(),
            exited: self.engine.exited(),
            paused: self.paused,
            speed: self.speed,
            // (no sound at all, as a headless or --mute game has, is muted too)
            muted: self.muted || !self.sound,
            god: self.engine.god(),
            screen: match &self.present {
                Some(p) => p
                    .label(self.engine.screen().is_some_and(|s| s.menu))
                    .to_string(),
                None if self.engine.exited() => "exited".into(),
                None if self.engine.dead() => "dead".into(),
                None => "level".into(),
            },
            volume: self.engine.volume(),
            brightness: super::brightness(),
            fov: self.engine.fov(),
            flashes: super::flashes(),
            chat_box: self
                .stream
                .as_ref()
                .and_then(super::stream::Stream::chat_box)
                .map(|(x, y, w, h)| [x, y, w, h]),
            ..GameState::default()
        };
        if let Some(o) = &self.obs {
            s.health = o.health.unwrap_or(0.0).round() as i32;
            s.armor = o.armor.unwrap_or(0.0).round() as i32;
            let ammo = |slot: i32| {
                o.ammo
                    .iter()
                    .flatten()
                    .find(|(k, _)| *k == slot)
                    .map_or(0, |(_, n)| *n)
            };
            s.ammo = [ammo(2), ammo(3), ammo(5), ammo(6)];
            s.keys = o
                .keys
                .unwrap_or_default()
                .iter()
                .map(|k| format!("{k:?}"))
                .collect();
        }
        (s.mode, s.doing) = if let Some(n) = &self.neuro {
            let (url, connected, who) = n.link_state();
            s.neuro = Some(NeuroState {
                url: url.to_string(),
                connected,
                who: who.to_string(),
            });
            ("neuro".into(), n.director.doing(&self.agent))
        } else if let Some(f) = &self.feed {
            ("orders file".into(), f.director.doing(&self.agent))
        } else {
            (
                "bot".into(),
                self.agent
                    .x()
                    .current
                    .as_ref()
                    .map_or_else(|| "-".into(), |o| o.label.clone()),
            )
        };
        // (Evil's side: her settings, question, why, what she's been told and done)
        if let Some(obs) = self.obs.clone() {
            if let Some(n) = self.neuro.as_mut() {
                let mut e = n.console_lines();
                n.director.console_view(&mut self.agent, &obs, true, &mut e);
                s.evil = Some(e);
            } else if let Some(f) = self.feed.as_mut() {
                let mut e = crate::console::EvilState::default();
                f.director.console_view(&mut self.agent, &obs, true, &mut e);
                s.evil = Some(e);
            }
        }
        s
    }
}
