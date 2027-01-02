//! Baseball's facts as the model reads them: the rows of the `mlb` tables, which data-platform fills from ESPN, and
//! the same rows of past seasons from the files a fit reads (`history.sh`).

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;

use crate::stats::{Kind, Stored};

/// The game is over, or under way or to come. Any other one wasn't played on its day.
pub const FINAL: i16 = 3;
pub const TO_COME: [i16; 2] = [1, 2];

/// `mlb.players`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Player {
    pub id: i64,
    /// His first position.
    pub position: String,
    /// ESPN's slot ids.
    pub eligible_slots: Vec<i16>,
    /// Today's team; none for a free agent, and in the files.
    #[serde(default)]
    pub team: Option<String>,
    /// How he is today, in ESPN's word.
    #[serde(default)]
    pub injury_status: Option<String>,
}

impl Player {
    /// What he scores as by his slots. Most are one of the two; a pitcher who came to bat before 2022 is no hitter, and a
    /// shortstop who threw the last inning of a lost game no pitcher.
    pub fn kinds(&self) -> impl Iterator<Item = Kind> + '_ {
        Kind::ALL.into_iter().filter(|kind| self.eligible_slots.iter().any(|slot| kind.takes(*slot)))
    }
}

/// `mlb.games`.
#[derive(Clone, Debug, Deserialize)]
pub struct Game {
    pub id: i64,
    pub season: i16,
    /// The lineup day.
    pub day: NaiveDate,
    pub starts_at: Option<DateTime<Utc>>,
    pub home_team: String,
    pub away_team: String,
    pub status: i16,
}

/// `mlb.player_games`: what he did. No row: he did not play, or only came in to field.
#[derive(Clone, Debug, Deserialize)]
pub struct PlayerGame {
    pub player_id: i64,
    pub game_id: i64,
    pub team: String,
    pub line: Stored,
}

/// `mlb.starters`: ESPN's newest word on whether he starts a game.
#[derive(Clone, Debug, Deserialize)]
pub struct Word {
    pub game_id: i64,
    pub player_id: i64,
    pub status: Option<String>,
}

/// `mlb.projections`: what ESPN expects of him over the rest of the season, in its newest word. Nothing in it: it
/// expects nothing more.
#[derive(Clone, Debug, Deserialize)]
pub struct Projection {
    pub player_id: i64,
    pub line: Stored,
}

#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub players: Vec<Player>,
    pub games: Vec<Game>,
    pub player_games: Vec<PlayerGame>,
    pub starters: Vec<Word>,
    pub projections: Vec<Projection>,
}

impl Facts {
    /// What each player scores as: by his slots, and by what ESPN projects of him. It lists some who changed trades under
    /// the old one, such as a hitter who once pitched as a pitcher alone.
    pub fn kinds(&self) -> HashMap<i64, Vec<Kind>> {
        let projected: HashMap<i64, &Stored> = self.projections.iter().map(|p| (p.player_id, &p.line)).collect();
        let does = |p: &Player, kind: Kind| {
            let expected = projected.get(&p.id).and_then(|line| line.of(kind));
            p.kinds().any(|his| his == kind) || expected.is_some_and(|line| line.iter().any(|n| *n > 0.0))
        };
        self.players.iter().map(|p| (p.id, Kind::ALL.into_iter().filter(|kind| does(p, *kind)).collect())).collect()
    }
}

pub mod files {
    //! The past seasons from files.

    use std::collections::BTreeMap;
    use std::path::Path;

    use sport::tables::file;

    use super::*;

    /// What ESPN projected before a season: the only one of a day long gone that it still has.
    #[derive(Deserialize)]
    struct Preseason {
        season: i16,
        player_id: i64,
        line: Stored,
    }

    pub struct History {
        /// Without a projection or a word on starters.
        pub facts: Facts,
        pub preseason: BTreeMap<i16, Vec<Projection>>,
    }

    pub fn read(dir: &Path) -> Result<History, String> {
        let facts = Facts {
            players: file(dir, "players")?,
            games: file(dir, "games")?,
            player_games: file(dir, "player_games")?,
            ..Facts::default()
        };
        let mut preseason: BTreeMap<i16, Vec<Projection>> = BTreeMap::new();
        for Preseason { season, player_id, line } in file::<Preseason>(dir, "preseason")? {
            preseason.entry(season).or_default().push(Projection { player_id, line });
        }
        Ok(History { facts, preseason })
    }
}
