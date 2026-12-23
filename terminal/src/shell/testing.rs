//! A host for the tests: it keeps what the shell writes, answers calls from a table, and runs the
//! shell's tasks until none can go on.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::poll_fn;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use serde_json::Value;

use super::{Failure, Fut, Host, Init, Shell};

type Answer = Box<dyn Fn(&Value) -> Result<Value, Failure>>;

/// A call that waits for the test's answer.
type Held = Rc<RefCell<Slot>>;

#[derive(Default)]
pub struct Slot {
    value: Option<Result<Value, Failure>>,
}

#[derive(Default)]
pub struct FakeHost {
    pub out: RefCell<String>,
    pub calls: RefCell<Vec<(String, Value)>>,
    answers: RefCell<HashMap<String, Answer>>,
    tasks: RefCell<Vec<Fut<()>>>,
    /// Calls that wait until the test answers them.
    holding: RefCell<HashSet<String>>,
    held: RefCell<HashMap<String, Held>>,
}

impl FakeHost {
    pub fn answer(&self, kind: &str, f: impl Fn(&Value) -> Result<Value, Failure> + 'static) {
        self.answers.borrow_mut().insert(kind.into(), Box::new(f));
    }

    /// Calls of this kind wait until [`FakeHost::release`].
    pub fn hold(&self, kind: &str) {
        self.holding.borrow_mut().insert(kind.into());
    }

    /// Answers the waiting call of this kind.
    pub fn release(&self, kind: &str, answer: Result<Value, Failure>) {
        self.holding.borrow_mut().remove(kind);
        if let Some(slot) = self.held.borrow_mut().remove(kind) {
            slot.borrow_mut().value = Some(answer);
        }
    }

    /// The waiting call of this kind, for [`FakeHost::settle_held`]: the next one waits beside it.
    pub fn take_held(&self, kind: &str) -> Held {
        self.held.borrow_mut().remove(kind).expect("a call waits")
    }

    pub fn settle_held(&self, held: &Held, answer: Result<Value, Failure>) {
        held.borrow_mut().value = Some(answer);
    }

    /// Polls every task until none moves (every task is polled each round: wakes don't matter).
    pub fn settle(&self) {
        let mut cx = Context::from_waker(Waker::noop());
        let mut quiet = 0;
        for _ in 0..200 {
            let mut tasks = std::mem::take(&mut *self.tasks.borrow_mut());
            let before = tasks.len();
            let out = self.out.borrow().len();
            tasks.retain_mut(|t| t.as_mut().poll(&mut cx) == Poll::Pending);
            let moved = before != tasks.len()
                || !self.tasks.borrow().is_empty()
                || self.out.borrow().len() != out;
            self.tasks.borrow_mut().extend(tasks);
            quiet = if moved { 0 } else { quiet + 1 };
            if quiet == 2 {
                break;
            }
        }
    }

    pub fn calls_of(&self, kind: &str) -> Vec<Value> {
        self.calls
            .borrow()
            .iter()
            .filter(|(k, _)| k == kind)
            .map(|(_, v)| v.clone())
            .collect()
    }
}

impl Host for FakeHost {
    fn write(&self, codes: &str) {
        self.out.borrow_mut().push_str(codes);
    }

    fn call(&self, kind: &str, args: Value) -> Fut<Result<Value, Failure>> {
        self.calls
            .borrow_mut()
            .push((kind.to_string(), args.clone()));
        if self.holding.borrow().contains(kind) {
            let slot = Rc::new(RefCell::new(Slot::default()));
            self.held.borrow_mut().insert(kind.into(), slot.clone());
            return Box::pin(poll_fn(move |_| match slot.borrow_mut().value.take() {
                Some(v) => Poll::Ready(v),
                None => Poll::Pending,
            }));
        }
        let answer = match self.answers.borrow().get(kind) {
            Some(f) => f(&args),
            // Nothing moves on its own here: a test of the cat counts its beats.
            None if kind == "beat" => Err(Failure::new("this screen keeps still")),
            None => Ok(Value::Null),
        };
        Box::pin(async move { answer })
    }

    fn spawn(&self, task: Fut<()>) {
        self.tasks.borrow_mut().push(task);
    }
}

/// A shell on a fake host, 80×24, in the pane or as `init` says.
fn shell(init: Init) -> (Shell, Rc<FakeHost>) {
    let host = Rc::new(FakeHost::default());
    let init = Init {
        cols: 80,
        rows: 24,
        origin: "https://cv.test".into(),
        ..init
    };
    let shell = Shell::new(host.clone(), init);
    (shell, host)
}

/// A shell on a fake host, and the screen it draws on (a terminal model, 80×24).
pub struct Term {
    pub shell: Shell,
    pub host: Rc<FakeHost>,
    pub vt: vt100::Parser,
    seen: usize,
}

impl Term {
    pub fn new() -> Term {
        Term::with(Init::default())
    }

    /// One in your own terminal, as `cv` starts it.
    pub fn cli(init: Init) -> Term {
        Term::with(Init {
            home: "cli".into(),
            ..init
        })
    }

    fn with(init: Init) -> Term {
        let (shell, host) = shell(init);
        let mut t = Term {
            shell,
            host,
            vt: vt100::Parser::new(
                std::num::NonZeroU16::new(24).unwrap(),
                std::num::NonZeroU16::new(80).unwrap(),
                500,
            ),
            seen: 0,
        };
        t.flush();
        t
    }

    /// Hands what the shell wrote since to the screen.
    pub fn flush(&mut self) {
        self.host.settle();
        let out = self.host.out.borrow();
        self.vt.process(out[self.seen..].as_bytes());
        self.seen = out.len();
    }

    pub fn keys(&mut self, data: &str) -> &mut Self {
        self.shell.input(data);
        self.flush();
        self
    }

    /// Types a line and Enter.
    pub fn run(&mut self, line: &str) -> &mut Self {
        self.keys(line);
        self.keys("\r")
    }

    /// The screen's rows, without the blanks at their ends or the empty rows under the last.
    pub fn screen(&self) -> Vec<String> {
        let mut rows: Vec<String> = self
            .vt
            .screen()
            .rows(0, 80)
            .map(|r| r.trim_end().to_string())
            .collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        rows
    }

    /// The screen's text, with the scrollback above it.
    pub fn all(&mut self) -> String {
        let mut text = vec![];
        let screen = self.vt.screen_mut();
        screen.set_scrollback(usize::MAX);
        let back = screen.scrollback();
        for i in (1..=back).rev() {
            self.vt.screen_mut().set_scrollback(i);
            text.push(
                self.vt
                    .screen()
                    .rows(0, 80)
                    .next()
                    .unwrap_or_default()
                    .trim_end()
                    .to_string(),
            );
        }
        self.vt.screen_mut().set_scrollback(0);
        text.extend(self.screen());
        text.join("\n")
    }

    /// The cursor's column.
    pub fn cursor_col(&self) -> u16 {
        self.vt.screen().cursor_position().1
    }

    /// The row the cursor is on, and the text of it.
    pub fn cursor_row(&self) -> (u16, String) {
        let (r, c) = self.vt.screen().cursor_position();
        let _ = c;
        (
            r,
            self.screen().get(r as usize).cloned().unwrap_or_default(),
        )
    }
}
