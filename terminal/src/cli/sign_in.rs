//! `cv login`, `cv logout`, `cv whoami`. Signing in never asks for a password or a key: cv shows a
//! code, you approve it on Court Vision where you are signed in already, and this terminal gets a
//! token of its own, which the Account desk can sign out (James, 2026-12-22).

use std::io::IsTerminal;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::api::{Api, Ask, Refusal};
use super::browser;
use super::store::{Account, Store};
use crate::generated::api::{
    CvLoginClaim, CvLoginClaimReq, CvLoginStartReq, CvLoginStarted, CvMe, CLAIM_LOGIN, LOG_OUT,
    START_LOGIN, WHOAMI,
};

/// Signs this terminal in: shows the code, opens the page that approves it, and waits for the word.
/// The sign-in it had, if any, is signed out once the new one is kept.
pub fn login(api: &Api, store: &Store) -> Result<Account, String> {
    let name = Some(computer());
    let ask = Ask::to(START_LOGIN, &[]).with(CvLoginStartReq { name });
    let started: CvLoginStarted = read(api.ask(&ask)).map_err(|r| r.message)?;
    let opened = browser::open(&started.url);
    say(&format!("  {} {}\n", dim("your code"), bold(&started.code)));
    say(if opened {
        "  Court Vision opened in your browser. Check it shows this code, and approve it:"
    } else {
        "  Open this page, check it shows this code, and approve it:"
    });
    say(&format!("  {}\n", cyan(&started.url)));
    note("waiting for you to approve it · ⌃C stops");
    let token = claim(api, &started);
    clear_note();
    let token = token?;

    let signed = api.clone().with_token(Some(token.clone()));
    let account = match keep(&signed, store, token) {
        Ok(account) => account,
        Err(why) => {
            // A token nobody can use again shouldn't stay good.
            let _ = end(&signed);
            return Err(why);
        }
    };
    let before = api.signed_in().then(|| end(api));
    say(&format!(
        "  {} as {} {}",
        green("✓ signed in"),
        printable(&account.email),
        dim(&format!(
            "· this terminal is \"{}\" on the Account desk",
            account.name
        )),
    ));
    if let Some(Err(r)) = before {
        // cv has the new token alone now, so only the Account desk can end the old one.
        say(&format!(
            "  the sign-in it had before may still be good ({}): sign it out on the Account desk",
            printable(&r.message)
        ));
    }
    Ok(account)
}

/// Ends this terminal's token on Court Vision; one ended already (on the Account desk) is ended.
fn end(api: &Api) -> Result<(), Refusal> {
    match api.ask(&Ask::to(LOG_OUT, &[])) {
        Ok(_) => Ok(()),
        Err(r) if r.signed_out() || r.status == 404 && !r.no_route() => Ok(()),
        Err(r) => Err(r),
    }
}

/// Asks whose the new token is, and keeps it.
fn keep(signed: &Api, store: &Store, token: String) -> Result<Account, String> {
    let me: CvMe = read(signed.ask(&Ask::to(WHOAMI, &[])))
        .map_err(|r| format!("the sign-in couldn't be finished: {}", r.message))?;
    // A field that isn't there reads as empty, and this one says whose sign-in and whose chats it is.
    if me.email.is_empty() {
        return Err("the sign-in couldn't be finished: the answer names no account".into());
    }
    let account = Account {
        token,
        email: me.email,
        name: me.name,
    };
    store
        .sign_in(signed.base(), account.clone())
        .map_err(|e| format!("the sign-in couldn't be kept: {e}"))?;
    Ok(account)
}

/// Asks how the login stands until it is answered. The person approving it is the event, and it
/// can't reach a terminal, so the terminal asks, only while they are signing in.
fn claim(api: &Api, started: &CvLoginStarted) -> Result<String, String> {
    let ask = Ask::to(CLAIM_LOGIN, &[]).with(CvLoginClaimReq {
        device_code: started.device_code.clone(),
    });
    let end = Instant::now() + Duration::from_secs(started.expires_in_seconds.max(0) as u64);
    let every = Duration::from_secs(started.poll_seconds.clamp(1, 30) as u64);
    loop {
        std::thread::sleep(every);
        match read::<CvLoginClaim>(api.ask(&ask)) {
            Ok(c) => match (c.state.as_str(), c.token) {
                ("approved", Some(token)) => return Ok(token),
                ("denied", _) => return Err("you turned this sign-in away".into()),
                ("pending", _) => {}
                _ => return Err(EXPIRED.into()),
            },
            // The network blinked, or the server did: the login is still there to ask about.
            Err(r) if matches!(r.status, 0 | 429 | 500..) => {}
            Err(r) => return Err(r.message),
        }
        if Instant::now() >= end {
            return Err(EXPIRED.into());
        }
    }
}

const EXPIRED: &str = "the code expired: cv login shows a new one";

/// Signs this terminal out, on Court Vision first: a token forgotten only here would stay good.
pub fn logout(api: &Api, store: &Store) -> Result<(), String> {
    let Some(token) = api.token() else {
        say("  not signed in");
        return Ok(());
    };
    end(api).map_err(|r| {
        format!(
            "still signed in, {}: try again, or sign this terminal out on the Account desk",
            r.message
        )
    })?;
    store.sign_out(api.base(), token).map_err(|e| {
        format!("signed out on Court Vision, but the token is still in the file: {e}")
    })?;
    say("  signed out");
    Ok(())
}

fn read<T: serde::de::DeserializeOwned>(
    answered: Result<(Value, String), Refusal>,
) -> Result<T, Refusal> {
    let (data, _) = answered?;
    serde_json::from_value(data).map_err(|e| Refusal {
        message: format!("the answer didn't read: {e}"),
        ..Refusal::default()
    })
}

/// What this computer calls itself: "macbook (macOS)". The approve page shows it, and the Account
/// desk lists the terminal by it.
fn computer() -> String {
    let host = gethostname::gethostname().to_string_lossy().into_owned();
    let host = host.split('.').next().unwrap_or("").trim();
    let host = if host.is_empty() { "a computer" } else { host };
    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        os => os,
    };
    format!("{host} ({os})")
}

// ---- What it prints ----

fn say(line: &str) {
    println!("{line}");
}

/// A line that goes once what it waits for comes; a pipe gets it as any other line.
fn note(text: &str) {
    use std::io::Write;
    if std::io::stdout().is_terminal() {
        print!("  {}", dim(text));
        let _ = std::io::stdout().flush();
    } else {
        println!("  {text}");
    }
}

fn clear_note() {
    if std::io::stdout().is_terminal() {
        print!("\r\x1b[K");
    }
}

fn styled(code: &str, s: &str) -> String {
    let s = printable(s);
    let colors = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    if colors {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s
    }
}

fn dim(s: &str) -> String {
    styled("90", s)
}
fn bold(s: &str) -> String {
    styled("1", s)
}
fn cyan(s: &str) -> String {
    styled("36", s)
}
fn green(s: &str) -> String {
    styled("32", s)
}

/// Text from the API, safe to print: an escape sequence in it shows, and does nothing.
pub fn printable(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            c if c.is_control() => c.escape_default().to_string(),
            c => c.to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_has_a_name() {
        let name = computer();
        assert!(name.ends_with(')') && !name.starts_with(" ("), "{name}");
    }

    #[test]
    fn an_answer_cant_drive_the_terminal() {
        assert_eq!(printable("a\x1b[2Jb"), "a\\u{1b}[2Jb");
    }
}
