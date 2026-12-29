//! A player as he stands before a game: what he has done, what is said of him, and what is left behind by
//! the teammates who are missing. The fit and the live prices both build him here.

use chrono::Datelike;

use crate::chance::Standing;
use crate::coefficients::RANKS;
use crate::facts::{Player, WeekReport};
use crate::history::{History, Seen};
use crate::model::{leaves, Said, Vacated, CARRIES, THROWN_TO};
use crate::stats::{Line, Position, FG_0_39, FG_40_49, FG_50, PASS_ATT, PAT};

/// The overall pick of one nobody drafted: past the last.
const UNDRAFTED: f64 = 260.0;
/// The age of one whose birthday isn't known.
const USUAL_AGE: f64 = 26.0;

pub fn said(player: Option<&Player>, season: i16, report: Option<&WeekReport>, standing: Standing) -> Said {
    let born = player.and_then(|p| p.birth_date).map(|d| f64::from(i32::from(season) - d.year()));
    Said {
        rank: report.and_then(|r| r.depth_rank).map_or(RANKS, |r| (r.max(1) as usize).min(RANKS)),
        questionable: standing == Standing::Questionable,
        sat_out: report.is_some_and(|r| r.practice.as_deref() == Some("none")),
        starter: report.is_some_and(|r| r.starter == Some(true)),
        age: born.unwrap_or(USUAL_AGE),
        pick: player.and_then(|p| p.draft_pick).map_or(UNDRAFTED, f64::from),
        rookie: player.is_some_and(|p| p.rookie_season == Some(season)),
    }
}

/// The throws ESPN projects for one it takes to start, and for one it doesn't.
const A_STARTERS_THROWS: f64 = 10.0;

/// How much ESPN gives him of what one man does for his team, a quarterback's throws or a kicker's kicks: none for
/// one it doesn't take to start.
pub fn starters_work(position: Position, projected: &Line) -> f64 {
    match position {
        Position::Qb if projected[PASS_ATT] >= A_STARTERS_THROWS => projected[PASS_ATT],
        Position::K => projected[PAT] + projected[FG_0_39] + projected[FG_40_49] + projected[FG_50],
        _ => 0.0,
    }
}

/// One player and how he stands.
#[derive(Clone, Debug)]
pub struct Before {
    pub seen: Seen,
    pub said: Said,
    pub standing: Standing,
}

impl Before {
    pub fn of(
        history: &History,
        (id, position): (i64, Position),
        player: Option<&Player>,
        (season, team): (i16, &str),
        report: Option<&WeekReport>,
        espn: Option<&str>,
    ) -> Before {
        let seen = history.seen(id, position, season, team);
        let standing = Standing::of(report, espn, &seen);
        let said = said(player, season, report, standing);
        Before { seen, said, standing }
    }

    /// What he leaves behind if he misses the game, with the chance that he does.
    pub fn leaving(&self, chance_he_does: f64) -> Vacated {
        let mut out = Vacated::default();
        let at = match self.seen.position {
            Position::Rb => 0,
            Position::Wr => 1,
            Position::Te => 2,
            _ => return out,
        };
        out.targets[at] = chance_he_does * leaves(&self.seen, THROWN_TO);
        out.carries[at] = chance_he_does * leaves(&self.seen, CARRIES);
        out
    }
}
