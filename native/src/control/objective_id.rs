// free signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! Names shared by directed orders, reports and the SDK. Resolve player-given aliases before
//! interpreting a reference. Retry keys, teammate claims and IDs used on the wire are distinct.

use std::fmt;

use crate::domain::Thing;
use crate::geom::Point;
use crate::knowledge::explorer::{Kind, Objective};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum WireId<'a> {
    Thing(&'a str, i32),
    Line(&'a str, u64),
    Position(&'a str, Point),
    Monster(i32),
    Area(usize),
}

/// Some commands classify the prefix even when the rest of the reference is stale or invalid.
pub(crate) fn family(id: &str) -> Option<&str> {
    id.split_once('-').map(|(prefix, _)| prefix)
}

pub(crate) fn is_exit(id: &str) -> bool {
    family(id) == Some("exit")
}

impl<'a> WireId<'a> {
    pub(crate) fn parse(id: &'a str) -> Option<Self> {
        // Thing and line lookups historically also accept unknown prefixes. Preserve the
        // whole prefix so a caller requiring specifically an item, key or switch can check it.
        if let Some((kind, n)) = id.split_once("-t")
            && let Ok(n) = n.parse()
        {
            return Some(Self::Thing(kind, n));
        }
        if let Some((kind, n)) = id.split_once("-l")
            && let Ok(n) = n.parse()
        {
            return Some(Self::Line(kind, n));
        }
        let (kind, subject) = id.split_once('-')?;
        match kind {
            "monster" => Some(Self::Monster(subject.parse().ok()?)),
            "area" => Some(Self::Area(subject.parse().ok()?)),
            _ => {
                let (x, y) = subject.split_once('x')?;
                Some(Self::Position(kind, (x.parse().ok()?, y.parse().ok()?)))
            }
        }
    }

    pub(crate) fn thing(self) -> Option<i32> {
        match self {
            Self::Thing(_, id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn switch_line(self) -> Option<usize> {
        match self {
            Self::Line("switch", n) => usize::try_from(n).ok(),
            _ => None,
        }
    }

    pub(crate) fn linedef(self) -> Option<usize> {
        match self {
            Self::Line(_, n) => usize::try_from(n).ok(),
            _ => None,
        }
    }
}

impl WireId<'static> {
    pub(crate) fn pickup(t: &Thing) -> Self {
        Self::Thing(if t.category == "Key" { "key" } else { "item" }, t.id)
    }

    fn objective(o: &Objective) -> Self {
        let kind = match o.kind {
            Kind::Exit => "exit",
            Kind::Key => "key",
            Kind::Switch => "switch",
            Kind::Door => "door",
            Kind::Item => "item",
            Kind::Teleporter => "teleporter",
            _ => "spot",
        };
        if let Some(id) = o.thing {
            Self::Thing(kind, id)
        } else if let Some(line) = o.trigger.as_ref().and_then(|t| u64::try_from(t.line).ok()) {
            Self::Line(kind, line)
        } else if let Some(wall) = o.wall {
            Self::Line(kind, wall as u64)
        } else {
            Self::Position(kind, o.goal)
        }
    }
}

impl fmt::Display for WireId<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Thing(kind, id) => write!(f, "{kind}-t{id}"),
            Self::Line(kind, line) => write!(f, "{kind}-l{line}"),
            Self::Position(kind, (x, y)) => write!(f, "{kind}-{x:.0}x{y:.0}"),
            Self::Monster(id) => write!(f, "monster-{id}"),
            Self::Area(sector) => write!(f, "area-{sector}"),
        }
    }
}

pub(crate) fn id_of(o: &Objective) -> String {
    WireId::objective(o).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::directed::Director;
    use crate::test_support::{observed_room, Wall};

    #[test]
    fn wire_ids_retain_kind_subject_priority_and_rounding() {
        let (nav, _) = observed_room([Wall::PLAIN, Wall::PLAIN, Wall::EXIT_SWITCH, Wall::PLAIN]);
        for (kind, prefix) in [
            (Kind::Exit, "exit"),
            (Kind::Key, "key"),
            (Kind::Door, "door"),
            (Kind::Item, "item"),
            (Kind::Switch, "switch"),
            (Kind::Teleporter, "teleporter"),
            (Kind::Visit, "spot"),
            (Kind::Wall, "spot"),
        ] {
            let mut o = Objective::new(kind, (2.5, -0.4), "objective");
            assert_eq!(id_of(&o), format!("{prefix}-2x-0"));
            o.wall = Some(37);
            o.trigger = Some(nav.triggers.iter().find(|t| t.line == 2).unwrap().clone());
            o.trigger.as_mut().unwrap().line = -1;
            assert_eq!(id_of(&o), format!("{prefix}-l37"));
            o.trigger.as_mut().unwrap().line = 2;
            assert_eq!(id_of(&o), format!("{prefix}-l2"));
            o.thing = Some(9);
            assert_eq!(id_of(&o), format!("{prefix}-t9"));
            let mut risky = o.clone();
            risky.risky = true;
            assert_eq!(id_of(&o), id_of(&risky));
            assert_ne!(o.ident(), risky.ident());
        }
    }

    #[test]
    fn nearby_goals_can_share_a_wire_id_and_distinct_walls_have_their_own() {
        let mut a = Objective::new(Kind::Wall, (31.8, -8.1), "first");
        let mut b = Objective::new(Kind::Wall, (32.1, -7.8), "second");
        assert_eq!(id_of(&a), "spot-32x-8");
        assert_eq!(id_of(&a), id_of(&b));
        a.wall = Some(17);
        b.wall = Some(18);
        assert_eq!(id_of(&a), "spot-l17");
        assert_eq!(id_of(&b), "spot-l18");
    }

    #[test]
    fn references_preserve_per_command_lookup_rules_and_aliases() {
        for id in ["monster--7", "area-0", "key-t23", "switch-l2", "spot--8x-0"] {
            assert_eq!(WireId::parse(id).unwrap().to_string(), id);
        }
        let unknown = WireId::parse("other-kind-t+003").unwrap();
        assert_eq!(unknown.thing(), Some(3));
        assert!(!matches!(unknown, WireId::Thing("key" | "item", _)));
        let wall = WireId::parse("door-l31").unwrap();
        assert_eq!(wall.linedef(), Some(31));
        assert_eq!(wall.switch_line(), None);
        assert_eq!(WireId::parse("switch-l31").unwrap().switch_line(), Some(31));
        assert!(WireId::parse("exit-stale").is_none());
        let mut director = Director::new();
        director.name("exit-stale", "Way Out").unwrap();
        assert!(director.is_exit_ref(" wAy OuT "));
        assert!(!director.is_exit_ref("exit"));
    }
}
