//! The live projection: every player's line for each game his team has left, as of a morning, in three
//! parts that move apart from each other.
//!
//! - **Skill**: what he does in a minute. Each stat gives the preseason projection a weight of its own, in
//!   minutes for the volumes and in attempts for the three shooting percentages: a free-throw percentage
//!   settles far more slowly than a rebound rate. Points are derived from the makes. He has two sets of
//!   rates. The season's are what he is expected to do over the games left, a young player's growth in it
//!   included. The near ones are what he does now: the projection's part is taken at the level the league
//!   has played to so far (`league_level`), little or none of that growth is in them, because it has not
//!   happened yet, and his newest games count again (`newest_totals`). A game today reads the near rates,
//!   and they close to the season's over the days after it.
//! - **Role**: his minutes and his share of the offense, given who is missing. Every game this season is
//!   filed under how many of the team's regulars' minutes were missing that night. A game to come starts
//!   from his recent minutes and moves by the difference between the minutes expected to be missing then
//!   and those missing in his games so far, at a slope that is steep for a bench player, nearly flat for a
//!   34-minute starter, and leans on his own games once he has enough of them. So a fill-in's line is the
//!   big one while the starter is out, and his usual one after. The slope is steeper for the next game and
//!   fades game by game (`game_slope`): a fill-in takes most of an absent starter's minutes at once and
//!   less of them as the absence runs on. A missing teammate's minutes count for more the closer he plays
//!   to the player's position (`Positions`): a guard out frees more minutes for the other guards than for
//!   the center. The projection's minutes are blended in at a weight in games, small for the next game and
//!   growing back to the season's (`game_prior_games`): what he has been playing says more about tonight,
//!   and the projection more about March. For the same reason his newest games count for more in the next
//!   game (`Role::recent`), by less for a regular, whose night off says little about the one after. In his
//!   first games back from an absence he gets a part of those minutes (`return_ramp`), a smaller one the
//!   more games he missed. While he is out, each game ahead is short by as much as it is likely to be one
//!   of those.
//! - **Games**: the chance he plays each one left (`play_chances`). It is read off what regulars did over
//!   eight seasons: of those who had just missed this many team games, the share who played the team's
//!   k-th game from then. The curve is leaned on his projected games and on how many of this season's he
//!   has played, and a player down the bench gets a share of it (`play_share`), because he sits games that
//!   nothing announces. On the second night of a back-to-back he gets a share again: lower the more he
//!   plays, the older he is and the more of them he has sat this season, above 1 at the end of the bench.
//!   What the injury reports say of him comes before the curve.
//!
//! A season note (`notes`) is the one input that is not measured: its return date goes into the games part
//! as a known absence, and its minutes and share of the offense replace the role part's while it holds.
//!
//! Pure: no database, no clock, no network. Nothing in here knows about fantasy scoring, and who a night is
//! against is `opponent`'s to say. The numbers are in `coefficients`, and `fit` fits them again.
//!
//! It was ported from a Python model that is deleted since, and gives that model's numbers to the last bit
//! where the rules are still the same (`tests/corpus.rs`). Hence the order the players, teams and sums are
//! gone through in, and `pyfloat`: another order moves the last digits of every stored row.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::Serialize;

use crate::coefficients::{Coefficients, FG2, FG3, FT};
use crate::notes::{holds, RoleNote};
use crate::pyfloat::{self, clamp};

/// The stats a line carries, per game (nba.player_projections' columns, less `min`), in order.
pub const LINE_KEYS: [&str; 12] =
    ["pts", "reb", "ast", "stl", "blk", "tov", "fgm", "fga", "fg3m", "fg3a", "ftm", "fta"];
pub const PTS: usize = 0;
pub const REB: usize = 1;
pub const AST: usize = 2;
pub const STL: usize = 3;
pub const BLK: usize = 4;
pub const TOV: usize = 5;
pub const FGM: usize = 6;
pub const FGA: usize = 7;
pub const FG3M: usize = 8;
pub const FG3A: usize = 9;
pub const FTM: usize = 10;
pub const FTA: usize = 11;

/// A stat line, indexed as `LINE_KEYS`.
pub type Line = [f64; 12];

/// The per-minute volumes, each with its own prior weight (in minutes).
pub const VOLUME_KEYS: [usize; 8] = [REB, AST, STL, BLK, TOV, FGA, FG3A, FTA];
/// The line's stats that a change in his share of the offense scales.
pub const USAGE_LINE: [bool; 12] = [true, false, true, false, false, true, true, true, true, true, true, true];

/// A percentage from very few attempts starts at the league's (`PCT_PAD` attempts of it).
const LEAGUE_PCT: [f64; 3] = [0.52, 0.355, 0.77];
const PCT_PAD: f64 = 50.0;

/// How many team games a player has just missed, as buckets; one more holds players who have not
/// played this season.
pub const STREAK_BUCKETS: [i64; 8] = [0, 1, 2, 3, 5, 8, 13, 21];
pub const PRE_DEBUT: usize = STREAK_BUCKETS.len();
pub const BUCKETS: usize = PRE_DEBUT + 1;
/// Team games ahead the curves are measured over.
pub const HORIZON: usize = 70;

const REGULAR_MINUTES: f64 = 20.0;
const ESTABLISHED_GAMES: f64 = 5.0;
pub const MAX_MINUTES: f64 = 42.0;
const SEASON_GAMES: f64 = 82.0;
const MIN_PLAY_SHARE: f64 = 0.2;
const MAX_PLAY_SHARE: f64 = 0.98;
const MAX_PLAY_CHANCE: f64 = 0.99;
/// The age a second night's share is fitted at (`second_night_share`).
const SECOND_NIGHT_AGE: f64 = 27.0;

/// The return-curve bucket for a player who has missed `streak` straight team games.
pub fn bucket(streak: i64) -> usize {
    (0..STREAK_BUCKETS.len()).rev().find(|&i| streak >= STREAK_BUCKETS[i]).unwrap_or(0)
}

/// Possessions a line uses: shots, trips to the line and turnovers.
pub fn usage_of(line: &Line) -> f64 {
    line[FGA] + 0.44 * line[FTA] + line[TOV]
}

// ---- inputs ---------------------------------------------------------------------------------------

/// One player's regular-season game (nba.player_game_stats).
#[derive(Clone, Debug)]
pub struct BoxLine {
    pub player_id: i64,
    pub team: String,
    pub game_id: String,
    pub game_date: NaiveDate,
    pub minutes: f64,
    pub stats: Line,
}

/// What was expected of him before the season: the preseason projection, per game.
#[derive(Clone, Debug)]
pub struct Prior {
    pub minutes: f64,
    /// Of a full season; `None` when the projection gave none.
    pub games: Option<f64>,
    pub per_game: Line,
}

impl Prior {
    /// The share of a full season he was projected to play; `None` when unknown.
    pub fn share(&self) -> Option<f64> {
        self.games.map(|g| pyfloat::min(pyfloat::max(g, 0.0) / SEASON_GAMES, 1.0))
    }

    pub fn usage(&self) -> f64 {
        usage_of(&self.per_game)
    }
}

/// What is known about an absence beyond the box scores.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Availability {
    /// Ruled out of his team's next game.
    pub out_next: bool,
    /// Expected back on this day.
    pub return_date: Option<NaiveDate>,
    /// The day is the one on ESPN's injury list, believed as far as such days have held
    /// (`Coefficients::listed_returns`). A note's is taken at its word.
    pub listed: bool,
    pub out_for_season: bool,
    /// Out as of this morning, whatever the box scores say (a note).
    pub out_now: bool,
}

/// A player's standing verdicts, oldest first: each verdict's date, and the chance behind its status
/// (fitted, else hand-set; `None` for a status with neither).
pub type Status = Vec<(NaiveDate, Option<f64>)>;

/// What the injury reports say about a player's next game when no status puts it in doubt.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Word {
    /// They had him out of (or doubtful for) his team's last game. A later verdict, on a day before
    /// its next game, replaces what they said of that one.
    pub was_out: bool,
    /// His team's report for its next game is in.
    pub filed: bool,
    /// They name him available for it.
    pub available: bool,
}

/// A team's regular on the morning's roster.
#[derive(Clone, Debug)]
pub struct Member {
    pub player_id: i64,
    /// Minutes a game.
    pub established: f64,
    /// Possessions a game.
    pub usage: f64,
    /// Team games missed in a row (0: played the last one).
    pub streak: i64,
    /// Has not played this season.
    pub pre: bool,
}

/// One player as the model sees him this morning.
#[derive(Clone, Debug)]
pub struct PlayerState {
    pub player_id: i64,
    pub team: Option<String>,
    /// Each game this season, oldest first.
    pub minutes: Vec<f64>,
    /// Regulars' minutes missing from his team that game.
    pub vacated: Vec<f64>,
    pub vacated_usage: Vec<f64>,
    /// Whether the game was for his current team.
    pub current: Vec<bool>,
    /// What he did in each.
    pub lines: Vec<Line>,
    /// This season's totals.
    pub totals: Line,
    pub total_minutes: f64,
    pub streak: i64,
    pub pre: bool,
    pub team_played: i64,
    pub prior: Option<Prior>,
    pub age: Option<f64>,
    /// His team's games he missed before he last came back (0: never away).
    pub gap: i64,
    /// Games he has played since, that one included.
    pub back: i64,
    /// This season's back-to-backs he played the first night of, and the second nights of those he
    /// played too.
    pub nights: (i64, i64),
}

impl PlayerState {
    fn new(player_id: i64, team: &str, prior: Option<&Prior>, age: Option<f64>, streak: i64, team_played: i64) -> Self {
        PlayerState {
            player_id,
            team: Some(team.to_string()),
            minutes: Vec::new(),
            vacated: Vec::new(),
            vacated_usage: Vec::new(),
            current: Vec::new(),
            lines: Vec::new(),
            totals: [0.0; 12],
            total_minutes: 0.0,
            streak,
            pre: false,
            team_played,
            prior: prior.cloned(),
            age,
            gap: 0,
            back: 0,
            nights: (0, 0),
        }
    }

    /// Games played this season.
    pub fn n(&self) -> usize {
        self.minutes.len()
    }

    /// His established minutes a game: this season's games, with the projection worth five more.
    pub fn established(&self) -> f64 {
        established(self.total_minutes, self.n(), self.prior.as_ref().map(|p| p.minutes))
    }
}

/// A season as known on `as_of`: games before it are played, and so are the games of `as_of`
/// already over (`build_morning`'s `finished`).
#[derive(Clone, Debug)]
pub struct Morning {
    pub as_of: NaiveDate,
    /// In the order they came: first appearance in the box scores, then the
    /// projected players still waiting for a first game.
    pub players: IndexMap<i64, PlayerState>,
    /// Each team's regulars.
    pub rosters: IndexMap<String, Vec<Member>>,
    /// Each team's remaining game dates, `as_of` included unless its game that day is over.
    pub ahead: HashMap<String, Vec<NaiveDate>>,
    /// The day of each team's latest game.
    pub last: HashMap<String, NaiveDate>,
    /// How each missing regular's minutes were weighed, and are weighed again ahead.
    pub positions: Positions,
}

// ---- positions ------------------------------------------------------------------------------------

/// The letters `nba.players.position` is written in ("G", "F-C", ...).
const POSITION_LETTERS: [char; 3] = ['G', 'F', 'C'];
/// The overlap of a player with no position with anyone: where a vacated minute counts what it
/// always has, whatever the lift.
pub const UNKNOWN_OVERLAP: f64 = 0.6;
/// The largest lift that leaves a guard's minute worth something to a center.
pub const MAX_POSITION_LIFT: f64 = 1.0 / UNKNOWN_OVERLAP;

fn letters(position: Option<&str>) -> [bool; 3] {
    let mut out = [false; 3];
    for c in position.unwrap_or("").chars().flat_map(char::to_uppercase) {
        if let Some(i) = POSITION_LETTERS.iter().position(|&l| l == c) {
            out[i] = true;
        }
    }
    if out == [false; 3] {
        [true; 3]
    } else {
        out
    }
}

fn first_letter(position: Option<&str>) -> Option<char> {
    position.unwrap_or("").chars().flat_map(char::to_uppercase).find(|c| POSITION_LETTERS.contains(c))
}

/// How close two players' positions are: 1.0 for the same first letter, 0.6 for a letter in
/// common, 0.0 for a guard and a center with no forward on either side, 0.3 otherwise. Set by hand
/// from how a regular's absence moved each teammate's minutes (Dec 2026: 2.9 more at his position, 1.4
/// to 1.7 next to it, 0.4 between a guard and a center); the lift on it is fitted.
pub fn position_overlap(a: Option<&str>, b: Option<&str>) -> f64 {
    let (la, lb) = (letters(a), letters(b));
    if (0..3).any(|i| la[i] && lb[i]) {
        let (fa, fb) = (first_letter(a), first_letter(b));
        return if fa.is_some() && fa == fb { 1.0 } else { 0.6 };
    }
    if la[1] || lb[1] {
        0.3
    } else {
        0.0
    }
}

/// Where each player plays, and the coefficients' `position_lift`: how much more a teammate's
/// vacated minute counts for a player close to his position. With no lift every vacated minute
/// counts the same for everyone.
#[derive(Clone, Debug, Default)]
pub struct Positions {
    pub of: HashMap<i64, String>,
    pub lift: f64,
}

impl Positions {
    /// What one of `teammate`'s minutes, vacated, counts for `player`.
    pub fn weight(&self, player: i64, teammate: i64) -> f64 {
        if self.lift == 0.0 {
            return 1.0;
        }
        let overlap =
            position_overlap(self.of.get(&player).map(String::as_str), self.of.get(&teammate).map(String::as_str));
        1.0 + self.lift * (overlap - UNKNOWN_OVERLAP)
    }
}

/// A per-game level from this season's games, with the projection worth five more.
fn established(total: f64, games: usize, prior: Option<f64>) -> f64 {
    match prior {
        Some(p) => (total + ESTABLISHED_GAMES * p) / (games as f64 + ESTABLISHED_GAMES),
        None if games > 0 => total / games as f64,
        None => 0.0,
    }
}

/// The absences `build_morning` files, in the order it files them: the sums below are float
/// sums, so the order is part of the answer.
struct Absences {
    latest: HashMap<String, usize>,
    vacated: HashMap<(String, usize), f64>,
    vacated_usage: HashMap<(String, usize), f64>,
    /// Those regulars and their minutes, in the order they were filed.
    away: HashMap<(String, usize), Vec<(i64, f64)>>,
    sitting: IndexMap<String, Vec<Member>>,
}

