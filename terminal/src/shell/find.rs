//! What is typed after `/` in a full-screen view, and finding plays by it: every word typed has to
//! be in the play, by its line ("step-back three"), the players its line names by their whole names,
//! its team and its quarter ("warriors q4"). The same rule as the search on Scout's plays
//! (`src/lib/play-search.ts` in frontend): a change to one is a change to both.

use std::collections::HashMap;
use std::ops::Range;

use ratatui::style::Modifier;

use super::paths::fold;
use super::plays::{team_of, Play};
use super::print::Seg;
use crate::view::{Key, MUTED, SOFT, TEXT};

/// Where the words of a text are, the apostrophe in one included, and an accent that is a character
/// of its own; what a hyphen joins is two ("step-back").
fn words_at(text: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = vec![];
    let mut on = false;
    for (i, c) in text.char_indices() {
        let letter = c.is_alphanumeric();
        if letter && !on {
            out.push(i..i);
        }
        on = letter || (on && matches!(c, '\'' | '’' | '\u{300}'..='\u{36f}'));
        if let Some(word) = out.last_mut().filter(|_| on) {
            word.end = i + c.len_utf8();
        }
    }
    out
}

/// A word as it is matched: without case, accents or apostrophes.
fn plain(word: &str) -> String {
    fold(word).replace(['\'', '’'], "")
}

fn words_of(text: &str) -> impl Iterator<Item = String> + '_ {
    words_at(text).into_iter().map(|w| plain(&text[w]))
}

/// How much of a word a typed one is, in letters: its start, or all of it when typed as more than
/// one ("rebounds"). A number is only ever itself: 3 isn't 30.
fn covers(word: &str, typed: &str) -> usize {
    let long = word.chars().count();
    let more = || typed.strip_suffix('s') == Some(word) && long > 2;
    if typed.bytes().all(|b| b.is_ascii_digit()) {
        return if word == typed { long } else { 0 };
    }
    match word.starts_with(typed) {
        true => typed.chars().count(),
        false if more() => long,
        false => 0,
    }
}

/// "4th quarter", "2nd overtime".
fn period_words(n: i64) -> String {
    let nth = |n: i64| match n {
        1 => "1st".into(),
        2 => "2nd".into(),
        3 => "3rd".into(),
        n => format!("{n}th"),
    };
    match n {
        ..=4 => format!("q{n} {} quarter", nth(n)),
        5 => "q5 ot overtime".into(),
        _ => format!("q{n} ot{} {} overtime", n - 4, nth(n - 4)),
    }
}

/// The words plays are searched for.
#[derive(Debug, Clone, Default)]
pub(super) struct Find {
    words: Vec<String>,
    /// The words of players' whole names, by NBA id, where they are known.
    names: HashMap<i64, Vec<String>>,
}

