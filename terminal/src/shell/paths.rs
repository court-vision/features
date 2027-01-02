//! The shell's world with no screen in it: the paths, how a line splits into words, the players a
//! name names, the macros, and what Tab offers for the word being typed.
//!
//! Your teams are folders at the top (James, 2026-12-23), and `~` is the top. What a team has is a
//! file in its folder (`/paint-beasts/roster`: `files.rs`), and its week a folder of days
//! (`/paint-beasts/week/thu`). The app's desks stand beside the teams (`/scout`), and `/bin` holds
//! the commands. `cd` moves only the prompt, and `nav` moves the page. Until then the teams were
//! under `/week` (`/week/paint-beasts/thu`): such a path still leads to the same place.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub use super::data::ShellPlayer;
use super::files::{self, File};

/// A team's folder of days. (`/week`, at the top, is the Week desk.)
pub const WEEK_DIR: &str = "week";

/// The folder of the commands.
pub const BIN_DIR: &str = "bin";

/// A desk of the app, at the top beside your teams: `nav` opens it.
pub struct DeskDir {
    pub name: &'static str,
    pub href: &'static str,
    pub note: &'static str,
}

pub const DESK_DIRS: [DeskDir; 8] = [
    DeskDir {
        name: "home",
        href: "/home",
        note: "every team at a glance",
    },
    DeskDir {
        name: "week",
        href: "/week",
        note: "your lineups, day by day",
    },
    DeskDir {
        name: "scout",
        href: "/scout",
        note: "one player, NBA team or night",
    },
    DeskDir {
        name: "draft",
        href: "/draft",
        note: "draft rooms",
    },
    DeskDir {
        name: "team",
        href: "/team",
        note: "your team against the league",
    },
    DeskDir {
        name: "ai",
        href: "/ai",
        note: "Dime",
    },
    DeskDir {
        name: "account",
        href: "/account",
        note: "your teams and alerts",
    },
    DeskDir {
        name: "dev",
        href: "/developer",
        note: "the API, the query builder, the CLI docs",
    },
];

/// One of your teams as a folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShellTeam {
    pub id: i64,
    pub name: String,
    /// The folder's name: the team's name in lower case, words joined by hyphens.
    pub slug: String,
    /// A line about it for `ls ~` (its league, its tag).
    pub note: Option<String>,
}

/// A day of a team's week, as a folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShellDay {
    /// "tue", or "tue-11-10" when the week has two Tuesdays.
    pub key: String,
    /// "Tue 11/10"
    pub label: String,
    pub index: usize,
    pub today: bool,
}

/// Where the app has a player: on your roster, the other side's, or the market's; one only the
/// player directory names (`Nba`) could be on any team of your league, or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    Roster,
    Opp,
    Fa,
    Nba,
}

impl Where {
    /// As [`ShellPlayer`] says it.
    pub fn word(self) -> &'static str {
        match self {
            Where::Roster => "roster",
            Where::Opp => "opp",
            Where::Fa => "fa",
            Where::Nba => "nba",
        }
    }
}

impl ShellPlayer {
    pub fn place(&self) -> Where {
        [Where::Roster, Where::Opp, Where::Fa]
            .into_iter()
            .find(|w| w.word() == self.r#where)
            .unwrap_or(Where::Nba)
    }
}

// ---------------------------------------------------------------------------
// Words
// ---------------------------------------------------------------------------

/// Letters with an accent, and the plain letter each folds to (what Unicode's NFD leaves once the
/// marks come off), Latin-1 to Latin Extended Additional: every NBA name.
const FOLD_FROM: &str = "ÀÁÂÃÄÅÇÈÉÊËÌÍÎÏÑÒÓÔÕÖÙÚÛÜÝàáâãäåçèéêëìíîïñòóôõöùúûüýÿĀāĂăĄąĆćĈĉĊċČčĎďĒēĔĕĖėĘęĚěĜĝĞğĠġĢģĤĥĨĩĪīĬĭĮįİıĴĵĶķĹĺĻļĽľŃńŅņŇňŌōŎŏŐőŔŕŖŗŘřŚśŜŝŞşŠšŢţŤťŨũŪūŬŭŮůŰűŲųŴŵŶŷŸŹźŻżŽžƠơƯưǍǎǏǐǑǒǓǔǕǖǗǘǙǚǛǜǞǟǠǡǦǧǨǩǪǫǬǭǰǴǵǸǹǺǻȀȁȂȃȄȅȆȇȈȉȊȋȌȍȎȏȐȑȒȓȔȕȖȗȘșȚțȞȟȦȧȨȩȪȫȬȭȮȯȰȱȲȳḀḁḂḃḄḅḆḇḈḉḊḋḌḍḎḏḐḑḒḓḔḕḖḗḘḙḚḛḜḝḞḟḠḡḢḣḤḥḦḧḨḩḪḫḬḭḮḯḰḱḲḳḴḵḶḷḸḹḺḻḼḽḾḿṀṁṂṃṄṅṆṇṈṉṊṋṌṍṎṏṐṑṒṓṔṕṖṗṘṙṚṛṜṝṞṟṠṡṢṣṤṥṦṧṨṩṪṫṬṭṮṯṰṱṲṳṴṵṶṷṸṹṺṻṼṽṾṿẀẁẂẃẄẅẆẇẈẉẊẋẌẍẎẏẐẑẒẓẔẕẖẗẘẙẠạẢảẤấẦầẨẩẪẫẬậẮắẰằẲẳẴẵẶặẸẹẺẻẼẽẾếỀềỂểỄễỆệỈỉỊịỌọỎỏỐốỒồỔổỖỗỘộỚớỜờỞởỠỡỢợỤụỦủỨứỪừỬửỮữỰựỲỳỴỵỶỷỸỹ";
const FOLD_TO: &str = "aaaaaaceeeeiiiinooooouuuuyaaaaaaceeeeiiiinooooouuuuyyaaaaaaccccccccddeeeeeeeeeegggggggghhiiiiiiiiiijjkkllllllnnnnnnoooooorrrrrrssssssssttttuuuuuuuuuuuuwwyyyzzzzzzoouuaaiioouuuuuuuuuuaaaaggkkoooojggnnaaaaaaeeeeiiiioooorrrruuuusstthhaaeeooooooooyyaabbbbbbccddddddddddeeeeeeeeeeffgghhhhhhhhhhiiiikkkkkkllllllllmmmmmmnnnnnnnnoooooooopppprrrrrrrrssssssssssttttttttuuuuuuuuuuvvvvwwwwwwwwwwxxxxyyzzzzzzhtwyaaaaaaaaaaaaaaaaaaaaaaaaeeeeeeeeeeeeeeeeiiiioooooooooooooooooooooooouuuuuuuuuuuuuuyyyyyyyy";

/// Lower case with the accents gone, so "jok" finds Jokić and "sengun" Şengün.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii() {
            out.push(ch.to_ascii_lowercase());
        } else if let Some(i) = FOLD_FROM.chars().position(|c| c == ch) {
            out.push(FOLD_TO.as_bytes()[i] as char);
        } else if !('\u{300}'..='\u{36f}').contains(&ch) {
            // A combining mark typed on its own folds away, as NFD's marks do.
            out.extend(ch.to_lowercase());
        }
    }
    out
}

/// A name as a folder: "Lvl. 3 Goblins" is `lvl-3-goblins`.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for ch in fold(name).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            out.push(ch);
        } else {
            gap = true;
        }
    }
    if out.is_empty() {
        "team".into()
    } else {
        out
    }
}

