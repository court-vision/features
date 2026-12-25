//! The shell's event loop in your own terminal: one thread runs the shell and its tasks, others
//! wait on the keys and on the API, and all of them speak to it through one channel. So an answer,
//! a key and a line of Dime's reach the shell one at a time, in the order they came.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::api::{Api, Ask};
use super::browser;
use super::calls;
use super::screen::{self, Paint, Raw};
use super::store::{Account, Kept, Store};
use crate::generated::api::GET_TEAMS;
use crate::shell::data::WorldIn;
use crate::shell::{Failure, Fut, Host, Init, Shell};

type Answered = Result<Value, Failure>;

/// How long a stream that broke waits before it is asked for again, as the live wire asks its
/// readers to, and the most it waits once that keeps failing.
const AGAIN: Duration = Duration::from_secs(2);
const AGAIN_MOST: Duration = Duration::from_secs(60);
/// How often a stream that waits looks whether it was stopped.
const HEARS: Duration = Duration::from_millis(100);

/// What reaches the shell's thread.
pub enum Msg {
    /// What was typed, as a terminal sends it.
    Keys(String),
    Resized,
    /// The terminal closed.
    Gone,
    /// A task can go on.
    Wake(u64),
    /// A call's answer.
    Answer(u64, Answered),
    /// One event of a stream (Dime's answer, plays).
    Event(u32, Value),
    /// Your teams, read again.
    Teams(Result<Vec<Value>, String>),
}

/// How a shell ended: what a line run on its own exits with, and what to do next.
#[derive(Debug, Default, PartialEq)]
pub struct End {
    pub code: u8,
    pub then: Option<String>,
}

/// What a line run on its own needs of the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// Nothing but its output: your teams aren't read, and the keys typed meanwhile stay yours.
    Nothing,
    Teams,
    /// Your teams, and the keys: it asks y/N, or draws a whole screen.
    Keys,
}

// ---------------------------------------------------------------------------
// The host
// ---------------------------------------------------------------------------

/// An answer on its way: the call's future waits here for it.
#[derive(Default)]
struct Slot {
    answer: Option<Answered>,
    waker: Option<Waker>,
}

/// The shell's host in your terminal: the API answers what it asks, your browser opens what it
/// opens, and `~/.config/cv` keeps what it remembers.
struct Native {
    api: Api,
    store: Store,
    /// The chats `dime -c` follows, as this shell last read or wrote them.
    chats: RefCell<HashMap<String, i64>>,
    to: Sender<Msg>,
    zone: String,
    out: RefCell<String>,
    spawned: RefCell<Vec<Fut<()>>>,
    waiting: RefCell<HashMap<u64, Rc<RefCell<Slot>>>>,
    /// The sleeps (and the cat's beats) the shell asked for, and when each ends.
    timers: RefCell<Vec<(Instant, u64)>>,
    /// The streams being read: each one's call, and the word to stop it.
    streams: RefCell<HashMap<u32, (u64, Arc<AtomicBool>)>>,
    /// The weeks being read, and the calls that wait for each: asked twice, read once.
    reading: RefCell<HashMap<(u64, String), Vec<u64>>>,
    /// How many sends went out: a read shared before one isn't shared after it.
    sends: Cell<u64>,
    next: Cell<u64>,
    end: RefCell<Option<End>>,
}