impl Absences {
    #[allow(clippy::too_many_arguments)]
    fn absent(&mut self, team: &str, game: usize, pid: i64, minutes: f64, usage: f64, streak: i64, pre: bool) {
        if minutes >= REGULAR_MINUTES {
            let key = (team.to_string(), game);
            let v = self.vacated.get(&key).copied().unwrap_or(0.0) + minutes;
            self.vacated.insert(key.clone(), v);
            let u = self.vacated_usage.get(&key).copied().unwrap_or(0.0) + usage;
            self.vacated_usage.insert(key.clone(), u);
            self.away.entry(key).or_default().push((pid, minutes));
        }
        if self.latest.get(team) == Some(&game) {
            self.sitting.entry(team.to_string()).or_default().push(Member {
                player_id: pid,
                established: minutes,
                usage,
                streak,
                pre,
            });
        }
    }

    /// The regulars' minutes missing from that game, as they count for `pid`.
    fn vacated_for(&self, pid: i64, key: &(String, usize), positions: &Positions) -> f64 {
        if positions.lift == 0.0 {
            return self.vacated.get(key).copied().unwrap_or(0.0);
        }
        let mut total = 0.0;
        for &(teammate, minutes) in self.away.get(key).map_or(&[][..], Vec::as_slice) {
            total += minutes * positions.weight(pid, teammate);
        }
        total
    }
}

/// The season so far, with every game filed under who was missing from it.
///
/// A player is on a team's roster on a night when his nearest games around it are for that team.
/// `teams` says where a player is now when the box scores cannot (a projected player who has not
/// played yet, or one traded since his last game), in the order the profiles were read; without it
/// a player belongs to the team he last played for. `positions` weighs each missing regular's
/// minutes by how close he plays to the player they are counted for.
///
/// `finished` are the games of `as_of` itself that are over (their lines are in): they count as
/// played, and their teams' remaining games start after `as_of`. So a team's outlook moves on the
/// moment its game ends, to what it would be the next morning. Empty, the day's games are all
/// still ahead.
#[allow(clippy::too_many_arguments)]
pub fn build_morning(
    lines: &[BoxLine],
    priors: &HashMap<i64, Prior>,
    ahead: &HashMap<String, Vec<NaiveDate>>,
    as_of: NaiveDate,
    teams: &IndexMap<i64, String>,
    ages: &HashMap<i64, f64>,
    positions: &Positions,
    finished: &HashSet<String>,
) -> Morning {
    let mut played: Vec<&BoxLine> = lines
        .iter()
        .filter(|l| l.game_date < as_of || (l.game_date == as_of && finished.contains(&l.game_id)))
        .collect();
    played.sort_by(|a, b| (a.game_date, &a.game_id, a.player_id).cmp(&(b.game_date, &b.game_id, b.player_id)));
    // the teams whose game of `as_of` is over: a team plays once a day
    let done: HashSet<String> = played.iter().filter(|l| l.game_date == as_of).map(|l| l.team.clone()).collect();

    // each team's games in order, and each player's games in order
    let mut team_games: IndexMap<String, Vec<(NaiveDate, String)>> = IndexMap::new();
    for l in &played {
        team_games.entry(l.team.clone()).or_default();
    }
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    for l in &played {
        if seen.insert((&l.team, &l.game_id)) {
            team_games[l.team.as_str()].push((l.game_date, l.game_id.clone()));
        }
    }
    let mut number: HashMap<(&str, &str), usize> = HashMap::new();
    for (team, games) in &team_games {
        for (i, (_d, game_id)) in games.iter().enumerate() {
            number.insert((team.as_str(), game_id.as_str()), i);
        }
    }
    let mut by_player: IndexMap<i64, Vec<&BoxLine>> = IndexMap::new();
    for l in &played {
        by_player.entry(l.player_id).or_default().push(l);
    }
    let num = |l: &BoxLine| number[&(l.team.as_str(), l.game_id.as_str())];

    let mut abs = Absences {
        latest: team_games.iter().map(|(t, g)| (t.clone(), g.len() - 1)).collect(),
        vacated: HashMap::new(),
        vacated_usage: HashMap::new(),
        away: HashMap::new(),
        sitting: IndexMap::new(),
    };

    let mut finals: HashMap<i64, (f64, f64)> = HashMap::new(); // established minutes and usage now
    let mut home: IndexMap<i64, String> = IndexMap::new(); // the team he is on this morning
    let mut since: HashMap<i64, i64> = HashMap::new(); // that team's games since he last played
    let mut returned: HashMap<i64, (i64, i64)> = HashMap::new(); // games missed before his latest return, games played since
    for (&pid, games) in &by_player {
        let prior = priors.get(&pid);
        let pm = prior.map(|p| p.minutes);
        let pu = prior.map(|p| p.usage());
        let mut n = 0usize;
        let (mut msum, mut usum) = (0.0f64, 0.0f64);
        let mut before: Vec<(f64, f64)> = Vec::with_capacity(games.len());
        for l in games {
            before.push((established(msum, n, pm), established(usum, n, pu)));
            n += 1;
            msum += l.minutes;
            usum += usage_of(&l.stats);
        }
        let fin = (established(msum, n, pm), established(usum, n, pu));
        finals.insert(pid, fin);

        let first = games[0];
        let g0 = num(first);
        if let (Some(pm), Some(pu)) = (pm, pu) {
            // before his first game: out for his team from its opener
            for game in 0..g0 {
                abs.absent(&first.team, game, pid, pm, pu, game as i64 + 1, true);
            }
        }
        for i in 1..games.len() {
            let (a, b) = (games[i - 1], games[i]);
            let (ga, gb) = (num(a), num(b));
            let (est, use_) = before[i];
            let mut missed = 0i64;
            if a.team == b.team {
                for game in ga + 1..gb {
                    missed += 1;
                    abs.absent(&b.team, game, pid, est, use_, (game - ga) as i64, false);
                }
            } else {
                // traded between the two: out for the old team until he plays for the new one
                let old = &team_games[a.team.as_str()];
                for (game, (day, _)) in old.iter().enumerate().skip(ga + 1) {
                    if *day >= b.game_date {
                        break;
                    }
                    missed += 1;
                    abs.absent(&a.team, game, pid, est, use_, (game - ga) as i64, false);
                }
            }
            if missed > 0 {
                returned.insert(pid, (missed, (games.len() - i) as i64));
            }
        }

        let last = games[games.len() - 1];
        let gl = num(last);
        let (est, use_) = fin;
        let now = match teams.get(&pid) {
            Some(t) if !t.is_empty() => t.clone(),
            _ => last.team.clone(),
        };
        if now == last.team {
            for game in gl + 1..team_games[last.team.as_str()].len() {
                abs.absent(&last.team, game, pid, est, use_, (game - gl) as i64, false);
            }
            since.insert(pid, (abs.latest[last.team.as_str()] - gl) as i64);
        } else {
            // moved since his last game: out for the new team's games since then
            let mut missed = 0i64;
            if let Some(games_now) = team_games.get(now.as_str()) {
                for (game, (day, _)) in games_now.iter().enumerate() {
                    if *day > last.game_date {
                        missed += 1;
                        abs.absent(&now, game, pid, est, use_, missed, false);
                    }
                }
            }
            since.insert(pid, missed);
        }
        home.insert(pid, now);
    }

    // projected players who have not played yet: out for every game of the team they are on
    let mut waiting: IndexMap<i64, String> = IndexMap::new();
    for (&pid, team) in teams {
        let Some(prior) = priors.get(&pid) else { continue };
        if by_player.contains_key(&pid) || !team_games.contains_key(team.as_str()) {
            continue;
        }
        waiting.insert(pid, team.clone());
        for game in 0..team_games[team.as_str()].len() {
            abs.absent(team, game, pid, prior.minutes, prior.usage(), game as i64 + 1, true);
        }
    }

    let mut rosters: IndexMap<String, Vec<Member>> = team_games.keys().map(|t| (t.clone(), Vec::new())).collect();
    for (pid, team) in &home {
        let fin = finals[pid];
        if since[pid] == 0 && fin.0 >= REGULAR_MINUTES {
            if let Some(members) = rosters.get_mut(team.as_str()) {
                members.push(Member { player_id: *pid, established: fin.0, usage: fin.1, streak: 0, pre: false });
            }
        }
    }
    for (team, members) in &abs.sitting {
        let keep: Vec<Member> = members
            .iter()
            .filter(|m| {
                m.established >= REGULAR_MINUTES
                    && home.get(&m.player_id).or_else(|| waiting.get(&m.player_id)).map(|t| t.as_str())
                        == Some(team.as_str())
            })
            .cloned()
            .collect();
        rosters[team.as_str()].extend(keep);
    }

    let mut players: IndexMap<i64, PlayerState> = IndexMap::new();
    for (&pid, games) in &by_player {
        let team = &home[&pid];
        let team_played = team_games.get(team.as_str()).map_or(0, |g| g.len()) as i64;
        let mut state =
            PlayerState::new(pid, team, priors.get(&pid), ages.get(&pid).copied(), since[&pid], team_played);
        (state.gap, state.back) = returned.get(&pid).copied().unwrap_or_default();
        for (i, l) in games.iter().enumerate() {
            let key = (l.team.clone(), num(l));
            let after = team_games[l.team.as_str()].get(key.1 + 1);
            let next = games.get(i + 1);
            // not one for a player traded that day: he had no second night to play
            let stayed = next.map_or(team, |next| &next.team) == &l.team;
            if let Some((_, game_id)) = after.filter(|(day, _)| stayed && (*day - l.game_date).num_days() == 1) {
                state.nights.0 += 1;
                state.nights.1 += i64::from(next.is_some_and(|next| next.game_id == *game_id));
            }
            state.minutes.push(l.minutes);
            state.vacated.push(abs.vacated_for(pid, &key, positions));
            state.vacated_usage.push(abs.vacated_usage.get(&key).copied().unwrap_or(0.0));
            state.current.push(&l.team == team);
            state.lines.push(l.stats);
            for k in 0..12 {
                state.totals[k] += l.stats[k];
            }
            state.total_minutes += l.minutes;
        }
        players.insert(pid, state);
    }
    for (&pid, team) in &waiting {
        let played_games = team_games[team.as_str()].len() as i64;
        let mut state =
            PlayerState::new(pid, team, priors.get(&pid), ages.get(&pid).copied(), played_games, played_games);
        state.pre = true;
        players.insert(pid, state);
    }

    let ahead = ahead
        .iter()
        .map(|(team, days)| {
            let mut days: Vec<NaiveDate> =
                days.iter().copied().filter(|d| *d > as_of || (*d == as_of && !done.contains(team))).collect();
            days.sort();
            (team.clone(), days)
        })
        .collect();
    let last = team_games.iter().filter_map(|(team, games)| Some((team.clone(), games.last()?.0))).collect();
    Morning { as_of, players, rosters, ahead, last, positions: positions.clone() }
}

// ---- games ----------------------------------------------------------------------------------------

/// How far his chances sit from his bucket's, as a factor: the share of games players like him
/// play once back, leaned on his projected games and on how many of this season's he has played.
pub fn play_lean(state: &PlayerState, coeffs: &Coefficients) -> f64 {
    let b = if state.pre { PRE_DEBUT } else { bucket(state.streak) };
    let q = coeffs.played_once_back[b];
    let Some(prior) = &state.prior else { return 1.0 };
    if q <= 0.0 {
        return 1.0;
    }
    let attended = if state.n() >= 5 && b == 0 {
        state.n() as f64 / state.team_played.max(1) as f64
    } else {
        coeffs.mean_attendance
    };
    // Projected games unknown (an ESPN projection can carry none): no lean either way
    let share = prior.share().unwrap_or(coeffs.mean_prior_share);
    let lean = coeffs.lean_prior_share * (share - coeffs.mean_prior_share)
        + coeffs.lean_attendance * (attended - coeffs.mean_attendance);
    clamp(q + lean, MIN_PLAY_SHARE, MAX_PLAY_SHARE) / q
}

/// Game index -> the fitted chance his verdicts give that game: each verdict speaks for his team's
/// first game on or after its date (today's at the earliest), and a later verdict for the same game
/// replaces an earlier one, whatever its status. One with no fitted chance says nothing more.
pub fn status_games(
    status: Option<&[(NaiveDate, Option<f64>)]>,
    days: &[NaiveDate],
    as_of: Option<NaiveDate>,
) -> HashMap<usize, f64> {
    let mut at: HashMap<usize, Option<f64>> = HashMap::new();
    for (day, chance) in status.unwrap_or_default() {
        let start = as_of.map_or(*day, |a| (*day).max(a));
        let i = days.partition_point(|d| *d < start);
        if i < days.len() {
            at.insert(i, *chance);
        }
    }
    at.into_iter().filter_map(|(i, chance)| chance.map(|c| (i, c))).collect()
}

/// The value at `x` of the straight lines through `points` (rising), level past either end.
fn between(points: impl Iterator<Item = (f64, f64)>, x: f64) -> f64 {
    let mut last: Option<(f64, f64)> = None;
    for (to, high) in points {
        match last {
            None if x <= to => return high,
            Some((from, low)) if x < to => return low + (high - low) * (x - from) / (to - from),
            _ => last = Some((to, high)),
        }
    }
    last.map_or(0.0, |(_, level)| level)
}

/// A player's chances as a share of a regular's, by the minutes he has been playing (`BenchShare`):
/// straight lines between the fitted points, level past either end. 1 for a player with no game yet.
pub fn play_share(minutes: Option<f64>, coeffs: &Coefficients) -> f64 {
    match minutes {
        Some(minutes) if !coeffs.role_shares.is_empty() => between(coeffs.role_shares.iter().copied(), minutes),
        _ => 1.0,
    }
}

/// `play_share` in each of his team's remaining games. Whether he is in the rotation tonight is read
/// off his newest games when there is a near memory, and off the season's further out, the near
/// share's part halving every `half_life` games.
#[derive(Clone, Copy, Debug)]
pub struct BenchShare {
    season: f64,
    near: Option<f64>,
    half_life: f64,
}

impl BenchShare {
    /// A regular's, and that of a player with no game yet.
    pub const FULL: BenchShare = BenchShare { season: 1.0, near: None, half_life: 0.0 };

    pub fn of(role: Option<&Role>, coeffs: &Coefficients) -> BenchShare {
        BenchShare {
            season: play_share(role.map(|role| role.base), coeffs),
            near: role.and_then(|role| role.near).map(|near| play_share(Some(near.base), coeffs)),
            half_life: coeffs.near_memory_half_life,
        }
    }

