//! Android (`GameActivity`) native entrypoint and JNI callback exports (`librecord_labs_android.so`).

#[cfg(not(target_os = "android"))]
#[allow(dead_code)]
pub fn android_desktop_stub() {}

#[cfg(target_os = "android")]
mod imp {
    use jni::errors::LogErrorAndDefault;
    use jni::objects::{JClass, JString};
    use jni::sys::{jfloat, jint, jlong};
    use jni::{Env, EnvUnowned};
    use rl_platform::MediaCommand;
    use rl_platform::android_os::{
        self, AndroidAudioFocus, AndroidMediaEvent, AndroidSafeInsets, DiscordOAuthCallback,
        GoogleLoginResult,
    };
    use std::ffi::{CString, c_char, c_int};
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use winit::platform::android::activity::AndroidApp;

    const ANDROID_LOG_ERROR: c_int = 6;
    const ANDROID_LOG_WARN: c_int = 5;
    const ANDROID_LOG_INFO: c_int = 4;
    const ANDROID_LOG_DEBUG: c_int = 3;
    const ANDROID_LOG_VERBOSE: c_int = 2;

    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    struct AndroidLogcatLogger;

    impl log::Log for AndroidLogcatLogger {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::Level::Info
        }

        fn log(&self, record: &log::Record<'_>) {
            if !self.enabled(record.metadata()) {
                return;
            }
            let prio = match record.level() {
                log::Level::Error => ANDROID_LOG_ERROR,
                log::Level::Warn => ANDROID_LOG_WARN,
                log::Level::Info => ANDROID_LOG_INFO,
                log::Level::Debug => ANDROID_LOG_DEBUG,
                log::Level::Trace => ANDROID_LOG_VERBOSE,
            };
            let tag_str = format!("RecordLabs/{}", record.target());
            let tag = CString::new(tag_str.replace('\0', " "))
                .unwrap_or_else(|_| CString::new("RecordLabs").expect("static tag"));
            let msg_str = format!("{}", record.args());
            let msg = CString::new(msg_str.replace('\0', " "))
                .unwrap_or_else(|_| CString::new("<invalid log>").expect("static msg"));
            // SAFETY: Both `CString` pointers are NUL-terminated and live across the call.
            unsafe {
                let _ = __android_log_write(prio, tag.as_ptr(), msg.as_ptr());
            }
        }

