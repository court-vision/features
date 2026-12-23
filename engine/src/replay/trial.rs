//! An idea from the list, tried: its values picked, and put on the board.
//!
//! An idea with values to choose would look better than it is if they were chosen on the seasons
//! it is then scored on. So each season is scored on the values the *other* seasons pick
//! (`Aim`), and the board is those seasons put together. What would go live is the pick over all of
//! them; how many seasons agreed with it says how steady the choice is.

use std::collections::BTreeSet;

use chrono::NaiveDate;

use crate::experiments::{Aim, Idea, Tried, Values, Verdict};
use crate::replay::board::{Board, Replayed};
use crate::replay::report::Compared;

/// Which of `variants` does best at what the idea aims for, over the seasons `keep` keeps.
fn best(base: &Board, variants: &[Board], aim: Aim, keep: impl Fn(&str) -> bool) -> usize {
    let base = base.only(&keep);
    let gains = variants.iter().map(|variant| base.gain(&variant.only(&keep), aim));
    // the first of the best, so a tie goes to the one the file lists first
    gains.enumerate().fold((0, f64::NEG_INFINITY), |best, (i, gain)| if gain > best.1 { (i, gain) } else { best }).0
}

/// The run of the live model, summed up once for the ideas held to it.
#[derive(Clone, Debug)]
pub struct Base {
    pub model: String,
    board: Board,
    seasons: BTreeSet<String>,
    nights: usize,
    lines: usize,
}

impl Base {
    pub fn of(model: &str, run: &Replayed) -> Base {
        let own = || run.morning.nights.iter().filter(|night| night.days_ahead == 0);
        Base {
            model: model.to_string(),
            board: Board::of(run),
            seasons: own().map(|night| night.season.clone()).collect(),
            nights: own().count(),
            lines: own().map(|night| night.played).sum(),
        }
    }
}

/// The digits a figure is logged with: more would only be noise in the file.
fn short(value: f64) -> f64 {
    format!("{value:.4e}").parse().unwrap_or(value)
}

fn shortened(held: Compared) -> Compared {
    Compared {
        base: short(held.base),
        idea: short(held.idea),
        gain: short(held.gain),
        noise: short(held.noise),
        ..held
    }
}

