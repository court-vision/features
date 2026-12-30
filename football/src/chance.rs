//! The chance he plays: this week's game, and each one after it.
//!
//! This week's is read off what is said of him: the injury report with how he practiced, or, when nothing is
//! said, how many of his team's games he has just missed. The weeks after start from how he stands today
//! and close toward what became of others who stood so (`Chances::ahead`).

use crate::coefficients::Chances;
use crate::facts::WeekReport;
use crate::history::Seen;
use crate::stats::Position;

/// Games missed in a row, as buckets: `unsaid`'s rows.
pub const MISSED: [usize; 6] = [0, 1, 2, 3, 5, 9];
/// The team's games from now that `ahead` tells apart; one further off is as the last.
pub const AHEAD: usize = 8;

/// How he stands before this week's game.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Standing {
    /// Nothing is said of him, and he played his team's last game (or none has been played).
    Fit,
    /// Nothing is said of him, and he has been missing games.
    Back,
    Questionable,
    Doubtful,
    Out,
    /// Put aside for weeks: injured reserve, suspended, not on the team's active list.
    Aside,
    /// On the practice squad, which plays only when it is called up; and there with a projection from ESPN, which
    /// hears of that first.
    Squad,
    CalledUp,
}

impl Standing {
    pub const ALL: [Standing; 8] = [
        Standing::Fit,
        Standing::Back,
        Standing::Questionable,
        Standing::Doubtful,
        Standing::Out,
        Standing::Aside,
        Standing::Squad,
        Standing::CalledUp,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Standing::Fit => "fit",
            Standing::Back => "back",
            Standing::Questionable => "questionable",
            Standing::Doubtful => "doubtful",
            Standing::Out => "out",
            Standing::Aside => "aside",
            Standing::Squad => "squad",
            Standing::CalledUp => "called_up",
        }
    }

    /// From the week's report, and ESPN's word of today where there is one: the newer of the two, and the
    /// only one before the week's first practice report.
    pub fn of(report: Option<&WeekReport>, espn: Option<&str>, seen: &Seen) -> Standing {
        match espn {
            Some("OUT") => return Standing::Out,
            Some("DOUBTFUL") => return Standing::Doubtful,
            Some("INJURY_RESERVE" | "SUSPENSION") => return Standing::Aside,
            _ => {}
        }
        match report.and_then(|r| r.roster_status.as_deref()) {
            // `INA` is on the team's active list and was left out of uniform on the day, which nobody knew before
            None | Some("ACT" | "INA") => {}
            Some("DEV") if report.is_some_and(|r| r.projected().is_some()) => return Standing::CalledUp,
            Some("DEV") => return Standing::Squad,
            Some(_) => return Standing::Aside,
        }
        match report.and_then(|r| r.report_status.as_deref()) {
            Some("Out") => Standing::Out,
            Some("Doubtful") => Standing::Doubtful,
            Some("Questionable") => Standing::Questionable,
            _ if espn == Some("QUESTIONABLE") => Standing::Questionable,
            _ if seen.missed == 0 => Standing::Fit,
            _ => Standing::Back,
        }
    }
}

/// The row of `unsaid` for games missed in a row.
pub fn missed_row(missed: usize) -> usize {
    MISSED.iter().rposition(|from| missed >= *from).unwrap_or(0)
}

/// How much of a part he has in the offense, the column of `unsaid`: half its snaps or more in the games he
/// plays, a third, some (or a place near the top of the depth chart), next to none.
pub fn part(seen: &Seen, rank: usize) -> usize {
    let usually = if seen.fast.games > 0.0 { seen.fast.snaps / seen.fast.games } else { 0.0 };
    match usually {
        s if s >= 0.5 => 0,
        s if s >= 0.3 => 1,
        s if s >= 0.1 || rank <= 2 => 2,
        _ => 3,
    }
}

/// The column of `questionable` for a week's practice.
pub fn practiced(practice: Option<&str>) -> usize {
    match practice {
        Some("full") => 0,
        Some("limited") => 1,
        Some("none") => 2,
        _ => 3,
    }
}

/// The chance he plays his team's next game.
pub fn next_game(
    standing: Standing,
    seen: &Seen,
    rank: usize,
    starter: bool,
    practice: Option<&str>,
    c: &Chances,
) -> f64 {
    let usual = match standing {
        Standing::Out | Standing::Aside => 0.0,
        Standing::Doubtful => c.doubtful,
        Standing::Questionable => c.questionable[practiced(practice)],
        Standing::Fit | Standing::Back => match seen.position {
            Position::Dst => 1.0,
            // a team has one of each, and he plays whatever he missed before
            Position::Qb | Position::K if starter => c.starts,
            Position::Qb | Position::K => c.relief,
            _ => c.unsaid[missed_row(seen.missed)][part(seen, rank)],
        },
        Standing::CalledUp if matches!(seen.position, Position::Qb | Position::K) && starter => c.starts,
        Standing::Squad | Standing::CalledUp => c.ahead.get(standing.key()).map_or(0.0, |curve| curve[0]),
    };
    if matches!(seen.position, Position::Qb | Position::K) && !starter {
        usual.min(c.relief)
    } else {
        usual
    }
}

/// The row of `Chances::ahead` for a quarterback or kicker who has been missing games and starts the next: often he
/// stands in for another, and gives the place back.
pub const STARTS_AGAIN: &str = "starts_again";

/// The chance he plays the `game`-th of his team's games from now, 0 the next, whose own chance is `next`. `starter`: he
/// is the quarterback or the kicker who starts.
pub fn later_game(standing: Standing, starter: bool, next: f64, game: usize, c: &Chances) -> f64 {
    let key = if standing == Standing::Back && starter { STARTS_AGAIN } else { standing.key() };
    let curve = c.ahead.get(key).filter(|curve| !curve.is_empty());
    match (game, curve) {
        (0, _) | (_, None) => next,
        // one who may play this week is as likely as others who stood so; what makes him less so than they
        // are (a third back) holds for the weeks after too
        (game, Some(curve)) => {
            let then = curve[game.min(curve.len() - 1)];
            match standing {
                Standing::Fit | Standing::Back if curve[0] > 0.0 => then * (next / curve[0]).min(1.0 / then.max(0.01)),
                _ => then,
            }
        }
    }
}
