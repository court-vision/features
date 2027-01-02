//! The terminal's layout of a team's week (`TeamWeek`, the shell's `data.rs`): the matchup, each
//! day with its lineup as ESPN holds it, tonight's games, and who the shell can name. The same data
//! the web pane's page reader made in the browser (`components/week/terminal-week.ts`), so the
//! shell reads it unchanged. Tip times print in the reader's zone.

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use chrono_tz::Tz;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sport::Sport;

use super::grid::{CellState, GridCell, Incoming, SeatGroup, WeekGrid};
use super::source::{DayKind, StatLine, WeekSource};
use crate::desk::market::FreeAgent;

/// Who the layout is for: the team as our app names it, and the reader's time zone.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(default)]
pub struct TerminalAsk {
    pub team_id: i64,
    pub team_name: String,
    /// IANA zone ("America/Chicago"); ET when missing or unknown.
    pub tz: Option<String>,
}

/// A player, by name and id.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TerminalPlayer")]
#[serde(rename_all = "camelCase")]
pub struct Who {
    pub name: String,
    pub nba_id: Option<i64>,
    pub espn_id: Option<i64>,
}

/// A player's game, in words.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TerminalGame")]
pub struct Game {
    /// none, out, dnp, live, final or pre.
    pub state: String,
    pub text: String,
}

/// One lineup spot on a day.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TerminalSeat")]
pub struct Seat {
    pub slot: String,
    pub active: bool,
    pub player: Option<Who>,
    pub game: Option<Game>,
    pub value: Option<f64>,
    pub played: bool,
    pub notes: Vec<String>,
}

/// One side's points on a day.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TerminalPoints")]
pub struct Points {
    pub actual: Option<f64>,
    pub projected: Option<f64>,
}

/// One day: both sides' points and your lineup.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TerminalDay")]
#[serde(rename_all = "camelCase")]
pub struct Day {
    pub key: String,
    pub label: String,
    pub index: usize,
    pub today: bool,
    pub date: String,
    pub kind: DayKind,
    pub starts: u32,
    pub you: Points,
    pub opp: Points,
    pub lineup: Vec<Seat>,
    pub dime: Option<String>,
}

/// A side's name and its score now.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TerminalSide")]
pub struct Side {
    pub name: String,
    pub now: Option<f64>,
}

/// Both sides' projected finals.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TerminalPair")]
pub struct Pair {
    pub you: Option<f64>,
    pub opp: Option<f64>,
}

/// A player the terminal can look up by name.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShellPlayer {
    pub name: String,
    pub team: Option<String>,
    /// "PG/SG"
    pub pos: Option<String>,
    pub nba_id: Option<i64>,
    pub espn_id: Option<i64>,
    /// roster, opp or fa.
    pub r#where: String,
}

/// A player's game tonight, on either side.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[schemars(rename = "TerminalTonight")]
#[serde(rename_all = "camelCase")]
pub struct Tonight {
    pub espn_id: i64,
    pub line: Option<StatLine>,
    pub fpts: Option<f64>,
    pub label: String,
}

/// The week laid out for the terminal.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TeamWeek {
    pub team_id: i64,
    pub failed: Option<String>,
    pub label: String,
    pub period: i64,
    pub range: Option<String>,
    pub you: Side,
    pub opp: Side,
    pub projected: Pair,
    pub days: Vec<Day>,
    pub players: Vec<ShellPlayer>,
    /// The free agents are named once the market is read (the terminal's macros read it).
    pub market_ready: bool,
    pub tonight: Vec<Tonight>,
    pub dime: Option<String>,
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn read_date(date: &str) -> Option<NaiveDate> {
    let ok = date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-';
    ok.then(|| NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()).flatten()
}

/// `^(\d{1,2}):(\d{2})`, at most 23:59.
fn read_clock(hhmm: &str) -> Option<(u32, u32)> {
    let end = hhmm.find(|c: char| !c.is_ascii_digit()).unwrap_or(hhmm.len());
    if end == 0 || end > 2 {
        return None;
    }
    let rest = hhmm[end..].strip_prefix(':')?;
    let m = rest.get(..2).filter(|m| m.chars().all(|c| c.is_ascii_digit()))?;
    let (h, m) = (hhmm[..end].parse().ok()?, m.parse().ok()?);
    (h <= 23 && m <= 59).then_some((h, m))
}

/// An ET tip on a date as the reader's calendar and clock have it.
fn wall_clock(hhmm: &str, day: NaiveDate, tz: Tz) -> Option<NaiveDateTime> {
    let (h, m) = read_clock(hhmm)?;
    let tip = day.and_time(NaiveTime::from_hms_opt(h, m, 0)?);
    Some(chrono_tz::America::New_York.from_local_datetime(&tip).earliest()?.with_timezone(&tz).naive_local())
}

