// 📡 Trading signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! The level's triggers and from where each can be set off; teleports; trenches.

use std::collections::{BTreeMap, BTreeSet};

use super::Teleport;
use super::{
    box_hits_segment, spot_in_poly, TriggerLine, EXIT_FLOOR, MAX_STEP, MIN_SHOT_SPAN,
    PLAYER_HEIGHT, PLAYER_RADIUS, SHOT_HEIGHT, TELEPORTERS_FOR_MONSTERS, TELEPORTERS_FOR_PLAYERS,
    TELEPORT_DEST, USE_REACH,
};
use crate::det::HashMap;
use crate::geom::{cells, closest_point, dist, segment_distance, segments_cross, Cell, Point, Seg};
use crate::map::{MapData, ML_BLOCKING, ML_BLOCKMONSTERS, ML_BLOCKPLAYERS, NO_SIDEDEF};
use crate::mesh::{inside, Mesh, Poly};
use crate::movers::{is_stairs, MoverModel};
use crate::nav::Heights;
use crate::specials::{classify_line, Category, LineSpecial, Lock, Trigger};

const BARON: u16 = 3003;
const CYBERDEMON: u16 = 16;
const SPIDER: u16 = 7;
const MANCUBUS: u16 = 67;
const ARACHNOTRON: u16 = 68;
const KEEN: u16 = 72;

fn monster_height(kind: u16) -> f64 {
    match kind {
        CYBERDEMON => 110.0,
        SPIDER => 100.0,
        KEEN => 72.0,
        _ => 64.0,
    }
}

fn monster_name(kind: u16) -> &'static str {
    match kind {
        BARON => "Barons of Hell",
        CYBERDEMON => "Cyberdemons",
        SPIDER => "Spider Masterminds",
        MANCUBUS => "Mancubi",
        ARACHNOTRON => "Arachnotrons",
        _ => "Commander Keens",
    }
}

/// A_BossDeath on these maps: (monster, tag, the special whose effect it has (0: none),
/// category).
fn boss_rules(map: &str) -> Vec<(u16, u16, u16, Category)> {
    match map {
        "E1M8" => vec![(BARON, 666, 38, Category::Floor)],
        "E2M8" => vec![(CYBERDEMON, 0, 0, Category::Exit)],
        "E3M8" => vec![(SPIDER, 0, 0, Category::Exit)],
        "E4M6" => vec![(CYBERDEMON, 666, 109, Category::Door)],
        "E4M8" => vec![(SPIDER, 666, 38, Category::Floor)],
        "MAP07" => vec![
            (MANCUBUS, 666, 38, Category::Floor),
            (ARACHNOTRON, 667, 30, Category::Floor),
        ],
        _ => Vec::new(),
    }
}

/// The kinds of monster (by class name) whose last death moves something on this map.
pub(super) fn boss_death_kinds(map: &str) -> Vec<&'static str> {
    boss_rules(map)
        .into_iter()
        .filter(|r| r.1 != 0)
        .filter_map(|r| match r.0 {
            BARON => Some("BaronOfHell"),
            CYBERDEMON => Some("Cyberdemon"),
            SPIDER => Some("SpiderMastermind"),
            MANCUBUS => Some("Fatso"),
            ARACHNOTRON => Some("Arachnotron"),
            _ => None,
        })
        .collect()
}

/// A sector lower than everything round it and too narrow anywhere for the player's box can't
/// be stood in: the box always rests on the floor beside it (an 8-unit slot in a floor, a
/// narrow channel round a bridge: no pits). The planner sees it at its lowest neighbour's
/// floor (and follows them as they move: with_trenches); the movers keep the real heights.
/// Returns trench -> its neighbours.
///
/// Exactly as wide as the box is too narrow: the game takes a box that only touches a line as
/// clear of it (PIT_CheckLine), so she'd be in the slot only standing dead centre to the last
/// fraction of a unit, and walking she's always over one side or the other. And a door whose
/// floor is such a slot is one too: a door moves its ceiling, the floor under it never.
/// a slot's a place to stand only with this much room to spare on each side
const SLOT_SPARE: f64 = 0.5;

pub(super) fn fill_trenches(
    m: &MapData,
    mesh: &Mesh,
    movers: &mut MoverModel,
) -> BTreeMap<usize, Vec<usize>> {
    let mut moved: BTreeSet<usize> = BTreeSet::new();
    let mut doors: BTreeSet<usize> = BTreeSet::new();
    for l in m.linedefs.iter().filter(|l| l.special != 0) {
        let door = classify_line(l.special).is_some_and(|i| i.category.is_door());
        let to = if door { &mut doors } else { &mut moved };
        to.extend(m.tagged_sectors(l.tag));
        if l.two_sided() {
            to.extend(m.back_sector(l));
        }
    }
    let r = PLAYER_RADIUS;
    let mut out = BTreeMap::new();
    for sec in &m.sectors {
        let si = sec.index;
        if moved.contains(&si) {
            continue;
        }
        let mut bounds: Vec<Seg> = Vec::new();
        let mut around: BTreeSet<usize> = BTreeSet::new();
        for (li, l) in m.linedefs.iter().enumerate() {
            let (f, b) = (m.front_sector(l), m.back_sector(l));
            if f != Some(si) && b != Some(si) || f == b {
                continue;
            }
            bounds.push(m.line_seg(li));
            if let Some(o) = if f == Some(si) { b } else { f } {
                around.insert(o);
            }
        }
        let Some(low) = around
            .iter()
            .map(|&o| movers.real[o].floor)
            .reduce(f64::min)
        else {
            continue;
        };
        // (no room over it ever: nothing to walk over. A door's room is as it opens)
        if low <= sec.floor || (sec.ceiling - low < PLAYER_HEIGHT && !doors.contains(&si)) {
            continue;
        }
        let fits = mesh
            .live_polys()
            .filter(|(_, p)| p.sector == si)
            .any(|(_, poly)| {
                let (x0, x1) = poly
                    .vertices
                    .iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                        (a.min(v.0), b.max(v.0))
                    });
                let (y0, y1) = poly
                    .vertices
                    .iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                        (a.min(v.1), b.max(v.1))
                    });
                let mut x = x0;
                while x <= x1 {
                    let mut y = y0;
                    while y <= y1 {
                        // (and with room to spare there or a touch to one side: a fit with
                        // none isn't one)
                        let clear = |x: f64, y: f64, r: f64| {
                            !bounds.iter().any(|&e| box_hits_segment(x, y, r, e))
                        };
                        let s = SLOT_SPARE;
                        if inside(&poly.vertices, x, y)
                            && clear(x, y, r)
                            && [(0.0, 0.0), (s, s), (s, -s), (-s, s), (-s, -s)]
                                .iter()
                                .any(|d| clear(x + d.0, y + d.1, r + s))
                        {
                            return true;
                        }
                        y += 4.0;
                    }
                    x += 4.0;
                }
                false
            });
        if !fits {
            out.insert(si, around.iter().copied().collect());
            movers.initial[si] = Heights {
                floor: low,
                ceiling: sec.ceiling,
            };
        }
    }
    out
}

