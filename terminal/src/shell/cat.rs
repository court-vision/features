//! The cat: what plays under a command that is taking its time. A cat dribbles down the court after a
//! mouse, dunks and celebrates; the mouse slips back past it, and it turns around and does it all again
//! at the other basket, for as long as the wait lasts (James, 2026-12-23: the rabbit's carrot in its
//! GitHub comments, but a cat).
//!
//! [`frame`] is the picture at one beat, and [`play`] counts the beats while a command waits
//! ([`Cx::wait`]). It comes out only once the wait is a long one, and goes the moment the answer is
//! in: no command is ever held back for it.

use ratatui::style::{Color, Modifier, Style};
use serde_json::json;

use super::print::{note, plain, tone, Block, Doc, Mark, Seg};
use super::Cx;

/// How long each picture stays, and how long a command may take before the cat comes out.
pub const BEAT_MS: u32 = 80;
pub const PATIENCE_MS: u32 = 1000;

/// The court's rows, the floor among them.
pub const ROWS: usize = 8;
const FLOOR: i32 = ROWS as i32 - 1;
/// The narrowest and the widest court, in cells.
const NARROW: u16 = 44;
const WIDE: u16 = 72;
/// What a screen has beside it, both sides together.
const SIDES: u16 = 4;

/// The cat's own cells, its tail among them: eleven across, four down.
const CAT: i32 = 11;
/// Its top row with its feet on the floor.
const STANDS: i32 = FLOOR - 4;
/// The basket's row, and how far from the cat's place the rim starts when it hangs there.
const RIM: i32 = 2;
const REACH: i32 = 12;
/// The mouse's own cells, and how far ahead of the cat it starts and ends the run.
const MOUSE: i32 = 7;
const AHEAD: i32 = 5;
const CLOSE: i32 = 2;
/// How many cells it runs at each beat with nobody to keep ahead of.
const SCURRY: i32 = 2;

/// How many cells the cat runs at each beat, how far out it takes off, and how far back from the
/// rim it lands, with room to celebrate.
const STRIDE: f32 = 1.5;
const LEAP: i32 = 12;
const BACK: i32 = 3;
/// The beats of each part after the run.
const FLY: i32 = 6;
const HANG: i32 = 7;
const LAND: i32 = 2;
const PARTY: i32 = 17;
const FETCH: i32 = 4;
const TURN: i32 = 4;
/// The beat of the party the mouse comes back at.
const SNEAKS: i32 = 3;

type Pose<'a> = [&'a str; 4];

/// The run, facing right: the legs of each step, and the tail behind it as it wags.
const LEGS: [&str; 4] = ["    / \\    ", "    |\\     ", "    >|     ", "    /|     "];
const TAILS: [&str; 4] = ["_.-", "-~-", "'-.", "-~-"];
const EARS: &str = "    /\\_/\\  ";
const FACE: &str = "   (=•.•=) ";
const LEAPS: Pose = [
    "    /\\_/\\ ●",
    "   (=•o•=)/",
    "_.-(   \\   ",
    "   _/  /_  ",
];
const SLAM: Pose = [
    "    /\\_/\\   ",
    "   (=>o<=)--",
    "   /(  )    ",
    "_.-' / /    ",
];
const HANGS: [Pose; 2] = [
    [
        "    /\\_/\\   ",
        "   (=^.^=)--",
        "'-.(  )     ",
        "    \\ \\     ",
    ],
    [
        "    /\\_/\\   ",
        "   (=^.^=)--",
        "_.-(  )     ",
        "    / /     ",
    ],
];
const LANDS: Pose = ["", EARS, "   (=-.-=) ", "~~~/_>_>_  "];
const CHEERS: [Pose; 2] = [
    [
        " \\  /\\_/\\  /",
        "  \\(=^o^=)/ ",
        "    (   )   ",
        "     \\ \\_.-'",
    ],
    [EARS, "   (=^o^=) ", "   /(   )\\ ", "'-._ | |   "],
];
const WAITS: Pose = [EARS, FACE, "'-.(  \\_   ", "    | |    "];
const HOLDS: Pose = [EARS, FACE, "_.-(  _/●  ", "    | |    "];
/// It sees the mouse.
const STARES: Pose = [EARS, "   (=O.O=) ", "    (_●_)-.", "     | |   "];