impl Find {
    pub(super) fn new<'a>(typed: &str, names: impl Iterator<Item = (i64, &'a str)>) -> Find {
        let words: Vec<String> = words_of(typed).collect();
        let names = match words.is_empty() {
            true => HashMap::new(),
            false => names.map(|(id, n)| (id, words_of(n).collect())).collect(),
        };
        Find { words, names }
    }

    /// Whether a play has every one of the words; with none, every play does.
    pub(super) fn takes(&self, p: &Play) -> bool {
        if self.words.is_empty() {
            return true;
        }
        let mut said: Vec<String> = vec![];
        for text in [p.player.as_deref(), Some(&p.words), p.note.as_deref()] {
            said.extend(words_of(text.unwrap_or("")));
        }
        // A player's whole name counts where the line names him: nothing is found by one the reader
        // can't see in it (who blocked a missed shot).
        let line = said.len();
        for name in p.players.iter().filter_map(|id| self.names.get(id)) {
            if name.iter().any(|w| w.len() > 2 && said[..line].contains(w)) {
                said.extend(name.iter().cloned());
            }
        }
        let team = p.team.as_deref().unwrap_or("");
        let shot = p
            .made
            .map_or("", |made| if made { "made" } else { "missed" });
        let (city, nick) = team_of(team).map_or(("", ""), |t| (t.city, t.nick));
        for text in [team, city, nick, &period_words(p.period), &p.kind, shot] {
            said.extend(words_of(text));
        }
        let has = |typed: &String| said.iter().any(|w| covers(w, typed) > 0);
        self.words.iter().all(has)
    }

    /// A line with what was typed standing out in it, to show why its play was found. Words side by
    /// side are one mark.
    pub(super) fn mark(&self, line: Vec<Seg>) -> Vec<Seg> {
        if self.words.is_empty() {
            return line;
        }
        line.into_iter().flat_map(|s| self.marked(s)).collect()
    }

    fn marked(&self, seg: Seg) -> Vec<Seg> {
        let text = seg.text.as_str();
        let mut hits: Vec<Range<usize>> = vec![];
        for at in words_at(text) {
            let shown = &text[at.clone()];
            let word = plain(shown);
            let letters = self.words.iter().map(|t| covers(&word, t)).max();
            let Some(letters) = letters.filter(|n| *n > 0) else {
                continue;
            };
            // With an apostrophe taken out of it, letters no longer line up: the whole word then.
            let same = shown.chars().count() == word.chars().count();
            let end = shown.char_indices().nth(letters).filter(|_| same);
            let end = at.start + end.map_or(shown.len(), |(i, _)| i);
            match hits.last_mut() {
                Some(last) if text[last.end..at.start].chars().count() == 1 => last.end = end,
                _ => hits.push(at.start..end),
            }
        }
        if hits.is_empty() {
            return vec![seg];
        }
        let piece = |r: Range<usize>, hit: bool| {
            let mut s = Seg {
                text: text[r].to_string(),
                ..seg.clone()
            };
            if hit {
                // A quiet word comes forward; one in a color keeps it.
                if matches!(s.style.fg, Some(MUTED | SOFT)) {
                    s.style = s.style.fg(TEXT);
                }
                let out = Modifier::BOLD | Modifier::UNDERLINED;
                s.style = s.style.add_modifier(out);
            }
            s
        };
        let mut out = vec![];
        let mut from = 0;
        for hit in hits {
            out.extend([piece(from..hit.start, false), piece(hit.clone(), true)]);
            from = hit.end;
        }
        out.push(piece(from..text.len(), false));
        out.retain(|s| !s.text.is_empty());
        out
    }

    /// ` with "dunk"`: what else was asked, where nothing is found.
    pub(super) fn said(&self) -> String {
        match self.words.is_empty() {
            true => String::new(),
            false => format!(" with \"{}\"", self.words.join(" ")),
        }
    }
}

/// The line `/` opens, and what stands in it once it is closed.
#[derive(Debug, Clone, Default)]
pub(super) struct Typed {
    pub(super) text: String,
    /// Keys are typed into it.
    pub(super) open: bool,
}

/// What a key did to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Took {
    /// The key isn't for it.
    No,
    Yes,
    /// Other plays are listed now.
    Anew,
}

impl Typed {
    /// Whether it asks for anything.
    pub(super) fn asks(&self) -> bool {
        !words_at(&self.text).is_empty()
    }