    /// In his team's `game`-th remaining game (0: the next).
    pub fn at(&self, game: usize) -> f64 {
        match self.near {
            Some(near) => self.season + (near - self.season) * pyfloat::pow(0.5, game as f64 / self.half_life),
            None => self.season,
        }
    }
}

/// Which of a team's remaining games are the second night of a back-to-back. `last` is the day of its
/// latest game.
pub fn second_nights(days: &[NaiveDate], last: Option<NaiveDate>) -> Vec<bool> {
    let before = std::iter::once(last).chain(days.iter().copied().map(Some));
    before.zip(days).map(|(before, day)| before.is_some_and(|before| (*day - before).num_days() == 1)).collect()
}

/// A player's chances on the second night of a back-to-back, as a share of another night's: by the
/// minutes he has been playing, lower for an older regular and for one who is still `out`, then off
/// what he has done himself (`nights`, as `PlayerState::nights`), set against how often he would have
/// played any other game. 1 for a player with no game yet.
pub fn second_night_share(
    minutes: Option<f64>,
    lean: f64,
    age: Option<f64>,
    out: bool,
    nights: (i64, i64),
    coeffs: &Coefficients,
) -> f64 {
    let second = &coeffs.second_nights;
    let Some(minutes) = minutes.filter(|_| !second.minutes.is_empty()) else { return 1.0 };
    let regular = pyfloat::min(minutes / REGULAR_MINUTES, 1.0);
    let mut share = between(second.minutes.iter().copied().zip(second.shares.iter().copied()), minutes);
    if let Some(age) = age {
        share -= second.age * regular * (age - SECOND_NIGHT_AGE) / 10.0;
    }
    if out {
        share -= second.out * regular;
    }
    let usual = pyfloat::min(coeffs.plays[0][1] * lean, MAX_PLAY_CHANCE) * play_share(Some(minutes), coeffs);
    let (had, played) = (nights.0 as f64, nights.1 as f64);
    pyfloat::max((second.own * share + played) / (second.own + had * usual), 0.0)
}

/// The return curve a player is on. One ruled out of the next game is on that of a player who has
/// missed one more, and one a note has out before the box scores can on that of one missed.
pub(crate) fn absence_bucket(streak: i64, pre: bool, known: Option<&Availability>) -> usize {
    if pre {
        PRE_DEBUT
    } else if known.is_some_and(|k| k.out_next) {
        bucket(streak + 1)
    } else if known.is_some_and(|k| k.out_now) {
        bucket(streak.max(1))
    } else {
        bucket(streak)
    }
}

/// The share of his team's games a player on curve `b` plays once he is back.
fn once_back(b: usize, lean: f64, coeffs: &Coefficients, share: f64) -> f64 {
    pyfloat::min(coeffs.played_once_back[b] * lean, MAX_PLAY_CHANCE) * share
}

/// How many of his team's games in a row he has missed going into the next one; `None` when he is
/// not out: he played the last one, and nothing says he is out now or ruled out of the next.
fn games_missed(streak: i64, pre: bool, known: Option<&Availability>) -> Option<i64> {
    if pre || streak > 0 {
        return Some(streak);
    }
    let known = known?;
    if known.out_now {
        Some(1)
    } else {
        known.out_next.then_some(0)
    }
}

/// A regular's chance to play his team's next game when no status puts it in doubt, by how many games
/// he has just missed (`b`, his bucket) and what the injury reports have said: he is named available,
/// his team filed and he is not on the report, he was out and it has not filed, or he missed the last
/// game without ever being on one. `None` where they say nothing the curve does not.
pub fn word_chance(b: usize, word: Option<&Word>, coeffs: &Coefficients) -> Option<f64> {
    let words = &coeffs.words;
    let by = match word_said(b, word?)? {
        Told::Available => &words.available,
        Told::Quiet => &words.quiet,
        Told::Cleared => &words.cleared,
        Told::Carried => &words.carried,
    };
    by.get(b).copied().flatten()
}

/// What the injury reports come to for a player: which of the coefficients' `words` speaks for him.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    Available,
    Quiet,
    Cleared,
    Carried,
}

/// Which word speaks for a player on curve `b`; `None` where the curve alone does.
pub fn word_said(b: usize, word: &Word) -> Option<Told> {
    if b >= PRE_DEBUT {
        None
    } else if word.available {
        Some(Told::Available)
    } else if b > 0 && !word.was_out {
        Some(Told::Quiet)
    } else if word.filed {
        Some(Told::Cleared)
    } else {
        (b > 0).then_some(Told::Carried)
    }
}

/// The chance he plays each of his team's remaining games.
///
/// `lean` scales his bucket's curve (1: the bucket's own), and `share` is his part of a regular's chances
/// in each game (`play_share`). A player ruled out of the next game misses it for certain, and from the one
/// after is a player who has missed one more. For a player who is out, a known return date replaces the
/// curve: nothing before it, the share he plays once back from it. One off ESPN's list is softer on both
/// sides of the day (`ListedReturns::share`). One that has passed while he is still out is no longer believed. A note can say he is out when the box scores cannot yet (hurt last night): he
/// is then a player who has missed a game. A game his verdicts give a status with a chance (`status_games`)
/// takes that chance, unless he misses it for certain.
///
/// With no status for the next game its chance is read off `word`, unless a note already says he is out
/// (`word_chance`). Whichever of the two gives it, the games after follow it part of the way: the gap
/// between that chance and the curve's own closes by half every `words.half_life` games. A healthy player
/// with no status is the exception, since a report without him says nothing about next week.
///
/// `second` marks the second nights of a back-to-back, and `night` is his share of his chances on one. It
/// holds for a chance read off the curve or off a return date. Once a status or the reports have spoken for
/// a game, his team has said whether he rests; and a player who was out of the last game and whose team has
/// not filed yet plays as little as on a second night already (a share on top made it worse: Brier 0.1179
/// to 0.1207 on 3,402 second nights of 2021 to 2025).
#[allow(clippy::too_many_arguments)]
pub fn play_chances(
    streak: i64,
    pre: bool,
    days: &[NaiveDate],
    lean: f64,
    coeffs: &Coefficients,
    known: Option<&Availability>,
    as_of: Option<NaiveDate>,
    status: Option<&[(NaiveDate, Option<f64>)]>,
    word: Option<&Word>,
    share: BenchShare,
    second: &[bool],
    night: f64,
) -> Vec<f64> {
    if known.is_some_and(|k| k.out_for_season) {
        return vec![0.0; days.len()];
    }
    let b = absence_bucket(streak, pre, known);
    let out_now = games_missed(streak, pre, known).is_some();
    let shift = usize::from(known.is_some_and(|k| k.out_next));
    let mut back_on = if out_now { known.and_then(|k| k.return_date) } else { None };
    if let (Some(back), Some(as_of)) = (back_on, as_of) {
        if back < as_of {
            back_on = None;
        }
    }
    let listed = known.is_some_and(|k| k.listed);
    let curve = &coeffs.plays[b];
    let fitted = status_games(status, days, as_of);
    // the next game's chance where something nearer than the curve gives it, and how far the games
    // after it follow
    let mut first = fitted.get(&0).map(|chance| pyfloat::min(*chance, MAX_PLAY_CHANCE));
    let mut follow = first.is_some() && !pre;
    if first.is_none() && shift == 0 && !known.is_some_and(|k| k.out_now) {
        if let Some(said) = word_chance(b, word, coeffs) {
            first = Some(pyfloat::min(said, MAX_PLAY_CHANCE) * share.at(0));
            follow = b > 0;
        }
    }
    let half_life = coeffs.words.half_life;
    let gap = match first {
        Some(first) if follow && half_life != 0.0 => {
            first - pyfloat::min(curve[1] * lean, MAX_PLAY_CHANCE) * share.at(0)
        }
        _ => 0.0,
    };
    days.iter()
        .enumerate()
        .map(|(i, day)| {
            let k = i + 1;
            // the games he misses for certain: the one he is ruled out of, and any before a note's return date
            if (shift == 1 && k == 1) || back_on.is_some_and(|back| *day < back && !listed) {
                0.0
            } else if let Some(chance) = fitted.get(&i) {
                pyfloat::min(*chance, MAX_PLAY_CHANCE)
            } else if let (1, Some(first), None) = (k, first, back_on) {
                first
            } else {
                let mut chance = if let Some(back) = back_on {
                    let believed = if listed { coeffs.listed_returns.share((*day - back).num_days()) } else { 1.0 };
                    once_back(b, lean, coeffs, share.at(i)) * believed
                } else {
                    pyfloat::min(curve[(k - shift).min(HORIZON)] * lean, MAX_PLAY_CHANCE) * share.at(i)
                };
                if back_on.is_none() && gap != 0.0 {
                    let followed = chance + gap * 0.5f64.powf((k - 1) as f64 / half_life);
                    chance = pyfloat::min(pyfloat::max(followed, 0.0), MAX_PLAY_CHANCE);
                }
                // neither the curve nor a return date knows which night it is
                if second.get(i) == Some(&true) {
                    chance = pyfloat::min(chance * night, MAX_PLAY_CHANCE);
                }
                chance
            }
        })
        .collect()
}

// ---- role and skill -----------------------------------------------------------------------------------

/// Minutes gained per vacated minute: full for a bench player, nearly none at 34 a night.
fn situation_slope(minutes: f64, slope: f64) -> f64 {
    slope * clamp((34.0 - minutes) / 16.0, 0.15, 1.0)
}

/// The situation slope for his team's `game`-th remaining game (0: the next; `None`: the
/// season's): the near slope, fading to the season's, its extra counting half every
/// `near_half_life` games.
pub fn game_slope(coeffs: &Coefficients, game: Option<usize>) -> f64 {
    let s = coeffs.situation_slope;
    match (game, coeffs.near_slope) {
        (Some(game), Some(near)) if coeffs.near_half_life != 0.0 => {
            s + (near - s) * pyfloat::pow(0.5, game as f64 / coeffs.near_half_life)
        }
        _ => s,
    }
}

/// The projection's weight on minutes, in games, for his team's `game`-th remaining game (0: the
/// next; `None`: the season's): the near weight, growing back to the season's, half of the gap
/// closing every `near_prior_half_life` games.
pub fn game_prior_games(coeffs: &Coefficients, game: Option<usize>) -> f64 {
    let k = coeffs.minutes_prior_games;
    match (game, coeffs.near_prior_games) {
        (Some(game), Some(near)) if coeffs.near_prior_half_life != 0.0 => {
            k + (near - k) * pyfloat::pow(0.5, game as f64 / coeffs.near_prior_half_life)
        }
        _ => k,
    }
}

/// His minutes over the games he has played, the newer ones counting for more.
#[derive(Clone, Copy, Debug)]
pub struct Recent {
    /// Minutes a game.
    pub base: f64,
    /// How many games that is worth.
    pub weight: f64,
    /// Vacated minutes in the games it came from for his current team, weighted the same.
    pub seen: f64,
    /// How many games that is worth.
    pub here: f64,
}

impl Recent {
    /// The two read as one, `share` of it this one's: each game counts what the two make of it.
    fn beside(&self, other: &Recent, share: f64) -> Recent {
        let (ours, theirs) = (share * self.weight, (1.0 - share) * other.weight);
        let (here, there) = (share * self.here, (1.0 - share) * other.here);
        let weight = ours + theirs;
        let seen = if here + there > 0.0 { (here * self.seen + there * other.seen) / (here + there) } else { 0.0 };
        Recent { base: (ours * self.base + theirs * other.base) / weight, weight, seen, here: here + there }
    }
}

/// His minutes this season, as the role part reads them.
#[derive(Clone, Debug)]
pub struct Role {
    /// Recent minutes a game.
    pub base: f64,
    /// How many games that is worth.
    pub weight: f64,
    /// Vacated minutes in the games it came from, weighted the same.
    pub seen: f64,
    /// Minutes gained per vacated minute, at the season's slope.
    pub slope: f64,
    /// The projection's minutes.
    pub prior: f64,
    /// His share of the pooled slope (`situation_slope` at 1).
    pub shape: f64,
    /// His own games' covariance and variance, when they count.
    pub own: Option<(f64, f64)>,
    /// How long the pooled slope outweighs them.
    pub ridge: f64,
    /// The same games as his team's next one reads them, when it leans on the newest more.
    pub near: Option<Recent>,
    /// `seen`'s games, weighted (`Recent::here`).
    pub here: f64,
}

impl Role {
    /// His games as his team's `game`-th remaining game reads them (0: the next; `None`: the
    /// season's): the near memory, its share halving every `near_memory_half_life` games and smaller
    /// the more he usually plays. A regular's minutes come back to his usual ones, where one off the
    /// bench is in the rotation or out of it.
    pub fn recent(&self, coeffs: &Coefficients, game: Option<usize>) -> Recent {
        let season = Recent { base: self.base, weight: self.weight, seen: self.seen, here: self.here };
        match (game, &self.near) {
            (Some(game), Some(near)) => {
                let his = coeffs.near_memory_regular.map_or(1.0, |from| clamp(1.0 - self.usual() / from, 0.0, 1.0));
                near.beside(&season, his * pyfloat::pow(0.5, game as f64 / coeffs.near_memory_half_life))
            }
            _ => season,
        }
    }

    /// The minutes he usually plays: his recent ones, with the projection's worth five games more.
    pub fn usual(&self) -> f64 {
        (self.base * self.weight + ESTABLISHED_GAMES * self.prior) / (self.weight + ESTABLISHED_GAMES)
    }

    /// His slope at a pooled slope of `pooled` (`game_slope`): the season's gives `slope`.
    pub fn slope_at(&self, pooled: f64) -> f64 {
        if pooled == 0.0 {
            return 0.0;
        }
        let slope = pooled * self.shape;
        match self.own {
            Some((cov, var)) => (cov + self.ridge * slope) / (var + self.ridge),
            None => slope,
        }
    }
}

/// The minutes of a player with a game this season, a game counting half as much every `half` games
/// after it (0: every game the same).
fn recent_games(state: &PlayerState, half: f64) -> Recent {
    let n = state.n();
    let weights: Vec<f64> =
        if half != 0.0 { (0..n).map(|j| pyfloat::pow(0.5, (n - 1 - j) as f64 / half)).collect() } else { vec![1.0; n] };
    let weight = pyfloat::sum(weights.iter().copied());
    let base = pyfloat::sum(weights.iter().zip(&state.minutes).map(|(w, m)| w * m)) / weight;
    let current = || weights.iter().zip(&state.vacated).zip(&state.current).filter(|(_, &c)| c).map(|(wv, _)| wv);
    let here = pyfloat::sum(current().map(|(w, _)| *w));
    let seen = if here > 0.0 { pyfloat::sum(current().map(|(w, v)| w * v)) / here } else { 0.0 };
    Recent { base, weight, seen, here }
}