/// A basketball is orange in every theme, and so is its rim.
fn orange() -> Style {
    Style::default().fg(Color::Indexed(208))
}

/// The court the cat plays on, one way or the other: drawn as if it always ran to the right.
struct Court {
    w: i32,
    /// It runs to the left: everything lands on the other side, facing the other way.
    back: bool,
    cells: Vec<(char, Style)>,
}

impl Court {
    fn new(w: u16, back: bool) -> Court {
        let w = i32::from(w);
        let cells = vec![(' ', Style::default()); w as usize * ROWS];
        Court { w, back, cells }
    }

    fn put(&mut self, x: i32, y: i32, c: char, style: Style) {
        let (x, c) = if self.back {
            (self.w - 1 - x, mirrored(c))
        } else {
            (x, c)
        };
        if (0..self.w).contains(&x) && (0..ROWS as i32).contains(&y) {
            self.cells[(y * self.w + x) as usize] = (c, style);
        }
    }

    /// Words read left to right whichever way the cat runs.
    fn say(&mut self, x: i32, y: i32, text: &str, style: Style) {
        let n = text.chars().count() as i32;
        for (i, c) in text.chars().enumerate() {
            let i = i as i32;
            let at = if self.back { x + n - 1 - i } else { x + i };
            let c = if self.back { mirrored(c) } else { c };
            self.put(at, y, c, style);
        }
    }

    fn pose(&mut self, x: i32, y: i32, pose: &Pose) {
        for (r, row) in pose.iter().enumerate() {
            // Nothing behind the cat shows through it.
            let from = row.len() - row.trim_start().len();
            for (i, c) in row.trim().chars().enumerate() {
                let style = match c {
                    '●' => orange(),
                    // Whiskers.
                    '=' => tone::mid(),
                    _ => tone::bold(),
                };
                self.put(x + (from + i) as i32, y + r as i32, c, style);
            }
        }
    }

    /// The mouse on the floor, its tail's end at `x`.
    fn mouse(&mut self, x: i32, t: i32) {
        let body = ["~~(__•>", "-~(__•>"][(t % 2) as usize];
        for (y, row) in [(FLOOR - 2, "   _()"), (FLOOR - 1, body)] {
            for (i, c) in row.chars().enumerate().filter(|(_, c)| *c != ' ') {
                self.put(x + i as i32, y, c, tone::mid());
            }
        }
    }

    fn ball(&mut self, x: i32, y: i32) {
        self.put(x, y, '●', orange());
    }

    /// The floor and both baskets; `net` is how the net of the one ahead hangs.
    fn stage(&mut self, net: usize) {
        for x in 0..self.w {
            self.put(x, FLOOR, '─', tone::dim());
        }
        for (far, net) in [(false, net), (true, 0)] {
            self.back ^= far;
            let rim = self.w - 7;
            for y in 0..=RIM + 1 {
                self.put(self.w - 2, y, '▐', tone::mid());
            }
            for y in RIM + 2..FLOOR {
                self.put(self.w - 2, y, '│', tone::dim());
            }
            self.put(self.w - 2, FLOOR, '┴', tone::dim());
            let nets = [
                ["\\XXX/", " \\X/ "],
                ["|XXX|", " |X| "],
                ["\\XXX/", " /X\\ "],
                ["/XXX/", "/XX/ "],
            ];
            for i in 0..5 {
                self.put(rim + i, RIM, '=', orange());
                for (r, row) in nets[net].iter().enumerate() {
                    if let Some(c) = row.chars().nth(i as usize).filter(|c| *c != ' ') {
                        self.put(rim + i, RIM + 1 + r as i32, c, tone::dim());
                    }
                }
            }
            self.back ^= far;
        }
    }

