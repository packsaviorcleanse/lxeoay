// 📡 Trading signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! What Evil knows about the level: only what she has seen and what she has learned by doing.
//!
//! Seeing follows the automap: a linedef is mapped once the renderer draws any part of it
//! (`sight`), and the sectors either side of a mapped line are known, with what's in them.
//! What lines do is learned by using them: a line she sets off (pressing it, walking over it,
//! shooting it) is fired, and its effect on a sector is learned when she sees that sector move,
//! then or later. What a line *is* can be told on sight from its special type (not its
//! textures, which custom WADs draw however they like): switches and use-doors, exits, the keys
//! a lock needs, teleporters.

mod learning;
mod perception;
mod walls;
pub use walls::{Signs, Wall, THOROUGHNESS};

use crate::domain::Observation;
use crate::geom::{cells, dist, Point};
use crate::map::ML_MAPPED;
use crate::movers::Effects;
use crate::nav::Heights;
use crate::navigator::{Navigator, TriggerLine};
use crate::sight::Sight;
use crate::specials::{classify_line, Category, Keys, LineSpecial, Lock, Trigger};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

/// P_UseLines
pub const USE_RANGE: f64 = 64.0;
/// far enough for any gun line worth shooting
pub const SHOT_RANGE: f64 = 2048.0;
/// screen columns the view is worked out for (the engine's width)
pub const VIEW_WIDTH: i32 = 320;
/// S_CLIPPING_DIST: sounds further off aren't heard at all
pub const HEAR_RANGE: f64 = 1200.0;
/// how well she can tell where a sound came from: degrees...
pub const HEAR_BEARING: f64 = 15.0;
/// ...and units
pub const HEAR_DISTANCE: f64 = 64.0;
/// further than this in a tic is a teleport
pub const TELEPORT_JUMP: f64 = 64.0;
/// ...through a teleport line this near where she was
pub const TELEPORT_NEAR: f64 = 48.0;
/// a sound this near is something she'll see anyway
pub const NEAR_SOUND: f64 = 128.0;
/// a sound this near a known mover's is that mover...
pub const EXPECTED_RADIUS: f64 = 128.0;
/// ...which she set off at most this many tics before (later, it moved by itself)
pub const EXPECTED_FOR: i64 = 8 * 35;
/// a once-only line set off moves nothing in this long...
pub const TAKE_TICS: i64 = 35;
/// a sector starting to move this soon after a press: the press did it (later: in doubt)
pub const SURE_TICS: i64 = 8;
/// a lift's line set off this long ago at most: a mover of its heard starting is the lift on
/// its way back (the way down, three seconds' wait, and some to spare)
pub const LIFT_BACK_TICS: i64 = 6 * 35;
/// ...where it acts on what moved this lately: it didn't take (Doom leaves a switch on a busy
/// sector unused)
pub const BUSY_TICS: i64 = 200;
/// textures that make a line look like a switch, a door or a lift
pub const LOOKS_INTERACTIVE: [&str; 11] = [
    "SW1", "SW2", "DOOR", "BIGDOOR", "SPCDOOR", "EXITDOOR", "ZDOOR", "ICKDOOR", "ZELDOOR", "PLAT",
    "SUPPORT",
];

/// a wall suspected this much is worth a press of use
pub const SUSPICION_MIN: f64 = 2.0;

/// "the game says the line needs a key"
pub fn needs_key(message: &str) -> bool {
    let m = message.to_lowercase();
    let words: Vec<&str> = m
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let keyed = |w: &&str| matches!(*w, "key" | "keys" | "card" | "skull");
    // ("You need a blue card to open this door"; Boom's "Any key will open this door")
    match words.iter().position(|w| *w == "need") {
        Some(i) => words[i + 1..].iter().any(keyed),
        None => words.windows(2).any(|w| w == ["will", "open"]) && words.iter().any(keyed),
    }
}

/// "floor raise N" and the like: each press adds on.
fn adds_on(description: &str) -> bool {
    let mut words = description.split(|c: char| c.is_whitespace() || c == ',');
    while let Some(w) = words.next() {
        if w == "raise"
            && words
                .clone()
                .next()
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        {
            return true;
        }
    }
    false
}

/// What trying a line tries (or what it works): lines alike work the same thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mechanism {
    /// a door line: its door (the sector behind it; the line itself if none)
    Door(usize),
    /// the special and the tag
    Tag(u16, u16),
    /// the line alone
    Line(usize),
}

impl std::fmt::Display for Mechanism {
    /// As the logs have it: ('door', 31), ('tag', 61, 2), ('line', 7).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Mechanism::Door(s) => write!(f, "('door', {s})"),
            Mechanism::Tag(special, tag) => write!(f, "('tag', {special}, {tag})"),
            Mechanism::Line(li) => write!(f, "('line', {li})"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Use,
    Walk,
    Shoot,
}

impl How {
    pub fn name(self) -> &'static str {
        match self {
            How::Use => "use",
            How::Walk => "walk",
            How::Shoot => "shoot",
        }
    }
}

/// A line she set off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fired {
    pub line: usize,
    pub tic: i64,
    pub how: How,
    /// which try at the level (a once-only line works again in the next)
    pub life: i32,
}

/// What the explorer puts down in the knowledge itself (the rest she sees).
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// a wall pressed, suspecting it, with these keys held
    TriedWall(usize, Keys),
    /// a route failed stuck at this poly: the times it has now
    Stuck(usize, i32),
    /// a run-jump came down off its landing: the times it has now
    MissedJump(String, i32),
    /// a place she was stuck in with nothing to do
    Trap(BTreeSet<usize>, Keys),
    /// a switch pressed from here did nothing
    FailedPress(Point, usize),
}

