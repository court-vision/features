//! What each game still to finish is expected to add to a category league's week, stat by stat.
//!
//! A points league's week adds up its players' prices, and a price there is points. In a category league it is
//! his value over all the league's categories (`scoring::category_scoring`): it says who helps more and adds up
//! to nothing. So there each game to come carries the line the sport's model expects of him if he plays, which is what
//! his row shows, and the chance that he does. What a day or the week comes to is those lines added up, each at its
//! chance, as his price has it.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::Serialize;
use sport::{Source, Sport, KINDS};

use super::grid::{DayTotal, WeekGrid};
use super::source::{in_columns, DayGame, DayKind, GameStatus, Likely, StatLine, WeekCategory, WeekSource};
use crate::categories::{compare, overlay, Base, Forfeits, Record};
use crate::round;
use crate::valuation::Category;

/// Where a category league's week is heading.
#[derive(Clone, Debug, Serialize, PartialEq, JsonSchema)]
pub struct CategoryFinish {
    /// The categories you are projected to win, lose and tie. Fewer than the league has when one can't be projected.
    pub record: Record,
    /// Both sides' projected totals. A category that can't be projected, or that one side has no total in, is left out.
    pub categories: Vec<WeekCategory>,
}

/// The model's lines for one category league's week.
pub struct Expected<'a> {
    model: &'a dyn Source,
    categories: &'a [Category],
    sport: Sport,
    /// Each day of the week.
    days: Vec<Option<NaiveDate>>,
    /// The stats the league's categories are made of.
    scored: BTreeSet<&'a str>,
}