    fn rows(self) -> Vec<Vec<Seg>> {
        let rows = self.cells.chunks(self.w as usize);
        rows.map(|row| {
            let mut segs: Vec<Seg> = vec![];
            for (c, style) in row {
                match segs.last_mut() {
                    Some(s) if s.style == *style => s.text.push(*c),
                    _ => segs.push(Seg::new(*c, *style)),
                }
            }
            segs
        })
        .collect()
    }
}

/// The same stroke seen from the other side.
fn mirrored(c: char) -> char {
    match c {
        '/' => '\\',
        '\\' => '/',
        '(' => ')',
        ')' => '(',
        '<' => '>',
        '>' => '<',
        '▐' => '▌',
        '▌' => '▐',
        c => c,
    }
}

/// Counts the beats of a command's wait, from `patience` on, until the answer is in.
pub async fn play(cx: Cx, patience: u32) {
    let mut ms = patience;
    // A host that keeps still says so once, and the cat stays in for as long as the command runs.
    while cx.call("beat", json!({ "ms": ms })).await.is_ok() && cx.cat_moves() {
        ms = BEAT_MS;
    }
}

/// `cat cat`: the cat until ⌃C. Into a pipe, or on a screen that keeps still, one picture of it.
pub async fn show(cx: &Cx) {
    let (cols, rows) = cx.st(|s| (s.cols, s.rows));
    let Some(w) = court(cols, rows, 1) else {
        let room = format!("{} columns and {} rows", NARROW + SIDES, ROWS + 2);
        return cx.print(vec![note(format!("the cat needs a bigger court: {room}"))]);
    };
    if cx.batch() || cx.call("beat", json!({ "ms": 0 })).await.is_err() {
        return cx.print(doc(dunk(w), w));
    }
    cx.live_for(vec![note("⌃C stops")], Mark::END, Some(0));
    std::future::pending().await
}

/// How wide a court a screen of this size has room for under what is shown already; None: the
/// words alone.
pub fn court(cols: u16, rows: u16, shown: usize) -> Option<u16> {
    let w = cols.saturating_sub(SIDES).min(WIDE);
    (w >= NARROW && shown + ROWS < usize::from(rows)).then_some(w)
}

/// Where the cat hangs from the rim, where it starts its run (where it landed the other way), and
/// how many beats the run takes.
fn run(w: i32) -> (i32, i32, i32) {
    let hangs = w - 7 - REACH;
    let starts = w - CAT - (hangs - BACK);
    let beats = ((hangs - LEAP - starts) as f32 / STRIDE).ceil() as i32;
    (hangs, starts, beats)
}

/// How many beats one way takes on a court this wide; twice that is the loop.
fn one_way(w: u16) -> usize {
    let (.., runs) = run(i32::from(w));
    (runs + FLY + HANG + LAND + PARTY + FETCH + TURN) as usize
}

/// The beat the ball goes through the net at.
fn dunk(w: u16) -> usize {
    (run(i32::from(w)).2 + FLY + 1) as usize
}

/// The court at beat `t`, a row at a time.
fn frame(t: usize, w: u16) -> Vec<Vec<Seg>> {
    let way = one_way(w);
    let mut c = Court::new(w, (t / way) % 2 == 1);
    draw(&mut c, (t % way) as i32);
    c.rows()
}

/// The picture as printed, two cells in like the line it plays under.
pub(super) fn doc(t: usize, w: u16) -> Doc {
    let rows = frame(t, w).into_iter();
    rows.map(|row| Block::Line([vec![plain("  ")], row].concat()))
        .collect()
}

/// How far the cat has run at beat `t` of its run.
fn ran(t: i32) -> i32 {
    (t as f32 * STRIDE) as i32
}