impl Native {
    fn slot(&self) -> (u64, Fut<Answered>) {
        let id = self.next.get();
        self.next.set(id + 1);
        let slot = Rc::new(RefCell::new(Slot::default()));
        self.waiting.borrow_mut().insert(id, slot.clone());
        let answer = std::future::poll_fn(move |cx| {
            let mut s = slot.borrow_mut();
            match s.answer.take() {
                Some(a) => Poll::Ready(a),
                None => {
                    s.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        });
        (id, Box::pin(answer))
    }

    /// Hands a call its answer; one already answered (a stream ⌃C stopped) hears nothing more.
    fn answer(&self, id: u64, answer: Answered) {
        let Some(slot) = self.waiting.borrow_mut().remove(&id) else {
            return;
        };
        let mut s = slot.borrow_mut();
        s.answer = Some(answer);
        if let Some(w) = s.waker.take() {
            w.wake();
        }
    }

    /// An answer to a call, and to those that waited for the same read.
    fn answered(&self, id: u64, answer: Answered) {
        let shared = {
            let mut reading = self.reading.borrow_mut();
            let key = reading
                .iter()
                .find(|(_, ids)| ids.first() == Some(&id))
                .map(|(k, _)| k.clone());
            key.and_then(|k| reading.remove(&k)).unwrap_or_default()
        };
        for other in shared.into_iter().skip(1) {
            self.answer(other, answer.clone());
        }
        self.answer(id, answer);
    }

    /// Asks the API on a thread of its own.
    fn ask(&self, kind: &str, args: &Value) -> Fut<Answered> {
        let Some(call) = calls::call(kind, args, &self.zone) else {
            return now(Err(Failure::new(format!("cv doesn't answer {kind}"))));
        };
        let (id, answer) = self.slot();
        if matches!(kind, "week" | "market") {
            let key = (self.sends.get(), format!("{:?}", call.ask));
            let mut reading = self.reading.borrow_mut();
            let ids = reading.entry(key).or_default();
            ids.push(id);
            if ids.len() > 1 {
                return answer;
            }
        } else if kind == "send" {
            // What is being read is the team before this: the next to ask reads it anew, and those
            // who wait already still get their answer.
            self.sends.set(self.sends.get() + 1);
        }
        let (api, to) = (self.api.clone(), self.to.clone());
        std::thread::spawn(move || {
            let _ = to.send(Msg::Answer(id, call.run(&api)));
        });
        answer
    }

    /// A stream the shell reads until it ends or is stopped: the word to stop it, and the answer
    /// its call waits for.
    fn streamed(&self, stream: u32) -> (u64, Arc<AtomicBool>, Fut<Answered>) {
        let (id, answer) = self.slot();
        let stop = Arc::new(AtomicBool::new(false));
        self.streams.borrow_mut().insert(stream, (id, stop.clone()));
        (id, stop, answer)
    }

    fn turn(&self, args: &Value) -> Fut<Answered> {
        let (Some(ask), Some(stream)) = (calls::turn(args), args["stream"].as_u64()) else {
            return now(Err(Failure::new("dime's question didn't read")));
        };
        let stream = stream as u32;
        let (id, stop, answer) = self.streamed(stream);
        let (api, to) = (self.api.clone(), self.to.clone());
        std::thread::spawn(move || {
            let tell = |event: Value| to.send(Msg::Event(stream, event)).is_ok();
            tell(json!({ "event": "_sent" }));
            let opened = || {
                tell(json!({ "event": "_open" }));
            };
            let ended = api.stream(&ask, &stop, opened, tell);
            let _ = to.send(Msg::Answer(id, ended.map(|()| Value::Null)));
        });
        answer
    }

    /// Some games' plays, or the night's box scores, off the live wire until the shell stops them.
    /// The wire ends a stream every ten minutes or so, and a network drops one: it is asked for
    /// again, and the shell reads what it shows anew each time it is up.
    fn wired(&self, args: &Value, ask: Option<Ask>) -> Fut<Answered> {
        let (Some(ask), Some(stream)) = (ask, args["stream"].as_u64()) else {
            return now(Err(Failure::new("the games to follow didn't read")));
        };
        let wire = match self.api.wire() {
            Ok(w) => w,
            Err(why) => {
                return now(Err(Failure {
                    code: "NO_STREAM".into(),
                    ..Failure::new(why)
                }))
            }
        };
        let stream = stream as u32;
        let (_, stop, answer) = self.streamed(stream);
        let to = self.to.clone();
        std::thread::spawn(move || {
            follow(&wire, &ask, &stop, AGAIN, |event| {
                to.send(Msg::Event(stream, event)).is_ok()
            });
        });
        answer
    }

    /// Ends a stream (⌃C): its call is answered now, and its thread stops at the next line it reads.
    fn stop_stream(&self, args: &Value) {
        let stream = args["stream"].as_u64().unwrap_or(0) as u32;
        if let Some((id, stop)) = self.streams.borrow_mut().remove(&stream) {
            stop.store(true, Ordering::Relaxed);
            self.answer(id, Ok(Value::Null));
        }
    }

    fn read_teams(&self) {
        let (api, to) = (self.api.clone(), self.to.clone());
        std::thread::spawn(move || {
            let _ = to.send(Msg::Teams(teams(&api)));
        });
    }

    fn show(&self, page: Result<String, Failure>) -> Answered {
        let url = page?;
        browser::open(&url);
        Ok(json!({ "url": url }))
    }
}

/// Holds a stream on the live wire until it is stopped or nobody listens, telling of each time it
/// is up, each event, and each time it is lost.
fn follow(wire: &Api, ask: &Ask, stop: &AtomicBool, again: Duration, tell: impl Fn(Value) -> bool) {
    let mut wait = again;
    loop {
        let up = Cell::new(false);
        let opened = || {
            up.set(true);
            tell(json!({ "event": "_up" }));
        };
        let _ = wire.stream(ask, stop, opened, &tell);
        if stop.load(Ordering::Relaxed) || !tell(json!({ "event": "_lost" })) {
            return;
        }
        wait = if up.get() {
            again
        } else {
            (wait * 2).min(AGAIN_MOST)
        };
        let until = Instant::now() + wait;
        while Instant::now() < until {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(until.saturating_duration_since(Instant::now()).min(HEARS));
        }
    }
}

/// Your teams as the API has them.
fn teams(api: &Api) -> Result<Vec<Value>, String> {
    if !api.signed_in() {
        return Err(calls::SIGNED_OUT.into());
    }
    match api.ask(&Ask::to(GET_TEAMS, &[])) {
        Ok((data, _)) => match serde_json::from_value(data) {
            Ok(data) => Ok(calls::teams(data)),
            Err(e) => Err(format!("your teams couldn't be read: {e}")),
        },
        Err(r) if r.signed_out() => Err(calls::SIGNED_OUT.into()),
        Err(r) => Err(format!("your teams couldn't be read: {}", r.message)),
    }
}

fn now(answer: Answered) -> Fut<Answered> {
    Box::pin(std::future::ready(answer))
}

impl Host for Native {
    fn write(&self, codes: &str) {
        self.out.borrow_mut().push_str(codes);
    }

    fn call(&self, kind: &str, args: Value) -> Fut<Answered> {
        match kind {
            "persist" => {
                // A shell that can't keep its history still runs.
                let _ = self.store.keep(&args, &mut self.chats.borrow_mut());
                now(Ok(Value::Null))
            }
            // The page's own: its head, its data, its keyboard. There is no page here.
            "cwd" | "mode" | "moving" | "blur" | "dime_settle" => now(Ok(Value::Null)),
            "sleep" | "beat" => {
                let (id, answer) = self.slot();
                let ms = args["ms"].as_u64().unwrap_or(0);
                let end = Instant::now() + Duration::from_millis(ms);
                self.timers.borrow_mut().push((end, id));
                answer
            }
            "exit" => {
                *self.end.borrow_mut() = Some(End {
                    code: args["code"]
                        .as_u64()
                        .and_then(|c| c.try_into().ok())
                        .unwrap_or(0),
                    then: args["then"].as_str().map(str::to_string),
                });
                now(Ok(Value::Null))
            }
            "teams" => {
                self.read_teams();
                now(Ok(Value::Null))
            }
            "nav" => now(self.show(calls::page(&self.api.app(), &args))),
            "open" => now(self.show(calls::sheet(&self.api.app(), &args))),
            "dime_turn" => self.turn(&args),
            "plays" => self.wired(&args, calls::plays(&args)),
            "live" => self.wired(&args, Some(calls::live())),
            "dime_stop" | "plays_stop" => {
                self.stop_stream(&args);
                now(Ok(Value::Null))
            }
            _ => self.ask(kind, &args),
        }
    }

    fn spawn(&self, task: Fut<()>) {
        self.spawned.borrow_mut().push(task);
    }
}

// ---------------------------------------------------------------------------
// The loop
// ---------------------------------------------------------------------------

/// Wakes one task: the loop polls it next.
struct TaskWaker {
    id: u64,
    to: Sender<Msg>,
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        let _ = self.to.send(Msg::Wake(self.id));
    }
}

/// A terminal still being dragged wider or narrower is drawn once it rests.
const SETTLES: Duration = Duration::from_millis(60);

struct Loop {
    shell: Shell,
    host: Rc<Native>,
    from: Receiver<Msg>,
    tasks: HashMap<u64, Fut<()>>,
    next: u64,
    paint: Paint,
    /// The keys come here. While they are your own shell's, ⌃C ends cv at once, and may not leave
    /// a hidden caret behind.
    keys: bool,
    /// The terminal was resized, and is drawn again at this time (or before anything else is).
    resized: Option<Instant>,
    signed_in: bool,
    user: String,
}

impl Loop {
    fn new(
        api: Api,
        store: Store,
        account: Option<&Account>,
        init: Init,
        zone: String,
        paint: Paint,
        keys: bool,
    ) -> Loop {
        let (to, from) = mpsc::channel();
        let user = account
            .map(|a| format!("{}|{}", api.base(), a.email))
            .unwrap_or_default();
        let host = Rc::new(Native {
            api,
            store,
            chats: RefCell::new(init.dime_last.clone()),
            to,
            zone,
            out: RefCell::default(),
            spawned: RefCell::default(),
            waiting: RefCell::default(),
            timers: RefCell::default(),
            streams: RefCell::default(),
            reading: RefCell::default(),
            sends: Cell::new(0),
            next: Cell::new(1),
            end: RefCell::default(),
        });
        Loop {
            shell: Shell::new(host.clone(), init),
            signed_in: host.api.signed_in(),
            host,
            from,
            tasks: HashMap::new(),
            next: 1,
            paint,
            keys,
            resized: None,
            user,
        }
    }

