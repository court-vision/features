//! Court Vision's API, asked over HTTP: an answer in its envelope (`{status, message, data}`), an
//! error in ours, and what is streamed (Dime's answer, the live wire's plays) as server-sent events.

use std::fmt::Display;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use ureq::http::{Request, Response, Uri};
use ureq::{Agent, Body};

use crate::shell::Failure;

/// Where the API answers, unless `CV_API` names another.
const API: &str = "https://api.courtvision.dev";
/// The app itself, for the pages `nav` and `open` open.
const APP: &str = "https://www.courtvision.dev";
/// The live wire, which pushes the plays of tonight's games (gofer's `live-wire`).
const WIRE: &str = "https://live-wire-production.up.railway.app";

/// An answer that stalls ends as an error. A team's week reads ESPN first, a send writes to it.
const ANSWER: Duration = Duration::from_secs(60);
const CONNECT: Duration = Duration::from_secs(15);
/// A stream says something at least every 20 seconds (a keepalive), so a minute of nothing is a
/// dropped connection.
const QUIET: Duration = Duration::from_secs(60);

/// Why the API didn't answer with what was asked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Refusal {
    /// The HTTP status; 0 when no answer came.
    pub status: u16,
    /// Our error code (`CV_TOKEN_INVALID`), or "" when the answer had none.
    pub code: String,
    pub message: String,
}

impl Refusal {
    /// No route has this path (a route of ours that finds nothing says so with a code of its own).
    pub fn no_route(&self) -> bool {
        matches!(self.status, 404 | 405) && (self.code.is_empty() || self.code.starts_with("HTTP_"))
    }

    /// The token was revoked, or timed out.
    pub fn signed_out(&self) -> bool {
        self.status == 401
    }
}

impl From<Refusal> for Failure {
    fn from(r: Refusal) -> Failure {
        Failure {
            code: r.code,
            message: r.message,
            cut: false,
        }
    }
}

/// A route as the contract gives it: its method, and its path with the places it keeps open.
pub type Route = (&'static str, &'static str);

/// One request: its path under the API, what it asks, and whether it says who is asking.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ask {
    pub method: &'static str,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
    /// Sends this terminal's token.
    pub signed: bool,
}

impl Ask {
    /// One of the API's routes (`generated::api`), with `fill` in the places its path keeps open,
    /// in their order. A route of the account's says who is asking.
    pub fn to(route: Route, fill: &[&dyn Display]) -> Ask {
        let (method, path) = route;
        let mut fill = fill.iter();
        let filled: Vec<String> = path
            .split('/')
            .map(|part| match part.starts_with('{') {
                true => encoded(&fill.next().map_or_else(String::new, |v| v.to_string())),
                false => part.to_string(),
            })
            .collect();
        debug_assert!(fill.next().is_none(), "{path} has no place for the rest");
        Ask {
            method,
            path: filled.join("/"),
            signed: path.starts_with("/v1/internal/"),
            ..Ask::default()
        }
    }

    /// What it sends, by the contract's type for it.
    pub fn with(mut self, body: impl Serialize) -> Ask {
        self.body = Some(json!(body));
        self
    }

    /// The live wire's, which has no contract of its own for its address.
    pub fn get(path: impl Into<String>) -> Ask {
        Ask {
            method: "GET",
            path: path.into(),
            ..Ask::default()
        }
    }

    pub fn query(mut self, name: &str, value: impl ToString) -> Ask {
        self.query.push((name.into(), value.to_string()));
        self
    }

    /// The path and its query, as the request line has them.
    fn target(&self) -> String {
        let mut t = self.path.clone();
        for (i, (k, v)) in self.query.iter().enumerate() {
            t.push(if i == 0 { '?' } else { '&' });
            t.push_str(&format!("{}={}", encoded(k), encoded(v)));
        }
        t
    }
}

