//! Pure Rust desktop audio player with `cpal 0.18` output (WASAPI / ALSA / CoreAudio),
//! independent tempo (`0.5..=2.0`) and pitch (`-12..=+12`), loudness normalization,
//! true overlapping dual-deck equal-power crossfade, and hardware-independent `media self-test`.

use std::collections::VecDeque;
use std::f32::consts::FRAC_PI_2;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use rl_core::playback_effects::normalization_gain;
use serde::{Deserialize, Serialize};

use crate::decoder::{AudioDecoder, AudioSource, decode_audio_to_8khz_mono, synthesize_test_wav};
use crate::dsp::{AudioTuning, TempoPitchDsp, apply_gain_and_soft_clip, effective_volume};
use crate::microphone::{MicDeviceInfo, PcmCollector, list_input_devices};

const MIX_BLOCK_FRAMES: usize = 512;
#[cfg_attr(target_os = "android", allow(dead_code))]
const RING_CAPACITY_SAMPLES: usize = 48_000 * 2; // 1.0 s stereo buffer @ 48 kHz

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackStatus {
    Idle,
    Buffering,
    Playing,
    Paused,
    Ended,
    Error,
}

/// Snapshot matching Windows/Linux desktop media state contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackSnapshot {
    pub status: PlaybackStatus,
    pub is_playing: bool,
    pub is_ready: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub volume: f32,
    pub tempo: f32,
    pub pitch_semitones: i32,
    pub crossfade_seconds: i32,
    pub normalize_volume: bool,
    pub output_sample_rate: u32,
    pub crossfade_active: bool,
    pub ended: bool,
    pub last_error: Option<String>,
    #[serde(default)]
    pub auto_advance_count: u64,
    #[serde(default)]
    pub active_track_id: Option<String>,
}