/// The first teleport destination in each sector, and the teleport lines that go there.
pub(super) fn find_teleports(m: &MapData, mesh: &Mesh) -> Vec<Teleport> {
    let mut dests: BTreeMap<usize, (usize, Point)> = BTreeMap::new();
    for t in m.things.iter().filter(|t| t.kind == TELEPORT_DEST) {
        if let Some(p) = mesh.poly_at((t.x, t.y)) {
            dests.entry(mesh.poly(p).sector).or_insert((p, (t.x, t.y)));
        }
    }
    let mut out = Vec::new();
    for line in m
        .linedefs
        .iter()
        .filter(|l| TELEPORTERS_FOR_PLAYERS.contains(&l.special))
    {
        for s in m.tagged_sectors(line.tag) {
            if let Some(&(poly, point)) = dests.get(&s) {
                let src_polys = mesh
                    .live_polys()
                    .filter(|(_, p)| p.lines_front.contains(&line.index))
                    .map(|(i, _)| i)
                    .collect();
                out.push(Teleport {
                    line: line.index,
                    src_polys,
                    dest_poly: poly,
                    dest: point,
                });
                break;
            }
        }
    }
    out
}

/// Lines that block sight and hitscans: one-sided, or shut at the start; by grid cell.
pub(super) fn sight_blockers(
    m: &MapData,
    movers: &MoverModel,
) -> HashMap<Cell, Vec<(Point, Point, usize)>> {
    let init = &movers.initial;
    let mut out: HashMap<Cell, Vec<(Point, Point, usize)>> = HashMap::default();
    for (li, l) in m.linedefs.iter().enumerate() {
        let (f, b) = (m.front_sector(l), m.back_sector(l));
        let shut = match (f, b) {
            (Some(f), Some(b)) => {
                init[f].ceiling.min(init[b].ceiling) - init[f].floor.max(init[b].floor) <= 0.0
            }
            _ => true,
        };
        if shut {
            let (a, c) = m.line_seg(li);
            for cell in cells(a.0, a.1, c.0, c.1) {
                out.entry(cell).or_default().push((a, c, li));
            }
        }
    }
    out
}

/// What's shut in the way of a press: sectors shut in themselves, and pairs of sectors with no
/// gap between them.
type UseGates = (BTreeSet<usize>, BTreeSet<(usize, usize)>);

/// Gates on presses found while working out the triggers.
type Gates = (
    HashMap<(usize, usize), BTreeSet<usize>>,
    HashMap<(usize, usize), BTreeSet<(usize, usize)>>,
    HashMap<(usize, usize), (f64, f64)>,
    HashMap<(usize, usize), StandGates>,
);

/// Where a press can be stood for in a poly, each place by the lines of moving sectors her box
/// is over there, (front, back): one of the places must have the box clear over all its lines.
pub type StandGates = Vec<Vec<(usize, usize)>>;
/// the places kept for a press from one poly
const STAND_PLACES: usize = 6;
/// a press reaches this far from her centre (the game's 64, less a little)
const PRESS_REACH: f64 = 62.0;
/// ...and a spot she's sent to press from is this near at most, for the units she stops short
const SPOT_REACH: f64 = 54.0;
/// ...and this square to the line: the sine of the angle between her aim and the line (0.5:
/// thirty degrees off its face at least)
const SPOT_SQUARE: f64 = 0.5;

pub(super) struct Analysis<'a> {
    m: &'a MapData,
    mesh: &'a Mesh,
    movers: &'a MoverModel,
    obstacle_grid: &'a HashMap<Cell, Vec<Seg>>,
    skill: i32,
    sight: HashMap<Cell, Vec<(Point, Point, usize)>>,
    /// tagged sectors and door sectors
    may_move: BTreeSet<usize>,
    use_gates: HashMap<(usize, usize), BTreeSet<usize>>,
    use_line_gates: HashMap<(usize, usize), BTreeSet<(usize, usize)>>,
    shot_floors: HashMap<(usize, usize), (f64, f64)>,
    /// switch line -> its face (`switch_face`)
    pub(super) switch_faces: HashMap<usize, crate::nav::SwitchFace>,
    stand_gates: HashMap<(usize, usize), StandGates>,
    /// (use line, poly) -> where in the poly it's pressed from (`press_point_in`)
    press_spots: HashMap<(usize, usize), Vec<Point>>,
}

impl<'a> Analysis<'a> {
    pub(super) fn new(
        m: &'a MapData,
        mesh: &'a Mesh,
        movers: &'a MoverModel,
        obstacle_grid: &'a HashMap<Cell, Vec<Seg>>,
        skill: i32,
    ) -> Self {
        let mut may_move: BTreeSet<usize> = m
            .sectors
            .iter()
            .filter(|s| s.tag != 0)
            .map(|s| s.index)
            .collect();
        for l in &m.linedefs {
            if classify_line(l.special)
                .is_some_and(|i| matches!(i.trigger, Trigger::D1 | Trigger::DR))
            {
                may_move.extend(m.back_sector(l));
            }
        }
        Analysis {
            m,
            mesh,
            movers,
            obstacle_grid,
            skill,
            sight: sight_blockers(m, movers),
            may_move,
            use_gates: HashMap::default(),
            use_line_gates: HashMap::default(),
            shot_floors: HashMap::default(),
            switch_faces: HashMap::default(),
            stand_gates: HashMap::default(),
            press_spots: HashMap::default(),
        }
    }

    pub(super) fn take_gates(&mut self) -> Gates {
        (
            std::mem::take(&mut self.use_gates),
            std::mem::take(&mut self.use_line_gates),
            std::mem::take(&mut self.shot_floors),
            std::mem::take(&mut self.stand_gates),
        )
    }

    pub(super) fn take_press_spots(&mut self) -> HashMap<(usize, usize), Vec<Point>> {
        std::mem::take(&mut self.press_spots)
    }

