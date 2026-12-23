//! `cv`, Court Vision in your own terminal: the same shell the web app's terminal pane runs, with
//! your terminal, your browser and the API around it instead of a page.
//!
//! ```text
//! cv                     the shell (it signs this terminal in first)
//! cv ls                  one of its lines, and back
//! cv login               sign in: approve the code on Court Vision
//! ```
//!
//! A line on its own starts where the prompt was left (`cv cd finest`, then `cv ls`), prints plain
//! text into a pipe, and exits with 1 when it failed. `CV_API` points cv at another API,
//! `CV_WIRE` at another live wire (what `plays` follows), and `CV_APP` at another app.

mod api;
mod browser;
mod calls;
mod run;
mod screen;
mod sign_in;
mod store;

use std::process::ExitCode;

use crate::shell::paths::fold;
use api::Api;
use run::Needs;
use store::{Account, Store};

const USAGE: &str = "\
cv: Court Vision in your terminal

  cv                 the shell, all of it (signs this terminal in first)
  cv <command> …     one command, then back here: cv ls, cv stats wemby, cv dime \"who sits?\"
  cv login           sign this terminal in: approve its code on Court Vision
  cv logout          sign it out
  cv whoami          the account it is signed in to
  cv help            the commands
";

pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match start(&args) {
        Ok(code) => ExitCode::from(code),
        Err(why) => {
            eprintln!("cv: {}", sign_in::printable(&why));
            ExitCode::FAILURE
        }
    }
}

fn start(args: &[String]) -> Result<u8, String> {
    let (name, args) = command(args);
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("cv {}", env!("CARGO_PKG_VERSION"));
            return Ok(0);
        }
        Some("--help" | "-h") => {
            print!("{USAGE}");
            return Ok(0);
        }
        Some(flag) if flag.starts_with('-') => {
            eprint!("cv: no flag {}\n\n{USAGE}", sign_in::printable(flag));
            return Ok(2);
        }
        None if !screen::interactive() => {
            eprint!("{USAGE}");
            return Ok(2);
        }
        _ => {}
    }
    let store = Store::from_env()?;
    let mut account = None;
    let api = {
        let api = Api::from_env()?;
        account.clone_from(&store.account(api.base()));
        move |a: &Option<Account>| api.clone().with_token(a.as_ref().map(|a| a.token.clone()))
    };
    match name.as_deref() {
        Some("login") => {
            sign_in::login(&api(&account), &store)?;
            return Ok(0);
        }
        Some("logout") => {
            sign_in::logout(&api(&account), &store)?;
            return Ok(0);
        }
        Some(name) => {
            let end = run::line(
                &api(&account),
                &store,
                account.as_ref(),
                &joined(args),
                needs(name, args),
            )?;
            return Ok(end.code);
        }
        None => {}
    }
    // The shell, again after each `login` typed in it.
    let mut sign_in_first = account.is_none();
    loop {
        if sign_in_first {
            account = Some(sign_in::login(&api(&account), &store)?);
        }
        let end = run::shell(&api(&account), &store, account.as_ref())?;
        match end.then.as_deref() {
            Some("login") => sign_in_first = true,
            Some("logout") => {
                sign_in::logout(&api(&account), &store)?;
                return Ok(0);
            }
            _ => return Ok(end.code),
        }
    }
}

/// The command, named as the shell reads it (`LS` is `ls`, and `cv ls` is `ls` too), with its words.
fn command(args: &[String]) -> (Option<String>, &[String]) {
    let mut args = args;
    while args.first().is_some_and(|a| fold(a) == "cv") {
        args = &args[1..];
    }
    (args.first().map(|a| fold(a)), args)
}

/// The words your own shell split, as one line of cv's: a word with a space in it (a name, a
/// question, quoted there) is quoted again.
fn joined(args: &[String]) -> String {
    let quoted = args.iter().map(|a| {
        let a = a.replace(['\r', '\n'], " ");
        if !a.is_empty() && !a.contains(char::is_whitespace) && !a.starts_with(['"', '\'']) {
            a
        } else if a.contains('"') {
            format!("'{a}'")
        } else {
            format!("\"{a}\"")
        }
    });
    quoted.collect::<Vec<_>>().join(" ")
}

/// What a line needs of your terminal: only one that asks, or draws a whole screen, takes its keys
/// (what you type while the others run is for your own shell).
fn needs(name: &str, args: &[String]) -> Needs {
    let has = |flags: &[&str]| args.iter().any(|a| flags.contains(&a.as_str()));
    match name {
        "help" | "macros" | "history" | "whoami" => Needs::Nothing,
        "view" => Needs::Keys,
        "swap" | "start" | "bench" | "ir" | "auto" | "add" | "drop" | "cancel"
            if !has(&["-y", "--yes", "--dry"]) =>
        {
            Needs::Keys
        }
        // It stays up until ⌃C, which leaves the whole matchup printed.
        "matchup" if has(&["-w", "--watch"]) => Needs::Keys,
        _ => Needs::Teams,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::paths::{tokenize, unquote};

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn your_shells_words_stay_whole() {
        for args in [
            &["add", "Jalen Duren", "drop", "De'Aaron Fox"][..],
            &["dime", "who sits, \"The Alien\" or Sabonis?"],
            &["stats", "wemby"],
            &["cd", ""],
        ] {
            assert_eq!(tokenize(&joined(&words(args))), words(args));
        }
        // A question is read as it was typed, not by its words.
        let line = joined(&words(&["dime", "what's  up?"]));
        assert_eq!(unquote(line.strip_prefix("dime").unwrap()), "what's  up?");
    }

    #[test]
    fn a_line_takes_the_keys_only_to_ask() {
        let of = |args: &[&str]| {
            let args = words(args);
            let (name, args) = command(&args);
            needs(&name.unwrap(), args)
        };
        assert_eq!(of(&["ls"]), Needs::Teams);
        assert_eq!(of(&["add", "wemby"]), Needs::Keys);
        assert_eq!(of(&["add", "wemby", "-y"]), Needs::Teams);
        assert_eq!(of(&["drop", "wemby", "--dry"]), Needs::Teams);
        for write in ["auto", "ir", "cancel"] {
            assert_eq!(of(&[write, "wemby"]), Needs::Keys);
            assert_eq!(of(&[write, "wemby", "-y"]), Needs::Teams);
        }
        assert_eq!(of(&["view", "wemby"]), Needs::Keys);
        assert_eq!(of(&["view", "game", "spurs"]), Needs::Keys);
        assert_eq!(of(&["matchup"]), Needs::Teams);
        assert_eq!(of(&["matchup", "--watch"]), Needs::Keys);
        assert_eq!(of(&["matchup", "tue", "-w"]), Needs::Keys);
        // However it is written, as the shell runs it.
        assert_eq!(of(&["VIEW", "wemby"]), Needs::Keys);
        assert_eq!(of(&["cv", "Bench", "wemby"]), Needs::Keys);
        assert_eq!(of(&["help"]), Needs::Nothing);
    }
}