    /// Tells the shell your teams, or why they can't be read (None: they are being read).
    fn world(&self, teams: Option<Result<Vec<Value>, String>>) {
        let (teams, failed) = match teams {
            Some(Ok(t)) => (serde_json::from_value(json!(t)).ok(), None),
            Some(Err(why)) => (None, Some(why)),
            None => (None, None),
        };
        self.shell.set_world(WorldIn {
            teams,
            failed,
            signed_in: self.signed_in,
            user: Some(self.user.clone()),
            ..WorldIn::default()
        });
    }

    /// Runs until the shell says it is done, or nobody reads what it writes.
    fn run(mut self) -> End {
        loop {
            self.start_tasks();
            let mut out = std::mem::take(&mut *self.host.out.borrow_mut());
            if !self.keys {
                out = out.replace("\x1b[?25l", "");
            }
            if !out.is_empty() && !screen::write(&screen::shown(&out, self.paint)) {
                return End::default();
            }
            if let Some(end) = self.host.end.borrow_mut().take() {
                // The prompt left waiting for a line goes with the shell.
                screen::write(&screen::shown(&self.shell.before_resize(), self.paint));
                return end;
            }
            match self.wait() {
                Some(Msg::Gone) => return End::default(),
                Some(msg) => self.handle(msg),
                None => self.on_time(),
            }
        }
    }

