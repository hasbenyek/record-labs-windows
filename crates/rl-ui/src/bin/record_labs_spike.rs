//! Record Labs Pure Rust UI Spike executable (`Home`, `Player`, `Lyrics` + WGSL shaders).

use std::process::ExitCode;

use iced::{Size, window};
use rl_ui::icon::window_icon;
use rl_ui::spike::{SpikeApp, run_ui_spike_self_test};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-test") {
        let report = run_ui_spike_self_test();
        if let Ok(json) = serde_json::to_string_pretty(&report) {
            println!("{json}");
        }
        return if report.ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }

    let win_settings = window::Settings {
        size: Size::new(1120.0, 740.0),
        min_size: Some(Size::new(820.0, 560.0)),
        icon: window_icon(),
        ..window::Settings::default()
    };

    match iced::application(SpikeApp::boot, SpikeApp::update, SpikeApp::view)
        .title(SpikeApp::title)
        .theme(SpikeApp::theme)
        .subscription(SpikeApp::subscription)
        .window(win_settings)
        .run()
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("record-labs-spike error: {err}");
            ExitCode::FAILURE
        }
    }
}
