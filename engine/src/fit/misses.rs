//! What each number would have to do with a past morning's misses: the miss of every game priced, and
//! how much of it a step of each number takes away. Added up, they say where the numbers belong
//! (`squares`).

use chrono::{Duration, NaiveDate};
use indexmap::IndexMap;
use serde_json::Value;

use crate::coefficients::Coefficients;
use crate::fit::numbers::{Number, Part, Whom};
use crate::fit::squares::Squares;
use crate::model::{
    absence_bucket, blend_rates, bucket, build_morning, days_of, generic_prior, league_level, minutes_for, near_share,
    outlooks, own_games, rates_of, role_of, usage_factor, word_said, Level, Line, Morning, Outlook, PlayerState,
    Positions, Said, Totals, FG3A, FG3M, FGA, FGM, FTA, FTM, USAGE_LINE, VOLUME_KEYS,
};
use crate::opponent::Opponents;
use crate::replay::{At, Night, Nights, Season};
use crate::snapshot::Inputs;

/// The days ahead whose games a morning is fitted on: tonight's, and enough of the season's to say
/// what a number that fades with distance fades to.
const AHEAD: [i64; 6] = [0, 7, 28, 56, 91, 126];
/// A number is moved by this much of a step to see what it does.
const NUDGE: f64 = 0.1;
/// What a game says of a player's rates: each volume at his real minutes, and the makes of each kind
/// of shot at his real attempts.
const RATES: usize = VOLUME_KEYS.len() + 3;

/// One of a player's games to be priced and looked up.
struct Game {
    /// Which of his team's remaining games it is (0: the next).
    ahead: usize,
    day: NaiveDate,
    /// His minutes and line in it; `None`: he did not play.
    had: Option<(f64, Line)>,
}

/// A player on a morning, with what has been said of him and the games he is judged on.
struct Him<'a> {
    id: i64,
    said: Said<'a>,
    games: Vec<Game>,
}

/// A morning read once, for all its players: who is missing around each of them hangs on the others.
struct Priced {
    morning: Morning,
    looks: IndexMap<i64, Outlook>,
    generic: Option<Totals>,
    /// Who each night is against, as the scoreboard sizes one (`replay::score_morning`).
    against: Option<Opponents>,
}

impl Priced {
    fn on(inputs: &Inputs, coeffs: &Coefficients) -> Priced {
        let morning = build_morning(
            &inputs.lines,
            &inputs.priors,
            &inputs.ahead,
            inputs.as_of,
            &inputs.teams,
            &inputs.ages,
            &Positions { of: inputs.positions.clone(), lift: coeffs.position_lift },
            &inputs.finished,
        );
        let looks = outlooks(&morning, coeffs, &inputs.known, &inputs.statuses, &inputs.words);
        let generic = generic_prior(&morning);
        let against = coeffs.opponent.as_ref().map(|o| Opponents::of(o, &inputs.lines, &inputs.games));
        Priced { morning, looks, generic, against }
    }
}

/// The players of a morning whose team plays on one of the nights ahead: as `replay::score_morning`
/// counts them, by the team they were on that morning.
fn players<'a>(season: &Season, nights: &'a Nights, inputs: &'a Inputs, priced: &Priced) -> Vec<Him<'a>> {
    let as_of = inputs.as_of;
    let ahead: Vec<(NaiveDate, &Night)> = AHEAD
        .iter()
        .filter_map(|days| {
            let day = as_of + Duration::days(*days);
            Some((day, nights.of.get(&day)?))
        })
        .collect();
    let mut out = Vec::new();
    for (&id, state) in &priced.morning.players {
        let Some(team) = &state.team else { continue };
        let days = days_of(&priced.morning, state);
        let games: Vec<Game> = ahead
            .iter()
            .filter(|(day, night)| {
                let settled = *day + Duration::days(1);
                night.teams.contains(team)
                    && (*day == as_of || season.team_on(id, settled, At::Morning).is_none_or(|now| now == team))
            })
            .filter_map(|(day, night)| {
                let had = night.had.get(&id).map(|line| (line.min, line.stats.to_line()));
                Some(Game { ahead: days.binary_search(day).ok()?, day: *day, had })
            })
            .collect();
        if !games.is_empty() {
            let (known, status, word) = (inputs.known.get(&id), inputs.statuses.get(&id), inputs.words.get(&id));
            out.push(Him { id, said: Said { known, status, word }, games });
        }
    }
    out
}

