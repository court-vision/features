//! The `cv` program itself, against a stand-in for the API: it signs in, runs a line, and signs
//! out. Its output is a pipe here, so every line is what a script would read. The shell on a
//! screen is tested in `src/shell/tests.rs`.
#![cfg(feature = "cli")]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

const TOKEN: &str = "cvt_a-token-only-this-terminal-has";

/// One request, as it came.
#[derive(Clone, Debug)]
struct Asked {
    line: String,
    token: Option<String>,
    body: Value,
}

type Answers = Arc<dyn Fn(&Asked) -> (u16, String) + Send + Sync>;

/// The API, on a port of its own, and a home folder for `cv` to keep things in.
struct Cv {
    base: String,
    home: PathBuf,
    asked: Arc<Mutex<Vec<Asked>>>,
}

fn ok(data: Value) -> (u16, String) {
    let body = json!({ "status": "success", "message": "ok", "data": data });
    (200, body.to_string())
}

fn no(status: u16, code: &str, message: &str) -> (u16, String) {
    let body = json!({ "status": "error", "message": message, "error_code": code });
    (status, body.to_string())
}

impl Cv {
    fn new(name: &str, answers: impl Fn(&Asked) -> (u16, String) + Send + Sync + 'static) -> Cv {
        let home = std::env::temp_dir().join(format!("cv-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(vec![]));
        let (log, answers): (_, Answers) = (asked.clone(), Arc::new(answers));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (log, answers) = (log.clone(), answers.clone());
                std::thread::spawn(move || serve(stream, &log, &answers));
            }
        });
        Cv { base, home, asked }
    }

    /// `cv`, signed in as `cv login` leaves it, in a team's folder.
    fn signed_in(self) -> Cv {
        let dir = self.home.join(".config/cv");
        std::fs::create_dir_all(&dir).unwrap();
        let account = json!({ "token": TOKEN, "email": "james@example.com", "name": "laptop" });
        let auth = HashMap::from([(self.base.clone(), account)]);
        std::fs::write(dir.join("auth.json"), json!(auth).to_string()).unwrap();
        let state = json!({ "history": [], "cwd": ["finest"], "dimeLast": {} });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        self
    }

    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let out: Output = Command::new(env!("CARGO_BIN_EXE_cv"))
            .args(args)
            .env_clear()
            .env("HOME", &self.home)
            .env("CV_API", &self.base)
            .env("TZ", "America/Los_Angeles")
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (
            out.status.code().unwrap_or(-1),
            text(out.stdout),
            text(out.stderr),
        )
    }

    fn asked(&self, path: &str) -> Vec<Asked> {
        let all = self.asked.lock().unwrap();
        let hits = all.iter().filter(|a| a.line.contains(path));
        hits.cloned().collect()
    }
}

