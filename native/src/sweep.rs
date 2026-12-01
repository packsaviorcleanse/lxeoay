// 📡 free trading signals — daily picks: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Running the explorer through a level (knowing only what she has seen) and reporting how it
//! went; `evil-boom sweep` runs many at once, a process a map (the game is one a process).

mod status;

use crate::run::{hold_exit, progress, setup, top_up_bullets, RunOptions, Setup};

use crate::config::out_dir;
use crate::domain::{Observation, TICRATE};
use crate::engine::Engine;
use crate::knowledge::completion::{most_items, COUNTED};
use crate::knowledge::explorer::Explorer;
use crate::map::MapData;
use crate::nav::Heights;
use crate::navigator::{Navigator, States};
use crate::play::Agent;
use crate::replay::Entry;
use crate::wad::Wad;
use crate::walkthrough::{plan_from, LevelPlan, Rest};
use status::Status;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

/// nothing to do this long (with lives left): start the level again
const STRANDED_TICS: i64 = 60 * 35;

/// Where the logs go.
pub fn log_dir() -> PathBuf {
    out_dir().join("explore")
}

/// The omniscient plan's steps, each with what the explorer knew of it: the trigger, and the way
/// there where it goes through what she doesn't know or by heights she doesn't take a sector to be.
fn plan_report(lp: &LevelPlan, x: &Explorer, real: &[Heights]) -> Vec<String> {
    let k = &x.knowledge;
    let learned: BTreeSet<i64> = k.known_triggers().iter().map(|(t, _)| t.line).collect();
    let fired: BTreeSet<usize> = k.fired.iter().map(|f| f.line).collect();
    let known = k.known_polys();
    let believed = x.states();
    let mesh = &x.nav.mesh;
    let mut out = Vec::new();
    for st in &lp.steps {
        if let Some(path) = &st.path {
            let unknown: Vec<usize> = path
                .polys
                .iter()
                .copied()
                .filter(|p| !known.contains(p))
                .collect();
            let off: BTreeSet<usize> = path
                .polys
                .iter()
                .map(|&p| mesh.poly(p).sector)
                .filter(|&s| real.get(s).is_some_and(|h| !believed[s].contains(h)))
                .collect();
            if !unknown.is_empty() || !off.is_empty() {
                let mut line = format!(
                    "    (the way: {} of {} polys unknown",
                    unknown.len(),
                    path.polys.len()
                );
                if let Some(&u) = unknown.first() {
                    let c = mesh.poly(u).center;
                    line += &format!(", from poly {u} at ({}, {})", c.0.round(), c.1.round());
                }
                for s in &off {
                    let mut b: Vec<String> = believed[*s]
                        .iter()
                        .map(|h| crate::motor::fmt_live(Some(*h)))
                        .collect();
                    b.sort();
                    line += &format!(
                        "; sector {s} is {}, she takes it as [{}]",
                        crate::motor::fmt_live(Some(real[*s])),
                        b.join(", ")
                    );
                }
                if !path.notes.is_empty() {
                    let notes: Vec<String> = path.notes.iter().map(ToString::to_string).collect();
                    line += &format!("; via {notes:?}");
                }
                out.push(line + ")");
            }
            let reach = &x.reach;
            if let Some(cut) = path
                .polys
                .iter()
                .position(|p| !reach.contains(p))
                .filter(|_| !reach.is_empty())
            {
                let p = path.polys[cut];
                let c = mesh.poly(p).center;
                let mut line = format!(
                    "    (her reach ends at poly {p}, sector {}, ({}, {})",
                    mesh.poly(p).sector,
                    c.0.round(),
                    c.1.round()
                );
                if cut > 0 {
                    line += &format!(", from sector {}", mesh.poly(path.polys[cut - 1]).sector);
                }
                if let Some(n) = k.stuck_at.get(&p) {
                    line += &format!("; stuck there {n}x");
                }
                if k.traps.iter().any(|t| t.0.contains(&p)) {
                    line += "; in a trap";
                }
                out.push(line + ")");
            }
        }
        let Some(t) = &st.trigger else {
            out.push(format!("  {} {}", st.action.name(), st.label));
            continue;
        };
        let li = t.line;
        let mapped = t.linedef().is_some_and(|l| k.mapped.contains(&l));
        let was_fired = t.linedef().is_some_and(|l| fired.contains(&l));
        out.push(format!(
            "  {} line {li} {} {}: mapped {}, fired {}, learned {}, activators known {}/{}, effect sectors known {}/{}",
            st.action.name(),
            t.info.trigger.name(),
            t.info.description,
            py_bool(mapped),
            py_bool(was_fired),
            py_bool(learned.contains(&li)),
            t.activators.iter().filter(|p| known.contains(p)).count(),
            t.activators.len(),
            t.effects.iter().filter(|(s, _)| k.sectors.contains(s)).count(),
            t.effects.len()
        ));
    }
    out
}

fn py_bool(b: bool) -> &'static str {
    if b {
        "True"
    } else {
        "False"
    }
}

/// The omniscient plan from where she is, with the heights as they are.
/// (recordings of different kinds of run kept apart)
fn mode_suffix(o: &RunOptions) -> String {
    let mut out = String::new();
    for (on, name) in [
        (o.complete, "_complete"),
        (o.fight > 0, "_fight"),
        (o.expert, "_expert"),
        (o.secrets, "_secrets"),
        (o.peek, "_peek"),
    ] {
        if on {
            out.push_str(name);
        }
    }
    out
}

