// 📡 free trading signals — daily picks: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Recognizing interactive surfaces and ranking suspicious walls from visible evidence.

use super::{Behind, Knowledge, LOOKS_INTERACTIVE, SUSPICION_MIN};
use crate::geom::{dist, Point};
use crate::map::{Linedef, ML_DONTPEGBOTTOM, ML_DONTPEGTOP, ML_SECRET, NO_SIDEDEF};
use crate::navigator::{MAX_STEP, PLAYER_HEIGHT};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// a shut sector no thicker than this behind a line is a door
const DOOR_THICKNESS: f64 = 32.0;

/// a line pressed this lately (tics) isn't a wall to try: what it does may still be going on
const PRESSED_LATELY: i64 = 10 * 35;

/// how far round a wall with nothing joined to it its fellows are looked for (`odd`)
const AROUND: f64 = 128.0;

/// a wall this short joined to another is a jamb, the side of a recess (`odd`)
const JAMB: f64 = 24.0;

/// an exit sign this near the spot in front of a wall marks it
const EXIT_SIGN_NEAR: f64 = 64.0;

/// how far behind a wall a blank on her map is looked for...
const BLANK_DEPTH: f64 = 96.0;

/// ...and how far round it the walls she's mapped must close it in
const BLANK_REACH: f64 = 384.0;

impl Knowledge {
    /// Does the line look like a switch, a door or a lift from its front (its textures)?
    pub fn looks_interactive(&self, li: usize) -> bool {
        let m = &self.nav.map;
        let l = &m.linedefs[li];
        if l.front == NO_SIDEDEF {
            return false;
        }
        // (a two-sided line seen only from behind: its front's textures aren't what she saw.
        // A switch set inside a shut compartment was taken for one from outside, and pressed
        // at from there again and again)
        if self.perceive && l.back != NO_SIDEDEF && !self.seen_front.contains(&li) {
            return false;
        }
        let sd = &m.sidedefs[usize::from(l.front)];
        [&sd.upper, &sd.middle, &sd.lower].iter().any(|t| {
            if t.is_empty() {
                return false;
            }
            let upper = t.to_uppercase();
            LOOKS_INTERACTIVE.iter().any(|p| upper.starts_with(p))
        })
    }

    /// Is the line the face of a block that looks like a lift, whatever it's faced with? Seen
    /// from the floor below: a step too high to walk up, of a stone unlike the walls either
    /// side of it, under a small floor of its own that's level with a floor beside it. A
    /// player takes a block like that standing in a pit by a ledge for the way up. (Doom II
    /// MAP14: the lift from the pool to the blue door's walk, faced in rock where every other
    /// lift of the level is faced in metal. Never pressed, the walk was to be had only by a
    /// jump over that pool, refused while anything safe was left: fifteen minutes from the
    /// blue key to its door, the maintainer watching.)
    ///
    /// Of the 68 levels' 62 such faces 13 are lifts and 6 of those are worked from the face;
    /// the rest are crates, steps and trim. As with a marked face, only a line that does
    /// something is ever offered to try, so those cost her nothing: which is knowing more than
    /// the look tells, as it is for the marked ones.
    pub fn lift_face(&self, li: usize) -> bool {
        self.lift_faces
            .get_or_init(|| lift_faces(&self.nav.map))
            .contains(&li)
    }

    /// Walls worth pressing use on, as a player would suspect them, best first: (score, line,
    /// where to stand, the wall's middle). Only what she can see counts: the automap drawing a
    /// wall as a two-sided line (a mapper hides a secret one by flagging it), an item she can
    /// see but not get to just behind it, a texture unlike the walls either side, a short piece
    /// of a longer wall; and only walls whose far side she can't get to, faced from floor she
    /// can (one tried for each place behind). `panic`: stuck with nothing at all to do, every
    /// wall round where she is counts, however unsuspicious.
    pub fn suspicious(
        &mut self,
        reach: &BTreeSet<usize>,
        unreached_items: &[Point],
        panic: bool,
        unreached_places: Option<&dyn Fn(Point, f64) -> bool>,
    ) -> Vec<(f64, usize, Point, Point)> {
        let ctx = self.wall_context(reach, unreached_items, unreached_places);
        let mut best: BTreeMap<Behind, (f64, usize, Point, Point)> = BTreeMap::new();
        let mut order: Vec<Behind> = Vec::new();
        for (li, wall) in self.walls_weighed(&ctx) {
            let Wall::Suspect {
                signs,
                behind,
                stand,
                aim,
            } = wall
            else {
                continue;
            };
            let score = signs.score();
            if score < SUSPICION_MIN && !panic {
                continue;
            }
            let key = behind.unwrap_or(Behind::Line(li));
            match best.get(&key) {
                Some(b) if b.0 >= score => {}
                Some(_) => {
                    best.insert(key, (score, li, stand, aim));
                }
                None => {
                    order.push(key);
                    best.insert(key, (score, li, stand, aim));
                }
            }
        }
        // Best first; ties in the order first found.
        let mut out: Vec<(f64, usize, Point, Point)> = order.iter().map(|k| best[k]).collect();
        out.sort_by(|a, b| b.0.total_cmp(&a.0));
        out
    }