impl Default for PlaybackSnapshot {
    fn default() -> Self {
        Self {
            status: PlaybackStatus::Idle,
            is_playing: false,
            is_ready: false,
            position_ms: 0,
            duration_ms: 0,
            volume: 1.0,
            tempo: 1.0,
            pitch_semitones: 0,
            crossfade_seconds: 0,
            normalize_volume: false,
            output_sample_rate: 48_000,
            crossfade_active: false,
            ended: false,
            last_error: None,
            auto_advance_count: 0,
            active_track_id: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TrackRequest {
    pub source: AudioSource,
    pub loudness_db: Option<f64>,
    pub start_position_ms: i64,
    pub track_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSelfTestReport {
    pub ok: bool,
    pub output_devices: Vec<String>,
    pub input_devices: Vec<MicDeviceInfo>,
    pub default_output_rate: Option<u32>,
    pub decoded_frames_a: usize,
    pub decoded_frames_b: usize,
    pub dsp_output_frames: usize,
    pub crossfade_mix_frames: usize,
    pub crossfade_peak: f32,
    pub crossfade_rms: f32,
    pub alignment_8khz_samples: usize,
    pub mic_collector_samples: usize,
}

/// Lock-free single-producer/single-consumer ring buffer for glitch-free audio output callbacks.
struct AtomicRingFifo {
    buf: Vec<AtomicU32>,
    cap: usize,
    read_idx: AtomicU64,
    write_idx: AtomicU64,
    read_floor: AtomicU64,
}

impl AtomicRingFifo {
    fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        let mut buf = Vec::with_capacity(cap);
        for _ in 0..cap {
            buf.push(AtomicU32::new(0.0_f32.to_bits()));
        }
        Self {
            buf,
            cap,
            read_idx: AtomicU64::new(0),
            write_idx: AtomicU64::new(0),
            read_floor: AtomicU64::new(0),
        }
    }

    fn read_pos(&self) -> u64 {
        self.read_idx
            .load(Ordering::Acquire)
            .max(self.read_floor.load(Ordering::Acquire))
    }

    fn write_pos(&self) -> u64 {
        self.write_idx.load(Ordering::Acquire)
    }

    fn len(&self) -> usize {
        let w = self.write_pos();
        let r = self.read_pos();
        usize::try_from(w.saturating_sub(r)).unwrap_or(self.cap)
    }

    #[allow(dead_code)]
    fn available_write(&self) -> usize {
        self.cap.saturating_sub(self.len())
    }

    fn push_slice(&self, data: &[f32]) {
        let mut w = self.write_idx.load(Ordering::Relaxed);
        let r = self
            .read_idx
            .load(Ordering::Acquire)
            .max(self.read_floor.load(Ordering::Acquire));
        let used = usize::try_from(w.saturating_sub(r)).unwrap_or(self.cap);
        let room = self.cap.saturating_sub(used);
        let count = data.len().min(room);
        for &s in &data[..count] {
            let slot = (w as usize) % self.cap;
            self.buf[slot].store(s.to_bits(), Ordering::Relaxed);
            w = w.wrapping_add(1);
        }
        self.write_idx.store(w, Ordering::Release);
    }

    fn pop_into(&self, dst: &mut [f32]) {
        let w = self.write_idx.load(Ordering::Acquire);
        let floor = self.read_floor.load(Ordering::Acquire);
        let mut r = self.read_idx.load(Ordering::Relaxed).max(floor).min(w);
        for slot in dst {
            if r < w {
                let idx = (r as usize) % self.cap;
                *slot = f32::from_bits(self.buf[idx].load(Ordering::Relaxed));
                r = r.wrapping_add(1);
            } else {
                *slot = 0.0;
            }
        }
        self.read_idx.store(r, Ordering::Release);
    }

    fn clear(&self) {
        let w = self.write_idx.load(Ordering::Relaxed);
        self.read_floor.store(w, Ordering::Release);
    }
}

struct Deck {
    decoder: AudioDecoder,
    dsp: TempoPitchDsp,
    out_rate: u32,
    loudness_db: Option<f64>,
    fifo: VecDeque<f32>,
    position_ms: i64,
    duration_ms: i64,
    eof: bool,
}

impl Deck {
    fn open(req: &TrackRequest, out_rate: u32, tuning: AudioTuning) -> Result<Self, String> {
        let mut decoder = AudioDecoder::open(&req.source)?;
        if req.start_position_ms > 0 {
            let _ = decoder.seek_ms(req.start_position_ms);
        }
        let in_rate = decoder.sample_rate();
        let mut dsp = TempoPitchDsp::new(in_rate, out_rate);
        dsp.set_tuning(tuning.tempo, tuning.pitch_semitones);
        Ok(Self {
            duration_ms: decoder.duration_ms(),
            position_ms: decoder.position_ms(),
            decoder,
            dsp,
            out_rate,
            loudness_db: req.loudness_db,
            fifo: VecDeque::with_capacity(MIX_BLOCK_FRAMES * 4),
            eof: false,
        })
    }

    fn set_tuning(&mut self, tuning: AudioTuning) {
        self.dsp.set_tuning(tuning.tempo, tuning.pitch_semitones);
    }

    fn seek_ms(&mut self, target_ms: i64) -> Result<i64, String> {
        let pos = self.decoder.seek_ms(target_ms)?;
        self.dsp.reset();
        self.fifo.clear();
        self.eof = false;
        self.position_ms = pos;
        Ok(pos)
    }

    fn fill_block(&mut self, wanted_frames: usize, out: &mut Vec<f32>) {
        out.clear();
        let wanted_samples = wanted_frames * 2;
        while self.fifo.len() < wanted_samples && !self.eof {
            match self.decoder.next_stereo_f32() {
                Ok(Some(chunk)) => {
                    self.dsp.set_sample_rates(chunk.sample_rate, self.out_rate);
                    let processed = self.dsp.process(&chunk.stereo_f32);
                    self.fifo.extend(processed);
                    self.position_ms = chunk.position_ms;
                }
                Ok(None) | Err(_) => {
                    self.eof = true;
                    break;
                }
            }
        }
        out.reserve(wanted_samples);
        for _ in 0..wanted_samples {
            out.push(self.fifo.pop_front().unwrap_or(0.0));
        }
    }

    fn is_drained(&self) -> bool {
        self.eof && self.fifo.is_empty()
    }
}

/// Mixes `primary` and optional overlapping `secondary` deck using equal-power crossfade gains,
/// per-deck loudness normalization, and additive soft-clipping (`tanh` knee above `0.95`).
pub fn mix_dual_deck_block(
    primary: &[f32],
    secondary: Option<&[f32]>,
    crossfade_progress: f32,
    user_volume: f32,
    normalize_volume: bool,
    primary_loudness_db: Option<f64>,
    secondary_loudness_db: Option<f64>,
) -> Vec<f32> {
    let norm_a = normalization_gain(normalize_volume, primary_loudness_db);
    let p = crossfade_progress.clamp(0.0, 1.0);
    let mut mixed = Vec::with_capacity(primary.len());

    if let Some(sec) = secondary {
        let norm_b = normalization_gain(normalize_volume, secondary_loudness_db);
        let gain_a = (p * FRAC_PI_2).cos() * norm_a;
        let gain_b = (p * FRAC_PI_2).sin() * norm_b;
        let len = primary.len().max(sec.len());
        for i in 0..len {
            let a = primary.get(i).copied().unwrap_or(0.0);
            let b = sec.get(i).copied().unwrap_or(0.0);
            mixed.push(a * gain_a + b * gain_b);
        }
    } else {
        for &a in primary {
            mixed.push(a * norm_a);
        }
    }

    apply_gain_and_soft_clip(&mut mixed, user_volume.clamp(0.0, 1.0));
    mixed
}

enum PlayerCommand {
    Load(TrackRequest),
    Stop,
    CrossfadeTo(TrackRequest),
    QueueNext(Option<TrackRequest>),
    Play,
    Pause,
    SeekMs(i64),
    SetVolume(f32),
    SetTuning(AudioTuning),
    SetNormalizeVolume(bool),
    SetCrossfadeSeconds(i32),
    Shutdown,
}

fn fill_output_f32_gated(ring: &AtomicRingFifo, playing_gate: &AtomicBool, dst: &mut [f32]) {
    if !playing_gate.load(Ordering::Acquire) {
        dst.fill(0.0);
        return;
    }
    ring.pop_into(dst);
}

fn compute_heard_position_ms(
    decoder_pos_ms: i64,
    buffered_out_samples: usize,
    dsp_buffered_source_ms: f64,
    out_rate: u32,
    tempo: f32,
) -> i64 {
    let buffered_out_frames = buffered_out_samples / 2;
    let buffered_out_ms = (buffered_out_frames as f64) * 1_000.0 / f64::from(out_rate.max(8_000));
    let buffered_source_ms =
        (buffered_out_ms * f64::from(tempo.clamp(0.5, 2.0))) + dsp_buffered_source_ms.max(0.0);
    decoder_pos_ms
        .saturating_sub(buffered_source_ms.round() as i64)
        .max(0)
}

struct PendingTrackSwitch {
    boundary_sample_idx: u64,
    track_id: Option<String>,
    duration_ms: i64,
    prev_duration_ms: i64,
}

/// Pure Rust dual-deck desktop audio player backed by `cpal` (or headless ring sink in tests).
pub struct AudioPlayer {
    tx: Sender<PlayerCommand>,
    snapshot: Arc<Mutex<PlaybackSnapshot>>,
    playing_gate: Arc<AtomicBool>,
    duck_gain_bits: Arc<AtomicU32>,
    stream_needs_reopen: Arc<AtomicBool>,
    _stream: Option<Stream>,
    worker: Option<JoinHandle<()>>,
}

impl AudioPlayer {
    /// Starts the player engine, opening the default `cpal` output stream when available.
    pub fn start() -> Self {
        let playing_gate = Arc::new(AtomicBool::new(false));
        let duck_gain_bits = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let stream_needs_reopen = Arc::new(AtomicBool::new(false));

        #[cfg(target_os = "android")]
        let (stream, out_rate, ring) = {
            let rate = 48_000_u32;
            let ring = Arc::new(AtomicRingFifo::new((rate as usize) * 2));
            let ring_keeper = Arc::clone(&ring);
            let gate_keeper = Arc::clone(&playing_gate);
            let reopen_keeper = Arc::clone(&stream_needs_reopen);
            let _ = thread::Builder::new()
                .name("rl-android-audio".to_string())
                .spawn(move || {
                    let mut active_stream = open_output_stream_into_ring(
                        rate,
                        &ring_keeper,
                        &gate_keeper,
                        &reopen_keeper,
                    )
                    .ok();
                    loop {
                        thread::sleep(Duration::from_millis(80));
                        if reopen_keeper.swap(false, Ordering::AcqRel) || active_stream.is_none() {
                            drop(active_stream.take());
                            thread::sleep(Duration::from_millis(60));
                            active_stream = open_output_stream_into_ring(
                                rate,
                                &ring_keeper,
                                &gate_keeper,
                                &reopen_keeper,
                            )
                            .ok();
                        }
                    }
                });
            (None, rate, ring)
        };

        #[cfg(not(target_os = "android"))]
        let (stream, out_rate, ring) =
            match open_output_stream(Arc::clone(&playing_gate), Arc::clone(&stream_needs_reopen)) {
                Ok((s, rate, fifo)) => (Some(s), rate, fifo),
                Err(_) => (
                    None,
                    48_000,
                    Arc::new(AtomicRingFifo::new(RING_CAPACITY_SAMPLES)),
                ),
            };
        Self::start_with_sink(
            stream,
            out_rate,
            ring,
            playing_gate,
            duck_gain_bits,
            stream_needs_reopen,
            true,
        )
    }

    /// Starts a headless instance with no hardware audio device (used by tests & CI).
    pub fn start_headless(sample_rate: u32) -> Self {
        let rate = sample_rate.max(8_000);
        let cap = (rate as usize) * 2;
        let ring = Arc::new(AtomicRingFifo::new(cap));
        let playing_gate = Arc::new(AtomicBool::new(false));
        let duck_gain_bits = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let stream_needs_reopen = Arc::new(AtomicBool::new(false));
        Self::start_with_sink(
            None,
            rate,
            ring,
            playing_gate,
            duck_gain_bits,
            stream_needs_reopen,
            false,
        )
    }

    fn start_with_sink(
        stream: Option<Stream>,
        out_rate: u32,
        ring: Arc<AtomicRingFifo>,
        playing_gate: Arc<AtomicBool>,
        duck_gain_bits: Arc<AtomicU32>,
        stream_needs_reopen: Arc<AtomicBool>,
        realtime_pacing: bool,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let initial = PlaybackSnapshot {
            output_sample_rate: out_rate,
            ..Default::default()
        };
        let snapshot = Arc::new(Mutex::new(initial));
        let snap_clone = Arc::clone(&snapshot);
        let gate_clone = Arc::clone(&playing_gate);
        let duck_clone = Arc::clone(&duck_gain_bits);

        let worker = thread::Builder::new()
            .name("rl-audio-mixer".into())
            .spawn(move || {
                run_mixer_loop(
                    rx,
                    out_rate,
                    ring,
                    gate_clone,
                    duck_clone,
                    snap_clone,
                    realtime_pacing,
                );
            })
            .expect("spawn rl-audio-mixer");

        Self {
            tx,
            snapshot,
            playing_gate,
            duck_gain_bits,
            stream_needs_reopen,
            _stream: stream,
            worker: Some(worker),
        }
    }

    /// Adjusts temporary output attenuation (`0.0..=1.0`, e.g. Android audio focus ducking)
    /// without altering the user's configured volume slider.
    pub fn set_duck_gain(&self, gain: f32) {
        self.duck_gain_bits
            .store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Release);
    }

    /// Requests re-opening the active hardware audio output stream (e.g. after route switch).
    pub fn request_stream_reopen(&self) {
        self.stream_needs_reopen.store(true, Ordering::Release);
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        self.snapshot.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn load(&self, req: TrackRequest) {
        self.playing_gate.store(false, Ordering::Release);
        let _ = self.tx.send(PlayerCommand::Load(req));
    }

    pub fn stop(&self) {
        self.playing_gate.store(false, Ordering::Release);
        let _ = self.tx.send(PlayerCommand::Stop);
    }

    pub fn crossfade_to(&self, req: TrackRequest) {
        let _ = self.tx.send(PlayerCommand::CrossfadeTo(req));
    }

    pub fn queue_next(&self, req: Option<TrackRequest>) {
        let _ = self.tx.send(PlayerCommand::QueueNext(req));
    }

    pub fn play(&self) {
        let _ = self.tx.send(PlayerCommand::Play);
    }

    pub fn pause(&self) {
        self.playing_gate.store(false, Ordering::Release);
        let _ = self.tx.send(PlayerCommand::Pause);
    }

    pub fn seek_ms(&self, ms: i64) {
        let _ = self.tx.send(PlayerCommand::SeekMs(ms));
    }

    pub fn set_volume(&self, volume: f32) {
        let clamped = volume.clamp(0.0, 1.0);
        if let Ok(mut snap) = self.snapshot.lock() {
            snap.volume = clamped;
        }
        let _ = self.tx.send(PlayerCommand::SetVolume(clamped));
    }

    pub fn set_tuning(&self, tempo: f32, pitch_semitones: i32) {
        let _ = self.tx.send(PlayerCommand::SetTuning(AudioTuning::clamped(
            tempo,
            pitch_semitones,
        )));
    }

    pub fn set_normalize_volume(&self, normalize: bool) {
        let _ = self.tx.send(PlayerCommand::SetNormalizeVolume(normalize));
    }

    pub fn set_crossfade_seconds(&self, seconds: i32) {
        let _ = self
            .tx
            .send(PlayerCommand::SetCrossfadeSeconds(seconds.clamp(0, 15)));
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.playing_gate.store(false, Ordering::Release);
        let _ = self.tx.send(PlayerCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn run_mixer_loop(
    rx: Receiver<PlayerCommand>,
    out_rate: u32,
    ring: Arc<AtomicRingFifo>,
    playing_gate: Arc<AtomicBool>,
    duck_gain_bits: Arc<AtomicU32>,
    snapshot: Arc<Mutex<PlaybackSnapshot>>,
    realtime_pacing: bool,
) {
    let mut state = PlaybackSnapshot {
        output_sample_rate: out_rate,
        ..Default::default()
    };
    let mut primary: Option<Deck> = None;
    let mut secondary: Option<Deck> = None;
    let mut next_queued: Option<TrackRequest> = None;
    let mut secondary_track_id: Option<String> = None;
    let mut secondary_from_queue = false;
    let mut crossfade_elapsed_frames: usize = 0;
    let mut crossfade_total_frames: usize = 0;
    let mut draining_to_end = false;
    let mut pending_switches: VecDeque<PendingTrackSwitch> = VecDeque::new();
    let mut buf_a = Vec::with_capacity(MIX_BLOCK_FRAMES * 2);
    let mut buf_b = Vec::with_capacity(MIX_BLOCK_FRAMES * 2);
    let target_ring_samples = ((out_rate as usize) * 2 / 4).clamp(
        MIX_BLOCK_FRAMES * 4,
        ring.cap.saturating_sub(MIX_BLOCK_FRAMES * 2),
    );

    let mut pending_cmd: Option<PlayerCommand> = None;

    loop {
        loop {
            let incoming = if let Some(cmd) = pending_cmd.take() {
                Ok(cmd)
            } else {
                rx.try_recv()
            };
            match incoming {
                Ok(PlayerCommand::Shutdown) | Err(TryRecvError::Disconnected) => {
                    playing_gate.store(false, Ordering::Release);
                    return;
                }
                Err(TryRecvError::Empty) => break,
                Ok(cmd) => match cmd {
                    PlayerCommand::Load(mut req) => {
                        let mut stop_instead = false;
                        while let Ok(next_cmd) = rx.try_recv() {
                            match next_cmd {
                                PlayerCommand::Load(newer) => req = newer,
                                PlayerCommand::Stop => {
                                    stop_instead = true;
                                }
                                PlayerCommand::Shutdown => {
                                    playing_gate.store(false, Ordering::Release);
                                    return;
                                }
                                other => {
                                    pending_cmd = Some(other);
                                    break;
                                }
                            }
                        }
                        if stop_instead {
                            pending_cmd = Some(PlayerCommand::Stop);
                            continue;
                        }
                        playing_gate.store(false, Ordering::Release);
                        secondary = None;
                        next_queued = None;
                        secondary_track_id = None;
                        secondary_from_queue = false;
                        crossfade_elapsed_frames = 0;
                        crossfade_total_frames = 0;
                        draining_to_end = false;
                        pending_switches.clear();
                        state.position_ms = 0;
                        state.duration_ms = 0;
                        state.is_ready = false;
                        state.is_playing = false;
                        state.ended = false;
                        state.crossfade_active = false;
                        state.active_track_id = req.track_id.clone();
                        state.status = PlaybackStatus::Buffering;
                        state.last_error = None;
                        ring.clear();
                        if let Ok(mut guard) = snapshot.lock() {
                            *guard = state.clone();
                        }
                        let tuning = AudioTuning::clamped(state.tempo, state.pitch_semitones);
                        match Deck::open(&req, out_rate, tuning) {
                            Ok(mut deck) => {
                                deck.dsp
                                    .set_sample_rates(deck.decoder.sample_rate(), out_rate);
                                state.position_ms = deck.position_ms;
                                state.duration_ms = deck.duration_ms;
                                state.is_ready = true;
                                state.is_playing = true;
                                state.status = PlaybackStatus::Playing;
                                primary = Some(deck);
                                playing_gate.store(true, Ordering::Release);
                            }
                            Err(err) => {
                                primary = None;
                                state.is_ready = false;
                                state.is_playing = false;
                                state.status = PlaybackStatus::Error;
                                state.last_error = Some(err);
                                playing_gate.store(false, Ordering::Release);
                            }
                        }
                    }
                    PlayerCommand::Stop => {
                        playing_gate.store(false, Ordering::Release);
                        primary = None;
                        secondary = None;
                        next_queued = None;
                        secondary_track_id = None;
                        secondary_from_queue = false;
                        crossfade_elapsed_frames = 0;
                        crossfade_total_frames = 0;
                        draining_to_end = false;
                        pending_switches.clear();
                        state.position_ms = 0;
                        state.duration_ms = 0;
                        state.is_ready = false;
                        state.is_playing = false;
                        state.ended = false;
                        state.crossfade_active = false;
                        state.active_track_id = None;
                        state.status = PlaybackStatus::Idle;
                        state.last_error = None;
                        ring.clear();
                        if let Ok(mut guard) = snapshot.lock() {
                            *guard = state.clone();
                        }
                    }
                    PlayerCommand::CrossfadeTo(req) => {
                        let tuning = AudioTuning::clamped(state.tempo, state.pitch_semitones);
                        if primary.is_some() && state.crossfade_seconds > 0 {
                            match Deck::open(&req, out_rate, tuning) {
                                Ok(mut deck) => {
                                    deck.dsp
                                        .set_sample_rates(deck.decoder.sample_rate(), out_rate);
                                    crossfade_elapsed_frames = 0;
                                    crossfade_total_frames =
                                        (usize::try_from(state.crossfade_seconds)
                                            .unwrap_or(1)
                                            .max(1))
                                        .saturating_mul(out_rate as usize);
                                    draining_to_end = false;
                                    secondary = Some(deck);
                                    secondary_track_id = req.track_id.clone();
                                    secondary_from_queue = false;
                                    state.crossfade_active = true;
                                    state.is_playing = true;
                                    state.status = PlaybackStatus::Playing;
                                    playing_gate.store(true, Ordering::Release);
                                }
                                Err(err) => {
                                    state.last_error = Some(err);
                                }
                            }
                        } else if let Ok(mut deck) = Deck::open(&req, out_rate, tuning) {
                            deck.dsp
                                .set_sample_rates(deck.decoder.sample_rate(), out_rate);
                            draining_to_end = false;
                            pending_switches.clear();
                            ring.clear();
                            state.position_ms = deck.position_ms;
                            state.duration_ms = deck.duration_ms;
                            state.is_ready = true;
                            state.is_playing = true;
                            state.ended = false;
                            state.active_track_id = req.track_id.clone();
                            secondary_track_id = None;
                            secondary_from_queue = false;
                            state.status = PlaybackStatus::Playing;
                            primary = Some(deck);
                            playing_gate.store(true, Ordering::Release);
                        }
                    }
                    PlayerCommand::QueueNext(opt_req) => next_queued = opt_req,
                    PlayerCommand::Play => {
                        if primary.is_some() {
                            state.is_playing = true;
                            state.ended = false;
                            state.status = PlaybackStatus::Playing;
                            playing_gate.store(true, Ordering::Release);
                        }
                    }
                    PlayerCommand::Pause => {
                        if primary.is_some() {
                            state.is_playing = false;
                            state.status = PlaybackStatus::Paused;
                        }
                        playing_gate.store(false, Ordering::Release);
                    }
                    PlayerCommand::SeekMs(ms) => {
                        if let Some(deck) = primary.as_mut() {
                            let was_playing = state.is_playing;
                            playing_gate.store(false, Ordering::Release);
                            match deck.seek_ms(ms) {
                                Ok(pos) => {
                                    state.position_ms = pos;
                                    state.ended = false;
                                    draining_to_end = false;
                                    pending_switches.clear();
                                    ring.clear();
                                }
                                Err(err) => state.last_error = Some(err),
                            }
                            playing_gate.store(was_playing, Ordering::Release);
                        }
                    }
                    PlayerCommand::SetVolume(vol) => state.volume = vol.clamp(0.0, 1.0),
                    PlayerCommand::SetTuning(tuning) => {
                        state.tempo = tuning.tempo;
                        state.pitch_semitones = tuning.pitch_semitones;
                        if let Some(d) = primary.as_mut() {
                            d.set_tuning(tuning);
                        }
                        if let Some(d) = secondary.as_mut() {
                            d.set_tuning(tuning);
                        }
                    }
                    PlayerCommand::SetNormalizeVolume(norm) => state.normalize_volume = norm,
                    PlayerCommand::SetCrossfadeSeconds(secs) => state.crossfade_seconds = secs,
                    PlayerCommand::Shutdown => {
                        playing_gate.store(false, Ordering::Release);
                        return;
                    }
                },
            }
        }

        let r_pos = ring.read_pos();
        while let Some(front) = pending_switches.front() {
            if front.boundary_sample_idx <= r_pos {
                if let Some(committed) = pending_switches.pop_front() {
                    state.active_track_id = committed.track_id;
                    state.duration_ms = committed.duration_ms;
                    state.auto_advance_count = state.auto_advance_count.saturating_add(1);
                }
            } else {
                break;
            }
        }

        if draining_to_end && (!realtime_pacing || ring.len() == 0) {
            draining_to_end = false;
            primary = None;
            state.is_playing = false;
            state.ended = true;
            state.status = PlaybackStatus::Ended;
            playing_gate.store(false, Ordering::Release);
        }

        let need_more = ring.len() < target_ring_samples;

        let mut did_decode_work = false;
        if state.is_playing && !draining_to_end && need_more {
            did_decode_work = true;
            // Trigger automatic queued track crossfade when approaching end of current track.
            if secondary.is_none()
                && state.crossfade_seconds > 0
                && let Some(deck_a) = primary.as_ref()
                && let Some(queued) = next_queued.as_ref()
                && deck_a.duration_ms > 0
            {
                let raw_fade_ms = i64::from(state.crossfade_seconds).saturating_mul(1_000);
                let fade_ms = raw_fade_ms.min(deck_a.duration_ms / 3).max(200);
                if deck_a.duration_ms - deck_a.position_ms <= fade_ms {
                    let tuning = AudioTuning::clamped(state.tempo, state.pitch_semitones);
                    if let Ok(mut next_deck) = Deck::open(queued, out_rate, tuning) {
                        next_deck
                            .dsp
                            .set_sample_rates(next_deck.decoder.sample_rate(), out_rate);
                        crossfade_elapsed_frames = 0;
                        crossfade_total_frames = ((u64::try_from(fade_ms).unwrap_or(1_000)
                            * u64::from(out_rate))
                            / 1_000)
                            .max(1) as usize;
                        secondary_track_id = queued.track_id.clone();
                        secondary_from_queue = true;
                        secondary = Some(next_deck);
                        next_queued = None;
                        state.crossfade_active = true;
                    }
                }
            }

            if let Some(deck_a) = primary.as_mut() {
                deck_a.fill_block(MIX_BLOCK_FRAMES, &mut buf_a);
                state.duration_ms = deck_a.duration_ms;

                let (sec_slice, sec_loudness, progress) = if let Some(deck_b) = secondary.as_mut() {
                    deck_b.fill_block(MIX_BLOCK_FRAMES, &mut buf_b);
                    let denom = crossfade_total_frames.max(1) as f32;
                    let prog = (crossfade_elapsed_frames as f32 / denom).clamp(0.0, 1.0);
                    crossfade_elapsed_frames =
                        crossfade_elapsed_frames.saturating_add(MIX_BLOCK_FRAMES);
                    (Some(buf_b.as_slice()), deck_b.loudness_db, prog)
                } else {
                    (None, None, 0.0)
                };

                let duck_gain =
                    f32::from_bits(duck_gain_bits.load(Ordering::Acquire)).clamp(0.0, 1.0);
                let mixed = mix_dual_deck_block(
                    &buf_a,
                    sec_slice,
                    progress,
                    (state.volume * duck_gain).clamp(0.0, 1.0),
                    state.normalize_volume,
                    deck_a.loudness_db,
                    sec_loudness,
                );
                ring.push_slice(&mixed);

                if secondary.is_some()
                    && (crossfade_elapsed_frames >= crossfade_total_frames || deck_a.is_drained())
                {
                    primary = secondary.take();
                    secondary = None;
                    state.crossfade_active = false;
                    state.active_track_id = secondary_track_id.take();
                    if secondary_from_queue {
                        state.auto_advance_count = state.auto_advance_count.saturating_add(1);
                        secondary_from_queue = false;
                    }
                    if let Some(promoted) = primary.as_ref() {
                        state.duration_ms = promoted.duration_ms;
                    }
                } else if deck_a.is_drained() {
                    if let Some(queued) = next_queued.take() {
                        let tuning = AudioTuning::clamped(state.tempo, state.pitch_semitones);
                        match Deck::open(&queued, out_rate, tuning) {
                            Ok(mut deck) => {
                                deck.dsp
                                    .set_sample_rates(deck.decoder.sample_rate(), out_rate);
                                if realtime_pacing && ring.len() > 0 {
                                    pending_switches.push_back(PendingTrackSwitch {
                                        boundary_sample_idx: ring.write_pos(),
                                        track_id: queued.track_id.clone(),
                                        duration_ms: deck.duration_ms,
                                        prev_duration_ms: state.duration_ms.max(deck_a.position_ms),
                                    });
                                } else {
                                    state.position_ms = deck.position_ms;
                                    state.duration_ms = deck.duration_ms;
                                    state.active_track_id = queued.track_id.clone();
                                    state.auto_advance_count =
                                        state.auto_advance_count.saturating_add(1);
                                }
                                primary = Some(deck);
                            }
                            Err(err) => {
                                primary = None;
                                state.is_playing = false;
                                state.status = PlaybackStatus::Error;
                                state.last_error = Some(err);
                                playing_gate.store(false, Ordering::Release);
                            }
                        }
                    } else if realtime_pacing && ring.len() > 0 {
                        draining_to_end = true;
                    } else {
                        primary = None;
                        state.is_playing = false;
                        state.ended = true;
                        state.status = PlaybackStatus::Ended;
                        playing_gate.store(false, Ordering::Release);
                    }
                }
            } else {
                state.is_playing = false;
                playing_gate.store(false, Ordering::Release);
            }
        }

        if let Some(front) = pending_switches.front() {
            let rem_samples =
                usize::try_from(front.boundary_sample_idx.saturating_sub(ring.read_pos()))
                    .unwrap_or(0);
            state.position_ms = compute_heard_position_ms(
                front.prev_duration_ms,
                rem_samples,
                0.0,
                out_rate,
                state.tempo,
            );
        } else if let Some(deck_a) = primary.as_ref() {
            let buffered_out_samples = ring.len().saturating_add(deck_a.fifo.len());
            state.position_ms = compute_heard_position_ms(
                deck_a.position_ms,
                buffered_out_samples,
                deck_a.dsp.buffered_source_ms(),
                out_rate,
                state.tempo,
            );
            state.duration_ms = deck_a.duration_ms;
        }

        if let Ok(mut guard) = snapshot.lock() {
            *guard = state.clone();
        }

        if !did_decode_work {
            if realtime_pacing && !state.is_playing {
                match rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(cmd) => pending_cmd = Some(cmd),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        playing_gate.store(false, Ordering::Release);
                        return;
                    }
                }
            } else if realtime_pacing {
                thread::sleep(Duration::from_millis(10));
            } else {
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn preferred_linux_buffer_size(
    sample_rate: u32,
    supported: cpal::SupportedBufferSize,
) -> Option<cpal::BufferSize> {
    let target = (sample_rate / 50).clamp(256, 2048);
    match supported {
        cpal::SupportedBufferSize::Range { min, max } => {
            Some(cpal::BufferSize::Fixed(target.clamp(min, max)))
        }
        cpal::SupportedBufferSize::Unknown => Some(cpal::BufferSize::Fixed(target)),
    }
}

fn build_output_stream_for_config(
    device: &cpal::Device,
    sample_format: SampleFormat,
    config: StreamConfig,
    ring: &Arc<AtomicRingFifo>,
    playing_gate: &Arc<AtomicBool>,
    stream_needs_reopen: &Arc<AtomicBool>,
) -> Result<Stream, String> {
    let channels = usize::from(config.channels.max(1));
    let err_flag = Arc::clone(stream_needs_reopen);
    let err_cb = move |_err: cpal::Error| {
        err_flag.store(true, Ordering::Release);
    };
    let ring_cb = Arc::clone(ring);
    let playing_cb = Arc::clone(playing_gate);
    let mut scratch_f32 = Vec::new();
    let mut scratch_i16 = Vec::new();
    let mut scratch_u16 = Vec::new();
    match sample_format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |data: &mut [f32], _| {
                if channels == 2 {
                    fill_output_f32_gated(&ring_cb, &playing_cb, data);
                } else if !playing_cb.load(Ordering::Acquire) {
                    data.fill(0.0);
                } else {
                    let frames = data.len() / channels;
                    scratch_f32.resize(frames * 2, 0.0);
                    ring_cb.pop_into(&mut scratch_f32);
                    for f in 0..frames {
                        let l = scratch_f32[f * 2];
                        let right = scratch_f32[f * 2 + 1];
                        if channels == 1 {
                            data[f] = (l + right) * 0.5;
                        } else {
                            data[f * channels] = l;
                            data[f * channels + 1] = right;
                            for c in 2..channels {
                                data[f * channels + c] = 0.0;
                            }
                        }
                    }
                }
            },
            err_cb,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            config,
            move |data: &mut [i16], _| {
                if !playing_cb.load(Ordering::Acquire) {
                    data.fill(0);
                    return;
                }
                let frames = data.len() / channels;
                scratch_i16.resize(frames * 2, 0.0);
                ring_cb.pop_into(&mut scratch_i16);
                for f in 0..frames {
                    let l = (scratch_i16[f * 2].clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                    let r_s =
                        (scratch_i16[f * 2 + 1].clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
                    if channels == 1 {
                        data[f] = ((i32::from(l) + i32::from(r_s)) / 2) as i16;
                    } else {
                        data[f * channels] = l;
                        data[f * channels + 1] = r_s;
                        for c in 2..channels {
                            data[f * channels + c] = 0;
                        }
                    }
                }
            },
            err_cb,
            None,
        ),
        SampleFormat::U16 => device.build_output_stream(
            config,
            move |data: &mut [u16], _| {
                if !playing_cb.load(Ordering::Acquire) {
                    data.fill(32_768);
                    return;
                }
                let frames = data.len() / channels;
                scratch_u16.resize(frames * 2, 0.0);
                ring_cb.pop_into(&mut scratch_u16);
                for f in 0..frames {
                    let l = ((scratch_u16[f * 2].clamp(-1.0, 1.0) * 32_767.0) + 32_768.0) as u16;
                    let r_s =
                        ((scratch_u16[f * 2 + 1].clamp(-1.0, 1.0) * 32_767.0) + 32_768.0) as u16;
                    if channels == 1 {
                        data[f] = ((u32::from(l) + u32::from(r_s)) / 2) as u16;
                    } else {
                        data[f * channels] = l;
                        data[f * channels + 1] = r_s;
                        for c in 2..channels {
                            data[f * channels + c] = 32_768;
                        }
                    }
                }
            },
            err_cb,
            None,
        ),
        other => return Err(format!("unsupported output format {other:?}")),
    }
    .map_err(|e| format!("failed to build output stream: {e}"))
}

#[cfg(target_os = "android")]
fn open_output_stream_into_ring(
    out_rate: u32,
    ring: &Arc<AtomicRingFifo>,
    playing_gate: &Arc<AtomicBool>,
    stream_needs_reopen: &Arc<AtomicBool>,
) -> Result<Stream, String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default audio output device".to_string())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("failed to query default output config: {e}"))?;
    let sample_format = supported.sample_format();
    let mut config: StreamConfig = supported.into();
    config.sample_rate = out_rate.max(8_000);
    let stream = build_output_stream_for_config(
        &device,
        sample_format,
        config,
        ring,
        playing_gate,
        stream_needs_reopen,
    )
    .or_else(|_| {
        let fallback_cfg: StreamConfig = device
            .default_output_config()
            .map_err(|e| format!("failed fallback config: {e}"))?
            .into();
        build_output_stream_for_config(
            &device,
            sample_format,
            fallback_cfg,
            ring,
            playing_gate,
            stream_needs_reopen,
        )
    })?;
    stream
        .play()
        .map_err(|e| format!("failed to start output stream: {e}"))?;
    Ok(stream)
}

#[cfg_attr(target_os = "android", allow(dead_code))]
fn open_output_stream(
    playing_gate: Arc<AtomicBool>,
    stream_needs_reopen: Arc<AtomicBool>,
) -> Result<(Stream, u32, Arc<AtomicRingFifo>), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no default audio output device".to_string())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("failed to query default output config: {e}"))?;
    let sample_format = supported.sample_format();
    #[cfg(target_os = "linux")]
    let supported_buf = *supported.buffer_size();
    let config: StreamConfig = supported.into();
    let sample_rate = config.sample_rate.max(8_000);
    let ring = Arc::new(AtomicRingFifo::new((sample_rate as usize) * 2));

    #[cfg(target_os = "linux")]
    let stream = if let Some(buf_size) = preferred_linux_buffer_size(sample_rate, supported_buf) {
        let low_latency_config = StreamConfig {
            buffer_size: buf_size,
            ..config
        };
        build_output_stream_for_config(
            &device,
            sample_format,
            low_latency_config,
            &ring,
            &playing_gate,
            &stream_needs_reopen,
        )
        .or_else(|_| {
            build_output_stream_for_config(
                &device,
                sample_format,
                config,
                &ring,
                &playing_gate,
                &stream_needs_reopen,
            )
        })?
    } else {
        build_output_stream_for_config(
            &device,
            sample_format,
            config,
            &ring,
            &playing_gate,
            &stream_needs_reopen,
        )?
    };

    #[cfg(not(target_os = "linux"))]
    let stream = build_output_stream_for_config(
        &device,
        sample_format,
        config,
        &ring,
        &playing_gate,
        &stream_needs_reopen,
    )?;

    stream
        .play()
        .map_err(|e| format!("failed to start output stream: {e}"))?;
    Ok((stream, sample_rate, ring))
}

/// Runs an end-to-end pure Rust audio pipeline self-test (decoder + DSP + loudness +
/// overlapping dual-deck crossfade + 8 kHz extraction + mic collector + `cpal` device probe).
pub fn run_audio_self_test() -> Result<AudioSelfTestReport, String> {
    let host = cpal::default_host();
    let mut output_devices = Vec::new();
    if let Ok(devs) = host.output_devices() {
        for dev in devs {
            if let Ok(desc) = dev.description() {
                output_devices.push(desc.name().to_string());
            }
        }
    }
    let default_output_rate = host
        .default_output_device()
        .and_then(|d| d.default_output_config().ok())
        .map(|c| c.sample_rate());
    let input_devices = list_input_devices();

    let wav_a = synthesize_test_wav(440.0, 48_000, 600, 0.7);
    let wav_b = synthesize_test_wav(660.0, 44_100, 600, 0.7);

    let mut dec_a = AudioDecoder::open(&AudioSource::Memory(wav_a.clone()))?;
    let mut dec_b = AudioDecoder::open(&AudioSource::Memory(wav_b))?;
    let mut pcm_a = Vec::new();
    while let Some(chunk) = dec_a.next_stereo_f32()? {
        pcm_a.extend_from_slice(&chunk.stereo_f32);
    }
    let mut pcm_b = Vec::new();
    while let Some(chunk) = dec_b.next_stereo_f32()? {
        pcm_b.extend_from_slice(&chunk.stereo_f32);
    }

    let mut dsp = TempoPitchDsp::new(48_000, 48_000);
    dsp.set_tuning(1.25, 2);
    let dsp_out = dsp.process(&pcm_a);

    let vol = effective_volume(0.85, true, Some(3.0), 4, false, 1_000, 10_000);
    let mix_len = dsp_out.len().min(pcm_b.len()).min(16_384);
    let mixed = mix_dual_deck_block(
        &dsp_out[..mix_len],
        Some(&pcm_b[..mix_len]),
        0.5,
        vol.max(0.5),
        true,
        Some(2.0),
        Some(4.0),
    );
    let crossfade_peak = mixed.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
    let crossfade_rms = if mixed.is_empty() {
        0.0
    } else {
        (mixed
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum::<f64>()
            / (mixed.len() as f64))
            .sqrt() as f32
    };

    let aligned = decode_audio_to_8khz_mono(&AudioSource::Memory(wav_a), 2)?;
    let mut collector = PcmCollector::new(48_000, 4);
    collector.push_interleaved_f32(&dsp_out, 2);
    let mic_pcm = collector.take_pcm_with_agc();

    let ok = !pcm_a.is_empty()
        && !pcm_b.is_empty()
        && !dsp_out.is_empty()
        && !mixed.is_empty()
        && crossfade_peak > 0.05
        && crossfade_peak <= 1.0
        && !aligned.is_empty()
        && !mic_pcm.is_empty();

    Ok(AudioSelfTestReport {
        ok,
        output_devices,
        input_devices,
        default_output_rate,
        decoded_frames_a: pcm_a.len() / 2,
        decoded_frames_b: pcm_b.len() / 2,
        dsp_output_frames: dsp_out.len() / 2,
        crossfade_mix_frames: mixed.len() / 2,
        crossfade_peak,
        crossfade_rms,
        alignment_8khz_samples: aligned.len(),
        mic_collector_samples: mic_pcm.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_test_runs_cleanly_end_to_end() {
        let report = run_audio_self_test().unwrap();
        assert!(report.ok);
        assert!(report.decoded_frames_a > 20_000);
        assert!(report.crossfade_peak <= 1.0);
        assert!(report.alignment_8khz_samples >= 4_500);
    }

    #[test]
    fn dual_deck_crossfade_overlaps_two_decoders_without_clipping() {
        let wav_a = synthesize_test_wav(440.0, 48_000, 300, 0.9);
        let wav_b = synthesize_test_wav(660.0, 48_000, 300, 0.9);
        let mut dec_a = AudioDecoder::open(&AudioSource::Memory(wav_a)).unwrap();
        let mut dec_b = AudioDecoder::open(&AudioSource::Memory(wav_b)).unwrap();
        let a = dec_a.next_stereo_f32().unwrap().unwrap().stereo_f32;
        let b = dec_b.next_stereo_f32().unwrap().unwrap().stereo_f32;
        let n = a.len().min(b.len());
        let mixed = mix_dual_deck_block(&a[..n], Some(&b[..n]), 0.5, 1.0, false, None, None);
        assert_eq!(mixed.len(), n);
        let peak = mixed.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(peak > 0.5 && peak <= 1.0);
    }

    #[test]
    fn headless_player_loads_seeks_and_crossfades_tracks() {
        let wav_a = synthesize_test_wav(440.0, 48_000, 400, 0.5);
        let wav_b = synthesize_test_wav(554.37, 48_000, 400, 0.5);
        let player = AudioPlayer::start_headless(48_000);
        player.set_crossfade_seconds(1);
        player.set_tuning(1.1, 1);
        player.load(TrackRequest {
            source: AudioSource::Memory(wav_a),
            loudness_db: Some(2.0),
            start_position_ms: 0,
            track_id: Some("a".into()),
        });
        std::thread::sleep(Duration::from_millis(60));
        let snap1 = player.snapshot();
        assert!(snap1.is_ready);
        player.crossfade_to(TrackRequest {
            source: AudioSource::Memory(wav_b),
            loudness_db: Some(4.0),
            start_position_ms: 0,
            track_id: Some("b".into()),
        });
        std::thread::sleep(Duration::from_millis(60));
        let snap2 = player.snapshot();
        assert!(snap2.is_ready);
    }

    #[test]
    fn stop_immediately_resets_position_duration_and_playing() {
        let wav_a = synthesize_test_wav(440.0, 48_000, 600, 0.5);
        let player = AudioPlayer::start_headless(48_000);
        player.load(TrackRequest {
            source: AudioSource::Memory(wav_a),
            loudness_db: None,
            start_position_ms: 0,
            track_id: Some("a".into()),
        });
        std::thread::sleep(Duration::from_millis(80));
        let playing_snap = player.snapshot();
        assert!(playing_snap.is_ready);

        player.stop();
        std::thread::sleep(Duration::from_millis(40));
        let stopped_snap = player.snapshot();
        assert_eq!(stopped_snap.status, PlaybackStatus::Idle);
        assert!(!stopped_snap.is_playing);
        assert!(!stopped_snap.is_ready);
        assert_eq!(stopped_snap.position_ms, 0);
        assert_eq!(stopped_snap.duration_ms, 0);
        assert_eq!(stopped_snap.active_track_id, None);
    }

    #[test]
    fn queued_next_auto_advance_increments_counter_and_sets_active_track_id() {
        let wav_a = synthesize_test_wav(440.0, 48_000, 120, 0.5);
        let wav_b = synthesize_test_wav(554.37, 48_000, 3_000, 0.5);
        let player = AudioPlayer::start_headless(48_000);
        player.load(TrackRequest {
            source: AudioSource::Memory(wav_a),
            loudness_db: None,
            start_position_ms: 0,
            track_id: Some("track-a".into()),
        });
        player.queue_next(Some(TrackRequest {
            source: AudioSource::Memory(wav_b),
            loudness_db: None,
            start_position_ms: 0,
            track_id: Some("track-b".into()),
        }));
        for _ in 0..40 {
            let snap = player.snapshot();
            if snap.auto_advance_count >= 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let snap = player.snapshot();
        assert_eq!(snap.auto_advance_count, 1);
        assert_eq!(snap.active_track_id.as_deref(), Some("track-b"));
        assert!(snap.is_playing);
    }

    #[test]
    fn atomic_ring_fifo_wraps_around_and_clears_cleanly() {
        let ring = AtomicRingFifo::new(6);
        assert_eq!(ring.available_write(), 6);

        ring.push_slice(&[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(ring.len(), 4);
        assert_eq!(ring.available_write(), 2);

        let mut out = [0.0_f32; 2];
        ring.pop_into(&mut out);
        assert_eq!(out, [1.0, 2.0]);
        assert_eq!(ring.len(), 2);

        // Wrap past capacity 6
        ring.push_slice(&[5.0, 6.0, 7.0, 8.0]);
        assert_eq!(ring.len(), 6);
        let mut all = [0.0_f32; 6];
        ring.pop_into(&mut all);
        assert_eq!(all, [3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
        assert_eq!(ring.len(), 0);

        // Clear resets unread samples to zero-padded
        ring.push_slice(&[9.0, 10.0, 11.0]);
        ring.clear();
        assert_eq!(ring.len(), 0);
        let mut flushed = [1.0_f32; 3];
        ring.pop_into(&mut flushed);
        assert_eq!(flushed, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn playing_gate_pauses_output_immediately_without_draining_ring() {
        let ring = AtomicRingFifo::new(16);
        let gate = AtomicBool::new(false);
        ring.push_slice(&[0.25, -0.25, 0.5, -0.5]);

        let mut paused_out = [1.0_f32; 4];
        fill_output_f32_gated(&ring, &gate, &mut paused_out);
        assert_eq!(paused_out, [0.0, 0.0, 0.0, 0.0]);
        assert_eq!(ring.len(), 4);

        gate.store(true, Ordering::Release);
        let mut resumed_out = [0.0_f32; 4];
        fill_output_f32_gated(&ring, &gate, &mut resumed_out);
        assert_eq!(resumed_out, [0.25, -0.25, 0.5, -0.5]);
        assert_eq!(ring.len(), 0);
    }

    #[test]
    fn heard_position_subtracts_ring_and_fifo_latency() {
        // 48_000 frames (= 96_000 stereo samples) buffered at 48 kHz = 1_000 ms latency
        assert_eq!(
            compute_heard_position_ms(12_500, 96_000, 0.0, 48_000, 1.0),
            11_500
        );
        // At 1.5x tempo + 50 ms DSP buffer: 1_000 * 1.5 + 50 = 1_550 ms
        assert_eq!(
            compute_heard_position_ms(12_500, 96_000, 50.0, 48_000, 1.5),
            10_950
        );
        // Clamps cleanly at 0 when buffered latency exceeds decoder head
        assert_eq!(compute_heard_position_ms(200, 96_000, 0.0, 48_000, 1.0), 0);
    }

    #[test]
    fn pause_immediately_drops_playing_gate_and_play_restores_it() {
        let wav_a = synthesize_test_wav(440.0, 48_000, 800, 0.5);
        let player = AudioPlayer::start_headless(48_000);
        player.load(TrackRequest {
            source: AudioSource::Memory(wav_a),
            loudness_db: None,
            start_position_ms: 0,
            track_id: Some("track-a".into()),
        });
        for _ in 0..30 {
            if player.snapshot().is_ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(player.snapshot().is_ready);
        assert!(player.playing_gate.load(Ordering::Acquire));

        player.pause();
        // Synchronous hardware gate silencing without waiting for mixer thread wakeup
        assert!(!player.playing_gate.load(Ordering::Acquire));
        std::thread::sleep(Duration::from_millis(30));
        let paused = player.snapshot();
        assert_eq!(paused.status, PlaybackStatus::Paused);
        assert!(!paused.is_playing);

        player.play();
        for _ in 0..30 {
            if player.playing_gate.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(player.playing_gate.load(Ordering::Acquire));
        let resumed = player.snapshot();
        assert_eq!(resumed.status, PlaybackStatus::Playing);
        assert!(resumed.is_playing);
    }

    #[test]
    fn duck_gain_clamps_and_stream_reopen_flag_trips() {
        let player = AudioPlayer::start_headless(48_000);
        assert!((f32::from_bits(player.duck_gain_bits.load(Ordering::Acquire)) - 1.0).abs() < 1e-6);
        player.set_duck_gain(0.25);
        assert!(
            (f32::from_bits(player.duck_gain_bits.load(Ordering::Acquire)) - 0.25).abs() < 1e-6
        );
        player.set_duck_gain(2.5);
        assert!((f32::from_bits(player.duck_gain_bits.load(Ordering::Acquire)) - 1.0).abs() < 1e-6);
        assert!(!player.stream_needs_reopen.load(Ordering::Acquire));
        player.request_stream_reopen();
        assert!(player.stream_needs_reopen.load(Ordering::Acquire));
    }

    #[test]
    fn rapid_load_calls_coalesce_to_latest_track() {
        let wav = synthesize_test_wav(440.0, 48_000, 300, 0.5);
        let player = AudioPlayer::start_headless(48_000);
        for i in 0..25 {
            player.load(TrackRequest {
                source: AudioSource::Memory(wav.clone()),
                loudness_db: None,
                start_position_ms: 0,
                track_id: Some(format!("coalesce-{i}")),
            });
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            let snap = player.snapshot();
            if snap.is_ready && snap.active_track_id.as_deref() == Some("coalesce-24") {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "expected player to coalesce to coalesce-24, got {:?}",
            player.snapshot()
        );
    }
}
