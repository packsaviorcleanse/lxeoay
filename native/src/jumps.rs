// 📡 Signals → https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Run-off jumps: finding them across the map's gaps (`finder`), and the climbs up faces too
//! high to step by something lower beside them (`climbs`), and checking them in a
//! player-movement simulator that follows the ZDoom family's fixed-point physics (`physics`,
//! `check`; written from GZDoom's, GPL-3.0).

mod check;
mod climbs;
mod finder;
mod physics;

pub use finder::FinderInput;
pub use physics::{Controls, PlayerSim, World};

use crate::det::{HashMap, HashSet};
use crate::domain::MAX_MOVE;
use crate::domain::RUN_TURN;
use crate::geom::{dist, Cell, Point, Seg, MAX_STEP};
use crate::map::MapData;
use crate::mesh::Mesh;
use crate::nav::Heights;
use std::sync::{Arc, OnceLock};

/// A run-off jump: sprint from `runup` through `takeoff` (a ledge edge), land at `dest`.
#[derive(Clone)]
pub struct Jump {
    pub src_polys: Vec<usize>,
    pub dest_poly: usize,
    pub dest: Point,
    pub runup: Point,
    pub takeoff: Point,
    pub speed: f64,
    /// (sector, heights) of movable sectors it depends on
    pub requires: Vec<(usize, Heights)>,
    /// run strafing (forward and sideways at once, faced STRAFE_FACING off the way), the faster
    pub strafe: bool,
    /// a climb onto a ledge too thin for her centre: landed is her box on it (`dest` is over
    /// the floor below, where she stands)
    pub ledge: bool,
}

impl Jump {
    fn new(
        src: usize,
        dest_poly: usize,
        dest: Point,
        runup: Point,
        takeoff: Point,
        speed: f64,
        requires: Vec<(usize, Heights)>,
    ) -> Jump {
        Jump {
            src_polys: vec![src],
            dest_poly,
            dest,
            runup,
            takeoff,
            speed,
            requires,
            strafe: false,
            ledge: false,
        }
    }

    /// Which way to face to go along `heading` (degrees): straight on, or strafing, turned off
    /// it so forward and sideways add up along it.
    pub fn facing(&self, heading: f64) -> f64 {
        if self.strafe {
            heading + STRAFE_FACING
        } else {
            heading
        }
    }

    /// How hard to strafe (right) while running: none, or a run key's sidestep.
    pub fn sidestep(&self) -> f64 {
        if self.strafe {
            STRAFE_SIDE
        } else {
            0.0
        }
    }

    /// Its identity, as evildoom.nav.reach.Jump.key has it.
    pub fn key(&self) -> String {
        let (r, t, d) = (self.runup, self.takeoff, self.dest);
        format!(
            "{:.0},{:.0}>{:.0},{:.0}>{:.0},{:.0}",
            r.0, r.1, t.0, t.1, d.0, d.1
        )
    }
}

/// Where the player is as a run starts: position, velocity (units a tic), feet height, facing
/// (degrees).
pub struct RunStart {
    pub pos: Point,
    pub vel: Point,
    pub z: f64,
    pub angle: f64,
}

/// A run key's sidestep (the game's sidemove with run held), and how far to face off the way to
/// go straight along it running and strafing at once: atan(40 / 50), 38.7 degrees, for a speed
/// 1.28 times running straight (a strafe run, as players call it).
pub const STRAFE_SIDE: f64 = 40.0;
pub const STRAFE_FACING: f64 = 38.659_808_254_090_09;

/// Bumped whenever the finder's results could change (it keys Python's jump cache).
pub const FINDER_VERSION: u32 = 43;

/// `walks`: begun this far to the side of the stretch's start (units), a try each
const WALK_SIDES: [f64; 5] = [0.0, 3.0, -3.0, 6.0, -6.0];
/// ...got there within this of its end
const WALK_NEAR: f64 = 10.0;
/// ...given up after this many tics no nearer
const WALK_STALL: u32 = 25;
/// ...and in all, the tics it takes at this many units a tic, and these more
const WALK_SLOWEST: f64 = 3.0;
const WALK_SPARE_TICS: usize = 70;
/// ...turning at most this much a tic (degrees)
const WALK_TURN: f64 = 20.0;

/// The map as the jump tools need it.
pub struct JumpLab {
    pub map: Arc<MapData>,
    pub mesh: Arc<Mesh>,
    /// cell -> walls that never change, and solid things' box edges
    pub static_grid: HashMap<Cell, Vec<Seg>>,
    /// cell -> solid things' box edges
    pub obstacle_grid: HashMap<Cell, Vec<Seg>>,
    /// ...those of them that can't be shot away (no barrels): what a jump is checked against
    pub lasting_grid: HashMap<Cell, Vec<Seg>>,
    /// per sector: (floor, ceiling) at the start
    pub initial: Vec<(f64, f64)>,
    /// teleport lines (the simulator stops at one)
    pub teleports: HashSet<usize>,
    /// the player start's facing (degrees)
    pub start_angle: f64,
    /// per trigger whose moves stay put: its effects (to set a jump's required heights up as
    /// the trigger would: everything it moves)
    pub permanent: Vec<Vec<(usize, Vec<Heights>)>>,
    /// floors that sink once stepped on: not for stopping on, only running on
    pub sinking: HashSet<usize>,
    /// per sector (in the order the mesh first has them): the middle of its polys' centres
    sector_centres: Vec<(usize, Point)>,
    sector_edges: HashMap<usize, Vec<Seg>>,
    sector_lines: HashMap<usize, Vec<usize>>,
    /// per poly: which stretch of its sector's floor it's part of (polys of one sector joined
    /// by portals, numbered by the lowest poly among them). A sector can be many floors apart:
    /// every crate of a warehouse one sector.
    floor_piece: Vec<usize>,
    /// the simulator's geometry (built on first use)
    world: OnceLock<World>,
    /// ...and with only the things that can't be shot away (`world_cleared`)
    cleared: OnceLock<World>,
}