    /// Every wall she's mapped as `suspicious` sees it, whatever its score: its signs, or why it's
    /// no wall to try at all (for the survey of the maps' secrets, `evil-boom secret-survey`).
    pub fn wall_survey(
        &self,
        reach: &BTreeSet<usize>,
        unreached_items: &[Point],
        unreached_places: Option<&dyn Fn(Point, f64) -> bool>,
    ) -> Vec<(usize, Wall)> {
        let ctx = self.wall_context(reach, unreached_items, unreached_places);
        self.walls_weighed(&ctx)
    }

    /// Every wall she's mapped, weighed (`wall_signs`), and then: a run of walls that match,
    /// one of them tried, is tried. A run: walls joined end to end on the one floor's side,
    /// each showing the very signs of the next, point for point. One pressed and nothing come
    /// of it, the rest look no likelier than it did: the sides of a platform, the risers of a
    /// stair, a moat's edge all the way round (Doom II MAP14, a level of platforms in a moat:
    /// thirty walls at six points or more, nearly all "not a wall on the automap, a
    /// platform's side, somewhere seen behind", pressed one after another). A wide secret
    /// door drawn as two lines is one run, and still pressed once.
    /// (`run_of` is the same for one-sided walls showing one face in line; this is by what
    /// she'd make of them, two-sided ones and faces out of line among them.)
    fn walls_weighed(&self, ctx: &WallContext) -> Vec<(usize, Wall)> {
        let mut walls: BTreeMap<usize, Wall> = self
            .mapped
            .iter()
            .map(|&li| (li, self.wall_signs(li, ctx, false)))
            .collect();
        let tried: Vec<(usize, Signs)> = self
            .tried_walls
            .iter()
            .filter(|(li, k)| k.covers(ctx.keys) && self.mapped.contains(li))
            .filter_map(|(&li, _)| match self.wall_signs(li, ctx, true) {
                Wall::Suspect { signs, .. } => Some((li, signs)),
                Wall::Skip(_) => None,
            })
            .collect();
        let m = &self.nav.map;
        for (from, like) in tried {
            // (with the same floor behind, where there's one: the sides of one platform. The
            // sides of two platforms that touch show the same signs and aren't one thing:
            // without this the sides of a lift raised late were tried, a like platform's side
            // across the room having been pressed, and Doom II MAP28 had no way on: its lift's
            // sides look like any wall and are found by being tried as walls.)
            let behind = m.back_sector(&m.linedefs[from]);
            let (mut seen, mut todo) = (BTreeSet::from([from]), vec![from]);
            while let Some(x) = todo.pop() {
                for n in self.wall_neighbours(x) {
                    if matches!(walls.get(&n), Some(Wall::Suspect { signs, .. }) if *signs == like)
                        && m.back_sector(&m.linedefs[n]) == behind
                        && seen.insert(n)
                    {
                        walls.insert(n, Wall::Skip("one of its run tried"));
                        todo.push(n);
                    }
                }
            }
        }
        walls.into_iter().collect()
    }

