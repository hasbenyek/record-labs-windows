//! `rl-core-cli platform self-test`: answers diagnostics directly; all other args go to Kotlin.

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use clap::ArgMatches;

/// Answers `platform self-test`; all other inputs fall back to Kotlin.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 || args[0] != "self-test" {
        return None;
    }

    let report = rl_platform::run_platform_self_test();
    let Ok(mut out) = serde_json::to_string_pretty(&report) else {
        return Some(ExitCode::FAILURE);
    };
    out.push('\n');

    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(out.as_bytes())
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return Some(ExitCode::FAILURE);
    }

    Some(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
