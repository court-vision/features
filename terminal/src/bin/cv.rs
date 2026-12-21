//! `cv`: Court Vision's terminal views in your own terminal. The same views the web app's terminal
//! pane draws from Wasm, built natively and drawn through crossterm.
//!
//! ```text
//! cargo run --release --features cli -- stats wembanyama
//! cargo run --release --features cli -- stats 1641705      # an NBA player id
//! CV_API=http://localhost:8000 cargo run --features cli -- stats wembanyama
//! ```
//!
//! It reads only the public API (no sign-in), so it shows what Scout shows signed out.

use std::process::ExitCode;
use std::time::Duration;

use cv_terminal::{Flow, Key, PlayerStats, StatsView, ViewInput};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use serde::Deserialize;

const USAGE: &str = "usage: cv stats <player name or NBA id>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, rest) = match args.split_first() {
        Some((c, r)) => (c.as_str(), r.join(" ")),
        None => ("", String::new()),
    };
    if cmd != "stats" || rest.trim().is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let input = match read(rest.trim()) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("cv: {}", printable(&e.to_string()));
            return ExitCode::FAILURE;
        }
    };
    let mut view = StatsView::new(input);
    view.credit = "cv · ratatui".into();
    match run(&mut view) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cv: {}", printable(&e.to_string()));
            ExitCode::FAILURE
        }
    }
}

/// Draws until q, Esc or ⌃C.
fn run(view: &mut StatsView) -> std::io::Result<()> {
    let mut term = ratatui::init();
    let out = (|| loop {
        term.draw(|f| view.draw(f))?;
        let Event::Key(k) = event::read()? else {
            continue;
        };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            return Ok(());
        }
        let key = match k.code {
            KeyCode::Left => Key::Left,
            KeyCode::Right => Key::Right,
            KeyCode::Up => Key::Up,
            KeyCode::Down => Key::Down,
            KeyCode::Tab => Key::Tab,
            KeyCode::BackTab => Key::BackTab,
            KeyCode::Home => Key::Home,
            KeyCode::End => Key::End,
            KeyCode::Esc => Key::Esc,
            KeyCode::Char(c) => Key::Char(c),
            _ => continue,
        };
        if view.key(key) == Flow::Quit {
            return Ok(());
        }
    })();
    ratatui::restore();
    out
}

#[derive(Deserialize)]
struct Answer<T> {
    data: Option<T>,
    message: Option<String>,
}

#[derive(Deserialize)]
struct Search {
    players: Vec<Found>,
}

#[derive(Deserialize)]
struct Found {
    id: i64,
    name: String,
    position: Option<String>,
}

fn api() -> String {
    std::env::var("CV_API").unwrap_or_else(|_| "https://api.courtvision.dev".into())
}

/// An answer that stalls (a connection that opens and then says nothing) ends as an error.
const API_TIMEOUT: Duration = Duration::from_secs(20);

fn get<T: for<'de> Deserialize<'de>>(path: &str, query: &[(&str, &str)]) -> Result<T, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(API_TIMEOUT))
        .build()
        .into();
    let mut req = agent.get(format!("{}{path}", api()));
    for (k, v) in query {
        req = req.query(*k, *v);
    }
    let answer: Answer<T> = req
        .call()
        .map_err(|e| e.to_string())?
        .into_body()
        .read_json()
        .map_err(|e| e.to_string())?;
    answer
        .data
        .ok_or_else(|| answer.message.unwrap_or_else(|| "no answer".into()))
}

/// Text from the API, safe to print: control characters (an escape sequence in an error message
/// from a `CV_API` you pointed it at) are shown escaped instead of reaching your terminal.
fn printable(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// The player a name (or NBA id) names, and his season.
fn read(who: &str) -> Result<ViewInput, String> {
    let (id, pos) = match who.parse::<i64>() {
        Ok(id) => (id, None),
        Err(_) => {
            let found: Search = get("/v1/players/search", &[("q", who), ("limit", "10")])?;
            let fold = |s: &str| s.to_lowercase();
            let one = found
                .players
                .iter()
                .find(|p| fold(&p.name) == fold(who))
                .or(found.players.first())
                .ok_or_else(|| format!("no player named {who}"))?;
            (one.id, one.position.clone())
        }
    };
    let stats: PlayerStats = get("/v1/players/stats", &[("player_id", &id.to_string())])?;
    Ok(ViewInput { stats, pos })
}
