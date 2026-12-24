//! The cat: what plays under a command that is taking its time. A cat dribbles down the court after a
//! mouse, dunks and celebrates; the mouse slips back past it, and it turns around and does it all again
//! at the other basket, for as long as the wait lasts (James, 2026-12-23: the rabbit's carrot in its
//! GitHub comments, but a cat).
//!
//! [`frame`] is the picture at one beat, and [`play`] counts the beats while a command waits
//! ([`Cx::wait`]). It comes out only once the wait is a long one, and goes the moment the answer is
//! in: no command is ever held back for it. It also greets you when you open the terminal
//! ([`greet`], James the same day), under a prompt that is yours to type on all the while.
//!
//! `cat cat` plays it for as long as you like, and every `cat` more sends out one more cat, a little
//! behind the one before it. Between the baskets sit the fans, cats too, who cheer every basket (James,
//! 2026-12-24).

use std::rc::Rc;

use ratatui::style::{Color, Modifier, Style};
use serde_json::json;

use super::print::{note, plain, tone, Block, Doc, Mark, Seg};
use super::{Core, Cx};

/// How long each picture stays, and how long a command may take before the cat comes out.
pub const BEAT_MS: u32 = 80;
pub const PATIENCE_MS: u32 = 1000;

/// The court's rows, the floor among them.
pub const ROWS: usize = 10;
const FLOOR: i32 = ROWS as i32 - 1;
/// The narrowest and the widest court, in cells.
const NARROW: u16 = 52;
const WIDE: u16 = 76;
/// What a screen has beside it, both sides together.
const SIDES: u16 = 4;

/// The cat's own cells, its tail among them: eleven across, four down.
const CAT: i32 = 11;
/// Its top row with its feet on the floor.
const STANDS: i32 = FLOOR - 4;
/// The row of the rim's near side, and how far from the cat's place the rim starts when it hangs there.
const RIM: i32 = 4;
const REACH: i32 = 12;
const RIM_BACK: i32 = RIM - 1;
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

/// Several cats: how many beats after the one before it each scores, and how many cells apart they
/// celebrate. The first to score goes furthest from the rim, so that the ones after it have room to
/// land, and it is the first again on the way back.
const GAP: i32 = 12;
const APART: i32 = 12;
/// The cells of a run on a court made wider for them.
const SPRINT: i32 = 24;

/// The fans: how many rows of them, how many cells each has with the one between it and the next, and
/// how many beats a cheer takes from one basket to the other.
const TIERS: i32 = 3;
const SEAT: i32 = 6;
const SPREADS: i32 = 18;

/// The basket at the end the cat runs to, seen at an angle (James's drawing, 2026-12-23): the
/// backboard's top and bottom slope away, and the rim hangs in front of its near half. The net goes
/// under the rim, as it hangs.
const BASKET: [&str; FLOOR as usize] = [
    " │'-.    ",
    " │   '-. ",
    " │   _  │",
    " ___|_| │",
    "(___)   │",
    "     '-.│",
    "     ││  ",
    "     ││  ",
    "     ││  ",
];
/// Its cells across, and where in them the pole stands.
const BOARD: i32 = 9;
const POLE: [i32; 2] = [5, 6];
const NETS: [[&str; 2]; 4] = [
    ["\\XXX/", " \\X/ "],
    ["|XXX|", " |X| "],
    ["\\XXX/", " /X\\ "],
    ["/XXX/", "/XX/ "],
];

type Pose<'a> = [&'a str; 4];

/// The run, facing right: the legs of each step, and the tail behind it as it wags.
const LEGS: [&str; 4] = ["    / \\    ", "    |\\     ", "    >|     ", "    /|     "];
const TAILS: [&str; 4] = ["_.-", "-~-", "'-.", "-~-"];
const EARS: &str = "    /\\_/\\  ";
const FACE: &str = "   (=•.•=) ";
const GLAD: &str = "   (=^.^=) ";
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
    /// None where there is nothing, and what is behind shows.
    cells: Vec<Option<(char, Style)>>,
}

impl Court {
    fn new(w: u16) -> Court {
        let w = i32::from(w);
        let cells = vec![None; w as usize * ROWS];
        Court {
            w,
            back: false,
            cells,
        }
    }

    fn put(&mut self, x: i32, y: i32, c: char, style: Style) {
        let (x, c) = if self.back {
            (self.w - 1 - x, mirrored(c))
        } else {
            (x, c)
        };
        if (0..self.w).contains(&x) && (0..ROWS as i32).contains(&y) {
            self.cells[(y * self.w + x) as usize] = Some((c, style));
        }
    }

