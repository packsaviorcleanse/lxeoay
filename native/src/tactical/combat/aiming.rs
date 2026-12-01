// free signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Target selection, aiming and the trigger, line of fire and blast safety (the weapon choice:
//! `arsenal`).

use super::moves::HeldFire;
use super::style::Style;
use super::{mon, segment_point_distance, Combat};
use crate::bestiary::{monster, weapon_in, Attack};
use crate::decisions::Record;
use crate::domain::{heading, norm, Observation, Thing};
use crate::domain::{BARREL_CHAIN, BARREL_RADIUS, BARREL_SAFE};
use crate::geom::{dist, Point};
use crate::los::Body;
use crate::motor::follower::blast_gap;
use crate::navigator::PLAYER_HEIGHT;

/// her missiles' radius, about (a rocket's 11, plasma's 13)
const MISSILE_RADIUS: f64 = 13.0;

/// shots leave her this far above her feet...
const SHOT_HEIGHT: f64 = 36.0;

/// ...and find what they're aimed at only this steep
const AUTOAIM: f64 = 100.0 / 160.0;

/// tics from the trigger to the rocket (S_MISSILE1, then A_FireMissile)
pub(super) const ROCKET_DELAY: f64 = 8.0;
/// the BFG's spray: this far from her, this far either side of the ball's way (A_BFGSpray)
const BFG_REACH: f64 = 1024.0;
const BFG_CONE: f64 = 45.0;
/// the BFG's ball leaves this long after the trigger
pub(super) const BFG_DELAY: i64 = 30;
/// a rocket's speed, a tic
const ROCKET_SPEED: f64 = 20.0;

/// a rocket's radius: it moves as a box this far each way along x and y, not a circle
const ROCKET_RADIUS: f64 = 11.0;
/// a rocket's bottom over her feet as it comes out, and its height
const ROCKET_BOTTOM: f64 = 32.0;
const ROCKET_HEIGHT: f64 = 8.0;
/// a rocket going off further than this from her doesn't reach her (its blast 128, her radius 16)
const ROCKET_CLEAR: f64 = 160.0;
/// autoaim looks this far for something to aim at, and this many degrees to either side when
/// there's nothing straight ahead (ANG90/16, 1<<26)
const AUTOAIM_RANGE: f64 = 1024.0;
pub(super) const AUTOAIM_SPREAD: f64 = 5.625;
/// plasma's radius
const PLASMA_RADIUS: f64 = 13.0;
/// autoaim's line goes out from her feet + this (her middle and 8: P_AimLineAttack's shootz), as
/// does a projectile's middle (it comes out at her feet + 32, 8 high)
const AIM_HEIGHT: f64 = 36.0;

/// What's to be killed first, beyond its damage: an arch-vile raises the rest, a pain elemental
/// keeps making more; a lost soul's only worth it once it's near.
fn priority(name: &str, d: f64) -> f64 {
    match name {
        "Archvile" => 3.0,
        "PainElemental" => 2.5,
        "LostSoul" if d > 320.0 => 0.4,
        _ => 1.0,
    }
}

/// a target wider than this (an imp's 20) is one most of a shotgun's spread should land on
const SPREAD_WIDE: f64 = 20.0;

impl Combat {
    pub(super) fn pick_target(&mut self, obs: &Observation) -> Option<Thing> {
        let pos = obs.pos();
        let mut best: Option<(f64, Thing)> = None;
        let mut against = self.now.against_her.clone();
        if self.immune {
            // Nothing able to hurt her: only what's near enough to be in her way is the fight's. The
            // rest is the route's to walk past, or to go to if it's to be killed.
            const NEAR: f64 = 320.0;
            /// The one she's on is kept to a little farther than a new one is taken on at: at the
            /// very edge of "near" it would be hers and not hers by the tic.
            const KEPT: f64 = 448.0;
            let on = self.target;
            against.retain(|t| dist((t.x, t.y), pos) < if Some(t.id) == on { KEPT } else { NEAR });
        }
        let hitscanners: Vec<i32> = against
            .iter()
            .filter(|t| mon(t.name).attack == Attack::Hitscan)
            .map(|t| t.id)
            .collect();
        let mut weighed: Vec<(String, f64)> = Vec::new();
        for t in against {
            let info = mon(t.name);
            let d = dist((t.x, t.y), pos);
            // One she'd be long at, with another about that's hitscan, isn't put first: the time it
            // would take is the hitscanner's to shoot her in.
            let long = f64::from(info.health) / self.firepower_on(obs, Some(&info)).max(1.0);
            let first = if long > self.tune.aim.kill_first && hitscanners.iter().any(|&h| h != t.id)
            {
                1.0
            } else {
                priority(t.name, d)
            };
            let first = if self.cant_reach(obs, &t) {
                first * self.tune.engage.cant_reach_first
            } else {
                first
            };
            let mut s = (info.threat + 1.0) * first / (d + 192.0)
                * if Some(t.id) == self.target { 1.6 } else { 1.0 };
            let off = norm(heading(pos, (t.x, t.y)) - obs.angle).abs();
            s *= 1.0 - off.min(150.0) / 300.0; // (rather what's in front than what's behind)
            if !self.can_hit(obs, &t, None) {
                s *= 0.3; // (rather what a shot gets to)
            }
            if self.journal.on {
                weighed.push((format!("{} {}", t.name, t.id), s));
            }
            if best.as_ref().is_none_or(|(bs, _)| s > *bs) {
                best = Some((s, t));
            }
        }
        // The BFG up: the one whose line puts the most in its spray (forty lines from her, a quarter
        // turn wide along the ball's way, 1024 out). The ball goes to the first on her line, the
        // spray the way it went.
        if obs.weapon == Some(7) {
            let me = obs.pos();
            let in_cone = |c: &Self, m: &Thing| {
                let at = heading(me, (m.x, m.y));
                c.visible
                    .iter()
                    .filter(|o| {
                        dist((o.x, o.y), me) < BFG_REACH
                            && crate::domain::norm(heading(me, (o.x, o.y)) - at).abs() < BFG_CONE
                    })
                    .map(|o| mon(o.name).threat.max(0.5))
                    .sum::<f64>()
            };
            // Of those she has a shot at, in the spray's reach: not one she can't hit.
            let shots: Vec<Thing> = self
                .visible
                .clone()
                .into_iter()
                .filter(|m| mon(m.name).attack != Attack::None && dist((m.x, m.y), me) < BFG_REACH)
                .collect();
            let mut hittable = Vec::new();
            for m in shots {
                if self.can_hit(obs, &m, None) {
                    hittable.push(m);
                }
            }
            if let Some(m) = hittable
                .into_iter()
                .max_by(|a, b| in_cone(self, a).total_cmp(&in_cone(self, b)))
            {
                best = Some((0.0, m));
            }
        }
        let preferred = self.preferred_target(obs.tic);
        let effective = preferred.map(|t| t.id);
        if let Some(t) = preferred {
            best = Some((f64::INFINITY, t.clone()));
        }
        let target = best.as_ref().map(|(_, t)| t.id);
        if target != self.target
            && let Some((_, t)) = &best
        {
            self.journal.note(|| Record {
                options: weighed,
                ..Record::new(obs.tic, "target", format!("{} {}", t.name, t.id))
            });
        }
        self.target = target;
        if self.target_requests.director.is_some() || self.target_requests.advisor.is_some() {
            crate::decisions::trace::event(obs.tic, obs.me, "target_preference", || {
                serde_json::json!({"director": self.target_requests.director, "advisor": self.target_requests.advisor,
                    "effective": effective, "selected": target})
            });
        }
        best.map(|(_, t)| t)
    }

