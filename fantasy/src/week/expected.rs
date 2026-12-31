//! What each game still to finish is expected to add to a category league's week, stat by stat.
//!
//! A points league's week adds up its players' prices, and a price there is points. In a category league it is
//! his value over all the league's categories (`scoring::category_scoring`): it says who helps more and adds up
//! to nothing. So there each game to come carries the line the sport's model expects of him, times the chance he
//! plays, as his price has it, and what a day or the week comes to is those lines added up.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use schemars::JsonSchema;
use serde::Serialize;
use sport::{Source, Sport, KINDS};

use super::grid::{DayTotal, WeekGrid};
use super::source::{in_columns, DayGame, DayKind, GameStatus, StatLine, WeekCategory, WeekSource};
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

    /// Lays the lines over both rosters' games.
    pub fn lay_over_week(&self, source: &mut WeekSource) {
        for p in source.mine.iter_mut().chain(&mut source.arriving) {
            self.lay_over(p.nba_id, &mut p.games);
        }
        for o in &mut source.opponents {
            self.lay_over(o.nba_id, &mut o.games);
        }
    }

    /// Lays a player's lines over his games, a game a day. One the model doesn't project keeps none.
    pub fn lay_over(&self, nba_id: Option<i64>, games: &mut [Option<DayGame>]) {
        let Some(id) = nba_id else { return };
        for (game, day) in games.iter_mut().zip(&self.days) {
            if let (Some(game), Some(day)) = (game, day) {
                game.expected = self.line_on(id, *day, game);
            }
        }
    }

    /// The week's end: each side's totals so far with what is expected of the days left in `grid`. None when the
    /// week is under way and its totals so far weren't read, or a day left can't be projected at all. A category
    /// that can't be carried to the end is in neither the record nor the totals: with games left, one the model has
    /// no stat for (offensive rebounds), or a rate with nobody's word on what it is made of so far.
    pub fn finish(&self, source: &WeekSource, grid: &WeekGrid) -> Option<CategoryFinish> {
        let none_yet = |key: &&str| (key.to_string(), 0.0);
        let days = || source.days.iter().zip(grid.you.iter().zip(&grid.opp));
        let begun = days().any(|(d, (you, opp))| d.kind == DayKind::Past || !you.is_ahead() || !opp.is_ahead());
        if days().any(|(d, (you, opp))| d.kind != DayKind::Past && (you.left.is_none() || opp.left.is_none())) {
            return None;
        }
        let bases = source.so_far.as_ref();
        let so_far = |base: Option<&Base>, days: &[DayTotal]| match base.filter(|b| !b.totals.is_empty()) {
            Some(base) => Some(self.with_makes(base, days)),
            None if begun => None,
            None => Some(Base { totals: BTreeMap::new(), raw: Some(self.scored.iter().map(none_yet).collect()) }),
        };
        let (you, opp) = (so_far(bases.map(|s| &s.you), &grid.you)?, so_far(bases.map(|s| &s.opp), &grid.opp)?);

        let to_play = |days: &[DayTotal]| days.iter().filter_map(|d| d.left.as_ref()).any(|day| *day != StatLine::NONE);
        let games_left = to_play(&grid.you) || to_play(&grid.opp);
        let stats = self.model.stats();
        let carried = |c: &Category| {
            let makes = |b: &Base, key: &str| b.raw.as_ref().is_some_and(|raw| raw.contains_key(key));
            let mut parts = c.parts().flat_map(|p| [p.numerator, p.denominator]).peekable();
            match parts.peek() {
                None => stats.contains(&c.key.as_str()),
                Some(_) => parts.all(|key| stats.contains(&key) && makes(&you, key) && makes(&opp, key)),
            }
        };
        let categories: Vec<Category> = self.categories.iter().filter(|c| !games_left || carried(c)).cloned().collect();
        if categories.is_empty() {
            return None;
        }

        let ends = |so_far: &Base, days: &[DayTotal]| {
            let mut left = StatLine::NONE;
            days.iter().filter_map(|d| d.left.as_ref()).for_each(|day| left.add(day, 1.0));
            let left = self.scored.iter().filter_map(|key| Some((key.to_string(), left.stat(key)?))).collect();
            overlay(&categories, so_far, &left)
        };
        let (you, opp) = (ends(&you, &grid.you), ends(&opp, &grid.opp));
        let both = |c: &Category| {
            Some(WeekCategory {
                key: c.key.clone(),
                you: round(*you.get(&c.key)?, 4),
                opp: round(*opp.get(&c.key)?, 4),
            })
        };
        Some(CategoryFinish {
            record: compare(&categories, &you, &opp, Forfeits::default()),
            categories: categories.iter().filter_map(both).collect(),
        })
    }

    /// A side's totals so far with the makes and attempts behind each rate. Where the read carries none, as Yahoo's
    /// before a week's first shot, they are the ones in its own box scores.
    fn with_makes(&self, base: &Base, days: &[DayTotal]) -> Base {
        let mut raw = base.raw.clone().unwrap_or_default();
        for key in self.categories.iter().flat_map(Category::parts).flat_map(|p| [p.numerator, p.denominator]) {
            if raw.contains_key(key) {
                continue;
            }
            if let Some(so_far) = days.iter().map(|d| d.played(key)).sum::<Option<f64>>() {
                raw.insert(key.to_string(), so_far);
            }
        }
        Base { totals: base.totals.clone(), raw: Some(raw) }
    }

    fn line_on(&self, id: i64, day: NaiveDate, game: &DayGame) -> Option<StatLine> {
        if game.out || game.status == GameStatus::Final {
            return None;
        }
        let night = (0..KINDS).find_map(|kind| self.model.line_on(id, day, kind))?;
        // A game under way is one he plays in.
        let chance = if game.status == GameStatus::Live { 1.0 } else { night.chance };
        Some(self.box_score(&night.line, chance))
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