    fn affected(&self, li: usize, info: &LineSpecial) -> Vec<usize> {
        let l = &self.m.linedefs[li];
        if matches!(info.trigger, Trigger::D1 | Trigger::DR) {
            return self.m.back_sector(l).into_iter().collect();
        }
        self.m.tagged_sectors(l.tag)
    }

    pub(super) fn find_triggers(&mut self) -> Vec<TriggerLine> {
        let (m, mesh) = (self.m, self.mesh);
        let mut touching_front: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        let mut touching_any: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        let mut crossing: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
        for (i, poly) in mesh.live_polys() {
            for &li in &poly.lines_front {
                touching_front.entry(li).or_default().insert(i);
                touching_any.entry(li).or_default().insert(i);
            }
            for &li in &poly.lines_back {
                touching_any.entry(li).or_default().insert(i);
            }
        }
        for portal in &mesh.portals {
            if let Some(li) = portal.linedef {
                crossing.entry(li).or_default().extend([portal.a, portal.b]);
            }
        }
        let mut out: Vec<TriggerLine> = Vec::new();
        for line in &m.linedefs {
            let li = line.index;
            let Some(info) = classify_line(line.special) else {
                continue;
            };
            if !info.players
                || info.trigger == Trigger::None
                || matches!(
                    info.category,
                    Category::Light | Category::Other | Category::Teleport
                )
            {
                continue;
            }
            let activators: BTreeSet<usize> = match info.trigger {
                Trigger::S1 | Trigger::SR | Trigger::D1 | Trigger::DR => {
                    let mut a = touching_front.get(&li).cloned().unwrap_or_default();
                    a.extend(self.polys_in_use_range(li));
                    a
                }
                Trigger::W1 | Trigger::WR => {
                    let mut a = crossing.get(&li).cloned().unwrap_or_default();
                    a.extend(touching_any.get(&li).into_iter().flatten().copied());
                    // A line drawn across open floor that the nodes never split it by: no poly
                    // has an edge along it, but walking over it sets it off all the same. Set
                    // off from the polys it runs through. (TNT MAP27: the exit, a square of
                    // walk-over exit lines with one sector both sides round where the last
                    // teleporter puts her; to the planner "not reachable even in principle")
                    if a.is_empty() {
                        let (p1, p2) = m.line_seg(li);
                        let length = dist(p1, p2);
                        let steps = (length / 8.0).ceil().max(1.0) as usize;
                        for k in 0..=steps {
                            let t = k as f64 / steps as f64;
                            let at = (p1.0 + (p2.0 - p1.0) * t, p1.1 + (p2.1 - p1.1) * t);
                            a.extend(mesh.poly_inside(at));
                        }
                    }
                    a
                }
                _ => self.gun_activators(li, touching_any.get(&li).cloned().unwrap_or_default()),
            };
            // A switch whose face is the upper or the lower part of a line with a way through
            // it is pressed only from a floor its face can be seen from, the heights as they
            // are then: not far over her head nor under her feet, nor before it shows at all.
            // (The game's press has no height to it. E1M5: the switch at the top of each rising
            // platform in the nukage, pressed from the platform down at the bottom, 270 under
            // it, where it does nothing; and then, shut in at the top beside the other one,
            // which works the same thing, she counted it tried.)
            if matches!(info.trigger, Trigger::S1 | Trigger::SR)
                && let Some(face) = self.switch_face(li)
            {
                self.switch_faces.insert(li, face);
            }
            let sectors = self.affected(li, &info);
            let shift_from = (is_stairs(line.special) && sectors.len() == 1)
                .then(|| (sectors[0], self.movers.initial[sectors[0]].floor));
            let effects = self.movers.effects(line.special, &sectors, None);
            out.push(TriggerLine {
                id: 0,
                line: li as i64,
                info,
                sectors,
                effects,
                activators,
                shift_from,
                relevant: None,
                keep: None,
            });
        }
        // (a gun line shot only from where the floor can be at a height the shot hits it: from a
        // raised floor at its top, say, never from the floor of the room round it)
        let mut floors: BTreeMap<usize, Vec<f64>> = BTreeMap::new();
        for t in &out {
            for (s, hs) in &t.effects {
                floors
                    .entry(*s)
                    .or_default()
                    .extend(hs.iter().map(|h| h.floor));
            }
        }
        // (and from behind what's shut only where it's opened for good: a door that shuts
        // again is in the shot's way as often as not by the time it's made, and a shot that
        // hits the door is a gun line "tried". Memento Mori MAP27: a door's gun line, offered
        // from outside the yellow door of the room before it; she shot as that door opened,
        // nothing came of it, and the line wasn't gone back to for half an hour)
        let opened_for_good: BTreeSet<usize> = out
            .iter()
            .filter(|t| t.permanent())
            .flat_map(|t| {
                t.effects
                    .iter()
                    .filter(|(_, hs)| hs.iter().any(|h| h.ceiling - h.floor > 0.0))
                    .map(|(s, _)| *s)
            })
            .collect();
        for t in out.iter_mut().filter(|t| t.info.trigger.shot()) {
            let li = t.line as usize;
            t.activators.retain(|&p| {
                if self
                    .use_gates
                    .get(&(li, p))
                    .is_some_and(|gates| !gates.is_subset(&opened_for_good))
                {
                    self.use_gates.remove(&(li, p));
                    self.shot_floors.remove(&(li, p));
                    return false;
                }
                true
            });
            t.activators.retain(|&p| {
                let s = mesh.poly(p).sector;
                let Some(&(lo, hi)) = self.shot_floors.get(&(li, p)) else {
                    return false;
                };
                std::iter::once(self.movers.initial[s].floor)
                    .chain(floors.get(&s).into_iter().flatten().copied())
                    .any(|f| (lo..=hi).contains(&f))
            });
        }
        let bosses = self.boss_triggers(&out);
        out.extend(bosses);
        out.extend(self.exit_floors());
        for (i, t) in out.iter_mut().enumerate() {
            t.id = i;
        }
        out
    }