    pub(super) fn aim_and_fire(&mut self, obs: &Observation, t: &Thing) -> (f64, bool, i32) {
        let pos = obs.pos();
        let d = dist((t.x, t.y), pos);
        let rockets = Self::held(obs).contains(&5) && Self::ammo(obs, 5) > 0;
        // (a rocket's way to it, or across its width where its middle's way is blocked)
        let rocket_to = rockets
            .then(|| self.across(t, pos, |c, at| c.rocket_lane_clear(obs, at)))
            .flatten();
        let blocked = rockets && rocket_to.is_none();
        if blocked {
            self.rocket_blocked = Some((t.id, obs.tic));
        }
        // Fought up close, the weapon for it from the start, not whatever is best from here while
        // she closes in.
        let preferred = self.preferred_gun(obs, t);
        let slot = if Style::of(&preferred, t) == Style::Melee {
            preferred.slot
        } else {
            self.weapon_for(obs, t, d)
        };
        let mut weapon = 0;
        let held = obs.weapon.unwrap_or(2);
        if slot != held && obs.tic - self.switch_tic > self.tune.aim.switch_wait {
            weapon = slot;
            self.switch_tic = obs.tic;
            self.log.push(format!(
                "tic {}: switching to {slot} (holding {held}) for {} {d:.0} off",
                obs.tic, t.name
            ));
        }
        let w = weapon_in(if (1..=7).contains(&held) { held } else { 2 }, obs);
        let info = mon(t.name);
        // (the point across it a shot gets to: its middle, or its side out from behind something;
        // a bullet's by its line, a rocket's and a plasma ball's by their lanes, as wide as they
        // are. The turn's leeway what's left of it that side)
        let plasma_to = (held == 6)
            .then(|| {
                self.across(t, pos, |c, at| {
                    c.projectile_reaches(obs, at, pos, PLASMA_RADIUS)
                })
            })
            .flatten();
        let to = match held {
            5 => rocket_to,
            6 => plasma_to,
            _ if w.hitscan => self.line_to(obs, t, None),
            _ => None,
        };
        let off = to.map_or(0.0, |p| dist(p, (t.x, t.y)));
        let (mut ax, mut ay) = to.unwrap_or((t.x, t.y));
        // Lead a moving target with a missile weapon.
        if !w.hitscan && w.speed > 0.0 {
            let tof = d / w.speed;
            let (vx, vy) = self.moving(t);
            ax += vx * tof;
            ay += vy * tof;
        }
        // A rival player dodges: rockets and plasma not each at the one spot reckoned, but spread
        // across where they could be by the time it gets there, shot after shot, fired as each
        // comes round (`deathmatch.spray`: how wide, of the ground a runner covers in the
        // flight). Rounds aren't saved: in a deathmatch she's dead before they'd count.
        let spray = self.spray_point(obs, t, held, &w, (ax, ay), d);
        let spraying = spray.is_some();
        if let Some((p, _)) = spray {
            (ax, ay) = p;
        }
        let aim = heading(pos, (ax, ay));
        let leeway = (info.radius * 0.7 - off).max(info.radius * 0.15);
        let mut tolerance =
            (if off > 0.0 { 0.5 } else { 1.5f64 }).max(leeway.atan2(d.max(1.0)).to_degrees());
        if let Some((_, band)) = spray {
            tolerance = tolerance.max(band);
        }
        let on = norm(aim - obs.angle).abs() < tolerance;
        // A missile gun's rounds gone at one standing where it is and it none the worse: they aren't getting there,
        // whatever the reckoning says. (`projectile_reaches` goes by the missile's middle, on
        // purpose; with its middle just clear of a corner and its side not, the reckoning said
        // "blocked" and "clear" by turns as she shifted a unit, and she fired in the clear ones:
        // E4M9, all 92 cells at a demon 1,025 off in 43 seconds, no damage done; E4M6 under the
        // ultra instinct, the maintainer watching.) Held from where she stands, a while: from
        // somewhere else it's another shot.
        let gun_ammo = Self::ammo(obs, held);
        // (one that stays where it is: at one moving about a miss is a miss, and counting
        // those she gave up on a cyberdemon after three rockets: E2M8 8 exits of 16 to none)
        // (and only where the reckoning itself has just said "blocked" of this one: that's the
        // case it's for, the shot's middle clear and its side not. Any rounds that did nothing,
        // a cyberdemon she'd missed with three rockets was left alone for half a minute: E2M8
        // 8 exits of 16 to 3)
        let plasma_blocked = held == 6 && plasma_to.is_none();
        if plasma_blocked {
            self.trigger.blocked_at = Some((t.id, obs.tic));
        }
        // (never a boss: there's no leaving one of those for half a minute. Nor one near her:
        // that one's her business whatever her rounds are doing, and a lost soul left alone
        // comes for her. Without those two, E2M8 8 exits of 16 to 5 and MAP10 3 to 1)
        let wavering = !mon(t.name).boss
            && d > self.tune.aim.wasted_far
            && self
                .trigger
                .blocked_at
                .is_some_and(|(id, tic)| id == t.id && obs.tic - tic <= self.tune.aim.wasted_waver);
        let fresh = (t.id, t.health, held, gun_ammo, (t.x, t.y), obs.tic);
        let at = self.trigger.shot_at.get_or_insert(fresh);
        if !wavering
            || at.0 != t.id
            || at.2 != held
            || t.health < at.1
            || gun_ammo > at.3
            || dist(at.4, (t.x, t.y)) > self.tune.aim.wasted_still
        {
            *at = fresh;
        }
        // (the rounds that have had time to land: fired, a missile is a second on its way at
        // 1,000 off, and counted as it left the gun she'd given up with the first still in the
        // air: E2M8 again, 8 exits of 16 to 1)
        let (begun, since) = (at.3, at.5);
        let log = &mut self.trigger.ammo_log;
        log.push_back((obs.tic, held, gun_ammo));
        while log
            .front()
            .is_some_and(|&(tic, _, _)| obs.tic - tic > 6 * 35)
        {
            log.pop_front();
        }
        let flight = if w.speed > 0.0 {
            (d / w.speed) as i64
        } else {
            0
        } + self.tune.aim.wasted_land;
        // (her rounds as they stood a flight ago, if that's since she began at it: before
        // that they're no rounds at it. Any count from the log, she'd "spent" what she'd since
        // picked up, and left a lost soul 238 off every tic: E2M8 8 exits of 16 to 5)
        let landed = log
            .iter()
            .rev()
            .find(|&&(tic, slot, _)| slot == held && obs.tic - tic >= flight)
            .filter(|&&(tic, _, _)| tic >= since)
            .map_or(begun, |&(_, _, n)| n.min(begun));
        let gone = f64::from(begun - landed) / f64::from(w.ammo_per_shot.max(1)) * w.damage;
        if !w.hitscan && gone >= self.tune.aim.wasted && !spraying {
            self.trigger.no_effect = Some((t.id, pos, obs.tic + self.tune.aim.wasted_tics));
            self.trigger.shot_at = None;
            // (and it's one she can't get at, to the rest of the fight: not stood to, not
            // stepped for, the route goes on)
            self.give_up(obs, t.id);
        }
        // A shotgun's shots at something wide standing still, and most of each not landing:
        // not one side of the spread lost on a corner, which is common and still half a
        // shot, but both sides of it, the middle only getting there. Bars, a grate. After a
        // few shots (`aim.spread_shots`) with under `aim.spread_share` of what they should
        // have done, it's left from where she stands, as rounds that do nothing are.
        // (Looked for before firing, each pellet's way reckoned, it made her worse; so it's
        // found out by firing. The maintainer's, from Doom II MAP14: shells by the dozen at
        // an arachnotron through the bars.)
        if held == 3 && !info.boss && info.radius > SPREAD_WIDE {
            let fresh = (t.id, t.health, gun_ammo, (t.x, t.y));
            let at = self.trigger.spread_at.get_or_insert(fresh);
            if at.0 != t.id
                || gun_ammo > at.2
                || dist(at.3, (t.x, t.y)) > self.tune.aim.wasted_still
            {
                *at = fresh;
            }
            let shots = f64::from(at.2 - gun_ammo) / f64::from(w.ammo_per_shot.max(1));
            let due = shots * w.damage * w.hits(info.radius, d);
            if shots >= self.tune.aim.spread_shots
                && f64::from(at.1 - t.health) < self.tune.aim.spread_share * due
            {
                self.trigger.no_effect = Some((t.id, pos, obs.tic + self.tune.aim.wasted_tics));
                self.trigger.spread_at = None;
                self.give_up(obs, t.id);
            }
        } else {
            self.trigger.spread_at = None;
        }
        let no_effect = self.trigger.no_effect.is_some_and(|(id, from, till)| {
            id == t.id && obs.tic < till && dist(from, pos) < self.tune.aim.wasted_room
        });
        let held_fire = if self.boss_dying(obs, t) {
            Some(HeldFire::BossDying)
        } else if !self.worth_a_shot(&w, t, d) {
            Some(HeldFire::OutOfReach)
        } else if held == 5 && (!self.rocket_safe(obs, t) || blocked) {
            Some(HeldFire::RocketNotSafe)
        } else if no_effect && (!w.hitscan || held == 3) && !spraying {
            Some(HeldFire::NoEffect)
        } else if plasma_blocked {
            Some(HeldFire::PlasmaBlocked)
        } else if !mon(t.name).boss
            && d > self.tune.aim.leave_to_boss
            && self
                .visible
                .iter()
                .any(|b| b.id != t.id && mon(b.name).boss)
        {
            // A boss in sight: the others are left to it unless they're near her. Its fire lands on
            // them and they turn on it, and her ammo is kept for it.
            Some(HeldFire::LeftToBoss)
        } else if !self.can_hit(obs, t, None) {
            Some(HeldFire::NoShot)
        } else if Self::barrel_in_line(obs, &w, t) {
            Some(HeldFire::BarrelInLine)
        } else {
            None
        };
        if held_fire != self.trigger.held_fire {
            if let Some(h) = held_fire {
                self.log.push(format!(
                    "tic {}: holding fire at {} {}, {d:.0} off: {}",
                    obs.tic,
                    t.name,
                    t.id,
                    h.label()
                ));
                if crate::debug::on().shot {
                    let z = self.z(obs);
                    self.log.push(format!("    (she's at ({:.0}, {:.0}, {z:.0}), it's at ({:.0}, {:.0}, {:.0}); sectors {:?} {:?})", pos.0, pos.1, t.x, t.y, t.z, self.sector_at(pos), self.sector_at((t.x, t.y))));
                }
            }
            self.trigger.held_fire = held_fire;
        }
        (aim, on && held_fire.is_none(), weapon)
    }

