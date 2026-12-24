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

/// A command without the `cv` it may have in front in cv, as it is typed outside it: `cv ls` is `ls`.
pub(crate) fn bare(command: &str, cli: bool) -> &str {
    let own = command.strip_prefix("cv ").map(str::trim_start);
    own.filter(|c| cli && !c.is_empty()).unwrap_or(command)
}

/// One of a line's commands: what it runs, and what its pipes make of it.
pub(crate) struct Step {
    line: String,
    filters: Vec<Filter>,
}

/// A line as what it runs. Err: what is wrong with how it is written, and whose word that is: it is
/// said before any of the line runs. `once`: the line is the words your own shell gave `cv`, which
/// kept its `&&`s for itself, so one in there is a word's own however it is quoted.
pub(crate) fn steps(line: &str, once: bool) -> Result<Vec<Step>, (String, String)> {
    let all = match once {
        true => vec![line.trim()],
        false => commands(line),
    };
    if all.len() > 1 {
        if let Some(i) = all.iter().position(|c| c.is_empty()) {
            let side = if i == 0 { "before" } else { "after" };
            return Err(("cv".into(), format!("nothing {side} the {AND}")));
        }
    }
    let step = |command: &str| {
        let stages = pipe::stages(command);
        if stages.len() > 1 && stages[0].is_empty() {
            return Err(("cv".into(), "nothing before the |".into()));
        }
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
        let line = bare(&self.line, cli).to_string();
        let pipes = !self.filters.is_empty();
        let words = tokenize(&line);
        let first = words.first().map_or("", String::as_str);
        let name = fold(first);
        match name.as_str() {
            "exit" | "quit" => cx.leave(None),
            // Signing in and out is the command line's own, outside the shell.
            "login" | "logout" if cli => cx.leave(Some(name)),
            "whoami" if cli && pipes => pipe::into(cx, self.filters, cmds::whoami).await,
            "whoami" if cli => cmds::whoami(cx).await,
            "clear" => {
                cx.st_mut(|st| st.clear_screen());
                if pipes {
                    pipe::into(cx, self.filters, |_| async {}).await;
                }
            }
            // Looked for only now: a file is a command where it is, and a `cd` may lead there.
            _ if cmds::find(&name).is_none()
                && !unix::knows(&name)
                && cx.file_here(&name).is_none() =>
            {
                cx.missing(first)
            }
            _ if pipes => pipe::run(cx, line, self.filters).await,
            _ => cmds::run_line(cx, line).await,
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
        // A quote opens where `tokenize` opens it: after an empty pair the word is still to start.
        assert_eq!(commands("clear \"\"'a && ls").len(), 1);
        assert_eq!(commands("clear \" \"'a && ls'").len(), 2);
        assert_eq!(last_start("cd ~ && vi"), 7);
        assert_eq!(last_start("cd ~"), 0);
    }

    #[test]
    fn what_is_wrong_is_known_before_any_of_it_runs() {
        let why = |line: &str| steps(line, false).err().unwrap().1;
        assert_eq!(why("&& ls"), "nothing before the &&");
        assert_eq!(why("ls &&"), "nothing after the &&");
        assert_eq!(why("ls && && fa"), "nothing after the &&");
        assert!(why("ls && fa | awk").contains("awk isn't one"));
        assert_eq!(why("ls && | wc"), "nothing before the |");
        assert_eq!(why("| wc"), "nothing before the |");
        let count = |line: &str, once: bool| steps(line, once).unwrap().len();
        assert_eq!(count("cd tue && fa | grep C && ls", false), 3);
        assert_eq!(count("dime 'a'\"&&pwd'", true), 1, "your shell's words");
    }
}