    /// What every wall's weighed against: where she can get to, what she's seen.
    fn wall_context<'a>(
        &self,
        reach: &'a BTreeSet<usize>,
        unreached_items: &'a [Point],
        unreached_places: Option<&'a dyn Fn(Point, f64) -> bool>,
    ) -> WallContext<'a> {
        let nav = Rc::clone(&self.nav);
        let m = &nav.map;
        let mesh = &nav.mesh;
        let init = &nav.movers.initial;
        let reach_sectors: BTreeSet<usize> = reach.iter().map(|&p| mesh.poly(p).sector).collect();
        let keys = self.last.as_ref().and_then(|l| l.keys).unwrap_or_default();
        let known = self.known_polys();
        // The exit signs she's seen: the middles of lines showing one.
        let signs: Vec<Point> = self
            .mapped
            .iter()
            .filter(|&&li| {
                let l = &m.linedefs[li];
                [l.front, l.back]
                    .iter()
                    .filter(|&&sd| sd != NO_SIDEDEF)
                    .any(|&sd| {
                        let d = &m.sidedefs[usize::from(sd)];
                        [&d.upper, &d.middle, &d.lower]
                            .iter()
                            .any(|t| t.eq_ignore_ascii_case("EXITSIGN"))
                    })
            })
            .map(|&li| {
                let (a, b) = m.line_seg(li);
                ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
            })
            .collect();
        // The heights as she last saw them.
        let heights: Vec<(f64, f64)> = (0..init.len())
            .map(|x| self.seen_heights.get(&x).copied().unwrap_or(init[x]))
            .map(|h| (h.floor, h.ceiling))
            .collect();
        // Not a line pressed a moment ago with its work still going on: tried again "as a wall", a
        // door on its way open would be pressed shut.
        let now = self.last.as_ref().map_or(0, |l| l.tic);
        let lately: BTreeSet<usize> = self
            .fired
            .iter()
            .filter(|f| now - f.tic < PRESSED_LATELY)
            .map(|f| f.line)
            .collect();
        // The torches she's seen, by colour: those not of the commonest; none where no one colour
        // is the commonest.
        let torches: Vec<crate::map::Thing> = self
            .known_things()
            .into_iter()
            .filter(|t| TORCHES.contains(&t.kind))
            .collect();
        let mut by_kind: BTreeMap<u16, usize> = BTreeMap::new();
        for t in &torches {
            *by_kind.entry(t.kind).or_insert(0) += 1;
        }
        let most = by_kind.values().copied().max().unwrap_or(0);
        let marks: Vec<Point> = if by_kind.values().filter(|&&n| n == most).count() == 1 {
            torches
                .iter()
                .filter(|t| by_kind[&t.kind] < most)
                .map(|t| (t.x, t.y))
                .collect()
        } else {
            Vec::new()
        };
        WallContext {
            reach,
            reach_sectors,
            keys,
            known,
            signs,
            marks,
            heights,
            lately,
            unreached_items,
            unreached_places,
        }
    }

    /// One wall's signs, or why it's none to try (`suspicious`, the rubric). `as_untried`: what
    /// she'd make of one she has tried, had she not.
    fn wall_signs(&self, li: usize, ctx: &WallContext, as_untried: bool) -> Wall {
        let nav = Rc::clone(&self.nav);
        let (m, mesh) = (&nav.map, &nav.mesh);
        let init = &nav.movers.initial;
        let WallContext {
            reach,
            reach_sectors,
            keys,
            known,
            heights,
            lately,
            unreached_items,
            unreached_places,
            ..
        } = ctx;
        let (reach, keys, unreached_items, unreached_places) =
            (*reach, *keys, *unreached_items, *unreached_places);
        if !as_untried && self.tried_walls.get(&li).is_some_and(|k| k.covers(keys)) {
            return Wall::Skip("tried");
        }
        if self.looks_interactive(li) {
            return Wall::Skip("looks interactive");
        }
        if lately.contains(&li) {
            return Wall::Skip("pressed lately");
        }
        let line = &m.linedefs[li];
        if line.front == NO_SIDEDEF {
            return Wall::Skip("no front side");
        }
        // A run of wall all alike (a crate's sides, a curve's pieces): one pressed, none of
        // the rest looks any likelier than it did.
        let run = self.run_of(li);
        if !as_untried
            && run
                .iter()
                .any(|x| *x != li && self.tried_walls.get(x).is_some_and(|k| k.covers(keys)))
        {
            return Wall::Skip("one like it tried");
        }
        let (a, b) = m.line_seg(li);
        let length = dist(a, b);
        if length < 16.0 {
            return Wall::Skip("too short");
        }
        let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        // The front is right of v1->v2; use only works from there.
        let (nx, ny) = ((b.1 - a.1) / length, -(b.0 - a.0) / length);
        let (front, back) = m.sides(li);
        let Some(front) = front else {
            return Wall::Skip("no front side");
        };
        // Something set into a two-sided wall (a grate, a panel) is a thing to shoot, from further
        // off.
        let target = back.is_some()
            && !matches!(
                m.sidedefs[usize::from(line.front)].middle.as_str(),
                "" | "-"
            );
        let dists: &[f64] = if target {
            &[40.0, 96.0, 160.0, 256.0]
        } else {
            &[40.0]
        };
        // In front of its middle; or, where the box doesn't fit there, in front of another part of
        // it, facing that part. And on the floor she'd be on there, not up on something beside it
        // that the box overlaps.
        let fits = |q: Point| {
            mesh.poly_at(q).is_some_and(|p| {
                reach.contains(&p) && {
                    let (clear, floor, ceiling) = nav.jump_lab.fits_at_heights(q, heights);
                    clear
                        && ceiling - floor >= PLAYER_HEIGHT
                        && floor - heights[mesh.poly(p).sector].0 <= MAX_STEP
                }
            })
        };
        let Some(mut stand) = dists
            .iter()
            .map(|d| (mid.0 + nx * d, mid.1 + ny * d))
            .find(|&q| mesh.poly_at(q).is_some_and(|p| reach.contains(&p)))
        else {
            return Wall::Skip("nowhere to stand in reach");
        };
        let mut aim = mid;
        if !fits(stand) {
            let along = [0.25, 0.75, 0.1, 0.9]
                .iter()
                .map(|t| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
            if let Some((q, w)) = along
                .flat_map(|w| {
                    dists
                        .iter()
                        .chain(&[24.0])
                        .map(move |d| ((w.0 + nx * d, w.1 + ny * d), w))
                })
                .find(|&(q, _)| fits(q))
            {
                (stand, aim) = (q, w);
            }
        }
        let mut signs = Signs {
            target: if target { 1.0 } else { 0.0 },
            ..Signs::default()
        };
        let mut behind = back
            .map(Behind::Sector)
            .or_else(|| (run.len() > 1).then(|| Behind::Run(run[0])));
        let (odd, neighbours) = self.odd(li);
        if let Some(bk) = back {
            // As she last saw them: a stair built since makes a wall of what was floor.
            let h = |x: usize| self.seen_heights.get(&x).copied().unwrap_or(init[x]);
            let (fh, bh) = (h(front), h(bk));
            // A niche she can see into but not step into is a wall all the same.
            let closed = line.blocks_player()
                || fh.ceiling.min(bh.ceiling) - fh.floor.max(bh.floor) < PLAYER_HEIGHT
                || bh.floor - fh.floor > MAX_STEP;
            if !closed && odd && self.step_of_a_flight(li, front, bk) {
                // (a stair's riser, the same as the next step's: a press at it goes on through
                // the opening over it, not even a grunt)
                return Wall::Skip("a step like the next");
            } else if !closed && odd && !self.face(line).is_empty() {
                // A way through, but with a face above or below it unlike the walls round it, where a
                // switch can be: only that part counts. (With no face at all, floor and ceiling
                // the same either side, there's nothing to be unlike them: no wall of any kind.)
                behind = None;
            } else if !closed {
                return Wall::Skip("a way through");
            } else if reach_sectors.contains(&bk) {
                return Wall::Skip("reaches behind anyway");
            } else if line.flags & ML_SECRET == 0 {
                signs.not_wall = 3.0; // (the automap draws it as not a wall)
            }
            if closed && bh.floor - fh.floor > MAX_STEP {
                signs.platform = 1.0; // (a raised platform's side: a lift?)
            }
        }
        let far = (mid.0 - nx * 64.0, mid.1 - ny * 64.0);
        if unreached_items.iter().any(|&it| dist(far, it) < 160.0) {
            signs.item_behind = 2.0;
            // And a gap under it or over it with the item seen through: a door left ajar, as good a
            // sign as the automap's.
            let h = |x: usize| self.seen_heights.get(&x).copied().unwrap_or(init[x]);
            if back.is_some_and(|bk| {
                let (fh, bh) = (h(front), h(bk));
                fh.ceiling.min(bh.ceiling) > fh.floor.max(bh.floor)
            }) {
                signs.item_gap = 3.0;
            }
        }
        // Somewhere she's seen and can't get to, just behind: the way there may be here.
        if unreached_places.is_some_and(|near| near(far, 128.0)) {
            signs.place_behind = 2.0;
        }
        // An exit sign hung in front of it: the way out is through here, as a player reads it.
        let ahead = (mid.0 + nx * 48.0, mid.1 + ny * 48.0);
        if ctx.signs.iter().any(|&q| dist(q, ahead) < EXIT_SIGN_NEAR) {
            signs.exit_sign = 3.0;
        }
        // A torch before it of another colour than most of the level's: a mapper's mark, as a
        // player reads it.
        if ctx
            .marks
            .iter()
            .any(|&q| dist(q, mid) < MARK_NEAR && (q.0 - mid.0) * nx + (q.1 - mid.1) * ny > 0.0)
        {
            signs.marked = 2.0;
        }
        // A blank on her map behind it, walled round by what she has mapped: room for somewhere
        // she's never seen, as a player reads the automap.
        let deep = (mid.0 - nx * BLANK_DEPTH, mid.1 - ny * BLANK_DEPTH);
        if !mesh.poly_at(deep).is_some_and(|p| known.contains(&p)) && self.walled_round(deep) {
            signs.blank_behind = 2.0;
        }
        if odd {
            signs.odd = 1.5;
            if length <= 96.0 {
                signs.short = 0.5;
            }
            // One panel unlike the same panel either side of it: a mark, the way a mapper shows a
            // switch.
            let faces: BTreeSet<String> = neighbours
                .iter()
                .map(|&n| self.face(&m.linedefs[n]))
                .collect();
            if neighbours.len() >= 2 && faces.len() == 1 {
                signs.panel = 1.5;
            }
        }
        Wall::Suspect {
            signs,
            behind,
            stand,
            aim,
        }
    }

    /// Is `p` walled round by lines she has mapped, every way (up, down, left, right) within
    /// BLANK_REACH? (Not out past the edge of the map as she knows it.)
    fn walled_round(&self, p: Point) -> bool {
        [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)]
            .iter()
            .all(|(dx, dy)| {
                self.lines_along(p, (p.0 + dx * BLANK_REACH, p.1 + dy * BLANK_REACH))
                    .iter()
                    .any(|(_, li)| self.mapped.contains(li))
            })
    }

    /// Does the line look like a door by its shape: in front of a sector shut flat, thin as a
    /// door is, with a face unlike the walls either side? This catches a door whose texture is
    /// on no list of door textures.
    pub fn door_shaped(&self, li: usize) -> bool {
        let m = &self.nav.map;
        let (Some(_), Some(b)) = m.sides(li) else {
            return false;
        };
        let h = self
            .seen_heights
            .get(&b)
            .copied()
            .unwrap_or(self.nav.movers.initial[b]);
        h.ceiling <= h.floor && self.narrowness[b] <= DOOR_THICKNESS && self.odd(li).0
    }

    /// Is the line just this side of a door: a use line across the way with, a press's reach
    /// past it, a thin sector shut too low to walk through (a gate of bars, a door set back
    /// from its frame)? A player presses the gate; the game takes the press at the first use
    /// line the reach crosses, which is this one. (Memento Mori MAP02: the grate between the
    /// start and the rest of the level is opened by a line a few units in front of its bars,
    /// faced like the bricks round it. Never pressed, she saw a quarter of the level and
    /// started again 37 times in an hour.)
    pub fn before_a_door(&self, li: usize) -> bool {
        let m = &self.nav.map;
        let (Some(_), Some(mut here)) = m.sides(li) else {
            return false;
        };
        let (a, b) = m.line_seg(li);
        let (mid, long) = (((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), dist(a, b));
        if long <= 0.0 {
            return false;
        }
        // (a line's back is on the left of its direction)
        let back = (-(b.1 - a.1) / long, (b.0 - a.0) / long);
        let far = (
            mid.0 + back.0 * super::USE_RANGE,
            mid.1 + back.1 * super::USE_RANGE,
        );
        for (_, o) in self.lines_along(mid, far) {
            if o == li {
                continue;
            }
            let (Some(f), Some(k)) = m.sides(o) else {
                return false;
            };
            if !self.mapped.contains(&o) {
                return false;
            }
            let next = if f == here { k } else { f };
            let h = self
                .seen_heights
                .get(&next)
                .copied()
                .unwrap_or(self.nav.movers.initial[next]);
            if h.ceiling - h.floor < crate::geom::PLAYER_HEIGHT {
                return self.narrowness[next] <= DOOR_THICKNESS;
            }
            here = next;
        }
        false
    }

    /// Is the line the face of a ledge with a key on it: a two-sided use line, the floor past
    /// it more than a step up, and on that floor a key she has seen? Whoever put a use line
    /// under a key meant it for getting the key (a pedestal that comes down, a floor that
    /// rises to it), whatever the face looks like. (Memento Mori MAP20: the red card on a
    /// ledge over a nukage pit, the ledge's face a fall of slime that raises the pit's floor
    /// to it. Seen, never pressed: the hour went on walls.)
    pub fn under_a_key(&self, li: usize) -> bool {
        let nav = &self.nav;
        let (Some(front), Some(back)) = nav.map.sides(li) else {
            return false;
        };
        let at = |s: usize| {
            self.seen_heights
                .get(&s)
                .copied()
                .unwrap_or(nav.movers.initial[s])
        };
        at(back).floor - at(front).floor > MAX_STEP
            && self.known_things().iter().any(|t| {
                crate::specials::Key::from_thing(t.kind).is_some()
                    && nav
                        .mesh
                        .poly_at((t.x, t.y))
                        .is_some_and(|p| nav.sector_of_poly(p) == back)
            })
    }

    /// Is the line a side of something she knows moves (a sector some line she's learned
    /// moves) that stands as a wall now? Having watched a block of wall go down and come
    /// back, a player presses it. `from_front`: a wall from its front only, the side a press
    /// works from, a drop from its top not counting against it (the last resort's).
    /// (Memento Mori MAP12: a lift stowed in a room's ceiling, floor to ceiling a wall on
    /// every side, brought down once by the line across the room's door as she came in. It
    /// went back up while she looked at where it led, the door had shut behind her, and its
    /// own faces, which call it, were walls to her: stranded.)
    pub fn on_a_mover(&self, li: usize, from_front: bool) -> bool {
        let (Some(front), Some(back)) = self.nav.map.sides(li) else {
            return false;
        };
        // (and a wall to her as it stands: nothing to walk onto or under. One she can walk
        // through as it is has shown her what it is; offered whatever its height, every
        // side of every lift and door she'd worked was a thing to press: 10 of parity's 24
        // runs went another way, mostly longer and for more damage)
        let at = |s: usize| {
            self.seen_heights
                .get(&s)
                .copied()
                .unwrap_or(self.nav.movers.initial[s])
        };
        let (f, b) = (at(front), at(back));
        !crate::nav::can_cross(f, b)
            && (from_front || !crate::nav::can_cross(b, f))
            && self
                .learned
                .values()
                .any(|moved| moved.contains(&front) || moved.contains(&back))
    }

    /// Does the wall stand out from those round it (`odd`): a mark, as a player reads it?
    pub fn marked(&self, li: usize) -> bool {
        self.odd(li).0
    }

    /// Is the wall's face unlike the walls either side of it (another texture, or the same one
    /// shifted)? And those walls, the ones with a face.
    pub(super) fn odd(&self, li: usize) -> (bool, Vec<usize>) {
        let m = &self.nav.map;
        let line = &m.linedefs[li];
        let face = self.face(line);
        // A short jamb either side (the sides of a recess the wall is set back in) may share the
        // door's texture: compare with the walls past them instead, which the panel is set into.
        let neighbours: Vec<usize> = self
            .wall_neighbours(li)
            .into_iter()
            .flat_map(|n| {
                let (a, b) = m.line_seg(n);
                if m.linedefs[n].back == NO_SIDEDEF && dist(a, b) <= JAMB {
                    self.wall_neighbours(n)
                        .into_iter()
                        .filter(|&x| x != li)
                        .collect()
                } else {
                    vec![n]
                }
            })
            .filter(|&n| !self.face(&m.linedefs[n]).is_empty())
            .collect();
        if neighbours.is_empty() && !face.is_empty() {
            // Nothing joined to it on its side, only ways through at either end: the walls round it
            // instead.
            let (a, b) = m.line_seg(li);
            let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            let around: Vec<usize> = self
                .lines_near(mid, AROUND)
                .into_iter()
                .filter(|&n| {
                    n != li
                        && m.linedefs[n].back == NO_SIDEDEF
                        && self.mapped.contains(&n)
                        && !self.face(&m.linedefs[n]).is_empty()
                })
                .collect();
            let odd =
                around.len() >= 2 && around.iter().all(|&n| self.face(&m.linedefs[n]) != face);
            return (odd, Vec::new());
        }
        let odd = !neighbours.is_empty()
            && neighbours.iter().all(|&n| {
                self.face(&m.linedefs[n]) != face || self.misaligned(line, &m.linedefs[n])
            });
        (odd, neighbours)
    }

    /// Does `line`'s face sit at another height from `other`'s, with the same texture (its rows
    /// not lining up with those beside it)? A face is placed by where the game anchors it and
    /// by its offset: a door's upper hangs from the door's own ceiling, the wall's from the
    /// room's.
    fn misaligned(&self, line: &Linedef, other: &Linedef) -> bool {
        // Only a door's face, shut: a plain wall's face set off from the next is too common a thing
        // to go by.
        let h = |x: usize| {
            self.seen_heights
                .get(&x)
                .copied()
                .unwrap_or(self.nav.movers.initial[x])
        };
        let door = self.nav.map.back_sector(line).is_some_and(|b| {
            let hb = h(b);
            hb.ceiling <= hb.floor
        });
        match (door, self.face_phase(line), self.face_phase(other)) {
            (true, Some(a), Some(b)) => a != b,
            _ => self.shifted(line, other),
        }
    }

    /// Does `line` show its texture shifted up or down from `other` beside it, both between the
    /// same sectors (another part of the texture shown)?
    fn shifted(&self, line: &Linedef, other: &Linedef) -> bool {
        let m = &self.nav.map;
        if line.front == NO_SIDEDEF || other.front == NO_SIDEDEF {
            return false;
        }
        if (m.front_sector(line), m.back_sector(line))
            != (m.front_sector(other), m.back_sector(other))
        {
            return false;
        }
        m.sidedefs[usize::from(line.front)].y_offset
            != m.sidedefs[usize::from(other.front)].y_offset
    }

    /// Where a wall's face starts, up and down, wrapped by its texture's height (at the heights
    /// she last saw): as R_StoreWallRange anchors it, with the sidedef's offset.
    fn face_phase(&self, line: &Linedef) -> Option<i64> {
        if line.front == NO_SIDEDEF {
            return None;
        }
        let m = &self.nav.map;
        let sd = &m.sidedefs[usize::from(line.front)];
        let h = |x: usize| {
            self.seen_heights
                .get(&x)
                .copied()
                .unwrap_or(self.nav.movers.initial[x])
        };
        let front = h(sd.sector);
        let named = |t: &str| !t.is_empty() && t != "-";
        let height = |t: &str| {
            m.texture_heights
                .get(&t.to_uppercase())
                .copied()
                .filter(|&x| x > 0)
        };
        let top = match m.back_sector(line).map(h) {
            None => {
                let tex = height(&sd.middle)?;
                if line.flags & ML_DONTPEGBOTTOM != 0 {
                    front.floor + f64::from(tex)
                } else {
                    front.ceiling
                }
            }
            Some(back) => {
                let shut = front.ceiling.min(back.ceiling) <= front.floor.max(back.floor);
                // The part she sees, as `face` picks it.
                if (shut || !named(&sd.middle)) && named(&sd.upper) && back.ceiling < front.ceiling
                {
                    let tex = height(&sd.upper)?;
                    if line.flags & ML_DONTPEGTOP != 0 {
                        front.ceiling
                    } else {
                        back.ceiling + f64::from(tex)
                    }
                } else if (shut || !named(&sd.middle))
                    && named(&sd.lower)
                    && back.floor > front.floor
                {
                    if line.flags & ML_DONTPEGBOTTOM != 0 {
                        front.ceiling
                    } else {
                        back.floor
                    }
                } else {
                    return None;
                }
            }
        };
        let tex = [&sd.upper, &sd.lower, &sd.middle]
            .into_iter()
            .find(|t| named(t))
            .and_then(|t| height(t))?;
        Some(((top as i64) + i64::from(sd.y_offset)).rem_euclid(i64::from(tex)))
    }

    /// The texture a wall shows from its front.
    pub(super) fn face(&self, line: &Linedef) -> String {
        if line.front == NO_SIDEDEF {
            return String::new();
        }
        let m = &self.nav.map;
        let sd = &m.sidedefs[usize::from(line.front)];
        // A two-sided line shut, a door down: there's no opening for the middle texture to show
        // in, only what's above and below it.
        let h = |x: usize| {
            self.seen_heights
                .get(&x)
                .copied()
                .unwrap_or(self.nav.movers.initial[x])
        };
        let shut = matches!(m.sides(line.index), (Some(f), Some(b)) if h(f).ceiling.min(h(b).ceiling) <= h(f).floor.max(h(b).floor));
        let order = if shut {
            [&sd.upper, &sd.lower, &sd.middle]
        } else {
            [&sd.middle, &sd.upper, &sd.lower]
        };
        order
            .iter()
            .find(|t| !t.is_empty() && t.as_str() != "-")
            .map(|t| t.to_uppercase())
            .unwrap_or_default()
    }

    /// The lines joined to this one at its ends, on the same sector's side.
    /// The run of wall `li` is one of, lowest numbered first: the one-sided walls she's mapped
    /// joined end to end with it on the same floor, showing the same face at the same height
    /// (and in the same light: it's the one sector's). Itself alone if it's two-sided.
    fn run_of(&self, li: usize) -> Vec<usize> {
        let m = &self.nav.map;
        let line = &m.linedefs[li];
        if line.back != NO_SIDEDEF {
            return vec![li];
        }
        let face = self.face(line);
        let (mut run, mut todo) = (BTreeSet::from([li]), vec![li]);
        while let Some(x) = todo.pop() {
            for n in self.wall_neighbours(x) {
                let other = &m.linedefs[n];
                if other.back == NO_SIDEDEF
                    && self.mapped.contains(&n)
                    && self.face(other) == face
                    && !self.shifted(line, other)
                    && run.insert(n)
                {
                    todo.push(n);
                }
            }
        }
        run.into_iter().collect()
    }

    /// Is the open line `li` (between `front` and `back`) a step of a flight: another way
    /// through she's mapped, on to or off either of its floors, showing the same face?
    fn step_of_a_flight(&self, li: usize, front: usize, back: usize) -> bool {
        let m = &self.nav.map;
        let face = self.face(&m.linedefs[li]);
        let h = |x: usize| {
            self.seen_heights
                .get(&x)
                .copied()
                .unwrap_or(self.nav.movers.initial[x])
        };
        // (a step itself: one floor above the other. A door standing open is no stair)
        if face.is_empty() || h(front).floor == h(back).floor {
            return false;
        }
        self.mapped.iter().any(|&n| {
            let other = &m.linedefs[n];
            let (Some(f), Some(b)) = m.sides(n) else {
                return false;
            };
            let (fh, bh) = (h(f), h(b));
            n != li
                && [f, b].iter().any(|s| *s == front || *s == back)
                && !other.blocks_player()
                && fh.ceiling.min(bh.ceiling) - fh.floor.max(bh.floor) >= PLAYER_HEIGHT
                && (bh.floor - fh.floor).abs() <= MAX_STEP
                && fh.floor != bh.floor
                && self.face(other) == face
        })
    }

    fn wall_neighbours(&self, li: usize) -> Vec<usize> {
        let m = &self.nav.map;
        let l = &m.linedefs[li];
        let front = m.front_sector(l);
        [l.v1, l.v2]
            .iter()
            .flat_map(|v| self.ends.get(v).into_iter().flatten().copied())
            .filter(|&n| n != li && m.front_sector(&m.linedefs[n]) == front)
            .collect()
    }
}