    /// A deathmatch's spray of rockets or plasma at a rival (`deathmatch.spray`; none at 0, at a
    /// monster, with another gun): the point across where they could dodge to for this shot,
    /// about `lead` (where they'd be going straight on), and how far off it (degrees) the shot
    /// still goes. Rockets one a shot at the middle, then either side, then half way; plasma
    /// swept side to side as it streams. A point whose lane isn't clear is the middle's.
    fn spray_point(
        &mut self,
        obs: &Observation,
        t: &Thing,
        held: i32,
        w: &crate::bestiary::Weapon,
        lead: Point,
        d: f64,
    ) -> Option<(Point, f64)> {
        let dm = &self.tune.deathmatch;
        if t.name != "Opponent" || !(held == 5 || held == 6) || dm.spray <= 0.0 || w.speed <= 0.0 {
            self.trigger.spray = None;
            return None;
        }
        let pos = obs.pos();
        let ammo = Self::ammo(obs, held);
        let n = match self.trigger.spray {
            Some((id, was, n)) if id == t.id => n + u32::from(ammo < was),
            _ => {
                self.log.push(format!(
                    "tic {}: spraying {} across where {} {} could dodge to",
                    obs.tic,
                    if held == 5 { "rockets" } else { "plasma" },
                    t.name,
                    t.id
                ));
                0
            }
        };
        self.trigger.spray = Some((t.id, ammo, n));
        let flight = d / w.speed + if held == 5 { ROCKET_DELAY } else { 0.0 };
        let width = dm.spray * (dm.dodge_speed * flight).min(d * 0.6);
        let off = if held == 5 {
            [0.0, 1.0, -1.0, 0.5, -0.5][n as usize % 5]
        } else {
            (obs.tic as f64 * std::f64::consts::TAU / dm.sweep_tics).sin()
        };
        let len = dist(pos, lead).max(1.0);
        let (px, py) = (-(lead.1 - pos.1) / len, (lead.0 - pos.0) / len);
        let at = (lead.0 + px * off * width, lead.1 + py * off * width);
        let mut there = t.clone();
        (there.x, there.y) = at;
        let clear = if held == 5 {
            self.rocket_lane_clear(obs, &there)
        } else {
            self.projectile_reaches(obs, &there, pos, PLASMA_RADIUS)
        };
        let at = if clear { at } else { lead };
        let band = ((width * 0.5 + 16.0) / d.max(1.0)).atan().to_degrees();
        Some((at, band))
    }