    /// The next message, or None once a timer (or a resize) is due.
    fn wait(&self) -> Option<Msg> {
        let timers = self.host.timers.borrow();
        let due = timers.iter().map(|t| t.0).chain(self.resized).min();
        let Some(due) = due else {
            // The host holds a sender, so the channel never closes under it.
            return self.from.recv().ok();
        };
        let left = due.saturating_duration_since(Instant::now());
        match self.from.recv_timeout(left) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Msg::Gone),
        }
    }

    fn on_time(&mut self) {
        let now = Instant::now();
        if self.resized.is_some_and(|at| at <= now) {
            self.resize();
        }
        let due: Vec<u64> = {
            let mut timers = self.host.timers.borrow_mut();
            let due = timers.iter().filter(|t| t.0 <= now).map(|t| t.1).collect();
            timers.retain(|t| t.0 > now);
            due
        };
        for id in due {
            self.host.answer(id, Ok(Value::Null));
        }
    }

    fn resize(&mut self) {
        self.resized = None;
        let (cols, rows) = screen::size();
        self.shell.resize(cols, rows);
    }

    fn handle(&mut self, msg: Msg) {
        if let Msg::Resized = msg {
            self.resized = Some(Instant::now() + SETTLES);
            return;
        }
        // Whatever this draws, it draws on the screen as it is now.
        if self.resized.is_some() {
            self.resize();
        }
        match msg {
            Msg::Keys(k) => self.shell.input(&k),
            Msg::Wake(id) => self.poll(id),
            Msg::Answer(id, answer) => self.host.answered(id, answer),
            Msg::Event(stream, event) => self.shell.event(stream, event),
            Msg::Teams(teams) => self.world(Some(teams)),
            Msg::Resized | Msg::Gone => {}
        }
    }

    /// Runs what the shell spawned since, each up to where it first waits.
    fn start_tasks(&mut self) {
        loop {
            let spawned = std::mem::take(&mut *self.host.spawned.borrow_mut());
            if spawned.is_empty() {
                return;
            }
            for task in spawned {
                let id = self.next;
                self.next += 1;
                self.tasks.insert(id, task);
                self.poll(id);
            }
        }
    }

    fn poll(&mut self, id: u64) {
        let Some(mut task) = self.tasks.remove(&id) else {
            return;
        };
        let waker = Waker::from(Arc::new(TaskWaker {
            id,
            to: self.host.to.clone(),
        }));
        if task
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
        {
            self.tasks.insert(id, task);
        }
    }
}