/// A sound she heard: roughly which way and how far, not what made it.
#[derive(Clone, Copy, Debug)]
pub struct Heard {
    pub tic: i64,
    /// degrees, anticlockwise from east, from where she was
    pub bearing: f64,
    pub distance: f64,
    /// where that puts it (a guess)
    pub origin: Point,
    /// what made it was in view anyway
    pub seen: bool,
}

pub struct Knowledge {
    pub nav: Rc<Navigator>,
    pub width: i32,
    /// she gets hurt (no god mode): a floor's harm is learned from her health, else from
    /// standing on it
    pub mortal: bool,
    /// nothing can hurt her for now (a time through the level beforehand): a floor is felt as
    /// it would have hurt, not as harmless for her having stood on it unhurt
    pub immune: bool,
    /// a test run in which she plays as mortal and nothing hurts her (`--charmed`): what a
    /// floor does is taken from the map, since standing on it tells her nothing
    pub charmed: bool,
    /// sectors whose floor she's had end the level under her (the game's ending floor: it
    /// hurts her down to a tenth of her health, and that's the level over): an exit she knows
    pub exit_floors: BTreeSet<usize>,
    /// she can tell a switch or a door only by its look; else every line with an action is
    /// known on sight (peeking at the map)
    pub perceive: bool,
    pub mapped: BTreeSet<usize>,
    /// the mapped lines she's seen from their front side: a two-sided line's front face (a
    /// switch's, a door's) is only to be seen from there
    pub seen_front: BTreeSet<usize>,
    pub sectors: BTreeSet<usize>,
    /// as last seen
    pub seen_heights: BTreeMap<usize, Heights>,
    /// sector -> its heights when she first saw it
    pub first_heights: BTreeMap<usize, Heights>,
    /// sector -> the last tic it was in view
    pub seen_tic: BTreeMap<usize, i64>,
    pub fired: Vec<Fired>,
    /// a co-op game: once-only lines the other players have told her they set off (used up
    /// for her too: not to be tried)
    pub mates_used: BTreeSet<usize>,
    /// a co-op game: a gun the level put down stays there when picked up, and one she has
    /// already gives her nothing (`left_lying`)
    pub coop: bool,
    /// trigger id -> sectors whose effect she knows
    pub learned: BTreeMap<usize, BTreeSet<usize>>,
    /// teleport line used -> where it took her
    pub teleports: BTreeMap<usize, Point>,
    /// polys stood in
    pub visited: BTreeSet<usize>,
    /// lines walked over (from one poly into the next across them)
    pub crossed: BTreeSet<usize>,
    /// polys seen into (or in front of a mapped line)
    pub seen_polys: BTreeSet<usize>,
    /// by subsector: its polys are in `seen_polys` already
    subsectors_seen: Vec<bool>,
    pub heard: Vec<Heard>,
    /// sector stood on -> did it hurt
    pub felt: BTreeMap<usize, bool>,
    /// run-jump key -> times it came down off its landing
    pub missed_jumps: BTreeMap<String, i32>,
    /// places she got stuck in, nothing to do and no way out, each with the keys she held
    /// then (with a key she didn't have, the way out may be the door it opens)
    pub traps: Vec<(BTreeSet<usize>, Keys)>,
    /// poly -> times a route failed stuck there
    pub stuck_at: BTreeMap<usize, i32>,
    /// walls she's pressed use on, suspecting them -> the keys she held then (with a key she
    /// didn't have then, worth another press: a keyed door can look like the wall round it)
    pub tried_walls: BTreeMap<usize, Keys>,
    /// lines between her and a switch that did nothing
    pub in_the_way: BTreeSet<usize>,
    /// (trigger, tic it fired) -> what it did, worked out then: a floor raised "to the lowest
    /// ceiling round it" goes by the ceilings as they were, not as they are later (a door
    /// beside it opened since would change the answer)
    pub fired_effects: BTreeMap<(usize, i64), Effects>,
    /// ...and where each sector it moves was when it went off, as she'd last seen it: where
    /// what comes back by itself (a lift, a timed door) comes back to
    pub fired_rest: BTreeMap<(usize, i64), Vec<(usize, Heights)>>,
    /// what the explorer put down here itself (not seen: done), with the tic: so a run played
    /// back from its inputs (replay) knows it too
    pub journal: Vec<(i64, Note)>,
    /// lines the game said need a key when she pressed them: a door or a switch, however it
    /// looks
    pub locked: BTreeSet<usize>,
    /// what she's learned a line does, put down to it on timing alone: (tried key, sector) ->
    /// tic. The planner doesn't build on these; once nothing else is left the line is pressed
    /// again and watched (rechecked: (tried key, life) done)
    pub doubts: BTreeMap<(Mechanism, usize), i64>,
    pub rechecked: BTreeSet<(Mechanism, i32)>,
    /// sector -> what a hit from its floor does now (0: it doesn't hurt), for floors seen moved
    /// by a line that changes their type (this life)
    pub changed_floor: BTreeMap<usize, i32>,
    /// which floors look like they'd hurt (their flats: worked out once)
    looks: std::cell::OnceCell<Vec<bool>>,
    /// which lines are the face of a block that looks like a lift (`lift_face`: worked out once)
    lift_faces: std::cell::OnceCell<BTreeSet<usize>>,
    /// the sector each of the map's things lies in (None: off the mesh), found when first
    /// asked (`known_things`)
    thing_sectors: std::cell::OnceCell<Vec<Option<usize>>>,
    /// a radiation suit on till this tic
    pub suit_until: Option<i64>,
    /// tries at the level so far
    pub lives: i32,
    pub events: Vec<String>,
    pub(super) sight: Sight,
    /// line -> trigger ids
    by_line: BTreeMap<usize, Vec<usize>>,
    /// line -> its special
    info: BTreeMap<usize, LineSpecial>,
    pub last: Option<Observation>,
    /// (sector, since tic) on its floor
    standing: Option<(usize, i64)>,
    /// (sector, tic, health lost) last hurt standing on it
    hurt_on: Option<(usize, i64, f64)>,
    /// vertex -> lines ending there
    ends: BTreeMap<usize, Vec<usize>>,
    /// sector -> the smaller side of its bounding box (thin: a door)
    narrowness: Vec<f64>,
    /// a doubted line pressed again, watched: (fired, sectors in doubt)
    checking: Vec<(Fired, BTreeSet<usize>)>,
    /// where each sector's sounds come from: the middle of its bounding box (P_GroupLines)
    pub sound_origin: BTreeMap<usize, Point>,
    /// lines that get drawn when looked at (not two-sided ones alike on both sides)
    drawable: Vec<usize>,
    /// every sector's heights last tic
    live: Vec<Heights>,
    moving: BTreeSet<usize>,
    /// sector -> the tic it was last heard stopping
    stopped_at: BTreeMap<usize, i64>,
    /// sector -> the tic it was last heard moving
    moved_at: BTreeMap<usize, i64>,
    /// once-only lines set off: did they take? (with what they act on, and its heights then)
    taking: Vec<(Fired, BTreeSet<usize>, BTreeMap<usize, Heights>)>,
    /// per linedef: the subsectors its segs bound
    line_subsectors: BTreeMap<usize, BTreeSet<usize>>,
}