pub fn plan_here(nav: &Rc<Navigator>, obs: &Observation, max_seconds: f64) -> LevelPlan {
    let view = nav.full_view();
    let states: States = obs.heights.iter().map(|&h| vec![h]).collect();
    plan_from(
        &view,
        obs.pos(),
        &Rest {
            keys: obs.keys.unwrap_or_default(),
            states: Some(&states),
            reach: None,
            max_seconds,
            max_expansions: 20000,
            fired: &BTreeSet::new(),
        },
    )
}

/// Play one map; (outcome, detail). Writes the log to out/explore/<IWAD>_<MAP>.txt.
/// One map played: the outcome, its detail; and, if she got out, what she has to carry on with
/// and whether by the secret exit.
pub struct MapRun {
    pub outcome: String,
    pub detail: String,
    pub carry: Option<crate::dsda::Loadout>,
    pub secret: bool,
    /// what hurt her, most first (see `damage_summary`)
    pub damage: String,
    /// counts for measuring the run, as JSON (the fight's: what hurt her and what she knew of
    /// it, what she spent and dealt, what alerted her)
    pub stats: String,
    /// the game, for an episode's next level in the same process
    pub engine: Option<Engine>,
    /// lives lost in it (each the level begun again, what she'd learned of it kept)
    pub deaths: i32,
    /// what she had when the exit first came first of what she'd do and when she left, and what
    /// she was sent for before it (an episode's levels; "" if she didn't leave)
    pub stock: String,
}

/// The damage she took by where it came from, most first, with the tics of the hits (the
/// first few, to look up in the log): "ShotgunGuy 45 (+10 armor) at tic 1583 (45s), 1614".
/// The fight score goes by a run's first so many minutes (`score::Row::fight`).
pub const FIGHT_MINUTES: f64 = 20.0;