/// What `wall_signs` weighs every wall against (`wall_context`).
/// the torches' kinds (tall and short; blue, green, red), as the map numbers them
const TORCHES: [u16; 6] = [44, 45, 46, 55, 56, 57];
/// a torch this near a wall's middle, on its front side, is by it
const MARK_NEAR: f64 = 96.0;

struct WallContext<'a> {
    reach: &'a BTreeSet<usize>,
    reach_sectors: BTreeSet<usize>,
    keys: crate::specials::Keys,
    known: BTreeSet<usize>,
    /// the middles of the exit signs she's seen
    signs: Vec<Point>,
    /// the torches she's seen that aren't the colour most of them are (`marked`)
    marks: Vec<Point>,
    heights: Vec<(f64, f64)>,
    lately: BTreeSet<usize>,
    unreached_items: &'a [Point],
    unreached_places: Option<&'a dyn Fn(Point, f64) -> bool>,
}

/// One wall as the rubric sees it: why it's no wall to try, or its signs.
#[derive(Clone, Debug)]
pub enum Wall {
    Skip(&'static str),
    Suspect {
        signs: Signs,
        behind: Option<Behind>,
        stand: Point,
        aim: Point,
    },
}

/// What a wall shows, each sign the points it adds to its suspicion (0: not there).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Signs {
    /// two-sided with a middle texture: a grate or panel set in it
    pub target: f64,
    /// two-sided, closed, not flagged secret: the automap draws it as not a wall
    pub not_wall: f64,
    /// the side of a raised platform
    pub platform: f64,
    /// an item she can't get to just behind
    pub item_behind: f64,
    /// ...seen through a gap over or under the wall
    pub item_gap: f64,
    /// somewhere she's seen and can't get to just behind
    pub place_behind: f64,
    /// an exit sign in front
    pub exit_sign: f64,
    /// a blank on her map behind, walled round
    pub blank_behind: f64,
    /// a face unlike the walls either side
    pub odd: f64,
    /// ...on a short wall
    pub short: f64,
    /// ...one panel between two alike
    pub panel: f64,
    /// a torch before it of another colour than most
    pub marked: f64,
}

