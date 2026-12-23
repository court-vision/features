//! The terminal's macros: the players `@fa:5`, `@worst`, `@out`, `@idle`, `@bench` and `@opp` name on a
//! team's week, each with why. A port of the web pane's `macroOf` (`components/week/terminal-writes.ts`),
//! on the Week desk's own rules: who can be dropped now is the desk's drop refusal, and what a free agent
//! adds is the change he makes to the projected week, as the desk's market weighs him.
//!
//! The answer is what the shell reads (`Picks` in the shell's `data.rs`): the players, each as the shell
//! names him and with a note, and what the list is. A macro that can't name anyone here says why
//! instead (`{ "error": ... }`), as the pane did.

use std::cmp::Ordering;
use std::collections::HashMap;

use chrono_tz::Tz;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::desk::check_days;
use crate::desk::choices::Choices;
use crate::desk::market::{drop_price, FreeAgent};
use crate::desk::state::{Desk, DeskFacts};
use crate::desk::view::schedulable;
use crate::week::board::{is_active_slot, slot_name, LineupPlayer, BENCH_SLOT_ID};
use crate::week::facts::Facts;
use crate::week::grid::week_roster;
use crate::week::source::SourcePlayer;
use crate::week::terminal::{market_player, shell_players, tip, ShellPlayer};
use crate::week::{BAD, MAX_BOARD_SEATS};
use crate::Refused;

/// How many of the search's free agents `@fa` weighs: one grid for each, and the search's ranking
/// past this rarely holds a better one for a week.
pub const FA_POOL: usize = 40;
/// `@fa` with no count names this many.
pub const FA_DEFAULT: usize = 10;

pub(super) const BASE_POSITIONS: [&str; 5] = ["PG", "SG", "SF", "PF", "C"];
/// The longest team name an answer repeats: `@opp`'s note names the opponent on every pick.
pub const MAX_TEAM_NAME: usize = 100;

/// One macro asked of a team's week, with the facts the desk reads for it.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct MacroRequest {
    /// The team's week, as `/v1/week` takes it.
    pub week: Facts,
    /// The stream lanes, pickups still to be made and protections a drop is checked against, and the
    /// pool's teams' games.
    #[serde(default)]
    pub desk: DeskFacts,
    /// The free agents `@fa` weighs, as the backend's search ranks them for the week.
    #[serde(default)]
    pub pool: Vec<FreeAgent>,
    /// The macro, and what it was asked with.
    pub ask: MacroAsk,
}

/// A macro, without its `@`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum MacroName {
    /// The top free agents, by what each adds to the week.
    Fa,
    /// The cheapest player to give up that can be dropped now.
    Worst,
    /// Your players ruled out on the day.
    Out,
    /// Your starters with no game on the day.
    Idle,
    /// Your bench players with a game on the day, none of them ruled out.
    Bench,
    /// The opponent's roster.
    Opp,
}

impl MacroName {
    /// As the shell types it.
    pub fn word(self) -> &'static str {
        match self {
            MacroName::Fa => "@fa",
            MacroName::Worst => "@worst",
            MacroName::Out => "@out",
            MacroName::Idle => "@idle",
            MacroName::Bench => "@bench",
            MacroName::Opp => "@opp",
        }
    }
}

/// The macro that was typed, and where.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
pub struct MacroAsk {
    /// Which macro.
    pub name: MacroName,
    /// `@fa:N`'s N; `FA_DEFAULT` when none.
    #[serde(default)]
    pub n: Option<usize>,
    /// The day the prompt is in, by index; none: today.
    #[serde(default)]
    pub day: Option<usize>,
    /// The reader's IANA zone, for tip times; ET when none or unknown.
    #[serde(default)]
    pub tz: Option<String>,
}

/// Who a macro names, or why it names nobody: `picks` with `about`, or `error` alone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct MacroAnswer {
    /// The players it names, the best answer first. There may be none of them: nobody is out tonight.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picks: Option<Vec<MacroPick>>,
    /// What the list is ("your players ruled out for Tue 12/22").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// Why it can't name anyone here, for the person who typed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl MacroAnswer {
    fn picks(picks: Vec<MacroPick>, about: impl Into<String>) -> Self {
        MacroAnswer { picks: Some(picks), about: Some(about.into()), error: None }
    }
}

