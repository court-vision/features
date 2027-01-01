//! A sport's lineup slots: ESPN's ids for them, which every board is laid out, checked and sent in,
//! and how many days one lineup stands for.
//!
//! ESPN numbers each sport's slots on its own. 12 is the bench in basketball and a cornerback in
//! football, where the bench is 20. So code that reads a slot id asks the board's sport what it is,
//! and no id is written out anywhere.
//!
//! The table is data, and Python's: cv-core names each sport's slots once for every service, and
//! `sports.json` is its word for them. After a change there, write the file again:
//!
//! ```text
//! python -m cv_core.sports > sport/sports.json
//! ```

use std::sync::OnceLock;

use serde::Deserialize;

use crate::{Sport, KINDS};

impl Sport {
    /// Its lineup slots.
    pub fn slots(self) -> &'static Slots {
        &self.table().slots
    }

    /// The starting slot any player can fill: basketball's UT. Football has none: no kicker plays FLEX.
    /// Nor has baseball: no pitcher plays UTIL.
    pub fn anyones_slot(self) -> Option<i64> {
        match self {
            Sport::Nba => Some(self.slots().flex()),
            Sport::Nfl | Sport::Mlb => None,
        }
    }

    /// How many days one lineup covers, which is ESPN's scoring period: one in basketball, a week in
    /// football.
    pub fn days_per_period(self) -> i64 {
        match self.table().lineup_period {
            LineupPeriod::Day => 1,
            LineupPeriod::Week => 7,
        }
    }

    /// The lineup a league is taken to have when nobody has read its own: each slot's id and how many
    /// of it. Basketball's is ten spots anyone can fill, with nothing said of the bench. Football's and
    /// baseball's are ESPN's usual ones.
    pub fn usual_lineup(self) -> Vec<(i64, i64)> {
        let usual: &[(&str, i64)] = match self {
            Sport::Nba => &[("UT", 10)],
            Sport::Nfl => &[
                ("QB", 1),
                ("RB", 2),
                ("WR", 2),
                ("TE", 1),
                ("FLEX", 1),
                ("D/ST", 1),
                ("K", 1),
                ("BE", 7),
                ("IR", 1),
            ],
            Sport::Mlb => &[
                ("C", 1),
                ("1B", 1),
                ("2B", 1),
                ("3B", 1),
                ("SS", 1),
                ("OF", 3),
                ("UTIL", 1),
                ("P", 7),
                ("BE", 3),
                ("IR", 3),
            ],
        };
        let slots = self.slots();
        let id = |name| slots.by_id.iter().flatten().find(|s| s.name == name);
        usual
            .iter()
            .filter_map(|&(name, count)| Some((id(name)?.id, count)))
            .collect()
    }

    /// The groups a lineup's points are told apart by. Basketball's are its guards, forwards and
    /// centers; in any other sport each position is one of its own.
    pub fn position_groups(self) -> Vec<Group> {
        let group = |name, positions| Group { name, positions };
        match self {
            Sport::Nba => vec![
                group(Some("guards"), vec!["PG", "SG"]),
                group(Some("forwards"), vec!["SF", "PF"]),
                group(Some("centers"), vec!["C"]),
            ],
            Sport::Nfl | Sport::Mlb => {
                let own = self.slots().positions().iter();
                own.map(|p| group(None, vec![p.as_str()])).collect()
            }
        }
    }

    /// Whether one of its stats is a rate; None for one it doesn't have.
    pub fn is_rate(self, stat: &str) -> Option<bool> {
        let own = self.table().stats.iter().find(|s| s.key == stat);
        own.map(|s| s.is_rate)
    }

    /// Its stats that are rates.
    pub fn rates(self) -> impl Iterator<Item = &'static str> {
        let stats = self.table().stats.iter();
        stats.filter(|s| s.is_rate).map(|s| s.key.as_str())
    }

    fn table(self) -> &'static Table {
        static TABLES: OnceLock<Tables> = OnceLock::new();
        let read = || serde_json::from_str(include_str!("../sports.json"));
        let tables = TABLES.get_or_init(|| read().expect("sports.json is as cv-core writes it"));
        match self {
            Sport::Nba => &tables.nba,
            Sport::Nfl => &tables.nfl,
            Sport::Mlb => &tables.mlb,
        }
    }
}