    /// This in front of what is `behind` it.
    fn over(mut self, behind: Court) -> Court {
        for (cell, back) in self.cells.iter_mut().zip(behind.cells) {
            *cell = cell.or(back);
        }
        self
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

    fn pose(&mut self, x: i32, y: i32, pose: &Pose, coat: Style) {
        for (r, row) in pose.iter().enumerate() {
            // Nothing behind the cat shows through it.
            let from = row.len() - row.trim_start().len();
            for (i, c) in row.trim().chars().enumerate() {
                let style = match c {
                    '●' => orange(),
                    // Whiskers.
                    '=' => tone::mid(),
                    _ => coat,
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

    /// The floor, and the baskets at both ends.
    fn stage(&mut self, ends: [End; 2]) {
        for x in 0..self.w {
            self.put(x, FLOOR, '─', tone::dim());
        }
        for (back, end) in [false, true].into_iter().zip(ends) {
            self.back = back;
            let points = end.party.then(|| format!("+{}", 2 * end.scored));
            let left = self.w - BOARD;
            for (y, row) in BASKET.iter().enumerate() {
                for (x, c) in row.chars().enumerate().filter(|(_, c)| *c != ' ') {
                    let (x, y) = (x as i32, y as i32);
                    // The square on the board goes where the points are.
                    let square = (RIM - 2..RIM).contains(&y) && (4..=6).contains(&x);
                    let style = match (x, y) {
                        _ if square && end.party => continue,
                        (0..=3, RIM_BACK) | (0..=4, RIM) => orange(),
                        _ if y > RIM + 1 => tone::dim(),
                        _ => tone::mid(),
                    };
                    self.put(left + x, y, c, style);
                }
            }
            for x in POLE {
                self.put(left + x, FLOOR, '┴', tone::dim());
            }
            for (y, row) in NETS[end.net].iter().enumerate() {
                for (x, c) in row.chars().enumerate().filter(|(_, c)| *c != ' ') {
                    self.put(left + x as i32, RIM + 1 + y as i32, c, tone::dim());
                }
            }
            if let Some(points) = points {
                let style = tone::up().add_modifier(Modifier::BOLD);
                self.say(left + 4, RIM - 2, &points, style);
            }
        }
    }

    fn rows(self) -> Vec<Vec<Seg>> {
        let rows = self.cells.chunks(self.w as usize);
        rows.map(|row| {
            let mut segs: Vec<Seg> = vec![];
            for cell in row {
                let (c, style) = cell.unwrap_or((' ', Style::default()));
                match segs.last_mut() {
                    Some(s) if s.style == style => s.text.push(c),
                    _ => segs.push(Seg::new(c, style)),
                }
            }
            segs
        })
        .collect()
    }
}

/// What the cats have done to the basket at one end.
#[derive(Clone, Copy, Default)]
struct End {
    /// How its net hangs.
    net: usize,
    /// How many have scored there and not left yet, and whether any still celebrates.
    scored: usize,
    party: bool,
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

/// At the door: the cat under the prompt of a terminal just opened, once there and back, or until
/// you type.
pub(super) async fn greet(core: Rc<Core>, visit: u32) {
    let beat = || core.host.call("beat", json!({ "ms": BEAT_MS }));
    while beat().await.is_ok() && core.greets(visit) {}
}

/// How many beats it takes there and back on a court this wide.
pub(super) fn both_ways(w: u16) -> usize {
    2 * one_way(w)
}

/// Counts the beats of a command's wait, from `patience` on, until the answer is in.
pub async fn play(cx: Cx, patience: u32) {
    let mut ms = patience;
    // A host that keeps still says so once, and the cat stays in for as long as the command runs.
    while cx.call("beat", json!({ "ms": ms })).await.is_ok() && cx.cat_moves() {
        ms = BEAT_MS;
    }
}

/// `cat cat`: the cat until ⌃C, and one more for every `cat` after that. Into a pipe, or on a screen
/// that keeps still, one picture of it.
pub async fn show(cx: &Cx, cats: usize) {
    let (cols, rows) = cx.st(|s| (s.cols, s.rows));
    let Some(w) = court(cols, rows, 1, cats) else {
        let room = format!("{} columns and {} rows", NARROW + SIDES, ROWS + 2);
        return cx.print(vec![note(format!("the cat needs a bigger court: {room}"))]);
    };
    if cx.batch() || cx.call("beat", json!({ "ms": 0 })).await.is_err() {
        return cx.print(doc(dunk(w, cats), w, cats));
    }
    cx.brings(cats);
    cx.live_for(vec![note("⌃C stops")], Mark::END, Some(0));
    std::future::pending().await
}

/// How wide a court a screen of this size has room for under what is shown already, wider the more
/// cats there are; None: the words alone.
pub fn court(cols: u16, rows: u16, shown: usize, cats: usize) -> Option<u16> {
    // What a court has besides the run, and besides the places they celebrate at.
    let rest = i32::from(WIDE) - reach(i32::from(WIDE)) + SPRINT;
    let more = (cats.min(usize::from(cols)) as i32 - 1) * APART;
    let wide = i32::from(WIDE).max(if more > 0 { rest + more } else { 0 });
    let w = cols.saturating_sub(SIDES).min(wide as u16);
    (w >= NARROW && shown + ROWS < usize::from(rows)).then_some(w)
}

/// Where the cat hangs from the rim, where it starts its run (where it landed the other way), and
/// how many beats the run takes.
fn run(w: i32) -> (i32, i32, i32) {
    let hangs = w - BOARD - REACH;
    let starts = w - CAT - (hangs - BACK);
    let beats = (reach(w) as f32 / STRIDE).ceil() as i32;
    (hangs, starts, beats)
}

/// How many cells the run is, from where a cat starts to where it takes off.
fn reach(w: i32) -> i32 {
    let hangs = w - BOARD - REACH;
    hangs - LEAP - (w - CAT - (hangs - BACK))
}

/// How many beats one way takes on a court this wide; twice that is the loop.
fn one_way(w: u16) -> usize {
    let (.., runs) = run(i32::from(w));
    (runs + FLY + HANG + LAND + PARTY + FETCH + TURN) as usize
}

/// The beat the ball goes through the net at. With more cats than one, the next time around: they
/// are all on the court by then.
fn dunk(w: u16, cats: usize) -> usize {
    let way = cat_at(0, w, 0, cats);
    let loops = if cats > 1 { both_ways(w) } else { 0 };
    loops + (run(i32::from(w)).2 - way.trots() + FLY + 1) as usize
}

/// One cat on one way down the court.
struct Way {
    /// It runs to the left.
    back: bool,
    /// The beat of this way; below 0, it is still running in from off the court.
    t: i32,
    /// How far from the rim it goes to celebrate, past where it lands: room for the ones behind it.
    off: i32,
}

/// Where a cat is in its way: the beat of each part, below 0 until the part starts.
struct Parts {
    fly: i32,
    hang: i32,
    land: i32,
    trot: i32,
    party: i32,
    fetch: i32,
    turn: i32,
}

impl Way {
    /// How many beats it trots away from the rim: as many as its next run is shorter by.
    fn trots(&self) -> i32 {
        (self.off as f32 / STRIDE) as i32
    }

    /// How many beats its run takes.
    fn runs(&self, w: i32) -> i32 {
        run(w).2 - self.trots()
    }

    fn parts(&self, w: i32) -> Parts {
        let fly = self.t - self.runs(w);
        let hang = fly - FLY;
        let land = hang - HANG;
        let trot = land - LAND;
        let party = trot - self.trots();
        let fetch = party - PARTY;
        let turn = fetch - FETCH;
        Parts {
            fly,
            hang,
            land,
            trot,
            party,
            fetch,
            turn,
        }
    }
}

/// The `n`th of the cats at beat `t` of the loop they are all in.
fn cat_at(t: usize, w: u16, n: usize, cats: usize) -> Way {
    let (way, both) = (one_way(w) as i32, both_ways(w) as i32);
    // A whole number of strides, so that all of them keep their distance.
    let last = cats as i32 - 1;
    let off = |n: i32| (last * APART).min(reach(i32::from(w))) * (last - n) / last.max(1) / 3 * 3;
    let mut cat = Way {
        back: false,
        t: 0,
        off: off(n as i32),
    };
    let first = Way { off: off(0), ..cat };
    // They score one after another, and a crowd closes up until it fills the loop.
    let gap = (both / cats as i32).min(GAP);
    let late = n as i32 * gap - (first.trots() - cat.trots());
    let t = t as i32 - late;
    let t = if t < 0 { t } else { t % both };
    cat.back = t >= way;
    cat.t = if t < 0 { t } else { t % way };
    cat
}

/// The court at beat `t`, a row at a time.
fn frame(t: usize, w: u16, cats: usize) -> Vec<Vec<Seg>> {
    // As many as there are beats in the loop: any more would only stand in for one another.
    let cats = cats.clamp(1, both_ways(w));
    let ways: Vec<Way> = (0..cats).map(|n| cat_at(t, w, n, cats)).collect();
    let players = players(w, &ways);
    let fans = fans(&players, &ways, (t % both_ways(w)) as i32);
    players.over(confetti(w, &ways)).over(fans).rows()
}

/// The cats with their mouse, and the baskets.
fn players(w: u16, ways: &[Way]) -> Court {
    let mut c = Court::new(w);
    // One mouse, a step ahead of the first cat.
    if let Some((x, back)) = mouse(c.w, &ways[0]) {
        c.back = ways[0].back ^ back;
        c.mouse(x, ways[0].t);
    }
    c.stage(ends(c.w, ways));
    // The first is in front of the ones behind it.
    for (n, way) in ways.iter().enumerate().rev() {
        c.back = way.back;
        draw(&mut c, way, coat(n));
    }
    c
}

/// The picture as printed, two cells in like the line it plays under.
pub(super) fn doc(t: usize, w: u16, cats: usize) -> Doc {
    let rows = frame(t, w, cats).into_iter();
    rows.map(|row| Block::Line([vec![plain("  ")], row].concat()))
        .collect()
}

/// White, ginger, gray: no cat looks like the next, in any theme, so you can tell them apart as they
/// pass.
fn coat(n: usize) -> Style {
    match n % 3 {
        0 => tone::bold(),
        1 => tone::warn().add_modifier(Modifier::BOLD),
        // Not bold: a terminal may show bold gray as white.
        _ => tone::mid(),
    }
}

/// The baskets to the right and to the left, after what the cats have done at each.
fn ends(w: i32, ways: &[Way]) -> [End; 2] {
    let mut ends = [End::default(); 2];
    for way in ways {
        let end = &mut ends[usize::from(way.back)];
        let p = way.parts(w);
        let swings = [0, 1, 2, 3, 0, 3, 0];
        let net = usize::try_from(p.hang).ok().and_then(|i| swings.get(i));
        end.net = net.copied().filter(|n| *n > 0).unwrap_or(end.net);
        end.scored += usize::from(p.trot >= 0);
        end.party |= p.trot >= 0 && p.fetch < 0;
    }
    ends
}

/// How far the cat has run at beat `t` of its run.
fn ran(t: i32) -> i32 {
    (t as f32 * STRIDE).floor() as i32
}

/// Where the mouse is on the first cat's way, and whether it is on its way back already (it is then
/// placed as the next way sees it). It keeps just ahead of the cat, is off the court while the cat
/// is at the basket, and slips back past the party to where the next chase starts.
fn mouse(w: i32, way: &Way) -> Option<(i32, bool)> {
    let (t, runs, starts) = (way.t, way.runs(w), run(w).1 + way.off);
    let ahead = |t| starts + ran(t) + CAT + (AHEAD - t / 4).max(CLOSE);
    // It is there as the cat turns around.
    let back = way.parts(w).turn + (ahead(0) + MOUSE + SCURRY - 1) / SCURRY;
    if back >= 0 {
        return Some(((back * SCURRY - MOUSE).min(ahead(0)), true));
    }
    let x = match t < runs {
        true => ahead(t),
        false => ahead(runs - 1) + (t - runs + 1) * SCURRY,
    };
    (x < w).then_some((x, false))
}

fn draw(c: &mut Court, way: &Way, coat: Style) {
    let (hangs, starts, _) = run(c.w);
    let t = way.t;
    let takes_off = hangs - LEAP;
    let lands = hangs - BACK;
    let basket = hangs + REACH + 2;
    // Where it celebrates, waits for the ball and starts back from.
    let spot = lands - way.off;
    // The ball rolls after it, from where it fell to its feet.
    let near = spot + CAT;
    let rolls = |beat: i32, of: i32| basket - (basket - near) * beat.min(of) / of;
    let after = way.trots() + PARTY + FETCH - 1;
    let Parts {
        fly,
        hang,
        land,
        trot,
        party,
        fetch,
        turn,
    } = way.parts(c.w);

    if fly < 0 {
        // The run: the ball leaves the paw, meets the floor and comes back.
        let x = (starts + way.off + ran(t)).min(takes_off);
        let bounce = [1, 2, 3, 3, 2, 1][t.rem_euclid(6) as usize];
        let paw = if bounce == 1 { "_/ " } else { "\\_ " };
        let body = format!("{}(  {paw}  ", TAILS[(t.div_euclid(2) & 3) as usize]);
        let legs = LEGS[(t & 3) as usize];
        c.pose(x, STANDS, &[EARS, FACE, &body, legs], coat);
        c.ball(x + CAT, STANDS + bounce);
    } else if hang < 0 {
        // Up, with the ball over its head.
        let x = takes_off + (fly + 1) * LEAP / (FLY + 1);
        c.pose(x, STANDS - (fly + 1).min(3), &LEAPS, coat);
    } else if land < 0 {
        // Down through the rim, and a swing on it.
        let pose = match hang {
            0 | 1 => &SLAM,
            _ => &HANGS[(hang / 2 % 2) as usize],
        };
        c.pose(hangs, RIM - 1, pose, coat);
        let falls = [
            RIM - 1,
            RIM + 1,
            RIM + 3,
            FLOOR - 1,
            FLOOR - 2,
            FLOOR - 3,
            FLOOR - 2,
        ];
        c.ball(basket, falls[hang as usize]);
    } else if trot < 0 {
        c.pose(hangs - (land + 1) * BACK / LAND, STANDS, &LANDS, coat);
        c.ball(basket, FLOOR - 1);
    } else if party < 0 {
        // Off to where it has room to celebrate, looking where it goes.
        let x = lands - ran(trot);
        let body = format!("{}(  \\_   ", TAILS[(trot / 2 % 4) as usize]);
        c.back = !c.back;
        let pose = [EARS, GLAD, &body, LEGS[(trot % 4) as usize]];
        c.pose(c.w - CAT - x, STANDS, &pose, coat);
        c.back = !c.back;
        c.ball(rolls(trot, after), FLOOR - 1);
    } else if fetch < 0 {
        let up = party / 2 % 2 == 0;
        c.pose(
            spot,
            STANDS - i32::from(up),
            &CHEERS[usize::from(!up)],
            coat,
        );
        let bounce = [1, 1, 0, 0, 1].get(party as usize).unwrap_or(&0);
        match way.off {
            0 => c.ball(basket, FLOOR - 1 - bounce),
            _ => c.ball(rolls(trot, after), FLOOR - 1),
        }
    } else if turn < 0 {
        // The ball is there, and it turns around with it.
        c.pose(spot, STANDS, &WAITS, coat);
        let x = match way.off {
            0 => rolls(fetch, FETCH - 1),
            _ => rolls(trot, after),
        };
        c.ball(x, FLOOR - 1);
    } else {
        c.pose(spot, STANDS, if turn == 0 { &HOLDS } else { &STARES }, coat);
        if turn > 0 {
            let look = tone::warn().add_modifier(Modifier::BOLD);
            c.put(spot + CAT / 2 + 1, STANDS - 1, '!', look);
        }
    }
}

/// Falls around each cat while it celebrates.
fn confetti(w: u16, ways: &[Way]) -> Court {
    let mut c = Court::new(w);
    let looks = [
        tone::up(),
        tone::warn(),
        tone::live(),
        tone::acc(),
        orange(),
    ];
    for way in ways {
        let t = way.parts(c.w).party;
        if !(0..PARTY).contains(&t) {
            continue;
        }
        c.back = way.back;
        let mid = run(c.w).0 - BACK - way.off + CAT / 2;
        for i in 0..22 {
            let (x, starts) = (mid - 13 + (i * i * 7 + i * 4) % 27, (i * 7) % 12 - 3);
            let y = (t - starts) / 2;
            if t >= starts && y < FLOOR {
                let bit = ['*', '\'', '+', '.', '°'][((i + y) % 5) as usize];
                c.put(x, y, bit, looks[(i % 5) as usize]);
            }
        }
    }
    c
}

/// The fans behind the `players`, at beat `t` of the loop: they sit still but for a blink, and cheer
/// each basket.
fn fans(players: &Court, ways: &[Way], t: i32) -> Court {
    let w = players.w;
    let mut c = Court::new(w as u16);
    // Between the baskets, clear of both.
    let (from, to) = (BOARD + 2, w - BOARD - 2);
    let front = (to - from + 1) / SEAT;
    let left = from + (to - from + 1 - front * SEAT) / 2;
    for y in 0..TIERS {
        // Every other row looks between the heads in front of it.
        let odd = y % 2;
        for n in 0..front - odd {
            let x = left + n * SEAT + odd * SEAT / 2;
            // One a player is in front of isn't seen at all, so that the player's outline stays clear.
            let row = (y * w) as usize;
            let around = row + x as usize - 1..row + (x + SEAT) as usize;
            if players.cells[around].iter().any(Option::is_some) {
                continue;
            }
            let who = chance(x, y);
            let (fan, style) = if ways.iter().any(|way| cheers(w, way, x + SEAT / 2 - 1, who)) {
                let up = (t / 2 + who) % 2 == 0;
                (if up { "\\^o^/" } else { " ^o^ " }, tone::mid())
            } else {
                let blinks = chance(who, t / 3) % 14 == 0;
                (if blinks { " -.- " } else { " ^.^ " }, tone::dim())
            };
            c.say(x, y, fan, style);
        }
    }
    // What they lean on.
    for x in from..to {
        c.put(x, TIERS, '─', tone::dim());
    }
    c
}

/// Whether `who`, a fan in the seats at `x`, is cheering what the cat on this way did: those by the
/// basket start as it scores, the rest as the cheer gets to them, and they stop one by one once its
/// party is over.
fn cheers(w: i32, way: &Way, x: i32, who: i32) -> bool {
    let p = way.parts(w);
    let far = if way.back { x } else { w - 1 - x };
    p.hang > far * SPREADS / w && p.fetch < who % FETCH
}

/// A number that looks picked at random, and is the same for the same two.
fn chance(a: i32, b: i32) -> i32 {
    let n = a.wrapping_mul(73_856_093) ^ b.wrapping_mul(19_349_663);
    (n ^ (n >> 7) ^ (n >> 13)).rem_euclid(997)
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
        frame(t, w, 1).iter().map(row).collect()
    }

    /// The same without the fans, who are nobody's mirror image.
    fn unwatched(t: usize, w: u16) -> Vec<String> {
        let ways = [cat_at(t, w, 0, 1)];
        let rows = players(w, &ways).over(confetti(w, &ways)).rows();
        let row = |r: &Vec<Seg>| r.iter().map(|s| s.text.as_str()).collect::<String>();
        rows.iter().map(row).collect()
    }

    /// The first cell of its ears.
    fn ears(rows: &[String]) -> i32 {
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
                let step = (ears(&text((t + 1) % (2 * way), w)) - ears(&there)).abs();
                assert!(step <= 5, "{t} of {way} on {w}: {step}");
                // The same thing the other way.
                let back = unwatched(t + way, w);
                let seen: Vec<String> = unwatched(t, w)
                    .iter()
                    .map(|r| r.chars().rev().map(mirrored).collect())
                    .collect();
                if !there.concat().contains("+2") {
                    assert_eq!(back, seen);
                }
            }
            assert!(text(dunk(w, 1), w)[RIM as usize + 1].contains('●'));
        }
    }

    #[test]
    fn the_mouse_is_chased_and_slips_back_past_the_cat() {
        for w in NARROW..=WIDE {
            let (_, starts, runs) = run(i32::from(w));
            let way = one_way(w) as i32;
            let seen = |t| {
                let alone = Way {
                    back: false,
                    t,
                    off: 0,
                };
                mouse(i32::from(w), &alone)
            };
            let ran_from = |t| seen(t).expect("a mouse").0;
            // Ahead of the cat and of its ball all the way down the court, and never far.
            for t in 0..runs {
                let gap = ran_from(t) - (starts + ran(t) + CAT);
                assert!((CLOSE..=AHEAD).contains(&gap), "{t} on {w}: {gap}");
                assert_eq!(text(t as usize, w).concat().matches("(__•>").count(), 1);
            }
            // Gone while the cat hangs from the rim and lands.
            for t in runs + FLY + 5..runs + FLY + HANG + LAND {
                assert_eq!(seen(t), None, "{t} on {w}");
            }
            // Back where the next chase starts, waiting to be seen.
            for t in way - TURN..way {
                assert_eq!(seen(t), Some((ran_from(0), true)));
                assert_eq!(text(t as usize, w).concat().matches("<•__)").count(), 1);
            }
        }
    }

    /// The `n`th of the cats alone on the court, as it is among the others.
    fn only(t: usize, w: u16, n: usize, cats: usize) -> Vec<String> {
        let way = cat_at(t, w, n, cats);
        let mut c = Court::new(w);
        c.back = way.back;
        draw(&mut c, &way, coat(n));
        let row = |r: &Vec<Seg>| r.iter().map(|s| s.text.as_str()).collect::<String>();
        c.rows().iter().map(row).collect()
    }

    #[test]
    fn each_cat_runs_a_little_behind_the_one_before_it() {
        for cats in 2..=6 {
            for w in [NARROW, 60, WIDE, court(250, 40, 1, cats).unwrap()] {
                let both = both_ways(w);
                let gap = (both / cats).min(GAP as usize);
                let scored = |n: usize| {
                    let hangs = |t: &usize| cat_at(*t, w, n, cats).parts(i32::from(w)).hang == 0;
                    (0..both).find(hangs).expect("a dunk")
                };
                for n in 0..cats {
                    // The first is there from the start, and every one of them scores in its turn.
                    assert_eq!(scored(n), scored(0) + n * gap, "{n} of {cats} on {w}");
                    let mut was = None;
                    for t in 0..3 * both {
                        let rows = only(t, w, n, cats);
                        let on = rows.concat().contains("/\\_/\\");
                        assert!(on || t < n * gap, "{n} of {cats} on {w} at {t}: {rows:#?}");
                        let at = on.then(|| ears(&rows));
                        // It never skips across the court, however it turns.
                        if let (Some(at), Some(was)) = (at, was) {
                            let step: i32 = at - was;
                            assert!(step.abs() <= 5, "{n} of {cats} on {w} at {t}: {step}");
                        }
                        was = at;
                    }
                }
                // Once they are all out, the loop closes.
                for t in both..2 * both {
                    let rows = frame(t, w, cats);
                    assert!(
                        rows.iter().flatten().map(|s| s.width()).sum::<usize>()
                            == ROWS * usize::from(w)
                    );
                    assert_eq!(rows, frame(t + both, w, cats));
                }
            }
        }
    }

    #[test]
    fn cats_have_room_to_celebrate_side_by_side() {
        for cats in 2..=6 {
            let w = court(250, 40, 1, cats).unwrap();
            let spot = |n| cat_at(0, w, n, cats).off;
            for n in 1..cats {
                assert_eq!(spot(n - 1) - spot(n), APART);
            }
            assert_eq!(spot(cats - 1), 0);
        }
        // All of them at once, and what they have scored between them.
        let w = court(250, 40, 1, 3).unwrap();
        let faces = |t| {
            frame(t, w, 3)
                .iter()
                .flatten()
                .map(|s| s.text.clone())
                .collect::<String>()
        };
        let best = (0..both_ways(w)).map(faces).find(|f| f.contains("+6"));
        assert_eq!(best.expect("three baskets").matches("/\\_/\\").count(), 3);
    }

    #[test]
    fn the_fans_cheer_every_basket_and_never_get_in_the_way() {
        for cats in [1, 3] {
            for w in [NARROW, 61, WIDE, court(250, 40, 1, cats).unwrap()] {
                let both = both_ways(w);
                for t in both..2 * both {
                    let ways: Vec<Way> = (0..cats).map(|n| cat_at(t, w, n, cats)).collect();
                    let players = players(w, &ways).cells;
                    let rows = frame(t, w, cats);
                    let seen = rows.iter().flatten();
                    let seen = seen.flat_map(|s| s.text.chars().map(|c| (c, s.style)));
                    for (seen, player) in seen.zip(players) {
                        assert!(player.is_none_or(|p| p == seen), "{t} on {w}: {rows:#?}");
                    }
                }
            }
        }
        for w in NARROW..=WIDE {
            // Where the cheering fans are, on the way to the right.
            let cheering = |t: i32| {
                let way = Way {
                    back: false,
                    t,
                    off: 0,
                };
                let c = fans(&Court::new(w), &[way], t);
                let faces = c.cells.iter().enumerate();
                let glad = faces.filter(|(_, c)| c.is_some_and(|(c, _)| c == 'o'));
                glad.map(|(i, _)| i as i32 % i32::from(w))
                    .collect::<Vec<_>>()
            };
            let dunks = run(i32::from(w)).2 + FLY;
            assert!((0..=dunks).all(|t| cheering(t).is_empty()), "{w}");
            // From the basket outwards, until everybody is up.
            let first = (dunks..).map(cheering).find(|c| !c.is_empty()).unwrap();
            assert!(
                first.iter().all(|x| *x > i32::from(w) / 2),
                "{w}: {first:?}"
            );
            let front = (i32::from(w) - 2 * (BOARD + 2) + 1) / SEAT;
            let parties = dunks + HANG + LAND + PARTY;
            assert_eq!(cheering(parties - 1).len() as i32, 3 * front - 1, "{w}");
            // And seated again before the cat runs back.
            assert!(cheering(parties + FETCH).is_empty(), "{w}");
        }
    }

    #[test]
    fn a_court_needs_room() {
        assert_eq!(court(80, 24, 1, 1), Some(WIDE));
        assert_eq!(court(56, 18, 1, 1), Some(52));
        assert_eq!(court(47, 24, 1, 1), None);
        assert_eq!(court(80, 9, 1, 1), None);
        assert_eq!(court(80, 18, 10, 1), None);
        // A crowd gets a longer one where there is room, and shares a short one.
        assert_eq!(court(250, 24, 1, 1), Some(WIDE));
        assert_eq!(court(250, 24, 1, 2), Some(82));
        assert_eq!(court(250, 24, 1, 4), Some(106));
        assert_eq!(court(80, 24, 1, 4), Some(WIDE));
        assert_eq!(court(250, 24, 1, 5000), Some(246));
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
        assert!(all.contains("(=>o<=)--(___)"), "{all}");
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

    #[test]
    fn every_cat_more_is_one_more_cat() {
        let cats = |line: &str| {
            let mut t = no_teams();
            t.host.hold("beat");
            t.run(line);
            beat(&mut t); // whether it may move
            let mut most = 0;
            for _ in 0..2 * one_way(WIDE) {
                beat(&mut t);
                most = most.max(t.screen().concat().matches("(=^").count());
            }
            most
        };
        assert_eq!(cats("cat cat"), 1);
        assert_eq!(cats("cat cat cat"), 2);
        assert_eq!(cats("cat cat CAT cat"), 3);

        // Anything else after a cat is still one place too many.
        let mut t = no_teams();
        t.run("cat cat dog");
        let all = t.all();
        assert!(all.contains("one place at a time"), "{all}");

        // More than could ever fit still play.
        let mut t = no_teams();
        t.run(&"cat ".repeat(400));
        assert!(t.all().contains("/\\_/\\"));
    }

    #[test]
    fn greets_whoever_opens_the_terminal_until_they_type() {
        let opened = || {
            let mut t = Term::new();
            t.host.hold("beat");
            let bare = t.screen();
            t.shell.greet();
            t.flush();
            assert_eq!(t.screen(), bare);
            beat(&mut t);
            assert!(out(&t));
            // Under the prompt, which stays where it was.
            assert_eq!(t.screen()[..bare.len()], bare);
            (t, bare)
        };

        // A letter, and it is gone.
        let (mut t, bare) = opened();
        t.keys("l");
        assert!(!out(&t) && t.host.calls_of("beat").len() == 2);
        let line = format!("{} l", bare.last().unwrap().trim_end());
        assert_eq!(t.screen().last(), Some(&line));
        beat(&mut t);
        assert!(!out(&t) && t.host.calls_of("beat").len() == 2);
        let moving = [json!({ "on": true }), json!({ "on": false })];
        assert_eq!(t.host.calls_of("moving"), moving);

        // Left alone, it goes there and back once.
        let (mut t, bare) = opened();
        for n in 1..both_ways(WIDE) {
            beat(&mut t);
            let shown = &t.screen()[bare.len()..];
            let row = |r: &String| format!("  {r}").trim_end().to_string();
            let want: Vec<String> = text(n, WIDE).iter().map(row).collect();
            assert_eq!(shown, want, "picture {n}");
        }
        beat(&mut t);
        assert_eq!(t.screen(), bare);
        assert_eq!(t.host.calls_of("beat").len(), both_ways(WIDE) + 1);

        // Opened again while it plays, it starts over, and only once.
        let (mut t, _) = opened();
        t.shell.greet();
        t.flush();
        beat(&mut t);
        assert_eq!(t.host.calls_of("beat").len(), 4);
        // Not over a line half typed.
        t.keys("ls");
        t.shell.greet();
        beat(&mut t);
        assert!(!out(&t) && t.host.calls_of("beat").len() == 4);
    }

    #[test]
    fn greets_nobody_where_nothing_should_move() {
        let mut t = Term::new();
        t.shell.greet();
        t.flush();
        assert!(!out(&t) && t.host.calls_of("moving").is_empty());
    }
}
