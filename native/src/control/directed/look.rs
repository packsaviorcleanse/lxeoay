// 📡 Signals → https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! The bot's own opinion, and her eyes.
//!
//! The pick: what she'd do next left to herself (the explorer's best objective she has a way
//! to; leaving is never its choice while anything else is left, as on her own), under the id a
//! commander would order it by, with why in a few words. Lists mark it, a failed order says what
//! would do instead, and with no order for a while it's suggested. (Suggestions were hers to
//! turn off once, `hints`; they're always given now: they're named as suggestions, and hers to
//! leave.)
//!
//! The look: what's round her now as a player's eyes give it: the room, what it leads to, the
//! monsters, pickups, doors, switches and barrels in sight, what she's heard, and the pick.

use crate::control::objective_id::{self, WireId};
use crate::domain::BARREL_HEIGHT;
use std::collections::{BTreeMap, BTreeSet};

use super::Event;
use super::ListedExits;
use super::{
    called, compass, entries_of, explores, id_of, lock_name, some, weapon_name, Director, Entry,
    Places, Topic, SMALL,
};
use crate::domain::{heading, Observation};
use crate::geom::{dist, Point};
use crate::knowledge::explorer::{Kind, Objective};
use crate::los::Body;
use crate::navigator::{MAX_STEP, PLAYER_HEIGHT};
use crate::play::Agent;

/// the pick: the best this many of the explorer's objectives tried for a way there
const PICK_TRIES: usize = 6;
/// with no order this long (tics), the pick is suggested, quietly...
const NUDGE_QUIET: i64 = 30 * 35;
/// ...and this long, once more, to be heard
const NUDGE_LOUD: i64 = 60 * 35;
/// a look: this many of each kind of thing at most, the nearest
const LOOK_MAX: usize = 6;
/// ...nothing further off than this (a door across an open level isn't "round her")
const LOOK_FAR: f64 = 2048.0;
/// a monster seen within this (tics) is in sight; within the second, about though out of sight
const IN_SIGHT: i64 = 35;
const LATELY: i64 = 30 * 35;
/// a key's objective is where she'd touch it from: the key itself is within this of it
const KEY_NEAR: f64 = 64.0;
/// things of a kind this near each other are in one place, for the look
const SAME_PLACE: f64 = 64.0;
/// how tall a pickup is, for whether she sees one (a barrel: `BARREL_HEIGHT`)
const PICKUP_HEIGHT: f64 = 16.0;

#[derive(Clone, Copy)]
pub(crate) enum TravelAction {
    Go,
    Exit,
}
impl TravelAction {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Go => "doom_go",
            Self::Exit => "doom_exit",
        }
    }
}

/// Actions the SDK has actually registered for travel in the current phase.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TravelMenu {
    pub go: bool,
    pub exit: bool,
}

/// What the bot would do next, as a commander would order it.
#[derive(Clone, Debug)]
pub struct Pick {
    /// what to go to, press or explore
    pub id: String,
    pub why: String,
    pub at: Point,
}

impl Pick {
    fn action(&self) -> TravelAction {
        if objective_id::is_exit(&self.id) {
            TravelAction::Exit
        } else {
            TravelAction::Go
        }
    }
}

/// A list as she reads it.
pub struct Listing {
    /// a line each, the pick's marked
    pub lines: Vec<String>,
    /// the pick, when it's none of the lines
    pub pick: Option<String>,
    /// explored areas left out
    pub hidden: usize,
    /// how many there were to list
    pub known: usize,
}