/// `sports.json`: a field for each sport there is, so one the file lacks can't go unseen.
#[derive(Deserialize)]
struct Tables {
    nba: Table,
    nfl: Table,
    mlb: Table,
}

/// What `sports.json` says of a sport, the parts read here.
#[derive(Deserialize)]
struct Table {
    lineup_period: LineupPeriod,
    stats: Vec<Stat>,
    #[serde(flatten)]
    slots: Slots,
}

#[derive(Deserialize)]
struct Stat {
    key: String,
    is_rate: bool,
}

/// How long one lineup stands.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum LineupPeriod {
    Day,
    Week,
}

/// A sport's lineup slots, by ESPN's ids.
#[derive(Debug, Deserialize)]
#[serde(try_from = "Listed")]
pub struct Slots {
    /// The slots a lineup is made of, each at its id.
    by_id: Vec<Option<Slot>>,
    order: Vec<i64>,
    bench: i64,
    ir: i64,
    flex: i64,
    positions: Vec<String>,
    player_kinds: Vec<String>,
}

impl Slots {
    /// A slot that scores.
    pub fn is_active(&self, id: i64) -> bool {
        self.get(id).is_some_and(|s| s.kind == Kind::Start)
    }

    /// A slot a player can be moved in or out of. The rest are ESPN's own, and no lineup shows them.
    pub fn touches(&self, id: i64) -> bool {
        self.get(id).is_some()
    }

    pub fn bench(&self) -> i64 {
        self.bench
    }

    pub fn ir(&self) -> i64 {
        self.ir
    }

    /// The starting slot that takes the most players: basketball's UT, football's FLEX.
    pub fn flex(&self) -> i64 {
        self.flex
    }

    /// What a slot is called: "PG", "BE". One of ESPN's own is "Slot 14".
    pub fn name(&self, id: i64) -> String {
        self.get(id)
            .map_or_else(|| format!("Slot {id}"), |s| s.name.clone())
    }

    /// Every slot of a lineup in the order it is drawn: the starting ones, each before the wider ones
    /// that take the same players, then the bench, then IR.
    pub fn order(&self) -> &[i64] {
        &self.order
    }

    /// The starting slot of a name.
    pub fn starting(&self, name: &str) -> Option<i64> {
        let named = |s: &&Slot| s.kind == Kind::Start && s.name == name;
        self.by_id.iter().flatten().find(named).map(|s| s.id)
    }

    /// Whether the sport has more than one kind of player, so that what one is worth depends on whose
    /// slot he is in: baseball's hitters and pitchers.
    pub fn split(&self) -> bool {
        self.player_kinds.len() > 1
    }

    /// How many kinds of player the sport has.
    pub fn kinds(&self) -> usize {
        self.player_kinds.len().max(1)
    }

    /// The kind of player who scores in a starting slot, by its place in `Source::pools`: 1 for baseball's
    /// P, 0 for its UTIL and for every slot of a sport with one kind.
    pub fn player_kind(&self, id: i64) -> usize {
        let whose = self.get(id).and_then(|s| s.player.as_ref());
        self.player_kinds
            .iter()
            .position(|k| Some(k) == whose)
            .unwrap_or(0)
    }

    /// The kind to take a player for by his slots alone: that of the one a lineup draws first. So a catcher
    /// who once pitched is a hitter.
    pub fn usual_kind(&self, his: impl IntoIterator<Item = i64>) -> usize {
        let place = |id: &i64| self.order.iter().position(|o| o == id);
        let first = his
            .into_iter()
            .filter(|&id| self.is_active(id))
            .min_by_key(place);
        first.map_or(0, |id| self.player_kind(id))
    }

    /// The positions a player is listed at, in the order they are named: "PG" to "C".
    pub fn positions(&self) -> &[String] {
        &self.positions
    }

    pub fn is_position(&self, name: &str) -> bool {
        self.positions.iter().any(|p| p == name)
    }

    fn get(&self, id: i64) -> Option<&Slot> {
        self.by_id.get(usize::try_from(id).ok()?)?.as_ref()
    }
}

/// Positions whose points are added up together.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// What it is called ("guards"); None for a position on its own.
    pub name: Option<&'static str>,
    pub positions: Vec<&'static str>,
}