    /// Would a shot at t get to it, as Doom aims one (not too steep, nothing in the way); else out
    /// level, past it unless it's level with her. Anywhere across it: `line_to`.
    pub fn can_hit(&mut self, obs: &Observation, t: &Thing, height: Option<f64>) -> bool {
        self.line_to(obs, t, height).is_some()
    }

    /// Where on t a shot gets to (as `can_hit`): its middle, or with that behind something, a
    /// point across its width a bullet still hits (Doom's shot hits whatever's box it crosses: the
    /// edge of a spider mastermind standing half behind a pillar). The nearest the middle first;
    /// None: nowhere.
    pub(super) fn line_to(
        &mut self,
        obs: &Observation,
        t: &Thing,
        height: Option<f64>,
    ) -> Option<Point> {
        let h = height.unwrap_or_else(|| mon(t.name).height);
        self.refresh_tic_cache(obs);
        let key = (t.id, h.to_bits());
        if let Some(&v) = self.hit_cache.get(&key) {
            return v;
        }
        let v = self.across(t, obs.pos(), |c, at| {
            c.shot_clear(obs, (at.x, at.y), at.z, h)
        });
        self.hit_cache.insert(key, v);
        v
    }

    /// The point on t a shot from `from` gets to, by `gets_there` (asked of t moved to the point):
    /// its middle, or with that blocked, a point across its width (Doom's shots hit whatever's box
    /// they cross, missiles too: the edge of a spider mastermind standing half behind a pillar).
    /// The nearest the middle first; None: nowhere.
    fn across(
        &mut self,
        t: &Thing,
        from: Point,
        mut gets_there: impl FnMut(&mut Self, &Thing) -> bool,
    ) -> Option<Point> {
        /// across its width, these shares of its radius either side (inside its edge: the box
        /// is as narrow as its radius seen square on)
        const ACROSS: [f64; 4] = [0.5, -0.5, 0.8, -0.8];
        /// narrower than this, the middle only
        const WIDE: f64 = 20.0;
        let at = (t.x, t.y);
        if gets_there(self, t) {
            return Some(at);
        }
        let r = mon(t.name).radius;
        if r < WIDE {
            return None;
        }
        let d = dist(from, at).max(1.0);
        let side = (-(at.1 - from.1) / d, (at.0 - from.0) / d);
        ACROSS.into_iter().find_map(|f| {
            let p = (at.0 + side.0 * f * r, at.1 + side.1 * f * r);
            let mut moved = t.clone();
            (moved.x, moved.y) = p;
            gets_there(self, &moved).then_some(p)
        })
    }

    pub(super) fn shot_clear(&mut self, obs: &Observation, at: Point, z: f64, h: f64) -> bool {
        self.shot_clear_from(obs, obs.pos(), at, z, h)
    }

    /// A rocket's way to t clear over its whole width: the line from her eye can be clear past
    /// a corner that the rocket's side would catch.
    fn rocket_lane_clear(&mut self, obs: &Observation, t: &Thing) -> bool {
        if self.now.invulnerable {
            return true;
        }
        // From where she is and from where she'll be when it comes out: the launcher lets it go 8
        // tics after the trigger, and she moves in that time.
        let now = obs.pos();
        let then = (
            now.0 + self.velocity.0 * ROCKET_DELAY,
            now.1 + self.velocity.1 * ROCKET_DELAY,
        );
        let centre = self.z(obs) + AIM_HEIGHT;
        let mid = t.z + mon(t.name).height / 2.0;
        // The lane checked is:
        // - the way to it and the way she faces: it goes where she faces, and she fires within a
        //   couple of degrees of the target;
        // - only as far as its blast could come back to her: beyond that, something in the way is
        //   a miss and no harm;
        // - the way the game will send it: autoaim swings it to whatever is first on her way, or
        //   5.6 degrees off it, and down or up at it (into a ledge's lip firing down into a pit,
        //   over a railing it would fly over level);
        // - and further when she's running after it: she gains on its blast as it flies, at 20 a
        //   tic to her 16.
        let after = {
            let d = dist((t.x, t.y), now).max(1.0);
            let gain = (self.velocity.0 * (t.x - now.0) + self.velocity.1 * (t.y - now.1)) / d;
            1.0 - (gain / ROCKET_SPEED).clamp(0.0, 0.8)
        };
        [now, then].into_iter().all(|pos| {
            let d = dist((t.x, t.y), pos).max(1.0);
            let len = d.min(ROCKET_CLEAR / after + self.tune.aim.rocket_margin);
            let to = ((mid - centre) / d).clamp(-AUTOAIM, AUTOAIM);
            let (h, seen, middle) = self.autoaim(obs, pos, obs.angle);
            [heading(pos, (t.x, t.y)), obs.angle].into_iter().all(|h| {
                self.rocket_flies(
                    obs,
                    pos,
                    h,
                    len,
                    to,
                    (ROCKET_RADIUS, self.tune.aim.rocket_margin),
                )
            }) && [seen, middle].into_iter().all(|slope| {
                self.rocket_flies(
                    obs,
                    pos,
                    h,
                    len,
                    slope,
                    (ROCKET_RADIUS, self.tune.aim.rocket_margin),
                )
            })
        })
    }

