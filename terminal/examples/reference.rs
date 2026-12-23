//! Prints the shell's commands as JSON for the CLI docs: `cargo run --example reference`.
//! `build-web.sh` writes it into the web app.

fn main() {
    println!("{:#}", cv_terminal::shell::reference());
}
