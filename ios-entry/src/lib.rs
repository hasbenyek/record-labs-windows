//! iOS native staticlib entrypoint (`librecord_labs_ios.a`).

#[cfg(not(target_os = "ios"))]
#[allow(dead_code)]
pub fn ios_desktop_stub() {}

#[cfg(target_os = "ios")]
mod imp {
    #[unsafe(no_mangle)]
    pub extern "C" fn record_labs_ios_main() {
        let _ = std::panic::catch_unwind(|| {
            if let Err(err) = rl_ui::app::run_ios_app() {
                eprintln!("Record Labs iOS event loop exited with error: {err:?}");
            }
        });
    }
}

#[cfg(target_os = "ios")]
pub use imp::record_labs_ios_main;