/// An ET tip ("19:30") on its date as the reader's clock, compact ("6:30P"); "+1" when the
/// reader's calendar has already moved to the next day. The clock as written when it can't be read.
pub fn tip(hhmm: Option<&str>, date: &str, tz: Tz) -> String {
    let Some(hhmm) = hhmm.filter(|s| !s.is_empty()) else { return String::new() };
    let Some((day, wall)) = read_date(date).and_then(|day| Some((day, wall_clock(hhmm, day, tz)?))) else {
        return hhmm.to_string();
    };
    let mut text = clock(wall.time());
    let shift = (wall.date() - day).num_days();
    if shift != 0 {
        text.push_str(&format!("{}{}", if shift > 0 { "+" } else { "\u{2212}" }, shift.abs()));
    }
    text
}

/// A game's tip as the reader's clock. A game on another date than the lineup day it is shown under says
/// its weekday too: football's Sunday games, in the week that opens on a Tuesday ("Sun 1:00P").
pub(crate) fn tip_on(hhmm: Option<&str>, own: Option<&str>, day: &str, tz: Tz) -> String {
    let Some(date) = own.filter(|own| *own != day).and_then(read_date) else { return tip(hhmm, day, tz) };
    match hhmm.filter(|s| !s.is_empty()) {
        None => date.weekday().to_string(),
        Some(hhmm) => match wall_clock(hhmm, date, tz) {
            Some(wall) => format!("{} {}", wall.weekday(), clock(wall.time())),
            None => format!("{} {hhmm}", date.weekday()),
        },
    }
}

/// "7:30P"
pub(crate) fn clock(at: NaiveTime) -> String {
    let (pm, hour) = at.hour12();
    format!("{hour}:{:02}{}", at.minute(), if pm { "P" } else { "A" })
}

/// "Tue 12/22" for a YYYY-MM-DD date, or the date as written when it isn't one.
pub(crate) fn date_label(date: &str) -> String {
    read_date(date).map_or_else(|| date.to_string(), |d| format!("{} {}/{}", d.weekday(), d.month(), d.day()))
}

/// "vs LAL" -> "LAL", "@ LAL" -> "@LAL".
pub fn opp_short(opp: Option<&str>) -> String {
    let Some(opp) = opp else { return String::new() };
    let lower = opp.to_lowercase();
    if lower.starts_with("vs") && opp[2..].starts_with(char::is_whitespace) {
        return opp[2..].trim_start().to_string();
    }
    match opp.strip_prefix('@') {
        Some(rest) if rest.starts_with(char::is_whitespace) => format!("@{}", rest.trim_start()),
        _ => opp.to_string(),
    }
}

/// "Dec 14 – 20" for a period, "Dec 28 – Jan 3" across a month.
pub fn period_range(first: &str, last: &str) -> Option<String> {
    let (f, l) = (read_date(first)?, read_date(last)?);
    let month = |d: NaiveDate| MONTHS[d.month0() as usize];
    let tail = if month(f) == month(l) { l.day().to_string() } else { format!("{} {}", month(l), l.day()) };
    Some(format!("{} {} \u{2013} {tail}", month(f), f.day()))
}

/// A game in a day's lineup as the Week desk words it. `day` is the lineup's date.
pub(crate) fn game_of(cell: &GridCell, day: &str, tz: Tz) -> Game {
    let opp = opp_short(cell.opp.as_deref());
    let (state, text) = match cell.state {
        CellState::None => ("none", "no game".to_string()),
        CellState::Out => ("out", format!("{opp} OUT")),
        CellState::Dnp => ("dnp", format!("{opp} DNP")),
        CellState::Rests => ("rests", format!("{opp} off")),
        CellState::Live => ("live", format!("{opp} {}", cell.note.as_deref().unwrap_or("live"))),
        CellState::Final => ("final", format!("{opp} final")),
        CellState::Upcoming => {
            ("pre", format!("{opp} {}", tip_on(cell.note.as_deref(), cell.date.as_deref(), day, tz)))
        }
    };
    Game { state: state.into(), text }
}

/// The shell's day folders: "tue", or "tue-12-15" when a week has two Tuesdays.
pub(crate) fn day_keys(source: &WeekSource) -> Vec<(String, String)> {
    let dows: Vec<String> = source.days.iter().map(|d| d.dow.to_lowercase()).collect();
    source
        .days
        .iter()
        .zip(&dows)
        .map(|(d, dow)| {
            let (m, day) = read_date(&d.date).map_or((0, 0), |x| (x.month(), x.day()));
            let twice = dows.iter().filter(|x| *x == dow).count() > 1;
            let key = if twice { format!("{dow}-{m}-{day}") } else { dow.clone() };
            (key, format!("{} {m}/{day}", d.dow))
        })
        .collect()
}

