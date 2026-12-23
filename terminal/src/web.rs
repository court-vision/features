//! The shell in the web app's terminal pane. The pane owns the terminal emulator (xterm.js): it
//! hands the shell what was typed and the screen's size, and writes what the shell sends back.
//! Everything else the shell reaches goes through the pane's host, by name (see [`Host`]).
//!
//! ```js
//! const shell = new WebShell(JSON.stringify({ cols, rows, origin, history, cwd, home: "pane" }), {
//!   write: (codes) => term.write(codes),
//!   // Resolves with {"ok": answer} or {"err": {code, message, cut}}, as JSON; never rejects.
//!   call: (kind, args) => answer(kind, JSON.parse(args)),
//! });
//! term.onData((data) => shell.input(data));
//! shell.setWorld(JSON.stringify({ teams, demo, page, signedIn, user }));
//! ```

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use serde::Deserialize;
use serde_json::Value;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::shell::data::WorldIn;
use crate::shell::{Failure, Fut, Host, Init, Shell};

#[wasm_bindgen]
extern "C" {
    /// What the pane gives the shell: the screen, and its calls.
    pub type ShellHost;

    #[wasm_bindgen(method)]
    fn write(this: &ShellHost, codes: &str);

    #[wasm_bindgen(method)]
    fn call(this: &ShellHost, kind: &str, args: &str) -> js_sys::Promise;
}

struct JsHost(ShellHost);

/// A call's answer as the pane sends it.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Answer {
    Ok(Value),
    Err(Failure),
}

impl Host for JsHost {
    fn write(&self, codes: &str) {
        self.0.write(codes);
    }

    fn call(&self, kind: &str, args: Value) -> Fut<Result<Value, Failure>> {
        let promise = self.0.call(kind, &args.to_string());
        Box::pin(async move {
            let answer = JsFuture::from(promise).await.map_err(|e| {
                Failure::new(
                    e.as_string()
                        .unwrap_or_else(|| "the page didn't answer".into()),
                )
            })?;
            let text = answer.as_string().unwrap_or_default();
            match serde_json::from_str::<Answer>(&text) {
                Ok(Answer::Ok(v)) => Ok(v),
                Ok(Answer::Err(f)) => Err(f),
                Err(e) => Err(Failure::new(format!("the page's answer didn't read: {e}"))),
            }
        })
    }

    fn spawn(&self, task: Pin<Box<dyn Future<Output = ()>>>) {
        wasm_bindgen_futures::spawn_local(task);
    }
}

#[wasm_bindgen]
pub struct WebShell {
    shell: Shell,
}

#[wasm_bindgen]
impl WebShell {
    /// `init` is JSON: `{cols, rows, origin, history, cwd, dimeLast, home, tzOffset, tzName}`.
    #[wasm_bindgen(constructor)]
    pub fn new(init: &str, host: ShellHost) -> Result<WebShell, JsError> {
        let init: Init = serde_json::from_str(init)?;
        Ok(WebShell {
            shell: Shell::new(Rc::new(JsHost(host)), init),
        })
    }

    /// The pane was opened: the cat greets whoever did, until they type.
    pub fn greet(&self) {
        self.shell.greet();
    }

    /// What was typed or pasted (xterm's `onData`).
    pub fn input(&self, data: &str) {
        self.shell.input(data);
    }

    /// Runs a line as if typed (a click on the pane's path).
    pub fn run(&self, line: &str) {
        self.shell.run(line);
    }

    /// Puts a line on the prompt without running it; false when something else is in front. `team`:
    /// it needs a team, so a prompt outside one goes into one first.
    pub fn put(&self, line: &str, team: bool) -> bool {
        self.shell.put(line, team)
    }

    /// A click on one of Tab's choices (a `cv:pick/N` link).
    pub fn pick(&self, index: usize) {
        self.shell.pick(index);
    }

    /// The codes to write before the emulator resizes: they take the prompt off the screen.
    #[wasm_bindgen(js_name = beforeResize)]
    pub fn before_resize(&self) -> String {
        self.shell.before_resize()
    }

    /// The emulator's new size, once it has reflowed.
    pub fn resize(&self, cols: u16, rows: u16) {
        self.shell.resize(cols, rows);
    }

    /// `{teams, demo, page, signedIn, user}`, as JSON.
    #[wasm_bindgen(js_name = setWorld)]
    pub fn set_world(&self, world: &str) -> Result<(), JsError> {
        let world: WorldIn = serde_json::from_str(world)?;
        self.shell.set_world(world);
        Ok(())
    }

    /// One event of a stream a call is reading (Dime's answer), as JSON.
    pub fn event(&self, stream: u32, event: &str) -> Result<(), JsError> {
        self.shell.event(stream, serde_json::from_str(event)?);
        Ok(())
    }
}