/// A search for secrets asked for (an explore with secrets, thoroughness 1-3; 0 is none, 3
/// everything suspicious): at each thoroughness, the `secret_score` a wall needs to be
/// pressed, and to be shot too (a gun line is rarer than a hand one: higher). Measured over
/// Doom E1-E3 and Doom II, every area searched once she'd explored all she could
/// (`evil-boom secret-survey`): 1 presses 8-9 walls a map (2-2.5 shot) and gets to 64-70%
/// of the secrets behind walls the rubric weighs; 2, 34-38 (8-9 shot), 86-90%, the gun
/// secrets 5 of 6; 3, 122-152 (31-35 shot), all of them.
pub const THOROUGHNESS: [(f64, f64); 3] = [(4.0, 7.0), (1.0, 4.0), (-1.5, 1.5)];

impl Signs {
    /// How likely the wall hides a secret, for a search for one asked for: each sign's log2 lift
    /// (how much more often it's on a wall that's pressed or shot into a secret than on any
    /// other wall), and for the signs nearly every secret wall has, what its absence says. From
    /// `evil-boom secret-survey` over Doom's E1-E3 and Doom II (86 secret walls, 18,667 others;
    /// each lift shrunk toward 1 as if 4 more secret walls had shown the other walls' rate,
    /// rounded to halves; the exit sign, never on a secret wall, counts nothing either way: it's
    /// the way out's). Fitted on Doom alone it kept the same Doom II secrets with a fifth fewer
    /// walls; with SECRET_MIN, the same 78 of 86 as a score over 2 with a quarter fewer walls.
    /// (The rubric's own `score` stays for the rounds of walls she makes by herself: the way on,
    /// not only secrets.)
    pub fn secret_score(&self) -> f64 {
        // (each sign: there, and not there)
        let w = |there: f64, present: f64, absent: f64| if there > 0.0 { present } else { absent };
        [
            w(self.target, 1.5, 0.0),
            w(self.not_wall, 3.0, -0.5),
            w(self.platform, 1.5, 0.0),
            w(self.item_behind, 4.5, -0.5),
            w(self.item_gap, 4.0, 0.0),
            w(self.place_behind, 1.5, -3.0),
            w(self.blank_behind, 3.5, 0.0),
            w(self.odd, 1.5, -1.0),
            w(self.short, 1.5, -0.5),
            w(self.panel, 2.5, -0.5),
            // (not from the survey: put in after it, at the points it has in `score`)
            w(self.marked, 2.0, 0.0),
        ]
        .iter()
        .sum()
    }