/// A player's positions ("PG/SG"), off the slots he may start in: each position has a slot of its own.
pub(crate) fn positions_of(sport: Sport, eligible: &[i64]) -> Option<String> {
    let slots = sport.slots();
    let starts = |p: &&String| slots.starting(p).is_some_and(|slot| eligible.contains(&slot));
    let names: Vec<&str> = slots.positions().iter().filter(starts).map(String::as_str).collect();
    (!names.is_empty()).then(|| names.join("/"))
}

/// Who the shell can name on a team's week: yours (today's roster, then those arriving on a later
/// day's), then theirs. The free agents are added once read.
pub fn shell_players(source: &WeekSource) -> Vec<ShellPlayer> {
    let mine = source.mine.iter().chain(&source.arriving).map(|p| ShellPlayer {
        name: p.name.clone(),
        team: Some(p.team.clone()),
        pos: positions_of(source.sport, &p.eligible),
        nba_id: p.nba_id,
        espn_id: Some(p.id),
        r#where: "roster".into(),
    });
    let theirs = source.opponents.iter().map(|p| ShellPlayer {
        name: p.name.clone(),
        team: Some(p.team.clone()),
        pos: None,
        nba_id: p.nba_id,
        espn_id: Some(p.id),
        r#where: "opp".into(),
    });
    mine.chain(theirs).collect()
}

/// A free agent as the shell names him: "PG/SG" from the positions he may play.
pub fn market_player(sport: Sport, fa: &FreeAgent) -> ShellPlayer {
    let slots = sport.slots();
    let pos: Vec<&str> = fa.valid_positions.iter().map(String::as_str).filter(|p| slots.is_position(p)).collect();
    ShellPlayer {
        name: fa.name.clone(),
        team: Some(fa.team.clone()),
        pos: (!pos.is_empty()).then(|| pos.join("/")),
        nba_id: fa.nba_player_id,
        espn_id: Some(fa.player_id),
        r#where: "fa".into(),
    }
}