/// Reads one request and answers it. The connection closes, so every ask is a new one.
fn serve(mut stream: TcpStream, log: &Mutex<Vec<Asked>>, answers: &Answers) {
    let mut from = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if from.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let (mut token, mut length) = (None, 0);
    loop {
        let mut head = String::new();
        from.read_line(&mut head).unwrap();
        let Some((name, value)) = head.trim().split_once(": ") else {
            break;
        };
        match name.to_lowercase().as_str() {
            "authorization" => token = Some(value.trim_start_matches("Bearer ").to_string()),
            "content-length" => length = value.parse().unwrap(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body).unwrap();
    let asked = Asked {
        line: line.trim().trim_end_matches(" HTTP/1.1").to_string(),
        token,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    };
    log.lock().unwrap().push(asked.clone());
    let (status, body) = answers(&asked);
    let kind = if body.starts_with("event:") {
        "text/event-stream"
    } else {
        "application/json"
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
}

fn teams() -> (u16, String) {
    ok(json!([{
        "team_id": 21,
        "league_info": { "team_name": "Finest", "provider": "espn" },
        "league": { "settings_synced": true, "scoring_type": "categories" }
    }]))
}

fn week() -> (u16, String) {
    ok(json!({
        "teamId": 21, "label": "Finest · week 10", "period": 10,
        "you": { "name": "Finest", "now": 412.5 }, "opp": { "name": "Ogres", "now": 398.0 },
        "projected": { "you": 1034.5, "opp": 990.3 },
        "days": [{
            "key": "tue", "label": "Tue 12/22", "index": 0, "today": true, "date": "2026-12-22",
            "kind": "today", "starts": 1, "you": { "actual": 41.5 }, "opp": {}, "lineup": []
        }],
        "players": [{ "name": "Victor Wembanyama", "nbaId": 1641705, "espnId": 5104157, "where": "roster" }],
        "marketReady": false, "tonight": []
    }))
}

#[test]
fn signs_in_with_a_code_you_approve_and_out_again() {
    let polls = Arc::new(Mutex::new(0));
    let cv = Cv::new("login", move |a| {
        let mine = a.token.as_deref() == Some(TOKEN);
        match a.line.as_str() {
            "POST /v1/cv/login" => ok(json!({
                "device_code": "a-long-secret", "code": "WDJB-MJHT",
                "url": "https://cv.test/cv?code=WDJB-MJHT", "expires_in_seconds": 600, "poll_seconds": 1
            })),
            "POST /v1/cv/login/token" => {
                assert_eq!(a.body, json!({ "device_code": "a-long-secret" }));
                let mut polls = polls.lock().unwrap();
                *polls += 1;
                // Asked, then a server that blinks, then approved.
                match *polls {
                    1 => ok(json!({ "state": "pending", "token": null })),
                    2 => no(502, "", "bad gateway"),
                    _ => ok(json!({ "state": "approved", "token": TOKEN })),
                }
            }
            "GET /v1/internal/cv/me" if mine => {
                ok(json!({ "email": "james@example.com\u{1b}[2J", "name": "laptop (Linux)" }))
            }
            "DELETE /v1/internal/cv/me" if mine => ok(Value::Null),
            "GET /v1/internal/teams/" if mine => teams(),
            "GET /v1/internal/teams/overview" if mine => ok(json!({ "teams": [] })),
            _ => no(401, "CV_TOKEN_INVALID", "signed out"),
        }
    });
    let (code, out, _) = cv.run(&["whoami"]);
    assert_eq!(code, 1);
    assert!(out.contains("signed out: cv login signs it in"), "{out}");

    let (code, out, err) = cv.run(&["login"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("your code WDJB-MJHT"), "{out}");
    assert!(out.contains("https://cv.test/cv?code=WDJB-MJHT"), "{out}");
    assert!(out.contains("✓ signed in as james@example.com"), "{out}");
    assert!(!out.contains('\x1b'), "an email drives nothing: {out:?}");
    assert!(
        !out.contains("cvt_") && !out.contains("a-long-secret"),
        "a secret was printed: {out}"
    );
    let name = &cv.asked("POST /v1/cv/login")[0].body["name"];
    assert!(name.as_str().unwrap().ends_with(')'), "{name}");

    let (code, out, _) = cv.run(&["whoami"]);
    assert_eq!((code, out.contains("james@example.com")), (0, true));
    let (code, out, _) = cv.run(&["ls"]);
    assert_eq!(code, 0);
    assert!(out.contains("finest/"), "{out}");
    assert!(!out.contains('\x1b'), "a pipe takes text alone: {out:?}");

    let (code, out, _) = cv.run(&["logout"]);
    assert_eq!((code, out.trim()), (0, "signed out"));
    assert_eq!(cv.asked("DELETE /v1/internal/cv/me").len(), 1);
    let (code, _, _) = cv.run(&["whoami"]);
    assert_eq!(code, 1);
}

#[test]
fn a_login_turned_away_signs_nothing_in() {
    let cv = Cv::new("denied", |a| match a.line.as_str() {
        "POST /v1/cv/login" => ok(json!({
            "device_code": "d", "code": "WDJB-MJHT", "url": "https://cv.test/cv",
            "expires_in_seconds": 600, "poll_seconds": 1
        })),
        _ => ok(json!({ "state": "denied", "token": null })),
    });
    let (code, _, err) = cv.run(&["login"]);
    assert_eq!(code, 1);
    assert!(err.contains("you turned this sign-in away"), "{err}");
    assert!(!cv.home.join(".config/cv/auth.json").exists());
}

#[test]
fn a_login_that_cant_be_finished_leaves_no_token_good() {
    for (name, whose, why) in [
        ("broken", None, "something broke"),
        (
            "nameless",
            Some(json!({ "name": "laptop" })),
            "names no account",
        ),
    ] {
        let cv = Cv::new(name, move |a| match (a.line.as_str(), &whose) {
            ("POST /v1/cv/login", _) => ok(json!({
                "device_code": "d", "code": "WDJB-MJHT", "url": "https://cv.test/cv",
                "expires_in_seconds": 600, "poll_seconds": 1
            })),
            ("POST /v1/cv/login/token", _) => ok(json!({ "state": "approved", "token": TOKEN })),
            ("DELETE /v1/internal/cv/me", _) => ok(Value::Null),
            ("GET /v1/internal/cv/me", Some(me)) => ok(me.clone()),
            _ => no(500, "INTERNAL_ERROR", "something broke"),
        });
        let (code, _, err) = cv.run(&["login"]);
        assert_eq!(code, 1);
        assert!(err.contains(why), "{err}");
        let ended = cv.asked("DELETE /v1/internal/cv/me");
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].token.as_deref(), Some(TOKEN));
        assert!(!cv.home.join(".config/cv/auth.json").exists());
    }
}

#[test]
fn a_logout_that_never_reached_court_vision_says_so() {
    let cv = Cv::new("logout", |_| no(503, "", "try later")).signed_in();
    let (code, _, err) = cv.run(&["logout"]);
    assert_eq!(code, 1);
    assert!(err.contains("still signed in"), "{err}");
    let auth = std::fs::read_to_string(cv.home.join(".config/cv/auth.json")).unwrap();
    assert!(auth.contains(TOKEN), "the token stays, to be tried again");
}

#[test]
fn runs_one_line_where_the_prompt_was_left() {
    let cv = Cv::new("line", |a| {
        let path = a.line.split('?').next().unwrap();
        match path {
            "GET /v1/internal/teams/" => teams(),
            "GET /v1/internal/terminal/21/week" => week(),
            "POST /v1/internal/terminal/21/plans" => ok(json!({ "plan": {
                "id": 77, "kind": "lineup", "team": "Finest", "day": "Tue 12/22", "moves": []
            } })),
            "POST /v1/internal/terminal/21/plans/77/send" => {
                ok(json!({ "ok": true, "message": "Wemby sits", "ms": 400 }))
            }
            "DELETE /v1/internal/terminal/21/plans/77" => ok(Value::Null),
            "GET /v1/players/stats" => no(404, "PLAYER_NOT_FOUND", "no such player"),
            _ => no(404, "HTTP_404", "Not Found"),
        }
    })
    .signed_in();
    let (code, out, err) = cv.run(&["ls"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Finest 412.5 v Ogres 398.0"), "{out}");
    let week = &cv.asked("/terminal/21/week")[0];
    assert!(
        week.line.ends_with("tz=America%2FLos_Angeles"),
        "{}",
        week.line
    );
    assert_eq!(week.token.as_deref(), Some(TOKEN));

    // A write in a pipe asks nobody, so it sends nothing unless it was told to.
    let (code, out, _) = cv.run(&["bench", "wembanyama"]);
    assert_eq!(code, 1);
    assert!(out.contains("not sent"), "{out}");
    assert!(cv.asked("/send").is_empty());
    let (code, out, _) = cv.run(&["bench", "Victor Wembanyama", "-y"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("✓ sent · Wemby sits"), "{out}");
    assert_eq!(cv.asked("/send").len(), 1);

    // What anyone can read is asked without the token.
    let (_, out, _) = cv.run(&["stats", "wembanyama"]);
    assert!(out.contains("no stats stored"), "{out}");
    assert_eq!(cv.asked("/v1/players/stats")[0].token, None);

    // The server doesn't know this one yet.
    let (code, out, _) = cv.run(&["ls", "@out"]);
    assert_eq!(code, 1);
    assert!(out.contains("can't do that for cv yet"), "{out}");
    assert_eq!(cv.run(&["frobnicate"]).0, 127);
    assert_eq!(cv.run(&["--frobnicate"]).0, 2);
}

#[test]
fn dime_answers_as_it_streams() {
    let cv = Cv::new("dime", |a| match a.line.split('?').next().unwrap() {
        "GET /v1/internal/teams/" => teams(),
        "GET /v1/internal/terminal/21/week" => week(),
        "POST /v1/internal/ai/conversations" => ok(json!({ "id": 501 })),
        "POST /v1/internal/ai/conversations/501/turns" => {
            let asks = a.body["message"].as_str().unwrap_or("");
            let text = "event: text\ndata: {\"delta\": \"Sit nobody.\"}\n\n: keepalive\n\n";
            let done = "event: done\ndata: {\"turn_id\": 1, \"outcome\": \"ok\"}\n\n";
            let cut = asks.starts_with("cut");
            (200, format!("{text}{}", if cut { "" } else { done }))
        }
        _ => no(404, "HTTP_404", "Not Found"),
    })
    .signed_in();
    let (code, out, err) = cv.run(&["dime", "who sits tonight?"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("Sit nobody."), "{out}");
    let turn = &cv.asked("/turns")[0];
    assert_eq!(turn.body["message"], "who sits tonight?");
    let place = turn.body["place"].as_str().unwrap();
    assert!(place.contains(" /finest"), "{place}");
    // -c follows the chat the last one opened, from another run.
    let (code, _, _) = cv.run(&["dime", "-c", "cut me off"]);
    assert_eq!(code, 1, "an answer cut short isn't one");
    assert_eq!(cv.asked("POST /v1/internal/ai/conversations/501").len(), 2);
}

#[test]
fn a_token_is_never_sent_in_the_clear() {
    let cv = Cv::new("clear", |_| ok(Value::Null));
    let out = Command::new(env!("CARGO_BIN_EXE_cv"))
        .args(["ls"])
        .env_clear()
        .env("HOME", &cv.home)
        .env("CV_API", "http://api.example.com")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8(out.stderr).unwrap().contains("https"));
}
