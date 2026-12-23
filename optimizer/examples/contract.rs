//! Prints the service's contract (`optimizer::contract`) for the type registry:
//! `cargo run --release --example contract --features contract > features.json`

use std::process::exit;

fn main() {
    // said here and not as `required-features` in Cargo.toml, which would have to name this file: the
    // Dockerfile builds from the manifest without the examples
    if !cfg!(feature = "contract") {
        eprintln!("run it with --features contract, which keeps the fields in their order");
        exit(1);
    }
    match optimizer::server::routes().document() {
        Ok(document) => println!("{document:#}"),
        Err(why) => {
            eprintln!("{why}");
            exit(1);
        }
    }
}