/// Percent-encodes all but the letters, digits and marks an address holds as they are.
pub fn encoded(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let c = char::from(b);
        if c.is_ascii_alphanumeric() || "-._~".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The API, and the token this terminal sends it. Clones share their connections.
#[derive(Clone)]
pub struct Api {
    base: String,
    token: Option<String>,
    agent: Agent,
    stream: Agent,
}

impl Api {
    /// The API `CV_API` names, or Court Vision's.
    pub fn from_env() -> Result<Api, String> {
        Api::new(&std::env::var("CV_API").unwrap_or_else(|_| API.into()))
    }

    /// An API by its address. A token is never sent in the clear, so only one on this computer may
    /// go without https.
    pub fn new(base: &str) -> Result<Api, String> {
        Api::at(base, "CV_API")
    }

    /// The live wire `CV_WIRE` names, or this API's. It knows no accounts, so it gets no token.
    pub fn wire(&self) -> Result<Api, String> {
        match std::env::var("CV_WIRE") {
            Ok(wire) if !wire.trim().is_empty() => Api::at(&wire, "CV_WIRE"),
            _ if loopback(&self.base) => Api::at("http://localhost:8083", "CV_WIRE"),
            _ => Api::at(WIRE, "CV_WIRE"),
        }
    }

    /// `named` is the variable that gives the address, for the words when it is no good.
    fn at(base: &str, named: &str) -> Result<Api, String> {
        let base = base.trim().trim_end_matches('/').to_string();
        let safe = base.starts_with("https://") || (base.starts_with("http://") && loopback(&base));
        if !safe {
            return Err(format!("{named} has to be an https address, not {base}"));
        }
        let config = || {
            Agent::config_builder()
                .http_status_as_error(false)
                .user_agent(concat!("cv/", env!("CARGO_PKG_VERSION")))
                .timeout_connect(Some(CONNECT))
        };
        Ok(Api {
            base,
            token: None,
            agent: config().timeout_global(Some(ANSWER)).build().into(),
            stream: config()
                .timeout_recv_response(Some(QUIET))
                .timeout_per_read(Some(QUIET))
                .build()
                .into(),
        })
    }

    pub fn with_token(mut self, token: Option<String>) -> Api {
        self.token = token;
        self
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub fn signed_in(&self) -> bool {
        self.token.is_some()
    }

    /// The API's address: what this terminal's token is kept under, so it goes nowhere else.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// The app this API belongs to, for the pages `nav` and `open` open.
    pub fn app(&self) -> String {
        match std::env::var("CV_APP") {
            Ok(app) if !app.trim().is_empty() => app.trim().trim_end_matches('/').to_string(),
            _ if loopback(&self.base) => "http://localhost:3000".into(),
            _ => APP.into(),
        }
    }

    fn request(&self, ask: &Ask, accept: &str) -> Result<Request<String>, Refusal> {
        let mut r = Request::builder()
            .method(ask.method)
            .uri(format!("{}{}", self.base, ask.target()))
            .header("Accept", accept);
        if ask.signed {
            let Some(token) = &self.token else {
                return Err(Refusal {
                    status: 401,
                    code: "SIGNED_OUT".into(),
                    message: "Not signed in".into(),
                });
            };
            r = r.header("Authorization", format!("Bearer {token}"));
        }
        if ask.body.is_some() {
            r = r.header("Content-Type", "application/json");
        }
        let body = ask.body.as_ref().map(Value::to_string).unwrap_or_default();
        r.body(body)
            .map_err(|e| refused(format!("the request couldn't be made: {e}")))
    }

    fn run(&self, agent: &Agent, ask: &Ask, accept: &str) -> Result<Response<Body>, Refusal> {
        let (parts, body) = self.request(ask, accept)?.into_parts();
        let sent = if body.is_empty() {
            agent.run(Request::from_parts(parts, ()))
        } else {
            agent.run(Request::from_parts(parts, body))
        };
        sent.map_err(|e| refused(why(&e, &self.base)))
    }

    /// Asks, and answers with the envelope's `data` and what it said.
    pub fn ask(&self, ask: &Ask) -> Result<(Value, String), Refusal> {
        let sent = match self.run(&self.agent, ask, "application/json") {
            // A connection kept from the last answer may have closed since. Only a read is asked twice.
            Err(e) if e.status == 0 && ask.method == "GET" => {
                self.run(&self.agent, ask, "application/json")
            }
            sent => sent,
        }?;
        let status = sent.status().as_u16();
        let text = sent
            .into_body()
            .read_to_string()
            .map_err(|e| refused(why(&e, &self.base)))?;
        envelope(status, &text)
    }

    /// Asks for a stream of server-sent events, handing each to `on` (false stops the reading, and
    /// so does `stop`, heard at the next line, a keepalive's too). `opened` runs once the answer
    /// began. Ends well only when stopped or after the stream's `done`; an error once it has begun
    /// is a cut stream: a turn of Dime's goes on without us, the live wire is asked again.
    pub fn stream(
        &self,
        ask: &Ask,
        stop: &AtomicBool,
        opened: impl FnOnce(),
        mut on: impl FnMut(Value) -> bool,
    ) -> Result<(), Failure> {
        let sent = self.run(&self.stream, ask, "text/event-stream")?;
        let status = sent.status().as_u16();
        if !(200..300).contains(&status) {
            let text = sent.into_body().read_to_string().unwrap_or_default();
            let refusal = match envelope(status, &text) {
                Err(r) => r,
                Ok(_) => refused("the answer isn't a stream".into()),
            };
            return Err(refusal.into());
        }
        opened();
        let cut = |message: String| Failure {
            code: "CUT".into(),
            message,
            cut: true,
        };
        let mut events = Events::default();
        for line in BufReader::new(sent.into_body().into_reader()).split(b'\n') {
            if stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let line = line.map_err(|e| cut(e.to_string()))?;
            let Some(event) = events.line(&String::from_utf8_lossy(&line)) else {
                continue;
            };
            let done = event["event"] == "done";
            if !on(event) || done {
                return Ok(());
            }
        }
        Err(cut("the answer's stream ended before it finished".into()))
    }
}

/// An address on this computer, in full: its host and a port, with no name or password before them
/// (`[::1]:x@elsewhere` asks elsewhere). Split as the request will split it.
fn loopback(base: &str) -> bool {
    let Ok(uri) = base.parse::<Uri>() else {
        return false;
    };
    let at = uri.authority().map_or("", |a| a.as_str());
    let port = |rest: &str| {
        let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
        rest.is_empty() || rest.strip_prefix(':').is_some_and(digits)
    };
    ["localhost", "127.0.0.1", "[::1]"]
        .iter()
        .any(|host| at.strip_prefix(host).is_some_and(port))
}

fn refused(message: String) -> Refusal {
    Refusal {
        message,
        ..Refusal::default()
    }
}

/// Why no answer came, in a person's words.
fn why(e: &ureq::Error, base: &str) -> String {
    let host = base.split_once("://").map_or(base, |(_, h)| h);
    match e {
        ureq::Error::Timeout(_) => "Court Vision didn't answer in time".into(),
        ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Io(_) => {
            format!("can't reach Court Vision ({host})")
        }
        e => format!("can't reach Court Vision ({host}): {e}"),
    }
}

/// An answer's `data` and message, or why it holds none.
fn envelope(status: u16, text: &str) -> Result<(Value, String), Refusal> {
    let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let said = |k: &str| body[k].as_str().unwrap_or("").to_string();
    let good = (200..300).contains(&status) && matches!(body["status"].as_str(), Some("success"));
    if good {
        return Ok((body["data"].clone(), said("message")));
    }
    let message = match status {
        429 => "Court Vision has been asked too much at once: try again in a minute".into(),
        _ => [said("message"), said("detail")]
            .into_iter()
            .find(|m| !m.is_empty())
            .unwrap_or_else(|| format!("Court Vision answered with an error ({status})")),
    };
    Err(Refusal {
        status,
        code: said("error_code"),
        message,
    })
}

/// Server-sent events, a line at a time.
#[derive(Default)]
struct Events {
    name: String,
    data: Vec<String>,
}

impl Events {
    /// The event a line ends (a blank one does), as `{event, data}`. An event with no data, or
    /// data that isn't JSON, is dropped; a line that starts with `:` is a keepalive.
    fn line(&mut self, line: &str) -> Option<Value> {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            let name = std::mem::take(&mut self.name);
            let data = std::mem::take(&mut self.data).join("\n");
            let data: Value = serde_json::from_str(&data).ok()?;
            return (!name.is_empty()).then(|| serde_json::json!({ "event": name, "data": data }));
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.name = value.into(),
            "data" => self.data.push(value.into()),
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::api::{GET_GAME, SEARCH_PLAYERS, WHOAMI};

    #[test]
    fn a_token_never_goes_in_the_clear() {
        for bad in [
            "http://api.courtvision.dev",
            "http://localhost.evil.dev",
            "http://127.0.0.1@evil.dev",
            "http://localhost:x@evil.dev",
            "http://[::1]:x@evil.dev",
            "http://[::1]@evil.dev",
            "http://[::1].evil.dev",
            "http://localhost:80.evil.dev",
            "http://localhost\\@evil.dev",
            "ftp://localhost",
            "",
        ] {
            assert!(Api::new(bad).is_err(), "{bad}");
        }
        for good in [
            "https://api.courtvision.dev/",
            "http://localhost:8000",
            "http://127.0.0.1:8000",
            "http://[::1]:8000",
        ] {
            assert!(Api::new(good).is_ok(), "{good}");
        }
        assert_eq!(
            Api::new("https://api.courtvision.dev/").unwrap().base(),
            API
        );
    }

    #[test]
    fn a_signed_ask_needs_a_token() {
        let api = Api::new("http://127.0.0.1:9").unwrap();
        let ask = Ask::to(WHOAMI, &[]);
        assert!(api.ask(&ask).unwrap_err().signed_out());
        let signed = api.with_token(Some("cvt_x".into()));
        let r = signed.request(&ask, "application/json").unwrap();
        assert_eq!(r.headers()["Authorization"], "Bearer cvt_x");
        let r = signed.request(&Ask::to(SEARCH_PLAYERS, &[]), "a").unwrap();
        assert!(r.headers().get("Authorization").is_none());
    }

    #[test]
    fn asks_are_encoded() {
        let ask = Ask::to(SEARCH_PLAYERS, &[])
            .query("q", "nikola jokić & co")
            .query("limit", 12);
        assert_eq!(
            ask.target(),
            "/v1/players/search?q=nikola%20joki%C4%87%20%26%20co&limit=12"
        );
        let ask = Ask::to(GET_GAME, &[&"2026-12-22", &"a b?c/d"]);
        assert_eq!(ask.target(), "/v1/games/2026-12-22/a%20b%3Fc%2Fd");
    }

    #[test]
    fn envelopes() {
        let ok = envelope(200, r#"{"status":"success","message":"Hi","data":{"a":1}}"#);
        assert_eq!(ok, Ok((json!({ "a": 1 }), "Hi".into())));
        // A 200 that says it failed is a failure.
        assert!(envelope(200, r#"{"status":"error","message":"No"}"#).is_err());
        let e = envelope(
            401,
            r#"{"status":"authentication_error","message":"Signed out.","error_code":"CV_TOKEN_INVALID"}"#,
        )
        .unwrap_err();
        assert!(e.signed_out() && !e.no_route());
        assert_eq!(e.message, "Signed out.");
        // A route there isn't, and a team there isn't.
        assert!(envelope(404, r#"{"detail":"Not Found"}"#)
            .unwrap_err()
            .no_route());
        assert!(!envelope(
            404,
            r#"{"message":"No team","error_code":"TEAM_NOT_FOUND"}"#
        )
        .unwrap_err()
        .no_route());
        assert_eq!(
            envelope(502, "<html>").unwrap_err().message,
            "Court Vision answered with an error (502)"
        );
    }

    #[test]
    fn events_come_line_by_line() {
        let mut e = Events::default();
        let lines = "event: text\r\ndata: {\"delta\":\ndata: \"hi\"}\n\n: keepalive\n\nevent: x\ndata: {\n\n";
        let got: Vec<Value> = lines.split('\n').filter_map(|l| e.line(l)).collect();
        assert_eq!(
            got,
            vec![json!({ "event": "text", "data": { "delta": "hi" } })]
        );
    }
}