/// A player a macro names, with why.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct MacroPick {
    /// The player, as the terminal names him.
    pub player: ShellPlayer,
    /// Why he is named ("BE · LAL 6:30P").
    pub note: String,
}

/// What the macro names. An ask that names a day the week doesn't have is refused (`WEEK_BAD_ASK`).
pub fn answer(req: &MacroRequest) -> Result<MacroAnswer, Refused> {
    check_days(&req.week, req.ask.day)?;
    let desk = Desk::new(&req.week, &req.desk, Choices::default());
    // No league has rosters or names this long: refused before an answer repeats them.
    let opp = &desk.source.opp;
    if desk.source.opponents.len() as i64 > MAX_BOARD_SEATS || opp.name.chars().count() > MAX_TEAM_NAME {
        return Err(Refused::new(
            BAD,
            format!("an opponent with more than {MAX_BOARD_SEATS} players, or a name over {MAX_TEAM_NAME} letters"),
        ));
    }
    Ok(Macros::new(&desk, &req.pool, &req.ask).answer())
}

struct Macros<'d, 'a> {
    desk: &'d Desk<'a>,
    pool: &'a [FreeAgent],
    ask: &'a MacroAsk,
    /// Each player as the shell names him, by ESPN id and where he is ("roster", "opp").
    players: HashMap<(i64, String), ShellPlayer>,
    /// The day it is asked on: the prompt's, else today.
    day: Option<usize>,
    label: String,
    tz: Tz,
}

fn error(message: impl Into<String>) -> MacroAnswer {
    MacroAnswer { error: Some(message.into()), ..MacroAnswer::default() }
}