/// `Knowledge::known`: lines mapped, sectors, effects learned, doubts, untried switches and
/// doors, exits seen.
pub type Known = (usize, usize, usize, usize, usize, usize);

impl Knowledge {
    pub fn new(nav: Rc<Navigator>, mortal: bool, perceive: bool) -> Knowledge {
        let m = Arc::clone(&nav.map);
        let mut by_line: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for t in &nav.triggers {
            if let Some(li) = t.linedef() {
                by_line.entry(li).or_default().push(t.id);
            }
        }
        let info: BTreeMap<usize, LineSpecial> = m
            .linedefs
            .iter()
            .enumerate()
            .filter_map(|(i, l)| classify_line(l.special).map(|s| (i, s)))
            .collect();
        let mut boxes: BTreeMap<usize, [f64; 4]> = BTreeMap::new();
        for (li, l) in m.linedefs.iter().enumerate() {
            let (a, b) = m.line_seg(li);
            for s in [m.front_sector(l), m.back_sector(l)].into_iter().flatten() {
                let bx = boxes.entry(s).or_insert([
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                ]);
                for v in [a, b] {
                    bx[0] = bx[0].min(v.0);
                    bx[1] = bx[1].min(v.1);
                    bx[2] = bx[2].max(v.0);
                    bx[3] = bx[3].max(v.1);
                }
            }
        }
        let sound_origin = boxes
            .into_iter()
            .map(|(s, b)| (s, ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0)))
            .collect();
        let drawable = (0..m.linedefs.len())
            .filter(|&li| {
                let l = &m.linedefs[li];
                match m.sides(li) {
                    (Some(f), Some(b)) => {
                        let (sf, sb) = (&m.sectors[f], &m.sectors[b]);
                        (
                            sf.floor,
                            sf.ceiling,
                            &sf.floor_tex,
                            &sf.ceiling_tex,
                            sf.light,
                        ) != (
                            sb.floor,
                            sb.ceiling,
                            &sb.floor_tex,
                            &sb.ceiling_tex,
                            sb.light,
                        ) || !matches!(m.sidedefs[usize::from(l.front)].middle.as_str(), "-" | "")
                    }
                    _ => true,
                }
            })
            .collect();
        let mut line_subsectors: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for (ss, sub) in m.subsectors.iter().enumerate() {
            for seg in &m.segs[sub.first_seg..(sub.first_seg + sub.seg_count).min(m.segs.len())] {
                line_subsectors.entry(seg.linedef).or_default().insert(ss);
            }
        }
        let mut ends: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut boxes = vec![
            (
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY
            );
            m.sectors.len()
        ];
        for (i, l) in m.linedefs.iter().enumerate() {
            for v in [l.v1, l.v2] {
                ends.entry(v).or_default().push(i);
            }
            let (a, b) = m.line_seg(i);
            let (f, bk) = m.sides(i);
            for s in [f, bk].into_iter().flatten() {
                let bx = &mut boxes[s];
                *bx = (
                    bx.0.min(a.0).min(b.0),
                    bx.1.min(a.1).min(b.1),
                    bx.2.max(a.0).max(b.0),
                    bx.3.max(a.1).max(b.1),
                );
            }
        }
        let narrowness = boxes.iter().map(|b| (b.2 - b.0).min(b.3 - b.1)).collect();
        let mut k = Knowledge {
            sight: Sight::new(&m),
            nav,
            width: VIEW_WIDTH,
            mortal,
            immune: false,
            charmed: false,
            exit_floors: BTreeSet::new(),
            perceive,
            mapped: BTreeSet::new(),
            seen_front: BTreeSet::new(),
            sectors: BTreeSet::new(),
            seen_heights: BTreeMap::new(),
            first_heights: BTreeMap::new(),
            seen_tic: BTreeMap::new(),
            coop: false,
            mates_used: BTreeSet::new(),
            fired: Vec::new(),
            learned: BTreeMap::new(),
            teleports: BTreeMap::new(),
            visited: BTreeSet::new(),
            crossed: BTreeSet::new(),
            seen_polys: BTreeSet::new(),
            subsectors_seen: Vec::new(),
            heard: Vec::new(),
            felt: BTreeMap::new(),
            missed_jumps: BTreeMap::new(),
            traps: Vec::new(),
            stuck_at: BTreeMap::new(),
            tried_walls: BTreeMap::new(),
            in_the_way: BTreeSet::new(),
            journal: Vec::new(),
            fired_effects: BTreeMap::new(),
            fired_rest: BTreeMap::new(),
            locked: BTreeSet::new(),
            doubts: BTreeMap::new(),
            rechecked: BTreeSet::new(),
            changed_floor: BTreeMap::new(),
            looks: std::cell::OnceCell::new(),
            lift_faces: std::cell::OnceCell::new(),
            thing_sectors: std::cell::OnceCell::new(),
            suit_until: None,
            lives: 1,
            events: Vec::new(),
            by_line,
            info,
            last: None,
            standing: None,
            narrowness,
            hurt_on: None,
            ends,
            checking: Vec::new(),
            sound_origin,
            drawable,
            live: Vec::new(),
            moving: BTreeSet::new(),
            stopped_at: BTreeMap::new(),
            moved_at: BTreeMap::new(),
            taking: Vec::new(),
            line_subsectors,
        };
        for (i, l) in m.linedefs.iter().enumerate() {
            if l.flags & ML_MAPPED != 0 {
                k.map_line(i);
            }
        }
        k
    }

    fn trigger(&self, id: usize) -> &TriggerLine {
        &self.nav.triggers[id]
    }

    // --- doing ------------------------------------------------------------------------------

    /// Linedefs within `r` of `p`, by number.
    fn lines_near(&self, p: Point, r: f64) -> Vec<usize> {
        let m = &self.nav.map;
        let mut out: BTreeSet<usize> = BTreeSet::new();
        for cell in cells(p.0 - r, p.1 - r, p.0 + r, p.1 + r) {
            for &li in self.nav.mesh.line_grid.get(&cell).into_iter().flatten() {
                let (a, b) = m.line_seg(li);
                if crate::geom::segment_distance(a, b, p, p) <= r {
                    out.insert(li);
                }
            }
        }
        out.into_iter().collect()
    }

    /// Linedefs the segment a-b crosses, as (fraction along, line), nearest first.
    fn lines_along(&self, a: Point, b: Point) -> Vec<(f64, usize)> {
        let m = &self.nav.map;
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        let mut out = Vec::new();
        for cell in cells(a.0, a.1, b.0, b.1) {
            for &li in self.nav.mesh.line_grid.get(&cell).into_iter().flatten() {
                if !seen.insert(li) {
                    continue;
                }
                let (p, q) = m.line_seg(li);
                if let Some(t) = intersect(a, b, p, q) {
                    out.push((t, li));
                }
            }
        }
        out.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
        out
    }

    /// P_UseLines from `pos` facing `angle` (degrees): the first line along the use trace with
    /// a special she knows of, unless something shut is in the way first. A once-only line used
    /// this life has no special any more, so the trace goes past it.
    pub fn use_hits(&self, pos: Point, angle: f64, heights: &[Heights]) -> Option<usize> {
        let a = angle.to_radians();
        let end = (pos.0 + USE_RANGE * a.cos(), pos.1 + USE_RANGE * a.sin());
        for (_, li) in self.lines_along(pos, end) {
            if self.info.contains_key(&li) && !self.spent(li) {
                return Some(li);
            }
            match self.opening(li, heights) {
                Some((lo, hi)) if hi > lo => {}
                _ => return None,
            }
        }
        None
    }

    /// Is `li` an exit she knows of?
    pub fn is_exit(&self, li: usize) -> bool {
        self.info.get(&li).is_some_and(|i| i.category.is_exit())
    }

    fn front(&self, li: usize, x: f64, y: f64) -> bool {
        let (a, b) = self.nav.map.line_seg(li);
        (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0) <= 0.0
    }

    fn opening(&self, li: usize, heights: &[Heights]) -> Option<(f64, f64)> {
        let (Some(f), Some(b)) = self.nav.map.sides(li) else {
            return None;
        };
        Some((
            heights[f].floor.max(heights[b].floor),
            heights[f].ceiling.min(heights[b].ceiling),
        ))
    }

    /// Teleport line `li` and those joined to it end to end with the same tag (the same
    /// destination): the sides of one pad.
    pub fn teleport_pad(&self, li: usize) -> BTreeSet<usize> {
        let m = &self.nav.map;
        let tag = m.linedefs[li].tag;
        let same: Vec<usize> = self
            .info
            .iter()
            .filter(|&(&o, i)| {
                i.category == Category::Teleport && i.players && m.linedefs[o].tag == tag
            })
            .map(|(&o, _)| o)
            .collect();
        let mut pad = BTreeSet::from([li]);
        let mut todo = vec![li];
        while let Some(x) = todo.pop() {
            let l = &m.linedefs[x];
            for &o in &same {
                let ol = &m.linedefs[o];
                if !pad.contains(&o) && [ol.v1, ol.v2].iter().any(|v| *v == l.v1 || *v == l.v2) {
                    pad.insert(o);
                    todo.push(o);
                }
            }
        }
        pad
    }

    pub fn special(&self, li: usize) -> Option<&LineSpecial> {
        self.info.get(&li)
    }

    // --- what she can tell -----------------------------------------------------------------

    /// Mapped lines she can tell are switches or use-doors (or gun targets), not used yet. A
    /// gun target is told by its look, or by a face unlike the walls either side of it.
    pub fn interactables(&self) -> Vec<usize> {
        self.untried_lines(false)
    }

    /// As `interactables`, and with them the faces of what she has seen move that are a wall
    /// only from the side they're pressed from (`on_a_mover`'s `from_front`): the last
    /// resort's (`Explorer::lift_faces`).
    /// A co-op game: what another player has come to know of the level, known to her too (as
    /// they'd tell each other): what's been seen (lines, sectors, where's been walked, heights,
    /// the freshest sighting of each sector winning), and what's been learned (what lines do,
    /// where teleports go, walls with nothing behind, locked doors, floors that hurt or end the
    /// level, traps). What's of her own doing stays hers: what she pressed, doubts, sounds heard,
    /// where she got stuck. The polys seen are put in as they are; `subsectors_seen` is hers (it
    /// only spares work).
    pub fn share_from(&mut self, o: &Knowledge) {
        self.mapped.extend(&o.mapped);
        self.seen_front.extend(&o.seen_front);
        self.sectors.extend(&o.sectors);
        self.seen_polys.extend(&o.seen_polys);
        self.visited.extend(&o.visited);
        for (&s, &t) in &o.seen_tic {
            if self.seen_tic.get(&s).is_none_or(|&mine| mine < t) {
                self.seen_tic.insert(s, t);
                if let Some(&h) = o.seen_heights.get(&s) {
                    self.seen_heights.insert(s, h);
                }
            }
        }
        for (&s, &h) in &o.first_heights {
            self.first_heights.entry(s).or_insert(h);
        }
        for (&t, sectors) in &o.learned {
            self.learned.entry(t).or_default().extend(sectors);
        }
        for (&li, &p) in &o.teleports {
            self.teleports.entry(li).or_insert(p);
        }
        for (&li, &k) in &o.tried_walls {
            self.tried_walls.entry(li).or_insert(k);
        }
        self.locked.extend(&o.locked);
        self.exit_floors.extend(&o.exit_floors);
        for (&s, &hurts) in &o.felt {
            self.felt.entry(s).or_insert(hurts);
        }
        for t in &o.traps {
            if !self.traps.contains(t) {
                self.traps.push(t.clone());
            }
        }
    }

    /// A co-op game's gun she has already, lying where the level put it: it stays there for the
    /// others and gives her nothing, not even its ammo (`Fight::left_lying` is the fight's own).
    /// A key she has too: a netgame leaves every key where it lies (`P_TouchSpecialThing`).
    pub fn left_lying(&self, obs: &Observation, t: &crate::domain::Thing) -> bool {
        if self.coop && t.category == "Key" {
            return crate::specials::Key::had_already(t.name, obs.keys);
        }
        let Some(slot) = crate::bestiary::weapon_item(t.name).filter(|_| self.coop) else {
            return false;
        };
        let has = match t.name {
            "SuperShotgun" => obs.super_shotgun == Some(true),
            "Chainsaw" => obs.chainsaw == Some(true),
            _ => obs.weapons.as_ref().is_some_and(|w| w.contains(&slot)),
        };
        has && self.nav.map.things.iter().any(|m| {
            m.x.round() as i32 == t.x.round() as i32 && m.y.round() as i32 == t.y.round() as i32
        })
    }

    /// A line that works once only (W1, S1, G1, D1).
    pub fn once_only(&self, li: usize) -> bool {
        use crate::specials::Trigger;
        self.info.get(&li).is_some_and(|t| {
            matches!(
                t.trigger,
                Trigger::W1 | Trigger::S1 | Trigger::G1 | Trigger::D1
            )
        })
    }

    pub fn untried_lines(&self, faces_from_front: bool) -> Vec<usize> {
        let used: BTreeSet<Mechanism> = self
            .fired
            .iter()
            .filter(|f| self.counts(f))
            .map(|f| self.tried_key(f.line))
            .chain(self.mates_used.iter().map(|&li| self.tried_key(li)))
            .collect();
        self.mapped
            .iter()
            .copied()
            .filter(|&li| {
                self.info.get(&li).is_some_and(|i| {
                    (i.trigger.used() || i.trigger.shot())
                        && !used.contains(&self.tried_key(li))
                        && !i.category.is_exit()
                        && (!self.perceive
                            || self.looks_interactive(li)
                            || (self.seen_front.contains(&li) && self.lift_face(li))
                            || self.door_shaped(li)
                            || (i.trigger.used() && self.before_a_door(li))
                            || (i.trigger.used() && self.under_a_key(li))
                            || (i.trigger.used() && self.on_a_mover(li, faces_from_front))
                            || self.in_the_way.contains(&li)
                            || self.locked.contains(&li)
                            || (i.trigger.shot() && self.odd(li).0))
                })
            })
            .collect()
    }

    /// Put down something the explorer did (and keep it in the journal). What's new of it, for a
    /// failed press: the lines in the way.
    pub fn note(&mut self, n: Note) -> Vec<usize> {
        let tic = self.last.as_ref().map_or(0, |l| l.tic);
        let out = match &n {
            Note::TriedWall(li, keys) => {
                self.tried_walls.insert(*li, *keys);
                Vec::new()
            }
            Note::Stuck(p, times) => {
                self.stuck_at.insert(*p, *times);
                Vec::new()
            }
            Note::MissedJump(key, times) => {
                self.missed_jumps.insert(key.clone(), *times);
                Vec::new()
            }
            Note::Trap(polys, keys) => {
                self.traps.push((polys.clone(), *keys));
                Vec::new()
            }
            Note::FailedPress(at, li) => self.failed_press(*at, *li),
        };
        self.journal.push((tic, n));
        out
    }

    /// A switch or door pressed from `at` did nothing: what's in the way of the press (lines
    /// along the way to it, near her) is worth a go itself. The lines are noted.
    fn failed_press(&mut self, at: Point, li: usize) -> Vec<usize> {
        let (a, b) = self.nav.map.line_seg(li);
        let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let mut out = Vec::new();
        for (_, other) in self.lines_along(at, mid) {
            if other != li && dist(at, mid) <= 2.0 * USE_RANGE && self.in_the_way.insert(other) {
                out.push(other);
            }
        }
        out
    }

    /// What a line works, as far as she can tell: lines with the same special and tag work the
    /// same thing (the faces of one set of bars), as do door lines on the same door.
    pub fn mechanism(&self, li: usize) -> Mechanism {
        let m = &self.nav.map;
        let l = &m.linedefs[li];
        if self
            .info
            .get(&li)
            .is_some_and(|i| matches!(i.trigger, Trigger::D1 | Trigger::DR))
        {
            return Mechanism::Door(m.back_sector(l).unwrap_or(li));
        }
        if l.tag != 0 {
            return Mechanism::Tag(l.special, l.tag);
        }
        Mechanism::Line(li)
    }

    /// What trying a line tries: its mechanism. But for a line whose every press adds on (a
    /// stair built from where it is, a floor raised by so much), each line is worth a press of
    /// its own.
    pub fn tried_key(&self, li: usize) -> Mechanism {
        if self
            .info
            .get(&li)
            .is_some_and(|i| i.category == Category::Stairs || adds_on(&i.description))
        {
            return Mechanism::Line(li);
        }
        self.mechanism(li)
    }

    /// Has she worked that line, or one that works the same (`tried_key`)?
    pub fn tried(&self, li: usize) -> bool {
        let key = self.tried_key(li);
        self.fired
            .iter()
            .any(|f| self.counts(f) && self.tried_key(f.line) == key)
    }

    /// Does that press count as the line tried? This try at the level's do; one of an earlier
    /// try's only if she learned what it does. The level begun again, what a press did is
    /// undone, and a switch she pressed the time before without seeing what it moved is one
    /// she knows nothing of and hasn't pressed: left as tried, the door it opens stays shut
    /// for good (E1M5: the closet with the blue key, every go after the first).
    fn counts(&self, f: &Fired) -> bool {
        f.life == self.lives
            || self
                .by_line
                .get(&f.line)
                .into_iter()
                .flatten()
                .any(|ti| self.learned.get(ti).is_some_and(|l| !l.is_empty()))
    }

    /// Exit lines she can tell are there: mapped ones, or walk-over ones in a sector she has
    /// seen (they're seldom drawn themselves; the exit room is).
    pub fn exits(&self) -> Vec<usize> {
        let m = &self.nav.map;
        self.info
            .iter()
            .filter(|&(&i, info)| {
                let (f, b) = m.sides(i);
                info.category.is_exit()
                    && (self.mapped.contains(&i)
                        || (info.trigger.walked()
                            && [f, b]
                                .into_iter()
                                .flatten()
                                .any(|s| self.sectors.contains(&s))))
            })
            .map(|(&i, _)| i)
            .collect()
    }

    /// The keys a line she has seen needs (told on sight).
    pub fn lock(&self, li: usize) -> Lock {
        self.info.get(&li).map_or(Lock::None, |i| i.lock)
    }

    /// Teleport lines she can tell are there (mapped, or in a sector she has seen).
    pub fn teleporters(&self) -> Vec<usize> {
        let m = &self.nav.map;
        self.info
            .iter()
            .filter(|&(&i, info)| {
                let (f, b) = m.sides(i);
                info.category == Category::Teleport
                    && info.players
                    && (self.mapped.contains(&i)
                        || [f, b]
                            .into_iter()
                            .flatten()
                            .any(|s| self.sectors.contains(&s)))
            })
            .map(|(&i, _)| i)
            .collect()
    }

    /// The map's things in sectors she has seen (at the skill played).
    pub fn known_things(&self) -> Vec<crate::map::Thing> {
        let nav = &self.nav;
        // (where a thing of the map lies doesn't change: found once. Each asking found the
        // poly under every thing of the level again, eight thousand of them on Sunder MAP15,
        // and it's asked several times for each list of what she could do)
        let sectors = self.thing_sectors.get_or_init(|| {
            nav.map
                .things
                .iter()
                .map(|t| nav.mesh.poly_at((t.x, t.y)).map(|p| nav.sector_of_poly(p)))
                .collect()
        });
        nav.map
            .things
            .iter()
            .zip(sectors)
            .filter(|(t, s)| t.in_skill(nav.skill) && s.is_some_and(|s| self.sectors.contains(&s)))
            .map(|(t, _)| *t)
            .collect()
    }

    /// The last tic a line was first fired whose effect hasn't been seen at all, if any (or
    /// pressed or shot again: a lift is down only a while, and one pressed to be watched has to
    /// be looked for after each press, not only the first).
    pub fn unexplained_since(&self) -> Option<i64> {
        // And a teleport she's been through does what it does, takes her there: nothing to look
        // round for.
        let explained: BTreeSet<i64> = self
            .learned
            .iter()
            .filter(|(_, s)| !s.is_empty())
            .map(|(&i, _)| self.trigger(i).line)
            .chain(self.teleports.keys().map(|&l| l as i64))
            .collect();
        let mut first: BTreeMap<usize, i64> = BTreeMap::new();
        for f in &self.fired {
            if f.how == How::Walk {
                first.entry(f.line).or_insert(f.tic);
            } else {
                first.insert(f.line, f.tic);
            }
        }
        first
            .iter()
            .filter(|&(&l, _)| !explained.contains(&(l as i64)))
            .map(|(_, &t)| t)
            .max()
    }

    /// Known sectors not closed on the automap yet: sector -> its lines that would be drawn if
    /// looked at (walls, steps, windows) but haven't been. In the order the sectors first come
    /// up, line by line.
    pub fn unseen_walls(&self) -> Vec<(usize, Vec<usize>)> {
        let m = &self.nav.map;
        let mut out: Vec<(usize, Vec<usize>)> = Vec::new();
        for &li in &self.drawable {
            if self.mapped.contains(&li) {
                continue;
            }
            let (f, b) = m.sides(li);
            for s in [f, b].into_iter().flatten() {
                if self.sectors.contains(&s) {
                    match out.iter_mut().find(|(x, _)| *x == s) {
                        Some((_, v)) => v.push(li),
                        None => out.push((s, vec![li])),
                    }
                }
            }
        }
        out
    }

    /// The level started again (after dying): what she knows of the map stays; what was so this
    /// time goes. The heights she knows go back to the map's.
    pub fn restart(&mut self) {
        let m = Arc::clone(&self.nav.map);
        for &s in &self.sectors {
            self.seen_heights.insert(
                s,
                Heights {
                    floor: m.sectors[s].floor,
                    ceiling: m.sectors[s].ceiling,
                },
            );
        }
        self.suit_until = None;
        self.changed_floor.clear();
        self.crossed.clear(); // (the walk-over lines set again)
        self.last = None;
        self.standing = None;
        self.hurt_on = None;
        self.live.clear();
        self.moving.clear();
        self.moved_at.clear();
        self.stopped_at.clear();
        self.taking.clear();
        self.lives += 1;
        self.events.push(format!(
            "--- life {}: the level from the start, knowing what she knew",
            self.lives
        ));
    }

    /// Born again at her start in a co-op game: the level goes on as it is, and all she knows of
    /// it holds (heights, lines set off, what's taken). Only what was hers goes: where she stood,
    /// the suit's time, the floor hurting her. Not a new life of the level's (`lives` as it was:
    /// what she set off is of this one still).
    pub fn reborn(&mut self) {
        self.suit_until = None;
        self.last = None;
        self.standing = None;
        self.hurt_on = None;
        self.events
            .push("--- born again at the start: the level as it is".to_string());
    }

    /// Where she can plan to go: the parts of the map she's seen into or stood in.
    pub fn known_polys(&self) -> BTreeSet<usize> {
        self.seen_polys.union(&self.visited).copied().collect()
    }

    /// Triggers whose effect on some sectors she has learned, with those sectors; also the
    /// other lines of the same mechanism as far as they're mapped, which she takes to do the
    /// same.
    /// The sectors crushers she's learned the lines of move (not their stops), by kind (one that
    /// holds her over one that doesn't, if two move a sector).
    pub fn crusher_sectors(&self) -> BTreeMap<usize, crate::specials::CrusherKind> {
        let mut out: BTreeMap<usize, crate::specials::CrusherKind> = BTreeMap::new();
        for (t, sectors) in self.known_triggers() {
            let Some(kind) = crate::specials::crusher_kind(t.info.special) else {
                continue;
            };
            for s in sectors {
                let e = out.entry(s).or_insert(kind);
                if kind.holds && !e.holds {
                    *e = kind;
                }
            }
        }
        out
    }

    pub fn known_triggers(&self) -> Vec<(TriggerLine, BTreeSet<usize>)> {
        let mut by_mechanism: BTreeMap<Mechanism, BTreeSet<usize>> = BTreeMap::new();
        for (&i, sectors) in &self.learned {
            let t = self.trigger(i);
            if let (false, Some(li)) = (sectors.is_empty(), t.linedef()) {
                by_mechanism
                    .entry(self.mechanism(li))
                    .or_default()
                    .extend(sectors.iter().copied());
            }
        }
        let mut out = Vec::new();
        for t in &self.nav.triggers {
            let Some(li) = t.linedef() else {
                // What the last of a kind dying moves, seen to.
                if let Some(l) = self.learned.get(&t.id).filter(|l| !l.is_empty()) {
                    out.push((t.clone(), l.clone()));
                }
                continue;
            };
            if let Some(l) = self.learned.get(&t.id).filter(|l| !l.is_empty()) {
                out.push((t.clone(), l.clone()));
            } else if self.mapped.contains(&li)
                && let Some(same) = by_mechanism.get(&self.mechanism(li))
            {
                let both: BTreeSet<usize> = t
                    .effects
                    .iter()
                    .map(|(s, _)| *s)
                    .filter(|s| same.contains(s))
                    .collect();
                if !both.is_empty() {
                    out.push((t.clone(), both));
                }
            }
        }
        out
    }

    /// The switches and doors she knows of and hasn't worked, and the exits, as one number:
    /// the same again, there's none she hadn't. (Cheap: no ways worked out.)
    pub fn workable(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.interactables().hash(&mut h);
        self.exits().hash(&mut h);
        h.finish()
    }

    /// How much she knows, as counts (lines mapped, sectors, lines fired, effects learned): the
    /// same again, nothing new has come into view or been found out.
    pub fn amount(&self) -> [usize; 4] {
        [
            self.mapped.len(),
            self.sectors.len(),
            self.fired.len(),
            self.learned.values().map(BTreeSet::len).sum::<usize>(),
        ]
    }

    /// What she knows that a route could turn on: the summary but for the lines fired (a wall
    /// pressed that did nothing is no news to the planner)
    pub fn known_summary(&self) -> String {
        let m = &self.nav.map;
        format!(
            "{}/{} lines, {}/{} sectors, {} effects learned ({} in doubt), {} untried switches/doors, {} exits seen",
            self.mapped.len(),
            m.linedefs.len(),
            self.sectors.len(),
            m.sectors.len(),
            self.learned.values().map(BTreeSet::len).sum::<usize>(),
            self.doubts.len(),
            self.interactables().len(),
            self.exits().len()
        )
    }

    pub fn summary(&self) -> String {
        let m = &self.nav.map;
        format!(
            "{}/{} lines, {}/{} sectors, {} fired, {} effects learned ({} in doubt), {} untried switches/doors, {} exits seen",
            self.mapped.len(),
            m.linedefs.len(),
            self.sectors.len(),
            m.sectors.len(),
            self.fired.len(),
            self.learned.values().map(BTreeSet::len).sum::<usize>(),
            self.doubts.len(),
            self.interactables().len(),
            self.exits().len()
        )
    }

    /// What she knows of the map, to tell whether anything's been learned since: `summary`
    /// without the count of lines fired (a teleporter walked again is nothing new).
    pub fn known(&self) -> Known {
        (
            self.mapped.len(),
            self.sectors.len(),
            self.learned.values().map(BTreeSet::len).sum(),
            self.doubts.len(),
            self.interactables().len(),
            self.exits().len(),
        )
    }

    /// Sectors last tic, as the knowledge saw them move.
    /// When what she knew to be moving last started or stopped, this go; none while something
    /// she knows of is still on its way.
    pub fn last_moved(&self) -> Option<i64> {
        if !self.moving.is_empty() {
            return None;
        }
        self.moved_at
            .values()
            .chain(self.stopped_at.values())
            .copied()
            .max()
    }

    /// As `last_moved`, but for what a press at `since` of a line that moves `own` didn't
    /// itself set going: one of its own sectors that started after the press is the press's
    /// doing, and no news. (One of its own already on its way when she pressed, and stopped
    /// since, is: the press did nothing to it.)
    pub fn last_moved_but(&self, own: &BTreeSet<usize>, since: i64) -> Option<i64> {
        if !self.moving.is_empty() {
            return None;
        }
        let hers = |s: &usize| own.contains(s) && self.moved_at.get(s).is_some_and(|&t| t >= since);
        self.moved_at
            .iter()
            .chain(self.stopped_at.iter())
            .filter(|(s, _)| !hers(s))
            .map(|(_, &t)| t)
            .max()
    }

    pub fn moved_at(&self, s: usize) -> Option<i64> {
        self.moved_at.get(&s).copied()
    }

    /// Has sector s been still, after moving, for at least `tics` (by the sounds of its starts and
    /// stops)? Not if it's moving, or never seen to move.
    /// Is sector s moving now, as she hears it?
    pub fn is_moving(&self, s: usize) -> bool {
        self.moving.contains(&s)
    }

    pub fn stopped_for(&self, s: usize, tic: i64, tics: i64) -> bool {
        !self.moving.contains(&s) && self.stopped_at.get(&s).is_some_and(|&t| tic - t >= tics)
    }
}