impl Director {
    /// What she'd do next left to herself, if anything.
    pub fn pick(&mut self, agent: &mut Agent, obs: &Observation) -> Option<Pick> {
        let mut open = self.open_objectives(agent, obs, ListedExits::IncludeHeld);
        // (everything the level counts done: the way out first)
        if self.tally.complete()
            && let Some(e) = open.iter().find(|o| o.kind == Kind::Exit)
        {
            return Some(self.pick_of(agent, obs, e, "everything's done: the way out".into()));
        }
        // (her goal: the way out first where that's it; else what it's after, in the order the
        // explorer had them)
        let focus =
            Some(self.focus_now()).filter(|f| *f != crate::knowledge::explorer::Focus::None);
        let things = self.preferred_things(obs);
        if self.goal == Some(super::goal::Goal::Out)
            && let Some(e) = open.iter().find(|o| o.kind == Kind::Exit)
        {
            return Some(self.pick_of(agent, obs, e, "your goal: the way out".into()));
        }
        if let Some(f) = focus {
            open.sort_by_key(|o| !f.wants(o, &things));
        }
        // (not a pickup she takes by herself on the way or while she waits: nothing to choose;
        // nor a wall to search with every secret found)
        let spares = agent.x().spares.clone();
        let secrets_done = self.secrets_done();
        let choice = open
            .iter()
            .filter(|o| !matches!(o.kind, Kind::Exit | Kind::Barrel))
            .filter(|o| !(secrets_done && matches!(o.kind, Kind::Wall | Kind::Secret)))
            // (...unless it's what she's said to prefer: then it's the choice)
            .filter(|o| {
                o.thing
                    .is_none_or(|t| !spares.contains(&t) || things.contains(&t))
            })
            .take(PICK_TRIES)
            // (nor what a barrel stopped her getting to, the barrel still there)
            .find(|o| !agent.x().barrel_blocked(o, obs) && self.advised_way(agent, obs, o));
        // (cut short: no saying there's nothing else in reach on a search not made)
        if choice.is_none() && agent.x().search_maxed(obs.tic) {
            return None;
        }
        // (another look somewhere is the least of what's left: a way out she knows comes first)
        let exit = open.iter().find(|o| o.kind == Kind::Exit);
        match choice {
            Some(o) if o.kind == Kind::Recheck && exit.is_some() => exit
                .map(|e| self.pick_of(agent, obs, e, "the way out: only another look left".into())),
            Some(o) if focus.is_some_and(|f| f.wants(o, &things)) => {
                // (by which of the two: what she prefers, or what her goal's after)
                let whose = if self.prefers() {
                    "you prefer"
                } else {
                    "your goal"
                };
                Some(self.pick_of(agent, obs, o, format!("{whose}: {}", why(o))))
            }
            Some(o) => Some(self.pick_of(agent, obs, o, why(o))),
            // (nothing else she has a way to: the way out, if she knows one)
            None => open
                .iter()
                .find(|o| o.kind == Kind::Exit)
                .map(|o| self.pick_of(agent, obs, o, "nothing else left in reach".into())),
        }
    }

    /// Ranking is cached and is also used for autonomous choices. Check only a
    /// suggestion's subject against this seat's current knowledge before presenting it.
    fn suggested_pick(&mut self, agent: &mut Agent, obs: &Observation) -> Option<Pick> {
        let pick = self.pick(agent, obs)?;
        self.can_suggest(agent, obs, &pick).then_some(pick)
    }

    pub(super) fn can_suggest(&self, agent: &Agent, obs: &Observation, pick: &Pick) -> bool {
        if matches!(pick.action(), TravelAction::Exit) {
            return self.can_suggest_exit(agent);
        }
        if self.travel_menu.is_some_and(|m| !m.go) {
            return false;
        }
        if let Some(WireId::Thing(kind, id)) = WireId::parse(&pick.id) {
            if kind == "item" || kind == "key" {
                return obs
                    .things
                    .iter()
                    .flatten()
                    .find(|t| t.id == id)
                    .is_some_and(|t| Self::listable_pickup(agent, obs, t));
            }
            return agent
                .player()
                .is_some_and(|p| p.known_monsters().iter().any(|m| m.0 == id));
        }
        // Areas and fixed geometry come from this seat's map-scoped ranking.
        true
    }

    fn can_suggest_exit(&self, agent: &Agent) -> bool {
        self.travel_menu.is_none_or(|m| m.exit)
            && !self.policy.deathmatch
            && agent.x().exit_seen_this_life()
    }