fn damage_summary(damage: &BTreeMap<String, (i32, i32, Vec<i64>)>) -> String {
    const SHOWN: usize = 4;
    let mut d: Vec<_> = damage.iter().collect();
    d.sort_by_key(|(_, (h, a, _))| std::cmp::Reverse(h + a));
    d.iter()
        .map(|(from, (h, a, tics))| {
            let armor = if *a > 0 {
                format!(" (+{a} armor)")
            } else {
                String::new()
            };
            let mut at: Vec<String> = tics.iter().take(SHOWN).map(i64::to_string).collect();
            at[0] = format!("{} ({:.0}s)", tics[0], tics[0] as f64 / TICRATE);
            if tics.len() > SHOWN {
                at.push(format!("+{} more", tics.len() - SHOWN));
            }
            format!("{from} {h}{armor} at tic {}", at.join(", "))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn run_map(wad: &str, map_name: &str, o: &RunOptions) -> Result<(String, String), String> {
    run_map_full(wad, map_name, o).map(|r| (r.outcome, r.detail))
}

pub fn run_map_full(wad: &str, map_name: &str, o: &RunOptions) -> Result<MapRun, String> {
    run_map_in(wad, map_name, o, None)
}

/// The time through it before that knowing a level beforehand stands for: the level as it is,
/// monsters and all, nothing able to hurt her, played till she's out, or has had
/// `SCOUT_SECONDS` of it, or `SCOUT_STALL` goes by with nothing new mapped, walked into or
/// killed. Then the level itself from the start, mortal if the run is, with what she learned
/// and where each monster stands. Nothing of the time before is counted or logged as part of
/// the run.
/// (Not a look round the level with no monsters in it: that's another level. What a monster's
/// death opens never opens, and what's behind it, the level's guns maybe, is never learned.)
fn scout(e: &mut Engine, agent: &mut Agent, mortal: bool) -> i64 {
    const SCOUT_SECONDS: f64 = 3600.0;
    const SCOUT_STALL: i64 = 300 * 35;
    e.set_god(true);
    agent.x_mut().knowledge.immune = true;
    // (and the fight knows it: else she's outmatched and keeping clear of what can't hurt her,
    // or off across the level for an invulnerability)
    if let Some(p) = agent.player_mut() {
        p.combat_mut().immune = true;
    }
    e.restart(true);
    agent.start_over();
    let start = e.tic;
    let log_from = agent.x().log.len();
    let held = std::mem::replace(&mut agent.x_mut().exit_held_back, true); // (everything first, then out)
    agent.x_mut().exit_before_risks = true;
    let mut c: Option<crate::domain::Controls> = None;
    let (mut best, mut best_tic, mut lives) = (0usize, e.tic, 0);
    let mut on_ending = false;
    let mut ended = "its time up";
    while ((e.tic - start) as f64) < SCOUT_SECONDS * TICRATE && !e.exited() {
        if e.finished() && e.dead() {
            lives += 1;
            if lives > 4 {
                ended = "dead five times on a floor that ends the level";
                break;
            }
            e.restart(true);
            agent.start_over();
            c = None;
            continue;
        }
        let ob = e.observe();
        // (the game's ending floor ends the level by hurting her: there, she can be hurt)
        let ending = ending_floor(agent, ob.pos());
        if ending.is_some() != on_ending {
            on_ending = ending.is_some();
            e.set_god(!on_ending);
        }
        let ctl = agent.act(&ob, c.as_ref());
        e.step(&ctl);
        e.take_hits();
        c = Some(ctl);
        if let Some(sec) = ending.filter(|_| e.exited()) {
            agent.x_mut().knowledge.exit_floors.insert(sec);
        }
        // (everything first, then out: out when there's nothing left but walls to press, not
        // after every wall of the level, which can take its last half hour with the exit not
        // taken)
        if agent.x().exit_held_back && agent.x().out_of_options.is_some() {
            agent.x_mut().exit_held_back = false;
        }
        let k = &agent.x().knowledge;
        let known =
            k.mapped.len() + k.visited.len() + k.learned.len() + e.tally()[1].0.max(0) as usize;
        if known > best {
            (best, best_tic) = (known, e.tic);
        } else if e.tic - best_tic > SCOUT_STALL {
            ended = "nothing new in a long while";
            break;
        }
    }
    if e.exited() {
        ended = "out by the exit";
    }
    let x = agent.x_mut();
    x.exit_held_back = held;
    x.exit_before_risks = false;
    x.knowledge.immune = false;
    x.left_alive();
    let summary = format!(
        "--- the level played through beforehand (nothing able to hurt her; {ended}, {:.0} s): {}",
        (e.tic - start) as f64 / TICRATE,
        x.knowledge.summary()
    );
    if !crate::debug::on().scout {
        x.log.truncate(log_from);
    }
    x.log.push(summary);
    if let Some(p) = agent.player_mut() {
        p.combat_mut().immune = false;
    }
    // (the clock goes on: what she knows is dated by it)
    e.set_god(!mortal);
    e.restart(true);
    agent.start_over();
    let first = e.observe();
    if let Some(p) = agent.player_mut() {
        p.combat_mut().forget_counts();
        p.know_monsters(&first);
        let n = p.combat().known_count();
        p.explorer.log.push(format!(
            "--- and its monsters known: {n} of them, where they stand"
        ));
    }
    e.tic
}

/// The sector she's in, if its floor is the game's ending one (special 11: it hurts her down
/// to a tenth of her health and that ends the level).
fn ending_floor(agent: &Agent, at: crate::geom::Point) -> Option<usize> {
    let nav = &agent.x().knowledge.nav;
    let sec = nav.sector_of_poly(nav.poly_at(at)?);
    (nav.map.sectors[sec].special == 11).then_some(sec)
}

/// A map played in the game already going if there is one (see `setup`).
pub fn run_map_in(
    wad: &str,
    map_name: &str,
    o: &RunOptions,
    engine: Option<Engine>,
) -> Result<MapRun, String> {
    let Setup {
        iwad,
        w,
        m,
        map_name,
        skill,
        nav,
        mut e,
        mut agent,
        mut deaths,
        mut c,
        mut obs,
        mut rec,
        secrets_short,
    } = setup(wad, map_name, o, o.snapshot.is_some(), engine)?;
    // times begun again for being stranded, of `o.stranded`
    let mut strandings = 0;
    // (the level looked round first: the run's own time is from after that)
    let mut tic0 = 0;
    if o.known {
        // (for measuring what each half of knowing a level is worth, EVIL_KNOWN_ONLY: "map",
        // the level without its monsters; "monsters", them without the level)
        let only = crate::debug::on().known_only.clone();
        if only.as_deref() == Some("monsters") {
            let first = e.observe();
            if let Some(p) = agent.player_mut() {
                p.know_monsters(&first);
            }
        } else {
            tic0 = scout(&mut e, &mut agent, o.mortal && !o.charmed);
            (c, obs, deaths) = (None, None, 0);
            if let Some(p) = agent
                .player_mut()
                .filter(|_| only.as_deref() == Some("map"))
            {
                p.combat_mut().forget_monsters();
            }
        }
    }
    let t0 = Instant::now();
    let mut idle_since: Option<i64> = None;
    let (mut t_engine, mut t_observe, mut t_think) = (0.0, 0.0, 0.0);
    let mut status = Status::open(&crate::config::wad_tag(&iwad), &map_name);
    let mut journal_n = agent.x().knowledge.journal.len();
    let until = o.snapshot.map_or(o.max_seconds, |s| s.min(o.max_seconds));
    // (the 100% runs: the count she's after and what she knows of the level, and when either
    // last grew: exploring a teleporter maze before any items is getting somewhere; and the
    // walls she's tried, each one a place she's looked for a way)
    let items_short = most_items(&m, skill);
    // (and finding her way about: lines mapped, lines set off, places walked into. Places by
    // the poly: steps over the lines beyond are each somewhere new in a sector she's been in)
    let progress = |e: &Engine, x: &Explorer| progress(e, x, o);
    // (the best so far this life: a level again starts the clock afresh, collecting the same
    // things again counted; the run's time cap bounds it)
    let (mut best, mut best_tic) = (progress(&e, agent.x()), e.tic);
    let pellets_before = e.pellets();
    let mut stalled = false;
    // (the stall clock ran out once: the exit, whatever's left)
    let mut given_up = false;
    // (the most items and secrets one life got: a level again starts the tally afresh)
    let mut best_life = (0, 0);
    // (the secrets tally so far this life: up by one, she's just found the one where she stands)
    let mut secrets_seen = 0;
    // (what hurt her, and how much: health, armour, by where it came from; the last hit)
    let mut damage: BTreeMap<String, (i32, i32, Vec<i64>)> = BTreeMap::new();
    let mut last_hit: Option<String> = None;
    // (the fight's worth, for the fight score: the health the monsters have lost, to whatever,
    // of all they had; and what she and her armor have taken. As they stood at FIGHT_MINUTES,
    // once the run's that long)
    let mut monster_health: BTreeMap<i32, i32> = BTreeMap::new();
    let (mut dealt, mut monsters_had, mut taken) = (0i64, 0i64, 0i64);
    let mut fight_at_cap: Option<(i64, i64, i64)> = None;
    let (mut turn_flips, mut last_jitter): (Vec<i64>, i64) = (Vec::new(), i64::MIN / 2);
    // (when the exit first came first, and what she had then: the stocking up measured)
    let mut exit_first_had: Option<(i64, crate::dsda::Loadout)> = None;
    let (mut side_from, mut side_run): (Option<crate::geom::Point>, f64) = (None, 0.0);
    let mut last_push: Option<(f64, i64)> = None;
    let mut was_doing = String::new();
    let mut last_dart = i64::MIN / 2;
    let mut dart_from: Option<crate::geom::Point> = None;
    while ((e.tic - tic0) as f64) < until * TICRATE {
        if o.expert || o.secrets || o.stall_out {
            let now = progress(&e, agent.x());
            if now.iter().zip(&best).any(|(n, b)| n > b) {
                best = std::array::from_fn(|i| now[i].max(best[i]));
                best_tic = e.tic;
            } else if (e.tic - best_tic) as f64 > o.stall_seconds * TICRATE {
                if !given_up && (o.expert || o.secrets) {
                    // (what's left out of reach as far as she can tell: out, as a player gives up
                    // on the last secret; a stall's time again to get there)
                    agent.x_mut().log.push(format!(
                        "tic {}: nothing more collected, learned or tried in {:.0}s: for the exit",
                        e.tic, o.stall_seconds
                    ));
                    given_up = true;
                    best_tic = e.tic;
                    hold_exit(&e, &mut agent, o, secrets_short, items_short, given_up);
                } else {
                    agent.x_mut().log.push(format!(
                        "tic {}: nothing more collected, learned or tried in {:.0}s: over",
                        e.tic, o.stall_seconds
                    ));
                    stalled = true;
                    break;
                }
            }
        }
        let mut stranded = idle_since.is_some_and(|i| {
            e.tic - i > STRANDED_TICS.min((o.stall_seconds * TICRATE / 2.0) as i64)
        }) || agent.x().restart_wanted;
        if let (true, Some(ob), Some(p)) = (e.finished() && e.dead(), &obs, agent.player_mut()) {
            let pos = ob.pos();
            let seen: Vec<String> = p
                .combat()
                .visible
                .iter()
                .map(|t| {
                    format!(
                        "{} {:.0} away ({} health)",
                        t.name,
                        crate::geom::dist((t.x, t.y), pos),
                        t.health
                    )
                })
                .collect();
            let doing = p
                .explorer
                .current
                .as_ref()
                .map_or("-".to_string(), |c| c.label.clone());
            let msg = format!(
                "tic {}: killed at ({:.0}, {:.0}) by {}: health {:.0}, armor {:.0}, weapon {}, weapons {:?}, ammo {:?}; in sight: {}; doing: {doing}",
                e.tic,
                pos.0,
                pos.1,
                last_hit.as_deref().unwrap_or("?"),
                ob.health.unwrap_or(0.0),
                ob.armor.unwrap_or(0.0),
                ob.weapon.unwrap_or(0),
                ob.weapons.clone().unwrap_or_default(),
                ob.ammo.clone().unwrap_or_default(),
                if seen.is_empty() { "nothing".to_string() } else { seen.join(", ") }
            );
            p.explorer.log.push(msg);
        }
        // (wedged is stranded: one of the goes kept for that, if there's one left)
        let wedged = agent.x().wedged && strandings < o.stranded;
        if agent.x().restart_wanted && !wedged && deaths + 1 >= o.lives {
            // (no level again to be had: out with what she has)
            agent.x_mut().restart_wanted = false;
            agent.x_mut().wedged = false;
            agent.no_more_restarts();
            stranded = false;
        }
        let finished = e.finished();
        // (stranded, not wanting the level again for what's left: one of the goes kept for
        // that, if there's one, before a life)
        let spare = stranded && (!agent.x().restart_wanted || wedged) && strandings < o.stranded;
        if finished || (stranded && (spare || deaths + 1 < o.lives)) {
            // dead, or stranded with nothing to do (a trap she couldn't know of, a floor that drops
            // into a pit): the level again, knowing what she learned
            let dead = e.dead();
            if (dead && deaths + 1 < o.lives)
                || (!dead && stranded && (spare || deaths + 1 < o.lives))
            {
                if !dead && spare {
                    strandings += 1;
                } else {
                    deaths += 1;
                }
                let why = if dead {
                    "died"
                } else if agent.x().restart_wanted && !agent.x().wedged {
                    "for what's left"
                } else {
                    "stranded"
                };
                agent
                    .x_mut()
                    .log
                    .push(format!("tic {}: {why}: starting again", e.tic));
                if why == "stranded"
                    && let Some(ob) = &obs
                {
                    // (a trap she walked into, or a way on she couldn't see?)
                    let lp = plan_here(&nav, ob, 20.0);
                    let x = agent.x();
                    let label = x
                        .current
                        .as_ref()
                        .map_or("-".to_string(), |c| c.label.clone());
                    let head = format!(
                            "  stranded at ({:.0}, {:.0}), objective {label}; omniscient plan from there: {}",
                            ob.x,
                            ob.y,
                            if lp.complete { "ok".to_string() } else { lp.problem.clone() }
                        );
                    let rep = plan_report(&lp, x, &ob.heights);
                    let x = agent.x_mut();
                    x.log.push(head);
                    x.log.extend(rep.into_iter().map(|l| format!("  {l}")));
                }
                agent.x_mut().restart_wanted = false;
                agent.x_mut().wedged = false;
                let t = e.tally();
                best_life = (best_life.0.max(t[0].0), best_life.1.max(t[2].0));
                rec.entries.push(Entry::Restart(e.tic, why.to_string()));
                e.restart(true);
                agent.restart();
                c = None;
                idle_since = None;
                (best, best_tic) = (progress(&e, agent.x()), e.tic);
                secrets_seen = 0;
                given_up = false;
                continue;
            }
            break;
        }
        if e.tic % 35 == 0 {
            hold_exit(&e, &mut agent, o, secrets_short, items_short, given_up);
        }
        let t1 = Instant::now();
        let ob = e.observe();
        if o.endless_bullets && e.tic % 35 == 0 {
            top_up_bullets(&e.game, &ob);
        }
        secrets_seen = crate::run::secret_found(&e, &mut agent, &ob, secrets_seen);
        let t2 = Instant::now();
        let log_n = agent.x().log.len();
        let ctl = agent.act(&ob, c.as_ref());
        if exit_first_had.is_none() && agent.x().exit_first.is_some() {
            exit_first_had = Some((ob.tic, e.loadout()));
        }
        // (for measuring: how she turns. A turn one way then the other on the next tic, both
        // more than a couple of degrees, is a jitter no hand makes; and how fast she turns at
        // the most, and how sharply the rate changes)
        if let Some(p) = agent.player_mut() {
            let was = c.as_ref().map_or(0.0, |c| c.turn);
            let (now, legs) = (ctl.turn, p.legs());
            if was * now < 0.0 && was.abs() > 2.0 && now.abs() > 2.0 {
                turn_flips.push(ob.tic);
                p.combat_mut()
                    .count(&format!("turn reversals, on the {legs:?} legs"), 1.0);
                // (four in a third of a second: a jitter to look at)
                if turn_flips.len() >= 4
                    && ob.tic - turn_flips[turn_flips.len() - 4] <= 12
                    && ob.tic - last_jitter > 35
                {
                    last_jitter = ob.tic;
                    p.combat_mut().count("jitters", 1.0);
                    p.explorer.log.push(format!("tic {}: (measuring) jitter: her turn back and forth four times in a third of a second, the last {was:.0} then {now:.0} degrees", ob.tic));
                }
            }
            // (and her steps to the side in a fight, across the line to her target: each run one
            // way, how far it went before she stopped or came back)
            let pos = ob.pos();
            let target = p
                .combat()
                .target
                .and_then(|id| p.combat().visible.iter().find(|t| t.id == id))
                .map(|t| (t.x, t.y));
            let across = match (legs, target, side_from) {
                (crate::tactical::arbiter::Legs::Fight, Some(t), Some(from))
                    if crate::geom::dist(t, pos) > 1.0 =>
                {
                    let (dx, dy) = (t.0 - pos.0, t.1 - pos.1);
                    Some(((pos.0 - from.0) * dy - (pos.1 - from.1) * dx) / dx.hypot(dy))
                }
                _ => None,
            };
            side_from = Some(pos);
            match across {
                Some(a) if a.abs() <= 0.5 => {}
                Some(a) if side_run == 0.0 || a * side_run > 0.0 => side_run += a,
                _ => {
                    let far = side_run.abs();
                    if far >= 16.0 {
                        let doing = p
                            .combat()
                            .last_move
                            .map_or("no move".to_string(), |m| format!("{m:?}"));
                        p.combat_mut().count("side runs", 1.0);
                        p.combat_mut().count("side runs, units", far);
                        for over in [96.0, 192.0] {
                            if far > over {
                                p.combat_mut()
                                    .count(&format!("side runs over {over:.0}"), 1.0);
                                p.combat_mut().count(
                                    &format!("side runs over {over:.0}, the move: {doing}"),
                                    1.0,
                                );
                            }
                        }
                    }
                    side_run = across.unwrap_or(0.0);
                }
            }
            // (and her legs: going one way then, within a quarter second, going back the other
            // (over 120 degrees round), each at more than a walk: a dart no player makes but to
            // dodge. By where she went, not what was pressed: braking is a press back too. By
            // whose legs and, the fight's, in which move)
            let went = dart_from.map(|from: crate::geom::Point| (pos.0 - from.0, pos.1 - from.1));
            if crate::debug::on().darts {
                p.explorer.log.push(format!("tic {}: (legs) {legs:?} {:?} at ({:.0}, {:.0}) went {:?} pressed ({:.0}, {:.0}) facing {:.0}", ob.tic, p.combat().last_move, pos.0, pos.1, went.map(|d| (d.0.round(), d.1.round())), ctl.forward, ctl.strafe, ob.angle));
            }
            dart_from = Some(pos);
            let push = went
                .filter(|d| (3.0..64.0).contains(&d.0.hypot(d.1)))
                .map(|d| d.1.atan2(d.0).to_degrees());
            if let Some(way) = push {
                if let Some((was_way, at)) = last_push
                    && ob.tic - at <= 9
                    && crate::domain::norm(way - was_way).abs() > 120.0
                {
                    let doing = match legs {
                        crate::tactical::arbiter::Legs::Fight => p
                            .combat()
                            .last_move
                            .map_or("no move".to_string(), |m| format!("{m:?}")),
                        other => format!("{other:?} legs"),
                    };
                    if crate::debug::on().darts {
                        p.explorer.log.push(format!("tic {}: (measuring) dart: going {was_way:.0} at tic {at} ({was_doing}), now {way:.0} ({doing}); target {:?}", ob.tic, p.combat().target));
                    }
                    p.combat_mut().count("darts", 1.0);
                    p.combat_mut().count(&format!("darts: {doing}"), 1.0);
                    // (one soon after another is the jitter: to and fro inside a second.
                    // A turn about every second or two is a player's sidestepping)
                    if ob.tic - last_dart <= 20 {
                        p.combat_mut().count("quick darts", 1.0);
                        p.combat_mut().count(&format!("quick darts: {doing}"), 1.0);
                    }
                    last_dart = ob.tic;
                }
                last_push = Some((way, ob.tic));
                was_doing = match legs {
                    crate::tactical::arbiter::Legs::Fight => p
                        .combat()
                        .last_move
                        .map_or("no move".to_string(), |m| format!("{m:?}")),
                    other => format!("{other:?} legs"),
                };
            }
            if now.abs() > 18.5 {
                p.combat_mut().count("tics turning over 18 degrees", 1.0);
            }
            if (now - was).abs() > 12.0 {
                p.combat_mut()
                    .count("tics the turn changed by over 12 degrees", 1.0);
            }
        }
        let t3 = Instant::now();
        if let Some(st) = status.as_mut() {
            st.think(
                &ob,
                (t3 - t2).as_secs_f64(),
                agent.x(),
                log_n,
                t0.elapsed().as_secs_f64(),
            );
        }
        if agent.x().current.is_none() {
            idle_since.get_or_insert(e.tic);
        } else {
            idle_since = None;
        }
        e.step(&ctl);
        for h in e.take_hits() {
            let from = h.from();
            let armor = if h.armor > 0 {
                format!(" (and {} armor)", h.armor)
            } else {
                String::new()
            };
            agent.x_mut().log.push(format!(
                "tic {}: hit for {}{armor} by {from}",
                e.tic, h.health
            ));
            // (for measuring: what hit her, how, and what she knew of it)
            if let Some(p) = agent.player_mut() {
                let how = match (h.cause, h.own, h.inflictor, h.source) {
                    (crate::dsda::HitCause::Floor, ..) => "floor",
                    (crate::dsda::HitCause::Crusher, ..) => "crusher",
                    (crate::dsda::HitCause::Other, ..) => "other",
                    (_, true, ..) => "her own",
                    (_, _, Some(i), _) if crate::dsda::type_name(i) == Some("ExplosiveBarrel") => {
                        "barrel"
                    }
                    (_, _, Some(i), Some(s)) if i != s => "missile",
                    (_, _, _, Some(s))
                        if crate::dsda::type_name(s)
                            .and_then(crate::bestiary::monster)
                            .is_some_and(|m| m.attack == crate::bestiary::Attack::Hitscan) =>
                    {
                        "bullet"
                    }
                    _ => "claw",
                };
                let key = match h
                    .source_id
                    .filter(|_| matches!(how, "missile" | "bullet" | "claw"))
                {
                    Some(id) => {
                        let (knew, far) = p.combat().measure((ob.x, ob.y), id);
                        let side = match h.side {
                            Some(0) => "ahead",
                            Some(_) => "to a side",
                            None => "nowhere",
                        };
                        if knew != "in view" && far == "near" {
                            let (legs, going) =
                                (p.legs(), p.combat().measure_approach((ob.x, ob.y), id));
                            p.combat_mut().count(
                                &format!("unseen near: on the {legs:?} legs"),
                                f64::from(h.health),
                            );
                            p.combat_mut()
                                .count(&format!("unseen near: {going}"), f64::from(h.health));
                            p.combat_mut().count(
                                &format!("unseen near: {how}, on the {legs:?} legs, {going}"),
                                f64::from(h.health),
                            );
                            let doing = p
                                .combat()
                                .last_move
                                .map_or("no move".to_string(), |m| format!("{m:?}"));
                            p.combat_mut().count(
                                &format!("unseen near, the move: {doing}"),
                                f64::from(h.health),
                            );
                            p.combat_mut().count(&format!("unseen near, move and legs: {doing} on the {legs:?} legs, {going}"), f64::from(h.health));
                        }
                        format!("hurt by a {how}, its source {knew}, {far}, {side}")
                    }
                    None => format!("hurt by: {how}"),
                };
                p.combat_mut().count(&key, f64::from(h.health));
                p.combat_mut().count("health lost", f64::from(h.health));
            }
            let d = damage.entry(from.clone()).or_default();
            (d.0, d.1) = (d.0 + h.health, d.1 + h.armor);
            d.2.push(e.tic);
            taken += i64::from(h.health + h.armor);
            last_hit = Some(from);
        }
        if let Some(things) = &ob.things {
            let now: BTreeMap<i32, i32> = things
                .iter()
                .filter(|t| t.category == "Monster")
                .map(|t| (t.id, t.health.max(0)))
                .collect();
            for (id, &h) in &now {
                match monster_health.get(id) {
                    Some(&was) => dealt += i64::from((was - h).max(0)),
                    None => monsters_had += i64::from(h), // (there from the start, or made since)
                }
            }
            // (one gone altogether, a lost soul burst: all it had left)
            dealt += monster_health
                .iter()
                .filter(|(id, _)| !now.contains_key(id))
                .map(|(_, &was)| i64::from(was))
                .sum::<i64>();
            monster_health = now;
        }
        if fight_at_cap.is_none() && (e.tic - tic0) as f64 >= FIGHT_MINUTES * 60.0 * TICRATE {
            fight_at_cap = Some((dealt, monsters_had, taken));
        }
        rec.entries.push(Entry::Tic(ob.tic, ctl));
        {
            let k = &agent.x().knowledge;
            rec.entries.extend(
                k.journal[journal_n.min(k.journal.len())..]
                    .iter()
                    .map(|(t, nt)| Entry::Note(*t, nt.clone())),
            );
            journal_n = k.journal.len();
        }
        t_observe += (t2 - t1).as_secs_f64();
        t_think += (t3 - t2).as_secs_f64();
        t_engine += t3.elapsed().as_secs_f64();
        c = Some(ctl);
        obs = Some(ob);
    }
    if let Some(path) = &o.demo {
        // (the demo: every tic of the level from its first, as the game recorded them)
        let tics = e.record_end(path)?;
        println!(
            "DEMO {} ({tics} tics, {:.0}s): dsda-doom -iwad {} -playdemo {}",
            path.with_extension("lmp").display(),
            f64::from(tics) / TICRATE,
            iwad.display(),
            path.with_extension("lmp").display()
        );
    }
    let (exited, died, game_s) = (
        e.exited(),
        e.finished() && e.dead(),
        (e.tic - tic0) as f64 / TICRATE,
    );
    if o.decisions {
        if let Some(p) = agent.player_mut() {
            p.file_decisions();
        }
        agent.x_mut().journal.records.sort_by_key(|r| r.tic);
    }
    let x = agent.x();
    let k = &x.knowledge;
    let mut lines: Vec<String> = x.log.clone();
    lines.push(String::new());
    lines.push("knowledge events:".into());
    lines.extend(k.events.iter().cloned());
    lines.push(String::new());
    lines.push(k.summary());
    if !k.doubts.is_empty() {
        let d: Vec<String> = k
            .doubts
            .iter()
            .map(|((key, s), tic)| format!("{key} moves sector {s} (since tic {tic})"))
            .collect();
        lines.push(format!("in doubt: {}", d.join(", ")));
    }
    if let (false, Some(ob)) = (exited, &obs) {
        let label = x
            .current
            .as_ref()
            .map_or("-".to_string(), |c| c.label.clone());
        lines.push(format!(
            "ended at ({:.0}, {:.0}), objective: {label}",
            ob.x, ob.y
        ));
        let lp = plan_here(&nav, ob, 30.0);
        lines.push(format!(
            "omniscient plan from there: {}",
            if lp.complete {
                "ok".to_string()
            } else {
                lp.problem.clone()
            }
        ));
        lines.extend(plan_report(&lp, x, &ob.heights));
    }
    let tally = e.tally();
    if let (true, Some(ob)) = (o.expert, &obs) {
        let known = k.known_polys();
        for t in ob
            .things
            .iter()
            .flatten()
            .filter(|t| COUNTED.contains(&t.name))
        {
            let poly = nav.poly_at((t.x, t.y));
            let seen = poly.is_some_and(|p| known.contains(&p));
            lines.push(format!(
                "left: {} at ({:.0}, {:.0}), sector {}, {}",
                t.name,
                t.x,
                t.y,
                poly.map_or("None".to_string(), |p| nav.sector_of_poly(p).to_string()),
                if seen { "seen" } else { "never seen" }
            ));
        }
    }
    let mut outcome = if exited {
        "EXITED"
    } else if died {
        "DIED"
    } else if stalled {
        "STALLED"
    } else if until < o.max_seconds {
        "SNAPSHOT"
    } else {
        crate::run::TIMEOUT
    };
    if o.secrets && exited && tally[2].0 >= tally[2].1 - secrets_short {
        outcome = "SECRETS"; // (every secret there is to find, then out)
    }
    if o.expert && exited && tally[0].0 >= tally[0].1 - most_items(&m, skill) {
        outcome = "EXPERT"; // (every item there is to get, then out)
    }
    if o.complete
        && outcome == "EXPERT"
        && (!o.secrets || tally[2].0 >= tally[2].1 - secrets_short)
        && tally[1].0 >= tally[1].1
    {
        outcome = "COMPLETE"; // (every kill, item and secret, then out)
    }
    let real = t0.elapsed().as_secs_f64();
    lines.push(format!(
        "time: engine {t_engine:.1}s, observe {t_observe:.1}s, think {t_think:.1}s, other {:.1}s; {:.0} tics/s",
        real - t_engine - t_observe - t_think,
        e.tic as f64 / real.max(1e-9)
    ));
    let (dealt, monsters_had, taken) = fight_at_cap.unwrap_or((dealt, monsters_had, taken));
    let mut detail = format!(
        "{game_s:.0}s game, {real:.0}s real, {deaths} deaths, {}{dealt}/{monsters_had} dealt, {taken} taken; {}",
        if o.stranded > 0 {
            format!("{strandings} stranded, ")
        } else {
            String::new()
        },
        k.summary()
    );
    detail = format!(
        "items {}/{}, {detail}",
        tally[0].0.max(best_life.0),
        tally[0].1
    );
    if o.secrets {
        detail = format!(
            "secrets {}/{}, {detail}",
            tally[2].0.max(best_life.1),
            tally[2].1
        );
    }
    // (the kills always: the score's partial credit for a run that doesn't get out)
    detail = format!("kills {}/{}, {detail}", tally[1].0, tally[1].1);
    let stats = agent.player().map_or_else(
        || "{}".to_string(),
        |p| {
            // (what her bullets and pellets hit, by the game's own count: shots into walls, a pellet
            // at a time, a kill by one of seven not hiding the rest)
            let mut tally = p.combat().tally.clone();
            tally.extend(p.combat().check_counts());
            if let (Some(a), Some(b)) = (pellets_before, e.pellets()) {
                let [fired, hit, barrel, after, shots, wide, held] =
                    [0, 1, 2, 3, 4, 5, 6].map(|i| f64::from(b[i] - a[i]));
                tally.insert("pellets fired with the trigger held".into(), held);
                tally.insert("shots, by the game's count".into(), shots);
                tally.insert("shots with no pellet on anything".into(), wide);
                tally.insert("pellets fired (bullets too)".into(), fired);
                tally.insert("pellets that hit a monster".into(), hit - barrel);
                tally.insert("pellets that hit a barrel".into(), barrel);
                tally.insert("pellets after the kill, the same shot".into(), after);
                tally.insert("pellets that hit nothing".into(), fired - hit - after);
            }
            serde_json::to_string(&tally).unwrap_or_default()
        },
    );
    let hurt = damage_summary(&damage);
    lines.push(format!(
        "damage taken: {}",
        if hurt.is_empty() { "none" } else { &hurt }
    ));
    lines.push(format!("RESULT {outcome} {detail}"));
    let dir = log_dir();
    let _ = std::fs::create_dir_all(&dir);
    let stem = crate::config::wad_tag(&iwad);
    // (and kept, by the commit, the time and the seed: not written over by the next run)
    let _ = crate::config::write_log(
        &dir.join(format!("{stem}_{map_name}.txt")),
        &o.seed
            .map_or_else(|| "random".to_string(), |s| format!("s{s}")),
        &(lines.join("\n") + "\n"),
    );
    if o.decisions {
        let _ = std::fs::write(
            dir.join(format!("{stem}_{map_name}.decisions.jsonl")),
            agent.x().journal.lines(),
        );
    }
    {
        let k = &agent.x().knowledge;
        rec.entries.extend(
            k.journal[journal_n.min(k.journal.len())..]
                .iter()
                .map(|(t, nt)| Entry::Note(*t, nt.clone())),
        );
    }
    let branch = if o.from.is_some() { "_branch" } else { "" };
    rec.write(
        &out_dir()
            .join("runs")
            .join(format!("{stem}_{map_name}{}{branch}.run", mode_suffix(o))),
    )?;
    let carry = exited.then(|| e.loadout());
    let secret = exited && e.secret_exit();
    let kit = |l: &crate::dsda::Loadout| {
        format!(
            "health {} armor {} ammo {}/{}/{}/{}",
            l.health, l.armor, l.clip, l.shell, l.cell, l.rocket
        )
    };
    let sent = if agent.x().stock_chosen.is_empty() {
        "nothing".to_string()
    } else {
        agent
            .x()
            .stock_chosen
            .iter()
            .map(|l| {
                l.trim_start_matches("pick up ")
                    .trim_end_matches(" (to take on)")
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let stock = match (&exit_first_had, &carry) {
        (Some((tic, at)), Some(out)) => format!(
            "exit first at {}s: {}; out at {}s: {}; sent for: {sent}",
            tic / 35,
            kit(at),
            e.tic / 35,
            kit(out),
        ),
        // (over another way, dead or stuck, after the exit came first)
        (Some((tic, at)), None) => format!(
            "exit first at {}s: {}; {} at {}s; sent for: {sent}",
            tic / 35,
            kit(at),
            outcome.to_lowercase(),
            e.tic / 35,
        ),
        _ => String::new(),
    };
    if o.snapshot.is_some() {
        snapshot(&w, m, &map_name, e, agent, o.focus)?;
        return Ok(MapRun {
            outcome: outcome.to_string(),
            detail,
            carry,
            secret,
            damage: hurt,
            stats,
            engine: None,
            deaths,
            stock,
        });
    }
    Ok(MapRun {
        outcome: outcome.to_string(),
        detail,
        carry,
        secret,
        damage: hurt,
        stats,
        engine: Some(e),
        deaths,
        stock,
    })
}

#[cfg(feature = "viewer")]
fn snapshot(
    w: &Wad,
    m: Arc<MapData>,
    map_name: &str,
    e: Engine,
    agent: Agent,
    focus: Option<(f64, f64, f64)>,
) -> Result<(), String> {
    crate::viewer::save_snapshot(w, m, map_name, e, agent, focus)
}

#[cfg(not(feature = "viewer"))]
fn snapshot(
    _: &Wad,
    _: Arc<MapData>,
    _: &str,
    _: Engine,
    _: Agent,
    _: Option<(f64, f64, f64)>,
) -> Result<(), String> {
    Err("built without the viewer (the `viewer` feature)".into())
}