/// The terminal's layout of the week. `incoming` are the previewed free agents the grid seats.
pub fn team_week(source: &WeekSource, grid: &WeekGrid, incoming: &[Incoming], ask: &TerminalAsk) -> TeamWeek {
    let tz: Tz = ask.tz.as_deref().and_then(|t| t.parse().ok()).unwrap_or(chrono_tz::America::New_York);
    let (team_id, team_name) = (ask.team_id, ask.team_name.as_str());
    let player = |id: i64| {
        source
            .mine
            .iter()
            .chain(&source.arriving)
            .chain(&source.gone.mine)
            .chain(incoming.iter().map(|x| &x.player))
            .find(|p| p.id == id)
            .map(|p| Who { name: p.name.clone(), nba_id: p.nba_id, espn_id: Some(p.id) })
            .unwrap_or_else(|| Who { name: format!("Player {id}"), nba_id: None, espn_id: Some(id) })
    };
    let keys = day_keys(source);
    let days = source
        .days
        .iter()
        .enumerate()
        .map(|(i, day)| {
            let you = grid.you.get(i);
            let opp = grid.opp.get(i);
            let seats = grid.lineups.seats.get(i);
            let lineup = grid
                .lineups
                .slots
                .iter()
                .enumerate()
                .filter_map(|(r, slot)| {
                    let active = slot.group == SeatGroup::Active;
                    let Some(seat) = seats.and_then(|s| s.get(r)).and_then(Option::as_ref) else {
                        return active.then(|| Seat {
                            slot: slot.slot.clone(),
                            active,
                            player: None,
                            game: None,
                            value: None,
                            played: false,
                            notes: vec![],
                        });
                    };
                    let cell = &seat.cell;
                    let tag = cell.tag.map(|t| {
                        serde_json::to_value(t).ok().and_then(|v| v.as_str().map(str::to_lowercase)).unwrap_or_default()
                    });
                    let notes = [
                        tag,
                        (seat.staged || seat.incoming).then(|| "staged".to_string()),
                        seat.dropped.filter(|d| *d).map(|_| "dropping".to_string()),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    Some(Seat {
                        slot: slot.slot.clone(),
                        active,
                        player: Some(player(seat.player_id)),
                        game: Some(game_of(cell, &day.date, tz)),
                        value: cell.value,
                        played: matches!(cell.state, CellState::Final | CellState::Live),
                        notes,
                    })
                })
                .collect();
            let (key, label) = keys[i].clone();
            Day {
                key,
                label,
                index: i,
                today: day.kind == DayKind::Today,
                date: day.date.clone(),
                kind: day.kind,
                starts: you.map_or(0, |t| t.starts),
                you: Points { actual: you.and_then(|t| t.actual), projected: you.and_then(|t| t.projected) },
                opp: Points { actual: opp.and_then(|t| t.actual), projected: opp.and_then(|t| t.projected) },
                lineup,
                dime: Some(format!(
                    "team {team_id} ({team_name}), week {}, {} {}{}, lineups as set on ESPN",
                    source.period,
                    day.dow,
                    day.date,
                    if day.kind == DayKind::Today { " (today)" } else { "" }
                )),
            }
        })
        .collect();

    let players = shell_players(source);

    let tonight = match source.today_index {
        None => Vec::new(),
        Some(t) => {
            let date = source.days.get(t).map_or("", |d| d.date.as_str());
            let mine = source.mine.iter().chain(&source.arriving).map(|p| (p.id, p.games.get(t)));
            let theirs = source.opponents.iter().map(|o| (o.id, o.games.get(t)));
            mine.chain(theirs)
                .filter_map(|(id, g)| {
                    let g = g.and_then(Option::as_ref)?;
                    let when = match g.status {
                        super::source::GameStatus::Live => g.clock.clone().unwrap_or_else(|| "live".into()),
                        super::source::GameStatus::Final => "final".into(),
                        super::source::GameStatus::Scheduled => tip_on(g.time.as_deref(), g.date.as_deref(), date, tz),
                    };
                    Some(Tonight {
                        espn_id: id,
                        line: g.line.clone(),
                        fpts: g.fpts,
                        label: format!("{} {when}{}", opp_short(g.opp.as_deref()), if g.out { " · out" } else { "" }),
                    })
                })
                .collect()
        }
    };

    TeamWeek {
        team_id,
        failed: None,
        label: format!("{team_name} · week {}", source.period),
        period: source.period,
        range: match (source.days.first(), source.days.last()) {
            (Some(f), Some(l)) => period_range(&f.date, &l.date),
            _ => None,
        },
        you: Side { name: source.you.name.clone(), now: Some(grid.now.you) },
        opp: Side { name: source.opp.name.clone(), now: Some(grid.now.opp) },
        projected: Pair { you: Some(grid.projected.you), opp: Some(grid.projected.opp) },
        days,
        players,
        market_ready: false,
        tonight,
        dime: Some(format!(
            "team {team_id} ({team_name}), week {}, the whole week, lineups as set on ESPN",
            source.period
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tips_print_in_the_readers_zone() {
        let chicago: Tz = "America/Chicago".parse().unwrap();
        let paris: Tz = "Europe/Paris".parse().unwrap();
        assert_eq!(tip(Some("19:30"), "2026-12-15", chicago), "6:30P");
        assert_eq!(tip(Some("19:30"), "2026-12-15", paris), "1:30A+1");
        assert_eq!(tip(Some("12:00"), "2026-12-15", chrono_tz::America::New_York), "12:00P");
        assert_eq!(tip(Some("TBD"), "2026-12-15", chicago), "TBD");
        assert_eq!(tip(None, "2026-12-15", chicago), "");
    }

    #[test]
    fn a_game_on_another_date_than_its_lineups_says_its_weekday() {
        let (new_york, sydney) = (chrono_tz::America::New_York, chrono_tz::Australia::Sydney);
        let sunday = |hhmm, tz| tip_on(hhmm, Some("2026-09-20"), "2026-09-15", tz);
        assert_eq!(sunday(Some("13:00"), new_york), "Sun 1:00P");
        assert_eq!(sunday(Some("20:20"), sydney), "Mon 10:20A");
        assert_eq!(sunday(Some("TBD"), new_york), "Sun TBD");
        assert_eq!(sunday(None, new_york), "Sun");
        assert_eq!(tip_on(Some("19:30"), Some("2026-12-15"), "2026-12-15", new_york), "7:30P");
        assert_eq!(tip_on(Some("19:30"), None, "2026-12-15", new_york), "7:30P");
    }

    #[test]
    fn opponents_and_ranges_read_as_the_desk_prints_them() {
        assert_eq!(opp_short(Some("vs LAL")), "LAL");
        assert_eq!(opp_short(Some("@ SAS")), "@SAS");
        assert_eq!(opp_short(None), "");
        assert_eq!(period_range("2026-12-14", "2026-12-20").as_deref(), Some("Dec 14 \u{2013} 20"));
        assert_eq!(period_range("2026-12-28", "2027-01-03").as_deref(), Some("Dec 28 \u{2013} Jan 3"));
    }
}