    /// The suspicion: the signs' points (added in the rubric's order).
    pub fn score(&self) -> f64 {
        [
            self.target,
            self.not_wall,
            self.platform,
            self.item_behind,
            self.item_gap,
            self.place_behind,
            self.exit_sign,
            self.blank_behind,
            self.odd,
            self.short,
            self.panel,
            self.marked,
        ]
        .iter()
        .sum()
    }

    /// Every sign's name, in the rubric's order.
    pub fn named_all(&self) -> [&'static str; 12] {
        [
            "target",
            "not_wall",
            "platform",
            "item_behind",
            "item_gap",
            "place_behind",
            "exit_sign",
            "blank_behind",
            "odd",
            "short",
            "panel",
            "marked",
        ]
    }

    /// The signs there, by name, as (name, points).
    pub fn named(&self) -> Vec<(&'static str, f64)> {
        [
            ("target", self.target),
            ("not_wall", self.not_wall),
            ("platform", self.platform),
            ("item_behind", self.item_behind),
            ("item_gap", self.item_gap),
            ("place_behind", self.place_behind),
            ("exit_sign", self.exit_sign),
            ("blank_behind", self.blank_behind),
            ("odd", self.odd),
            ("short", self.short),
            ("panel", self.panel),
            ("marked", self.marked),
        ]
        .into_iter()
        .filter(|(_, v)| *v > 0.0)
        .collect()
    }
}