/// What `coeffs` say of a player's games: one number a game that `had` answers. The same parts of the
/// model a morning is built with, on the few games asked about and without the rest of a row, because
/// every number of a part asks it anew.
fn says(part: Part, him: &Him, priced: &Priced, level: Option<&Level>, coeffs: &Coefficients, out: &mut Vec<f64>) {
    out.clear();
    let (state, look) = (&priced.morning.players[&him.id], &priced.looks[&him.id]);
    let days = days_of(&priced.morning, state);
    let last = him.games.last().map_or(0, |game| game.ahead + 1);
    let played = || him.games.iter().filter_map(|game| Some((game, game.had.as_ref()?)));
    let night = |game: &Game| priced.against.as_ref()?.night(state.team.as_deref()?, game.day);
    match part {
        Part::Chances => {
            let (chances, _short) = own_games(&priced.morning, state, &days[..last], him.said, coeffs);
            out.extend(him.games.iter().map(|game| chances[game.ahead]));
        }
        Part::Minutes => {
            let (_chances, short) = own_games(&priced.morning, state, &days[..last], him.said, coeffs);
            let role = role_of(state, coeffs);
            out.extend(played().map(|(game, _)| {
                let missing = Some(look.missing[game.ahead]);
                let usual = minutes_for(role.as_ref(), state, missing, coeffs, Some(game.ahead));
                let usual = usual * (1.0 - short[game.ahead]);
                night(game).map_or(usual, |night| night.minutes(usual))
            }));
        }
        Part::Rates => {
            let season = rates_of(state, coeffs, priced.generic.as_ref(), None);
            let near = level.map(|level| rates_of(state, coeffs, priced.generic.as_ref(), Some(level)));
            for (game, (minutes, line)) in played() {
                let rates = near.as_ref().map_or(season, |near| {
                    let share = near_share(priced.morning.as_of, game.day, coeffs.near_days());
                    blend_rates(&season, near, share)
                });
                let rates = night(game).map_or(rates, |night| night.rates(&rates));
                let usage = usage_factor(state, Some(look.missing_usage[game.ahead]), coeffs);
                out.extend(VOLUME_KEYS.iter().map(|&k| rates[k] * minutes * if USAGE_LINE[k] { usage } else { 1.0 }));
                let at_his = shots(&rates).into_iter().zip(shots(line));
                out.extend(at_his.map(|((made, tried), (_, his))| if tried > 0.0 { his * made / tried } else { 0.0 }));
            }
        }
    }
}

/// Makes and attempts of twos, threes and free throws.
fn shots(line: &Line) -> [(f64, f64); 3] {
    [(line[FGM] - line[FG3M], line[FGA] - line[FG3A]), (line[FG3M], line[FG3A]), (line[FTM], line[FTA])]
}

/// What happened in the games `says` speaks of, in its order.
fn had(part: Part, him: &Him, out: &mut Vec<f64>) {
    out.clear();
    for game in &him.games {
        match (part, &game.had) {
            (Part::Chances, had) => out.push(f64::from(u8::from(had.is_some()))),
            (Part::Minutes, Some((minutes, _))) => out.push(*minutes),
            (Part::Rates, Some((_, line))) => {
                out.extend(VOLUME_KEYS.iter().map(|&k| line[k]));
                out.extend(shots(line).map(|(made, _)| made));
            }
            _ => {}
        }
    }
}

