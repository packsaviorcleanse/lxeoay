// 📡 free trading signals — daily picks: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! What the fight decided, as a type: the tree's node (or what stands in for one with nothing in
//! sight). The label a decision logs is for reading; what the rest of her does about a decision
//! goes by its `Move`.

/// The fight's decision this tic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    // --- survive
    /// out of an arch-vile's sight
    OutOfVileSight,
    /// to where a hitscan heavy can't see her, before it fires
    Ducking,
    /// there: waiting out its fire
    Ducked,
    /// a missile on its way: out of its way
    Dodging,
    /// a homing missile going round her: to a corner it'll fly into
    ShakingOff,
    /// still for the BFG's spray
    BfgHold,
    /// out from under a crusher
    OffCrusher,
    /// away from a barrel going off
    OffLitBarrel,
    /// away from a barrel a shot could set off
    OffBarrel,
    /// in a field of barrels with something shooting: on through it by the route
    ThroughBarrels,
    // --- the fight
    /// closing in to fight up close
    MeleeClosing,
    /// at it, up close
    MeleeAt,
    /// back from what claws
    BackingOff,
    /// no shot fired: it'd wake a pack
    Sneaking,
    /// on to an errand (health, a gun, ammo), shooting on the way
    ToErrand,
    /// nothing to shoot with: on along the route
    Unarmed,
    /// closing in on a target out of the gun's reach
    ClosingOutOfReach,
    /// out of reach: on along the route
    OutOfReach,
    /// a step to where a shot gets to it
    SteppingForShot,
    /// two bosses about, one with a gun: to where the other stands between her and it
    SettingOn,
    /// the two at each other: left to it, on along the route with the trigger let go
    LeavingToIt,
    /// outmatched: keeping her distance
    KeepingClear,
    /// outmatched by a hitscanner: out of its sight
    HidingFromOutmatcher,
    /// outmatched: on along the route, shooting on the way
    GettingPast,
    /// what outmatches her under a crusher at work on it: out of its sight, held there till
    /// it's dead
    WaitingOutCrusher,
    /// too near for the gun, or for them to miss
    KeepingOff,
    /// the route waits: standing and fighting
    Standing,
    /// standing's closing in to the gun's window
    ClosingIn,
    /// the route goes on, shooting as she goes
    ShootingOnTheWay,
    // --- nothing in sight, or after the tree
    /// what she was fighting just out of sight: fought where it was
    LostSight,
    /// a rocket about to leave: facing held the way it was judged safe
    RocketHeld,
    /// a rocket about to leave into something near: turned off it
    RocketTurnedOff,
    /// turning to look at what she heard, was hit from, or bumped into
    Looking,
}

impl Move {
    pub const ALL: [Move; 33] = [
        Move::OutOfVileSight,
        Move::Ducking,
        Move::Ducked,
        Move::Dodging,
        Move::ShakingOff,
        Move::BfgHold,
        Move::OffCrusher,
        Move::OffLitBarrel,
        Move::OffBarrel,
        Move::ThroughBarrels,
        Move::MeleeClosing,
        Move::MeleeAt,
        Move::BackingOff,
        Move::Sneaking,
        Move::ToErrand,
        Move::Unarmed,
        Move::ClosingOutOfReach,
        Move::OutOfReach,
        Move::SteppingForShot,
        Move::SettingOn,
        Move::LeavingToIt,
        Move::KeepingClear,
        Move::HidingFromOutmatcher,
        Move::GettingPast,
        Move::WaitingOutCrusher,
        Move::KeepingOff,
        Move::Standing,
        Move::ClosingIn,
        Move::ShootingOnTheWay,
        Move::LostSight,
        Move::RocketHeld,
        Move::RocketTurnedOff,
        Move::Looking,
    ];

    /// The move of that name (as `{:?}` gives it).
    pub fn named(name: &str) -> Option<Move> {
        Move::ALL.into_iter().find(|m| format!("{m:?}") == name)
    }

    /// The route keeps her legs through it (unless a missile's coming or an arch-vile's fire).
    pub fn route_goes_on(self) -> bool {
        matches!(
            self,
            Move::ShootingOnTheWay
                | Move::ToErrand
                | Move::GettingPast
                | Move::LeavingToIt
                | Move::ThroughBarrels
                | Move::OutOfVileSight
                | Move::OutOfReach
                | Move::Unarmed
                | Move::Sneaking
                | Move::RocketHeld
                | Move::Looking
        )
    }

    /// The route has her eyes as well as her legs: she faces the way she runs and aims at nothing.
    /// (The route's legs slow to a sixth of her pace when she's turned to aim behind her:
    /// `Motion::go`.)
    pub fn route_faces(self) -> bool {
        matches!(self, Move::ThroughBarrels)
    }

    /// Out of the way of something: where it takes her isn't second-guessed at a ledge's edge.
    pub fn escaping(self) -> bool {
        matches!(
            self,
            Move::Dodging
                | Move::Ducking
                | Move::Ducked
                | Move::OutOfVileSight
                | Move::OffCrusher
                | Move::OffLitBarrel
                | Move::OffBarrel
        )
    }
}

/// Why the trigger's held with a target in the sights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldFire {
    Ordered,
    Baiting,
    Teammate,
    OutOfReach,
    RocketNotSafe,
    PlasmaBlocked,
    /// her rounds have gone at it and it's none the worse
    NoEffect,
    LeftToBoss,
    NoShot,
    BarrelInLine,
    BossDying,
}

impl HeldFire {
    /// Held for as long as things stay as they are (what's in the way, where it stands): worth
    /// telling whoever directs her, who can do something about it. The others are a moment's
    /// (a rocket not safe just now, a barrel in the line, a boss mid-death).
    pub fn lasting(self) -> bool {
        matches!(
            self,
            HeldFire::OutOfReach
                | HeldFire::PlasmaBlocked
                | HeldFire::NoEffect
                | HeldFire::NoShot
                | HeldFire::LeftToBoss
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            HeldFire::Ordered => "holding fire against enemies as ordered",
            HeldFire::Baiting => "trying to draw them into a fight",
            HeldFire::Teammate => "a teammate is in the line of fire",
            HeldFire::OutOfReach => "out of reach",
            HeldFire::RocketNotSafe => "rocket not safe",
            HeldFire::PlasmaBlocked => "plasma wouldn't get there",
            HeldFire::NoEffect => "her shots aren't getting there",
            HeldFire::LeftToBoss => "left to the boss",
            HeldFire::NoShot => "no shot (too steep, or something in the way)",
            HeldFire::BarrelInLine => "a barrel in the line of fire, its chain by her",
            HeldFire::BossDying => "another of its kind still dying: its death comes after",
        }
    }
}