/// One of your teams as the app names it.
#[derive(Debug, Clone, Deserialize)]
pub struct TeamIn {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// Whether a name at the top is the app's own (a desk, `bin`, a file), so no team's folder has it.
fn taken(name: &str) -> bool {
    let of_app = DESK_DIRS.iter().any(|d| d.name == name) || name == BIN_DIR;
    of_app || files::TOP.iter().any(|f| f.name == name)
}

/// Each team's folder. Two teams that would share one add their id ("paint-beasts-25"), and so does
/// a team called what something at the top is ("scout-30"), so every folder names one team.
pub fn shell_teams(teams: &[TeamIn]) -> Vec<ShellTeam> {
    fn tally(names: &[String]) -> HashMap<&str, usize> {
        let mut m = HashMap::new();
        for n in names {
            *m.entry(n.as_str()).or_insert(0) += 1;
        }
        m
    }
    let bases: Vec<String> = teams.iter().map(|t| slugify(&t.name)).collect();
    let base_counts = tally(&bases);
    let preferred: Vec<String> = teams
        .iter()
        .zip(&bases)
        .map(|(t, b)| {
            if base_counts[b.as_str()] > 1 || taken(b) {
                format!("{b}-{}", t.id)
            } else {
                b.clone()
            }
        })
        .collect();
    // An id added can meet another team's own name ("Scout" 30 and "Scout 30"): such a pair both
    // add their id again, and anything still taken keeps adding it, until each folder is one team's.
    // Teams claim folders in id order, so the same teams in another order keep their folders.
    let pref_counts = tally(&preferred);
    let mut used: HashSet<String> = HashSet::new();
    let mut order: Vec<usize> = (0..teams.len()).collect();
    order.sort_by_key(|&i| teams[i].id);
    let mut slugs = vec![String::new(); teams.len()];
    for i in order {
        let (t, p) = (&teams[i], &preferred[i]);
        let mut slug = p.clone();
        if pref_counts[p.as_str()] > 1 {
            slug = format!("{slug}-{}", t.id);
        }
        while used.contains(&slug) {
            slug = format!("{slug}-{}", t.id);
        }
        used.insert(slug.clone());
        slugs[i] = slug;
    }
    teams
        .iter()
        .zip(slugs)
        .map(|(t, slug)| ShellTeam {
            id: t.id,
            name: t.name.clone(),
            slug,
            note: t.note.clone(),
        })
        .collect()
}

/// A path for the prompt: `/`, `/paint-beasts/week/tue`.
pub fn path_text(segs: &[String]) -> String {
    format!("/{}", segs.join("/"))
}

/// Where `arg` leads from `cwd`, as folder names from the top: `/` and `~` start from the top, `..`
/// goes up one (never past it), `.` stays. An empty argument is `~`, as a shell's bare `cd` goes
/// home.
pub fn resolve_path(cwd: &[String], arg: &str) -> Vec<String> {
    let a = arg.trim();
    let mut out: Vec<String> = match a.is_empty() || a.starts_with(['/', '~']) {
        true => vec![],
        false => cwd.to_vec(),
    };
    for seg in a.trim_start_matches('~').split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s.into()),
        }
    }
    teams_on_top(out)
}

/// A path from when the teams were under `/week` as it is now: `/week/paint-beasts/tue` is
/// `/paint-beasts/week/tue`. `/week` itself is the Week desk.
pub fn teams_on_top(mut segs: Vec<String>) -> Vec<String> {
    if segs.len() > 1 && fold(&segs[0]) == WEEK_DIR {
        segs.remove(0);
        if segs.len() > 1 && fold(&segs[1]) != WEEK_DIR {
            segs.insert(1, WEEK_DIR.into());
        }
    }
    segs
}

/// Where a prompt kept from an earlier visit starts. One from when the teams were under `/week` goes
/// to the same team, and `/week` itself, which was the folder of teams, to the top.
pub fn kept(segs: Vec<String>) -> Vec<String> {
    let segs = teams_on_top(segs);
    if segs == [WEEK_DIR] {
        return vec![];
    }
    segs
}

/// Whether a path goes into a team's folder, by its first name alone: your teams needn't be read.
pub fn in_team(segs: &[String]) -> bool {
    segs.first().is_some_and(|s| !taken(&fold(s)))
}

/// A day's folder of a team's week, or the week's with no day.
pub fn week_path(team: &str, day: Option<&str>) -> Vec<String> {
    let segs = [Some(team), Some(WEEK_DIR), day].into_iter().flatten();
    segs.map(String::from).collect()
}

/// The day a path in a team names, as typed: the name under its `week/`, or under the team itself
/// (`thu` is short for `week/thu` there).
pub fn day_name(segs: &[String]) -> Option<&str> {
    match segs.get(1).map(|s| fold(s) == WEEK_DIR) {
        Some(true) => segs.get(2).map(String::as_str),
        _ => segs.get(1).map(String::as_str),
    }
}

/// What a path names.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// The top: your teams, the desks, and the NBA's own files.
    Root,
    Team(ShellTeam),
    /// A team's `week/`: its days.
    Week(ShellTeam),
    /// A day of a team's week: found in the week once it is read (`day`), or a weekday taken on
    /// trust until then (`key` as typed).
    Day {
        team: ShellTeam,
        day: Option<ShellDay>,
        key: String,
    },
    Desk {
        name: &'static str,
        href: &'static str,
    },
    Bin,
}

/// What the shell knows to resolve a path: your teams, and the days of the week it has read.
#[derive(Debug, Clone, Copy)]
pub struct World<'a> {
    pub teams: &'a [ShellTeam],
    /// The team the shell has read, and its days.
    pub read: Option<(i64, &'a [ShellDay])>,
}

impl World<'_> {
    pub fn days_of(&self, team: i64) -> Option<&[ShellDay]> {
        self.read.filter(|(id, _)| *id == team).map(|(_, d)| d)
    }
}

const WEEKDAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn find_team<'a>(world: &World<'a>, seg: &str) -> Option<&'a ShellTeam> {
    let s = fold(seg);
    world.teams.iter().find(|t| t.slug == s)
}

/// A day folder under a team: one of its days, or `today`.
fn find_day<'a>(days: &'a [ShellDay], seg: &str) -> Option<&'a ShellDay> {
    let s = fold(seg);
    if s == "today" {
        return days.iter().find(|d| d.today);
    }
    days.iter().find(|d| d.key == s)
}

/// Whether a word could name a day with no week read to look in: a weekday, `today`, or a dated
/// weekday (`tue-11-10`, as a week with two Tuesdays names them).
fn like_a_day(word: &str) -> bool {
    word == "today" || WEEKDAYS.contains(&word) || dated_weekday(word)
}

/// The place a path names, or why it names none.
pub fn place_of(world: &World, segs: &[String]) -> Result<Place, String> {
    let Some(first) = segs.first() else {
        return Ok(Place::Root);
    };
    let name = fold(first);
    let desk = DESK_DIRS.iter().find(|d| d.name == name);
    if desk.is_some() || name == BIN_DIR {
        if segs.len() > 1 {
            return Err(format!("/{name} has no folders under it"));
        }
        return Ok(desk.map_or(Place::Bin, |d| Place::Desk {
            name: d.name,
            href: d.href,
        }));
    }
    let Some(team) = find_team(world, first) else {
        return Err(match files::find(files::TOP, &name) {
            Some(f) => a_file(f),
            None => format!("no such place: /{first} (ls ~ lists your teams and the rest)"),
        });
    };
    let Some(under) = segs.get(1) else {
        return Ok(Place::Team(team.clone()));
    };
    let in_week = fold(under) == WEEK_DIR;
    let Some(day) = day_name(segs) else {
        return Ok(Place::Week(team.clone()));
    };
    let s = fold(day);
    // `matchup` and the like in the team's folder. `today` is a file there for `cat`, and the day
    // for `cd`.
    if !in_week && !like_a_day(&s) {
        if let Some(f) = files::find(files::TEAM, &s) {
            return Err(a_file(f));
        }
    }
    let days = world.days_of(team.id);
    let found = days.and_then(|days| find_day(days, day));
    if found.is_none() && !in_week && !like_a_day(&s) {
        return Err(format!(
            "no such place in {}: {day} (ls lists what is here)",
            team.slug
        ));
    }
    // From inside a day, `cd fri` names a folder under it: say where the sibling is.
    if segs.len() > 2 + usize::from(in_week) {
        let last = &segs[segs.len() - 1];
        return Err(match files::find(files::DAY, &fold(last)) {
            Some(f) => a_file(f),
            None => format!("{day} is a day, with no folders under it (cd ../{last}?)"),
        });
    }
    match (found, days) {
        (Some(found), _) => Ok(Place::Day {
            team: team.clone(),
            key: found.key.clone(),
            day: Some(found.clone()),
        }),
        (None, Some(_)) => Err(format!("{} has no day {day} this week", team.slug)),
        // The week isn't read yet: a day is taken on trust, and found once it is.
        (None, None) if like_a_day(&s) => Ok(Place::Day {
            team: team.clone(),
            day: None,
            key: s,
        }),
        (None, None) => Err(format!("no day {day}: a day is mon to sun, or today")),
    }
}

