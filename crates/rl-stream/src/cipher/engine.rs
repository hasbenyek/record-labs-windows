//! Pure-Rust embedded JavaScript engine (`boa_engine`) for YouTube `player.js` cipher execution.
//!
//! Fixes the broken desktop Deno template by porting the working export-injection and
//! validation logic from `CipherWebView.kt` and `CipherDeobfuscator.kt`.

use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::Duration;

use boa_engine::{Context, JsValue, Source};

use crate::cipher::extractor::{
    NFunctionInfo, SigFunctionInfo, analyze_player_js, build_deciphered_url, extract_n_param,
    parse_signature_cipher, replace_n_param,
};
use crate::cipher::player_js::PlayerJsFetcher;

const BROWSER_SHIM_JS: &str = r#"
var window = globalThis;
var self = globalThis;
if (typeof navigator === 'undefined') {
    var navigator = { userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/131.0.0.0' };
}
if (typeof location === 'undefined') {
    var location = { href: 'https://www.youtube.com/', hostname: 'www.youtube.com', protocol: 'https:' };
}
if (typeof document === 'undefined') {
    var document = {
        createElement: function() { return { style: {} }; },
        getElementsByTagName: function() { return []; },
        addEventListener: function() {},
        location: location
    };
}
if (typeof XMLHttpRequest === 'undefined') {
    var XMLHttpRequest = function() {};
}
if (typeof setTimeout === 'undefined') {
    var setTimeout = function() { return 0; };
    var clearTimeout = function() {};
}
"#;

const HARNESS_JS: &str = r#"
function __rl_validateNFunc() {
    var testInput = "KdrqFlzJXl9EcCwlmEy";
    if (typeof window._nTransformFunc === 'function') {
        try {
            var res = window._nTransformFunc(testInput);
            if (typeof res === 'string' && res !== testInput && res.length >= 5 && /^[a-zA-Z0-9_-]+$/.test(res)) {
                return true;
            }
        } catch (e) {}
        window._nTransformFunc = null;
    }
    var scanInput = "T2Xw3pWQ_Wk0xbOg";
    var keys = Object.getOwnPropertyNames(window);
    for (var i = 0; i < keys.length; i++) {
        try {
            var key = keys[i];
            if (key.indexOf("webkit") === 0 || key.indexOf("on") === 0 ||
                key === "_cipherSigFunc" || key === "_nTransformFunc" ||
                key === "window" || key === "self" || key === "__rl_validateNFunc" ||
                key === "__rl_deobfuscateSig" || key === "__rl_transformN") {
                continue;
            }
            var fn = window[key];
            if (typeof fn !== 'function' || fn.length !== 1) continue;
            var out = fn(scanInput);
            if (typeof out === 'string' && out !== scanInput && out.length >= 5 && /^[a-zA-Z0-9_-]+$/.test(out)) {
                window._nTransformFunc = fn;
                return true;
            }
        } catch (e) {}
    }
    return false;
}

function __rl_deobfuscateSig(sig, constantArg) {
    var fn = window._cipherSigFunc;
    if (typeof fn !== 'function') {
        throw new Error('Sig function not exported on window._cipherSigFunc');
    }
    var out = (fn.length === 1 || constantArg === null || constantArg === undefined)
        ? fn(sig)
        : fn(constantArg, sig);
    if (out === null || out === undefined) {
        throw new Error('Sig function returned null/undefined');
    }
    return String(out);
}

function __rl_transformN(nVal) {
    var fn = window._nTransformFunc;
    if (typeof fn !== 'function') {
        throw new Error('N-transform function not available');
    }
    var out = fn(nVal);
    if (out === null || out === undefined) {
        throw new Error('N-transform function returned null/undefined');
    }
    return String(out);
}
"#;

/// Builds the export-injected JS matching `CipherWebView.buildModifiedPlayerJsImpl`.
pub fn build_modified_player_js(
    player_js: &str,
    sig_info: Option<&SigFunctionInfo>,
    n_func_info: Option<&NFunctionInfo>,
) -> String {
    let mut exports = Vec::new();
    if let Some(sig) = sig_info {
        let name = &sig.name;
        if let Some(arg) = sig.constant_arg {
            exports.push(format!(
                "window._cipherSigFunc = typeof {name} !== 'undefined' ? function(s) {{ return {name}({arg}, s); }} : null;"
            ));
        } else {
            exports.push(format!(
                "window._cipherSigFunc = typeof {name} !== 'undefined' ? {name} : null;"
            ));
        }
    }
    if let Some(nf) = n_func_info {
        let name = &nf.name;
        let expr = match nf.array_index {
            Some(idx) => format!("{name}[{idx}]"),
            None => name.clone(),
        };
        exports.push(format!(
            "window._nTransformFunc = typeof {name} !== 'undefined' ? {expr} : null;"
        ));
    }

    if exports.is_empty() {
        return player_js.to_string();
    }
    let export_code = format!("; {}", exports.join(" "));
    if player_js.contains("})(_yt_player);") {
        player_js.replacen(
            "})(_yt_player);",
            &format!("{export_code} }})(_yt_player);"),
            1,
        )
    } else {
        format!("{player_js}\n{export_code}")
    }
}

/// Live Boa JS engine initialized with an exported `player.js` script.
pub struct CipherEngine {
    context: Context,
    sig_constant_arg: Option<i32>,
    n_available: bool,
}

impl CipherEngine {
    pub fn load(
        player_js: &str,
        sig_info: Option<&SigFunctionInfo>,
        n_func_info: Option<&NFunctionInfo>,
    ) -> Result<Self, String> {
        let mut context = Context::default();
        context
            .eval(Source::from_bytes(BROWSER_SHIM_JS.as_bytes()))
            .map_err(|e| format!("shim eval failed: {e}"))?;

        let modified = build_modified_player_js(player_js, sig_info, n_func_info);
        context
            .eval(Source::from_bytes(modified.as_bytes()))
            .map_err(|e| format!("player.js eval failed: {e}"))?;

        context
            .eval(Source::from_bytes(HARNESS_JS.as_bytes()))
            .map_err(|e| format!("harness eval failed: {e}"))?;

        let n_ok = context
            .eval(Source::from_bytes(b"__rl_validateNFunc()"))
            .map(|v| v.to_boolean())
            .unwrap_or(false);

        Ok(Self {
            context,
            sig_constant_arg: sig_info.and_then(|s| s.constant_arg),
            n_available: n_ok,
        })
    }

    pub fn n_function_available(&self) -> bool {
        self.n_available
    }

    pub fn deobfuscate_signature(&mut self, obfuscated_sig: &str) -> Result<String, String> {
        let sig_lit = serde_json::to_string(obfuscated_sig)
            .map_err(|e| format!("json escape failed: {e}"))?;
        let arg_lit = match self.sig_constant_arg {
            Some(v) => v.to_string(),
            None => "null".to_string(),
        };
        let call = format!("__rl_deobfuscateSig({sig_lit}, {arg_lit})");
        let val = self
            .context
            .eval(Source::from_bytes(call.as_bytes()))
            .map_err(|e| format!("sig eval failed: {e}"))?;
        js_value_to_string(&mut self.context, &val)
    }

    pub fn transform_n(&mut self, n_val: &str) -> Result<String, String> {
        if !self.n_available {
            return Err("N-transform function not discovered".into());
        }
        let n_lit = serde_json::to_string(n_val).map_err(|e| format!("json escape failed: {e}"))?;
        let call = format!("__rl_transformN({n_lit})");
        let val = self
            .context
            .eval(Source::from_bytes(call.as_bytes()))
            .map_err(|e| format!("n-transform eval failed: {e}"))?;
        js_value_to_string(&mut self.context, &val)
    }
}

fn js_value_to_string(ctx: &mut Context, val: &JsValue) -> Result<String, String> {
    val.to_string(ctx)
        .map_err(|e| format!("to_string failed: {e}"))?
        .to_std_string()
        .map_err(|e| format!("utf16 decode failed: {e}"))
}

enum CipherCmd {
    DeobfuscateStreamUrl {
        signature_cipher: String,
        reply: mpsc::Sender<Option<String>>,
    },
    TransformNParamInUrl {
        url: String,
        reply: mpsc::Sender<String>,
    },
}

/// Thread-safe lazily-initialized cipher deobfuscator backed by a dedicated JS worker thread.
/// Keeps `boa_engine::Context` (`!Send`) pinned to a single worker thread with zero `unsafe`.
pub struct CipherDeobfuscator {
    tx: Mutex<mpsc::Sender<CipherCmd>>,
}

impl Default for CipherDeobfuscator {
    fn default() -> Self {
        Self::new()
    }
}

impl CipherDeobfuscator {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<CipherCmd>();
        let spawn_res = thread::Builder::new()
            .name("record-labs-cipher-js".into())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || run_cipher_worker(rx));
        if spawn_res.is_err() {
            drop(tx.clone());
        }
        Self { tx: Mutex::new(tx) }
    }

    pub fn deobfuscate_stream_url(&self, signature_cipher: &str) -> Option<String> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let tx = self.tx.lock().ok()?.clone();
        tx.send(CipherCmd::DeobfuscateStreamUrl {
            signature_cipher: signature_cipher.to_string(),
            reply: reply_tx,
        })
        .ok()?;
        reply_rx.recv().ok()?
    }

    pub fn transform_n_param_in_url(&self, url: &str) -> String {
        if extract_n_param(url).is_none() {
            return url.to_string();
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        let Ok(tx) = self.tx.lock().map(|g| g.clone()) else {
            return url.to_string();
        };
        if tx
            .send(CipherCmd::TransformNParamInUrl {
                url: url.to_string(),
                reply: reply_tx,
            })
            .is_err()
        {
            return url.to_string();
        }
        reply_rx.recv().unwrap_or_else(|_| url.to_string())
    }
}