/// `None` for a player with no game this season.
pub fn role_of(state: &PlayerState, coeffs: &Coefficients) -> Option<Role> {
    if state.n() == 0 {
        return None;
    }
    let season = recent_games(state, coeffs.minutes_half_life);
    let near = coeffs.near_memory.filter(|_| coeffs.near_memory_half_life != 0.0).map(|half| recent_games(state, half));
    let Recent { base, weight, seen, here } = season;
    let prior = state.prior.as_ref().map_or(base, |p| p.minutes);
    let games_here = state.current.iter().filter(|&&c| c).count();
    if games_here == 0 || (coeffs.situation_slope == 0.0 && coeffs.near_slope.unwrap_or(0.0) == 0.0) {
        let own = None;
        return Some(Role { base, weight, seen: 0.0, here, slope: 0.0, prior, shape: 0.0, own, ridge: 0.0, near });
    }
    let shape = situation_slope((base * weight + ESTABLISHED_GAMES * prior) / (weight + ESTABLISHED_GAMES), 1.0);
    let mut own = None;
    if coeffs.own_slope_ridge != 0.0 && games_here >= 6 {
        let vs: Vec<f64> = state.vacated.iter().zip(&state.current).filter(|(_, &c)| c).map(|(&v, _)| v).collect();
        let ms: Vec<f64> = state.minutes.iter().zip(&state.current).filter(|(_, &c)| c).map(|(&m, _)| m).collect();
        let v_mean = pyfloat::sum(vs.iter().copied()) / vs.len() as f64;
        let m_mean = pyfloat::sum(ms.iter().copied()) / ms.len() as f64;
        let cov = pyfloat::sum(vs.iter().zip(&ms).map(|(v, m)| (v - v_mean) * (m - m_mean)));
        let var = pyfloat::sum(vs.iter().map(|v| pyfloat::pow(v - v_mean, 2.0)));
        own = Some((cov, var));
    }
    let mut role =
        Role { base, weight, seen, here, slope: 0.0, prior, shape, own, ridge: coeffs.own_slope_ridge, near };
    role.slope = role.slope_at(coeffs.situation_slope);
    Some(role)
}

/// His minutes in a game where `missing` minutes of the team's other regulars are expected to be
/// out (net of the league-wide drift; `None` for "as in his games so far"). `game` is which of his
/// team's remaining games it is (0: the next), for the slope that fades from the near one
/// (`game_slope`), the projection's weight that grows back from the near one (`game_prior_games`)
/// and the memory that lengthens from the near one (`Role::recent`); `None` reads the season's of all.
pub fn minutes_for(
    role: Option<&Role>,
    state: &PlayerState,
    missing: Option<f64>,
    coeffs: &Coefficients,
    game: Option<usize>,
) -> f64 {
    let Some(role) = role else {
        return state.prior.as_ref().map_or(0.0, |p| p.minutes);
    };
    let slope = match game {
        Some(_) => role.slope_at(game_slope(coeffs, game)),
        None => role.slope,
    };
    let recent = role.recent(coeffs, game);
    let moved = match missing {
        Some(m) if slope != 0.0 => slope * (m - recent.seen),
        _ => 0.0,
    };
    let k = game_prior_games(coeffs, game);
    clamp(((recent.base + moved) * recent.weight + k * role.prior) / (recent.weight + k), 0.0, MAX_MINUTES)
}

/// The share of his minutes a player is short of in his first game back, by the minutes he usually
/// plays and the team games he has missed. `pre`: he has not
/// played this season, and how many games that is does not matter.
fn return_depth(minutes: f64, missed: i64, pre: bool, coeffs: &Coefficients) -> f64 {
    let ramp = &coeffs.returning;
    if ramp.minutes.is_empty() || missed < 1 {
        return 0.0;
    }
    let at = |short: &[f64]| between(ramp.minutes.iter().copied().zip(short.iter().copied()), minutes);
    if pre {
        return at(&ramp.debut);
    }
    let (one, long) = (at(&ramp.one), at(&ramp.long));
    long + (one - long) * pyfloat::pow(0.5, (missed - 1) as f64 / ramp.half_life)
}

/// The share of his minutes he is expected to be short of in each of his team's remaining games, if
/// he plays it, because he is coming back from an absence.
///
/// `missed` is the games he has missed going into the next one (`games_missed`) and `again` the
/// share he plays once back (`once_back`). While he is out nobody knows which game is his first back,
/// so each game is every return the chances allow, weighed by how likely it is: he comes back in that
/// game, or he came back in an earlier one and has played some since, each of which leaves the fade's
/// share of it. A game he is less likely to play than a player who is back (a status says so) wears
/// off that much less. A player who is back already (`missed` is `None`) has what is left of his latest
/// absence. A game he has no chance of playing is nobody's first back: it is short of nothing, and he
/// is as far from his usual minutes after it as before.
pub fn return_ramp(
    state: &PlayerState,
    role: Option<&Role>,
    chances: &[f64],
    missed: Option<i64>,
    again: f64,
    coeffs: &Coefficients,
) -> Vec<f64> {
    let ramp = &coeffs.returning;
    if ramp.minutes.is_empty() {
        return vec![0.0; chances.len()];
    }
    let usual = role.map(Role::usual).or(state.prior.as_ref().map(|p| p.minutes)).unwrap_or(0.0);
    let fade = if state.pre { ramp.debut_fade } else { ramp.fade };
    // the chance he came back in an earlier game, and what he would still be short of
    let (missed, again, mut came, mut owed) = match missed {
        Some(missed) => (missed, again, 0.0, 0.0),
        None => {
            let left = return_depth(usual, state.gap, false, coeffs) * pyfloat::pow(fade, state.back as f64);
            (0, 1.0, 1.0, left)
        }
    };
    chances
        .iter()
        .enumerate()
        .map(|(i, &chance)| {
            let depth = return_depth(usual, missed + i as i64, state.pre, coeffs);
            // the share he plays of this game once back
            let plays_on = if again * came <= chance { again } else { chance / came };
            let first = pyfloat::min(pyfloat::max(chance - plays_on * came, 0.0), 1.0 - came);
            let plays = first + plays_on * came;
            let short = first * depth + plays_on * owed;
            owed = short * fade + (1.0 - plays_on) * owed;
            came += first;
            if plays > 0.0 {
                short / plays
            } else {
                0.0
            }
        })
        .collect()
}

/// The in-season development bucket for a player of `age`; `None` past 24.
pub fn development_bucket(age: Option<f64>) -> Option<&'static str> {
    let age = age?;
    [("u22", 22.0), ("u24", 24.0)].into_iter().find(|(_, limit)| age <= *limit).map(|(name, _)| name)
}

/// What `development` (bucket -> growth) multiplies the volumes of a player of `age` by.
fn development_of(age: Option<f64>, development: &HashMap<String, f64>) -> f64 {
    match development_bucket(age) {
        Some(name) => 1.0 + development.get(name).copied().unwrap_or(0.0),
        None => 1.0,
    }
}

/// Season totals with the twos split out: what the prior weights are counted against.
#[derive(Clone, Copy, Debug, Default)]
pub struct Totals {
    pub line: Line,
    pub min: f64,
    pub fg2m: f64,
    pub fg2a: f64,
}

impl Totals {
    fn with_twos(line: Line, min: f64) -> Self {
        Totals { line, min, fg2m: line[FGM] - line[FG3M], fg2a: line[FGA] - line[FG3A] }
    }

    /// Makes and attempts of the three shooting percentages, as `SHOOTING` orders them.
    fn shooting(&self, which: usize) -> (f64, f64) {
        match which {
            FG2 => (self.fg2m, self.fg2a),
            FG3 => (self.line[FG3M], self.line[FG3A]),
            _ => (self.line[FTM], self.line[FTA]),
        }
    }
}

/// The projection as season totals. A projection that gave no games is counted over a full season.
pub fn prior_totals(prior: &Prior) -> Totals {
    let games = pyfloat::max(prior.games.unwrap_or(SEASON_GAMES), 1.0);
    let mut line = [0.0; 12];
    for (k, v) in line.iter_mut().enumerate() {
        *v = prior.per_game[k] * games;
    }
    Totals::with_twos(line, prior.minutes * games)
}

/// His season's totals with the newer games counting for more: one counts half as much every `half`
/// games after it.
fn newest_totals(state: &PlayerState, half: f64) -> Totals {
    let fade = pyfloat::pow(0.5, 1.0 / half);
    let (mut line, mut min, mut weight) = ([0.0; 12], 0.0, 1.0);
    for (stats, minutes) in state.lines.iter().zip(&state.minutes).rev() {
        min += weight * minutes;
        line.iter_mut().zip(stats).for_each(|(sum, stat)| *sum += weight * stat);
        weight *= fade;
    }
    Totals::with_twos(line, min)
}

/// How the league has produced so far this season against its projections: what a projection's
/// per-minute volumes and percentages are multiplied by to sit at the league's level.
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    pub as_of: NaiveDate,
    /// Indexed as the line; only `VOLUME_KEYS` are read.
    pub volumes: Line,
    /// `FG2`, `FG3`, `FT`.
    pub shooting: [f64; 3],
}

/// How much of the near rates counts in a game on `day`, priced on `as_of`: all of them that day,
/// half as much every `half_life` days after it.
pub fn near_share(as_of: NaiveDate, day: NaiveDate, half_life: f64) -> f64 {
    pyfloat::pow(0.5, (day - as_of).num_days().max(0) as f64 / half_life)
}

/// The season's rates with `share` of the way to the near ones taken.
pub fn blend_rates(season: &Line, near: &Line, share: f64) -> Line {
    let mut out = [0.0; 12];
    for (k, v) in out.iter_mut().enumerate() {
        *v = season[k] + share * (near[k] - season[k]);
    }
    out
}

/// A percentage as the projection gives it, from few attempts partly the league's usual one.
fn prior_pct(prior: &Totals, which: usize) -> f64 {
    let (made, tried) = prior.shooting(which);
    (made + PCT_PAD * LEAGUE_PCT[which]) / (tried + PCT_PAD)
}

/// The league's level on the morning; `None` when the coefficients have no near rates. Where form is all
/// there is to them, a projection is at the level as it stands.
///
/// Every projected player's season so far, against what his projection says for the minutes he has
/// played, summed over the league: a stat the whole league is short of its projections in is one
/// they are high in, whoever they are about. The first nights say little, so the level counts half
/// at `near_level_minutes` of play.
pub fn league_level(morning: &Morning, coeffs: &Coefficients) -> Option<Level> {
    if coeffs.near_days() == 0.0 {
        return None;
    }
    if coeffs.near_rates_half_life == 0.0 {
        return Some(Level { as_of: morning.as_of, volumes: [1.0; 12], shooting: [1.0; 3] });
    }
    let (mut made, mut said) = ([0.0; 12], [0.0; 12]);
    let (mut hit, mut due) = ([0.0; 3], [0.0; 3]);
    let mut minutes = 0.0;
    for state in morning.players.values() {
        let Some(prior) = &state.prior else { continue };
        if state.n() == 0 {
            continue;
        }
        let season = Totals::with_twos(state.totals, state.total_minutes);
        let prior = prior_totals(prior);
        let prior_minutes = pyfloat::max(prior.min, 1.0);
        minutes += season.min;
        for &k in &VOLUME_KEYS {
            made[k] += season.line[k];
            said[k] += season.min * prior.line[k] / prior_minutes;
        }
        for which in 0..3 {
            let (s_made, s_tried) = season.shooting(which);
            let (p_made, p_tried) = prior.shooting(which);
            hit[which] += s_made;
            due[which] += s_tried * (p_made + PCT_PAD * LEAGUE_PCT[which]) / (p_tried + PCT_PAD);
        }
    }
    let counts = if minutes != 0.0 { minutes / (minutes + coeffs.near_level_minutes) } else { 0.0 };
    let level = |did: f64, says: f64| if says > 0.0 { 1.0 + counts * (did / says - 1.0) } else { 1.0 };
    let mut volumes = [1.0; 12];
    for &k in &VOLUME_KEYS {
        volumes[k] = level(made[k], said[k]);
    }
    let mut shooting = [1.0; 3];
    for (which, v) in shooting.iter_mut().enumerate() {
        *v = level(hit[which], due[which]);
    }
    Some(Level { as_of: morning.as_of, volumes, shooting })
}

/// His per-minute line at his usual share of the offense: this season's games against the
/// projection, a weight per stat. `generic` is the pool's projection totals, the prior of a player
/// nothing projects.
///
/// With the league's `level` they are his near rates, what he does now: the projection's part is
/// taken at that level, and a young player has the growth of tonight's game (`near_development`)
/// instead of the rest of the season's. His form comes on top: his newest games (`newest_totals`) count
/// once more, set against those rates as his season is against the projection.
pub fn rates_of(state: &PlayerState, coeffs: &Coefficients, generic: Option<&Totals>, level: Option<&Level>) -> Line {
    let season = Totals::with_twos(state.totals, state.total_minutes);
    let prior = match (&state.prior, generic) {
        (Some(p), _) => prior_totals(p),
        (None, Some(g)) => *g,
        (None, None) => season,
    };
    let prior_minutes = pyfloat::max(prior.min, 1.0);
    let now = level.is_some() && coeffs.near_rates_half_life != 0.0;
    let grow = development_of(state.age, if now { &coeffs.near_development } else { &coeffs.development });
    let form = level.filter(|_| coeffs.form_games != 0.0).map(|_| newest_totals(state, coeffs.form_games));
    let mut rate = [0.0; 12];
    for &k in &VOLUME_KEYS {
        let w = coeffs.volume_weights[k];
        let before = w * prior.line[k] / prior_minutes * level.map_or(1.0, |l| l.volumes[k]);
        rate[k] = (season.line[k] + before) / (season.min + w);
        if k != TOV {
            rate[k] *= grow;
        }
        if let Some(form) = &form {
            let w = w * coeffs.form_weight;
            rate[k] = (form.line[k] + w * rate[k]) / (form.min + w);
        }
    }
    if level.is_some() {
        // each stat has its own level, and a three is still a shot
        rate[FG3A] = pyfloat::min(rate[FG3A], rate[FGA]);
    }
    let fg2a = pyfloat::max(rate[FGA] - rate[FG3A], 0.0);
    let mut pct = [0.0; 3];
    for (which, p) in pct.iter_mut().enumerate() {
        let w = coeffs.shooting_weights[which];
        let before = prior_pct(&prior, which);
        let before = level.map_or(before, |l| pyfloat::min(before * l.shooting[which], 1.0));
        let (s_made, s_tried) = season.shooting(which);
        *p = (s_made + w * before) / (s_tried + w);
        if let Some(form) = &form {
            let (made, tried) = form.shooting(which);
            let w = w * coeffs.form_weight;
            *p = (made + w * *p) / (tried + w);
        }
    }
    let (fg2m, fg3m, ftm) = (fg2a * pct[FG2], rate[FG3A] * pct[FG3], rate[FTA] * pct[FT]);
    let mut out = [0.0; 12];
    out[PTS] = 2.0 * fg2m + 3.0 * fg3m + ftm;
    out[REB] = rate[REB];
    out[AST] = rate[AST];
    out[STL] = rate[STL];
    out[BLK] = rate[BLK];
    out[TOV] = rate[TOV];
    out[FGM] = fg2m + fg3m;
    out[FGA] = rate[FGA];
    out[FG3M] = fg3m;
    out[FG3A] = rate[FG3A];
    out[FTM] = ftm;
    out[FTA] = rate[FTA];
    out
}