/// What a folder's command says of a file.
fn a_file(f: &File) -> String {
    format!("{0} is a file, not a folder: cat {0} prints it", f.name)
}

/// A day folder's dated form: the weekday, the month and the day (`tue-11-10`).
fn dated_weekday(s: &str) -> bool {
    let mut parts = s.split('-');
    let (Some(dow), Some(m), Some(d), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let num = |x: &str, max: u32| {
        (1..=2).contains(&x.len())
            && x.chars().all(|c| c.is_ascii_digit())
            && x.parse::<u32>().is_ok_and(|n| (1..=max).contains(&n))
    };
    WEEKDAYS.contains(&dow) && num(m, 12) && num(d, 31)
}

/// The path a place stands for.
pub fn place_path(place: &Place) -> Vec<String> {
    match place {
        Place::Root => vec![],
        Place::Team(t) => vec![t.slug.clone()],
        Place::Week(t) => week_path(&t.slug, None),
        Place::Day { team, day, key } => {
            week_path(&team.slug, Some(day.as_ref().map_or(key, |d| &d.key)))
        }
        Place::Desk { name, .. } => vec![(*name).into()],
        Place::Bin => vec![BIN_DIR.into()],
    }
}

/// The team a place is in (its folder, or its week or a day of it).
pub fn place_team(place: &Place) -> Option<&ShellTeam> {
    match place {
        Place::Team(t) | Place::Week(t) | Place::Day { team: t, .. } => Some(t),
        _ => None,
    }
}

/// The files a folder holds.
pub fn files_of(place: &Place) -> &'static [File] {
    match place {
        Place::Root => files::TOP,
        Place::Team(_) => files::TEAM,
        Place::Day { .. } => files::DAY,
        _ => &[],
    }
}

/// The file a path names, and the folder it is in.
pub fn file_at(world: &World, segs: &[String]) -> Option<(Place, &'static File)> {
    let (last, folder) = segs.split_last()?;
    let place = place_of(world, folder).ok()?;
    let file = files::find(files_of(&place), &fold(last))?;
    Some((place, file))
}

/// The folders a folder holds, for Tab, each with a note. A team's days are offered in the team's
/// own folder too, where a day's name alone leads to it.
pub fn children_of(world: &World, place: &Place) -> Vec<(String, String)> {
    let days = |t: &ShellTeam| {
        let days = world.days_of(t.id).unwrap_or(&[]).iter();
        let folders = days.map(|d| {
            let note = if d.today {
                format!("{} · today", d.label)
            } else {
                d.label.clone()
            };
            (d.key.clone(), note)
        });
        folders.collect::<Vec<_>>()
    };
    match place {
        Place::Root => {
            let teams = world.teams.iter().map(|t| (t.slug.clone(), t.name.clone()));
            let desks = DESK_DIRS
                .iter()
                .map(|d| (d.name.to_string(), d.note.to_string()));
            let bin = (BIN_DIR.to_string(), "every command".to_string());
            teams.chain(desks).chain([bin]).collect()
        }
        Place::Team(t) => {
            let mut all = days(t);
            all.push((WEEK_DIR.into(), "its days".into()));
            all
        }
        Place::Week(t) => days(t),
        _ => vec![],
    }
}

/// A line's words: spaces split them, and "double" or 'single' quotes keep one together. A quote
/// opens only where a word starts; inside a word it is a letter, so De'Aaron Fox and what's stay
/// as typed.
pub fn tokenize(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    for ch in line.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
        } else if (ch == '"' || ch == '\'') && cur.is_empty() {
            quote = Some(ch);
            any = true;
        } else if ch.is_whitespace() {
            if !cur.is_empty() || any {
                out.push(std::mem::take(&mut cur));
            }
            any = false;
        } else {
            cur.push(ch);
            any = true;
        }
    }
    if !cur.is_empty() || any {
        out.push(cur);
    }
    out
}

/// The argument without the shell's quotes around it: `stats "Nikola Jokić"`; an apostrophe inside
/// stays.
pub fn unquote(rest: &str) -> String {
    let q = rest.trim();
    let first = q.chars().next();
    if q.chars().count() >= 2
        && matches!(first, Some('"' | '\''))
        && q.ends_with(first.unwrap_or(' '))
    {
        let inner = &q[1..q.len() - 1];
        return inner.trim().to_string();
    }
    q.to_string()
}

/// How well a typed name fits a player's: the same name, a name that starts with it, a word of the
/// name that starts with it ("ja" finds Jalen and Jaren; "jackson" finds Jaren Jackson Jr.), a run
/// of words inside it, then (from two letters) the letters anywhere in it ("bron" finds LeBron).
fn fit(name: &str, q: &str) -> Option<u8> {
    if name == q {
        Some(0)
    } else if name.starts_with(q) {
        Some(1)
    } else if name
        .split([' ', '.', '\'', '-'])
        .any(|w| !w.is_empty() && w.starts_with(q))
    {
        Some(2)
    } else if q.contains(' ') && name.contains(q) {
        Some(3)
    } else if q.chars().count() >= 2 && name.contains(q) {
        Some(ANYWHERE)
    } else {
        None
    }
}

/// What everyone calls a player where his name doesn't say it (`jok` and `bron` are in theirs).
pub(crate) const CALLED: [(&str, &str); 21] = [
    ("ad", "Anthony Davis"),
    ("beard", "James Harden"),
    ("dame", "Damian Lillard"),
    ("dlo", "D'Angelo Russell"),
    ("fvv", "Fred VanVleet"),
    ("greekfreak", "Giannis Antetokounmpo"),
    ("jdub", "Jalen Williams"),
    ("jjj", "Jaren Jackson Jr."),
    ("joker", "Nikola Jokic"),
    ("kat", "Karl-Anthony Towns"),
    ("kcp", "Kentavious Caldwell-Pope"),
    ("kd", "Kevin Durant"),
    ("klaw", "Kawhi Leonard"),
    ("kp", "Kristaps Porzingis"),
    ("melo", "LaMelo Ball"),
    ("mpj", "Michael Porter Jr."),
    ("naw", "Nickeil Alexander-Walker"),
    ("sga", "Shai Gilgeous-Alexander"),
    ("spida", "Donovan Mitchell"),
    ("tjd", "Trayce Jackson-Davis"),
    ("wemby", "Victor Wembanyama"),
];

/// The letters of a name, folded, without what stands between them: "J-Dub" is `jdub`.
fn letters(name: &str) -> String {
    fold(name).chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The name of the player people call `q`: "wemby", "SGA", "the beard".
pub fn called(q: &str) -> Option<&'static str> {
    let q = letters(q);
    let q = q.strip_prefix("the").unwrap_or(&q);
    CALLED.iter().find(|(nick, _)| *nick == q).map(|c| c.1)
}

/// The fit of letters found only somewhere inside a name.
const ANYWHERE: u8 = 4;

/// The players `query` fits, best fit first, each once. A player on your roster comes before the
/// other side's, and theirs before the market's.
fn ranked<'a>(players: &'a [ShellPlayer], query: &str) -> Vec<(&'a ShellPlayer, u8)> {
    let q = fold(query.trim())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if q.is_empty() {
        return vec![];
    }
    let nick = called(&q).map(letters);
    let mut seen = HashSet::new();
    let mut scored: Vec<(&ShellPlayer, u8, usize)> = vec![];
    for (i, p) in players.iter().enumerate() {
        let key = player_key(p);
        if seen.contains(&key) {
            continue;
        }
        let rank = match &nick {
            Some(n) if *n == letters(&p.name) => Some(0),
            _ => fit(&fold(&p.name), &q),
        };
        let Some(rank) = rank else { continue };
        seen.insert(key);
        scored.push((p, rank, i));
    }
    scored.sort_by_key(|(p, rank, i)| (*rank, where_order(p.place()), *i));
    scored.into_iter().map(|(p, rank, _)| (p, rank)).collect()
}

/// One player however many lists he is on: his NBA id, else his ESPN id and name.
fn player_key(p: &ShellPlayer) -> String {
    match p.nba_id {
        Some(n) => format!("n{n}"),
        None => format!("e{:?}:{}", p.espn_id, p.name),
    }
}