    /// Where the game sends a rocket fired from `pos` facing `facing` (P_SpawnPlayerMissile's
    /// autoaim, P_AimLineAttack): the first monster on that way within 1024, else on the way 5.6
    /// degrees to one side, then the other: the rocket's way swung to it, climbing or dipping to
    /// it (to its middle: the game aims at what's seen of it, above a railing higher, so its
    /// middle is the nearer of the two to what's in between); none, straight on and level.
    /// Also the slope to its middle (the game aims at what's seen of it, but a near thing's best
    /// judged both ways: for a rocket by her, either way clear).
    pub(super) fn autoaim(
        &mut self,
        obs: &Observation,
        pos: Point,
        facing: f64,
    ) -> (f64, f64, f64) {
        let shootz = self.z(obs) + AIM_HEIGHT;
        self.refresh_tic_cache(obs);
        for off in [0.0, AUTOAIM_SPREAD, -AUTOAIM_SPREAD] {
            let h = facing + off;
            let (ux, uy) = (h.to_radians().cos(), h.to_radians().sin());
            let mut on: Vec<(f64, &Thing)> = obs
                .things
                .iter()
                .flatten()
                .filter(|m| monster(m.name).is_some() && m.health > 0)
                .filter_map(|m| {
                    let (dx, dy) = (m.x - pos.0, m.y - pos.1);
                    let along = dx * ux + dy * uy;
                    let side = (dx * uy - dy * ux).abs();
                    (along > 0.0 && along < AUTOAIM_RANGE && side < mon(m.name).radius)
                        .then_some((along, m))
                })
                .collect();
            on.sort_by(|a, b| a.0.total_cmp(&b.0));
            // The first it sees any of, aimed at the middle of what it sees (over a railing, the part
            // above it): the game's way, P_AimLineAttack.
            for (along, m) in on {
                let (lo, hi) = (m.z, m.z + mon(m.name).height);
                let seen: Vec<f64> = (0..)
                    .map(|k| lo + 4.0 * f64::from(k))
                    .take_while(|&z| z <= hi)
                    .filter(|&z| {
                        let eye = Body {
                            x: pos.0,
                            y: pos.1,
                            z: shootz - 3.0,
                            height: 4.0,
                        };
                        self.los.clear(
                            eye,
                            Body {
                                x: m.x,
                                y: m.y,
                                z: z - 0.5,
                                height: 1.0,
                            },
                            &self.heights_now,
                        )
                    })
                    .collect();
                if let (Some(&bottom), Some(&top)) = (seen.first(), seen.last()) {
                    let slope = |z: f64| ((z - shootz) / along.max(1.0)).clamp(-AUTOAIM, AUTOAIM);
                    return (h, slope((bottom + top) / 2.0), slope((lo + hi) / 2.0));
                }
            }
        }
        (facing, 0.0, 0.0)
    }

    /// Would a rocket fired from `pos` the way `h` (degrees) get `len` with nothing in its box's
    /// way, at its own height (its bottom at her feet + 32, its top + 40, climbing to `to_mid`
    /// if aimed at something there)? A step as high as its bottom stops it as a wall does, and
    /// the box reaches a corner its middle passes (its radius on an axis, 1.4 times that on the
    /// diagonal, and some more: a miss is better than one in her face).
    /// `shape`: the projectile's radius, and what's kept clear beyond it each side.
    pub(super) fn rocket_flies(
        &mut self,
        obs: &Observation,
        pos: Point,
        h: f64,
        len: f64,
        slope: f64,
        (radius, margin): (f64, f64),
    ) -> bool {
        let (ux, uy) = (h.to_radians().cos(), h.to_radians().sin());
        let half = radius * (ux.abs() + uy.abs()) + margin;
        let foot = self.z(obs);
        let (bottom, top) = (
            foot + ROCKET_BOTTOM - 0.5,
            foot + ROCKET_BOTTOM + ROCKET_HEIGHT + 0.5,
        );
        let rise = slope * len;
        self.refresh_tic_cache(obs);
        [0.0, 1.0, -1.0].into_iter().all(|k| {
            let from = (pos.0 - uy * half * k, pos.1 + ux * half * k);
            let to = (from.0 + ux * len, from.1 + uy * len);
            [bottom, top].into_iter().all(|z| {
                let me = Body {
                    x: from.0,
                    y: from.1,
                    z: z - 3.0,
                    height: 4.0,
                }; // (its eye, 0.75 up, at z)
                let at = Body {
                    x: to.0,
                    y: to.1,
                    z: z + rise - 0.5,
                    height: 1.0,
                };
                self.los.clear(me, at, &self.heights_now)
            })
        })
    }

    /// Would a shot of a projectile weapon (`radius`: the rocket's 11, plasma's 13) fired at t
    /// from `q`, facing it, go the way autoaim sends it and get to it, with nothing in its way
    /// at its height? This keeps plasma from being wasted on a ledge's lip below her or the
    /// floor in front of something up on a ledge, and, at one far off, on a corner or a post
    /// its side catches.
    ///
    /// Its whole width at one further than `aim.width_far` that isn't a boss: the game moves a
    /// missile as a box and it bursts on what the box touches. (Its middle only, at first, a
    /// side grazing a corner reckoned at a cell: but she holds the trigger, and every ball of
    /// the stream meets the same corner. MAP14, the maintainer watching: cells into the edges
    /// of windows and the posts of a grate.) Held for that, she steps to where it does get
    /// there (`plasma_spot`), as for a lip.
    ///
    /// Its middle only nearer than that, and at a boss: the whole width everywhere lost E4M8
    /// four exits of sixteen and E2M9 three (a spider and two barons fought close among
    /// pillars, where a ball that clips one is a ball, and a stream held is the fight).
    pub(super) fn projectile_reaches(
        &mut self,
        obs: &Observation,
        t: &Thing,
        q: Point,
        radius: f64,
    ) -> bool {
        let d = dist((t.x, t.y), q);
        let (h, seen, _) = self.autoaim(obs, q, heading(q, (t.x, t.y)));
        let wide = !mon(t.name).boss && d > self.tune.aim.width_far;
        let len = (d - mon(t.name).radius - radius).max(1.0);
        if !self.rocket_flies(obs, q, h, len, seen, (if wide { radius } else { 0.0 }, 0.0)) {
            return false;
        }
        // Nearer, its middle clear: but not through a slot narrower than itself, something
        // in the way of its box on both sides (bars, a grate, a slit). One side grazing a
        // pillar is a ball lost and the stream goes on as she and it move; a slot takes every
        // ball of it, near or far. (MAP14, the maintainer watching: thirteen cells into the
        // red bars at shotgunners 260 to 400 off behind them, gaps of 24 for a ball 26 wide.)
        wide || {
            let (left, right) = self.lane_sides(obs, q, h, len, seen, radius);
            left || right
        }
    }