fn mean_current(values: &[f64], current: &[bool]) -> Option<f64> {
    let here: Vec<f64> = values.iter().zip(current).filter(|(_, &c)| c).map(|(&v, _)| v).collect();
    if here.is_empty() {
        None
    } else {
        Some(pyfloat::sum(here.iter().copied()) / here.len() as f64)
    }
}

/// Possessions of the team's regulars missing from his games for his current team, a game.
pub fn usage_seen(state: &PlayerState) -> Option<f64> {
    mean_current(&state.vacated_usage, &state.current)
}

/// Minutes of the team's regulars missing from his games for his current team, a game.
pub fn vacated_seen(state: &PlayerState) -> Option<f64> {
    mean_current(&state.vacated, &state.current)
}

// ---- the projection ------------------------------------------------------------------------------------

/// One remaining game of his team's.
#[derive(Clone, Debug, PartialEq)]
pub struct GameAhead {
    pub day: NaiveDate,
    /// That he plays it.
    pub chance: f64,
    /// If he does.
    pub minutes: f64,
    /// His share of the offense against his usual one (1.0: as usual).
    pub usage: f64,
}

/// What each part of the model read, kept on the stored row for the reasons shown later.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "ProjectionParts")]
pub struct Parts {
    pub games_played: usize,
    pub season_minutes: Option<f64>,
    pub recent_minutes: Option<f64>,
    pub prior_minutes: Option<f64>,
    pub prior_games: Option<f64>,
    pub missing_so_far: Option<f64>,
    pub missing_ahead: Option<f64>,
    pub slope: Option<f64>,
    pub streak: i64,
    pub not_yet_played: bool,
    pub team_games_left: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<NotePart>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub known: Option<KnownPart>,
}

/// The season note whose role part was priced.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct NotePart {
    pub id: i64,
    pub kind: String,
    pub minutes: Option<f64>,
    pub usage: Option<f64>,
    pub until: Option<NaiveDate>,
    pub depends_on: Option<i64>,
    /// His team's games it covers.
    pub games: f64,
    /// The last day it is more likely than not still holding.
    pub through: Option<NaiveDate>,
}

/// What was known about his absence, and the note it was read from.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct KnownPart {
    pub out_next: bool,
    pub out_for_season: bool,
    pub return_date: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<i64>,
}

/// What a player does per minute now, and how fast it gives way to the season's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearRates {
    /// Per minute, at his usual share of the offense (`rates_of` at a level).
    pub rates: Line,
    /// Days ahead after which they count half.
    pub half_life: f64,
    /// The morning they are of.
    pub as_of: NaiveDate,
}

/// One player's live projection.
#[derive(Clone, Debug)]
pub struct Projection {
    pub player_id: i64,
    pub team: Option<String>,
    /// Games he is expected to play from here.
    pub games: f64,
    /// A game, when he plays.
    pub minutes: f64,
    /// When he plays.
    pub per_game: Line,
    /// Per minute over the season, at his usual share of the offense.
    pub rates: Line,
    /// What he does per minute now, when the coefficients have it.
    pub near: Option<NearRates>,
    pub games_ahead: Vec<GameAhead>,
    /// His minutes in each of `games_ahead` were every regular of his team available, as the role
    /// part and any note in force price them: what the absences around him add is the difference.
    /// A note that holds only while a teammate is out does not hold with every regular available.
    pub available_minutes: Vec<f64>,
    /// Such a note's teammate, and the minutes the note adds over the role part in each of
    /// `games_ahead`: that teammate's absence alone leaves them.
    pub noted_gain: Option<(i64, Vec<f64>)>,
    /// The share of his next game's minutes he is short of, coming back from an absence.
    pub short_next: f64,
    /// His recent minutes as his next game reads them, the newest first (`Role::recent`). `None`: no
    /// game this season.
    pub recent_next: Option<f64>,
    pub parts: Parts,
}

impl Projection {
    /// Per minute in a game on `day`: his near rates on the morning's own day, closing to the
    /// season's as the days go by.
    pub fn rates_on(&self, day: NaiveDate) -> Line {
        match &self.near {
            None => self.rates,
            Some(near) => blend_rates(&self.rates, &near.rates, near_share(near.as_of, day, near.half_life)),
        }
    }

    /// His line in one remaining game, if he plays it.
    pub fn game_line(&self, game: &GameAhead) -> Line {
        let rates = self.rates_on(game.day);
        let mut out = [0.0; 12];
        for (k, v) in out.iter_mut().enumerate() {
            *v = rates[k] * game.minutes * if USAGE_LINE[k] { game.usage } else { 1.0 };
        }
        out
    }

    /// Expected games and stat totals from `start` to `end`, both included.
    pub fn window(&self, start: NaiveDate, end: NaiveDate) -> (f64, Line) {
        let mut games = 0.0;
        let mut totals = [0.0; 12];
        for game in self.games_ahead.iter().filter(|g| start <= g.day && g.day <= end) {
            games += game.chance;
            let line = self.game_line(game);
            for k in 0..12 {
                totals[k] += game.chance * line[k];
            }
        }
        (games, totals)
    }
}

/// What a player's remaining games look like before any minutes are priced: the chance he plays
/// each, and the regulars' minutes and possessions expected to be missing around him, net of the
/// league-wide drift.
#[derive(Clone, Debug)]
pub struct Outlook {
    pub chances: Vec<f64>,
    pub missing: Vec<f64>,
    pub missing_usage: Vec<f64>,
    /// The share of his minutes he is short of in each, coming back from an absence (`return_ramp`).
    pub short: Vec<f64>,
    /// The league-wide drift taken out of `missing`: with every regular of his team available,
    /// `missing` would read minus this.
    pub drift: f64,
}

impl Outlook {
    pub fn games(&self) -> f64 {
        pyfloat::sum(self.chances.iter().copied())
    }

    /// `values` averaged over the games he is expected to play.
    pub fn average(&self, values: &[f64]) -> Option<f64> {
        let total = pyfloat::sum(self.chances.iter().copied());
        if total > 0.0 {
            Some(pyfloat::sum(self.chances.iter().zip(values).map(|(c, v)| c * v)) / total)
        } else if values.is_empty() {
            None
        } else {
            Some(pyfloat::sum(values.iter().copied()) / values.len() as f64)
        }
    }
}

pub(crate) fn days_of<'a>(morning: &'a Morning, state: &PlayerState) -> &'a [NaiveDate] {
    state.team.as_ref().and_then(|t| morning.ahead.get(t)).map_or(&[], |d| d.as_slice())
}

/// What has been said of one player on a morning.
#[derive(Clone, Copy, Default)]
pub struct Said<'a> {
    pub known: Option<&'a Availability>,
    pub status: Option<&'a Status>,
    pub word: Option<&'a Word>,
}

/// The part of a player's `Outlook` that is his alone: the chance he plays each of `days`, his team's
/// next games, and the share of his minutes he is short of in each.
pub fn own_games(
    morning: &Morning,
    state: &PlayerState,
    days: &[NaiveDate],
    said: Said,
    coeffs: &Coefficients,
) -> (Vec<f64>, Vec<f64>) {
    let (role, lean) = (role_of(state, coeffs), play_lean(state, coeffs));
    let share = BenchShare::of(role.as_ref(), coeffs);
    let second = second_nights(days, state.team.as_ref().and_then(|t| morning.last.get(t)).copied());
    let missed = games_missed(state.streak, state.pre, said.known);
    let minutes = role.as_ref().map(|role| role.base);
    let night = second_night_share(minutes, lean, state.age, missed.is_some(), state.nights, coeffs);
    let chances = play_chances(
        state.streak,
        state.pre,
        days,
        lean,
        coeffs,
        said.known,
        Some(morning.as_of),
        said.status.map(Vec::as_slice),
        said.word,
        share,
        &second,
        night,
    );
    let again = once_back(absence_bucket(state.streak, state.pre, said.known), lean, coeffs, share.at(0));
    let short = return_ramp(state, role.as_ref(), &chances, missed, again, coeffs);
    (chances, short)
}

/// Every player's `Outlook`, with the league-wide drift between the minutes expected to be missing
/// ahead and the minutes missing so far taken out.
pub fn outlooks(
    morning: &Morning,
    coeffs: &Coefficients,
    known: &HashMap<i64, Availability>,
    statuses: &HashMap<i64, Status>,
    words: &HashMap<i64, Word>,
) -> IndexMap<i64, Outlook> {
    // each team's regulars: the chance each misses each remaining game
    let mut team_missing: HashMap<&str, Vec<f64>> = HashMap::new();
    let mut team_usage: HashMap<&str, Vec<f64>> = HashMap::new();
    let mut own: HashMap<i64, (Vec<f64>, f64, f64)> = HashMap::new();
    // each team's regulars in roster order, with the chance each misses each game
    let mut regulars: HashMap<&str, Vec<Regular>> = HashMap::new();
    let positions = &morning.positions;
    for (team, absences) in regulars_absent(morning, coeffs, known, statuses, words) {
        let days = morning.ahead.get(team).map_or(0, Vec::len);
        let mut total = vec![0.0; days];
        let mut usage = vec![0.0; days];
        for (m, misses) in absences {
            for (i, miss) in misses.iter().enumerate() {
                total[i] += miss * m.established;
                usage[i] += miss * m.usage;
            }
            if positions.lift != 0.0 {
                regulars.entry(team).or_default().push((m.player_id, misses.clone(), m.established));
            }
            own.insert(m.player_id, (misses, m.established, m.usage));
        }
        team_missing.insert(team, total);
        team_usage.insert(team, usage);
    }

    // before the drift is taken out
    let mut raw: IndexMap<i64, Outlook> = IndexMap::new();
    for (&pid, state) in &morning.players {
        let days = days_of(morning, state);
        let said = Said { known: known.get(&pid), status: statuses.get(&pid), word: words.get(&pid) };
        let (chances, short) = own_games(morning, state, days, said, coeffs);
        let team = state.team.as_deref().unwrap_or("");
        let mut missing = team_missing.get(team).cloned().unwrap_or_else(|| vec![0.0; days.len()]);
        let mut usage = team_usage.get(team).cloned().unwrap_or_else(|| vec![0.0; days.len()]);
        if let Some((misses, est, use_)) = own.get(&pid) {
            if misses.len() == days.len() {
                missing = missing.iter().zip(misses).map(|(v, miss)| v - miss * est).collect();
                usage = usage.iter().zip(misses).map(|(u, miss)| u - miss * use_).collect();
            }
        }
        if positions.lift != 0.0 {
            missing = vec![0.0; days.len()];
            for (teammate, misses, minutes) in regulars.get(team).map_or(&[][..], Vec::as_slice) {
                if *teammate == pid || misses.len() != days.len() {
                    continue;
                }
                let w = positions.weight(pid, *teammate);
                for (i, miss) in misses.iter().enumerate() {
                    missing[i] += miss * minutes * w;
                }
            }
        }
        raw.insert(pid, Outlook { chances, missing, missing_usage: usage, short, drift: 0.0 });
    }

    // the league-wide drift, over players with a projection and a game for their team
    let mut gaps: Vec<f64> = Vec::new();
    let mut usage_gaps: Vec<f64> = Vec::new();
    for (pid, look) in &raw {
        let (missing, usage) = (&look.missing, &look.missing_usage);
        let state = &morning.players[pid];
        let (Some(seen), Some(seen_usage)) = (vacated_seen(state), usage_seen(state)) else { continue };
        if state.prior.is_none() || missing.is_empty() {
            continue;
        }
        let reach = missing.len().min(HORIZON);
        gaps.push(pyfloat::sum(missing[..reach].iter().copied()) / reach as f64 - seen);
        usage_gaps.push(pyfloat::sum(usage[..reach].iter().copied()) / reach as f64 - seen_usage);
    }
    let drift = if gaps.is_empty() { 0.0 } else { pyfloat::sum(gaps.iter().copied()) / gaps.len() as f64 };
    let drift_usage =
        if usage_gaps.is_empty() { 0.0 } else { pyfloat::sum(usage_gaps.iter().copied()) / usage_gaps.len() as f64 };

    for look in raw.values_mut() {
        look.missing.iter_mut().for_each(|v| *v -= drift);
        look.missing_usage.iter_mut().for_each(|u| *u -= drift_usage);
        look.drift = drift;
    }
    raw
}

/// A regular, the chance he misses each of his team's remaining games, and his established minutes.
type Regular = (i64, Vec<f64>, f64);

/// A team, and each of its regulars with the chance he misses each of its remaining games.
type TeamAbsences<'a> = (&'a str, Vec<(&'a Member, Vec<f64>)>);

/// Each team's regular minutes expected to be missing from each of its remaining games, regular by
/// regular (`vacancies`).
pub type Vacancies = HashMap<String, Vec<Vec<(i64, f64)>>>;

/// Each team's regulars, in roster order, with the chance each misses each of the team's remaining
/// games (`Morning::ahead`): read as regulars, with no lean and no share of their own but a second
/// night's.
fn regulars_absent<'a>(
    morning: &'a Morning,
    coeffs: &Coefficients,
    known: &HashMap<i64, Availability>,
    statuses: &HashMap<i64, Status>,
    words: &HashMap<i64, Word>,
) -> Vec<TeamAbsences<'a>> {
    morning
        .rosters
        .iter()
        .map(|(team, members)| {
            let days = morning.ahead.get(team).map_or(&[][..], |d| d.as_slice());
            let second = second_nights(days, morning.last.get(team).copied());
            let absences = members
                .iter()
                .map(|m| {
                    let him = &morning.players[&m.player_id];
                    let out = games_missed(m.streak, m.pre, known.get(&m.player_id)).is_some();
                    let night = second_night_share(Some(m.established), 1.0, him.age, out, him.nights, coeffs);
                    let chances = play_chances(
                        m.streak,
                        m.pre,
                        days,
                        1.0,
                        coeffs,
                        known.get(&m.player_id),
                        Some(morning.as_of),
                        statuses.get(&m.player_id).map(Vec::as_slice),
                        words.get(&m.player_id),
                        BenchShare::FULL,
                        &second,
                        night,
                    );
                    (m, chances.iter().map(|c| 1.0 - c).collect())
                })
                .collect();
            (team.as_str(), absences)
        })
        .collect()
}