    /// An objective as a pick, under the id it's listed by: something to explore by its area,
    /// a key by the key lying there, the rest by its own id.
    pub(super) fn pick_of(
        &mut self,
        agent: &Agent,
        obs: &Observation,
        o: &Objective,
        why: String,
    ) -> Pick {
        let area = (explores(o) && o.kind != Kind::Key && o.thing.is_none() && o.trigger.is_none())
            .then(|| self.area_at(agent, o.goal))
            .flatten();
        let key = (o.kind == Kind::Key && o.thing.is_none())
            .then(|| {
                obs.things
                    .iter()
                    .flatten()
                    .filter(|t| t.category == "Key")
                    .map(|t| (dist((t.x, t.y), o.goal), t.id))
                    .filter(|(d, _)| *d <= KEY_NEAR)
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, id)| WireId::Thing("key", id).to_string())
            })
            .flatten();
        Pick {
            id: area.or(key).unwrap_or_else(|| id_of(o)),
            why,
            at: o.goal,
        }
    }

    /// The pick in a line ("door-l40: door not tried (N 210)").
    /// Is there a way to o, for advice only (a suggestion, a spot to start an area from)? Not
    /// looked for once a search this tic has used up its whole budget: one that finds nothing
    /// goes through 20,000 steps of the plan, and six candidates one after another, each with
    /// none, held the game two seconds (Doom II MAP15, the first order after a restart: the
    /// map known from the life before, its doors shut on her again, nothing yet remembered as
    /// having no way). The next asking, a tic on, takes up where this left off: what had no
    /// way is remembered then.
    pub(super) fn advised_way(&self, agent: &mut Agent, obs: &Observation, o: &Objective) -> bool {
        !agent.x().search_maxed(obs.tic) && agent.x_mut().route_to(o, obs).is_some()
    }

    /// ...and, the pick something else, the way out she knows of after it ("; exit known:
    /// exit-l907 (N 144)"): said every time, so that going on is a choice she's making. (End
    /// to end, E2M4 and E2M5: the exit found, and minutes more of what little was left.)
    pub fn pick_line(&mut self, agent: &mut Agent, obs: &Observation) -> Option<String> {
        self.read(agent, |d, a| d.render_pick_line(a, obs))
    }

    fn render_pick_line(&mut self, agent: &mut Agent, obs: &Observation) -> Option<String> {
        let p = self.suggested_pick(agent, obs)?;
        let line = self.describe_pick(&p, obs);
        if objective_id::is_exit(&p.id) || !self.can_suggest_exit(agent) {
            return Some(line);
        }
        let exit = self.entries(agent, obs, Topic::Exits).into_iter().next();
        Some(match exit {
            Some(e) => {
                let e = Entry {
                    what: String::new(),
                    ..e
                };
                format!("{line}; exit known: {}", self.describe(&e, obs))
            }
            None => line,
        })
    }

    pub(super) fn describe_pick(&self, p: &Pick, obs: &Observation) -> String {
        // (a thing by what it is too: its id doesn't say)
        let thing = WireId::parse(&p.id)
            .and_then(WireId::thing)
            .and_then(|n| obs.things.iter().flatten().find(|t| t.id == n));
        let description = self.describe(
            &Entry {
                id: p.id.clone(),
                what: match thing {
                    Some(t) => format!("{}, {}", called(t.name), p.why),
                    None => p.why.clone(),
                },
                at: p.at,
            },
            obs,
        );
        if self.travel_menu.is_some() {
            format!("{description} ({})", p.action().name())
        } else {
            description
        }
    }

    /// A list for her to read: `max` lines at most, the pick marked with why; under the areas,
    /// given apart when it's none of them (a door, a switch).
    pub fn listing(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        topic: Topic,
        all: bool,
        max: usize,
    ) -> Listing {
        self.listing_with(agent, obs, topic, all, max, true)
    }

    /// A forced decision already carries the action names alongside this list.
    pub(crate) fn listing_with(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        topic: Topic,
        all: bool,
        max: usize,
        name_action: bool,
    ) -> Listing {
        self.read(agent, |d, a| {
            d.render_listing(a, obs, topic, all, max, name_action)
        })
    }

    fn render_listing(
        &mut self,
        agent: &mut Agent,
        obs: &Observation,
        topic: Topic,
        all: bool,
        max: usize,
        name_action: bool,
    ) -> Listing {
        let (entries, hidden) = self.brief(agent, obs, topic, all);
        let pick = (topic != Topic::Monsters)
            .then(|| self.suggested_pick(agent, obs))
            .flatten();
        // (what instinct leaves alone for the deaths it's cost, said on its line: hers to go
        // for all the same, knowing)
        let died: BTreeMap<String, usize> = if topic == Topic::Monsters {
            BTreeMap::new()
        } else {
            self.open_objectives(agent, obs, ListedExits::AsOffered)
                .iter()
                .map(|o| (id_of(o), Self::deaths_at(agent, o)))
                .filter(|(_, n)| *n > 0)
                .collect()
        };
        let mut marked = false;
        let lines = entries
            .iter()
            .take(max)
            .map(|e| {
                let line = self.describe(e, obs);
                let line = match died.get(&e.id) {
                    Some(1) => format!("{line}, died there once"),
                    Some(n) => format!("{line}, died there {n} times"),
                    None => line,
                };
                match pick.as_ref().filter(|p| p.id == e.id) {
                    Some(p) => {
                        marked = true;
                        if name_action && self.travel_menu.is_some() {
                            format!("{line} (suggested: {}, {})", p.action().name(), p.why)
                        } else {
                            format!("{line} (suggested: {})", p.why)
                        }
                    }
                    None => line,
                }
            })
            .collect();
        Listing {
            lines,
            // (apart only under the list that asks "where next": a list of items or switches
            // without it in is answer enough)
            pick: pick
                .filter(|_| !marked && topic == Topic::Areas)
                .map(|p| self.describe_pick(&p, obs)),
            hidden,
            known: entries.len(),
        }
    }

    /// An order that couldn't get to `at`: what's untried nearest it, as a sentence ("" if
    /// nothing is). The way to something out of reach is most likely by what's
    /// nearest it that she hasn't tried.
    pub(super) fn toward(&mut self, agent: &mut Agent, obs: &Observation, at: Point) -> String {
        let open = self.open_objectives(agent, obs, ListedExits::AsOffered);
        let nearest = |f: &dyn Fn(&Objective) -> bool| {
            open.iter()
                .filter(|o| dist(o.goal, at) > 1.0 && f(o))
                .min_by(|a, b| dist(a.goal, at).total_cmp(&dist(b.goal, at)))
        };
        // (what would show her a way there: ground she hasn't seen, a door or switch not tried;
        // nearest it first. Else whatever's untried nearest it: walls to search, another look)
        let (o, what) = match nearest(&|o| {
            matches!(
                o.kind,
                Kind::Frontier | Kind::Room | Kind::Door | Kind::Switch | Kind::Teleporter
            )
        }) {
            Some(o) => (o, "Explore toward it: nearest unseen"),
            None => match nearest(&|o| !matches!(o.kind, Kind::Exit | Kind::Barrel | Kind::Item)) {
                Some(o) => (o, "Nearest untried to it"),
                None => return String::new(),
            },
        };
        let p = self.pick_of(agent, obs, o, String::new());
        if !self.can_suggest(agent, obs, &p) {
            return String::new();
        }
        let e = Entry {
            id: p.id,
            what: String::new(),
            at: p.at,
        };
        let what = if what.ends_with("unseen") && matches!(o.kind, Kind::Door | Kind::Switch) {
            "Explore toward it: nearest untried"
        } else {
            what
        };
        format!(" {what}: {}.", self.describe(&e, obs))
    }

    /// An order that found nothing to do: the pick, as a sentence ("" if none).
    pub(super) fn instead(&mut self, agent: &mut Agent, obs: &Observation) -> String {
        let Some(p) = self.pick_line(agent, obs) else {
            return String::new();
        };
        self.nudged = self.nudged.max(1); // (said: not suggested again the same moment)
        format!(" Suggested: {p}.")
    }

    /// Waiting on an order for `idle` tics: the pick suggested, once quietly, once to be heard
    pub(super) fn nudge(&mut self, agent: &mut Agent, obs: &Observation, idle: i64) {
        let at = match self.nudged {
            0 => NUDGE_QUIET,
            1 => NUDGE_LOUD,
            _ => return,
        };
        if idle < at || obs.health.unwrap_or(0.0) <= 0.0 {
            return;
        }
        self.nudged += 1;
        let loud = self.nudged == 2;
        if let Some(p) = self.pick_line(agent, obs) {
            self.tell(obs, Event::Suggestion { loud }, format!("Suggestion: {p}."));
        }
    }

    /// What's round her now, a line a kind of thing (none for a kind there's nothing of).
    pub fn look(&mut self, agent: &mut Agent, obs: &Observation) -> Vec<String> {
        self.read(agent, |d, a| d.render_look(a, obs))
    }

    fn render_look(&mut self, agent: &mut Agent, obs: &Observation) -> Vec<String> {
        let pos = obs.pos();
        let nav = std::rc::Rc::clone(&agent.x().nav);
        let open = self.open_objectives(agent, obs, ListedExits::IncludeHeld);
        let known = agent.x().knowledge.known_polys();
        let heights: Vec<(f64, f64)> = obs.heights.iter().map(|h| (h.floor, h.ceiling)).collect();
        let floor = |p: Point| nav.poly_at(p).map(|i| heights[nav.sector_of_poly(i)].0);
        let eye = Body {
            x: pos.0,
            y: pos.1,
            z: obs.z.or_else(|| floor(pos)).unwrap_or(0.0),
            height: PLAYER_HEIGHT,
        };
        // (in her sight wherever she's facing: a look is a look round)
        let sees = |p: Point, z: Option<f64>, height: f64| {
            dist(pos, p) <= LOOK_FAR
                && z.or_else(|| floor(p)).is_some_and(|z| {
                    let to = Body {
                        x: p.0,
                        y: p.1,
                        z,
                        height,
                    };
                    nav.sight().clear(eye, to, &heights)
                })
        };
        let way = |p: Point| format!("{} {:.0}", compass(heading(pos, p)), dist(pos, p));
        let nearest = |v: &mut Vec<Entry>| {
            v.sort_by(|a, b| dist(pos, a.at).total_cmp(&dist(pos, b.at)));
        };
        let several = |title: &str, v: &[String], more: usize| {
            let more = if more > 0 {
                format!("; +{more} more")
            } else {
                String::new()
            };
            format!("{title}: {}{more}", v.join("; "))
        };
        let mut out = Vec::new();

        // Where she is, and what's left of it.
        let here = nav.poly_at(pos).map(|p| nav.sector_of_poly(p));
        let area = here.map(|s| self.places(agent).area_of(s).clone());
        let mut left: BTreeMap<String, usize> = BTreeMap::new();
        for o in open.iter().filter(|o| explores(o)) {
            if let Some(a) = self.area_at(agent, o.goal) {
                *left.entry(a).or_insert(0) += 1;
            }
        }
        let explored = |id: &str| match left.get(id) {
            Some(n) => format!("{n} to explore"),
            None => "explored".to_string(),
        };
        out.push(match &area {
            Some(a) => format!(
                "In {}: {}, {}.",
                self.tag(&a.id, obs),
                Places::sketch(a),
                explored(&a.id)
            ),
            None => "Not on any floor you know.".to_string(),
        });

        // The fight, in the assessment's own words; and the bot's own choice in it, which
        // monster with which gun (where to explore next isn't the question then).
        let mut fighting = false;
        if let Some(now) = agent
            .player()
            .map(|p| &p.combat().now)
            .filter(|now| obs.tic - now.tic <= 1 && !now.about.is_empty())
        {
            // (the snapshot's words, as her status and the fight's questions have them)
            let sit = &self.now;
            let mut how = Vec::new();
            for (is, what) in [
                (sit.outmatched, "outmatched"),
                (sit.surrounded, "surrounded"),
                (sit.short_of_ammo, "short of ammo"),
                (sit.vile, "an arch-vile"),
            ] {
                if is {
                    how.push(what);
                }
            }
            let word = sit.danger();
            let doing = if sit.fighting() {
                format!(" {}{}.", sit.doing()[..1].to_uppercase(), &sit.doing()[1..])
            } else {
                String::new()
            };
            let danger = if how.is_empty() {
                format!("Danger: {word}.{doing}")
            } else {
                format!("Danger: {word} ({}).{doing}", how.join(", "))
            };
            fighting = self.now.fighting();
            let on = sit
                .decision
                .as_ref()
                .and_then(|d| d.combat)
                .and_then(|c| c.target)
                .and_then(|id| now.against_her.iter().find(|t| t.id == id))
                .filter(|_| fighting)
                .map_or(String::new(), |t| {
                    format!(
                        " On {} ({}) with the {}.",
                        WireId::Monster(t.id),
                        called(t.name),
                        weapon_name(obs.weapon.unwrap_or(0), obs)
                    )
                });
            out.push(format!("{danger}{on}"));
        }

        // What the room leads to: the areas across its openings she's seen (a door, a step or
        // a lift between counted through), each by its nearest opening.
        if let Some(a) = &area {
            let leads = {
                let m = &nav.map;
                let places = self.places(agent);
                let known_sectors: BTreeSet<usize> =
                    known.iter().map(|&p| nav.sector_of_poly(p)).collect();
                let mid = |li: usize| {
                    let (p, q) = m.line_seg(li);
                    ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0)
                };
                // (a line she's seen: what she knows of the floor reaches it, either side)
                let seen = |li: usize| {
                    let (p, q) = m.line_seg(li);
                    let d = dist(p, q).max(1.0);
                    let n = ((q.1 - p.1) / d * 8.0, (p.0 - q.0) / d * 8.0);
                    let c = mid(li);
                    [1.0, -1.0].iter().any(|k| {
                        nav.poly_at((c.0 + n.0 * k, c.1 + n.1 * k))
                            .is_some_and(|i| known.contains(&i))
                    })
                };
                // (the lines out of an area: the line, the sector this side, the one beyond)
                let out_of = |id: &str| -> Vec<(usize, usize, usize)> {
                    (0..m.linedefs.len())
                        .filter_map(|li| {
                            let (Some(f), Some(b)) = m.sides(li) else {
                                return None;
                            };
                            let (af, ab) = (&places.area_of(f).id, &places.area_of(b).id);
                            if af == ab {
                                None
                            } else if af == id {
                                Some((li, f, b))
                            } else if ab == id {
                                Some((li, b, f))
                            } else {
                                None
                            }
                        })
                        .collect()
                };
                // (somewhere she could step or drop to, not a window's sill or a ledge above)
                let walkable = |from: usize, to: usize| {
                    let (a, b) = (heights[from], heights[to]);
                    b.0 - a.0 <= MAX_STEP && a.1.min(b.1) - a.0.max(b.0) >= PLAYER_HEIGHT
                };
                // area id (None: one she's seen nothing of) -> its nearest opening
                let mut leads: BTreeMap<Option<String>, Point> = BTreeMap::new();
                let mut lead = |to: &super::Area, at: Point| {
                    let key = to
                        .sectors
                        .iter()
                        .any(|s| known_sectors.contains(s))
                        .then(|| to.id.clone());
                    let e = leads.entry(key).or_insert(at);
                    if dist(pos, at) < dist(pos, *e) {
                        *e = at;
                    }
                };
                for (li, near, far) in out_of(&a.id) {
                    if !seen(li) {
                        continue;
                    }
                    let beyond = places.area_of(far);
                    if beyond.size >= SMALL {
                        if walkable(near, far) {
                            lead(beyond, mid(li));
                        }
                        continue;
                    }
                    for (_, _, further) in out_of(&beyond.id) {
                        let to = places.area_of(further);
                        if to.id != a.id && to.size >= SMALL {
                            lead(to, mid(li));
                        }
                    }
                }
                leads
            };
            let mut ways: Vec<(Point, String)> = leads
                .into_iter()
                .map(|(id, at)| {
                    (
                        at,
                        match id {
                            Some(id) => {
                                format!("{} ({}, {})", self.tag(&id, obs), way(at), explored(&id))
                            }
                            None => format!("not seen yet ({})", way(at)),
                        },
                    )
                })
                .collect();
            ways.sort_by(|a, b| dist(pos, a.0).total_cmp(&dist(pos, b.0)));
            if !ways.is_empty() {
                let more = ways.len().saturating_sub(LOOK_MAX);
                let ways: Vec<String> = ways.into_iter().take(LOOK_MAX).map(|w| w.1).collect();
                out.push(several("Leads to", &ways, more));
            }
        }

        // Monsters: in sight, and those about that aren't.
        let mut monsters = agent
            .player()
            .map(|p| p.known_monsters())
            .unwrap_or_default();
        monsters.retain(|m| obs.tic - m.3 < LATELY);
        monsters.sort_by(|a, b| dist(pos, a.2).total_cmp(&dist(pos, b.2)));
        let (in_sight, about): (Vec<_>, Vec<_>) =
            monsters.iter().partition(|m| obs.tic - m.3 < IN_SIGHT);
        if !in_sight.is_empty() {
            let lines: Vec<String> = in_sight
                .iter()
                .take(LOOK_MAX)
                .map(|(id, name, at, _, awake)| {
                    format!(
                        "{} {} ({}{})",
                        WireId::Monster(*id),
                        called(name),
                        way(*at),
                        if *awake { "" } else { ", asleep" }
                    )
                })
                .collect();
            out.push(several(
                "Monsters",
                &lines,
                in_sight.len().saturating_sub(LOOK_MAX),
            ));
        }
        if let Some((_, _, at, _, _)) = about.first() {
            out.push(format!(
                "Out of your sight, seen lately: {} (nearest {}).",
                about.len(),
                way(*at)
            ));
        }

        // Pickups in sight.
        let mut items: Vec<(Entry, &'static str)> = obs
            .things
            .iter()
            .flatten()
            .filter(|t| {
                matches!(
                    t.category,
                    "Weapon" | "Ammo" | "Health" | "Armor" | "Key" | "Powerup"
                )
            })
            .filter(|t| nav.poly_at((t.x, t.y)).is_some_and(|p| known.contains(&p)))
            // (co-op: a gun she has, left lying for the others, is nothing of hers)
            .filter(|t| !agent.x().knowledge.left_lying(obs, t))
            .filter(|t| sees((t.x, t.y), Some(t.z), PICKUP_HEIGHT))
            .map(|t| {
                let e = Entry {
                    id: WireId::pickup(t).to_string(),
                    what: called(t.name).to_string(),
                    at: (t.x, t.y),
                };
                (e, t.name)
            })
            .collect();
        items.sort_by(|a, b| dist(pos, a.0.at).total_cmp(&dist(pos, b.0.at)));
        // (several of a kind in one place, one entry: "item-t93: 5 backpacks (S 145)", by the
        // first's id)
        let mut grouped: Vec<(Entry, &str, usize)> = Vec::new();
        for (e, name) in items {
            match grouped
                .iter_mut()
                .find(|(g, _, _)| g.what == e.what && dist(g.at, e.at) <= SAME_PLACE)
            {
                Some((_, _, n)) => *n += 1,
                None => grouped.push((e, name, 1)),
            }
        }
        if !grouped.is_empty() {
            let lines: Vec<String> = grouped
                .iter()
                .take(LOOK_MAX)
                .map(|(e, name, n)| {
                    if *n == 1 {
                        self.describe(e, obs)
                    } else {
                        let many = Entry {
                            what: some(*n, name),
                            ..e.clone()
                        };
                        self.describe(&many, obs)
                    }
                })
                .collect();
            out.push(several(
                "Items",
                &lines,
                grouped.len().saturating_sub(LOOK_MAX),
            ));
        }

        // Doors, switches, teleporters and exits untried, in sight.
        let mut things = entries_of(
            &open,
            &[Kind::Door, Kind::Switch, Kind::Teleporter, Kind::Exit],
        );
        things.retain(|e| sees(e.at, None, PLAYER_HEIGHT));
        nearest(&mut things);
        if !things.is_empty() {
            let lines: Vec<String> = things
                .iter()
                .take(LOOK_MAX)
                .map(|e| self.describe(e, obs))
                .collect();
            out.push(several(
                "Untried",
                &lines,
                things.len().saturating_sub(LOOK_MAX),
            ));
        }

        // Barrels.
        let barrels: Vec<Point> = obs
            .barrels
            .iter()
            .flatten()
            .copied()
            .filter(|&b| sees(b, None, BARREL_HEIGHT))
            .collect();
        if let Some(&near) = barrels
            .iter()
            .min_by(|a, b| dist(pos, **a).total_cmp(&dist(pos, **b)))
        {
            out.push(format!(
                "Barrels: {}, nearest {}.",
                barrels.len(),
                way(near)
            ));
        }

        // What she's heard and not been to see.
        let heard: Vec<String> = open
            .iter()
            .filter_map(|o| o.heard.as_ref())
            .take(2)
            .map(|h| format!("about {}", way(h.origin)))
            .collect();
        if !heard.is_empty() {
            out.push(format!("Heard, not seen: {}.", heard.join("; ")));
        }

        if let Some(p) = self.pick_line(agent, obs).filter(|_| !fighting) {
            out.push(format!("Suggested: {p}."));
        }
        out
    }
}