fn where_order(w: Where) -> u8 {
    match w {
        Where::Roster => 0,
        Where::Opp => 1,
        Where::Fa => 2,
        Where::Nba => 3,
    }
}

/// The players a name in a command names, best first. Letters found only inside a name count
/// when nothing fits better, so `stats bron` is LeBron and `stats al` stays Al Horford. What
/// everyone calls a player names him alone.
pub fn match_players<'a>(players: &'a [ShellPlayer], query: &str) -> Vec<&'a ShellPlayer> {
    let all = ranked(players, query);
    if let Some(name) = called(query).map(letters) {
        if let Some((him, _)) = all.iter().find(|(p, _)| letters(&p.name) == name) {
            return vec![him];
        }
    }
    let better = all.iter().any(|(_, r)| *r < ANYWHERE);
    all.into_iter()
        .filter(|(_, r)| !better || *r < ANYWHERE)
        .map(|(p, _)| p)
        .collect()
}

/// Every player Tab can offer for what is typed, best first: the letters anywhere in the name.
pub fn tab_players<'a>(players: &'a [ShellPlayer], query: &str) -> Vec<&'a ShellPlayer> {
    ranked(players, query).into_iter().map(|(p, _)| p).collect()
}

/// Every player once, yours first, then theirs, then the market's: what Tab lists before a letter
/// is typed.
pub fn all_players(players: &[ShellPlayer]) -> Vec<&ShellPlayer> {
    let mut seen = HashSet::new();
    let mut out: Vec<(usize, &ShellPlayer)> = players
        .iter()
        .enumerate()
        .filter(|(_, p)| seen.insert(player_key(p)))
        .collect();
    out.sort_by_key(|(i, p)| (where_order(p.place()), *i));
    out.into_iter().map(|(_, p)| p).collect()
}

/// "SG · OKC · yours"
pub fn player_note(p: &ShellPlayer) -> String {
    let whose = match p.place() {
        Where::Roster => Some("yours"),
        Where::Opp => Some("theirs"),
        Where::Fa => Some("free agent"),
        Where::Nba => None,
    };
    [p.pos.as_deref(), p.team.as_deref(), whose]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

// ---------------------------------------------------------------------------
// Macros
// ---------------------------------------------------------------------------

/// A word that names players for you: `@out` is your players ruled out for the day.
pub struct MacroDef {
    pub name: &'static str,
    /// `@fa:N` takes a count.
    pub counted: bool,
    pub about: &'static str,
    pub example: &'static str,
}

pub const MACROS: [MacroDef; 6] = [
    MacroDef {
        name: "fa",
        counted: true,
        about: "the top N free agents, by what each adds to your week",
        example: "add @fa:5",
    },
    MacroDef {
        name: "worst",
        counted: false,
        about: "the engine's drop: lowest rest-of-season value, not protected",
        example: "drop @worst",
    },
    MacroDef {
        name: "out",
        counted: false,
        about: "your players ruled out for the day",
        example: "bench @out",
    },
    MacroDef {
        name: "idle",
        counted: false,
        about: "your starters with no game that day",
        example: "swap @idle @bench",
    },
    MacroDef {
        name: "bench",
        counted: false,
        about: "your bench players with a game that day",
        example: "start @bench",
    },
    MacroDef {
        name: "opp",
        counted: false,
        about: "the other side's roster",
        example: "stats @opp",
    },
];

/// `@fa` alone lists this many; `@fa:N` no more than the cap.
pub const FA_DEFAULT: u32 = 10;
pub const FA_MAX: u32 = 25;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Macro {
    pub name: String,
    /// `@fa:5` is 5; None for a macro that takes no count.
    pub n: Option<u32>,
    /// As typed.
    pub word: String,
}

/// The macro a word is: `@fa:5`, `@worst`. An unknown `@word` is None too.
pub fn parse_macro(word: &str) -> Option<Macro> {
    let w = word.trim();
    let body = w.strip_prefix('@')?;
    let (name, count) = match body.split_once(':') {
        Some((n, c)) => (n, Some(c)),
        None => (body, None),
    };
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let def = MACROS
        .iter()
        .find(|d| d.name == name.to_ascii_lowercase())?;
    let n = match count {
        Some(c) => {
            if !def.counted || c.is_empty() || !c.chars().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            Some(c.parse::<u64>().unwrap_or(u64::MAX).clamp(1, FA_MAX as u64) as u32)
        }
        None if def.counted => Some(FA_DEFAULT),
        None => None,
    };
    Some(Macro {
        name: def.name.into(),
        n,
        word: w.into(),
    })
}

// ---------------------------------------------------------------------------
// Tab
// ---------------------------------------------------------------------------

/// One thing Tab can put on the line: `value` replaces the word from the completion's start,
/// `label` and `note` list it.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub value: String,
    pub label: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    /// Where the word Tab replaces starts in the line (a byte offset).
    pub start: usize,
    pub candidates: Vec<Candidate>,
}

/// A word Tab can put after a command, and what it does.
pub type Choice = (&'static str, &'static str);

/// What each command takes, for Tab: a path, one player (any the desk shows), your players (one or
/// two, with macros and flags), an add (a free agent, then `drop` and one of yours), a command,
/// whose plays (a player, an NBA team), or words of its own (with the week's days, in a team, and
/// its flags once `-` is typed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgKind {
    Words {
        days: bool,
        words: &'static [Choice],
        flags: &'static [Choice],
    },
    Path,
    Player,
    Roster,
    Add,
    Command,
    Plays,
    View,
    None,
}

/// The write commands' flags, for Tab once `-` is typed: `--dry` first, so the one lit is the one
/// that sends nothing.
pub const WRITE_FLAGS: [(&str, &str); 3] = [
    ("--dry", "say what it would do, send nothing"),
    ("-y", "send without asking"),
    ("--yes", "send without asking"),
];

/// `add`'s own beside those, each a box of the Week desk's tray: who sits for him, unticked, and the
/// waiver claim, ticked.
pub const ADD_FLAGS: [(&str, &str); 2] = [
    (BENCH, "scheduled: he joins your bench, nobody sits for him"),
    (CLAIM, "on waivers: claims him for the day they end"),
];
pub const BENCH: &str = "--bench";
pub const CLAIM: &str = "--claim";

/// What `chmod` does to a player: whether he can be let go of. Its first word, before his name.
pub(crate) const MODES: [(&str, &str); 2] = [
    ("-w", "nothing drops him"),
    ("+w", "he can be dropped again"),
];

/// Whether a word is one of `chmod`'s modes.
pub(crate) fn is_mode(word: &str) -> bool {
    MODES.iter().any(|(m, _)| *m == word)
}

/// A word of a write that names nobody: a flag, or `chmod`'s `+w`.
fn is_flag(word: &str) -> bool {
    word.starts_with(['-', '+'])
}

/// The players a whole macro names, numbered (None where it names none yet).
pub type MacroPicks<'a> = &'a dyn Fn(&str) -> Option<Vec<Candidate>>;

/// What Tab needs: the line up to the caret, the commands, where the prompt is, who it can name.
pub struct CompleteIn<'a> {
    pub line: &'a str,
    pub commands: &'a [(&'static str, ArgKind, &'static str)],
    pub world: World<'a>,
    pub cwd: &'a [String],
    pub players: &'a [ShellPlayer],
    /// The players a whole macro names (`@fa:5` its five), numbered; None where it names none yet.
    pub macro_picks: Option<MacroPicks<'a>>,
}