/// Each team's regulars' minutes expected to be missing from each of its remaining games, regular
/// by regular: `(player, chance he misses it times his established minutes)`, the terms the role
/// part sums into `Outlook::missing`. Only the regulars with something missing are listed.
pub fn vacancies(
    morning: &Morning,
    coeffs: &Coefficients,
    known: &HashMap<i64, Availability>,
    statuses: &HashMap<i64, Status>,
    words: &HashMap<i64, Word>,
) -> Vacancies {
    regulars_absent(morning, coeffs, known, statuses, words)
        .into_iter()
        .map(|(team, absences)| {
            let days = morning.ahead.get(team).map_or(0, Vec::len);
            let mut games: Vec<Vec<(i64, f64)>> = vec![Vec::new(); days];
            for (m, misses) in absences {
                for (i, miss) in misses.iter().enumerate() {
                    let minutes = miss * m.established;
                    if minutes > 0.0 {
                        games[i].push((m.player_id, minutes));
                    }
                }
            }
            (team.to_string(), games)
        })
        .collect()
}

/// The pool's projections summed: the per-minute prior of a player nothing projects.
pub fn generic_prior(morning: &Morning) -> Option<Totals> {
    let mut total: Option<Totals> = None;
    for state in morning.players.values() {
        let Some(prior) = &state.prior else { continue };
        let t = prior_totals(prior);
        let sum = total.get_or_insert_with(Totals::default);
        for k in 0..12 {
            sum.line[k] += t.line[k];
        }
        sum.min += t.min;
        sum.fg2m += t.fg2m;
        sum.fg2a += t.fg2a;
    }
    total
}

/// His share of the offense in a game, against his usual one.
pub(crate) fn usage_factor(state: &PlayerState, missing_usage: Option<f64>, coeffs: &Coefficients) -> f64 {
    match (usage_seen(state), missing_usage) {
        (Some(seen), Some(missing)) if coeffs.usage_slope != 0.0 => 1.0 + coeffs.usage_slope * (missing - seen),
        _ => 1.0,
    }
}

/// A remaining game with a note's role part applied as far as it holds in it.
fn noted(game: &GameAhead, note: &RoleNote, hold: f64) -> GameAhead {
    let mut out = game.clone();
    if let Some(m) = note.minutes {
        out.minutes = hold * m + (1.0 - hold) * game.minutes;
    }
    if let Some(u) = note.usage {
        out.usage = hold * u + (1.0 - hold) * game.usage;
    }
    out
}

/// One player's projection. `note` is the role part of his season note in force, and
/// `teammate_chances` the chance the teammate it depends on plays each of `days`. `level` is the
/// league's on the morning (`league_level`): without it every game reads the season's rates.
#[allow(clippy::too_many_arguments)]
pub fn project_player(
    state: &PlayerState,
    outlook: &Outlook,
    days: &[NaiveDate],
    coeffs: &Coefficients,
    generic: Option<&Totals>,
    note: Option<&RoleNote>,
    teammate_chances: Option<&[f64]>,
    level: Option<&Level>,
) -> Projection {
    let role = role_of(state, coeffs);
    let rates = rates_of(state, coeffs, generic, None);
    let near = level.filter(|_| coeffs.near_days() != 0.0).map(|level| NearRates {
        rates: rates_of(state, coeffs, generic, Some(level)),
        half_life: coeffs.near_days(),
        as_of: level.as_of,
    });
    let n = days.len().min(outlook.chances.len()).min(outlook.missing.len()).min(outlook.missing_usage.len());
    let minutes_with = |missing: f64, i: usize| {
        minutes_for(role.as_ref(), state, Some(missing), coeffs, Some(i)) * (1.0 - outlook.short[i])
    };
    let mut ahead: Vec<GameAhead> = (0..n)
        .map(|i| GameAhead {
            day: days[i],
            chance: outlook.chances[i],
            minutes: minutes_with(outlook.missing[i], i),
            usage: usage_factor(state, Some(outlook.missing_usage[i]), coeffs),
        })
        .collect();
    // with every regular of his team available, `missing` reads minus the drift (game by game, as
    // the slope fades)
    let full: Vec<f64> = (0..n).map(|i| minutes_with(-outlook.drift, i)).collect();
    let mut available_minutes = full.clone();
    let mut noted_gain = None;
    let mut held: Vec<f64> = Vec::new();
    if let Some(note) = note {
        let game_days: Vec<NaiveDate> = ahead.iter().map(|g| g.day).collect();
        held = holds(note, &game_days, teammate_chances);
        let with_note: Vec<GameAhead> = ahead.iter().zip(&held).map(|(g, &h)| noted(g, note, h)).collect();
        if let Some(m) = note.minutes {
            match (note.depends_on, teammate_chances) {
                // it holds while that teammate is out, so not with every regular available: what it
                // adds over the role part is his absence's
                (Some(teammate), Some(_)) => {
                    let gain = with_note.iter().zip(&ahead).map(|(w, g)| w.minutes - g.minutes).collect();
                    noted_gain = Some((teammate, gain));
                }
                _ => available_minutes = held.iter().zip(&full).map(|(&h, &f)| h * m + (1.0 - h) * f).collect(),
            }
        }
        ahead = with_note;
    }
    // the minutes of a note replace the ramp's as far as it holds
    let by_note = note.filter(|note| note.minutes.is_some()).and(held.first()).copied().unwrap_or(0.0);
    let short_next = outlook.short.first().copied().unwrap_or(0.0) * (1.0 - by_note);
    let games = outlook.games();
    let weights: Vec<f64> = if games > 0.0 { outlook.chances.clone() } else { vec![1.0; ahead.len()] };
    let total = pyfloat::sum(weights.iter().copied());
    let mut out = Projection {
        player_id: state.player_id,
        team: state.team.clone(),
        games,
        minutes: 0.0,
        per_game: [0.0; 12],
        rates,
        near,
        games_ahead: ahead,
        available_minutes,
        noted_gain,
        short_next,
        recent_next: role.as_ref().map(|r| pyfloat::round(r.recent(coeffs, Some(0)).base, 1)),
        parts: Parts {
            games_played: 0,
            season_minutes: None,
            recent_minutes: None,
            prior_minutes: None,
            prior_games: None,
            missing_so_far: None,
            missing_ahead: None,
            slope: None,
            streak: 0,
            not_yet_played: false,
            team_games_left: 0,
            note: None,
            known: None,
        },
    };
    if !out.games_ahead.is_empty() && total > 0.0 {
        out.minutes = pyfloat::sum(weights.iter().zip(&out.games_ahead).map(|(w, g)| w * g.minutes)) / total;
        let lines: Vec<Line> = out.games_ahead.iter().map(|g| out.game_line(g)).collect();
        for k in 0..12 {
            out.per_game[k] = pyfloat::sum(weights.iter().zip(&lines).map(|(w, v)| w * v[k])) / total;
        }
    } else {
        // no game left on the calendar: his line as it stands
        out.minutes = minutes_for(role.as_ref(), state, None, coeffs, None);
        out.per_game = rates.map(|r| r * out.minutes);
    }
    let seen = vacated_seen(state);
    let n = state.n();
    out.parts = Parts {
        games_played: n,
        season_minutes: (n > 0).then(|| pyfloat::round(state.total_minutes / n as f64, 1)),
        recent_minutes: role.as_ref().map(|r| pyfloat::round(r.base, 1)),
        prior_minutes: state.prior.as_ref().map(|p| pyfloat::round(p.minutes, 1)),
        prior_games: state.prior.as_ref().and_then(|p| p.games).map(|g| pyfloat::round(g, 1)),
        missing_so_far: seen.map(|s| pyfloat::round(s, 1)),
        missing_ahead: (!outlook.missing.is_empty()).then(|| {
            // `average(...) or 0.0`: a zero of either sign reads as 0.0
            let avg = outlook.average(&outlook.missing).unwrap_or(0.0);
            pyfloat::round(if avg == 0.0 { 0.0 } else { avg }, 1)
        }),
        slope: role.as_ref().map(|r| pyfloat::round(r.slope, 3)),
        streak: state.streak,
        not_yet_played: state.pre,
        team_games_left: days.len(),
        note: None,
        known: None,
    };
    if let Some(note) = note {
        let through = out.games_ahead.iter().zip(&held).filter(|(_, &h)| h >= 0.5).map(|(g, _)| g.day).max();
        out.parts.note = Some(NotePart {
            id: note.note_id,
            kind: note.kind.clone(),
            minutes: note.minutes,
            usage: note.usage,
            until: note.until_date,
            depends_on: note.depends_on,
            games: pyfloat::round(pyfloat::sum(held.iter().copied()), 1),
            through,
        });
    }
    out
}

/// Every player's live projection for the morning, in the morning's player order.
///
/// `known` is what is known about absences (the availability feed, and the games part of the
/// season's notes); `notes` the role part of each player's season note in force; `statuses` each
/// player's standing verdicts with the fitted chance behind each; `words` what the injury reports say
/// where none stands. A note that depends on a teammate reads that teammate's own chances, so it ends when he is expected back.
/// One that names a player on another team depends on nothing.
pub fn project(
    morning: &Morning,
    coeffs: &Coefficients,
    known: &HashMap<i64, Availability>,
    notes: &HashMap<i64, RoleNote>,
    statuses: &HashMap<i64, Status>,
    words: &HashMap<i64, Word>,
) -> IndexMap<i64, Projection> {
    let looks = outlooks(morning, coeffs, known, statuses, words);
    let generic = generic_prior(morning);
    let level = league_level(morning, coeffs);
    let mut out = IndexMap::new();
    for (&pid, state) in &morning.players {
        let days = days_of(morning, state);
        let note = notes.get(&pid);
        let teammate = note.and_then(|n| n.depends_on).and_then(|d| morning.players.get(&d));
        let waits_on = teammate.filter(|t| t.team == state.team).map(|t| looks[&t.player_id].chances.as_slice());
        let mut p = project_player(state, &looks[&pid], days, coeffs, generic.as_ref(), note, waits_on, level.as_ref());
        if let Some(info) = known.get(&pid) {
            p.parts.known = Some(KnownPart {
                out_next: info.out_next,
                out_for_season: info.out_for_season,
                return_date: info.return_date,
                note: None,
            });
        }
        out.insert(pid, p);
    }
    out
}

#[cfg(test)]
mod status_tests {
    use super::*;

    fn day(n: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, n).unwrap()
    }

    #[test]
    fn each_verdict_speaks_for_the_first_game_on_or_after_it_and_a_later_one_replaces_it() {
        let days: Vec<NaiveDate> = (0..6).map(|i| day(10 + 2 * i)).collect();
        let status = vec![(day(9), Some(0.5)), (day(12), Some(0.6)), (day(30), Some(0.7))];
        assert_eq!(status_games(Some(&status), &days, Some(day(8))), HashMap::from([(0, 0.5), (1, 0.6)]));
        assert_eq!(status_games(Some(&[(day(8), Some(0.5))]), &days, Some(day(11))), HashMap::from([(1, 0.5)]));
        assert_eq!(
            status_games(Some(&[(day(9), Some(0.5)), (day(10), Some(0.86))]), &days, Some(day(8))),
            HashMap::from([(0, 0.86)])
        );
        assert!(status_games(Some(&[(day(9), Some(0.5)), (day(10), None)]), &days, Some(day(8))).is_empty());
        assert!(status_games(None, &days, Some(day(8))).is_empty());
    }
}

#[cfg(test)]
mod chance_tests {
    use super::*;

    /// A curve of 0.9 for a healthy player and 0.5 for one who has missed games, a bench that plays
    /// half as often, and words that say nothing twice.
    fn coeffs() -> Coefficients {
        let mut c = crate::coefficients::bundled().unwrap();
        c.plays = (0..BUCKETS).map(|b| vec![if b == 0 { 0.9 } else { 0.5 }; HORIZON + 1]).collect();
        c.played_once_back = vec![0.8; BUCKETS];
        c.role_shares = vec![(4.0, 0.5), (12.0, 0.8), (20.0, 1.0)];
        c.words.available = vec![Some(0.96); PRE_DEBUT];
        c.words.cleared = vec![Some(0.98); PRE_DEBUT];
        c.words.carried = (0..PRE_DEBUT).map(|b| (b > 0).then_some(0.1)).collect();
        c.words.quiet = (0..PRE_DEBUT).map(|b| (b > 0).then_some(0.3)).collect();
        c.words.half_life = 1.0;
        c
    }

    fn chances(
        streak: i64,
        known: Option<Availability>,
        status: Option<Status>,
        word: Option<Word>,
        share: f64,
    ) -> Vec<f64> {
        let days: Vec<NaiveDate> = (10..14).map(|n| NaiveDate::from_ymd_opt(2026, 11, n).unwrap()).collect();
        let c = coeffs();
        let as_of = Some(days[0]);
        let share = BenchShare { season: share, ..BenchShare::FULL };
        let out = play_chances(
            streak,
            false,
            &days,
            1.0,
            &c,
            known.as_ref(),
            as_of,
            status.as_deref(),
            word.as_ref(),
            share,
            &[],
            1.0,
        );
        out.iter().map(|v| pyfloat::round(*v, 6)).collect()
    }

    #[test]
    fn a_player_down_the_bench_has_a_share_of_a_regulars_chances() {
        let c = coeffs();
        let shares: Vec<f64> =
            [2.0, 4.0, 8.0, 12.0, 16.0, 20.0, 34.0].iter().map(|m| play_share(Some(*m), &c)).collect();
        assert!(
            shares.iter().zip([0.5, 0.5, 0.65, 0.8, 0.9, 1.0, 1.0]).all(|(a, b)| (a - b).abs() < 1e-12),
            "{shares:?}"
        );
        assert_eq!(play_share(None, &c), 1.0);
        assert_eq!(chances(0, None, None, None, 0.5), [0.45; 4]);
    }