    /// `/` opens it, to go on with what it says; what is typed is searched as it is typed; ⏎ keeps
    /// it and esc clears it. The keys that move go on to the plays.
    pub(super) fn key(&mut self, key: Key) -> Took {
        if !self.open {
            self.open = key == Key::Char('/');
            return if self.open { Took::Yes } else { Took::No };
        }
        let before = self.text.clone();
        match key {
            Key::Char(c) => self.text.push(c),
            // With nothing left to take back it closes, as in `less`.
            Key::Backspace if self.text.is_empty() => self.open = false,
            Key::Backspace => drop(self.text.pop()),
            Key::BackWord => {
                let left = self.text.trim_end();
                let to = left.rfind(char::is_whitespace).map_or(0, |i| i + 1);
                self.text.truncate(to);
            }
            Key::BackAll => self.text.clear(),
            Key::Enter => self.open = false,
            Key::Esc => return self.clear(),
            Key::Left | Key::Right => {}
            Key::Tab | Key::BackTab => {
                self.open = false;
                return Took::No;
            }
            Key::Up | Key::Down | Key::Home | Key::End => return Took::No,
        }
        match self.text == before {
            true => Took::Yes,
            false => Took::Anew,
        }
    }

    pub(super) fn clear(&mut self) -> Took {
        let asked = self.asks();
        *self = Typed::default();
        match asked {
            true => Took::Anew,
            false => Took::Yes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::print;
    use super::*;
    use serde_json::{json, Value};

    const WEMBY: i64 = 1641705;
    const FOX: i64 = 1628368;
    const JOKIC: i64 = 203999;

    /// A play of Wembanyama's, but for what `over` says of it.
    fn play(over: Value) -> Play {
        let mut p = json!({
            "play_id": 1, "period": 1, "kind": "2pt", "team": "SAS", "player_id": WEMBY,
            "player": "V. Wembanyama", "words": "misses 10-ft hook shot", "made": false,
            "players": [WEMBY],
        });
        for (k, v) in over.as_object().unwrap() {
            p[k] = v.clone();
        }
        serde_json::from_value(p).unwrap()
    }

    fn find(typed: &str) -> Find {
        let names = [
            (WEMBY, "Victor Wembanyama"),
            (FOX, "De'Aaron Fox"),
            (JOKIC, "Nikola Jokić"),
        ];
        Find::new(typed, names.into_iter())
    }

    /// The same plays as in the website's `play-search.test.ts`, and what each finds.
    fn found(typed: &str) -> Vec<&'static str> {
        let jokic = |over: Value| {
            let mut p = json!({
                "team": "DEN", "player_id": JOKIC, "player": "N. Jokić", "players": [JOKIC],
            });
            p.as_object_mut()
                .unwrap()
                .extend(over.as_object().unwrap().clone());
            play(p)
        };
        let all = [
            (
                "tip",
                play(
                    json!({ "kind": "period", "team": null, "player_id": null, "player": null,
                    "players": [], "made": null, "words": "start of the 1st quarter" }),
                ),
            ),
            ("hook", play(json!({}))),
            (
                "dunk",
                play(
                    json!({ "words": "makes alley-oop dunk", "note": "12 pts, D. Fox assist",
                    "made": true, "points": 2, "players": [WEMBY, FOX] }),
                ),
            ),
            (
                "step-back",
                play(
                    json!({ "period": 4, "kind": "3pt", "words": "makes 26-ft step-back three",
                    "note": "30 pts", "made": true, "points": 3 }),
                ),
            ),
            (
                "missed three",
                jokic(json!({ "period": 5, "kind": "3pt", "words": "misses 30-ft three" })),
            ),
            (
                "board",
                jokic(
                    json!({ "period": 6, "kind": "rebound", "words": "defensive rebound",
                    "note": "3 reb", "made": null }),
                ),
            ),
            // Blocked by Wembanyama, whom its line doesn't name.
            (
                "blocked",
                jokic(json!({ "period": 2, "words": "misses layup", "players": [JOKIC, WEMBY] })),
            ),
        ];
        let f = find(typed);
        let all = all.into_iter().filter(|(_, p)| f.takes(p));
        all.map(|(name, _)| name).collect()
    }

    #[test]
    fn a_play_has_every_word_typed() {
        for (typed, plays) in [
            ("dun", &["dunk"][..]),
            ("Step-Back three", &["step-back"]),
            ("stepback", &[]),
            ("unk", &[]),
            ("dunk fox", &["dunk"]),
            ("dunk jokic", &[]),
            // As more than one of it, and a shot as made or missed.
            ("rebounds", &["board"]),
            ("missed threes", &["missed three"]),
            ("made", &["dunk", "step-back"]),
            // A number is only ever itself.
            ("3", &["board"]),
            ("30", &["step-back", "missed three"]),
            // By whole names, only where the line has the player.
            ("victor", &["hook", "dunk", "step-back"]),
            ("nikola jokic", &["missed three", "board", "blocked"]),
            ("deaaron", &["dunk"]),
            ("De'Aaron", &["dunk"]),
            // An accent typed as a character of its own is still inside its word.
            ("vi\u{301}ctor", &["hook", "dunk", "step-back"]),
            // By team and by quarter.
            ("spurs q4", &["step-back"]),
            ("san antonio dunk", &["dunk"]),
            ("den", &["missed three", "board", "blocked"]),
            ("4th", &["step-back"]),
            ("overtime", &["missed three", "board"]),
            ("ot2", &["board"]),
        ] {
            assert_eq!(found(typed), plays, "{typed}");
        }
        assert_eq!(found("").len(), 7);
        assert_eq!(found("  - ").len(), 7);
    }

    #[test]
    fn what_was_typed_stands_out() {
        let marked = |text: &str, typed: &str| {
            let segs = find(typed).mark(vec![print::plain(text)]);
            let show = |s: &Seg| match s.style.add_modifier.contains(Modifier::UNDERLINED) {
                true => format!("[{}]", s.text),
                false => s.text.clone(),
            };
            segs.iter().map(show).collect::<String>()
        };
        let three = "makes 26-ft step-back three";
        assert_eq!(marked(three, "thr step"), "makes 26-ft [step]-back [thr]ee");
        let whole = "makes 26-ft [step-back thr]ee";
        assert_eq!(marked(three, "step-back thr"), whole);
        assert_eq!(
            marked("defensive rebound", "rebounds"),
            "defensive [rebound]"
        );
        assert_eq!(marked("N. Jokić", "jokic"), "N. [Jokić]");
        assert_eq!(marked("Jokić rebound", "jok"), "[Jok]ić rebound");
        // An apostrophe left out: the whole word.
        assert_eq!(marked("R. O'Neale steal", "onea"), "R. [O'Neale] steal");
        assert_eq!(marked("steal", "dunk"), "steal");
    }

    #[test]
    fn the_line_is_typed_and_kept_or_cleared() {
        let mut t = Typed::default();
        assert_eq!(t.key(Key::Char('q')), Took::No, "closed, no key is its");
        assert_eq!(t.key(Key::Char('/')), Took::Yes);
        assert_eq!(t.key(Key::Char('q')), Took::Anew);
        assert_eq!(t.key(Key::Char('4')), Took::Anew);
        for c in " dunk".chars() {
            t.key(Key::Char(c));
        }
        assert_eq!(t.key(Key::Down), Took::No, "the plays move");
        assert_eq!(t.key(Key::BackWord), Took::Anew);
        assert_eq!(t.text, "q4 ");
        assert_eq!(t.key(Key::Enter), Took::Yes);
        assert_eq!((t.open, t.asks()), (false, true));
        // Opened again it goes on with what it said.
        t.key(Key::Char('/'));
        assert_eq!(t.key(Key::Backspace), Took::Anew);
        assert_eq!(t.text, "q4");
        assert_eq!(t.key(Key::BackAll), Took::Anew);
        assert!(t.open);
        assert_eq!(t.key(Key::Backspace), Took::Yes);
        assert!(!t.open, "nothing left to take back");
        t.key(Key::Char('/'));
        t.key(Key::Char('x'));
        assert_eq!(t.key(Key::Esc), Took::Anew);
        assert_eq!((t.open, t.asks()), (false, false));
    }
}
