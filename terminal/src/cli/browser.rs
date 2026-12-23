//! Your browser, for a page of the app.

use std::process::{Command, Stdio};

/// Opens a page of the app in the browser. False where there is none to open it in (over SSH, a
/// Linux with no desktop): its address is printed either way.
pub fn open(url: &str) -> bool {
    if !(url.starts_with("https://") || url.starts_with("http://")) || away() {
        return false;
    }
    let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("open", &[])
    } else if cfg!(windows) {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else {
        ("xdg-open", &[])
    };
    let opener = Command::new(program)
        .args(args)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut opener) = opener else {
        return false;
    };
    // Waited for on the side: one nobody waits for stays in the process table until cv ends.
    std::thread::spawn(move || opener.wait());
    true
}

fn away() -> bool {
    let set = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    let desktop =
        cfg!(any(target_os = "macos", windows)) || set("DISPLAY") || set("WAYLAND_DISPLAY");
    set("SSH_CONNECTION") || set("SSH_TTY") || !desktop
}