    #[test]
    fn the_reports_word_sets_the_next_game_and_the_ones_after_a_miss_follow_it() {
        let (out, filed) = (Word { was_out: true, ..Default::default() }, Word { filed: true, ..Default::default() });
        // out of the last game: his team has not filed, or filed without him, or names him available
        assert_eq!(chances(1, None, None, Some(out), 1.0), [0.1, 0.3, 0.4, 0.45]);
        assert_eq!(chances(1, None, None, Some(Word { filed: true, ..out }), 1.0), [0.98, 0.74, 0.62, 0.56]);
        assert_eq!(chances(1, None, None, Some(Word { available: true, ..out }), 1.0)[0], 0.96);
        // no report ever said why he missed it, and it is a regular's chance his share is taken of
        assert_eq!(chances(1, None, None, Some(filed), 0.5), [0.15, 0.2, 0.225, 0.2375]);
        // healthy: his team's report without him says something of the next game alone
        assert_eq!(chances(0, None, None, Some(filed), 1.0), [0.98, 0.9, 0.9, 0.9]);
        assert_eq!(chances(0, None, None, Some(Word::default()), 1.0), [0.9; 4]);
    }

    #[test]
    fn a_status_or_an_absence_that_is_known_goes_before_the_word() {
        let word = Some(Word { was_out: true, ..Default::default() });
        let day = NaiveDate::from_ymd_opt(2026, 11, 10).unwrap();
        // the status, taken as it stands whatever his share, and the games after it follow
        assert_eq!(chances(1, None, Some(vec![(day, Some(0.6))]), word, 0.5), [0.6, 0.425, 0.3375, 0.29375]);
        assert_eq!(chances(0, None, Some(vec![(day, Some(0.5))]), None, 1.0), [0.5, 0.7, 0.8, 0.85]);
        // ruled out of it: the curve of one more missed, and nothing follows
        let ruled = Availability { out_next: true, ..Default::default() };
        assert_eq!(chances(1, Some(ruled), None, word, 1.0), [0.0, 0.5, 0.5, 0.5]);
        // a note that has him out now is the reading, not the report
        let noted = Availability { out_now: true, ..Default::default() };
        assert_eq!(chances(1, Some(noted.clone()), None, word, 1.0), [0.5; 4]);
        // a return date: nothing before it, his share of the games once back from it
        let back = Availability { return_date: day.succ_opt(), ..noted };
        assert_eq!(chances(1, Some(back), None, word, 0.5), [0.0, 0.4, 0.4, 0.4]);
    }
}

#[cfg(test)]
mod second_night_tests {
    use super::*;
    use crate::coefficients::{bundled, SecondNights, Words};

    fn day(n: i64) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, 1).unwrap() + chrono::Duration::days(n)
    }

    /// 0.9 on any night and 0.8 once back, and a second night's share that falls with minutes, age and
    /// an absence.
    fn coeffs() -> Coefficients {
        let mut c = bundled().unwrap();
        c.plays = vec![vec![0.9; HORIZON + 1]; BUCKETS];
        c.played_once_back = vec![0.8; BUCKETS];
        c.role_shares = Vec::new();
        c.words = Words::default();
        c.second_nights = SecondNights {
            minutes: vec![10.0, 20.0, 34.0],
            shares: vec![1.1, 1.0, 0.9],
            age: 0.1,
            out: 0.05,
            own: 10.0,
        };
        c
    }

    fn share(minutes: f64, lean: f64, age: Option<f64>, out: bool, nights: (i64, i64)) -> f64 {
        pyfloat::round(second_night_share(Some(minutes), lean, age, out, nights, &coeffs()), 6)
    }

    #[test]
    fn a_game_the_day_after_the_teams_last_one_is_a_second_night() {
        let days = [day(9), day(11), day(12), day(14)];
        assert_eq!(second_nights(&days, Some(day(8))), [true, false, true, false]);
        assert_eq!(second_nights(&days, Some(day(7))), [false, false, true, false]);
        assert_eq!(second_nights(&days, None), [false, false, true, false]);
        assert!(second_nights(&[], Some(day(8))).is_empty());
    }

    #[test]
    fn it_falls_with_his_minutes_and_his_age_and_while_he_is_out() {
        let by_minutes = [5.0, 10.0, 15.0, 27.0, 34.0, 40.0].map(|m| share(m, 1.0, Some(27.0), false, (0, 0)));
        assert_eq!(by_minutes, [1.1, 1.1, 1.05, 0.95, 0.9, 0.9]);
        assert_eq!(share(34.0, 1.0, Some(37.0), false, (0, 0)), 0.8);
        assert_eq!(share(34.0, 1.0, Some(22.0), false, (0, 0)), 0.95);
        // half of it for a man who plays half of a regular's minutes, and none for an age nobody knows
        assert_eq!(share(10.0, 1.0, Some(37.0), false, (0, 0)), 1.05);
        assert_eq!(share(34.0, 1.0, None, false, (0, 0)), 0.9);
        assert_eq!(share(34.0, 1.0, Some(27.0), true, (0, 0)), 0.85);
        // no minutes to read, or coefficients that hold none of it: a night like any other
        assert_eq!(second_night_share(None, 1.0, Some(40.0), true, (5, 0), &coeffs()), 1.0);
        let mut none = coeffs();
        none.second_nights = SecondNights::default();
        assert_eq!(second_night_share(Some(34.0), 1.0, Some(40.0), true, (5, 0), &none), 1.0);
    }

    #[test]
    fn his_own_second_nights_move_it_against_how_often_he_plays_at_all() {
        assert_eq!(share(34.0, 1.0, Some(27.0), false, (10, 0)), pyfloat::round(9.0 / 19.0, 6));
        assert_eq!(share(34.0, 1.0, Some(27.0), false, (10, 10)), 1.0);
        assert_eq!(share(20.0, 1.0, Some(27.0), false, (10, 9)), 1.0);
        // a man who misses four games in ten anyway is not read as resting for missing four second nights
        assert_eq!(share(20.0, 0.6 / 0.9, Some(27.0), false, (10, 6)), 1.0);
    }

    #[test]
    fn it_holds_for_the_curve_and_a_return_date_and_not_for_what_a_report_has_said() {
        let days = [day(9), day(11), day(12)];
        let second = [true, false, true];
        let chances = |c: &Coefficients,
                       known: Option<&Availability>,
                       status: Option<&[(NaiveDate, Option<f64>)]>,
                       word: Option<&Word>| {
            let out = play_chances(
                0,
                false,
                &days,
                1.0,
                c,
                known,
                Some(day(9)),
                status,
                word,
                BenchShare::FULL,
                &second,
                0.8,
            );
            out.iter().map(|v| pyfloat::round(*v, 6)).collect::<Vec<_>>()
        };
        let c = coeffs();
        assert_eq!(chances(&c, None, None, None), [0.72, 0.9, 0.72]);
        let mut said = coeffs();
        said.words.cleared = vec![Some(0.98); PRE_DEBUT];
        assert_eq!(chances(&said, None, None, Some(&Word { filed: true, ..Default::default() })), [0.98, 0.9, 0.72]);
        assert_eq!(chances(&c, None, Some(&[(day(12), Some(0.5))]), None), [0.72, 0.9, 0.5]);
        let back = Availability { out_now: true, return_date: Some(day(11)), ..Default::default() };
        assert_eq!(chances(&c, Some(&back), None, None), [0.0, 0.8, 0.64]);
        // a bench player's better night is still no certainty
        assert_eq!(
            play_chances(0, false, &days, 1.0, &c, None, None, None, None, BenchShare::FULL, &second, 1.3)[0],
            0.99
        );
    }

    const STAR: i64 = 1641705;
    const STARTER: i64 = 2;

    fn line(player_id: i64, team: &str, game: i64, n: i64, minutes: f64) -> BoxLine {
        let game_id = format!("{team}{game}");
        BoxLine { player_id, team: team.into(), game_id, game_date: day(n), minutes, stats: [1.0; 12] }
    }

    /// Back-to-backs with a day off after each: the star plays every first night, and these second ones.
    fn lines(second_nights_played: &[bool]) -> Vec<BoxLine> {
        let mut out = Vec::new();
        for (i, played) in second_nights_played.iter().enumerate() {
            let i = i as i64;
            out.push(line(STAR, "SAS", 2 * i, 3 * i, 34.0));
            out.push(line(STARTER, "SAS", 2 * i, 3 * i, 30.0));
            if *played {
                out.push(line(STAR, "SAS", 2 * i + 1, 3 * i + 1, 34.0));
            }
            out.push(line(STARTER, "SAS", 2 * i + 1, 3 * i + 1, 30.0));
        }
        out
    }

    fn morning(lines: &[BoxLine], as_of: NaiveDate, teams: &[(i64, &str)]) -> Morning {
        let ahead = HashMap::from([("SAS".to_string(), vec![day(8), day(10), day(11)])]);
        let teams = teams.iter().map(|(pid, team)| (*pid, team.to_string())).collect();
        let none = (HashMap::new(), HashMap::new(), Positions::default(), HashSet::new());
        build_morning(lines, &none.0, &ahead, as_of, &teams, &none.1, &none.2, &none.3)
    }

    #[test]
    fn the_morning_counts_the_second_nights_he_had_and_played() {
        let lines = lines(&[true, false, false]);
        let built = morning(&lines, day(8), &[]);
        assert_eq!((built.players[&STAR].nights, built.players[&STARTER].nights), ((3, 1), (3, 3)));
        assert_eq!(built.last, HashMap::from([("SAS".to_string(), day(7))]));
        // one he missed the first night of, or whose second is still to come, is not his
        let skipped: Vec<BoxLine> =
            lines.iter().filter(|l| (l.player_id, l.game_date) != (STAR, day(0))).cloned().collect();
        assert_eq!(morning(&skipped, day(8), &[]).players[&STAR].nights, (2, 0));
        assert_eq!(morning(&lines, day(7), &[]).players[&STAR].nights, (2, 1));
    }

    #[test]
    fn a_player_traded_after_the_first_night_had_no_second() {
        const MOVED: i64 = 5;
        let mut all = lines(&[true, true]);
        all.push(line(MOVED, "SAS", 0, 0, 26.0));
        all.extend((0..3).map(|g| line(9, "DAL", g, 2 * g + 1, 30.0)));
        let gone = all.clone();
        all.push(line(MOVED, "DAL", 2, 5, 26.0));
        assert_eq!(morning(&all, day(8), &[]).players[&MOVED].nights, (0, 0));
        // and one traded since his last game, a first night, has none on his old team's
        assert_eq!(morning(&gone, day(8), &[(MOVED, "DAL")]).players[&MOVED].nights, (0, 0));
        assert_eq!(morning(&gone, day(8), &[]).players[&MOVED].nights, (1, 0));
    }

    #[test]
    fn the_outlook_reads_it_for_him_and_for_the_teammates_who_may_sit() {
        let built = morning(&lines(&[true, false, false]), day(8), &[]);
        let looks = |c: &Coefficients| outlooks(&built, c, &HashMap::new(), &HashMap::new(), &HashMap::new());
        let mut every_night_alike = coeffs();
        every_night_alike.second_nights = SecondNights::default();
        let (plain, with) = (looks(&every_night_alike), looks(&coeffs()));
        // the star sat last night, and tonight and the 11th follow a game
        let share = second_night_share(Some(34.0), 1.0, None, true, (3, 1), &coeffs());
        let expected = [plain[&STAR].chances[0] * share, plain[&STAR].chances[1], plain[&STAR].chances[2] * share];
        assert!(with[&STAR].chances.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-12));
        // more of his minutes are expected to be missing for the starter on those nights than on the other
        let more: Vec<f64> = with[&STARTER].missing.iter().zip(&plain[&STARTER].missing).map(|(a, b)| a - b).collect();
        assert!(more[0] > more[1] && more[2] > more[1], "{more:?}");
    }

    #[test]
    fn a_player_ruled_out_tonight_is_out_for_the_second_nights_after_it() {
        let mut built = morning(&lines(&[true, true, true]), day(8), &[]);
        built.ahead.insert("SAS".into(), vec![day(8), day(9)]);
        let mut every_night_alike = coeffs();
        every_night_alike.second_nights = SecondNights::default();
        let ruled = HashMap::from([(STAR, Availability { out_next: true, ..Default::default() })]);
        for (known, out) in [(HashMap::new(), false), (ruled, true)] {
            let tomorrow =
                |c: &Coefficients| outlooks(&built, c, &known, &HashMap::new(), &HashMap::new())[&STAR].chances[1];
            let share = second_night_share(Some(34.0), 1.0, None, out, (3, 3), &coeffs());
            assert!((tomorrow(&coeffs()) - tomorrow(&every_night_alike) * share).abs() < 1e-12, "{out}");
        }
    }
}

#[cfg(test)]
mod position_tests {
    use super::*;

    #[test]
    fn overlap_is_closest_for_the_same_first_letter_and_none_for_a_guard_and_a_center() {
        let cases = [
            (Some("G"), Some("G"), 1.0),
            (Some("G-F"), Some("G"), 1.0),
            (Some("F-C"), Some("C-F"), 0.6),
            (Some("G"), Some("F-G"), 0.6),
            (Some("G"), Some("F"), 0.3),
            (Some("C"), Some("G-F"), 0.3),
            (Some("G"), Some("C"), 0.0),
            (None, Some("C"), 0.6),
            (None, None, 0.6),
            (Some(""), Some("g"), 0.6),
        ];
        for (a, b, expected) in cases {
            assert_eq!(position_overlap(a, b), expected, "{a:?} {b:?}");
            assert_eq!(position_overlap(b, a), expected, "{b:?} {a:?}");
        }
    }

    #[test]
    fn a_lift_of_zero_weighs_every_minute_as_one() {
        let of: HashMap<i64, String> = [(1, "G".to_string()), (2, "C".to_string())].into_iter().collect();
        assert_eq!(Positions { of: of.clone(), lift: 0.0 }.weight(1, 2), 1.0);
        let lifted = Positions { of, lift: 1.25 };
        assert_eq!(lifted.weight(1, 2), 1.0 + 1.25 * (0.0 - UNKNOWN_OVERLAP));
        assert_eq!(lifted.weight(1, 1), 1.0 + 1.25 * (1.0 - UNKNOWN_OVERLAP));
        assert_eq!(lifted.weight(1, 9), 1.0); // no position: as always
    }
}

#[cfg(test)]
mod near_memory_tests {
    use super::*;