    /// The two sides of a missile's box along its way (`rocket_flies`, each by itself): is
    /// the left clear, is the right?
    fn lane_sides(
        &mut self,
        obs: &Observation,
        pos: Point,
        h: f64,
        len: f64,
        slope: f64,
        radius: f64,
    ) -> (bool, bool) {
        let (ux, uy) = (h.to_radians().cos(), h.to_radians().sin());
        let half = radius * (ux.abs() + uy.abs());
        let foot = self.z(obs);
        let (bottom, top) = (
            foot + ROCKET_BOTTOM - 0.5,
            foot + ROCKET_BOTTOM + ROCKET_HEIGHT + 0.5,
        );
        let rise = slope * len;
        self.refresh_tic_cache(obs);
        let side = |k: f64| {
            let from = (pos.0 - uy * half * k, pos.1 + ux * half * k);
            let to = (from.0 + ux * len, from.1 + uy * len);
            [bottom, top].into_iter().all(|z| {
                let me = Body {
                    x: from.0,
                    y: from.1,
                    z: z - 3.0,
                    height: 4.0,
                };
                let at = Body {
                    x: to.0,
                    y: to.1,
                    z: z + rise - 0.5,
                    height: 1.0,
                };
                self.los.clear(me, at, &self.heights_now)
            })
        };
        (side(1.0), side(-1.0))
    }

    /// Follow the spot already chosen for this target while the step to it is safe. A fresh
    /// search tests spots 16 units apart from where she now stands. Repeating it every tic
    /// used to lose the spot one unit into the step and let the route walk her back.
    pub(super) fn plasma_step_way(&mut self, obs: &Observation, t: &Thing) -> Option<Point> {
        const AT_SPOT: f64 = 3.0;
        let pos = obs.pos();
        let kept = self.steer.plasma_to.filter(|&(id, q)| {
            let far = dist(pos, q);
            id == t.id && far > AT_SPOT && {
                let d = ((q.0 - pos.0) / far, (q.1 - pos.1) / far);
                self.safe(obs, d, far)
            }
        });
        let to = match kept {
            Some((_, q)) => q,
            None => {
                let q = self.plasma_spot(obs, t)?;
                self.steer.plasma_to = Some((t.id, q));
                q
            }
        };
        let far = dist(pos, to).max(1e-6);
        Some(((to.0 - pos.0) / far, (to.1 - pos.1) / far))
    }

    /// Look for a spot from which plasma clears the ledge or floor that caught it. Try up
    /// to 96 units straight ahead, then 30 and 60 degrees to either side, checking that
    /// each step is safe. Rockets have their own blast-distance constraints.
    pub(super) fn plasma_spot(&mut self, obs: &Observation, t: &Thing) -> Option<Point> {
        let pos = obs.pos();
        let to = heading(pos, (t.x, t.y));
        for off in [0.0, 30.0, -30.0, 60.0, -60.0] {
            let h = (to + off).to_radians();
            let d = (h.cos(), h.sin());
            for k in 1..=6 {
                let len = 16.0 * f64::from(k);
                if !self.safe(obs, d, len) {
                    break;
                }
                let q = (pos.0 + d.0 * len, pos.1 + d.1 * len);
                if self.projectile_reaches(obs, t, q, PLASMA_RADIUS) {
                    return Some(q);
                }
            }
        }
        None
    }

    /// A rocket is on its way out and the way she faces now goes into something near: the
    /// nearest heading to her facing with a clear lane far enough out that its blast won't
    /// reach her. The last resort once the trigger is pressed, since it can't be called back.
    pub(super) fn rocket_way_out(&mut self, obs: &Observation) -> Option<f64> {
        let pos = obs.pos();
        // Each way as autoaim will take it from there.
        let margin = self.tune.aim.rocket_margin;
        let goes = |c: &mut Self, facing: f64| {
            let (h, seen, middle) = c.autoaim(obs, pos, facing);
            [seen, middle].into_iter().all(|slope| {
                c.rocket_flies(obs, pos, h, ROCKET_CLEAR, slope, (ROCKET_RADIUS, margin))
            })
        };
        if goes(self, obs.angle) {
            return None;
        }
        (1..=18)
            .flat_map(|k| [f64::from(k) * 10.0, -f64::from(k) * 10.0])
            .map(|d| obs.angle + d)
            .find(|&h| goes(self, h))
    }

    pub(super) fn shot_clear_from(
        &mut self,
        obs: &Observation,
        from: Point,
        at: Point,
        z: f64,
        h: f64,
    ) -> bool {
        let gun = self.z(obs) + SHOT_HEIGHT;
        let d = dist(at, from).max(1.0);
        let (mut lo, mut hi) = (z.max(gun - AUTOAIM * d), (z + h).min(gun + AUTOAIM * d));
        // (further off than autoaim looks, the game doesn't tip the shot at it: it goes out level,
        // into a ledge or a step that hides the height the gun's at, whatever she sees over it)
        if hi <= lo || d > AUTOAIM_RANGE {
            if !(z < gun && gun < z + h) {
                return false;
            }
            (lo, hi) = (gun - 1.0, gun + 1.0); // (out level: it only hits what's level with it)
        }
        let me = Body {
            x: from.0,
            y: from.1,
            z: gun - 0.75 * PLAYER_HEIGHT,
            height: PLAYER_HEIGHT,
        }; // (the eye's at 0.75)
        self.refresh_tic_cache(obs);
        self.los.clear(
            me,
            Body {
                x: at.0,
                y: at.1,
                z: lo,
                height: hi - lo,
            },
            &self.heights_now,
        )
    }