impl<'a> Expected<'a> {
    /// None in a points league. `categories`: the league's, with what each rate is made of.
    pub fn of(source: &WeekSource, categories: &'a [Category], model: &'a dyn Source) -> Option<Expected<'a>> {
        let parts = categories.iter().flat_map(|c| c.parts().flat_map(|p| [p.numerator, p.denominator]));
        (source.scores_categories() && !categories.is_empty()).then(|| Expected {
            model,
            categories,
            sport: source.sport,
            days: source.days.iter().map(|d| d.date.parse().ok()).collect(),
            scored: categories.iter().map(|c| c.key.as_str()).chain(parts).collect(),
        })
    }

    /// Lays a player's lines over his games, a game a day: one for each kind of slot he is projected in. One the
    /// model doesn't know keeps none.
    pub fn lay_over(&self, nba_id: Option<i64>, games: &mut [Option<DayGame>]) {
        let Some(id) = nba_id else { return };
        for (game, day) in games.iter_mut().zip(&self.days) {
            if let (Some(game), Some(day)) = (game.as_mut().filter(|g| g.status != GameStatus::Final), day) {
                let lines: [_; KINDS] = std::array::from_fn(|kind| self.line_on(id, *day, game, kind));
                let known = lines.iter().any(Option::is_some) || self.model.knows(id, *day);
                game.expected_by = known.then_some(lines);
                game.expected = game.expected_in(None).filter(|_| known).cloned();
            }
        }
    }

    /// The week's end: each side's totals so far with what is expected of the days left in `grid`. None when the
    /// week is under way and its totals so far weren't read, or a day left can't be projected at all. A category
    /// that can't be carried to the end is in neither the record nor the totals: one with nobody's word on where a
    /// side stands or on what its rate is made of so far, or, with games left, one the model has no stat for
    /// (offensive rebounds).
    pub fn finish(&self, source: &WeekSource, grid: &WeekGrid) -> Option<CategoryFinish> {
        let none_yet = || -> BTreeMap<String, f64> { self.scored.iter().map(|key| (key.to_string(), 0.0)).collect() };
        let days = || source.days.iter().zip(grid.you.iter().zip(&grid.opp));
        let begun = days().any(|(d, (you, opp))| d.kind == DayKind::Past || you.has_begun() || opp.has_begun());
        if days().any(|(d, (you, opp))| d.kind != DayKind::Past && (you.parts.is_none() || opp.parts.is_none())) {
            return None;
        }
        let bases = source.so_far.as_ref();
        let so_far = |base: Option<&Base>, days: &[DayTotal]| match base.filter(|b| !b.totals.is_empty()) {
            Some(base) => Some(self.filled_in(base, days)),
            None if begun => None,
            None => Some(Base { totals: none_yet(), raw: Some(none_yet()) }),
        };
        let (you, opp) = (so_far(bases.map(|s| &s.you), &grid.you)?, so_far(bases.map(|s| &s.opp), &grid.opp)?);

        let to_play = |days: &[DayTotal]| days.iter().filter_map(DayTotal::left).any(|day| *day != StatLine::NONE);
        let games_left = to_play(&grid.you) || to_play(&grid.opp);
        let stats = self.model.stats();
        let makes =
            |c: &Category, all: &dyn Fn(&str) -> bool| c.parts().all(|p| all(p.numerator) && all(p.denominator));
        // A rate with no games left can also stand as it was read.
        let known = |c: &Category, b: &Base| {
            let read = b.totals.contains_key(&c.key);
            let made = || makes(c, &|key| b.raw.as_ref().is_some_and(|raw| raw.contains_key(key)));
            if c.is_rate() {
                made() || (read && !games_left)
            } else {
                read
            }
        };
        let projected = |c: &Category| {
            let has = |key: &str| stats.contains(&key);
            if c.is_rate() {
                makes(c, &has)
            } else {
                has(&c.key)
            }
        };
        let carried = |c: &&Category| known(c, &you) && known(c, &opp) && (!games_left || projected(c));
        let categories: Vec<Category> = self.categories.iter().filter(carried).cloned().collect();
        if categories.is_empty() {
            return None;
        }

        let ends = |so_far: &Base, days: &[DayTotal]| {
            let mut left = StatLine::NONE;
            days.iter().filter_map(DayTotal::left).for_each(|day| left.add(day, 1.0));
            let left = self.scored.iter().filter_map(|key| Some((key.to_string(), left.stat(key)?))).collect();
            overlay(&categories, so_far, &left)
        };
        // A side that is to end short of the league's minimum loses what it takes.
        let forfeits =
            source.minimum.as_ref().zip(grid.minimum.as_ref()).map_or_else(Forfeits::default, |(m, drawn)| {
                Forfeits::of(self.sport, m, [drawn.to_come.you, drawn.to_come.opp])
            });
        let (you, opp) = (ends(&you, &grid.you), ends(&opp, &grid.opp));
        let both = |c: &Category| {
            Some(WeekCategory {
                key: c.key.clone(),
                you: round(*you.get(&c.key)?, 4),
                opp: round(*opp.get(&c.key)?, 4),
            })
        };
        Some(CategoryFinish {
            record: compare(&categories, &you, &opp, forfeits),
            categories: categories.iter().filter_map(both).collect(),
        })
    }

    /// A side's totals so far, with the makes and attempts behind each rate. What the read doesn't carry, as Yahoo's
    /// makes before a week's first shot, is what the side's own box scores have.
    fn filled_in(&self, base: &Base, days: &[DayTotal]) -> Base {
        let fill = |into: &mut BTreeMap<String, f64>, key: &str| {
            let played = || days.iter().map(|d| d.played(key, self.sport)).sum::<Option<f64>>();
            if let (false, Some(so_far)) = (into.contains_key(key), played()) {
                into.insert(key.to_string(), so_far);
            }
        };
        let (mut totals, mut raw) = (base.totals.clone(), base.raw.clone().unwrap_or_default());
        for c in self.categories {
            c.parts().flat_map(|p| [p.numerator, p.denominator]).for_each(|key| fill(&mut raw, key));
            if !c.is_rate() {
                fill(&mut totals, &c.key);
            }
        }
        Base { totals, raw: Some(raw) }
    }

    fn line_on(&self, id: i64, day: NaiveDate, game: &DayGame, kind: usize) -> Option<Likely> {
        if game.out {
            return None;
        }
        let night = self.model.line_on(id, day, kind)?;
        let chance = match &game.holds {
            Some(holds) => holds.night(Some(kind))?.chance,
            // A game under way is one he plays in.
            None if game.status == GameStatus::Live => 1.0,
            None => night.chance,
        };
        // Of two games on one day, all he is expected to record if he plays at all.
        Some(Likely { line: self.box_score(&night.line, chance.max(1.0)), chance: chance.min(1.0) })
    }

    /// A share of the model's line as a box score has it. Of a stat basketball's box score has no column for (a
    /// double-double), only one the league scores.
    fn box_score(&self, line: &sport::StatLine, share: f64) -> StatLine {
        let own = |x: f64| round(x * share, 2);
        let of = |key: &str| if in_columns(self.sport) { line.get(key).copied().map_or(0.0, own) } else { 0.0 };
        let columns = StatLine {
            min: line.get("min").copied().map(own).filter(|_| in_columns(self.sport)),
            pts: of("pts"),
            reb: of("reb"),
            ast: of("ast"),
            stl: of("stl"),
            blk: of("blk"),
            tov: of("tov"),
            fgm: of("fgm"),
            fga: of("fga"),
            ftm: of("ftm"),
            fta: of("fta"),
            fg3m: of("fg3m"),
            ..StatLine::NONE
        };
        let more = |key: &str| !in_columns(self.sport) || (self.scored.contains(key) && columns.stat(key).is_none());
        let stats = line.iter().filter(|(key, _)| more(key)).map(|(key, x)| (key.to_string(), own(*x))).collect();
        StatLine { stats, ..columns }
    }
}
