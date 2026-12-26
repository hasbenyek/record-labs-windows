//! Record Labs Pure Rust Desktop Binary (`record-labs.exe`).
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args().any(|a| a == "--self-test") {
        let report = rl_ui::app::desktop_self_test();
        let json = serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into());
        println!("{json}");
        return if report.ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    match rl_ui::app::run_desktop_app() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Record Labs failed to start: {err}");
            ExitCode::FAILURE
        }
    }
}