/// Where the mouse is at beat `t` of one way, and whether it is on its way back already (it is then
/// placed as the next way sees it). It keeps just ahead of the cat, is off the court while the cat
/// is at the basket, and slips back past the party to where the next chase starts.
fn mouse(w: i32, t: i32) -> Option<(i32, bool)> {
    let (_, starts, runs) = run(w);
    let ahead = |t| starts + ran(t) + CAT + (AHEAD - t / 4).max(CLOSE);
    let back = t - (runs + FLY + HANG + LAND + SNEAKS);
    if back >= 0 {
        return Some(((back * SCURRY - MOUSE).min(ahead(0)), true));
    }
    let x = match t < runs {
        true => ahead(t),
        false => ahead(runs - 1) + (t - runs + 1) * SCURRY,
    };
    (x < w).then_some((x, false))
}

fn draw(c: &mut Court, t: i32) {
    let (hangs, starts, runs) = run(c.w);
    let takes_off = hangs - LEAP;
    let lands = hangs - BACK;
    let basket = hangs + REACH + 2;
    // Each part's own beat.
    let fly = t - runs;
    let hang = fly - FLY;
    let land = hang - HANG;
    let party = land - LAND;
    let fetch = party - PARTY;
    let turn = fetch - FETCH;

    if (0..PARTY).contains(&party) {
        confetti(c, party, lands + CAT / 2);
    }
    if let Some((x, back)) = mouse(c.w, t) {
        c.back ^= back;
        c.mouse(x, t);
        c.back ^= back;
    }
    let swings = [0, 1, 2, 3, 0, 3, 0];
    c.stage(usize::try_from(hang).map_or(0, |i| swings.get(i).copied().unwrap_or(0)));

    if fly < 0 {
        // The run: the ball leaves the paw, meets the floor and comes back.
        let x = (starts + ran(t)).min(takes_off);
        let bounce = [1, 2, 3, 3, 2, 1][(t % 6) as usize];
        let paw = if bounce == 1 { "_/ " } else { "\\_ " };
        let body = format!("{}(  {paw}  ", TAILS[(t / 2 % 4) as usize]);
        c.pose(x, STANDS, &[EARS, FACE, &body, LEGS[(t % 4) as usize]]);
        c.ball(x + CAT, STANDS + bounce);
    } else if hang < 0 {
        // Up, with the ball over its head.
        let x = takes_off + (fly + 1) * LEAP / (FLY + 1);
        c.pose(x, STANDS - (fly + 1).min(3), &LEAPS);
    } else if land < 0 {
        // Down through the rim, and a swing on it.
        let pose = match hang {
            0 | 1 => &SLAM,
            _ => &HANGS[(hang / 2 % 2) as usize],
        };
        c.pose(hangs, RIM - 1, pose);
        c.ball(basket, [1, 3, 5, 6, 5, 4, 5][hang as usize]);
    } else if party < 0 {
        c.pose(hangs - (land + 1) * BACK / LAND, STANDS, &LANDS);
        c.ball(basket, FLOOR - 1);
    } else if fetch < 0 {
        let up = party / 2 % 2 == 0;
        c.pose(lands, STANDS - i32::from(up), &CHEERS[usize::from(!up)]);
        let points = tone::up().add_modifier(Modifier::BOLD);
        c.say(basket - 1, (1 - party / 3).max(0), "+2", points);
        let bounce = [1, 1, 0, 0, 1].get(party as usize).unwrap_or(&0);
        c.ball(basket, FLOOR - 1 - bounce);
    } else if turn < 0 {
        // The ball rolls to it, and it turns around with it.
        c.pose(lands, STANDS, &WAITS);
        let near = lands + CAT;
        c.ball(basket - (basket - near) * fetch / (FETCH - 1), FLOOR - 1);
    } else {
        c.pose(lands, STANDS, if turn == 0 { &HOLDS } else { &STARES });
        if turn > 0 {
            let look = tone::warn().add_modifier(Modifier::BOLD);
            c.put(lands + CAT / 2 + 1, STANDS - 1, '!', look);
        }
    }
}