/// What a slot is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Start,
    Bench,
    Ir,
    /// ESPN's own, which nobody is moved in or out of.
    Other,
}

#[derive(Debug, Deserialize)]
struct Slot {
    id: i64,
    name: String,
    kind: Kind,
    /// Whose slot it is, where the sport has more than one kind of player.
    #[serde(default)]
    player: Option<String>,
}

/// A sport's slots and positions as `sports.json` lists them.
#[derive(Deserialize)]
struct Listed {
    flex_slot: String,
    slots: Vec<Slot>,
    positions: Vec<String>,
    player_kinds: Vec<String>,
}

impl TryFrom<Listed> for Slots {
    type Error = String;

    fn try_from(table: Listed) -> Result<Slots, String> {
        let of = |kind: Kind| table.slots.iter().filter(move |s| s.kind == kind);
        let one = |kind: Kind| {
            let id = of(kind).map(|s| s.id).next();
            id.ok_or_else(|| format!("no {kind:?} slot"))
        };
        let flex = of(Kind::Start).find(|s| s.name == table.flex_slot);
        let flex = flex.ok_or_else(|| format!("no starting slot {}", table.flex_slot))?;
        let mut slots = Slots {
            by_id: Vec::new(),
            order: [Kind::Start, Kind::Bench, Kind::Ir]
                .into_iter()
                .flat_map(of)
                .map(|s| s.id)
                .collect(),
            bench: one(Kind::Bench)?,
            ir: one(Kind::Ir)?,
            flex: flex.id,
            positions: table.positions,
            player_kinds: table.player_kinds,
        };
        if slots.player_kinds.len() > KINDS {
            return Err(format!("more than {KINDS} kinds of player"));
        }
        for slot in table.slots.into_iter().filter(|s| s.kind != Kind::Other) {
            let at = usize::try_from(slot.id).map_err(|_| format!("slot {} below 0", slot.id))?;
            if slots.by_id.len() <= at {
                slots.by_id.resize_with(at + 1, || None);
            }
            slots.by_id[at] = Some(slot);
        }
        Ok(slots)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basketballs_slots_are_the_ones_it_has_always_had() {
        let slots = Sport::Nba.slots();
        assert_eq!(slots.order(), (0..=13).collect::<Vec<i64>>());
        assert_eq!((slots.flex(), slots.bench(), slots.ir()), (11, 12, 13));
        let names: Vec<String> = slots.order().iter().map(|&id| slots.name(id)).collect();
        let espns = [
            "PG", "SG", "SF", "PF", "C", "G", "F", "SG/SF", "G/F", "PF/C", "F/C", "UT", "BE", "IR",
        ];
        assert_eq!(names, espns);
        for id in -2..30 {
            assert_eq!(slots.is_active(id), (0..=11).contains(&id), "{id}");
            assert_eq!(slots.touches(id), (0..=13).contains(&id), "{id}");
        }
        assert_eq!(slots.positions(), ["PG", "SG", "SF", "PF", "C"]);
    }

    #[test]
    fn footballs_slots_have_ids_of_their_own() {
        let slots = Sport::Nfl.slots();
        assert_eq!((slots.flex(), slots.bench(), slots.ir()), (23, 20, 21));
        // A back's own slot, then the wider ones that take him.
        let drawn: Vec<String> = slots.order()[..9]
            .iter()
            .map(|&id| slots.name(id))
            .collect();
        let espns = [
            "QB", "TQB", "RB", "WR", "TE", "RB/WR", "WR/TE", "FLEX", "OP",
        ];
        assert_eq!(drawn, espns);
        assert_eq!(slots.order()[slots.order().len() - 2..], [20, 21]);
        // What basketball has on the bench and in IR starts here, and slots past 13 score.
        for id in [0, 12, 13, 16, 17, 23] {
            assert!(slots.is_active(id) && slots.touches(id), "{id}");
        }
        assert!(!slots.is_active(20) && !slots.is_active(21));
        assert_eq!(
            (slots.name(16), slots.name(17)),
            ("D/ST".into(), "K".into())
        );
        assert!(slots.is_position("D/ST") && !slots.is_position("FLEX"));
    }

    #[test]
    fn baseballs_slots_go_from_a_position_to_the_wider_ones_that_take_it() {
        let slots = Sport::Mlb.slots();
        assert_eq!((slots.flex(), slots.bench(), slots.ir()), (12, 16, 17));
        let names: Vec<String> = slots.order().iter().map(|&id| slots.name(id)).collect();
        let espns = [
            "C", "1B", "2B", "3B", "SS", "2B/SS", "1B/3B", "IF", "OF", "LF", "CF", "RF", "DH",
            "UTIL", "SP", "RP", "P", "BE", "IR",
        ];
        assert_eq!(names, espns);
        assert!(slots.is_position("SP") && !slots.is_position("P"));
        assert_eq!(Sport::Mlb.anyones_slot(), None);
        let usual = Sport::Mlb.usual_lineup();
        let starters = usual.iter().filter(|(id, _)| slots.is_active(*id));
        assert_eq!(starters.map(|(_, count)| count).sum::<i64>(), 16);
        assert_eq!(usual.len(), 10, "every name is one of its slots");
    }

    #[test]
    fn a_slot_says_whose_it_is_where_there_are_two_kinds_of_player() {
        let slots = Sport::Mlb.slots();
        assert!(slots.split());
        let ids = ["C", "UTIL", "SP", "RP", "P"].map(|name| slots.starting(name).unwrap());
        assert_eq!(ids.map(|id| slots.player_kind(id)), [0, 0, 1, 1, 1]);
        let [c, util, sp, _, p] = ids;
        let bench = slots.bench();
        assert_eq!(slots.usual_kind([p, bench, util, c]), 0, "he once pitched");
        assert_eq!(slots.usual_kind([bench, p, sp]), 1);
        assert_eq!(slots.usual_kind([bench]), 0);
        for sport in [Sport::Nba, Sport::Nfl] {
            let slots = sport.slots();
            assert!(!slots.split());
            assert!(slots.order().iter().all(|&id| slots.player_kind(id) == 0));
        }
    }

    #[test]
    fn a_slot_nobody_is_moved_in_or_out_of_has_no_name_and_no_place() {
        for (sport, ids) in [(Sport::Nba, vec![14, 15]), (Sport::Nfl, vec![22, 24, 25])] {
            let slots = sport.slots();
            for id in ids {
                assert_eq!(slots.name(id), format!("Slot {id}"));
                assert!(!slots.touches(id) && !slots.is_active(id));
                assert!(!slots.order().contains(&id));
            }
        }
        assert_eq!(Sport::Nba.slots().name(-1), "Slot -1");
    }

    #[test]
    fn a_lineup_nobody_has_read_is_the_sports_usual_one() {
        assert_eq!(Sport::Nba.usual_lineup(), [(11, 10)]);
        let slots = Sport::Nfl.slots();
        let usual = Sport::Nfl.usual_lineup();
        let starters = usual.iter().filter(|(id, _)| slots.is_active(*id));
        assert_eq!(starters.map(|(_, count)| count).sum::<i64>(), 9);
        assert_eq!(usual.len(), 9, "every name is one of its slots");
        assert!(usual.contains(&(slots.bench(), 7)) && usual.contains(&(slots.ir(), 1)));
    }

    #[test]
    fn every_position_is_in_one_group() {
        for sport in [Sport::Nba, Sport::Nfl, Sport::Mlb] {
            let grouped: Vec<&str> = sport
                .position_groups()
                .into_iter()
                .flat_map(|g| g.positions)
                .collect();
            assert_eq!(grouped, sport.slots().positions(), "{sport:?}");
        }
        let football = Sport::Nfl.position_groups();
        assert_eq!(
            football[0],
            Group {
                name: None,
                positions: vec!["QB"]
            }
        );
    }

    #[test]
    fn a_name_finds_the_slot_that_starts_him() {
        assert_eq!(Sport::Nba.slots().starting("G"), Some(5));
        assert_eq!(Sport::Nfl.slots().starting("FLEX"), Some(23));
        assert_eq!(Sport::Nfl.slots().starting("BE"), None);
        assert_eq!(Sport::Nba.slots().starting("FLEX"), None);
        assert_eq!(Sport::Nba.slots().starting(""), None);
    }
}