    /// Gun lines: shot from anywhere with a view of the line where a level shot (no aiming up
    /// or down) actually hits it, and not too edge-on (a line seen at 3 degrees from 340 away
    /// is 4 units wide).
    fn gun_activators(&mut self, li: usize, mut candidates: BTreeSet<usize>) -> BTreeSet<usize> {
        let (a, b) = self.m.line_seg(li);
        let points: Vec<Point> = [0.25, 0.5, 0.75]
            .iter()
            .map(|t| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t))
            .collect();
        for &p in &points {
            candidates.extend(self.line_of_sight_polys(p, 2048.0, Some(li)));
        }
        let mut out = BTreeSet::new();
        for pi in candidates {
            let c = self.mesh.poly(pi).center;
            let span = (((a.1 - c.1).atan2(a.0 - c.0).to_degrees()
                - (b.1 - c.1).atan2(b.0 - c.0).to_degrees())
                + 180.0)
                .rem_euclid(360.0)
                - 180.0;
            if span.abs() < MIN_SHOT_SPAN {
                continue;
            }
            let ranges: Vec<(f64, f64)> = points
                .iter()
                .filter_map(|&p| self.shot_floors_at(c, p, li, &BTreeSet::new()))
                .collect();
            if let Some(best) =
                ranges
                    .iter()
                    .copied()
                    .reduce(|x, y| if y.1 - y.0 > x.1 - x.0 { y } else { x })
            {
                out.insert(pi);
                self.shot_floors.insert((li, pi), best);
            }
        }
        // And from behind what's shut as the map starts and may open: shot from there once it
        // has (the press's `use_gates`, for a shot). Memento Mori MAP09: two switches high on a
        // hall's wall, shot from the ledge across the hall, which a wall that a line lowers
        // stands in front of till then.
        let far: Vec<(usize, Point)> = self
            .mesh
            .live_polys()
            .filter(|(pi, _)| !out.contains(pi))
            .map(|(pi, p)| (pi, p.center))
            .collect();
        for (pi, c) in far {
            let span = (((a.1 - c.1).atan2(a.0 - c.0).to_degrees()
                - (b.1 - c.1).atan2(b.0 - c.0).to_degrees())
                + 180.0)
                .rem_euclid(360.0)
                - 180.0;
            if span.abs() < MIN_SHOT_SPAN {
                continue;
            }
            let best = points
                .iter()
                .filter(|&&p| dist(c, p) <= 2048.0)
                .filter_map(|&p| {
                    let gates = self.sight_gates(c, p, li)?;
                    let range = self.shot_floors_at(c, p, li, &gates)?;
                    Some((range, gates))
                })
                .reduce(|x, y| {
                    if y.0 .1 - y.0 .0 > x.0 .1 - x.0 .0 {
                        y
                    } else {
                        x
                    }
                });
            if let Some((range, gates)) = best {
                out.insert(pi);
                self.shot_floors.insert((li, pi), range);
                self.use_gates.insert((li, pi), gates);
            }
        }
        out
    }

    /// Sectors that end the level once the floor has hurt the player down to 10 health
    /// (special 11): pseudo-triggers, line EXIT_FLOOR - sector, set off by standing on them.
    fn exit_floors(&self) -> Vec<TriggerLine> {
        self.m
            .sectors
            .iter()
            .filter(|s| s.special == 11)
            .map(|sec| TriggerLine {
                id: 0,
                line: EXIT_FLOOR - sec.index as i64,
                info: LineSpecial {
                    special: 0,
                    trigger: Trigger::None,
                    category: Category::Exit,
                    description: format!("stand on sector {} till it ends the level", sec.index),
                    lock: Lock::None,
                    monsters: false,
                    players: true,
                    generalized: false,
                },
                sectors: Vec::new(),
                effects: Vec::new(),
                activators: self
                    .mesh
                    .live_polys()
                    .filter(|(_, p)| p.sector == sec.index)
                    .map(|(i, _)| i)
                    .collect(),
                shift_from: None,
                relevant: None,
                keep: None,
            })
            .collect()
    }

    /// A two-sided line's switch face: its front's upper or lower part, where that part
    /// shows a switch's texture and the middle doesn't. None: no such face (a switch on a
    /// plain wall is all the wall's height, and seen from any floor before it).
    fn switch_face(&self, li: usize) -> Option<crate::nav::SwitchFace> {
        let m = self.m;
        let line = &m.linedefs[li];
        if line.front == NO_SIDEDEF || line.back == NO_SIDEDEF {
            return None;
        }
        let (f, b) = m.sides(li);
        let sd = &m.sidedefs[usize::from(line.front)];
        let switch = |t: &str| {
            let t = t.to_uppercase();
            t.starts_with("SW1") || t.starts_with("SW2")
        };
        if switch(&sd.middle) {
            return None;
        }
        let (upper, lower) = (switch(&sd.upper), switch(&sd.lower));
        (upper || lower).then_some(crate::nav::SwitchFace {
            upper,
            lower,
            front: f?,
            back: b?,
        })
    }

    /// Polys that come within USE_REACH of the line on its front side. Use traces 64 from the
    /// player's centre, so a switch at the back of an alcove too shallow to stand in is
    /// pressed from the room in front.
    fn polys_in_use_range(&mut self, li: usize) -> BTreeSet<usize> {
        let (a, b) = self.m.line_seg(li);
        let mut out = BTreeSet::new();
        for (pi, poly) in self.mesh.live_polys() {
            let (x0, x1) = poly
                .vertices
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                    (lo.min(v.0), hi.max(v.0))
                });
            let (y0, y1) = poly
                .vertices
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                    (lo.min(v.1), hi.max(v.1))
                });
            if x0 > a.0.max(b.0) + USE_REACH
                || x1 < a.0.min(b.0) - USE_REACH
                || y0 > a.1.max(b.1) + USE_REACH
                || y1 < a.1.min(b.1) - USE_REACH
            {
                continue;
            }
            // the front is right of v1->v2: the poly's centre must be in front
            let c = poly.center;
            if (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0) >= 0.0 {
                continue;
            }
            let vs = &poly.vertices;
            let n = vs.len();
            if !(0..n).any(|i| segment_distance(vs[i], vs[(i + 1) % n], a, b) <= USE_REACH) {
                continue;
            }
            // ...and somewhere in it the box can stand within use range (a floor below the one in
            // front of a door can be out of reach of it)
            let Some((stand, spots)) = self.press_point_in(li, pi, poly, a, b) else {
                continue;
            };
            // The use trace stops at the first line with no opening: a switch behind shut bars
            // can only be pressed through them once they're open.
            let near = spot_in_poly(vs, c, crate::geom::midpoint(a, b), 1.0);
            let length = dist(a, b).max(1e-6);
            let f = 0.45f64.min(2.0 / length);
            let inner = (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f);
            let inner2 = (b.0 + (a.0 - b.0) * f, b.1 + (a.1 - b.1) * f);
            let gates: Vec<UseGates> = [near, c]
                .iter()
                .filter_map(|&p| self.use_gates_on(p, closest_point(p, inner, inner2), li))
                .collect();
            let Some((sectors, pairs)) = gates.into_iter().reduce(|x, y| {
                if y.0.len() + y.1.len() < x.0.len() + x.1.len() {
                    y
                } else {
                    x
                }
            }) else {
                continue;
            };
            out.insert(pi);
            self.press_spots.insert((li, pi), spots);
            if !stand.is_empty() {
                self.stand_gates.insert((li, pi), stand);
            }
            if !sectors.is_empty() {
                self.use_gates.insert((li, pi), sectors);
            }
            if !pairs.is_empty() {
                self.use_line_gates.insert((li, pi), pairs);
            }
        }
        out
    }

    /// The spots in the poly the box can stand at within use range of the line a-b (along its
    /// edges, moved in by the box): None if there's none; empty if at one of them the box is
    /// clear of everything; else, for each, the lines of moving sectors that are walls to it
    /// there as the map starts (a post of a fence that comes down: the switch behind is
    /// pressed from the gap once it has).
    fn press_point_in(
        &self,
        li: usize,
        pi: usize,
        poly: &Poly,
        a: Point,
        b: Point,
    ) -> Option<(StandGates, Vec<Point>)> {
        let vs = &poly.vertices;
        let n = vs.len();
        let mut places: StandGates = Vec::new();
        let mut spots: Vec<Point> = Vec::new();
        // (...and from there the press gets to it: the line in the trace's reach, and nothing
        // that never opens between. A poly reaches round a corner the trace doesn't: judged
        // from its middle, a lift's face behind a block of wall was "pressable" from a yard
        // whose only spot in reach has the block in the way. Doom II MAP14.)
        // (to the part of it she aims at: the nearest, 8 in from its ends, as the follower's
        // `line_aim` has it)
        let length = dist(a, b).max(1e-6);
        let f = 0.5f64.min(8.0 / length);
        let inner = (a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f);
        let inner2 = (b.0 + (a.0 - b.0) * f, b.1 + (a.1 - b.1) * f);
        let reaches = |q: Point| {
            let on = closest_point(q, inner, inner2);
            dist(q, on) <= PRESS_REACH && self.use_gates_on(q, on, li).is_some()
        };
        // A spot to send her to (`Navigator::press_spots`) is held to more than one the line
        // can be pressed from at all: nearer (she stops some units short of where she's sent:
        // sent to one 59 off she pressed three times from 66), and square to the line (from
        // beside its end, in line with its face, the trace runs along it and never crosses:
        // MAP19 and E4M1, three presses each). Held to as much, ground a line is in fact
        // pressed from is lost: E3M6's secret exit, from the floor below it.
        let good = |q: Point| {
            let on = closest_point(q, inner, inner2);
            let d = dist(q, on);
            let across = ((on.0 - q.0) * (b.1 - a.1) - (on.1 - q.1) * (b.0 - a.0)).abs()
                / (d.max(1e-6) * length);
            d <= SPOT_REACH && across >= SPOT_SQUARE
        };
        let mut clear = false;
        // (the spots that reach it and aren't good ones: sent to for want of a good one)
        let mut loose: Vec<Point> = Vec::new();
        for i in 0..n {
            let (p1, p2) = (vs[i], vs[(i + 1) % n]);
            for k in 0..9 {
                let k = f64::from(k);
                let e = (
                    p1.0 + (p2.0 - p1.0) * k / 8.0,
                    p1.1 + (p2.1 - p1.1) * k / 8.0,
                );
                let d = dist(e, poly.center);
                let f = if d > 1e-6 {
                    1.0f64.min((PLAYER_RADIUS + 1.0) / d)
                } else {
                    0.0
                };
                let towards = (
                    e.0 + (poly.center.0 - e.0) * f,
                    e.1 + (poly.center.1 - e.1) * f,
                );
                // (and square in from the edge: the middle of a long piece is far along its
                // edges, and a spot moved towards it is still on the edge it started from, her
                // box over whatever is beyond)
                let (ex, ey) = (p2.0 - p1.0, p2.1 - p1.1);
                let len = ex.hypot(ey).max(1e-9);
                let (mut nx, mut ny) = (-ey / len, ex / len);
                if (poly.center.0 - e.0) * nx + (poly.center.1 - e.1) * ny < 0.0 {
                    (nx, ny) = (-nx, -ny);
                }
                let square = (
                    e.0 + nx * (PLAYER_RADIUS + 1.0),
                    e.1 + ny * (PLAYER_RADIUS + 1.0),
                );
                for q in [towards, square] {
                    // (the trace's whole 64)
                    if segment_distance(a, b, q, q) <= USE_REACH + 16.0
                        && self.mesh.poly_at(q) == Some(pi)
                        && !self.box_on_wall(q)
                        && !self.box_on_ledge(q, poly.sector)
                        && reaches(q)
                    {
                        let over = self.moving_walls_at(q, poly.sector, li);
                        if over.is_empty() {
                            clear = true;
                        } else if !places.contains(&over) && places.len() < STAND_PLACES {
                            places.push(over);
                        }
                        if good(q) && spots.len() < STAND_PLACES {
                            spots.push(q);
                        } else if loose.len() < STAND_PLACES {
                            loose.push(q);
                        }
                    }
                }
            }
        }
        // (and square in front of the line itself: a long piece of floor has its edges' spots
        // a hundred apart and its middle's seventy, and a switch in a recess is pressed from
        // a few units of it either way, none of which need be one of those. TNT MAP06: the
        // switch that calls a lift back to a walkway 900 long, in a recess in the walkway's
        // wall, by the lift; "no ground to press it from", and at the top of the lift she
        // was in a trap)
        let mid = ((inner.0 + inner2.0) / 2.0, (inner.1 + inner2.1) / 2.0);
        // (the front is right of a->b)
        let (fx, fy) = ((b.1 - a.1) / length, -(b.0 - a.0) / length);
        for d in [PLAYER_RADIUS + 1.0, 32.0, 48.0] {
            for along in [mid, inner, inner2] {
                let q = (along.0 + fx * d, along.1 + fy * d);
                if self.mesh.poly_at(q) == Some(pi)
                    && crate::mesh::inside(vs, q.0, q.1)
                    && !self.box_on_wall(q)
                    && !self.box_on_ledge(q, poly.sector)
                    && reaches(q)
                {
                    let over = self.moving_walls_at(q, poly.sector, li);
                    if over.is_empty() {
                        clear = true;
                    } else if !places.contains(&over) && places.len() < STAND_PLACES {
                        places.push(over);
                    }
                    if good(q) && spots.len() < STAND_PLACES {
                        spots.push(q);
                    } else if loose.len() < STAND_PLACES {
                        loose.push(q);
                    }
                }
            }
        }
        // (and through the poly's middle, where its edges' spots were all by something: a
        // door's sill between two more doors has room in the middle and none along the walls)
        let (x0, x1, y0, y1) = vs.iter().fold(
            (
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ),
            |(a0, a1, b0, b1), v| (a0.min(v.0), a1.max(v.0), b0.min(v.1), b1.max(v.1)),
        );
        let step = ((x1 - x0).max(y1 - y0) / 12.0).max(4.0);
        let mut x = x0 + step / 2.0;
        while x < x1 {
            let mut y = y0 + step / 2.0;
            while y < y1 {
                let q = (x, y);
                if segment_distance(a, b, q, q) <= USE_REACH + 16.0
                    && self.mesh.poly_at(q) == Some(pi)
                    && crate::mesh::inside(vs, x, y)
                    && !self.box_on_wall(q)
                    && !self.box_on_ledge(q, poly.sector)
                    && reaches(q)
                {
                    let over = self.moving_walls_at(q, poly.sector, li);
                    if over.is_empty() {
                        clear = true;
                    } else if !places.contains(&over) && places.len() < STAND_PLACES {
                        places.push(over);
                    }
                    if good(q) && spots.len() < STAND_PLACES {
                        spots.push(q);
                    } else if loose.len() < STAND_PLACES {
                        loose.push(q);
                    }
                }
                y += step;
            }
            x += step;
        }
        if spots.is_empty() {
            spots = loose;
        }
        if clear {
            return Some((Vec::new(), spots));
        }
        (!places.is_empty()).then_some((places, spots))
    }

    /// The lines under the box at q, standing in `sector`, that are walls to it as the map
    /// starts and have a sector that may move: (front, back).
    ///
    /// Not line `pressed` itself, the one she's there to press: a lift's face in an alcove
    /// shallower than her box is pressed from the room in front, and what she presses needn't
    /// be down for her to stand there. (Counted, the only ground Doom II MAP05's lift is
    /// worked from waited on the lift being down already.)
    fn moving_walls_at(&self, q: Point, sector: usize, pressed: usize) -> Vec<(usize, usize)> {
        let r = PLAYER_RADIUS - 0.5;
        let init = &self.movers.initial;
        let mut out: Vec<(usize, usize)> = Vec::new();
        for cell in cells(q.0 - r, q.1 - r, q.0 + r, q.1 + r) {
            for &li in self.mesh.line_grid.get(&cell).into_iter().flatten() {
                if li == pressed {
                    continue;
                }
                let (Some(f), Some(b)) = self.m.sides(li) else {
                    continue;
                };
                if (self.may_move.contains(&f) || self.may_move.contains(&b))
                    && !out.contains(&(f, b))
                    && !crate::nav::box_over(init[sector], init[f], init[b])
                    && box_hits_segment(q.0, q.1, r, self.m.line_seg(li))
                {
                    out.push((f, b));
                }
            }
        }
        out.sort_unstable();
        out
    }

    /// Does the box at q, standing in `sector`, overlap ground more than a step above that
    /// sector's floor that nothing ever moves: the edge of a ledge over her? From below she
    /// can't be there, her centre short of the edge or not. (What may move is
    /// `moving_walls_at`'s.) Doom II MAP14: a lift's face "pressed" from the yard under the
    /// ledge beside it, at a spot her box would be half up the ledge at; from as near as she
    /// can get it's out of reach.
    fn box_on_ledge(&self, q: Point, sector: usize) -> bool {
        let r = PLAYER_RADIUS - 0.5;
        let init = &self.movers.initial;
        for cell in cells(q.0 - r, q.1 - r, q.0 + r, q.1 + r) {
            for &li in self.mesh.line_grid.get(&cell).into_iter().flatten() {
                let (Some(f), Some(b)) = self.m.sides(li) else {
                    continue;
                };
                if (init[f].floor.max(init[b].floor) > init[sector].floor + MAX_STEP)
                    && !self.may_move.contains(&f)
                    && !self.may_move.contains(&b)
                    && box_hits_segment(q.0, q.1, r, self.m.line_seg(li))
                {
                    return true;
                }
            }
        }
        false
    }

    /// Does the box at q overlap a one-sided or impassable line, or a solid thing?
    fn box_on_wall(&self, q: Point) -> bool {
        let r = PLAYER_RADIUS - 0.5;
        for cell in cells(q.0 - r, q.1 - r, q.0 + r, q.1 + r) {
            for &li in self.mesh.line_grid.get(&cell).into_iter().flatten() {
                let line = &self.m.linedefs[li];
                // (or the face of something nothing ever moves that she can't get onto or off:
                // a post of a fence, a pillar: as much a wall as a one-sided line)
                let face = || {
                    let (Some(f), Some(b)) = self.m.sides(li) else {
                        return false;
                    };
                    let init = &self.movers.initial;
                    !self.may_move.contains(&f)
                        && !self.may_move.contains(&b)
                        && !crate::nav::can_cross(init[f], init[b])
                        && !crate::nav::can_cross(init[b], init[f])
                };
                if (line.back == NO_SIDEDEF
                    || line.flags & (ML_BLOCKING | ML_BLOCKPLAYERS) != 0
                    || face())
                    && box_hits_segment(q.0, q.1, r, self.m.line_seg(li))
                {
                    return true;
                }
            }
            if self
                .obstacle_grid
                .get(&cell)
                .into_iter()
                .flatten()
                .any(|&e| box_hits_segment(q.0, q.1, r, e))
            {
                return true;
            }
        }
        false
    }

    /// What's shut at the map's starting heights that the use trace from p to q (on the target
    /// line) passes: sectors shut in themselves (doors), and pairs of sectors with no gap
    /// between them where one can move (a switch beside a raised platform); None if a line
    /// that never opens is in the way.
    fn use_gates_on(&self, p: Point, q: Point, target: usize) -> Option<UseGates> {
        let (m, init) = (self.m, &self.movers.initial);
        let (mut gates, mut pairs) = (BTreeSet::new(), BTreeSet::new());
        for cell in cells(p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1)) {
            for &li in self.mesh.line_grid.get(&cell).into_iter().flatten() {
                if li == target {
                    continue;
                }
                let (f, b) = m.sides(li);
                let closed = match (f, b) {
                    (Some(f), Some(b)) => {
                        init[f].ceiling.min(init[b].ceiling) - init[f].floor.max(init[b].floor)
                            <= 0.0
                    }
                    _ => true,
                };
                // The trace also stops at the first other line with any special (vanilla: a
                // walk-over line too, so a door pressed from beyond one does nothing). Once-only
                // switches lose their special once used.
                let usable = classify_line(m.linedefs[li].special)
                    .is_some_and(|i| !matches!(i.trigger, Trigger::S1 | Trigger::D1));
                if !closed && !usable {
                    continue;
                }
                let (v1, v2) = m.line_seg(li);
                // touching counts: slipping exactly through a corner isn't a clear view
                if segment_distance(p, q, v1, v2) >= 0.5 {
                    continue;
                }
                if usable {
                    return None;
                }
                let (Some(f), Some(b)) = (f, b) else {
                    return None;
                };
                let movable: Vec<usize> = [f, b]
                    .into_iter()
                    .filter(|s| {
                        self.may_move.contains(s) && init[*s].ceiling - init[*s].floor <= 0.0
                    })
                    .collect();
                if !movable.is_empty() {
                    gates.extend(movable);
                } else if self.may_move.contains(&f) || self.may_move.contains(&b) {
                    pairs.insert((f, b));
                } else {
                    return None;
                }
            }
        }
        Some((gates, pairs))
    }

    /// Vanilla A_BossDeath / A_KeenDie: killing every monster of a type sets off a tagged
    /// action on certain maps. Pseudo-triggers (lines -1 - i), set off from where the monsters
    /// can be killed.
    fn boss_triggers(&self, line_triggers: &[TriggerLine]) -> Vec<TriggerLine> {
        let (m, mesh) = (self.m, self.mesh);
        let mut rules = boss_rules(&m.name);
        rules.push((KEEN, 666, 2, Category::Door)); // (Keens open tag 666 on any map)
        let mut out = Vec::new();
        for (i, (monster, tag, special, category)) in rules.into_iter().enumerate() {
            let homes: Vec<Point> = m
                .things
                .iter()
                .filter(|t| t.kind == monster && t.in_skill(self.skill))
                .map(|t| (t.x, t.y))
                .collect();
            if homes.is_empty() {
                continue;
            }
            // killable from anywhere the boss can walk or teleport to, or anywhere with a view
            // of where it starts
            let mut polys = BTreeSet::new();
            for &h in &homes {
                if let Some(home) = mesh.poly_at(h) {
                    polys.extend(self.monster_reach(home, monster_height(monster), line_triggers));
                }
                polys.extend(self.line_of_sight_polys(h, 2048.0, None));
            }
            let sectors = if tag != 0 {
                m.tagged_sectors(tag)
            } else {
                Vec::new()
            };
            let info = LineSpecial {
                special,
                trigger: Trigger::None,
                category,
                description: format!("kill all {}", monster_name(monster)),
                lock: Lock::None,
                monsters: false,
                players: true,
                generalized: false,
            };
            let effects = if sectors.is_empty() {
                Vec::new()
            } else {
                self.movers.effects(special, &sectors, None)
            };
            out.push(TriggerLine {
                id: 0,
                line: -1 - i as i64,
                info,
                sectors,
                effects,
                activators: polys,
                shift_from: None,
                relevant: None,
                keep: None,
            });
        }
        out
    }

    /// Polys a monster can get to from `start`: steps of at most 24 both ways (monsters don't
    /// walk off ledges), its own height of headroom, not through impassable or block-monster
    /// lines, plus the teleporters monsters use; doors and lifts monsters set off taken as open.
    fn monster_reach(
        &self,
        start: usize,
        height: f64,
        line_triggers: &[TriggerLine],
    ) -> BTreeSet<usize> {
        let (m, mesh) = (self.m, self.mesh);
        let mut states: Vec<Vec<Heights>> = self.movers.initial.iter().map(|&h| vec![h]).collect();
        for t in line_triggers.iter().filter(|t| t.info.monsters) {
            for (s, hs) in &t.effects {
                for &h in hs {
                    super::add_height(&mut states[*s], h);
                }
            }
        }
        let mut dests: BTreeMap<usize, usize> = BTreeMap::new();
        for t in m.things.iter().filter(|t| t.kind == TELEPORT_DEST) {
            if let Some(p) = mesh.poly_at((t.x, t.y)) {
                dests.entry(mesh.poly(p).sector).or_insert(p);
            }
        }
        let mut tele: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for line in m
            .linedefs
            .iter()
            .filter(|l| TELEPORTERS_FOR_MONSTERS.contains(&l.special))
        {
            let Some(dest) = m
                .tagged_sectors(line.tag)
                .into_iter()
                .find_map(|s| dests.get(&s).copied())
            else {
                continue;
            };
            for (pi, p) in mesh.live_polys() {
                if p.lines_front.contains(&line.index) {
                    tele.entry(pi).or_default().push(dest);
                }
            }
        }
        let ok = |a: Heights, b: Heights| {
            (b.floor - a.floor).abs() <= MAX_STEP
                && a.ceiling.min(b.ceiling) - a.floor.max(b.floor) >= height
        };
        let mut seen = BTreeSet::from([start]);
        let mut todo = vec![start];
        while let Some(poly) = todo.pop() {
            let mut next: Vec<usize> = tele.get(&poly).cloned().unwrap_or_default();
            for &pi in &mesh.poly(poly).portals {
                let portal = &mesh.portals[pi];
                let o = portal.other(poly);
                if portal
                    .linedef
                    .is_some_and(|li| m.linedefs[li].flags & (ML_BLOCKING | ML_BLOCKMONSTERS) != 0)
                {
                    continue;
                }
                let (sa, sb) = (mesh.poly(poly).sector, mesh.poly(o).sector);
                if sa == sb
                    || states[sa]
                        .iter()
                        .any(|&ha| states[sb].iter().any(|&hb| ok(ha, hb)))
                {
                    next.push(o);
                }
            }
            for n in next {
                if seen.insert(n) {
                    todo.push(n);
                }
            }
        }
        seen
    }

    /// The sectors shut as the map starts, that may move, in the way of a view from a to b
    /// (on line `target`): None if the view's clear (nothing to wait for), or a line that
    /// never opens is in the way.
    fn sight_gates(&self, a: Point, b: Point, target: usize) -> Option<BTreeSet<usize>> {
        let init = &self.movers.initial;
        let mut gates = BTreeSet::new();
        let mut seen: Vec<usize> = Vec::new();
        for cell in cells(a.0, a.1, b.0, b.1) {
            for &(p, q, li) in self.sight.get(&cell).into_iter().flatten() {
                if seen.contains(&li) {
                    continue;
                }
                seen.push(li);
                if li == target || !segments_cross(a, b, p, q) {
                    continue;
                }
                let (Some(f), Some(bk)) = self.m.sides(li) else {
                    return None;
                };
                let shut: Vec<usize> = [f, bk]
                    .into_iter()
                    .filter(|&s| {
                        self.may_move.contains(&s) && init[s].ceiling - init[s].floor <= 0.0
                    })
                    .collect();
                if shut.is_empty() {
                    return None;
                }
                gates.extend(shut);
            }
        }
        (!gates.is_empty()).then_some(gates)
    }

    fn clear_sight(&self, a: Point, b: Point, ignore: Option<usize>) -> bool {
        let mut seen: Vec<usize> = Vec::new();
        for cell in cells(a.0, a.1, b.0, b.1) {
            for &(p, q, li) in self.sight.get(&cell).into_iter().flatten() {
                if seen.contains(&li) {
                    continue;
                }
                seen.push(li);
                if Some(li) != ignore && segments_cross(a, b, p, q) {
                    return false;
                }
            }
        }
        true
    }

    /// Floors to stand on at p so a level shot hits line `target` at q: bullets leave at
    /// SHOT_HEIGHT above the feet and go straight, so every two-sided line on the way must be
    /// open at that height, and the target hit where it's solid. (The map's starting heights.)
    ///
    /// `gates`: sectors shut now that may open, left out: the shot's from there once they have.
    fn shot_floors_at(
        &self,
        p: Point,
        q: Point,
        target: usize,
        gates: &BTreeSet<usize>,
    ) -> Option<(f64, f64)> {
        let (m, init) = (self.m, &self.movers.initial);
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        let mut seen: Vec<usize> = Vec::new();
        for cell in cells(p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1)) {
            for &li in self.mesh.line_grid.get(&cell).into_iter().flatten() {
                if li == target || seen.contains(&li) {
                    continue;
                }
                seen.push(li);
                let (v1, v2) = m.line_seg(li);
                if !segments_cross(p, q, v1, v2) {
                    continue;
                }
                let (Some(f), Some(b)) = m.sides(li) else {
                    return None;
                };
                for s in [f, b] {
                    if !gates.contains(&s) {
                        lo = lo.max(init[s].floor);
                        hi = hi.min(init[s].ceiling);
                    }
                }
            }
        }
        let (f, b) = m.sides(target);
        let f = f?;
        match b {
            None => {
                lo = lo.max(init[f].floor);
                hi = hi.min(init[f].ceiling);
            }
            Some(b) => {
                // two-sided: only its upper or lower part is solid
                let opening = (
                    init[f].floor.max(init[b].floor),
                    init[f].ceiling.min(init[b].ceiling),
                );
                let below = (lo, hi.min(opening.0));
                let above = (lo.max(opening.1), hi);
                (lo, hi) = if below.1 - below.0 >= above.1 - above.0 {
                    below
                } else {
                    above
                };
            }
        }
        if hi - lo < 1.0 {
            return None;
        }
        Some((lo - SHOT_HEIGHT, hi - SHOT_HEIGHT))
    }

    /// Polys whose centre has a clear view of `target` within range (sight blocked by
    /// one-sided lines and sectors shut at the start, not ledges), but for line `ignore`.
    fn line_of_sight_polys(
        &self,
        target: Point,
        max_range: f64,
        ignore: Option<usize>,
    ) -> BTreeSet<usize> {
        self.mesh
            .live_polys()
            .filter(|(_, p)| {
                dist(p.center, target) <= max_range && self.clear_sight(p.center, target, ignore)
            })
            .map(|(i, _)| i)
            .collect()
    }
}

