//! A line's commands: `cd paint-beasts && view matchup`. Each runs as it does on a line of its
//! own, in the folder the one before it left the prompt in, and only once that one worked: a command
//! that fails, a write answered no and ⌃C each end the line there, with the rest of it not run.

use super::paths::{fold, tokenize};
use super::pipe::{self, Filter};
use super::{cmds, unix, Cx};

/// What parts them.
const AND: &str = "&&";

/// A line's commands, in order: one, unless it has a `&&` that no quote holds.
pub(crate) fn commands(line: &str) -> Vec<&str> {
    let parts = pipe::parts(line, AND);
    parts.into_iter().map(|(_, c)| c.trim()).collect()
}

/// Where the last of them starts: the one being typed.
pub(crate) fn last_start(line: &str) -> usize {
    pipe::parts(line, AND).last().map_or(0, |(at, _)| *at)
}

/// One of a line's commands: what it runs, and what its pipes make of it.
pub(crate) struct Step {
    line: String,
    filters: Vec<Filter>,
}

/// A line as what it runs. Err: what is wrong with how it is written, and whose word that is: it is
/// said before any of the line runs.
pub(crate) fn steps(line: &str) -> Result<Vec<Step>, (String, String)> {
    let all = commands(line);
    if all.len() > 1 {
        if let Some(i) = all.iter().position(|c| c.is_empty()) {
            let side = if i == 0 { "before" } else { "after" };
            return Err(("cv".into(), format!("nothing {side} the {AND}")));
        }
    }
    let step = |command: &str| {
        let stages = pipe::stages(command);
        let filters = stages[1..].iter().map(|s| Filter::parse(s));
        Ok(Step {
            line: stages[0].to_string(),
            filters: filters.collect::<Result<_, _>>()?,
        })
    };
    all.into_iter().map(step).collect()
}

impl Step {
    pub(crate) async fn run(self, cx: Cx) {
        let cli = cx.home() == "cli";
        // `cv ls`, typed in cv as it is typed outside it, is `ls`.
        let line = match self.line.strip_prefix("cv ").map(str::trim_start) {
            Some(l) if cli && !l.is_empty() => l.to_string(),
            _ => self.line,
        };
        let words = tokenize(&line);
        let first = words.first().map_or("", String::as_str);
        let name = fold(first);
        match name.as_str() {
            "exit" | "quit" => cx.leave(None),
            // Signing in and out is the command line's own, outside the shell.
            "login" | "logout" if cli => cx.leave(Some(name)),
            "whoami" if cli => cmds::whoami(cx).await,
            "clear" => cx.st_mut(|st| st.clear_screen()),
            // Looked for only now: a file is a command where it is, and a `cd` may lead there.
            _ if cmds::find(&name).is_none()
                && !unix::knows(&name)
                && cx.file_here(&name).is_none() =>
            {
                cx.missing(first)
            }
            _ if self.filters.is_empty() => cmds::run_line(cx, line).await,
            _ => pipe::run(cx, line, self.filters).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_cut_at_its_ands() {
        assert_eq!(
            commands("cd paint-beasts && view matchup"),
            ["cd paint-beasts", "view matchup"]
        );
        assert_eq!(commands("ls&&fa thu|wc"), ["ls", "fa thu|wc"]);
        assert_eq!(commands("ls"), ["ls"]);
        // In quotes it is a word's own, and one & is no &&.
        assert_eq!(commands("dime \"a && b\" && ls"), ["dime \"a && b\"", "ls"]);
        assert_eq!(commands("ls&&dime 'a && b'"), ["ls", "dime 'a && b'"]);
        assert_eq!(
            commands("stats De'Aaron && ls"),
            ["stats De'Aaron", "ls"],
            "a quote inside a word is a letter"
        );
        assert_eq!(commands("dime this & that"), ["dime this & that"]);
        // A word your own shell handed over stays one.
        let word = unix::line_of(&["dime".into(), "this&&that".into()]);
        assert_eq!(commands(&word).len(), 1, "{word}");
        assert_eq!(last_start("cd ~ && vi"), 7);
        assert_eq!(last_start("cd ~"), 0);
    }

    #[test]
    fn what_is_wrong_is_known_before_any_of_it_runs() {
        let why = |line: &str| steps(line).err().unwrap().1;
        assert_eq!(why("&& ls"), "nothing before the &&");
        assert_eq!(why("ls &&"), "nothing after the &&");
        assert_eq!(why("ls && && fa"), "nothing after the &&");
        assert!(why("ls && fa | awk").contains("awk isn't one"));
        assert_eq!(steps("cd tue && fa | grep C && ls").unwrap().len(), 3);
    }
}