fn ensure_worker_engine<'a>(
    fetcher: &PlayerJsFetcher,
    engine: &'a mut Option<CipherEngine>,
    force_refresh: bool,
) -> Option<&'a mut CipherEngine> {
    if !force_refresh && engine.is_some() {
        return engine.as_mut();
    }
    let asset = fetcher.get_player_js(force_refresh)?;
    let analysis = analyze_player_js(&asset.script, Some(&asset.hash));
    let loaded = CipherEngine::load(
        &asset.script,
        analysis.sig_info.as_ref(),
        analysis.n_func_info.as_ref(),
    )
    .ok()?;
    *engine = Some(loaded);
    engine.as_mut()
}

fn trim_boa_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: `malloc_trim(0)` is thread-safe in glibc and releases unused Boa allocations.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetProcessHeap() -> *mut std::ffi::c_void;
            fn HeapCompact(h_heap: *mut std::ffi::c_void, dw_flags: u32) -> usize;
        }
        // SAFETY: `GetProcessHeap` returns the valid process default heap handle.
        unsafe {
            let heap = GetProcessHeap();
            if !heap.is_null() {
                let _ = HeapCompact(heap, 0);
            }
        }
    }
}

fn run_cipher_worker(rx: mpsc::Receiver<CipherCmd>) {
    const BOA_IDLE_UNLOAD: Duration = Duration::from_secs(8);
    let fetcher = PlayerJsFetcher::new();
    let mut engine: Option<CipherEngine> = None;

    loop {
        let cmd = if engine.is_some() {
            match rx.recv_timeout(BOA_IDLE_UNLOAD) {
                Ok(cmd) => cmd,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    engine = None;
                    fetcher.invalidate();
                    trim_boa_heap();
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            }
        };

        match cmd {
            CipherCmd::DeobfuscateStreamUrl {
                signature_cipher,
                reply,
            } => {
                let res = (|| {
                    let parsed = parse_signature_cipher(&signature_cipher)?;
                    let first = {
                        let eng = ensure_worker_engine(&fetcher, &mut engine, false)?;
                        eng.deobfuscate_signature(&parsed.s)
                    };
                    let sig = match first {
                        Ok(s) => s,
                        Err(_) => {
                            fetcher.invalidate();
                            engine = None;
                            let eng = ensure_worker_engine(&fetcher, &mut engine, true)?;
                            eng.deobfuscate_signature(&parsed.s).ok()?
                        }
                    };
                    Some(build_deciphered_url(&parsed.url, &parsed.sp, &sig))
                })();
                let _ = reply.send(res);
            }
            CipherCmd::TransformNParamInUrl { url, reply } => {
                let out = (|| {
                    let n_val = extract_n_param(&url)?;
                    let eng = ensure_worker_engine(&fetcher, &mut engine, false)?;
                    let transformed = eng.transform_n(&n_val).ok()?;
                    Some(replace_n_param(&url, &transformed))
                })()
                .unwrap_or(url);
                let _ = reply.send(out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executes_extracted_sig_and_n_inside_yt_player_iife() {
        let fake_js = r#"
var _yt_player = {};
(function(g) {
    var helpers = {
        rev: function(a) { a.reverse(); }
    };
    var xy = function(constArg, sig) {
        var chars = sig.split("");
        helpers.rev(chars);
        return String(constArg) + "_" + chars.join("");
    };
    var nArr = [function(n) {
        return "ok_" + n.split("").reverse().join("");
    }];
})(_yt_player);
"#;
        let sig_info = SigFunctionInfo {
            name: "xy".into(),
            constant_arg: Some(48),
        };
        let n_info = NFunctionInfo {
            name: "nArr".into(),
            array_index: Some(0),
        };
        let mut engine =
            CipherEngine::load(fake_js, Some(&sig_info), Some(&n_info)).expect("engine loads");
        assert!(engine.n_function_available());
        assert_eq!(
            engine.deobfuscate_signature("abcd").expect("sig"),
            "48_dcba"
        );
        assert_eq!(
            engine.transform_n("KdrqFlzJXl9EcCwlmEy").expect("n"),
            "ok_yEmlwCcE9lXJzlFqrdK"
        );
    }
}