/// What JumpLab is built from, besides the map and the mesh.
pub struct JumpFacts {
    pub static_grid: HashMap<Cell, Vec<Seg>>,
    pub obstacle_grid: HashMap<Cell, Vec<Seg>>,
    pub lasting_grid: HashMap<Cell, Vec<Seg>>,
    pub initial: Vec<(f64, f64)>,
    pub teleports: HashSet<usize>,
    pub start_angle: f64,
    pub permanent: Vec<Vec<(usize, Vec<Heights>)>>,
    pub sinking: HashSet<usize>,
}

impl JumpLab {
    /// Can the box be at p (the map's starting heights), and the floor and ceiling there?
    pub fn fits_at(&self, p: Point) -> (bool, f64, f64) {
        PlayerSim::new(self, self.world()).fits_at(p)
    }

    /// fits_at, with the sectors at `heights` (floor, ceiling) instead.
    pub fn fits_at_heights(&self, p: Point, heights: &[(f64, f64)]) -> (bool, f64, f64) {
        self.at_heights(heights).fits_at(p)
    }

    /// A batch of geometry queries at unchanged heights can share the fixed-point conversion.
    pub(crate) fn at_heights(&self, heights: &[(f64, f64)]) -> PlayerSim<'_> {
        PlayerSim::with_heights(self, self.world(), heights)
    }

    fn world(&self) -> &World {
        self.world
            .get_or_init(|| World::new(self, &self.obstacle_grid))
    }

    /// The simulator's geometry with the barrels gone: what a jump is checked in. A barrel
    /// stops her box at any height, as every thing in the game does, so a jump over a row of
    /// them fails where they stand; but they're hers to shoot away, and whether there's a
    /// jump at all goes without them, as the mesh does. A route with one is held till the
    /// barrels in its flight are cleared (`Explorer::barrels_in_flight`). (TNT MAP09: the
    /// blue card is on a crate jumped to from a balcony, a row of four barrels under the
    /// flight; every jump to it failed, and the level's second half was out of reach.)
    fn world_cleared(&self) -> &World {
        self.cleared
            .get_or_init(|| World::new(self, &self.lasting_grid))
    }

    /// Walked from `a` to `b` with the sectors at `heights`, as the game moves a player (run,
    /// facing `b`, sliding along what's in the way): the share of tries that get there, each
    /// begun a little to one side or the other (0 if she can't stand at `a` at all). For a
    /// stretch of a path the box's fit, judged by straight lines with room to spare, has for
    /// a squeeze: tight and walked all the same, or not.
    pub fn walks(&self, a: Point, b: Point, heights: &[(f64, f64)]) -> f64 {
        let length = dist(a, b);
        if length < 1.0 {
            return 1.0;
        }
        let (ux, uy) = ((b.0 - a.0) / length, (b.1 - a.1) / length);
        let facing = uy.atan2(ux).to_degrees();
        let (mut tries, mut made) = (0u32, 0u32);
        // (each try from the floor the stretch starts on: a step to the side can put the box
        // over the edge of a ledge above, and the try would be a walk along the ledge)
        let from = self.at_heights(heights).fits_at(a).1;
        for side in WALK_SIDES {
            let start = (a.0 - uy * side, a.1 + ux * side);
            let mut sim = self.at_heights(heights);
            let (clear, floor, _) = sim.fits_at(start);
            if !clear || (floor - from).abs() > 0.5 {
                continue;
            }
            tries += 1;
            sim.place(start, facing);
            let mut floor = sim.floorz_units();
            let (mut best, mut since) = (dist(start, b), 0);
            for _ in 0..(length / WALK_SLOWEST) as usize + WALK_SPARE_TICS {
                let pos = sim.pos();
                let left = dist(pos, b);
                if left <= WALK_NEAR {
                    made += 1;
                    break;
                }
                if left < best - 0.5 {
                    (best, since) = (left, 0);
                } else {
                    since += 1;
                }
                // (stopped, off the way, or the floor gone from under her by more than a step,
                // off a ledge: not walked. Stairs, a step at a time, are)
                let under = sim.floorz_units();
                if since > WALK_STALL || sim.teleported || floor - under > MAX_STEP {
                    break;
                }
                floor = under;
                let want = (b.1 - pos.1).atan2(b.0 - pos.0).to_degrees();
                let off = (want - sim.angle_degrees() + 540.0).rem_euclid(360.0) - 180.0;
                sim.step(Controls {
                    forward: 50.0,
                    strafe: 0.0,
                    turn: (-off).clamp(-WALK_TURN, WALK_TURN),
                });
            }
        }
        if tries == 0 {
            0.0
        } else {
            f64::from(made) / f64::from(tries)
        }
    }

    /// Running from `start` pushing towards each of `headings`, with the sectors at `heights`:
    /// where each first comes down on a floor off `sector` (point and sector), within `tics`,
    /// or None (a teleport, or nowhere).
    pub fn run_landings(
        &self,
        start: &RunStart,
        heights: &[(f64, f64)],
        sector: usize,
        headings: &[f64],
        tics: usize,
    ) -> Vec<Option<(Point, usize)>> {
        let mut sim = self.at_heights(heights);
        headings
            .iter()
            .map(|&heading| {
                sim.place(start.pos, start.angle);
                sim.set_motion(start.vel, start.z);
                for _ in 0..tics {
                    // as the follower's _run_controls: full thrust towards the heading, turning
                    let d = (heading - sim.angle_degrees() + 180.0).rem_euclid(360.0) - 180.0;
                    let (s, c) = d.to_radians().sin_cos();
                    sim.step(Controls {
                        forward: MAX_MOVE * c,
                        strafe: -MAX_MOVE * s,
                        turn: (-d).clamp(-RUN_TURN, RUN_TURN),
                    });
                    if sim.teleported {
                        return None;
                    }
                    let here = self
                        .mesh
                        .poly_at(sim.pos())
                        .map(|p| self.mesh.poly(p).sector);
                    if let Some(q) = here.filter(|&q| q != sector)
                        && sim.on_floor()
                        && (sim.floorz_units() - heights[q].0).abs() < 0.5
                    {
                        return Some((sim.pos(), q));
                    }
                }
                None
            })
            .collect()
    }

    /// The player from standing at `start` (x, y, angle) on the floor, given these controls a
    /// tic (forward, strafe, turn): where after each, (x, y, z, vx, vy). For comparing the
    /// simulator with the game.
    pub fn simulate(
        &self,
        start: (f64, f64, f64),
        heights: &[(f64, f64)],
        controls: &[Controls],
    ) -> Vec<(f64, f64, f64, f64, f64)> {
        let mut sim = self.at_heights(heights);
        sim.place((start.0, start.1), start.2);
        controls
            .iter()
            .map(|&c| {
                sim.step(c);
                let ((x, y), (vx, vy)) = (sim.pos(), sim.velocity());
                (x, y, sim.z_units(), vx, vy)
            })
            .collect()
    }

    pub fn new(map: Arc<MapData>, mesh: Arc<Mesh>, facts: JumpFacts) -> JumpLab {
        let mut centres: Vec<(usize, Vec<Point>)> = Vec::new();
        let mut sector_edges: HashMap<usize, Vec<Seg>> = HashMap::default();
        for (_, poly) in mesh.live_polys() {
            match centres.iter_mut().find(|(s, _)| *s == poly.sector) {
                Some((_, v)) => v.push(poly.center),
                None => centres.push((poly.sector, vec![poly.center])),
            }
            sector_edges
                .entry(poly.sector)
                .or_default()
                .extend(poly.edges());
        }
        let sector_centres = centres
            .into_iter()
            .map(|(s, ps)| {
                let n = ps.len() as f64;
                (
                    s,
                    (
                        ps.iter().map(|p| p.0).sum::<f64>() / n,
                        ps.iter().map(|p| p.1).sum::<f64>() / n,
                    ),
                )
            })
            .collect();
        let mut sector_lines: HashMap<usize, Vec<usize>> = HashMap::default();
        for li in 0..map.linedefs.len() {
            let (f, b) = map.sides(li);
            for s in [f, b].into_iter().flatten().collect::<HashSet<_>>() {
                sector_lines.entry(s).or_default().push(li);
            }
        }
        let mut floor_piece: Vec<usize> = (0..mesh.polys.len()).collect();
        loop {
            let mut changed = false;
            for p in &mesh.portals {
                if mesh.poly(p.a).sector != mesh.poly(p.b).sector {
                    continue;
                }
                let low = floor_piece[p.a].min(floor_piece[p.b]);
                changed |= floor_piece[p.a] != low || floor_piece[p.b] != low;
                (floor_piece[p.a], floor_piece[p.b]) = (low, low);
            }
            if !changed {
                break;
            }
        }
        let JumpFacts {
            static_grid,
            obstacle_grid,
            lasting_grid,
            initial,
            teleports,
            start_angle,
            permanent,
            sinking,
        } = facts;
        JumpLab {
            map,
            mesh,
            static_grid,
            obstacle_grid,
            lasting_grid,
            initial,
            teleports,
            start_angle,
            permanent,
            sinking,
            sector_centres,
            sector_edges,
            sector_lines,
            floor_piece,
            world: OnceLock::new(),
            cleared: OnceLock::new(),
        }
    }
}