/// What a suspected wall hides: the sector behind it, or (none) the line itself; or the run of
/// walls it's one of, all alike (the lowest numbered of them), where one pressed is as good
/// as any.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Behind {
    Sector(usize),
    Line(usize),
    Run(usize),
}

fn segment_point_distance(a: Point, b: Point, p: Point) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0)
    };
    dist(p, (a.0 + t * dx, a.1 + t * dy))
}

/// Where along a-b it crosses p-q (0..1), or None.
fn intersect(a: Point, b: Point, p: Point, q: Point) -> Option<f64> {
    let (rx, ry) = (b.0 - a.0, b.1 - a.1);
    let (sx, sy) = (q.0 - p.0, q.1 - p.1);
    let den = rx * sy - ry * sx;
    if den == 0.0 {
        return None;
    }
    let t = ((p.0 - a.0) * sy - (p.1 - a.1) * sx) / den;
    let u = ((p.0 - a.0) * ry - (p.1 - a.1) * rx) / den;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::needs_key;

    /// Every lock message the game has (doors and switches, keys, cards and skulls, Boom's
    /// any and all) is one; a pickup's isn't.
    #[test]
    fn lock_messages() {
        for m in [
            "You need a blue card to open this door",
            "You need a red key to activate this object",
            "You need a yellow skull to open this door",
            "Any key will open this door",
            "You need all six keys to open this door",
        ] {
            assert!(needs_key(m), "{m}");
        }
        assert!(!needs_key("Picked up a blue keycard."));
        assert!(!needs_key("You got the shotgun!"));
    }
}