        fn flush(&self) {}
    }

    static LOGGER: AndroidLogcatLogger = AndroidLogcatLogger;
    static LOGGER_INIT: OnceLock<()> = OnceLock::new();
    static CRASH_LOG_DIR: OnceLock<PathBuf> = OnceLock::new();

    fn persist_crash_log(message: &str) {
        if let Some(dir) = CRASH_LOG_DIR.get() {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(dir.join("last_crash.txt"), message.as_bytes());
        }
        android_os::record_crash_log(message);
    }

    fn init_logger() {
        LOGGER_INIT.get_or_init(|| {
            let _ = log::set_logger(&LOGGER);
            log::set_max_level(log::LevelFilter::Info);

            std::panic::set_hook(Box::new(|info| {
                let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
                    *s
                } else if let Some(s) = info.payload().downcast_ref::<String>() {
                    s.as_str()
                } else {
                    "<non-string panic payload>"
                };
                let loc = info
                    .location()
                    .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                    .unwrap_or_else(|| "<unknown location>".to_string());
                let msg = format!("PANIC at {loc}: {payload}");
                let tag = CString::new("RecordLabs/Panic").expect("static tag");
                let text = CString::new(msg.replace('\0', " "))
                    .unwrap_or_else(|_| CString::new("PANIC").expect("static msg"));
                // SAFETY: Both `CString` pointers are NUL-terminated and live across the call.
                unsafe {
                    let _ = __android_log_write(ANDROID_LOG_ERROR, tag.as_ptr(), text.as_ptr());
                }
                persist_crash_log(&msg);
            }));
        });
    }

    fn jstring_to_string(env: &mut Env<'_>, s: &JString<'_>) -> String {
        if s.is_null() {
            return String::new();
        }
        s.mutf8_chars(env)
            .map(|c| c.to_str().into_owned())
            .unwrap_or_default()
    }

    #[unsafe(no_mangle)]
    pub fn android_main(app: AndroidApp) {
        init_logger();
        log::info!("Record Labs android_main starting");
        let data_dir = app
            .internal_data_path()
            .unwrap_or_else(|| PathBuf::from("/data/data/com.recordlabs.rust/files"));
        let _ = CRASH_LOG_DIR.set(data_dir.clone());
        let cache_dir = data_dir
            .parent()
            .map_or_else(|| data_dir.join("cache"), |p| p.join("cache"));
        rl_store::storage::set_android_storage_dirs(data_dir, cache_dir);
        iced_winit::set_android_app(app);
        iced_winit::set_android_ime_reset_hook(android_os::reset_ime_buffer);
        if let Some(msg) = rl_ui::icons::load_android_system_fallback_fonts() {
            log::info!("{msg}");
        }

        if let Err(err) = rl_ui::app::run_android_app() {
            let msg = format!("Record Labs Android event loop exited with error: {err:?}");
            log::error!("{msg}");
            persist_crash_log(&msg);
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeInitBridge<'local>(
        mut env: EnvUnowned<'local>,
        class: JClass<'local>,
        data_dir: JString<'local>,
        cache_dir: JString<'local>,
    ) {
        init_logger();
        env.with_env(|env| -> jni::errors::Result<()> {
            android_os::init_bridge(env, &class);
            let data = jstring_to_string(env, &data_dir);
            let cache = jstring_to_string(env, &cache_dir);
            if !data.trim().is_empty() && !cache.trim().is_empty() {
                let data_pb = PathBuf::from(data);
                let _ = CRASH_LOG_DIR.set(data_pb.clone());
                rl_store::storage::set_android_storage_dirs(data_pb, PathBuf::from(cache));
            }
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
        log::info!("Record Labs nativeInitBridge ready");
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnSafeInsetsChanged<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        top: jfloat,
        right: jfloat,
        bottom: jfloat,
        left: jfloat,
        ime_bottom: jfloat,
    ) {
        android_os::set_safe_insets(AndroidSafeInsets {
            top: top.max(0.0),
            right: right.max(0.0),
            bottom: bottom.max(0.0),
            left: left.max(0.0),
            ime_bottom: ime_bottom.max(0.0),
        });
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnWindowSizeDp<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        width_dp: jfloat,
        height_dp: jfloat,
    ) {
        android_os::set_initial_window_size_dp(width_dp, height_dp);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnMediaCommand<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        code: jint,
    ) {
        let cmd = match code {
            0 => MediaCommand::PlayPause,
            1 => MediaCommand::Play,
            2 => MediaCommand::Pause,
            3 => MediaCommand::Next,
            4 => MediaCommand::Previous,
            5 => MediaCommand::Stop,
            _ => return,
        };
        android_os::push_media_event(AndroidMediaEvent::Command(cmd));
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnSeekTo<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        pos_ms: jlong,
    ) {
        android_os::push_media_event(AndroidMediaEvent::SeekTo(pos_ms));
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnAudioFocusChanged<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        code: jint,
    ) {
        if let Some(focus) = AndroidAudioFocus::from_code(code) {
            android_os::push_media_event(AndroidMediaEvent::AudioFocus(focus));
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnAudioRouteChanged<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
    ) {
        android_os::push_media_event(AndroidMediaEvent::AudioRouteChanged);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnTaskRemoved<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
    ) {
        android_os::push_media_event(AndroidMediaEvent::TaskRemoved);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnBackPressed<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
    ) {
        android_os::push_media_event(AndroidMediaEvent::BackPressed);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnDisplayRefreshRate<
        'local,
    >(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        hz: jint,
    ) {
        android_os::set_display_refresh_hz(hz.max(30) as u32);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnHardwareProfile<'local>(
        mut env: EnvUnowned<'local>,
        _class: JClass<'local>,
        total_ram_mb: jint,
        cpu_cores: jint,
        is_low_ram: jint,
        media_perf_class: jint,
        soc_info: JString<'local>,
    ) {
        env.with_env(|env| -> jni::errors::Result<()> {
            let soc = jstring_to_string(env, &soc_info);
            let tier = android_os::set_hardware_profile(
                total_ram_mb.max(0) as u32,
                cpu_cores.max(1) as u32,
                is_low_ram != 0,
                media_perf_class.max(0) as u32,
                &soc,
            );
            log::info!(
                "Android graphics tier={tier:?} (ram={total_ram_mb}MB, cores={cpu_cores}, low_ram={}, mpc={media_perf_class}, soc={soc})",
                is_low_ram != 0
            );
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnQrScanned<'local>(
        mut env: EnvUnowned<'local>,
        _class: JClass<'local>,
        code: JString<'local>,
    ) {
        env.with_env(|env| -> jni::errors::Result<()> {
            let s = jstring_to_string(env, &code);
            if !s.trim().is_empty() {
                android_os::push_media_event(AndroidMediaEvent::QrScanned(s));
            }
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnGoogleLoginComplete<
        'local,
    >(
        mut env: EnvUnowned<'local>,
        _class: JClass<'local>,
        cookie: JString<'local>,
        visitor_data: JString<'local>,
        data_sync_id: JString<'local>,
    ) {
        env.with_env(|env| -> jni::errors::Result<()> {
            android_os::push_google_login_result(GoogleLoginResult {
                cookie: jstring_to_string(env, &cookie),
                visitor_data: jstring_to_string(env, &visitor_data),
                data_sync_id: jstring_to_string(env, &data_sync_id),
            });
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnDiscordOAuthCallback<
        'local,
    >(
        mut env: EnvUnowned<'local>,
        _class: JClass<'local>,
        code: JString<'local>,
        state: JString<'local>,
        error: JString<'local>,
        error_description: JString<'local>,
    ) {
        env.with_env(|env| -> jni::errors::Result<()> {
            android_os::push_discord_oauth_callback(DiscordOAuthCallback {
                code: jstring_to_string(env, &code),
                state: jstring_to_string(env, &state),
                error: jstring_to_string(env, &error),
                error_description: jstring_to_string(env, &error_description),
            });
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnPickerResult<'local>(
        mut env: EnvUnowned<'local>,
        _class: JClass<'local>,
        path: JString<'local>,
    ) {
        env.with_env(|env| -> jni::errors::Result<()> {
            let p = jstring_to_string(env, &path);
            let opt = (!p.trim().is_empty()).then(|| PathBuf::from(p));
            android_os::push_file_picker_result(opt);
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnImeCommit<'local>(
        mut env: EnvUnowned<'local>,
        _class: JClass<'local>,
        text: JString<'local>,
    ) {
        env.with_env(|env| -> jni::errors::Result<()> {
            let s = jstring_to_string(env, &text);
            if !s.is_empty() {
                iced_winit::push_android_ime_event(iced_winit::AndroidImeEvent::Commit(s));
            }
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnImeBackspace<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        count: jint,
    ) {
        if count > 0 {
            iced_winit::push_android_ime_event(iced_winit::AndroidImeEvent::Backspace(
                count as usize,
            ));
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnImeEnter<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
    ) {
        iced_winit::push_android_ime_event(iced_winit::AndroidImeEvent::Enter);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnCarPlayMediaId<'local>(
        mut env: EnvUnowned<'local>,
        _class: JClass<'local>,
        media_id: JString<'local>,
    ) {
        env.with_env(|env| -> jni::errors::Result<()> {
            let s = jstring_to_string(env, &media_id);
            if !s.trim().is_empty() {
                android_os::push_media_event(AndroidMediaEvent::PlayCarMediaId(s));
            }
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnCarPlaySearch<'local>(
        mut env: EnvUnowned<'local>,
        _class: JClass<'local>,
        query: JString<'local>,
    ) {
        env.with_env(|env| -> jni::errors::Result<()> {
            let s = jstring_to_string(env, &query);
            if !s.trim().is_empty() {
                android_os::push_media_event(AndroidMediaEvent::PlayCarSearch(s));
            }
            Ok(())
        })
        .resolve::<LogErrorAndDefault>();
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnCarSkipQueue<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        index: jint,
    ) {
        if index >= 0 {
            android_os::push_media_event(AndroidMediaEvent::SkipToQueueIndex(index as usize));
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_recordlabs_rust_RustBridge_nativeOnCarConnected<'local>(
        _env: EnvUnowned<'local>,
        _class: JClass<'local>,
        connected: jint,
    ) {
        android_os::push_media_event(AndroidMediaEvent::CarConnected(connected != 0));
    }
}