// ---------------------------------------------------------------------------
// A shell, and a line on its own
// ---------------------------------------------------------------------------

/// How the shell starts here: your terminal's size and clock, and what was kept from last time.
fn init(app: String, kept: Kept) -> (Init, String) {
    let (cols, rows) = screen::size();
    let zone = jiff::tz::TimeZone::system();
    let clock = zone.to_offset_info(jiff::Timestamp::now());
    let init = Init {
        cols,
        rows,
        origin: app,
        history: kept.history,
        cwd: kept.cwd,
        dime_last: kept.dime_last,
        home: "cli".into(),
        tz_offset: clock.offset().seconds() / 60,
        tz_name: clock.abbreviation().to_string(),
        ..Init::default()
    };
    // A computer that can't name its zone reads tip times in the league's.
    let name = zone.iana_name().unwrap_or("America/New_York").to_string();
    (init, name)
}

/// The shell, until you leave it.
pub fn shell(api: &Api, store: &Store, account: Option<&Account>) -> Result<End, String> {
    let raw = Raw::on().map_err(|e| format!("this terminal can't be read: {e}"))?;
    let (init, zone) = init(api.app(), store.kept());
    let l = Loop::new(
        api.clone(),
        store.clone(),
        account,
        init,
        zone,
        screen::paint(),
        true,
    );
    screen::read_keys(&l.host.to);
    l.world(None);
    l.host.read_teams();
    l.shell.greet();
    let end = l.run();
    drop(raw);
    Ok(end)
}