    /// Where to step for a shot at t she can see but can't hit: back from it when it's above
    /// her, towards it when it's below; None if neither way is safe.
    pub(super) fn shot_way(&mut self, obs: &Observation, t: &Thing) -> Option<Point> {
        // First, a step she can see would do it: the nearest spot round her that the shot is clear
        // from. A corner or a wall's end in the way isn't a lip to back off from.
        const STEPS: [f64; 3] = [24.0, 48.0, 96.0];
        let pos = obs.pos();
        let h = mon(t.name).height;
        for len in STEPS {
            let mut found: Option<(f64, Point)> = None;
            for i in 0..8 {
                let a = f64::from(i) * std::f64::consts::FRAC_PI_4;
                let d = (a.cos(), a.sin());
                let spot = (pos.0 + d.0 * len, pos.1 + d.1 * len);
                if !self.safe(obs, d, len) || !self.shot_clear_from(obs, spot, (t.x, t.y), t.z, h) {
                    continue;
                }
                // Of those as near, the one that keeps most off it.
                let off = dist(spot, (t.x, t.y));
                if found.is_none_or(|(o, _)| off > o) {
                    found = Some((off, d));
                }
            }
            if let Some((_, d)) = found {
                return Some(d);
            }
        }
        let away = self.away_from(obs, (t.x, t.y));
        if t.z <= self.z(obs)
            && let Some(a) = away
        {
            let toward = (-a.0, -a.1);
            return self.safe(obs, toward, 64.0).then_some(toward);
        }
        away
    }

    /// A barrel she can see right by a monster, well clear of her, with every barrel it sets
    /// off in turn clear of her too: shoot that.
    pub(super) fn barrel_shot(&mut self, obs: &Observation) -> Option<Point> {
        let barrels: Vec<Point> = obs
            .barrels
            .iter()
            .flatten()
            .copied()
            .filter(|&b| {
                dist(b, obs.pos()) > self.tune.barrels.keep_clear + 64.0
                    && self.visible.iter().any(|t| {
                        dist(b, (t.x, t.y)) < self.tune.barrels.by_monster + mon(t.name).radius
                    })
                    && Self::chain_clear(obs, b)
            })
            .collect();
        let pos = obs.pos();
        if barrels.is_empty() {
            return None;
        }
        self.refresh_tic_cache(obs);
        let me = Body {
            x: obs.x,
            y: obs.y,
            z: self.z(obs),
            height: PLAYER_HEIGHT,
        };
        barrels
            .into_iter()
            .filter(|&b| {
                self.los.clear(
                    me,
                    Body {
                        x: b.0,
                        y: b.1,
                        z: self.floor_at(obs, b),
                        height: 32.0,
                    },
                    &self.heights_now,
                )
            })
            .reduce(|a, b| if dist(b, pos) < dist(a, pos) { b } else { a })
    }

    /// A barrel going off (hit, it blows 15 tics later) whose blast, or its chain's, reaches
    /// her. Of the chain's barrels whose blasts reach her, the one that goes off first (fewest
    /// blasts from one going off: the chain burns a barrel a blast at a time), and the nearest
    /// of those: that is the one to get away from, not the nearest barrel of all.
    pub(super) fn lit_barrel_by(obs: &Observation) -> Option<Point> {
        let pos = obs.pos();
        let barrels: Vec<Point> = obs.barrels.iter().flatten().copied().collect();
        let mut chain: Vec<(Point, u32)> = obs.barrels_lit.iter().map(|&l| (l, 0)).collect();
        let mut i = 0;
        while i < chain.len() {
            let (c, hops) = chain[i];
            for &x in &barrels {
                if blast_gap(c, x) < BARREL_CHAIN && !chain.iter().any(|&(y, _)| dist(x, y) < 1.0) {
                    chain.push((x, hops + 1));
                }
            }
            i += 1;
        }
        chain
            .into_iter()
            .filter(|&(b, _)| blast_gap(pos, b) < BARREL_SAFE)
            .min_by(|a, b| {
                a.1.cmp(&b.1)
                    .then(blast_gap(a.0, pos).total_cmp(&blast_gap(b.0, pos)))
            })
            .map(|(b, _)| b)
    }

    /// How many barrels are in the chain she's in the blasts of: those whose blast reaches her
    /// and every one they'd set off in turn (0: none reaches her).
    pub fn barrel_field(obs: &Observation) -> usize {
        let pos = obs.pos();
        let barrels: Vec<Point> = obs.barrels.iter().flatten().copied().collect();
        let mut chain: Vec<Point> = barrels
            .iter()
            .copied()
            .filter(|&b| blast_gap(pos, b) < BARREL_SAFE)
            .collect();
        let mut i = 0;
        while i < chain.len() {
            let c = chain[i];
            for &x in &barrels {
                if blast_gap(c, x) < BARREL_CHAIN && !chain.iter().any(|&y| dist(x, y) < 1.0) {
                    chain.push(x);
                }
            }
            i += 1;
        }
        chain.len()
    }

    /// Would every barrel a blast at `b` sets off, in turn (each within a blast of the one
    /// before), go off clear of her? Her distance from the one shot isn't enough. Walls aren't
    /// counted: rather a shot missed than a blast through a gap.
    pub(super) fn chain_clear(obs: &Observation, b: Point) -> bool {
        let pos = obs.pos();
        let barrels: Vec<Point> = obs.barrels.iter().flatten().copied().collect();
        let mut chain = vec![b];
        let mut i = 0;
        while i < chain.len() {
            let c = chain[i];
            if blast_gap(pos, c) < BARREL_SAFE {
                return false;
            }
            for &x in &barrels {
                if blast_gap(c, x) < BARREL_CHAIN && !chain.iter().any(|&y| dist(x, y) < 1.0) {
                    chain.push(x);
                }
            }
            i += 1;
        }
        true
    }

    /// A barrel on the line of a shot at t (up to t, within the gun's spread) whose chain would
    /// go off by her: a bullet takes the first thing on its line.
    fn barrel_in_line(obs: &Observation, w: &crate::bestiary::Weapon, t: &Thing) -> bool {
        let pos = obs.pos();
        let d = dist((t.x, t.y), pos);
        // A bullet: anywhere in the spread at that distance. A missile: what its box touches.
        let width = |along: f64| {
            if w.hitscan {
                BARREL_RADIUS + along * w.spread.max(1.0).to_radians().tan()
            } else {
                BARREL_RADIUS + MISSILE_RADIUS
            }
        };
        obs.barrels.iter().flatten().copied().any(|b| {
            let along = dist(b, pos);
            along < d
                && segment_point_distance(pos, (t.x, t.y), b) < width(along)
                && !Self::chain_clear(obs, b)
        })
    }

    pub(crate) fn floor_at(&self, obs: &Observation, p: Point) -> f64 {
        self.nav
            .poly_at(p)
            .and_then(|q| obs.height(self.nav.sector_of_poly(q)))
            .map_or(0.0, |h| h.floor)
    }