/// How far past a walk-over line her centre is put, to see whether it can get there.
const ACROSS: f64 = 2.0;

/// For a walk-over line with the one sector on both its sides: (the line, which side: its
/// left?) -> the sector that stands in her box's way just across it on that side, wherever
/// along the line she tries (the lowest such, as the map starts). A walk-over line goes off
/// only when her centre gets across, and a row of bars a few units past it, or a ledge, takes
/// her box before her centre is over: from this side it can't be set off till that sector is
/// one she could step onto (`View::cross_sides`, as a line between two sectors already is).
/// A side with room anywhere along it has no entry. (Doom II MAP14: the line in front of
/// the red bars, crossed from the far side to open the door behind her; dropped in on its
/// near side she counted on it for the way out, and stood there the hour.)
pub(super) fn walk_far_sides(
    m: &MapData,
    movers: &MoverModel,
    triggers: &[TriggerLine],
) -> HashMap<(usize, bool), usize> {
    let mut out = HashMap::default();
    for t in triggers {
        let Some(li) = t.linedef() else { continue };
        if !t.info.trigger.walked() {
            continue;
        }
        let (Some(f), Some(b)) = m.sides(li) else {
            continue;
        };
        if f != b {
            continue;
        }
        let (p1, p2) = m.line_seg(li);
        let length = dist(p1, p2);
        if length < 1.0 {
            continue;
        }
        let along = ((p2.0 - p1.0) / length, (p2.1 - p1.1) / length);
        let left = (-along.1, along.0);
        for side in [true, false] {
            let sign = if side { 1.0 } else { -1.0 };
            let mut free = false;
            let mut lowest: Option<usize> = None;
            let steps = (length / 8.0).ceil() as usize;
            for k in 0..=steps {
                let d = (k as f64 * 8.0).min(length);
                let c = (
                    p1.0 + along.0 * d + left.0 * sign * ACROSS,
                    p1.1 + along.1 * d + left.1 * sign * ACROSS,
                );
                // what's under her box there besides the line's own sector: the highest of it
                let mut wall = false;
                let mut top: Option<usize> = None;
                for l in &m.linedefs {
                    if l.index == li
                        || !box_hits_segment(c.0, c.1, PLAYER_RADIUS, m.line_seg(l.index))
                    {
                        continue;
                    }
                    match m.sides(l.index) {
                        (Some(x), Some(y)) => {
                            for s in [x, y] {
                                if s != f
                                    && top.is_none_or(|t| {
                                        movers.initial[s].floor > movers.initial[t].floor
                                    })
                                {
                                    top = Some(s);
                                }
                            }
                        }
                        _ => wall = true,
                    }
                }
                if wall {
                    continue;
                }
                match top {
                    None => {
                        free = true;
                        break;
                    }
                    Some(s) => {
                        if lowest.is_none_or(|l| movers.initial[s].floor < movers.initial[l].floor)
                        {
                            lowest = Some(s);
                        }
                    }
                }
            }
            if let (false, Some(s)) = (free, lowest) {
                out.insert((li, side), s);
            }
        }
    }
    out
}
