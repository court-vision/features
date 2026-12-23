//! The shell's commands as data, for the CLI docs on the Developer desk: what `help` prints, with
//! what Tab knows of each (its words and flags), the files of each folder, the macros, the places and
//! the nicknames.
//! `examples/reference.rs` prints it and `build-web.sh` puts it in the web app beside the Wasm
//! module, so the docs name the commands that build has: the app's tests fail when one has no page.

use serde_json::{json, Value};

use super::paths::{fold, ArgKind, CALLED, DESK_DIRS, MACROS, WRITE_FLAGS};
use super::{cmds, files, pipe, plays, unix};

/// Everything the docs take from the shell.
pub fn reference() -> Value {
    let own = cmds::TABLE.iter().zip(cmds::USAGE);
    let own = own.map(|((name, kind, about), usage)| command("own", name, *kind, usage, about));
    let unix = unix::NAMES.iter();
    let unix = unix.map(|(name, kind, usage, about)| command("unix", name, *kind, usage, about));
    let sign_in = cmds::SIGN_IN.iter();
    let sign_in = sign_in.map(|(name, about)| command("cli", name, ArgKind::None, "", about));
    let pairs = |all: &[(&str, &str)]| {
        let all = all.iter().map(|(word, about)| json!([word, about]));
        all.collect::<Vec<_>>()
    };
    json!({
        "commands": own.chain(unix).chain(sign_in).collect::<Vec<_>>(),
        "filters": pipe::FILTERS
            .iter()
            .map(|(name, _, usage, about)| json!({ "name": name, "usage": usage.trim(), "about": about }))
            .collect::<Vec<_>>(),
        "macros": MACROS
            .iter()
            .map(|m| json!({ "name": m.name, "counted": m.counted, "about": m.about, "example": m.example }))
            .collect::<Vec<_>>(),
        "groups": cmds::GROUPS,
        "files": json!({
            "top": files(files::TOP),
            "team": files(files::TEAM),
            "day": files(files::DAY),
        }),
        "places": DESK_DIRS
            .iter()
            .map(|d| json!({ "name": d.name, "href": d.href, "about": d.note }))
            .collect::<Vec<_>>(),
        "called": pairs(&CALLED),
        "plays": plays::Kind::ALL
            .iter()
            .map(|k| json!({ "words": k.words(), "about": k.about() }))
            .collect::<Vec<_>>(),
    })
}

/// A folder's files, as `ls` lists them there.
fn files(all: &[files::File]) -> Vec<Value> {
    let all = all.iter();
    all.map(|f| json!({ "name": f.name, "line": f.line, "about": f.about }))
        .collect()
}

fn command(home: &str, name: &str, kind: ArgKind, usage: &str, about: &str) -> Value {
    // What it stands for, where all it is is another name: `rm` is `drop`, `chmod` is `protect` or
    // `unprotect` by its mode, `git status` is `today`.
    let tried = [None, Some("-w"), Some("+w"), Some("status")];
    let tried = tried.map(|word| {
        let words = [Some(name), word].into_iter().flatten();
        words.map(String::from).collect::<Vec<_>>()
    });
    let mut stands: Vec<String> = vec![];
    for own in tried.iter().filter_map(|words| unix::meant(words)) {
        if !stands.contains(&own[0]) {
            stands.push(own[0].clone());
        }
    }
    let writes = tried.iter().any(|words| unix::sends(words).is_some());
    let (days, words, flags): (bool, &[_], &[_]) = match kind {
        ArgKind::Words { days, words, flags } => (days, words, flags),
        ArgKind::Plays => (false, &[], &plays::FLAGS),
        _ => (false, &[], &[]),
    };
    let flags = match writes {
        true => &WRITE_FLAGS[..],
        false => flags,
    };
    json!({
        "name": fold(name),
        "home": home,
        "usage": usage.trim(),
        "about": about,
        "stands": stands,
        "writes": writes,
        "days": days,
        "words": words,
        "flags": flags,
    })
}