    /// The way to go to get clear of the barrels by her: the way she's going already if still
    /// safe and clearing them, else a new one; None once clear (or she can't get so).
    pub(super) fn away_from_barrels(&mut self, obs: &Observation, nearest: Point) -> Option<Point> {
        let pos = obs.pos();
        if obs.tic < self.off_barrels.rest_until {
            return None;
        }
        // The time allowed is a bout's: the stepping away and the coming back between. (Counted
        // afresh each time she got clear, a route that goes by the barrel had her to and fro for
        // good: clear in half a second, brought back by the route, away again, the rest never
        // come to. E1M7's ring corridor, three imps in sight far off, an hour.)
        if obs.tic - self.off_barrels.last > self.tune.barrels.clear_rest {
            self.off_barrels.since = obs.tic;
        } else if obs.tic - self.off_barrels.since > self.tune.barrels.clear_tics {
            self.off_barrels.way = None;
            self.off_barrels.rest_until = obs.tic + self.tune.barrels.clear_rest;
            return None;
        }
        if dist(nearest, pos)
            >= self.tune.barrels.keep_clear
                + if self.off_barrels.way.is_some() {
                    64.0
                } else {
                    0.0
                }
        {
            self.off_barrels.way = None;
            return None;
        }
        if let Some(way) = self.off_barrels.way
            && self.safe(obs, way, 48.0)
            && self.clear_of_barrels(obs, way)
        {
            self.off_barrels.last = obs.tic;
            return Some(way);
        }
        let way = self.away_from(obs, nearest);
        self.off_barrels.way = way.filter(|&w| self.clear_of_barrels(obs, w));
        if self.off_barrels.way.is_some() {
            self.off_barrels.last = obs.tic;
        }
        self.off_barrels.way
    }

    /// Does going that way (a second's run) leave her further from every barrel near her, and
    /// near no other there? Away from one row can be into the next.
    fn clear_of_barrels(&self, obs: &Observation, d: Point) -> bool {
        let pos = obs.pos();
        let ahead = (pos.0 + d.0 * 96.0, pos.1 + d.1 * 96.0);
        obs.barrels
            .iter()
            .flatten()
            .filter(|&&b| {
                dist(b, pos) < self.tune.barrels.keep_clear
                    || dist(b, ahead) < self.tune.barrels.keep_clear
            })
            .all(|&b| dist(b, ahead) > dist(b, pos))
    }

    /// How far off a rocket's burst must be from her: its blast and a margin.
    pub(super) fn rocket_clear() -> f64 {
        crate::bestiary::weapon(5).splash + 48.0
    }

    /// Is a rocket at t sure not to blow up by her?
    pub(super) fn rocket_safe(&self, obs: &Observation, t: &Thing) -> bool {
        if self.now.invulnerable {
            return true; // (her own blast can't hurt her either)
        }
        let pos = obs.pos();
        let clear = Self::rocket_clear();
        if dist((t.x, t.y), pos) < clear + mon(t.name).radius {
            return false;
        }
        // Where they'll be when it gets there: something closing in meets it nearer her.
        let me_then = (
            pos.0 + self.velocity.0 * ROCKET_DELAY,
            pos.1 + self.velocity.1 * ROCKET_DELAY,
        );
        for o in self.visible.iter() {
            let tof = ROCKET_DELAY + dist((o.x, o.y), pos) / 20.0;
            let then = (o.x + o.vx * tof, o.y + o.vy * tof);
            if dist(then, me_then) < clear + mon(o.name).radius
                && dist(then, me_then) < dist((o.x, o.y), pos)
            {
                return false;
            }
        }
        if t.name == "PainElemental" && dist((t.x, t.y), pos) < self.tune.aim.pain_near {
            return false; // (the souls it spits out come between: E... dead at 90 health, one 28 off)
        }
        // Each with how far it could come into the way while the rocket is near her: none for what's
        // in sight, its blast's reach for a claw she has lost sight of.
        let mut others: Vec<(f64, f64, f64, f64)> = self
            .visible
            .iter()
            .filter(|o| o.id != t.id)
            .map(|o| (o.x, o.y, mon(o.name).radius, 0.0))
            .collect();
        // And anything close in front that she'd see, seen yet or not (a lost soul just spat out).
        others.extend(
            obs.things
                .iter()
                .flatten()
                .filter(|o| {
                    o.id != t.id && monster(o.name).is_some() && dist((o.x, o.y), pos) < clear * 2.0
                })
                .map(|o| (o.x, o.y, mon(o.name).radius, 0.0)),
        );
        others.extend(obs.barrels.iter().flatten().map(|b| (b.0, b.1, 10.0, 0.0)));
        // Something can come round a corner into the way.
        others.extend(
            self.remaining()
                .iter()
                .filter(|m| {
                    m.id != t.id
                        && obs.tic - m.tic < self.tune.aim.rocket_wary
                        && matches!(mon(m.name).attack, Attack::Melee | Attack::Charge)
                })
                .map(|m| (m.x, m.y, mon(m.name).radius, 128.0)),
        );
        // The leeway is only for coming into the way: a rocket bursts on it only there, and one
        // behind her can't get in front of it.
        for (x, y, r, pad) in others {
            if dist((x, y), pos) < clear + r {
                return false;
            }
            // In the way only where a burst on it reaches her: one in the lane further off takes the
            // rocket itself, which is what it's for.
            let near_her = dist((x, y), pos) < clear + r + pad;
            if near_her
                && segment_point_distance(pos, (t.x, t.y), (x, y)) < r + pad + 12.0
                && dist((x, y), pos) < dist((t.x, t.y), pos) + pad
            {
                return false;
            }
        }
        true
    }

    /// This tic's turn (positive is clockwise) towards `aim`.
    pub(super) fn turn(&mut self, obs: &Observation, aim: Option<f64>) -> f64 {
        let Some(aim) = aim else {
            self.rate = 0.0;
            return 0.0;
        };
        let err = norm(aim - obs.angle);
        let want = self
            .tune
            .aim
            .aim_turn
            .min((2.0 * self.tune.aim.turn_accel * err.abs()).sqrt())
            .min(err.abs())
            .copysign(err);
        self.rate = (self.rate - self.tune.aim.turn_accel)
            .max((self.rate + self.tune.aim.turn_accel).min(want));
        if err.abs() < 1.0 {
            self.rate = err;
        }
        -self.rate
    }
}