/// Why the explorer would do an objective, in a few words.
pub(super) fn why(o: &Objective) -> String {
    let lock = o.trigger.as_ref().and_then(|t| lock_name(t.info.lock));
    match o.kind {
        Kind::Exit => "the way out".into(),
        Kind::Key => "not taken yet".into(),
        Kind::Item if o.needed => "wanted".into(),
        Kind::Item => "worth the trip".into(),
        Kind::Door => lock.map_or_else(
            || "door not tried".into(),
            |k| format!("door not tried, {k} in hand"),
        ),
        Kind::Switch => "switch not pressed".into(),
        Kind::Frontier | Kind::Room | Kind::Visit => "nearest unexplored".into(),
        Kind::Recheck => "worth another look".into(),
        Kind::Noise => "a noise heard".into(),
        Kind::Teleporter => "teleporter not taken".into(),
        Kind::Hunt => "monsters left".into(),
        Kind::Wall | Kind::Secret => "a wall to search".into(),
        Kind::Barrel => "a barrel to clear".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::Thing,
        knowledge::model::Knowledge,
        test_support::{observed_room, Wall},
    };
    #[test]
    fn suggestions_only_offer_travel_to_subjects_this_seat_can_still_name() {
        let (nav, mut obs) =
            observed_room([Wall::PLAIN, Wall::PLAIN, Wall::EXIT_SWITCH, Wall::PLAIN]);
        let mut known = Knowledge::new(nav.clone(), false, false);
        known.mapped.extend(0..4);
        known.seen_front.extend(0..4);
        known.sectors.insert(0);
        let mut agent = Agent::new(&nav, known, 0, false, 1, Default::default());
        agent.x_mut().sense(&obs, None);
        agent.x_mut().hold_exits(false);
        let mut director = Director::new();
        let exit = director.list(&mut agent, &obs, Topic::Exits).pop().unwrap();
        let target = |id: String| Pick {
            id,
            at: obs.pos(),
            why: String::new(),
        };
        let exit = target(exit.id);
        let pickup = target("item-t51".into());
        let item = Thing {
            id: 51,
            name: "Clip",
            category: "Ammo",
            x: obs.x,
            y: obs.y,
            z: 0.0,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            angle: 0.0,
            health: 0,
            owner: -1,
            state: 0,
            after_her: false,
            attack: -1,
        };
        obs.things = Some(vec![item]);
        director.travel_menu = Some(TravelMenu {
            go: true,
            exit: false,
        });
        assert!(!director.can_suggest(&agent, &obs, &exit));
        assert!(director.can_suggest(&agent, &obs, &pickup));
        assert!(director.describe_pick(&pickup, &obs).contains("doom_go"));
        assert!(director.find(&mut agent, &obs, &pickup.id).is_some());
        obs.things = Some(vec![]);
        assert!(!director.can_suggest(&agent, &obs, &pickup));
        director.travel_menu = Some(TravelMenu {
            go: true,
            exit: true,
        });
        agent.x_mut().knowledge.seen_tic.insert(0, obs.tic);
        assert!(director.can_suggest(&agent, &obs, &exit));
        assert!(director.describe_pick(&exit, &obs).contains("doom_exit"));
        assert!(director.find(&mut agent, &obs, &exit.id).is_some());
        director.travel_menu = Some(TravelMenu {
            go: false,
            exit: false,
        });
        assert!(director.suggested_pick(&mut agent, &obs).is_none());
    }
}
