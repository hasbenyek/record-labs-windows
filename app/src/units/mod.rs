//! Ported units, wired by hand (rust/DECISIONS.md, ADR-008): the unit crates are ported
//! from Kotlin, which `rust-anything bridge` does not read, so `app wire` cannot generate
//! this file. Do not run `app wire` here; it would overwrite it.
//!
//! Each unit answers what it covers and returns `None` for the rest, which then runs the
//! Kotlin original. `RUST_ANYTHING_UNIT_<NAME>=original` sends a unit back to Kotlin.

mod artwork;
mod cache;
mod captions;
mod color;
mod connect;
mod effects;
mod lyrics;
mod media;
mod platform;
mod recognize;
mod search;
mod social;
mod store;
mod stream;
mod update;
mod ytm;

use std::process::ExitCode;

use clap::ArgMatches;

pub fn dispatch(command: &str, matches: &ArgMatches) -> Option<ExitCode> {
    match command {
        "lyrics" if !kill_switch("LYRICS") => lyrics::run(matches),
        "stream" if !kill_switch("STREAM") => stream::run(matches),
        "captions" if !kill_switch("CAPTIONS") => captions::run(matches),
        "recognize" if !kill_switch("RECOGNIZE") => recognize::run(matches),
        "effects" if !kill_switch("EFFECTS") => effects::run(matches),
        "color" if !kill_switch("COLOR") => color::run(matches),
        "search" if !kill_switch("SEARCH") => search::run(matches),
        "store" if !kill_switch("STORE") => store::run(matches),
        "social" if !kill_switch("SOCIAL") => social::run(matches),
        "update" if !kill_switch("UPDATE") => update::run(matches),
        "artwork" if !kill_switch("ARTWORK") => artwork::run(matches),
        "ytm" if !kill_switch("YTM") => ytm::run(matches),
        "media" if !kill_switch("MEDIA") => media::run(matches),
        "cache" if !kill_switch("CACHE") => cache::run(matches),
        "connect" if !kill_switch("CONNECT") => connect::run(matches),
        "platform" if !kill_switch("PLATFORM") => platform::run(matches),
        _ => None,
    }
}

/// `RUST_ANYTHING_UNIT_<NAME>=original`: this unit is answered by the Kotlin original.
fn kill_switch(name: &str) -> bool {
    std::env::var_os(format!("RUST_ANYTHING_UNIT_{name}")).is_some_and(|value| value == "original")
}