/// How many kinds of answer a game gives, each with misses of its own size.
pub fn kinds(part: Part) -> usize {
    if part == Part::Rates {
        RATES
    } else {
        1
    }
}

/// Whether a player's price reads the number at all.
fn reads(number: &Number, state: &PlayerState, said: &Said) -> bool {
    match number.whom {
        Whom::All => true,
        Whom::Bucket(on) => absence_bucket(state.streak, state.pre, said.known) == on || bucket(state.streak) == on,
        Whom::Told(told, on) => {
            let curve = absence_bucket(state.streak, state.pre, said.known);
            curve == on && said.word.and_then(|word| word_said(curve, word)) == Some(told)
        }
    }
}

/// A file, and each of `numbers` moved a little from it, ready to price.
pub struct Nudged<'a> {
    part: Part,
    numbers: &'a [Number],
    base: Coefficients,
    /// The file with that number moved, and by how many steps.
    each: Vec<(Coefficients, f64)>,
}

impl<'a> Nudged<'a> {
    pub fn of(part: Part, numbers: &'a [Number], doc: &Value) -> Result<Nudged<'a>, String> {
        let nudged = |number: &Number, by: f64| {
            let mut to = doc.clone();
            number.moved(&mut to, by);
            let steps = number.steps(doc, &to);
            (to, steps)
        };
        let each = numbers.iter().map(|number| {
            let (up, steps) = nudged(number, NUDGE);
            // one at its ceiling is moved down, to see what it does all the same
            let (to, steps) = if steps > NUDGE / 2.0 { (up, steps) } else { nudged(number, -NUDGE) };
            Ok((Coefficients::from_json(&to)?, steps))
        });
        Ok(Nudged { part, numbers, base: Coefficients::from_json(doc)?, each: each.collect::<Result<_, String>>()? })
    }

    /// Add up a morning's misses, and what each number has to do with them.
    pub(crate) fn add(&self, season: &Season, nights: &Nights, inputs: &Inputs, sums: &mut Squares) {
        let part = self.part;
        let base = Priced::on(inputs, &self.base);
        let reread: Vec<Option<Priced>> = self
            .numbers
            .iter()
            .zip(&self.each)
            .map(|(number, (moved, _))| number.rereads().then(|| Priced::on(inputs, moved)))
            .collect();
        let level_on = |priced: &Priced, coeffs: &Coefficients| {
            (part == Part::Rates).then(|| league_level(&priced.morning, coeffs)).flatten()
        };
        let level = level_on(&base, &self.base);
        let levels: Vec<Option<Level>> = self.each.iter().map(|(moved, _)| level_on(&base, moved)).collect();
        let (mut was, mut said, mut did) = (Vec::new(), Vec::new(), Vec::new());
        // of each game, which numbers move its price and by how much a step
        let mut slopes: Vec<Vec<(usize, f64)>> = Vec::new();
        for him in players(season, nights, inputs, &base) {
            had(part, &him, &mut did);
            if did.is_empty() {
                continue;
            }
            says(part, &him, &base, level.as_ref(), &self.base, &mut was);
            slopes.iter_mut().for_each(Vec::clear);
            slopes.resize(was.len().max(slopes.len()), Vec::new());
            let state = &base.morning.players[&him.id];
            for i in (0..self.numbers.len()).filter(|&i| reads(&self.numbers[i], state, &him.said)) {
                let (moved, steps) = &self.each[i];
                let priced = reread[i].as_ref().unwrap_or(&base);
                says(part, &him, priced, levels[i].as_ref(), moved, &mut said);
                for ((slopes, was), said) in slopes.iter_mut().zip(&was).zip(&said) {
                    if said != was {
                        slopes.push((i, (said - was) / steps));
                    }
                }
            }
            for (at, ((was, did), slopes)) in was.iter().zip(&did).zip(&slopes).enumerate() {
                sums.add(at % kinds(part), did - was, slopes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coefficients::bundled;
    use crate::load::StatusTable;
    use crate::opponent::Opponent;
    use crate::replay::tests::{day, season_of};
    use crate::snapshot::build;

    /// What a part says of a game is what the model does, sized for who the night is against: the
    /// shortcut is one in time only.
    #[test]
    fn a_game_is_priced_as_the_model_prices_it() {
        let (season, live) = (season_of(60), bundled().unwrap());
        let with = |opponent| Coefficients { opponent, ..live.clone() };
        let lopsided = Opponent { lopsided: 0.5, ..live.opponent.clone().unwrap() };
        // his form without the league's level has a pace of its own
        let form = Coefficients { near_rates_half_life: 0.0, ..live.clone() };
        assert!(form.form_games > 0.0);
        for coeffs in [live.clone(), with(None), with(Some(lopsided)), form] {
            priced_as_the_model_does(&season, &coeffs);
        }
    }

    fn priced_as_the_model_does(season: &Season, coeffs: &Coefficients) {
        let nights = Nights::of(season);
        let mut sized = 0;
        // player 3 has just changed teams, and player 1 misses the games on days 8 and 10
        for n in [4, 8, 11, 12, 30] {
            let inputs = season.morning(day(n), At::Morning, &StatusTable::default());
            let (built, priced) = (build(&inputs, coeffs), Priced::on(&inputs, coeffs));
            let against = coeffs.opponent.as_ref().map(|o| Opponents::of(o, &inputs.lines, &inputs.games));
            let level = league_level(&priced.morning, coeffs);
            let him = players(season, &nights, &inputs, &priced);
            assert_eq!(him.len(), 3, "day {n}");
            for him in &him {
                let model = &built.projections[&him.id];
                let team = priced.morning.players[&him.id].team.as_deref().unwrap();
                let of = |part, level: Option<&Level>| {
                    let mut out = Vec::new();
                    says(part, him, &priced, level, coeffs, &mut out);
                    out
                };
                let ahead = |game: &Game| &model.games_ahead[game.ahead];
                let night = |game: &Game| against.as_ref().map(|of| of.night(team, game.day).unwrap());
                let played: Vec<&Game> = him.games.iter().filter(|game| game.had.is_some()).collect();
                let chances: Vec<f64> = him.games.iter().map(|game| ahead(game).chance).collect();
                let minutes = |game: &&Game| {
                    let usual = ahead(game).minutes;
                    night(game).map_or(usual, |night| night.minutes(usual))
                };
                assert_eq!(of(Part::Chances, None), chances, "day {n}, player {}", him.id);
                let said = of(Part::Minutes, None);
                assert_eq!(said, played.iter().map(minutes).collect::<Vec<_>>(), "day {n}, player {}", him.id);
                let rates = of(Part::Rates, level.as_ref());
                assert_eq!(rates.len(), played.len() * RATES);
                for (game, said) in played.iter().zip(rates.chunks(RATES)) {
                    let (minutes, line) = game.had.unwrap();
                    let usage = |k: usize| if USAGE_LINE[k] { ahead(game).usage } else { 1.0 };
                    let usual = model.rates_on(game.day);
                    let usual: Line = std::array::from_fn(|k| usual[k] * minutes * usage(k));
                    let told = night(game).map_or(usual, |night| night.rates(&usual));
                    sized += usize::from(told != usual);
                    let volumes = VOLUME_KEYS.iter().map(|&k| told[k]);
                    let made =
                        shots(&told).into_iter().zip(shots(&line)).map(|((made, tried), his)| his.1 * made / tried);
                    for (k, (said, told)) in said.iter().zip(volumes.chain(made)).enumerate() {
                        assert!((said - told).abs() < 1e-9, "day {n}, player {}, answer {k}", him.id);
                    }
                }
            }
        }
        assert_eq!(sized > 0, coeffs.opponent.is_some());
    }
}
