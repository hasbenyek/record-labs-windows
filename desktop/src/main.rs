//! Record Labs Pure Rust Desktop Binary (`record-labs.exe`).
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::process::ExitCode;

fn install_panic_logger() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut log_msg = String::new();
        log_msg.push_str(&format!("Record Labs panic: {info}\n"));
        if let Some(loc) = info.location() {
            log_msg.push_str(&format!(
                "Location: {}:{}:{}\n",
                loc.file(),
                loc.line(),
                loc.column()
            ));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let dir = std::path::PathBuf::from(local).join("Record Labs");
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(dir.join("last_crash.txt"), log_msg.as_bytes());
        }
        eprint!("{log_msg}");
        prev(info);
    }));
}

fn main() -> ExitCode {
    install_panic_logger();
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
