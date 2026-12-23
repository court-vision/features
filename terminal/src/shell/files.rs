//! What a folder holds beside its folders: files (James, 2026-12-23). What a team has is a file
//! (`matchup`, `roster`), and what you do is a command (`swap`, `add`): `ls` lists the files, `cat`
//! prints one, and a file's name alone prints it too. A file is printed by the command that reads
//! it, run in the file's folder, so `cat ~/paint-beasts/week/thu/fa` is `fa` as typed there. Something
//! new to read belongs here before it is a command of its own.

/// A file of a folder.
#[derive(Debug, PartialEq)]
pub struct File {
    pub name: &'static str,
    /// The line that prints it in its folder; the words after `cat <file>` follow it.
    pub line: &'static str,
    /// Its line in `ls` and `help`.
    pub about: &'static str,
}

const fn file(name: &'static str, line: &'static str, about: &'static str) -> File {
    File { name, line, about }
}

/// At the top: the whole NBA's.
pub const TOP: &[File] = &[
    file("games", "games", "tonight's NBA games and scores"),
    file("news", "news --league", "the league's latest"),
    file("plays", "plays --once", "tonight's baskets, in every game"),
];

/// A team's.
pub const TEAM: &[File] = &[
    file("today", "today", "the moves worth making today"),
    file("lineup", "cat .", "today's lineup, spot by spot"),
    file(
        "matchup",
        "matchup",
        "the score, and today spot against spot",
    ),
    file("roster", "roster", "your players: games left, who is hurt"),
    file("fa", "fa", "free agents, by what each adds"),
    file(
        "pickups",
        "pickups",
        "what is scheduled, and your adds left",
    ),
    file("news", "news", "the latest on your roster"),
    file(
        "plays",
        "plays --once",
        "your matchup's plays so far tonight",
    ),
    file("log", "git log", "the moves made lately, and by what"),
];

/// A day's.
pub const DAY: &[File] = &[
    file("lineup", "cat .", "the lineup, spot by spot"),
    file("matchup", "matchup", "the day, spot against spot"),
    file("fa", "fa", "free agents who play that day"),
    file("games", "games", "the night's NBA games"),
];

pub fn find(files: &'static [File], name: &str) -> Option<&'static File> {
    files.iter().find(|f| f.name == name)
}

/// The first file of that name, whichever folder it is in.
pub fn anywhere(name: &str) -> Option<&'static File> {
    let folders = [TOP, TEAM, DAY];
    folders.iter().find_map(|files| find(files, name))
}