    /// Eight games at 20 minutes, then two at 30, all for one team; a teammate's 12 minutes were missing from those.
    fn state() -> PlayerState {
        let prior = Prior { minutes: 20.0, games: Some(70.0), per_game: [10.0; 12] };
        let mut state = PlayerState::new(1, "SAS", Some(&prior), None, 0, 10);
        state.minutes = [vec![20.0; 8], vec![30.0; 2]].concat();
        state.vacated = [vec![0.0; 8], vec![12.0; 2]].concat();
        state.vacated_usage = vec![0.0; 10];
        state.current = vec![true; 10];
        state
    }

    /// The live model with a memory of `near` games for the next one, half of it gone five on, and
    /// the same for everyone.
    fn coeffs(near: Option<f64>) -> Coefficients {
        let mut c = crate::coefficients::bundled().unwrap();
        (c.near_memory, c.near_memory_half_life, c.near_memory_regular) = (near, 5.0, None);
        c
    }

    fn minutes(c: &Coefficients, missing: Option<f64>, game: Option<usize>) -> f64 {
        let state = state();
        minutes_for(role_of(&state, c).as_ref(), &state, missing, c, game)
    }

    #[test]
    fn the_next_game_leans_on_the_newest_and_a_far_one_on_the_season() {
        let (live, near) = (coeffs(None), coeffs(Some(1.5)));
        let gap = |game: usize| minutes(&near, None, Some(game)) - minutes(&live, None, Some(game));
        assert!(gap(0) > 1.0, "{}", gap(0));
        assert!((1..40).all(|game| gap(game) > 0.0 && gap(game) < gap(game - 1)));
        assert!(gap(60) < 0.01);
        // the season's own minutes, which no game ahead stands for, are as they were
        assert_eq!(minutes(&near, None, None), minutes(&live, None, None));
        assert_eq!(role_of(&state(), &near).unwrap().base, role_of(&state(), &live).unwrap().base);
    }

    #[test]
    fn a_regular_leans_on_them_less() {
        let live = coeffs(None);
        let gap = |regular: Option<f64>| {
            let c = Coefficients { near_memory_regular: regular, ..coeffs(Some(1.5)) };
            minutes(&c, None, Some(0)) - minutes(&live, None, Some(0))
        };
        // he usually plays about 23
        assert!(gap(None) > gap(Some(46.0)) && gap(Some(46.0)) > gap(Some(30.0)) && gap(Some(30.0)) > 0.1);
        assert!(gap(Some(20.0)).abs() < 1e-9, "a regular by that count has the season's memory alone");
    }

    #[test]
    fn the_newest_games_are_read_with_who_was_missing_from_them() {
        // with the same teammate still out his thirty minutes stand; with him back they are partly his
        let near = coeffs(Some(1.5));
        let recent = role_of(&state(), &near).unwrap().recent(&near, Some(0));
        assert!(recent.seen > 6.0 && recent.base > 25.0 && recent.weight < 3.2, "{recent:?}");
        assert!(minutes(&near, Some(0.0), Some(0)) < minutes(&near, Some(12.0), Some(0)));
    }

    #[test]
    fn whether_he_is_in_the_rotation_tonight_is_read_off_the_newest_games() {
        let share = |near: Option<f64>, game: usize| {
            let mut c = coeffs(near);
            c.role_shares = vec![(20.0, 0.5), (30.0, 1.0)];
            BenchShare::of(role_of(&state(), &c).as_ref(), &c).at(game)
        };
        let season = share(None, 0);
        assert!(season > 0.5 && share(None, 40) == season);
        assert!(share(Some(1.5), 0) > season + 0.1);
        // half of that is left five games on, and none by the end of a season
        assert!((share(Some(1.5), 5) - (season + share(Some(1.5), 0)) / 2.0).abs() < 1e-12);
        assert!(share(Some(1.5), 80) - season < 1e-4);
        // the chances read it game by game
        let mut c = coeffs(Some(1.5));
        c.role_shares = vec![(20.0, 0.5), (30.0, 1.0)];
        let days: Vec<NaiveDate> = (1..29).map(|n| NaiveDate::from_ymd_opt(2026, 12, n).unwrap()).collect();
        c.plays = vec![vec![0.8; HORIZON + 1]; c.plays.len()];
        let of = |share| play_chances(0, false, &days, 1.0, &c, None, Some(days[0]), None, None, share, &[], 1.0);
        let (his, regular) = (of(BenchShare::of(role_of(&state(), &c).as_ref(), &c)), of(BenchShare::FULL));
        assert!(his[0] > his[10] && his[10] > his[27] && regular.iter().all(|chance| *chance == 0.8));
    }

    #[test]
    fn a_near_memory_as_long_as_the_seasons_changes_nothing() {
        let live = coeffs(None);
        let same = coeffs(Some(live.minutes_half_life));
        for game in [0, 3, 30] {
            assert!((minutes(&same, Some(8.0), Some(game)) - minutes(&live, Some(8.0), Some(game))).abs() < 1e-9);
        }
        // and with no half-life to fade by there is none
        let mut off = coeffs(Some(1.5));
        off.near_memory_half_life = 0.0;
        assert!(role_of(&state(), &off).unwrap().near.is_none());
    }
}

#[cfg(test)]
mod near_rates_tests {
    use super::*;
    use crate::coefficients::BUNDLED;

    fn coeffs() -> Coefficients {
        Coefficients::from_json(&serde_json::from_str(BUNDLED).unwrap()).unwrap()
    }

    /// Thirty minutes a game, yet to play this season.
    fn waiting(fgm: f64, fg3m: f64, fg3a: f64, ftm: f64) -> PlayerState {
        let per_game = [25.0, 9.0, 3.0, 1.0, 2.5, 3.0, fgm, 10.0, fg3m, fg3a, ftm, 4.0];
        PlayerState::new(1, "SAS", Some(&Prior { minutes: 30.0, games: Some(70.0), per_game }), None, 0, 0)
    }

    fn level(threes: f64) -> Level {
        let mut volumes = [1.0; 12];
        volumes[FG3A] = threes;
        Level { as_of: "2026-12-06".parse().unwrap(), volumes, shooting: [1.0; 3] }
    }

    #[test]
    fn a_three_is_still_a_shot_at_any_level() {
        // nearly every shot he is projected for is a three, and the league takes more of those than
        // projected and no more shots
        let (state, c) = (waiting(3.7, 3.4, 9.5, 3.0), coeffs());
        let near = rates_of(&state, &c, None, Some(&level(1.1)));
        assert_eq!(near[FG3A], near[FGA]);
        assert!((near[FGA] - 1.0 / 3.0).abs() < 1e-12 && (near[FGM] - near[FG3M]).abs() < 1e-12);
        assert_eq!(rates_of(&state, &c, None, Some(&level(1.0))), rates_of(&state, &c, None, None));
    }

    #[test]
    fn without_a_level_a_projection_is_read_as_it_always_was() {
        // more makes than attempts, which no projection should have: the season's rates do not mend it
        let (state, c) = (waiting(3.7, 2.0, 5.0, 8.0), coeffs());
        let (season, near) = (rates_of(&state, &c, None, None), rates_of(&state, &c, None, Some(&level(1.0))));
        assert!(season[FTM] > season[FTA]);
        assert_eq!(near[FTM], near[FTA]);
    }

    /// Thirty minutes a night for twenty nights as he was projected, but for `hot` of them.
    fn played(hot: std::ops::Range<usize>) -> PlayerState {
        let mut state = waiting(4.0, 1.5, 4.0, 3.0);
        for night in 0..20 {
            let mut stats = state.prior.as_ref().unwrap().per_game;
            if hot.contains(&night) {
                stats[REB] += 6.0;
                stats[FG3M] += 1.0;
                stats[FGM] += 1.0;
            }
            state.lines.push(stats);
            state.minutes.push(30.0);
            state.total_minutes += 30.0;
            state.totals.iter_mut().zip(stats).for_each(|(sum, stat)| *sum += stat);
        }
        state
    }

    #[test]
    fn a_hot_stretch_moves_the_near_rates_part_of_the_way_and_an_old_one_hardly() {
        let c = Coefficients { form_games: 5.0, form_weight: 1.0, ..coeffs() };
        let level = level(1.0);
        let near = |state: &PlayerState| rates_of(state, &c, None, Some(&level));
        let (even, late, early) = (played(0..0), played(15..20), played(0..5));
        let usual = near(&even)[REB];
        // the season's rates don't know when he did it, and no form is the season's
        assert!((rates_of(&late, &c, None, None)[REB] - rates_of(&early, &c, None, None)[REB]).abs() < 1e-12);
        let without = Coefficients { form_games: 0.0, ..c.clone() };
        assert_eq!(rates_of(&late, &without, None, Some(&level)), rates_of(&late, &c, None, None));
        // he did 0.2 a minute more over the last five
        let over = |state: &PlayerState| near(state)[REB] - usual;
        let season = rates_of(&late, &c, None, None)[REB] - usual;
        assert!(over(&late) > 1.5 * season && over(&late) < 0.2, "{} against {season}", over(&late));
        assert!(over(&early) < season, "it is behind him: {} against {season}", over(&early));
        // more goes in too, on the shots he took, and a line still adds up
        let (hot, even) = (near(&late), near(&even));
        assert!(hot[FG3M] > even[FG3M] && (hot[FG3A] - even[FG3A]).abs() < 1e-12);
        assert!((hot[PTS] - 2.0 * hot[FGM] - hot[FG3M] - hot[FTM]).abs() < 1e-12);
        // a rate he keeps is no form, and the more it takes to move him the less it does
        let steady = Coefficients { form_weight: 3.0, ..c.clone() };
        assert!(rates_of(&late, &steady, None, Some(&level))[REB] < near(&late)[REB]);
        assert!((even[REB] - rates_of(&played(0..0), &c, None, None)[REB]).abs() < 1e-12);
        // and one who has not played has none
        let waiting = waiting(4.0, 1.5, 4.0, 3.0);
        assert_eq!(near(&waiting), rates_of(&waiting, &without, None, Some(&level)));
    }

    #[test]
    fn form_stands_without_the_leagues_level() {
        // the level taken away: a young player's growth is the season's again, and his form is still his
        let live = Coefficients { form_games: 5.0, form_weight: 1.0, ..coeffs() };
        let alone = Coefficients { near_rates_half_life: 0.0, ..live.clone() };
        let neither = Coefficients { form_games: 0.0, ..alone.clone() };
        assert!((live.near_days(), neither.near_days()) == (live.near_rates_half_life, 0.0) && alone.near_days() > 0.0);
        let mut state = played(0..0);
        state.age = Some(21.0);
        let of = Morning {
            as_of: "2026-12-06".parse().unwrap(),
            players: [(1, state.clone())].into_iter().collect(),
            rosters: IndexMap::new(),
            ahead: HashMap::new(),
            last: HashMap::new(),
            positions: Positions { of: HashMap::new(), lift: 0.0 },
        };
        assert_eq!(league_level(&of, &neither), None);
        let level = league_level(&of, &alone).unwrap();
        assert_eq!((level.volumes, level.shooting), ([1.0; 12], [1.0; 3]));
        let season = rates_of(&state, &alone, None, None);
        let near = rates_of(&state, &alone, None, Some(&level));
        assert!(near[REB] < season[REB], "his newest games have not grown yet");
        assert!(near[REB] > rates_of(&state, &live, None, Some(&level))[REB], "the rest of him has");
    }
}

#[cfg(test)]
mod return_tests {
    use super::*;
    use crate::coefficients::Returning;

    /// Projected for thirty minutes a game, with none played.
    fn waiting() -> PlayerState {
        let prior = Prior { minutes: 30.0, games: Some(70.0), per_game: [0.0; 12] };
        PlayerState::new(1, "SAS", Some(&prior), None, 0, 0)
    }

    /// A tenth of a starter's minutes off after one game missed and three tenths after many, half of
    /// the way gone every two games more; three tenths off a season's first game.
    fn ramped() -> Coefficients {
        let mut c = crate::coefficients::bundled().unwrap();
        c.returning = Returning {
            minutes: vec![12.0, 28.0],
            one: vec![0.2, 0.1],
            long: vec![0.4, 0.3],
            half_life: 2.0,
            fade: 0.5,
            debut: vec![0.5, 0.3],
            debut_fade: 0.8,
        };
        c
    }

    fn close(got: &[f64], want: &[f64]) {
        assert!(
            got.len() == want.len() && got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-12),
            "{got:?} {want:?}"
        );
    }

    #[test]
    fn a_player_out_is_short_by_how_likely_each_game_is_his_first_back() {
        let c = ramped();
        let mut state = waiting();
        state.streak = 1;
        let ramp = |chances: &[f64], again| return_ramp(&state, None, chances, Some(1), again, &c);
        // out two more games and then back for good: three missed, and half of it left each game
        close(&ramp(&[0.0, 0.0, 1.0, 1.0, 1.0], 1.0), &[0.0, 0.0, 0.2, 0.1, 0.05]);
        // even money tonight, three in four by the next, which is his first back in one case of three
        let two = 0.3 - 0.2 * 0.5f64.sqrt();
        close(&ramp(&[0.5, 0.75], 1.0), &[0.1, (0.25 * two + 0.5 * 0.05) / 0.75]);
        // half of the games once back: one he sits out leaves what he is short of
        close(&ramp(&[1.0, 0.5, 0.5], 0.5), &[0.1, 0.05, 0.0375]);
        // and so does one he is ruled out of, or half of one he is even money for
        close(&ramp(&[1.0, 0.0, 1.0], 1.0), &[0.1, 0.0, 0.05]);
        close(&ramp(&[1.0, 0.5, 1.0], 1.0), &[0.1, 0.05, 0.0375]);
    }

    #[test]
    fn a_player_back_already_has_what_is_left_and_a_first_game_its_own() {
        let c = ramped();
        let mut state = waiting();
        (state.gap, state.back) = (3, 1);
        close(&return_ramp(&state, None, &[1.0, 1.0, 1.0], None, 0.8, &c), &[0.1, 0.05, 0.025]);
        close(&return_ramp(&state, None, &[0.5, 0.0, 1.0], None, 0.8, &c), &[0.1, 0.0, 0.075]);
        (state.gap, state.back) = (0, 0);
        close(&return_ramp(&state, None, &[0.9, 0.9], None, 0.8, &c), &[0.0, 0.0]);
        state.pre = true;
        close(&return_ramp(&state, None, &[1.0, 1.0], Some(4), 1.0, &c), &[0.3, 0.24]);
        // opening night is nobody's return, and without the coefficients nothing is taken off
        close(&return_ramp(&state, None, &[1.0, 1.0], Some(0), 1.0, &c), &[0.0, 0.0]);
        let mut bare = c;
        bare.returning = Returning::default();
        close(&return_ramp(&state, None, &[1.0, 1.0], Some(4), 1.0, &bare), &[0.0, 0.0]);
    }
}