/// What the runs of an idea come to: `runs` are its variants' (`Idea::variants`), in order, over
/// the same mornings as the base.
pub fn tried(base: &Base, idea: &Idea, variants: &[Values], runs: &[Replayed], on: NaiveDate) -> Result<Tried, String> {
    if base.seasons.len() < 2 {
        return Err("an idea is tried on two seasons or more: each is scored on what the others pick".into());
    }
    if variants.is_empty() || variants.len() != runs.len() {
        return Err(format!("{}: {} runs of {} variants", idea.id, runs.len(), variants.len()));
    }
    let boards: Vec<Board> = runs.iter().map(Board::of).collect();
    let whole = best(&base.board, &boards, idea.aim, |_| true);
    let (mut held_out, mut agreed) = (Board::default(), 0);
    for season in &base.seasons {
        let pick = best(&base.board, &boards, idea.aim, |other| other != season);
        agreed += usize::from(pick == whole);
        held_out.extend(boards[pick].only(|other| other == season));
    }
    let mut board = base.board.marks(&held_out);
    let mut groups = base.board.groups(&held_out);
    // on a single stretch (the rest of the season, when only one season is over) nothing says how far
    // luck moves it, and nothing can be made of it
    board.retain(|mark| mark.held.noise.is_finite());
    groups.retain(|mark| mark.held.noise.is_finite());
    board.iter_mut().for_each(|mark| mark.held = shortened(mark.held));
    groups.iter_mut().for_each(|mark| mark.held = shortened(mark.held));
    Ok(Tried {
        idea: idea.id.clone(),
        on,
        model: base.model.clone(),
        seasons: base.seasons.iter().cloned().collect(),
        nights: base.nights,
        lines: base.lines,
        variants: variants.len(),
        values: variants[whole].clone(),
        agreed,
        verdict: Verdict::of(&board),
        board,
        groups,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::experiments::{ideas, Figure, When};
    use crate::replay::report::Reads;
    use crate::replay::{Decided, Rest, Run, Scored};
    use crate::scorecard::{Miss, Odds, Score};

    const SEASONS: [&str; 4] = ["2022-23", "2023-24", "2024-25", "2025-26"];

    fn miss(squared: f64) -> Miss {
        Miss { n: 10, said: 10.0, had: 10.0, off: 5.0, squared }
    }

    /// A run of four seasons, two months each, whose squared miss in points is `points` of the season.
    fn run(points: impl Fn(&str) -> f64, picked: f64) -> Replayed {
        let mut run = Run::default();
        for season in SEASONS {
            let first = NaiveDate::from_ymd_opt(season[..4].parse().unwrap(), 11, 1).unwrap();
            for (month, days_ahead) in [(0, 0), (1, 0), (0, 28), (1, 28)] {
                let as_of = first + chrono::Duration::days(28 * month);
                run.nights.push(Scored {
                    season: season.into(),
                    as_of,
                    game_date: as_of + chrono::Duration::days(days_ahead),
                    days_ahead,
                    players: 12,
                    played: 10,
                    score: Score {
                        points: miss(points(season)),
                        minutes: miss(40.0),
                        points_at_his_minutes: Miss::default(),
                        stats: BTreeMap::new(),
                        against_average: BTreeMap::new(),
                        chance: Odds { n: 12, said: 10.0, played: 10, squared: 2.0 },
                        chance_bins: Vec::new(),
                        groups: Vec::new(),
                    },
                    by_average: Vec::new(),
                    decided: (days_ahead == 0).then_some(Decided { picks: 3, picked, calls: 0, right: 0.0 }),
                });
            }
            let as_of = first;
            run.rest.push(Rest {
                season: season.into(),
                as_of,
                points: miss(points(season)),
                minutes: miss(9.0),
                games: miss(9.0),
            });
        }
        let tonight = run.nights.iter().filter(|night| night.days_ahead == 0).cloned().collect();
        Replayed { morning: run, tipoff: Run { nights: tonight, rest: Vec::new() } }
    }

    fn idea() -> Idea {
        ideas(r#"[{"id": "a", "name": "A", "why": "", "kind": "new", "grid": {"z": [1, 2]}}]"#).unwrap().remove(0)
    }

    fn mark(found: &Tried, when: When, figure: Figure) -> (Compared, Reads) {
        let mark = found.board.iter().find(|m| (m.when, m.figure) == (when, figure)).unwrap();
        (mark.held, mark.reads)
    }

    #[test]
    fn each_season_is_scored_on_what_the_others_pick() {
        let base = Base::of("live", &run(|_| 100.0, 60.0));
        // the first is best everywhere but for one season, where the second is by far
        let first = run(|season| if season == "2025-26" { 100.0 } else { 81.0 }, 66.0);
        let second = run(|season| if season == "2025-26" { 1.0 } else { 100.0 }, 60.0);
        let idea = idea();
        let on = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        let found = tried(&base, &idea, &idea.variants(), &[first, second], on).unwrap();
        // over all four the second wins on the strength of that one season, and only when it is not
        // the one being scored: there the others pick the first
        assert_eq!((found.values["z"], found.agreed), (2.0, 3));
        let (held, _) = mark(&found, When::Tonight, Figure::Points);
        assert_eq!(
            (held.gain, held.better, held.worse, held.seasons),
            (0.0, 0, 0, 4),
            "none of its own luck is counted"
        );
        assert_eq!((found.nights, found.lines, found.variants, found.verdict), (8, 80, 2, Verdict::Same));
    }

    #[test]
    fn the_board_holds_an_idea_to_every_distance() {
        let base = Base::of("live", &run(|_| 100.0, 60.0));
        let better = run(|season| if season == "2025-26" { 80.9 } else { 81.0 }, 66.0);
        let idea = idea();
        let on = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        let found = tried(&base, &idea, &idea.variants(), &[better.clone(), better], on).unwrap();
        for when in [When::Tonight, When::Tipoff, When::Month, When::RestOfSeason] {
            let (held, reads) = mark(&found, when, Figure::Points);
            assert!((held.gain - 0.1).abs() < 1e-3 && held.better == 4 && reads == Reads::Better, "{when:?} {held:?}");
        }
        let (picks, _) = mark(&found, When::Tonight, Figure::Pickups);
        assert_eq!((picks.base, picks.idea, picks.gain), (20.0, 22.0, 0.1));
        assert_eq!(mark(&found, When::Month, Figure::Minutes).1, Reads::Same);
        // no call was close and no night was a week ahead: nothing is said of either
        assert!(found.board.iter().all(|m| m.figure != Figure::CloseCalls && m.when != When::Week));
        assert_eq!((found.verdict, found.agreed), (Verdict::Better, 4));
        assert_eq!(found.values["z"], 1.0, "a tie goes to the first listed");
    }

    #[test]
    fn a_figure_of_a_single_stretch_is_left_off_the_board() {
        let one_over = |points: f64| {
            let mut run = run(|_| points, 60.0);
            run.morning.rest.retain(|rest| rest.season == "2025-26");
            run
        };
        let (idea, on) = (idea(), NaiveDate::from_ymd_opt(2026, 12, 23).unwrap());
        let runs = [one_over(81.0), one_over(90.0)];
        let found = tried(&Base::of("live", &one_over(100.0)), &idea, &idea.variants(), &runs, on).unwrap();
        assert!(found.board.iter().all(|m| m.when != When::RestOfSeason) && !found.board.is_empty());
        // a line of the log has to be one the list can read
        assert_eq!(serde_json::from_str::<Tried>(&serde_json::to_string(&found).unwrap()).unwrap(), found);
    }

    #[test]
    fn one_season_is_not_enough() {
        let mut alone = run(|_| 100.0, 60.0);
        alone.morning.nights.retain(|night| night.season == "2025-26");
        let idea = idea();
        let on = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        let refused = tried(&Base::of("live", &alone), &idea, &idea.variants(), &[alone.clone(), alone], on);
        assert!(refused.unwrap_err().contains("two seasons"));
    }
}