/// One line, then back to where it was typed.
pub fn line(
    api: &Api,
    store: &Store,
    account: Option<&Account>,
    line: &str,
    needs: Needs,
) -> Result<End, String> {
    let paint = screen::paint();
    let screen = paint != Paint::Text;
    // Before the keys are taken, so ⌃C still stops cv while the network is slow.
    let teams = (needs != Needs::Nothing).then(|| teams(api));
    let raw = if screen && needs == Needs::Keys {
        Some(Raw::on().map_err(|e| format!("this terminal can't be read: {e}"))?)
    } else {
        None
    };
    let (init, zone) = init(api.app(), store.kept());
    let init = Init {
        once: true,
        batch: !screen,
        ..init
    };
    let l = Loop::new(
        api.clone(),
        store.clone(),
        account,
        init,
        zone,
        paint,
        raw.is_some(),
    );
    if raw.is_some() {
        screen::read_keys(&l.host.to);
    }
    l.world(teams);
    l.shell.run(line);
    let end = l.run();
    if screen {
        screen::write("\x1b[?25h");
    }
    drop(raw);
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// The wire ends every stream after a while: it is held again, and ⌃C lets it go for good.
    #[test]
    fn a_stream_of_plays_is_held_again_until_it_is_stopped() {
        let wire = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = Api::new(&format!("http://{}", wire.local_addr().unwrap())).unwrap();
        let asked = std::thread::spawn(move || {
            let answer = |status: &str, body: &str| {
                let (mut s, _) = wire.accept().unwrap();
                let mut head = [0; 2048];
                let n = s.read(&mut head).unwrap();
                write!(s, "HTTP/1.1 {status}\r\nConnection: close\r\n\r\n{body}").unwrap();
                String::from_utf8_lossy(&head[..n]).into_owned()
            };
            let first = answer(
                "200 OK",
                "retry: 2000\n\n: ping\n\nevent: plays\ndata: {\"rev\":41}\n\n",
            );
            answer("503 Service Unavailable", "too many");
            answer("200 OK", "event: plays\ndata: {\"rev\":42}\n\n");
            first
        });
        let ask = calls::plays(&json!({ "games": ["0022600400"], "stream": 1 })).unwrap();
        let (stop, told) = (AtomicBool::new(false), RefCell::new(vec![]));
        follow(&api, &ask, &stop, Duration::from_millis(5), |event| {
            stop.store(event["data"]["rev"] == 42, Ordering::Relaxed);
            told.borrow_mut().push(event);
            true
        });
        let head = asked.join().unwrap();
        assert!(head.starts_with("GET /v1/live/stream?topics=plays%3A0022600400 "));
        assert!(!head.to_lowercase().contains("authorization"));
        let plays = |rev: i64| json!({ "event": "plays", "data": { "rev": rev } });
        let (up, lost) = (json!({ "event": "_up" }), json!({ "event": "_lost" }));
        assert_eq!(
            *told.borrow(),
            [up.clone(), plays(41), lost.clone(), lost, up, plays(42)]
        );
    }

    fn ready(answer: &mut Fut<Answered>) -> bool {
        let mut cx = Context::from_waker(Waker::noop());
        answer.as_mut().poll(&mut cx).is_ready()
    }

    #[test]
    fn a_send_leaves_nobody_waiting() {
        let dir = std::env::temp_dir().join(format!("cv-run-{}", std::process::id()));
        // A port nothing listens on: the test hands out the answers.
        let api = Api::new("http://127.0.0.1:9").unwrap();
        let (init, zone) = init(String::new(), Kept::default());
        let l = Loop::new(api, Store::at(dir), None, init, zone, Paint::Text, false);
        let market = || l.host.call("market", json!({ "teamId": 21 }));
        let (mut first, mut second) = (market(), market());
        let mut send = l.host.call("send", json!({ "teamId": 21, "id": 3 }));
        let mut after = market();
        // The read two waited for answers both; the one asked after the send is a read of its own.
        l.host.answered(1, Ok(Value::Null));
        assert!(ready(&mut first) && ready(&mut second));
        assert!(!ready(&mut send) && !ready(&mut after));
        l.host.answered(4, Ok(Value::Null));
        assert!(ready(&mut after));
    }
}