/// Falls around the cat (its middle at `mid`) while it celebrates.
fn confetti(c: &mut Court, t: i32, mid: i32) {
    let looks = [
        tone::up(),
        tone::warn(),
        tone::live(),
        tone::acc(),
        orange(),
    ];
    for i in 0..22 {
        let (x, starts) = (mid - 13 + (i * i * 7 + i * 4) % 27, (i * 7) % 12 - 3);
        let y = (t - starts) / 2;
        if t >= starts && y < FLOOR {
            let bit = ['*', '\'', '+', '.', '°'][((i + y) % 5) as usize];
            c.put(x, y, bit, looks[(i % 5) as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::data::WorldIn;
    use super::super::testing::Term;
    use super::super::Init;
    use super::*;
    use serde_json::Value;

    fn text(t: usize, w: u16) -> Vec<String> {
        let row = |r: &Vec<Seg>| r.iter().map(|s| s.text.as_str()).collect::<String>();
        frame(t, w).iter().map(row).collect()
    }

    /// The first cell of its ears.
    fn ears(t: usize, w: u16) -> i32 {
        let rows = text(t, w);
        let at = |r: &String| r.find("/\\_/\\").map(|b| r[..b].chars().count() as i32);
        rows.iter().find_map(at).expect("a cat")
    }

    #[test]
    fn the_loop_runs_there_and_back() {
        for w in NARROW..=WIDE {
            let way = one_way(w);
            for t in 0..2 * way {
                let there = text(t, w);
                assert_eq!(there.len(), ROWS);
                assert!(there.iter().all(|r| r.chars().count() == usize::from(w)));
                assert_eq!(there.concat().matches('●').count(), 1, "{t}: {there:#?}");
                // It never leaves the court, and never skips across it, the turn and the loop's end included.
                let step = (ears((t + 1) % (2 * way), w) - ears(t, w)).abs();
                assert!(step <= 5, "{t} of {way} on {w}: {step}");
                // The same thing the other way.
                let back = text(t + way, w);
                let seen: Vec<String> = there
                    .iter()
                    .map(|r| r.chars().rev().map(mirrored).collect())
                    .collect();
                if !there.concat().contains("+2") {
                    assert_eq!(back, seen);
                }
            }
            assert!(text(dunk(w), w)[RIM as usize + 1].contains('●'));
        }
    }

    #[test]
    fn the_mouse_is_chased_and_slips_back_past_the_cat() {
        for w in NARROW..=WIDE {
            let (_, starts, runs) = run(i32::from(w));
            let way = one_way(w) as i32;
            let ran_from = |t| mouse(i32::from(w), t).expect("a mouse").0;
            // Ahead of the cat and of its ball all the way down the court, and never far.
            for t in 0..runs {
                let gap = ran_from(t) - (starts + ran(t) + CAT);
                assert!((CLOSE..=AHEAD).contains(&gap), "{t} on {w}: {gap}");
                assert_eq!(text(t as usize, w).concat().matches("(__•>").count(), 1);
            }
            // Gone while the cat hangs from the rim and lands.
            for t in runs + FLY + 3..runs + FLY + HANG + LAND {
                assert_eq!(mouse(i32::from(w), t), None, "{t} on {w}");
            }
            // Back where the next chase starts, waiting to be seen.
            for t in way - TURN..way {
                assert_eq!(mouse(i32::from(w), t), Some((ran_from(0), true)));
                assert_eq!(text(t as usize, w).concat().matches("<•__)").count(), 1);
            }
        }
    }

    #[test]
    fn a_court_needs_room() {
        assert_eq!(court(80, 24, 1), Some(WIDE));
        assert_eq!(court(56, 18, 1), Some(52));
        assert_eq!(court(47, 24, 1), None);
        assert_eq!(court(80, 9, 1), None);
        assert_eq!(court(80, 18, 10), None);
    }

    /// A shell whose `games` takes as long as the test says, with the cat's beats in its hands.
    fn slow() -> Term {
        let mut t = Term::new();
        t.host.hold("beat");
        t.host.hold("terminal");
        t.run("games");
        t
    }

    fn beat(t: &mut Term) {
        let held = t.host.take_held("beat");
        t.host.settle_held(&held, Ok(Value::Null));
        t.flush();
    }

    fn out(t: &Term) -> bool {
        t.screen().concat().contains("/\\_/\\")
    }

    #[test]
    fn comes_out_under_a_slow_command_and_goes_when_it_answers() {
        let mut t = slow();
        let still = t.screen();
        assert!(!out(&t));
        assert_eq!(t.host.calls_of("beat"), [json!({ "ms": PATIENCE_MS })]);
        beat(&mut t);
        assert!(out(&t));
        // What it waits for stays where it was, and the cat plays under it.
        assert_eq!(t.screen()[..still.len()], still);
        assert_eq!(t.host.calls_of("beat")[1], json!({ "ms": BEAT_MS }));
        for n in 1..2 * one_way(WIDE) {
            beat(&mut t);
            let shown = &t.screen()[still.len()..];
            let want: Vec<String> = text(n, WIDE)
                .iter()
                .map(|r| format!("  {r}").trim_end().to_string())
                .collect();
            assert_eq!(shown, want, "picture {n}");
        }
        t.host
            .release("terminal", Err(super::super::Failure::new("no games")));
        t.flush();
        assert!(!out(&t));
        let all = t.all();
        assert!(all.contains("games: no games"), "{all}");
        assert!(!all.contains('●') && !all.contains("===="), "{all}");
        assert_eq!(
            t.host.calls_of("moving"),
            [json!({ "on": true }), json!({ "on": false })]
        );
        // Its last beat finds nobody waiting, and no other is asked for.
        let beats = t.host.calls_of("beat").len();
        beat(&mut t);
        assert_eq!(t.host.calls_of("beat").len(), beats);
    }

    #[test]
    fn stays_in_when_the_answer_is_quick_or_nothing_should_move() {
        let mut t = slow();
        t.host.release("terminal", Ok(Value::Null));
        t.flush();
        beat(&mut t);
        assert!(!out(&t) && t.host.calls_of("moving").is_empty());
        assert_eq!(t.host.calls_of("beat").len(), 1);

        // This one keeps still: asked once, it says so.
        let mut t = Term::new();
        t.host.hold("terminal");
        t.run("games");
        assert!(!out(&t));
        assert_eq!(t.host.calls_of("beat").len(), 1);

        // Into a pipe there is nothing to draw on.
        let t2 = Term::cli(Init {
            once: true,
            batch: true,
            ..Init::default()
        });
        t2.host.hold("terminal");
        t2.shell.run("games");
        t2.host.settle();
        assert!(t2.host.calls_of("beat").is_empty());
    }

    fn no_teams() -> Term {
        let t = Term::new();
        t.shell.set_world(WorldIn {
            teams: Some(vec![]),
            ..WorldIn::default()
        });
        t
    }

    #[test]
    fn cat_cat_plays_until_told_to_stop() {
        let mut t = no_teams();
        t.run("cat cat");
        // A screen that keeps still gets the picture.
        let all = t.all();
        assert!(all.contains("(=>o<=)--====="), "{all}");
        assert!(all.trim_end().ends_with('❯'), "{all}");

        let mut t = no_teams();
        t.host.hold("beat");
        t.keys("cat cat");
        t.keys("\r");
        beat(&mut t); // whether it may move
        beat(&mut t);
        assert!(out(&t) && t.screen().iter().any(|r| r == "  ⌃C stops"));
        t.keys("\x03");
        assert!(!out(&t));
        assert!(t.screen().contains(&"^C".to_string()));
    }
}