/// A command's own words that start with `word`: its flags once `-` is typed, else the week's days
/// (in a team whose week is read) and the words it knows. One already on the line isn't offered.
pub(super) fn word_completion(
    c: &CompleteIn,
    kind: ArgKind,
    arg_start: usize,
    start: usize,
) -> Option<Completion> {
    let ArgKind::Words { days, words, flags } = kind else {
        return None;
    };
    let word = &c.line[start..];
    let typed: Vec<String> = words_at(c.line, arg_start)
        .into_iter()
        .filter(|(at, _)| *at != start)
        .map(|(_, w)| fold(w))
        .collect();
    let q = fold(word);
    let choice = |value: &str, note: String| Candidate {
        value: format!("{value} "),
        label: value.into(),
        note: Some(note),
    };
    let own = if word.starts_with('-') { flags } else { words };
    let mut candidates: Vec<Candidate> = vec![];
    if days && !word.starts_with('-') {
        let week = place_of(&c.world, c.cwd)
            .ok()
            .and_then(|p| place_team(&p).and_then(|t| c.world.days_of(t.id)))
            .unwrap_or_default();
        // One day at a time: with one on the line, no other is offered.
        if !week.iter().any(|d| typed.contains(&d.key)) {
            candidates.extend(week.iter().map(|d| {
                let today = if d.today { " · today" } else { "" };
                choice(&d.key, format!("{}{today}", d.label))
            }));
        }
    }
    candidates.extend(own.iter().map(|(w, note)| choice(w, (*note).into())));
    candidates.retain(|c| c.label.starts_with(&q) && c.label != q && !typed.contains(&c.label));
    listed(start, candidates)
}

/// Macro names that start with `word` ("@f" offers @fa), or a whole macro's players.
fn macro_completion(word: &str, start: usize, picks: Option<MacroPicks>) -> Option<Completion> {
    if parse_macro(word).is_some() {
        if let Some(list) = picks.and_then(|f| f(word)).filter(|l| !l.is_empty()) {
            return Some(Completion {
                start,
                candidates: list,
            });
        }
    }
    let q = word.to_lowercase();
    let candidates: Vec<Candidate> = MACROS
        .iter()
        .filter(|m| {
            let at = format!("@{}", m.name);
            at.starts_with(&q) && at != q
        })
        .map(|m| Candidate {
            value: format!("@{}", m.name),
            label: if m.counted {
                format!("@{}:N", m.name)
            } else {
                format!("@{}", m.name)
            },
            note: Some(m.about.into()),
        })
        .collect();
    (!candidates.is_empty()).then_some(Completion { start, candidates })
}

/// The words of `line` from `from`, each with its byte offset.
fn words_at(line: &str, from: usize) -> Vec<(usize, &str)> {
    let mut out = vec![];
    let mut start: Option<usize> = None;
    for (i, ch) in line[from..].char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                out.push((from + s, &line[from + s..from + i]));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push((from + s, &line[from + s..]));
    }
    out
}

/// Most choices one Tab lists: the picker scrolls through them.
pub const PICK_MAX: usize = 50;

/// Players as Tab's choices, each followed by `end` once on the line.
fn pick_players(hits: Vec<&ShellPlayer>, end: &str) -> Vec<Candidate> {
    hits.into_iter()
        .take(PICK_MAX)
        .map(|p| Candidate {
            value: format!("{}{end}", p.name),
            label: p.name.clone(),
            note: Some(player_note(p)),
        })
        .collect()
}

/// A completion from `start`, if there is anything to offer.
fn listed(start: usize, candidates: Vec<Candidate>) -> Option<Completion> {
    (!candidates.is_empty()).then_some(Completion { start, candidates })
}