/// a lift's face rises more than a step and no more than this
const LIFT_RISE: f64 = 160.0;

/// a lift's floor is no longer than this, nor narrower than a body
const LIFT_LONG: f64 = 256.0;

/// The lines that are the face of a block that looks like a lift (`Knowledge::lift_face`).
fn lift_faces(m: &crate::map::MapData) -> BTreeSet<usize> {
    let two = |l: &Linedef| l.front != NO_SIDEDEF && l.back != NO_SIDEDEF;
    let sectors = |l: &Linedef| {
        (
            m.sidedefs[usize::from(l.front)].sector,
            (l.back != NO_SIDEDEF).then(|| m.sidedefs[usize::from(l.back)].sector),
        )
    };
    let of = |l: &Linedef, s: usize| {
        let (f, b) = sectors(l);
        f == s || b == Some(s)
    };
    // The texture a line shows to sector s: the step's on a two-sided one, else the wall's.
    let shows = |l: &Linedef, s: usize| -> Option<String> {
        let (f, _) = sectors(l);
        let sd = &m.sidedefs[usize::from(if f == s { l.front } else { l.back })];
        let t = if two(l) && sd.lower != "-" && !sd.lower.is_empty() {
            &sd.lower
        } else {
            &sd.middle
        };
        (t != "-" && !t.is_empty()).then(|| t.to_uppercase())
    };
    let mut out = BTreeSet::new();
    for l in m.linedefs.iter().filter(|l| two(l)) {
        // Pressed from its front, the floor below.
        let (lo, Some(hi)) = sectors(l) else { continue };
        let (low, top) = (&m.sectors[lo], &m.sectors[hi]);
        let rise = top.floor - low.floor;
        if lo == hi
            || rise <= MAX_STEP
            || rise > LIFT_RISE
            || top.ceiling - top.floor < PLAYER_HEIGHT
        {
            continue;
        }
        let Some(face) = shows(l, lo) else { continue };
        let block: Vec<&Linedef> = m.linedefs.iter().filter(|o| of(o, hi)).collect();
        let (mut x, mut y) = ((f64::MAX, f64::MIN), (f64::MAX, f64::MIN));
        for v in block.iter().flat_map(|o| [o.v1, o.v2]) {
            let v = &m.vertexes[v];
            x = (x.0.min(v.x), x.1.max(v.x));
            y = (y.0.min(v.y), y.1.max(v.y));
        }
        let (w, h) = (x.1 - x.0, y.1 - y.0);
        if w.max(h) > LIFT_LONG || w.min(h) < 2.0 * crate::geom::PLAYER_RADIUS {
            continue;
        }
        let level = block.iter().filter(|o| two(o)).any(|o| {
            let (f, b) = sectors(o);
            let other = if f == hi { b.unwrap_or(hi) } else { f };
            other != hi && other != lo && m.sectors[other].floor == top.floor
        });
        if !level {
            continue;
        }
        // The face is every line between the two; the walls either side are the low floor's
        // other lines at its ends.
        let faces: Vec<&Linedef> = block.iter().copied().filter(|o| of(o, lo)).collect();
        let mut ends: BTreeMap<usize, usize> = BTreeMap::new();
        for v in faces.iter().flat_map(|o| [o.v1, o.v2]) {
            *ends.entry(v).or_insert(0) += 1;
        }
        let beside: Vec<String> = m
            .linedefs
            .iter()
            .filter(|o| of(o, lo) && !of(o, hi))
            .filter(|o| [o.v1, o.v2].iter().any(|v| ends.get(v) == Some(&1)))
            .filter_map(|o| shows(o, lo))
            .collect();
        if !beside.is_empty() && beside.iter().all(|t| *t != face) {
            out.insert(l.index);
        }
    }
    out
}