impl<'d, 'a> Macros<'d, 'a> {
    fn new(desk: &'d Desk<'a>, pool: &'a [FreeAgent], ask: &'a MacroAsk) -> Self {
        let day = ask.day.or(desk.today).or(desk.source.today_index);
        let label = day.map_or_else(|| "today".to_string(), |d| day_label(desk, d));
        let tz = ask.tz.as_deref().and_then(|t| t.parse().ok()).unwrap_or(chrono_tz::America::New_York);
        // The first of a name, as the shell's own list finds him.
        let mut players = HashMap::new();
        for p in shell_players(&desk.source) {
            if let Some(id) = p.espn_id {
                players.entry((id, p.r#where.clone())).or_insert(p);
            }
        }
        Macros { desk, pool, ask, players, day, label, tz }
    }

    /// The player as the shell names him: yours ("roster") or theirs ("opp").
    fn shell(&self, id: i64, place: &str) -> Option<ShellPlayer> {
        self.players.get(&(id, place.to_string())).cloned()
    }

    fn answer(&self) -> MacroAnswer {
        match self.ask.name {
            MacroName::Opp => self.opp(),
            MacroName::Out => self.out(),
            MacroName::Idle | MacroName::Bench => self.lineup(self.ask.name == MacroName::Idle),
            MacroName::Worst => self.worst(),
            MacroName::Fa => self.fa(),
        }
    }

    fn opp(&self) -> MacroAnswer {
        let source = &self.desk.source;
        let picks = source
            .opponents
            .iter()
            .filter_map(|o| {
                let player = self.shell(o.id, "opp")?;
                Some(MacroPick { player, note: joined(&[Some(o.team.as_str()), Some(source.opp.name.as_str())]) })
            })
            .collect();
        MacroAnswer::picks(picks, format!("{}'s roster", source.opp.name))
    }

    fn out(&self) -> MacroAnswer {
        let Some(d) = self.day else { return error("@out needs a day: cd into one") };
        // Whom the day's roster carries, as ESPN holds it (none read: today's roster stands for it).
        let carried = self.desk.source.on_roster.as_ref().and_then(|r| r.get(d)?.as_ref());
        let picks = week_roster(&self.desk.source)
            .into_iter()
            .filter(|p| carried.is_none_or(|ids| ids.contains(&p.id)))
            .filter_map(|p| {
                let player = self.shell(p.id, "roster")?;
                let game = p.games.get(d)?.as_ref().filter(|g| g.out)?;
                let why = game.ruling.as_ref().and_then(|r| r.reason.as_deref()).or(p.injury.as_deref());
                Some(MacroPick { player, note: joined(&[Some("out"), why, game.opp.as_deref()]) })
            })
            .collect();
        MacroAnswer::picks(picks, format!("your players ruled out for {}", self.label))
    }

    /// `@idle` (starters with no game) or `@bench` (bench players with one), on the day's lineup as ESPN
    /// holds it.
    fn lineup(&self, idle: bool) -> MacroAnswer {
        let Some(d) = self.day else { return error(format!("{} needs a day: cd into one", self.ask.name.word())) };
        let Some(board) = self.desk.raw.get(d).and_then(Option::as_ref) else {
            return error(format!("{}'s lineup can't be read", self.label));
        };
        let mine = week_roster(&self.desk.source);
        let date = self.desk.source.days.get(d).map_or("", |x| x.date.as_str());
        let out =
            |id: i64| mine.iter().find(|r| r.id == id).and_then(|r| r.games.get(d)?.as_ref()).is_some_and(|g| g.out);
        let picks = board
            .players
            .iter()
            .filter_map(|p| {
                let player = self.shell(p.player_id, "roster")?;
                let slot = p.lineup_slot_id;
                let named = if idle {
                    is_active_slot(slot) && !p.has_game_today
                } else {
                    slot == BENCH_SLOT_ID && p.has_game_today && !out(p.player_id)
                };
                let note = if idle {
                    format!("{} · no game", slot_name(slot))
                } else {
                    format!("BE · {}", game_label(p, date, self.tz))
                };
                named.then_some(MacroPick { player, note })
            })
            .collect();
        let about = if idle {
            format!("your starters with no game {}", self.label)
        } else {
            format!("your bench players with a game {}", self.label)
        };
        MacroAnswer::picks(picks, about)
    }

    /// The cheapest player to give up, over the rest of the season, among those a drop made now isn't
    /// refused for.
    fn worst(&self) -> MacroAnswer {
        const NOBODY: &str = "nobody on your roster can be dropped now";
        let droppable: Vec<&SourcePlayer> =
            week_roster(&self.desk.source).into_iter().filter(|p| self.desk.drop_refusal(p.id).is_none()).collect();
        // The first of the cheapest, as the roster lists them.
        let cheapest = |a: &&&SourcePlayer, b: &&&SourcePlayer| {
            drop_price(a).partial_cmp(&drop_price(b)).unwrap_or(Ordering::Equal)
        };
        let Some(worst) = droppable.iter().min_by(cheapest) else { return error(NOBODY) };
        let Some(player) = self.shell(worst.id, "roster") else { return error(NOBODY) };
        let priced = match worst.season {
            Some(ros) => format!("ROS {} a game", num(ros)),
            None => format!("{} a game", num(worst.avg)),
        };
        let note = format!("{priced}, lowest of the {} you can drop · not protected", droppable.len());
        MacroAnswer::picks(vec![MacroPick { player, note }], "the engine's drop")
    }

    /// The search's first `FA_POOL` free agents by what each adds to the week, into an open spot: made
    /// now, or on the prompt's day when a pickup can be scheduled for it.
    fn fa(&self) -> MacroAnswer {
        let desk = self.desk;
        let from = self.ask.day.filter(|&d| schedulable(desk, d));
        // The day he would count from, as his gain counts him: an add made now after today's first tip
        // counts from tomorrow.
        let lands = from.or(desk.adds_from);
        let now = desk.finish_with(&[]).week;
        let gain = |fa: &FreeAgent| desk.finish_with(&[desk.coming(fa, None, from)]).week - now;
        let mut ranked: Vec<(&FreeAgent, f64)> = self.pool.iter().take(FA_POOL).map(|fa| (fa, gain(fa))).collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
        ranked.truncate(self.ask.n.unwrap_or(FA_DEFAULT));
        let picks: Vec<MacroPick> = ranked
            .into_iter()
            .map(|(fa, gain)| {
                let games = match lands {
                    None => fa.games_remaining,
                    Some(f) => fa.game_days.iter().filter(|&&g| g >= f).count() as i64,
                };
                let waivers = if fa.acquisition_status.as_deref() == Some("waivers") { " · waivers" } else { "" };
                let plural = if games == 1 { "" } else { "s" };
                let note = format!("{} · {games} game{plural} · {}{waivers}", signed(gain), fa.team);
                MacroPick { player: market_player(fa), note }
            })
            .collect();
        let since = if from.is_some() { format!(" from {}", self.label) } else { String::new() };
        let about = format!("the top {} free agents by what each adds to your week{since}", picks.len());
        MacroAnswer::picks(picks, about)
    }
}

/// A free agent as the shell names him.
pub(super) fn free_agent(fa: &FreeAgent) -> ShellPlayer {
    let pos: Vec<&str> = fa.valid_positions.iter().map(String::as_str).filter(|p| BASE_POSITIONS.contains(p)).collect();
    ShellPlayer {
        name: fa.name.clone(),
        team: Some(fa.team.clone()),
        pos: (!pos.is_empty()).then(|| pos.join("/")),
        nba_id: fa.nba_player_id,
        espn_id: Some(fa.player_id),
        r#where: "fa".into(),
    }
}

/// "Tue 12/22".
pub(crate) fn day_label(desk: &Desk, d: usize) -> String {
    match desk.source.days.get(d) {
        Some(day) => {
            let mut md = day.date.split('-').skip(1).map(|x| x.parse::<u32>().unwrap_or(0));
            let (m, dd) = (md.next().unwrap_or(0), md.next().unwrap_or(0));
            format!("{} {m}/{dd}", day.dow)
        }
        None => format!("day {}", d + 1),
    }
}

/// A board player's game, as the phone's lineup words it: "@LAL 7:30P".
pub(crate) fn game_label(p: &LineupPlayer, date: &str, tz: Tz) -> String {
    if !p.has_game_today {
        return "No game".into();
    }
    let time = tip(p.game_time_et.as_deref(), date, tz);
    let parts: Vec<&str> =
        [p.opponent.as_deref().unwrap_or(""), time.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        "Game today".into()
    } else {
        parts.join(" ")
    }
}

/// The parts there are, " · " between them.
fn joined(parts: &[Option<&str>]) -> String {
    parts.iter().flatten().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ")
}

/// One decimal place as the browser prints one (`toFixed(1)`): an exact half rounds away from zero.
pub fn fixed1(x: f64) -> String {
    if x == 0.0 {
        return "0.0".into();
    }
    let quarters = x * 4.0;
    if quarters.fract() == 0.0 && quarters.abs() < 1e15 && (quarters as i64) % 2 != 0 {
        return format!("{:.1}", (x * 10.0).round() / 10.0);
    }
    format!("{x:.1}")
}

/// A value as the shell prints one: a decimal, or a dot for none.
fn num(x: f64) -> String {
    if x.is_nan() {
        "·".into()
    } else {
        fixed1(x)
    }
}

/// "1,234.5", as the desk prints points.
fn pts(x: f64) -> String {
    let text = fixed1(x);
    let (sign, digits) = text.strip_prefix('-').map_or(("", text.as_str()), |d| ("-", d));
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, "0"));
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{sign}{grouped}.{frac}")
}

/// "+8.3", "−2.0" (a real minus sign), "0.0" for less than a twentieth either way.
fn signed(x: f64) -> String {
    if x.abs() < 0.05 {
        return "0.0".into();
    }
    format!("{}{}", if x > 0.0 { "+" } else { "\u{2212}" }, pts(x.abs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_place_rounds_as_the_browser_does() {
        // An exact half goes away from zero; anything else to the nearest.
        assert_eq!(fixed1(0.25), "0.3");
        assert_eq!(fixed1(-0.25), "-0.3");
        assert_eq!(fixed1(12.75), "12.8");
        assert_eq!(fixed1(0.15), "0.1"); // 0.1499999...
        assert_eq!(fixed1(1.05), "1.1"); // 1.0500000...04
        assert_eq!(fixed1(-0.0), "0.0");
        assert_eq!(fixed1(-0.04), "-0.0");
        assert_eq!(pts(1234.56), "1,234.6");
        assert_eq!(pts(999.96), "1,000.0");
        assert_eq!(signed(8.25), "+8.3");
        assert_eq!(signed(-2.0), "\u{2212}2.0");
        assert_eq!(signed(0.049), "0.0");
        assert_eq!(signed(-0.05), "\u{2212}0.1");
    }
}