/// The name being typed at the end of a line that may already hold whole names: the words after
/// the last whole name, flag, macro or `drop`, or the fewest last words that still name someone,
/// so "maxey wh" completes "wh".
fn name_completion(line: &str, from: usize, pool: &[ShellPlayer]) -> Option<Completion> {
    let tokens = words_at(line, from);
    if tokens.is_empty() || line.ends_with(char::is_whitespace) {
        return None;
    }
    let names: HashSet<String> = pool.iter().map(|p| fold(&p.name)).collect();
    let joined = |a: usize, b: usize| {
        tokens[a..b]
            .iter()
            .map(|t| t.1)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut i = 0;
    // Whole names typed (or put there by Tab) before the one being typed.
    while i + 1 < tokens.len() {
        let mut j = 0;
        for k in (i + 1..tokens.len()).rev() {
            if names.contains(&fold(&joined(i, k))) {
                j = k;
                break;
            }
        }
        if j == 0 {
            break;
        }
        i = j;
    }
    for s in i..tokens.len() {
        // A name begun with a quote is matched without it (Tab's name replaces both).
        let q = joined(s, tokens.len());
        let hits = tab_players(pool, q.trim_start_matches(['"', '\'']));
        if !hits.is_empty() {
            return listed(tokens[s].0, pick_players(hits, " "));
        }
    }
    None
}

/// The words of a write read as the names in it, each folded: a run of words that is a whole name
/// is one; any other word is one too (a macro, or a name left short, as the one it names if only
/// one).
fn names_in(words: &[&str], pool: &[ShellPlayer]) -> Vec<String> {
    let whole: HashSet<String> = pool.iter().map(|p| fold(&p.name)).collect();
    // A whole name spans no more words than the longest name has.
    let longest = pool
        .iter()
        .map(|p| p.name.split_whitespace().count())
        .max()
        .unwrap_or(1);
    let mut out = vec![];
    let mut i = 0;
    while i < words.len() {
        let j = (i + 1..=words.len().min(i + longest))
            .rev()
            .find(|&k| whole.contains(&fold(&words[i..k].join(" "))))
            .unwrap_or(i + 1);
        let text = words[i..j].join(" ");
        let hits = match_players(pool, &text);
        out.push(match hits.as_slice() {
            [one] if j == i + 1 => fold(&one.name),
            _ => fold(&text),
        });
        i = j;
    }
    out
}

/// The spots `mv` takes that start with `word`, besides the lineup's own (`UT`).
fn spots(word: &str) -> Vec<Candidate> {
    let q = fold(word);
    let all = [("bench", "sits him"), ("ir", "an injured player's spot")];
    let fit = all.into_iter().filter(|(s, _)| s.starts_with(&q));
    fit.map(|(s, note)| Candidate {
        value: format!("{s} "),
        label: s.into(),
        note: Some(note.into()),
    })
    .collect()
}

/// The flags a word starts, but the one it is already.
fn flags(all: &[(&str, &str)], word: &str) -> Vec<Candidate> {
    let fit = all
        .iter()
        .filter(|(f, _)| f.starts_with(word) && *f != word);
    fit.map(|(f, note)| Candidate {
        value: format!("{f} "),
        label: (*f).into(),
        note: Some((*note).into()),
    })
    .collect()
}

/// What can come next in a write when nothing is typed where the caret is: the players it still
/// needs (two for a swap, one otherwise; an add's free agent, then after `drop` one of yours),
/// then for an add `drop`. The flags are listed only once `-` is typed: `-y` sends without the
/// y/N, so it is never what a bare Tab puts on the line.
fn next_in_write(
    c: &CompleteIn,
    name: &str,
    kind: ArgKind,
    arg_start: usize,
) -> Option<Completion> {
    let line = c.line;
    // The words as a command reads them: a quoted name is one.
    let words = tokenize(&line[arg_start..]);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let moded = words.iter().any(|w| is_mode(w));
    if name == "chmod" && !moded {
        return listed(line.len(), flags(&MODES, ""));
    }
    let drop_at = if kind == ArgKind::Add {
        words.iter().position(|w| fold(w) == "drop")
    } else {
        None
    };
    let (seg, need, want) = match (kind, drop_at) {
        (ArgKind::Add, None) => (&words[..], 1, Where::Fa),
        (ArgKind::Add, Some(d)) => (&words[d + 1..], 1, Where::Roster),
        _ => (
            &words[..],
            if matches!(name, "swap" | "mv") { 2 } else { 1 },
            Where::Roster,
        ),
    };
    let seg: Vec<&str> = seg.iter().filter(|w| !is_flag(w)).copied().collect();
    let pool: Vec<ShellPlayer> = c
        .players
        .iter()
        .filter(|p| p.place() == want)
        .cloned()
        .collect();
    let named = names_in(&seg, &pool);
    if named.len() < need {
        let left: Vec<&ShellPlayer> = all_players(&pool)
            .into_iter()
            .filter(|p| !named.contains(&fold(&p.name)))
            .collect();
        // `mv` takes where he goes as well as whose place he takes.
        let spots = (name == "mv" && !named.is_empty()).then(|| spots(""));
        let mut next = spots.unwrap_or_default();
        next.extend(pick_players(left, " "));
        return listed(line.len(), next);
    }
    let mut next = vec![];
    if kind == ArgKind::Add && drop_at.is_none() {
        next.push(Candidate {
            value: "drop ".into(),
            label: "drop".into(),
            note: Some("then one of yours to let go".into()),
        });
    }
    listed(line.len(), next)
}

/// `diff`'s second player, once the first stands on the line (a comma after him, or his whole
/// name): where what Tab puts starts, what goes before the name, and where the name typed starts.
/// Tab parts two whole names by a comma, so names of any length stay whole.
fn second_name(
    line: &str,
    arg: usize,
    players: &[ShellPlayer],
) -> Option<(usize, &'static str, usize)> {
    let begins = |at: usize| at + line[at..].len() - line[at..].trim_start().len();
    if let Some(i) = line[arg..].rfind(',') {
        let at = begins(arg + i + 1);
        return Some((at, "", at));
    }
    let words = words_at(line, arg);
    let ends = words.iter().map(|(at, w)| at + w.len());
    let first = ends.filter(|end| *end < line.len()).rfind(|end| {
        let name = fold(&line[arg..*end]);
        players.iter().any(|p| fold(&p.name) == name)
    })?;
    Some((first, ", ", begins(first)))
}

/// The player's name being typed at the end of the line, where the command takes any player there
/// is: what Tab looks up in the player directory when `players` names nobody. Two letters at least,
/// as the commands themselves ask, and no digit (`view 12/25` is a night). A write names only your
/// players and the free agents, so none. `players` are those who may stand on the line already.
pub fn name_typed(c: &CompleteIn) -> Option<String> {
    let body = c.line.trim_start();
    let lead = c.line.len() - body.len();
    let space = body.find(char::is_whitespace)?;
    let name = fold(&body[..space]);
    let (_, kind, _) = c.commands.iter().find(|(n, _, _)| *n == name)?;
    let after = &body[space..];
    let arg = lead + space + (after.len() - after.trim_start().len());
    let word = arg + c.line[arg..].rfind(' ').map_or(0, |i| i + 1);
    let from = match kind {
        ArgKind::Player if name == "diff" => {
            second_name(c.line, arg, c.players).map_or(arg, |(_, _, from)| from)
        }
        ArgKind::Player => arg,
        ArgKind::View => super::game::name_start(c.line, arg)?,
        ArgKind::Plays => super::plays::name_start(c.line, arg, word)?,
        _ => return None,
    };
    let q = c.line[from..].trim_start_matches(['"', '\'']).trim();
    let other = q.starts_with(['@', '-']) || q.contains(|c: char| c.is_ascii_digit());
    let names = !other && q.chars().count() >= 2;
    names.then(|| fold(q))
}

/// What Tab offers for the end of the line: the commands, then for each what it takes. A player
/// is found by any letters of his name; with nothing typed yet, Tab lists what can come next.
pub fn complete(c: &CompleteIn) -> Option<Completion> {
    let line = c.line;
    let lead = line.len() - line.trim_start().len();
    let body = &line[lead..];
    let Some(space) = body.find(char::is_whitespace) else {
        // The first word: a command.
        let q = fold(body);
        let candidates: Vec<Candidate> = c
            .commands
            .iter()
            .filter(|(name, _, _)| name.starts_with(&q))
            .map(|(name, _, note)| Candidate {
                value: format!("{name} "),
                label: (*name).into(),
                note: Some((*note).into()),
            })
            .collect();
        return listed(lead, candidates);
    };
    let name = fold(&body[..space]);
    let (_, kind, _) = c.commands.iter().find(|(n, _, _)| *n == name)?;
    let after = &body[space..];
    let arg_start = lead + space + (after.len() - after.trim_start().len());
    let arg = &line[arg_start..];
    let word_start = arg_start + arg.rfind(' ').map(|i| i + 1).unwrap_or(0);
    let word = &line[word_start..];

    match kind {
        ArgKind::None => None,
        ArgKind::Words { .. } => word_completion(c, *kind, arg_start, word_start),
        ArgKind::Plays => super::plays::complete(c, arg_start, word_start),
        ArgKind::View => {
            if arg.starts_with('@') {
                return macro_completion(arg, arg_start, c.macro_picks);
            }
            super::game::complete(c, arg_start, word_start)
        }
        ArgKind::Command => {
            if arg.contains(char::is_whitespace) {
                return None;
            }
            let q = fold(arg);
            let candidates: Vec<Candidate> = c
                .commands
                .iter()
                .filter(|(n, _, _)| n.starts_with(&q))
                .map(|(n, _, note)| Candidate {
                    value: (*n).into(),
                    label: (*n).into(),
                    note: Some((*note).into()),
                })
                .collect();
            listed(arg_start, candidates)
        }
        ArgKind::Roster | ArgKind::Add => {
            if is_flag(word) {
                // `chmod` takes one mode: with one on the line, only the flags are left.
                let moded = words_at(&line[..word_start], arg_start)
                    .iter()
                    .any(|(_, w)| is_mode(w));
                let mut candidates = match name == "chmod" && !moded {
                    true => flags(&MODES, word),
                    false => vec![],
                };
                candidates.extend(flags(&WRITE_FLAGS, word));
                if *kind == ArgKind::Add {
                    candidates.extend(flags(&ADD_FLAGS, word));
                }
                return listed(word_start, candidates);
            }
            if word.starts_with('@') {
                return macro_completion(word, word_start, c.macro_picks);
            }
            if word.is_empty() {
                return next_in_write(c, &name, *kind, arg_start);
            }
            // The names start after the last flag, macro or (for an add) `drop`.
            let mut from = arg_start;
            let mut after_drop = false;
            for (at, w) in words_at(line, arg_start) {
                let end = at + w.len();
                if end >= line.len() {
                    break;
                }
                if is_flag(w) || w.starts_with('@') {
                    from = end;
                } else if *kind == ArgKind::Add && fold(w) == "drop" {
                    from = end;
                    after_drop = true;
                }
            }
            let want = if *kind == ArgKind::Add && !after_drop {
                Where::Fa
            } else {
                Where::Roster
            };
            let pool: Vec<ShellPlayer> = c
                .players
                .iter()
                .filter(|p| p.place() == want)
                .cloned()
                .collect();
            let named = name_completion(line, from, &pool);
            let mut spots = match name == "mv" && word_start > arg_start {
                true => spots(word),
                false => vec![],
            };
            match named {
                // A longer run of words names someone: that is what is being typed.
                Some(n) if spots.is_empty() || n.start != word_start => Some(n),
                n => {
                    spots.extend(n.map(|n| n.candidates).unwrap_or_default());
                    listed(word_start, spots)
                }
            }
        }
        ArgKind::Player => {
            if arg.starts_with('@') {
                return macro_completion(arg, arg_start, c.macro_picks);
            }
            let (start, lead, from) = match name == "diff" {
                true => second_name(line, arg_start, c.players),
                false => None,
            }
            .unwrap_or((arg_start, "", arg_start));
            let q = line[from..].trim_start_matches(['"', '\'']);
            let hits = if q.trim().is_empty() {
                all_players(c.players)
            } else {
                tab_players(c.players, q)
            };
            let mut picks = pick_players(hits, "");
            for p in &mut picks {
                p.value.insert_str(0, lead);
            }
            listed(start, picks)
        }
        ArgKind::Path => {
            // `ls @out` lists a macro: Tab names the macros (its players are for the commands that take one).
            if name == "ls" && word.starts_with('@') {
                return macro_completion(word, word_start, None);
            }
            let (dir_part, name_part) = match word.rfind('/') {
                Some(i) => (&word[..=i], fold(&word[i + 1..])),
                None => ("", fold(word)),
            };
            let segs = if dir_part.is_empty() {
                c.cwd.to_vec()
            } else {
                resolve_path(c.cwd, dir_part)
            };
            // A file is one word: what follows it is its command's own.
            if name == "cat" && word_start > arg_start {
                return None;
            }
            let dir = place_of(&c.world, &segs).ok()?;
            let mut kids = children_of(&c.world, &dir);
            if dir_part.is_empty()
                && !c.cwd.is_empty()
                && "..".starts_with(name_part.as_str())
                && name_part.starts_with('.')
            {
                kids.insert(0, ("..".into(), "up one".into()));
            }
            // `cat` takes a team by its name from anywhere: Tab puts its path, whose days it can list.
            if name == "cat" && dir_part.is_empty() && dir != Place::Root {
                let teams = c.world.teams.iter();
                for t in teams.filter(|t| t.slug.starts_with(&name_part)) {
                    kids.push((format!("~/{}", t.slug), t.name.clone()));
                }
            }
            // The folders that start with what is typed, else (from two letters) any with it inside.
            let q = name_part.as_str();
            let files = match name == "cat" {
                true => files_of(&dir),
                false => &[],
            };
            let starts = kids.iter().any(|(n, _)| n.starts_with(q))
                || files.iter().any(|f| f.name.starts_with(q));
            let fits = |n: &str| match starts {
                true => n.starts_with(q),
                false => q.chars().count() >= 2 && n.contains(q),
            };
            // What `cat` prints comes before the folders.
            let mut candidates: Vec<Candidate> = files
                .iter()
                .filter(|f| fits(f.name))
                .map(|f| Candidate {
                    value: format!("{dir_part}{} ", f.name),
                    label: f.name.into(),
                    note: Some(f.about.into()),
                })
                .collect();
            let folders = kids
                .into_iter()
                .filter(|(n, _)| n.starts_with("~/") || fits(n));
            candidates.extend(folders.map(|(n, note)| Candidate {
                value: format!("{dir_part}{n}/"),
                label: format!("{n}/"),
                note: Some(note),
            }));
            listed(word_start, candidates)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, w: Where) -> ShellPlayer {
        ShellPlayer {
            name: name.into(),
            team: None,
            pos: None,
            nba_id: None,
            espn_id: Some(name.len() as i64),
            r#where: w.word().into(),
        }
    }

    fn teams() -> Vec<ShellTeam> {
        shell_teams(&[
            TeamIn {
                id: 1,
                name: "Lvl. 3 Goblins".into(),
                note: None,
            },
            TeamIn {
                id: 2,
                name: "Paint Beasts".into(),
                note: None,
            },
        ])
    }

    #[test]
    fn folds_accents() {
        assert_eq!(fold("Nikola Jokić"), "nikola jokic");
        assert_eq!(fold("Alperen Şengün"), "alperen sengun");
        assert_eq!(fold("Kristaps Porziņģis"), "kristaps porzingis");
        assert_eq!(slugify("Lvl. 3 Goblins"), "lvl-3-goblins");
        assert_eq!(slugify("!!"), "team");
    }

    #[test]
    fn slugs_stay_one_team_each() {
        let team = |id: i64, name: &str| TeamIn {
            id,
            name: name.into(),
            note: None,
        };
        let t = shell_teams(&[
            TeamIn {
                id: 30,
                name: "Scout".into(),
                note: None,
            },
            TeamIn {
                id: 31,
                name: "Scout 30".into(),
                note: None,
            },
            TeamIn {
                id: 32,
                name: "Scout".into(),
                note: None,
            },
        ]);
        let slugs: HashSet<_> = t.iter().map(|x| x.slug.clone()).collect();
        assert_eq!(slugs.len(), 3, "{t:?}");
        // The app's own names at the top are nobody's folder.
        for name in ["Scout", "Bin", "Games", "Week"] {
            let one = shell_teams(&[team(30, name)]);
            assert_eq!(one[0].slug, format!("{}-30", name.to_lowercase()));
        }
        // The same teams in another order keep their folders.
        let a = shell_teams(&[
            team(30, "Scout"),
            team(32, "Scout"),
            team(31, "Scout 30"),
            team(40, "Scout 30 30"),
        ]);
        let b = shell_teams(&[
            team(40, "Scout 30 30"),
            team(31, "Scout 30"),
            team(32, "Scout"),
            team(30, "Scout"),
        ]);
        let of = |v: &[ShellTeam], id: i64| v.iter().find(|t| t.id == id).unwrap().slug.clone();
        for id in [30, 31, 32, 40] {
            assert_eq!(of(&a, id), of(&b, id), "{a:?} {b:?}");
        }
    }

    #[test]
    fn dated_day_folders_wait_for_their_week() {
        let t = teams();
        let world = World {
            teams: &t,
            read: None,
        };
        let path = |d: &str| week_path("paint-beasts", Some(d));
        assert!(matches!(
            place_of(&world, &path("tue-11-10")),
            Ok(Place::Day { day: None, .. })
        ));
        assert!(place_of(&world, &path("tue-13-10")).is_err());
        assert!(place_of(&world, &path("fun-11-10")).is_err());
    }

    #[test]
    fn paths() {
        let segs = |path: &str| -> Vec<String> {
            let names = path.split('/').filter(|s| !s.is_empty());
            names.map(String::from).collect()
        };
        let cwd = segs("/paint-beasts/week");
        assert_eq!(resolve_path(&cwd, ".."), segs("/paint-beasts"));
        assert_eq!(resolve_path(&cwd, "../../.."), segs("/"));
        for home in ["", "~", "/", "~/"] {
            assert_eq!(resolve_path(&cwd, home), segs("/"));
        }
        assert_eq!(
            resolve_path(&cwd, "~/lvl-3-goblins/week/tue"),
            segs("/lvl-3-goblins/week/tue")
        );
        // From when the teams were under `/week`.
        for (old, now) in [
            ("/week/lvl-3-goblins", "/lvl-3-goblins"),
            ("/week/lvl-3-goblins/tue", "/lvl-3-goblins/week/tue"),
            ("/week", "/week"),
        ] {
            assert_eq!(resolve_path(&cwd, old), segs(now), "{old}");
        }
        let t = teams();
        let days = vec![ShellDay {
            key: "mon".into(),
            label: "Mon 12/21".into(),
            index: 0,
            today: true,
        }];
        let unread = World {
            teams: &t,
            read: None,
        };
        let read = World {
            teams: &t,
            read: Some((2, &days)),
        };
        let at = |w: &World, path: &str| place_of(w, &segs(path)).map(|p| place_path(&p));
        // A day by its name alone, from the team's folder; a weekday is trusted until the week is
        // read.
        assert_eq!(
            at(&unread, "/paint-beasts/tue"),
            Ok(segs("/paint-beasts/week/tue"))
        );
        for day in ["mon", "today", "week/mon", "week/today"] {
            let path = format!("/paint-beasts/{day}");
            assert_eq!(
                at(&read, &path),
                Ok(segs("/paint-beasts/week/mon")),
                "{day}"
            );
        }
        assert_eq!(
            at(&read, "/paint-beasts/week"),
            Ok(segs("/paint-beasts/week"))
        );
        for (path, why) in [
            ("/paint-beasts/week/fri", "paint-beasts has no day fri"),
            ("/paint-beasts/fri", "paint-beasts has no day fri"),
            ("/paint-beasts/nope", "no such place in paint-beasts: nope"),
            ("/paint-beasts/roster", "roster is a file, not a folder"),
            ("/paint-beasts/mon/fa", "fa is a file, not a folder"),
            ("/paint-beasts/mon/fri", "cd ../fri?"),
            ("/paint-beasts/week/mon/fri", "cd ../fri?"),
            ("/games", "games is a file, not a folder"),
            ("/scout/x", "/scout has no folders under it"),
            ("/nobody", "no such place: /nobody"),
        ] {
            let said = at(&read, path).unwrap_err();
            assert!(said.contains(why), "{path}: {said}");
        }
    }

    #[test]
    fn files_are_in_their_folders() {
        let t = teams();
        let world = World {
            teams: &t,
            read: None,
        };
        let line = |path: &str| {
            let segs = resolve_path(&[], path);
            file_at(&world, &segs).map(|(place, f)| (path_text(&place_path(&place)), f.line))
        };
        let of = |folder: &str, line| Some((folder.to_string(), line));
        assert_eq!(line("/games"), of("/", "games"));
        assert_eq!(line("~/paint-beasts/log"), of("/paint-beasts", "git log"));
        assert_eq!(line("~/paint-beasts/today"), of("/paint-beasts", "today"));
        assert_eq!(
            line("~/paint-beasts/thu/fa"),
            of("/paint-beasts/week/thu", "fa")
        );
        assert_eq!(line("~/paint-beasts/week/roster"), None);
        assert_eq!(line("/scout/games"), None);
    }

    #[test]
    fn words() {
        assert_eq!(
            tokenize(r#"stats "Nikola Jokić" x"#),
            vec!["stats", "Nikola Jokić", "x"]
        );
        assert_eq!(
            tokenize("stats De'Aaron Fox"),
            vec!["stats", "De'Aaron", "Fox"]
        );
        assert_eq!(tokenize("a ''"), vec!["a", ""]);
        assert_eq!(unquote(" 'Victor Wembanyama' "), "Victor Wembanyama");
    }

    #[test]
    fn names() {
        let pool = vec![
            p("Jaren Jackson Jr.", Where::Fa),
            p("Jalen Williams", Where::Roster),
            p("Victor Wembanyama", Where::Opp),
        ];
        let hits: Vec<_> = match_players(&pool, "ja")
            .iter()
            .map(|x| x.name.clone())
            .collect();
        assert_eq!(hits, vec!["Jalen Williams", "Jaren Jackson Jr."]);
        assert_eq!(match_players(&pool, "jackson")[0].name, "Jaren Jackson Jr.");
        assert_eq!(match_players(&pool, "wemb")[0].name, "Victor Wembanyama");
    }

    #[test]
    fn what_everyone_calls_them() {
        let pool = vec![
            p("Adem Bona", Where::Roster),
            p("Anthony Davis", Where::Fa),
            p("Victor Wembanyama", Where::Opp),
            p("Nikola Jokić", Where::Opp),
            p("Jalen Williams", Where::Fa),
            p("Kristaps Porziņģis", Where::Fa),
        ];
        for (q, name) in [
            ("wemby", "Victor Wembanyama"),
            ("Joker", "Nikola Jokić"),
            ("j-dub", "Jalen Williams"),
            ("ad", "Anthony Davis"),
            ("KP", "Kristaps Porziņģis"),
            ("ade", "Adem Bona"),
        ] {
            let hits = match_players(&pool, q);
            assert_eq!(hits.len(), 1, "{q}");
            assert_eq!(hits[0].name, name, "{q}");
        }
        // Nobody of that name here: the letters count as any do.
        assert_eq!(match_players(&pool[..1], "ad")[0].name, "Adem Bona");
        assert_eq!(called("the beard"), Some("James Harden"));
    }

    #[test]
    fn letters_anywhere_in_a_name() {
        let names = |v: Vec<&ShellPlayer>| v.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
        let pool = vec![
            p("LeBron James", Where::Fa),
            p("Al Horford", Where::Roster),
            p("Jalen Williams", Where::Roster),
        ];
        // Tab finds the letters anywhere in a name, from two of them.
        assert_eq!(names(tab_players(&pool, "bron")), vec!["LeBron James"]);
        assert!(
            tab_players(&pool, "e").is_empty(),
            "one letter only starts a word"
        );
        // A command takes them when nothing fits better: `stats al` stays Al Horford.
        assert_eq!(names(match_players(&pool, "bron")), vec!["LeBron James"]);
        assert_eq!(names(match_players(&pool, "al")), vec!["Al Horford"]);
        assert_eq!(
            names(tab_players(&pool, "al")),
            vec!["Al Horford", "Jalen Williams"],
            "the picker lists both, the better fit first"
        );
    }

    #[test]
    fn tab_lists_what_comes_next() {
        let pool = vec![
            p("Tyrese Maxey", Where::Roster),
            p("Victor Wembanyama", Where::Opp),
            p("Derrick White", Where::Roster),
            p("Coby White", Where::Fa),
        ];
        let values = |line: &str| {
            tab(line, &pool)
                .map(|c| {
                    assert_eq!(c.start, line.len(), "{line}");
                    c.candidates
                        .into_iter()
                        .map(|x| x.value)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        assert_eq!(values("swap "), vec!["Tyrese Maxey ", "Derrick White "]);
        assert_eq!(values("swap Tyrese Maxey "), vec!["Derrick White "]);
        assert_eq!(values("swap maxey "), vec!["Derrick White "]);
        // A quoted name is one player, as the command reads it.
        assert_eq!(values("swap \"Tyrese Maxey\" "), vec!["Derrick White "]);
        assert_eq!(
            values("add 'Coby White' drop \"Derrick White\" "),
            Vec::<String>::new()
        );
        assert_eq!(values("add 'Coby White' "), vec!["drop "]);
        // A whole write: nothing more. A bare Tab never puts `-y` on the line (the flags need a `-`).
        assert!(values("swap Tyrese Maxey Derrick White ").is_empty());
        assert_eq!(values("add "), vec!["Coby White "]);
        assert_eq!(values("add Coby White "), vec!["drop "]);
        assert_eq!(
            values("add Coby White drop "),
            vec!["Tyrese Maxey ", "Derrick White "]
        );
        assert!(values("add Coby White drop Derrick White ").is_empty());
        assert!(values("add Coby White -y drop Derrick White ").is_empty());
        assert_eq!(
            values("swap @worst "),
            vec!["Tyrese Maxey ", "Derrick White "]
        );
        // `stats` takes anyone: yours first, then theirs, then the market's.
        assert_eq!(
            values("stats "),
            vec![
                "Tyrese Maxey",
                "Derrick White",
                "Victor Wembanyama",
                "Coby White"
            ]
        );
        // The commands, before anything is typed.
        assert_eq!(values(""), vec!["cd ", "stats ", "swap ", "add "]);
    }

    #[test]
    fn a_place_by_letters_inside_it() {
        let c = tab("cd gob", &[]).unwrap();
        assert_eq!(
            (c.start, c.candidates.len(), c.candidates[0].value.as_str()),
            (3, 1, "lvl-3-goblins/")
        );
        // A folder that starts with what is typed wins over one with it inside.
        let c = tab("cd l", &[]).unwrap();
        assert_eq!(c.candidates[0].value, "lvl-3-goblins/");
    }

    #[test]
    fn macros() {
        assert_eq!(parse_macro("@fa:5").unwrap().n, Some(5));
        assert_eq!(parse_macro("@fa").unwrap().n, Some(FA_DEFAULT));
        assert_eq!(parse_macro("@fa:99").unwrap().n, Some(FA_MAX));
        assert!(parse_macro("@worst:2").is_none());
        assert!(parse_macro("@nope").is_none());
    }

    const CMDS: [(&str, ArgKind, &str); 4] = [
        ("cd", ArgKind::Path, "move"),
        ("stats", ArgKind::Player, "stats"),
        ("swap", ArgKind::Roster, "swap"),
        ("add", ArgKind::Add, "add"),
    ];

    fn tab(line: &str, players: &[ShellPlayer]) -> Option<Completion> {
        let t = teams();
        let cwd: Vec<String> = vec![];
        complete(&CompleteIn {
            line,
            commands: &CMDS,
            world: World {
                teams: &t,
                read: None,
            },
            cwd: &cwd,
            players,
            macro_picks: None,
        })
    }

    #[test]
    fn tab_completes() {
        let c = tab("st", &[]).unwrap();
        assert_eq!(c.candidates[0].value, "stats ");
        let c = tab("cd pa", &[]).unwrap();
        assert_eq!(
            (c.start, c.candidates[0].value.as_str()),
            (3, "paint-beasts/")
        );
        let pool = vec![
            p("Tyrese Maxey", Where::Roster),
            p("Derrick White", Where::Roster),
            p("Coby White", Where::Fa),
        ];
        let c = tab("swap maxey wh", &pool).unwrap();
        assert_eq!(
            (c.start, c.candidates.len(), c.candidates[0].value.as_str()),
            (11, 1, "Derrick White ")
        );
        let c = tab("add wh", &pool).unwrap();
        assert_eq!(c.candidates[0].value, "Coby White ");
        let c = tab("add Coby White drop wh", &pool).unwrap();
        assert_eq!(c.candidates[0].value, "Derrick White ");
        let c = tab("swap \"tyr", &pool).unwrap();
        assert_eq!(
            (c.start, c.candidates[0].value.as_str()),
            (5, "Tyrese Maxey "),
            "a name begun with a quote: Tab's name takes the quote's place"
        );
        let c = tab("swap --d", &pool).unwrap();
        assert_eq!(c.candidates[0].value, "--dry ");
        let c = tab("stats @w", &pool).unwrap();
        assert_eq!(c.candidates[0].value, "@worst");
    }
}
