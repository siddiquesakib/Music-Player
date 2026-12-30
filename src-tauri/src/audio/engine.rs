//! Playback engine thread.
//!
//! A single thread named `audio-engine` owns the decoder, the CPAL stream, the
//! ring buffer producer, and the authoritative playback state. Tauri commands
//! communicate with it over a channel and receive a reply once the requested
//! state transition has completed.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use super::decoder::{TrackDecoder, TrackInfo};
use super::output::{
    build_output_from_prepared, list_output_devices, output_device_exists,
    preferred_output_device_id, prepare_output, set_preferred_output_device_id, OutputControl,
    OutputDevicesSnapshot, OutputHandle, PreparedOutput, StreamErrorCode,
};
use super::{AudioError, AudioErrorKind};

/// Emitted with the full [`PlaybackState`] whenever playback state changes.
pub const EVENT_STATE: &str = "player://state";
/// Emitted periodically (~5 Hz) and once at end of track with [`PositionEvent`].
pub const EVENT_POSITION: &str = "player://position";
/// Emitted with an [`AudioError`] when playback aborts because of an output,
/// decode, or stall error that was not the direct result of a command.
pub const EVENT_ERROR: &str = "player://error";
/// Emitted once with [`TrackEndedEvent`] when the active track reaches its
/// natural end. Queue coordination listens to this instead of inferring track
/// completion from progress updates.
pub const EVENT_TRACK_ENDED: &str = "player://track-ended";

/// Default volume (0-100) used for fresh engine state.
pub const DEFAULT_VOLUME: u8 = 100;

/// How long the engine waits on the command channel while playing/paused
/// before running another playback tick.
const ENGINE_TICK: Duration = Duration::from_millis(8);
/// Minimum interval between `player://position` events (~20 Hz keeps lyric
/// highlighting and the seek/progress UI responsive without flooding IPC).
const POSITION_EMIT_INTERVAL: Duration = Duration::from_millis(50);
/// Maximum time to wait for the audio callback to acknowledge a seek flush.
const SEEK_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);
/// Base time to keep the output stream alive after all audio has been copied
/// into device callback buffers so the device can finish playing its tail.
const EOF_DRAIN_BASE: Duration = Duration::from_millis(100);
/// Upper bound on extra drain time derived from CPAL-reported output latency,
/// preventing pathological device timestamps from hanging completion forever.
const EOF_DRAIN_MAX_LATENCY_MS: u64 = 1_500;
/// Time without any output callback progress while Playing that triggers the
/// stall watchdog. Chosen well above normal scheduling jitter.
const STALL_TIMEOUT: Duration = Duration::from_millis(2_000);
/// Number of recovery attempts after an active output stream fails.
const OUTPUT_RECOVERY_ATTEMPTS: u8 = 2;
/// Backoff before each bounded recovery attempt.
const OUTPUT_RECOVERY_BACKOFF_MS: [u64; OUTPUT_RECOVERY_ATTEMPTS as usize] = [80, 200];
/// Minimum interval between checks for a reconnected preferred output device
/// while playback is running on a fallback device.
const PREFERRED_DEVICE_RECONNECT_INTERVAL: Duration = Duration::from_millis(1_500);
/// Maximum time a player command waits for an engine reply before returning a
/// timeout error and cancelling the command if it has not started yet.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound for joining the audio-engine thread during explicit shutdown/exit.
pub const ENGINE_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(1_200);
/// Bound on decoded blocks processed in one fill/tick to keep commands responsive.
const MAX_FILL_DECODE_BLOCKS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackStatus {
    Stopped,
    Playing,
    Paused,
}

/// Snapshot of the player state, shared with the Tauri command layer and sent
/// in `player://state` events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackState {
    pub status: PlaybackStatus,
    /// Monotonic playback session identifier. Incremented whenever a new track
    /// starts playing so frontend event handlers can reject stale events.
    pub playback_id: u64,
    /// Monotonic state revision. Incremented on every published state snapshot
    /// so command responses and state events can be ordered by the frontend.
    pub state_revision: u64,
    /// Path of the current track. Cleared by an explicit stop; retained after
    /// a track reaches its natural end.
    pub path: Option<String>,
    pub duration_ms: Option<u64>,
    pub position_ms: u64,
    /// Sample rate of the decoded source stream.
    pub sample_rate: Option<u32>,
    pub bits_per_sample: Option<u32>,
    /// Source channel count.
    pub channels: Option<u32>,
    /// Sample rate of the CPAL output stream (matches the source rate; no resampling).
    pub output_sample_rate: Option<u32>,
    /// Sample format of the CPAL output stream (`i8`, `i16`, `i24`, `i32`,
    /// `u8`, `u16`, `u24`, `u32`, `f32`, `f64`).
    pub output_sample_format: Option<String>,
    /// Volume in the range 0-100.
    pub volume: u8,
}

impl PlaybackState {
    fn stopped(volume: u8) -> Self {
        Self {
            status: PlaybackStatus::Stopped,
            playback_id: 0,
            state_revision: 0,
            path: None,
            duration_ms: None,
            position_ms: 0,
            sample_rate: None,
            bits_per_sample: None,
            channels: None,
            output_sample_rate: None,
            output_sample_format: None,
            volume,
        }
    }

    fn is_playing(&self) -> bool {
        self.status == PlaybackStatus::Playing
    }
}

/// Payload of `player://position` events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionEvent {
    pub playback_id: u64,
    /// Revision of the latest published playback state when this position was
    /// sampled, used to reject positions older than a newer command state.
    pub state_revision: u64,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub position_frames: u64,
}

/// Payload of `player://track-ended` events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackEndedEvent {
    pub playback_id: u64,
    pub path: Option<String>,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
}

/// Diagnostics snapshotted outside the real-time callback.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackDiagnostics {
    pub underruns: u64,
    pub callback_count: u64,
    pub delivered_frames: u64,
    pub output_latency_ms: u64,
    pub stall_count: u64,
    pub recovery_attempts: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_kind: Option<AudioErrorKind>,
    /// Name of the output device currently rendering audio, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_device: Option<String>,
    /// Stable CPAL ID of the active output device, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_device_id: Option<String>,
    /// Number of channels in the active device output stream, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_channels: Option<u32>,
    /// Human-readable channel mapping used for the active stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_channel_mapping: Option<String>,
    /// Non-empty when the configured device was unavailable and playback fell
    /// back to the system default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_device_fallback: Option<String>,
}

/// Lifecycle state of the audio-engine thread.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineStatus {
    Running = 0,
    ShuttingDown = 1,
    Stopped = 2,
    Panicked = 3,
}

impl EngineStatus {
    fn from_raw(raw: u8) -> Self {
        match raw {
            0 => Self::Running,
            1 => Self::ShuttingDown,
            2 => Self::Stopped,
            _ => Self::Panicked,
        }
    }
}

/// Health snapshot exposed to the command layer/UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineHealth {
    pub status: EngineStatus,
    pub healthy: bool,
    pub thread_alive: bool,
}

trait EngineEmitter: Send + Sync {
    fn emit_state(&self, state: &PlaybackState);
    fn emit_position(&self, position: &PositionEvent);
    fn emit_error(&self, error: &AudioError);
    fn emit_track_ended(&self, ended: &TrackEndedEvent);
}

struct TauriEmitter(AppHandle);

impl EngineEmitter for TauriEmitter {
    fn emit_state(&self, state: &PlaybackState) {
        let _ = self.0.emit(EVENT_STATE, state);
    }

    fn emit_position(&self, position: &PositionEvent) {
        let _ = self.0.emit(EVENT_POSITION, position);
    }

    fn emit_error(&self, error: &AudioError) {
        let _ = self.0.emit(EVENT_ERROR, error);
    }

    fn emit_track_ended(&self, ended: &TrackEndedEvent) {
        let _ = self.0.emit(EVENT_TRACK_ENDED, ended);
    }
}

type Reply = SyncSender<Result<PlaybackState, AudioError>>;

enum EngineCommand {
    Play {
        path: String,
        start_position_ms: u64,
        reply: Reply,
    },
    Pause {
        reply: Reply,
    },
    Resume {
        reply: Reply,
    },
    TogglePause {
        reply: Reply,
    },
    Stop {
        reply: Reply,
    },
    Seek {
        position_ms: u64,
        reply: Reply,
    },
    SetVolume {
        volume: u8,
        reply: Reply,
    },
    SetOutputDevice {
        device_id: Option<String>,
        reply: Reply,
    },
    Shutdown {
        reply: Reply,
    },
}

struct QueuedCommand {
    command: EngineCommand,
    cancelled: Arc<AtomicBool>,
}

/// Cheap, cloneable handle to the audio engine thread. This is managed as
/// Tauri state and used by the `player_*` commands; none of its methods need
/// to run on the main thread.
#[derive(Clone)]
pub struct AudioEngine {
    cmd_tx: Sender<QueuedCommand>,
    shared: Arc<Mutex<PlaybackState>>,
    diagnostics: Arc<Mutex<PlaybackDiagnostics>>,
    health: Arc<AtomicU8>,
    thread_finished: Arc<AtomicBool>,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl AudioEngine {
    /// Spawn the audio engine thread and its panic-monitoring wrapper.
    pub fn new(app: AppHandle) -> Result<Self, AudioError> {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(PlaybackState::stopped(DEFAULT_VOLUME)));
        let diagnostics = Arc::new(Mutex::new(PlaybackDiagnostics::default()));
        let health = Arc::new(AtomicU8::new(EngineStatus::Running as u8));
        let thread_finished = Arc::new(AtomicBool::new(false));
        let emitter: Arc<dyn EngineEmitter> = Arc::new(TauriEmitter(app));

        let thread_shared = Arc::clone(&shared);
        let thread_diagnostics = Arc::clone(&diagnostics);
        let thread_health = Arc::clone(&health);
        let thread_finished_flag = Arc::clone(&thread_finished);
        let thread_emitter = Arc::clone(&emitter);

        let spawn_result = thread::Builder::new()
            .name("audio-engine".to_string())
            .spawn(move || {
                let engine_emitter = Arc::clone(&thread_emitter);
                let mut engine = Engine {
                    emitter: engine_emitter,
                    cmd_rx,
                    shared: Arc::clone(&thread_shared),
                    diagnostics: Arc::clone(&thread_diagnostics),
                    state: PlaybackState::stopped(DEFAULT_VOLUME),
                    volume: DEFAULT_VOLUME,
                    active: None,
                    next_playback_id: 0,
                    state_revision: 0,
                    last_position_emit: Instant::now(),
                    stall_watchdog: StallWatchdog::new(Instant::now()),
                    completion_gate: CompletionGate::default(),
                    shutdown_requested: false,
                    last_device_reconnect_check: None,
                };
                run_monitored_engine(
                    thread_shared,
                    thread_health,
                    thread_diagnostics,
                    thread_emitter,
                    move || engine.run(),
                );
                thread_finished_flag.store(true, Ordering::Release);
            });
        let handle = spawn_result.map_err(|err| {
            AudioError::engine_error(
                "The audio engine thread could not be started.",
                Some(format!("failed to spawn audio-engine thread: {err}")),
            )
        })?;

        Ok(Self {
            cmd_tx,
            shared,
            diagnostics,
            health,
            thread_finished,
            thread: Arc::new(Mutex::new(Some(handle))),
        })
    }

    /// Current engine lifecycle health.
    pub fn health(&self) -> EngineHealth {
        let status = EngineStatus::from_raw(self.health.load(Ordering::Acquire));
        let thread_alive = !self.thread_finished.load(Ordering::Acquire);
        EngineHealth {
            status,
            healthy: status == EngineStatus::Running && thread_alive,
            thread_alive,
        }
    }

    /// Latest known playback state, including a recent position while playing.
    /// If the engine thread has terminated, any stale Playing/Paused snapshot
    /// is replaced with a stopped state so the UI never shows phantom playback.
    pub fn state(&self) -> PlaybackState {
        let guard = lock_playback_state(&self.shared);
        if !self.health().healthy && guard.status != PlaybackStatus::Stopped {
            let mut stopped = PlaybackState::stopped(guard.volume);
            stopped.state_revision = guard.state_revision.saturating_add(1);
            return stopped;
        }
        guard.clone()
    }

    /// Latest output diagnostics snapshot.
    pub fn diagnostics(&self) -> PlaybackDiagnostics {
        match self.diagnostics.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Locally available CPAL output devices plus the current selection.
    pub fn list_output_devices(&self) -> OutputDevicesSnapshot {
        let diagnostics = self.diagnostics();
        list_output_devices(
            diagnostics.output_device,
            diagnostics.output_device_fallback,
        )
    }

    /// Select a specific local output device (or `None` for the system
    /// default). Takes effect immediately when audio is active; otherwise on
    /// the next playback start.
    pub fn set_output_device(
        &self,
        device_id: Option<String>,
    ) -> Result<PlaybackState, AudioError> {
        self.request(|reply| EngineCommand::SetOutputDevice { device_id, reply })
    }

    /// Apply the saved startup preference without rejecting a currently
    /// missing device. Playback later falls back to the system default and
    /// reports that fallback in device diagnostics instead of silently
    /// pretending the selected device is active.
    pub fn restore_output_device_preference(&self, device_id: Option<String>) {
        set_preferred_output_device_id(device_id);
    }

    /// Open `path` and start playback. File/output configuration validation
    /// happens before an existing working stream is torn down where practical.
    pub fn play(&self, path: impl Into<String>) -> Result<PlaybackState, AudioError> {
        self.play_at(path, 0)
    }

    /// Open `path`, seek the decoder to `position_ms` while the output stream
    /// is still paused, prefill from that position, and only then start the
    /// stream. This avoids audibly playing from zero when resuming a restored
    /// session.
    pub fn play_at(
        &self,
        path: impl Into<String>,
        position_ms: u64,
    ) -> Result<PlaybackState, AudioError> {
        let path = path.into();
        self.request(|reply| EngineCommand::Play {
            path,
            start_position_ms: position_ms,
            reply,
        })
    }

    pub fn pause(&self) -> Result<PlaybackState, AudioError> {
        self.request(|reply| EngineCommand::Pause { reply })
    }

    pub fn resume(&self) -> Result<PlaybackState, AudioError> {
        self.request(|reply| EngineCommand::Resume { reply })
    }

    pub fn toggle_pause(&self) -> Result<PlaybackState, AudioError> {
        self.request(|reply| EngineCommand::TogglePause { reply })
    }

    pub fn stop(&self) -> Result<PlaybackState, AudioError> {
        self.request(|reply| EngineCommand::Stop { reply })
    }

    /// Seek to `position_ms` (clamped to the track duration). Seeking at or
    /// past the end finishes the track exactly once.
    pub fn seek(&self, position_ms: u64) -> Result<PlaybackState, AudioError> {
        self.request(|reply| EngineCommand::Seek { position_ms, reply })
    }

    /// Set volume (0-100; values above 100 are clamped).
    pub fn set_volume(&self, volume: u8) -> Result<PlaybackState, AudioError> {
        self.request(|reply| EngineCommand::SetVolume { volume, reply })
    }

    /// Request a bounded, deadlock-avoiding engine shutdown and join.
    pub fn shutdown(&self) -> Result<(), AudioError> {
        self.shutdown_with_timeout(ENGINE_SHUTDOWN_TIMEOUT)
            .map(|_| ())
    }

    /// Request shutdown and wait up to `timeout` for the engine thread to stop.
    /// Returns `Ok(true)` when the thread was joined, `Ok(false)` when the
    /// deadline elapsed and the thread handle was detached to avoid deadlock.
    pub fn shutdown_with_timeout(&self, timeout: Duration) -> Result<bool, AudioError> {
        let deadline = Instant::now() + timeout;
        let status = EngineStatus::from_raw(self.health.load(Ordering::Acquire));
        if matches!(status, EngineStatus::Running | EngineStatus::ShuttingDown) {
            self.health
                .store(EngineStatus::ShuttingDown as u8, Ordering::Release);
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            let cancelled = Arc::new(AtomicBool::new(false));
            if self
                .cmd_tx
                .send(QueuedCommand {
                    command: EngineCommand::Shutdown { reply: reply_tx },
                    cancelled,
                })
                .is_ok()
            {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let _ = reply_rx.recv_timeout(remaining);
            }
        }

        let handle = match self.thread.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        let mut joined = true;
        if let Some(handle) = handle {
            while !handle.is_finished() {
                if Instant::now() >= deadline {
                    joined = false;
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            if joined {
                let _ = handle.join();
                self.thread_finished.store(true, Ordering::Release);
            }
            // If !joined, dropping the handle detaches the thread so exit never
            // blocks indefinitely.
        } else {
            joined = self.thread_finished.load(Ordering::Acquire);
        }

        // Never leave a phantom Playing state after a shutdown attempt.
        let mut guard = lock_playback_state(&self.shared);
        if guard.status != PlaybackStatus::Stopped {
            let mut stopped = PlaybackState::stopped(guard.volume);
            stopped.state_revision = guard.state_revision.saturating_add(1);
            *guard = stopped;
        }
        drop(guard);

        if joined {
            let status = EngineStatus::from_raw(self.health.load(Ordering::Acquire));
            if status != EngineStatus::Panicked {
                self.health
                    .store(EngineStatus::Stopped as u8, Ordering::Release);
            }
        }
        Ok(joined)
    }

    fn request(
        &self,
        build: impl FnOnce(Reply) -> EngineCommand,
    ) -> Result<PlaybackState, AudioError> {
        if EngineStatus::from_raw(self.health.load(Ordering::Acquire)) != EngineStatus::Running {
            return Err(AudioError::engine_unavailable());
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(QueuedCommand {
                command: build(reply_tx),
                cancelled: Arc::clone(&cancelled),
            })
            .map_err(|_| AudioError::engine_unavailable())?;
        wait_for_reply(reply_rx, COMMAND_TIMEOUT, &cancelled)
    }
}

fn wait_for_reply(
    reply_rx: Receiver<Result<PlaybackState, AudioError>>,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<PlaybackState, AudioError> {
    match reply_rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => {
            cancelled.store(true, Ordering::Release);
            Err(AudioError::engine_error(
                "The audio engine did not respond in time.",
                Some(format!(
                    "player command timed out after {} ms",
                    timeout.as_millis()
                )),
            ))
        }
        Err(RecvTimeoutError::Disconnected) => Err(AudioError::engine_unavailable()),
    }
}

fn lock_playback_state(shared: &Mutex<PlaybackState>) -> std::sync::MutexGuard<'_, PlaybackState> {
    match shared.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Wrap the engine thread loop with panic detection. A panic clears any stale
/// Playing/Paused state, records Panicked health, and emits a structured error.
fn run_monitored_engine<F>(
    shared: Arc<Mutex<PlaybackState>>,
    health: Arc<AtomicU8>,
    diagnostics: Arc<Mutex<PlaybackDiagnostics>>,
    emitter: Arc<dyn EngineEmitter>,
    run: F,
) where
    F: FnOnce(),
{
    let outcome = catch_unwind(AssertUnwindSafe(run));
    if outcome.is_err() {
        let (stopped, failing_playback_id) = {
            let mut guard = lock_playback_state(&shared);
            let failing = guard.playback_id;
            let next_revision = guard.state_revision.saturating_add(1);
            let mut stopped = PlaybackState::stopped(guard.volume);
            stopped.state_revision = next_revision;
            *guard = stopped.clone();
            (stopped, failing)
        };
        health.store(EngineStatus::Panicked as u8, Ordering::Release);
        lock_diagnostics(&diagnostics).last_error_kind = Some(AudioErrorKind::EngineError);
        let error = AudioError::engine_error(
            "The audio engine stopped unexpectedly.",
            Some("The audio-engine thread panicked; playback was stopped.".to_string()),
        )
        .with_context(failing_playback_id, stopped.state_revision);
        emitter.emit_state(&stopped);
        emitter.emit_error(&error);
    } else {
        let stopped_snapshot = {
            let mut guard = lock_playback_state(&shared);
            if guard.status != PlaybackStatus::Stopped {
                let next_revision = guard.state_revision.saturating_add(1);
                let mut stopped = PlaybackState::stopped(guard.volume);
                stopped.state_revision = next_revision;
                *guard = stopped.clone();
                Some(stopped)
            } else {
                None
            }
        };
        if let Some(stopped) = stopped_snapshot {
            emitter.emit_state(&stopped);
        }
        let current = EngineStatus::from_raw(health.load(Ordering::Acquire));
        if current != EngineStatus::Panicked && current != EngineStatus::Stopped {
            health.store(EngineStatus::Stopped as u8, Ordering::Release);
        }
    }
}

struct ActivePlayback {
    decoder: TrackDecoder,
    output: OutputHandle,
    /// Frame index at which the current playback segment started (0 or a seek
    /// target).
    seek_base: u64,
    /// Frames pushed into the ring since the last seek.
    pushed_frames: u64,
    decoder_done: bool,
    /// Decoded source samples not yet pushed into the ring.
    pending: Vec<i32>,
    pending_offset: usize,
    eof_since: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryMode {
    ResumePlaying,
    StayPaused,
}

fn recovery_mode_for_status(status: PlaybackStatus) -> Option<RecoveryMode> {
    match status {
        PlaybackStatus::Playing => Some(RecoveryMode::ResumePlaying),
        PlaybackStatus::Paused => Some(RecoveryMode::StayPaused),
        PlaybackStatus::Stopped => None,
    }
}

fn recovery_backoff(attempt: u8) -> Option<Duration> {
    OUTPUT_RECOVERY_BACKOFF_MS
        .get(attempt as usize)
        .map(|ms| Duration::from_millis(*ms))
}

fn preferred_device_reconnect_due(
    now: Instant,
    last_check: Option<Instant>,
    preferred_device_id: Option<&str>,
    active_device_id: &str,
    fallback_active: bool,
    interval: Duration,
) -> bool {
    let Some(preferred) = preferred_device_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return false;
    };
    if !fallback_active || preferred == active_device_id {
        return false;
    }
    match last_check {
        Some(last) => now.saturating_duration_since(last) >= interval,
        None => true,
    }
}

fn apply_output_switch_state(
    state: &mut PlaybackState,
    mode: RecoveryMode,
    actual_frame: u64,
    source_sample_rate: u32,
    output_sample_rate: u32,
    output_sample_format: String,
) {
    state.status = match mode {
        RecoveryMode::ResumePlaying => PlaybackStatus::Playing,
        RecoveryMode::StayPaused => PlaybackStatus::Paused,
    };
    state.position_ms = frames_to_ms(actual_frame, source_sample_rate);
    state.output_sample_rate = Some(output_sample_rate);
    state.output_sample_format = Some(output_sample_format);
}

/// Time to keep the stream alive after the final frames have been copied into
/// callback buffers. The base delay matches the previous conservative drain;
/// CPAL's reported playback latency is added (capped) so high-latency devices
/// do not truncate the audible tail.
fn eof_drain_delay(latency_ms: u64) -> Duration {
    EOF_DRAIN_BASE + Duration::from_millis(latency_ms.min(EOF_DRAIN_MAX_LATENCY_MS))
}

/// Wait for the callback to acknowledge a seek flush epoch. Returns false on
/// timeout; callers must abort the stream rather than reusing it.
fn wait_for_flush(control: &OutputControl, epoch: u64, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if control.flushed_epoch.load(Ordering::Acquire) == epoch {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// Unpause only after a successful prefill, and only if the seek began while
/// playing. Paused-state seeks remain paused with a prefilled ring.
fn apply_seek_resume_pause(control: &OutputControl, was_playing: bool, prefill_ok: bool) {
    if prefill_ok && was_playing {
        control.paused.store(false, Ordering::Release);
    } else {
        control.paused.store(true, Ordering::Release);
    }
}

/// Flush a reuse candidate's ring while keeping the stream paused. Returns
/// false on handshake timeout; the caller drops the old stream and rebuilds.
fn flush_reused_output(output: &OutputHandle, timeout: Duration) -> bool {
    let control = &output.control;
    control.paused.store(true, Ordering::Release);
    let epoch = control.flush_epoch.fetch_add(1, Ordering::AcqRel) + 1;
    if !wait_for_flush(control, epoch, timeout) {
        return false;
    }
    control.rendered_frames.store(0, Ordering::Release);
    true
}

struct FillBudget {
    remaining: usize,
}

impl FillBudget {
    fn new() -> Self {
        Self {
            remaining: MAX_FILL_DECODE_BLOCKS,
        }
    }

    fn take(&mut self) -> bool {
        if self.remaining == 0 {
            false
        } else {
            self.remaining -= 1;
            true
        }
    }
}

enum SeekOutcome {
    Updated,
    Finished(PlaybackState),
}

impl SeekOutcome {
    fn already_published(&self) -> bool {
        matches!(self, Self::Finished(_))
    }

    fn into_state(self) -> Option<PlaybackState> {
        match self {
            Self::Finished(state) => Some(state),
            Self::Updated => None,
        }
    }
}

#[derive(Debug)]
struct CompletionGate {
    last_finished: Option<u64>,
}

impl Default for CompletionGate {
    fn default() -> Self {
        Self {
            last_finished: None,
        }
    }
}

impl CompletionGate {
    fn try_complete(&mut self, playback_id: u64) -> bool {
        if self.last_finished == Some(playback_id) {
            false
        } else {
            self.last_finished = Some(playback_id);
            true
        }
    }
}

#[derive(Debug)]
struct StallWatchdog {
    last_activity: Instant,
    last_callbacks: u64,
    last_rendered: u64,
    started: bool,
}

impl StallWatchdog {
    fn new(now: Instant) -> Self {
        Self {
            last_activity: now,
            last_callbacks: 0,
            last_rendered: 0,
            started: false,
        }
    }

    fn reset(&mut self, now: Instant) {
        self.last_activity = now;
        self.started = false;
    }

    /// Record callback/rendered progress. Returns true when playback appears
    /// stalled for at least [`STALL_TIMEOUT`].
    fn observe(&mut self, now: Instant, callbacks: u64, rendered: u64) -> bool {
        if !self.started {
            self.started = true;
            self.last_activity = now;
            self.last_callbacks = callbacks;
            self.last_rendered = rendered;
            return false;
        }
        if callbacks != self.last_callbacks || rendered != self.last_rendered {
            self.last_callbacks = callbacks;
            self.last_rendered = rendered;
            self.last_activity = now;
            return false;
        }
        now.saturating_duration_since(self.last_activity) >= STALL_TIMEOUT
    }
}

struct Engine {
    emitter: Arc<dyn EngineEmitter>,
    cmd_rx: Receiver<QueuedCommand>,
    shared: Arc<Mutex<PlaybackState>>,
    diagnostics: Arc<Mutex<PlaybackDiagnostics>>,
    state: PlaybackState,
    volume: u8,
    active: Option<ActivePlayback>,
    /// Last playback session identifier handed out to a successfully started
    /// track. Never reused within a process lifetime.
    next_playback_id: u64,
    /// Monotonic revision assigned to each published PlaybackState snapshot.
    state_revision: u64,
    last_position_emit: Instant,
    stall_watchdog: StallWatchdog,
    completion_gate: CompletionGate,
    shutdown_requested: bool,
    last_device_reconnect_check: Option<Instant>,
}

impl Engine {
    fn run(&mut self) {
        loop {
            if self.is_playing() {
                self.tick();
            } else if self.active.is_some() {
                self.tick_paused();
            }
            if self.shutdown_requested {
                break;
            }

            let queued = if self.active.is_some() {
                match self.cmd_rx.recv_timeout(ENGINE_TICK) {
                    Ok(queued) => Some(queued),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                // While stopped there is no stream to monitor; block until a
                // command arrives.
                match self.cmd_rx.recv() {
                    Ok(queued) => Some(queued),
                    Err(_) => break,
                }
            };

            if let Some(queued) = queued {
                if queued.cancelled.load(Ordering::Acquire) {
                    // The caller timed out before this command started. Skip it
                    // so a late timeout cannot execute an ambiguous/duplicate
                    // command.
                    continue;
                }
                self.handle_command(queued.command);
                if self.shutdown_requested {
                    break;
                }
            }
        }
    }

    fn is_playing(&self) -> bool {
        self.active.is_some() && self.state.is_playing()
    }

    fn handle_command(&mut self, command: EngineCommand) {
        match command {
            EngineCommand::Play {
                path,
                start_position_ms,
                reply,
            } => {
                let result = self.command_play(path, start_position_ms);
                let _ = reply.send(result);
            }
            EngineCommand::Pause { reply } => {
                self.pause();
                let _ = reply.send(Ok(self.publish_state()));
            }
            EngineCommand::Resume { reply } => {
                self.resume();
                let _ = reply.send(Ok(self.publish_state()));
            }
            EngineCommand::TogglePause { reply } => {
                match self.state.status {
                    PlaybackStatus::Playing => self.pause(),
                    PlaybackStatus::Paused => self.resume(),
                    PlaybackStatus::Stopped => {}
                }
                let _ = reply.send(Ok(self.publish_state()));
            }
            EngineCommand::Stop { reply } => {
                let _ = reply.send(Ok(self.stop_playback()));
            }
            EngineCommand::Seek { position_ms, reply } => {
                let result = self.command_seek(position_ms);
                let _ = reply.send(result);
            }
            EngineCommand::SetVolume { volume, reply } => {
                self.set_volume(volume);
                let _ = reply.send(Ok(self.publish_state()));
            }
            EngineCommand::SetOutputDevice { device_id, reply } => {
                let result = self.command_select_output_device(device_id);
                let _ = reply.send(result);
            }
            EngineCommand::Shutdown { reply } => {
                let state = self.stop_playback();
                self.shutdown_requested = true;
                let _ = reply.send(Ok(state));
            }
        }
    }

    fn command_play(
        &mut self,
        path: String,
        start_position_ms: u64,
    ) -> Result<PlaybackState, AudioError> {
        let before_status = self.state.status;
        let before_path = self.state.path.clone();
        let before_playback_id = self.state.playback_id;

        match self.handle_play(path, start_position_ms) {
            Ok(()) => Ok(self.publish_state()),
            Err(mut error) => {
                let state_changed = self.state.status != before_status
                    || self.state.path != before_path
                    || self.state.playback_id != before_playback_id;
                let state = if state_changed {
                    Some(self.publish_state())
                } else {
                    None
                };
                if let Some(state) = state {
                    error.playback_id = state.playback_id;
                    error.state_revision = state.state_revision;
                } else {
                    error.playback_id = self.state.playback_id;
                    error.state_revision = self.state.state_revision;
                }
                error.recoverable = error.kind.default_recoverable();
                self.note_error_diagnostics(&error);
                Err(error)
            }
        }
    }

    fn command_seek(&mut self, position_ms: u64) -> Result<PlaybackState, AudioError> {
        match self.handle_seek(position_ms) {
            Ok(outcome) => {
                if outcome.already_published() {
                    Ok(outcome.into_state().unwrap_or_else(|| self.state.clone()))
                } else {
                    Ok(self.publish_state())
                }
            }
            Err(error) => Err(error),
        }
    }

    fn command_select_output_device(
        &mut self,
        device_id: Option<String>,
    ) -> Result<PlaybackState, AudioError> {
        let device_id = validate_output_device_selection(device_id, output_device_exists)?;
        self.request_select_output_device(device_id)
    }

    fn state_error(&self, error: AudioError) -> AudioError {
        error.with_context(self.state.playback_id, self.state.state_revision)
    }

    fn request_select_output_device(
        &mut self,
        device_id: Option<String>,
    ) -> Result<PlaybackState, AudioError> {
        self.switch_output_device_to(device_id, true)
    }

    /// Switch output without tearing down the current stream until a complete
    /// replacement stream/decoder/ring has been prepared and started. On
    /// failure the previous stream is resumed and playback state is preserved.
    fn switch_output_device_to(
        &mut self,
        device_id: Option<String>,
        reset_reconnect_throttle: bool,
    ) -> Result<PlaybackState, AudioError> {
        let previous = preferred_output_device_id();
        set_preferred_output_device_id(device_id);
        if reset_reconnect_throttle {
            self.last_device_reconnect_check = None;
        }

        let (info, current_device_id) = match self.active.as_ref() {
            Some(active) => (
                active.decoder.info().clone(),
                active.output.device_id.clone(),
            ),
            None => {
                lock_diagnostics(&self.diagnostics).output_device_fallback = None;
                return Ok(self.publish_state());
            }
        };

        let prepared =
            match prepare_output(info.channels as u16, info.sample_rate, info.bits_per_sample) {
                Ok(prepared) => prepared,
                Err(err) => {
                    set_preferred_output_device_id(previous);
                    return Err(self.state_error(err));
                }
            };
        // If the resolved device is already rendering audio, no rebuild is needed.
        if prepared.device_id == current_device_id {
            {
                let mut diagnostics = lock_diagnostics(&self.diagnostics);
                diagnostics.output_device_fallback = prepared.fallback_reason.clone();
            }
            return Ok(self.publish_state());
        }

        // Build the candidate stream before touching the active stream so a
        // configuration/build failure leaves current playback uninterrupted.
        let candidate_output = match build_output_from_prepared(prepared, self.volume) {
            Ok(output) => output,
            Err(err) => {
                set_preferred_output_device_id(previous);
                return Err(self.state_error(err));
            }
        };
        let path = match self.state.path.clone() {
            Some(path) => path,
            None => {
                set_preferred_output_device_id(previous);
                return Err(self.state_error(AudioError::no_active_track()));
            }
        };
        let mode = match self.state.status {
            PlaybackStatus::Playing => RecoveryMode::ResumePlaying,
            _ => RecoveryMode::StayPaused,
        };

        // Pause the current stream only after the replacement stream exists,
        // then snapshot the audible frame position for the new decoder.
        let resume_frame = {
            let active = self.active.as_ref().expect("active playback checked above");
            active.output.control.paused.store(true, Ordering::Release);
            let rendered = active
                .output
                .control
                .rendered_frames
                .load(Ordering::Acquire);
            let mut frame = active.seek_base.saturating_add(rendered);
            if let Some(total) = info.total_frames {
                frame = frame.min(total);
            }
            frame
        };

        let candidate = (|| -> Result<(ActivePlayback, u64), AudioError> {
            // A fresh decoder keeps the current decoder/output untouched if
            // opening, seeking, or prefilling the replacement fails.
            let mut decoder = TrackDecoder::open(Path::new(&path))?;
            let actual_frame = decoder.seek(resume_frame)?;
            let mut candidate = ActivePlayback {
                decoder,
                output: candidate_output,
                seek_base: actual_frame,
                pushed_frames: 0,
                decoder_done: false,
                pending: Vec::new(),
                pending_offset: 0,
                eof_since: None,
            };
            fill_buffer(&mut candidate)?;
            candidate
                .output
                .control
                .paused
                .store(matches!(mode, RecoveryMode::StayPaused), Ordering::Release);
            candidate.output.play()?;
            Ok((candidate, actual_frame))
        })();
        let (candidate, actual_frame) = match candidate {
            Ok(value) => value,
            Err(err) => {
                // The previous stream is still open and paused; resume it if
                // it was playing so a failed device switch never stops audio.
                if let Some(active) = self.active.as_ref() {
                    if mode == RecoveryMode::ResumePlaying {
                        active.output.control.paused.store(false, Ordering::Release);
                    }
                    self.stall_watchdog.reset(Instant::now());
                }
                set_preferred_output_device_id(previous);
                return Err(self.state_error(err));
            }
        };

        if let Some(old_active) = self.active.take() {
            self.capture_output_diagnostics(&old_active.output);
            drop(old_active);
        }
        let output_sample_rate = candidate.output.sample_rate;
        let output_sample_format = candidate.output.format_label().to_string();
        self.capture_output_diagnostics(&candidate.output);
        self.active = Some(candidate);
        apply_output_switch_state(
            &mut self.state,
            mode,
            actual_frame,
            info.sample_rate,
            output_sample_rate,
            output_sample_format,
        );
        self.last_device_reconnect_check = None;
        self.last_position_emit = Instant::now();
        self.stall_watchdog.reset(Instant::now());
        Ok(self.publish_state())
    }

    /// If playback fell back to the system default because the preferred device
    /// was missing, periodically probe for that device and switch back safely
    /// once it reconnects. Failed probes keep the fallback stream running.
    fn maybe_reconnect_preferred_output(&mut self) {
        let preferred = preferred_output_device_id();
        let (active_device_id, fallback_active) = match self.active.as_ref() {
            Some(active) => (
                active.output.device_id.clone(),
                active.output.fallback_reason.is_some(),
            ),
            None => {
                self.last_device_reconnect_check = None;
                return;
            }
        };
        let now = Instant::now();
        if !preferred_device_reconnect_due(
            now,
            self.last_device_reconnect_check,
            preferred.as_deref(),
            &active_device_id,
            fallback_active,
            PREFERRED_DEVICE_RECONNECT_INTERVAL,
        ) {
            return;
        }
        self.last_device_reconnect_check = Some(now);
        let Some(preferred_id) = preferred else {
            return;
        };
        if !output_device_exists(&preferred_id) {
            return;
        }
        let _ = self.switch_output_device_to(Some(preferred_id), false);
    }

    fn stop_playback(&mut self) -> PlaybackState {
        if let Some(active) = self.active.as_ref() {
            self.capture_output_diagnostics(&active.output);
        }
        self.active = None;
        self.reset_state();
        self.publish_state()
    }

    fn tick_paused(&mut self) {
        let failure = self
            .active
            .as_ref()
            .and_then(|active| active.output.stream_error())
            .and_then(StreamErrorCode::into_audio_error);
        if let Some(error) = failure {
            self.recover_or_abort(error, true);
            return;
        }
        self.maybe_reconnect_preferred_output();
        if let Some(active) = self.active.as_ref() {
            self.capture_output_diagnostics(&active.output);
        }
    }

    /// Periodic work while playing: check output health/stall watchdog, top up
    /// the ring buffer, advance position, emit position events, and detect end
    /// of track.
    fn tick(&mut self) {
        let failure = self
            .active
            .as_ref()
            .and_then(|active| active.output.stream_error())
            .and_then(StreamErrorCode::into_audio_error);
        if let Some(error) = failure {
            self.recover_or_abort(error, true);
            return;
        }
        self.maybe_reconnect_preferred_output();

        let (callbacks, rendered) = match self.active.as_ref() {
            Some(active) => (
                active.output.control.callback_count.load(Ordering::Relaxed),
                active
                    .output
                    .control
                    .rendered_frames
                    .load(Ordering::Acquire),
            ),
            None => return,
        };
        if self
            .stall_watchdog
            .observe(Instant::now(), callbacks, rendered)
        {
            self.note_stall();
            let error = AudioError::audio_stalled(
                "Audio playback stopped responding.",
                Some(format!(
                    "no output callback progress for {} ms while playing",
                    STALL_TIMEOUT.as_millis()
                )),
            );
            self.recover_or_abort(error, true);
            return;
        }

        let fill_result = match self.active.as_mut() {
            Some(active) => fill_buffer(active),
            None => return,
        };
        if let Err(err) = fill_result {
            // Decoder/file errors are track-specific; abort directly rather
            // than rebuilding the output device.
            if err.kind.is_track_specific() {
                self.abort_with_error(err, true);
            } else {
                self.recover_or_abort(err, true);
            }
            return;
        }

        let (position_frames, position_ms, eof_reached, drain_delay) = match self.active.as_ref() {
            Some(active) => {
                let info = active.decoder.info();
                let rendered = active
                    .output
                    .control
                    .rendered_frames
                    .load(Ordering::Acquire);
                let latency_ms = active.output.latency_ms();
                let mut frames = audible_position_frames(
                    active.seek_base,
                    rendered,
                    latency_ms,
                    info.sample_rate,
                );
                if let Some(total) = info.total_frames {
                    frames = frames.min(total);
                }
                let mut ms = frames_to_ms(frames, info.sample_rate);
                // Reported device latency can change between callbacks. Never
                // regress a running position because of that jitter.
                if self.state.status == PlaybackStatus::Playing && ms < self.state.position_ms {
                    ms = self.state.position_ms;
                    let from_ms = ((ms as u128 * info.sample_rate.max(1) as u128) / 1000)
                        .min(u64::MAX as u128) as u64;
                    frames = match info.total_frames {
                        Some(total) => from_ms.min(total),
                        None => from_ms,
                    };
                }
                let eof_reached = active.decoder_done && rendered >= active.pushed_frames;
                (frames, ms, eof_reached, latency_ms)
            }
            None => return,
        };

        self.state.position_ms = position_ms;

        if eof_reached {
            let should_finish = match self.active.as_mut() {
                Some(active) => {
                    let since = *active.eof_since.get_or_insert_with(Instant::now);
                    since.elapsed() >= eof_drain_delay(drain_delay)
                }
                None => false,
            };
            if should_finish {
                self.finish_natural();
                return;
            }
        }

        // Keep the shared snapshot fresh for `player_get_state` / `state()`.
        match self.shared.lock() {
            Ok(mut guard) => guard.position_ms = position_ms,
            Err(poisoned) => poisoned.into_inner().position_ms = position_ms,
        }

        if self.last_position_emit.elapsed() >= POSITION_EMIT_INTERVAL {
            self.last_position_emit = Instant::now();
            if let Some(active) = self.active.as_ref() {
                self.capture_output_diagnostics(&active.output);
            }
            self.emitter.emit_position(&PositionEvent {
                playback_id: self.state.playback_id,
                state_revision: self.state.state_revision,
                position_ms,
                duration_ms: self.state.duration_ms,
                position_frames,
            });
        }
    }

    fn handle_play(&mut self, path: String, start_position_ms: u64) -> Result<(), AudioError> {
        // Validate/open the new file before disturbing current playback.
        let mut decoder = TrackDecoder::open(Path::new(&path))?;
        // Seek before building/prefilling output so the first audible samples
        // come from the requested position, not from frame zero.
        let (seek_base, actual_start_ms) = seek_decoder_to_start(&mut decoder, start_position_ms)?;
        let info = decoder.info().clone();

        // Reuse a healthy output stream only when native rate, channel mapping
        // and format/precision compatibility match; otherwise validate a new
        // configuration before tearing down existing playback.
        let can_reuse = self.active.as_ref().is_some_and(|active| {
            active.output.stream_error().is_none()
                && active.output.can_reuse_for_source(
                    info.channels as u16,
                    info.sample_rate,
                    info.bits_per_sample,
                )
        });
        let prepared = if can_reuse {
            None
        } else {
            Some(prepare_output(
                info.channels as u16,
                info.sample_rate,
                info.bits_per_sample,
            )?)
        };

        let mut reused_output: Option<OutputHandle> = None;
        if can_reuse {
            if let Some(active) = self.active.take() {
                self.capture_output_diagnostics(&active.output);
                let output = active.output;
                if flush_reused_output(&output, SEEK_FLUSH_TIMEOUT) {
                    reused_output = Some(output);
                }
                // On flush timeout the old output is dropped and rebuilt below,
                // so a delayed callback cannot touch newly prefetched audio.
            }
        }
        if reused_output.is_none() {
            if let Some(active) = self.active.as_ref() {
                self.capture_output_diagnostics(&active.output);
            }
            self.active = None;
        }
        self.reset_state();

        let output = match reused_output {
            Some(output) => output,
            None => self.build_output_with_retries(prepared, &info)?,
        };

        let mut active = ActivePlayback {
            decoder,
            output,
            seek_base,
            pushed_frames: 0,
            decoder_done: false,
            pending: Vec::new(),
            pending_offset: 0,
            eof_since: None,
        };

        // Pre-fill the ring while the stream is paused so the first callback
        // has audio to play.
        fill_buffer(&mut active)?;

        active.output.control.paused.store(false, Ordering::Release);
        active.output.play()?;

        let output_sample_rate = active.output.sample_rate;
        let output_sample_format = active.output.format_label().to_string();
        self.capture_output_diagnostics(&active.output);
        self.active = Some(active);
        self.next_playback_id = self.next_playback_id.wrapping_add(1).max(1);
        self.state = PlaybackState {
            status: PlaybackStatus::Playing,
            playback_id: self.next_playback_id,
            state_revision: self.state_revision,
            path: Some(path),
            duration_ms: info.duration_ms,
            position_ms: actual_start_ms,
            sample_rate: Some(info.sample_rate),
            bits_per_sample: (info.bits_per_sample > 0).then_some(info.bits_per_sample),
            channels: Some(info.channels),
            output_sample_rate: Some(output_sample_rate),
            output_sample_format: Some(output_sample_format),
            volume: self.volume,
        };
        self.last_position_emit = Instant::now();
        self.stall_watchdog.reset(Instant::now());
        self.sync_shared();
        Ok(())
    }

    fn build_output_with_retries(
        &mut self,
        initial: Option<PreparedOutput>,
        info: &TrackInfo,
    ) -> Result<OutputHandle, AudioError> {
        let mut prepared = initial;
        let mut last_error: Option<AudioError> = None;
        let total_attempts = OUTPUT_RECOVERY_ATTEMPTS as usize + 1;
        for attempt in 0..total_attempts {
            if attempt > 0 {
                if let Some(delay) = recovery_backoff((attempt - 1) as u8) {
                    thread::sleep(delay);
                }
                self.note_recovery_attempt();
            }
            let candidate_prepared = match prepared.take() {
                Some(prepared) => prepared,
                None => match prepare_output(
                    info.channels as u16,
                    info.sample_rate,
                    info.bits_per_sample,
                ) {
                    Ok(prepared) => prepared,
                    Err(err) => {
                        let recoverable = err.recoverable;
                        last_error = Some(err);
                        if !recoverable {
                            break;
                        }
                        continue;
                    }
                },
            };
            match build_output_from_prepared(candidate_prepared, self.volume) {
                Ok(output) => return Ok(output),
                Err(err) => {
                    let recoverable = err.recoverable;
                    last_error = Some(err);
                    if !recoverable {
                        break;
                    }
                }
            }
        }
        Err(last_error.unwrap_or_else(|| {
            AudioError::output_stream_failed("The audio output stream could not be created.", None)
        }))
    }

    /// Bounded recovery after an active output stream fails or stalls. The
    /// stream is dropped, the default output device is re-opened, a new stream
    /// is built, the decoder is seeked to the validated rendered position, the
    /// ring is prefilled, and playback resumes (or stays paused) with the same
    /// playback session id. Returns true if recovery succeeded.
    fn recover_or_abort(&mut self, initial_error: AudioError, emit_event: bool) -> bool {
        if !initial_error.kind.is_output_or_engine() {
            if self.active.is_some() {
                self.abort_with_error(initial_error, emit_event);
            }
            return false;
        }
        let Some(active) = self.active.take() else {
            return false;
        };
        let Some(mode) = recovery_mode_for_status(self.state.status) else {
            self.active = Some(active);
            return false;
        };

        let ActivePlayback {
            mut decoder,
            output: old_output,
            seek_base,
            ..
        } = active;
        let info = decoder.info().clone();
        let rendered = old_output.control.rendered_frames.load(Ordering::Acquire);
        let mut resume_frame = seek_base.saturating_add(rendered);
        if let Some(total) = info.total_frames {
            resume_frame = resume_frame.min(total);
        }
        self.capture_output_diagnostics(&old_output);
        drop(old_output);

        let mut last_error = initial_error.clone();
        for attempt in 0..OUTPUT_RECOVERY_ATTEMPTS {
            if let Some(delay) = recovery_backoff(attempt) {
                thread::sleep(delay);
            }
            self.note_recovery_attempt();

            let prepared = match prepare_output(
                info.channels as u16,
                info.sample_rate,
                info.bits_per_sample,
            ) {
                Ok(prepared) => prepared,
                Err(err) => {
                    let recoverable = err.recoverable;
                    last_error = err;
                    if !recoverable {
                        break;
                    }
                    continue;
                }
            };
            let output = match build_output_from_prepared(prepared, self.volume) {
                Ok(output) => output,
                Err(err) => {
                    let recoverable = err.recoverable;
                    last_error = err;
                    if !recoverable {
                        break;
                    }
                    continue;
                }
            };

            let actual_frame = match decoder.seek(resume_frame) {
                Ok(frame) => frame,
                Err(err) => {
                    last_error = err;
                    break;
                }
            };

            let mut candidate = ActivePlayback {
                decoder,
                output,
                seek_base: actual_frame,
                pushed_frames: 0,
                decoder_done: false,
                pending: Vec::new(),
                pending_offset: 0,
                eof_since: None,
            };

            if let Err(err) = fill_buffer(&mut candidate) {
                last_error = err;
                let ActivePlayback {
                    decoder: recovered_decoder,
                    ..
                } = candidate;
                decoder = recovered_decoder;
                continue;
            }

            match mode {
                RecoveryMode::ResumePlaying => {
                    candidate
                        .output
                        .control
                        .paused
                        .store(false, Ordering::Release);
                }
                RecoveryMode::StayPaused => {
                    candidate
                        .output
                        .control
                        .paused
                        .store(true, Ordering::Release);
                }
            }
            if let Err(err) = candidate.output.play() {
                last_error = err;
                let ActivePlayback {
                    decoder: recovered_decoder,
                    ..
                } = candidate;
                decoder = recovered_decoder;
                continue;
            }

            let output_sample_rate = candidate.output.sample_rate;
            let output_sample_format = candidate.output.format_label().to_string();
            self.capture_output_diagnostics(&candidate.output);
            self.active = Some(candidate);
            self.state.status = match mode {
                RecoveryMode::ResumePlaying => PlaybackStatus::Playing,
                RecoveryMode::StayPaused => PlaybackStatus::Paused,
            };
            self.state.position_ms = frames_to_ms(actual_frame, info.sample_rate);
            self.state.output_sample_rate = Some(output_sample_rate);
            self.state.output_sample_format = Some(output_sample_format);
            self.last_position_emit = Instant::now();
            self.stall_watchdog.reset(Instant::now());
            self.publish_state();
            return true;
        }

        let mut error = initial_error;
        let recovery_note = format!(
            "Recovery failed after {} attempt(s): {}",
            OUTPUT_RECOVERY_ATTEMPTS, last_error.message
        );
        match error.detail.as_mut() {
            Some(detail) => {
                detail.push(' ');
                detail.push_str(&recovery_note);
            }
            None => error.detail = Some(recovery_note),
        }
        self.abort_with_error(error, emit_event);
        false
    }

    fn pause(&mut self) {
        if self.state.status != PlaybackStatus::Playing {
            return;
        }
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let info = active.decoder.info();
        let rendered = active
            .output
            .control
            .rendered_frames
            .load(Ordering::Acquire);
        let mut frames = audible_position_frames(
            active.seek_base,
            rendered,
            active.output.latency_ms(),
            info.sample_rate,
        );
        if let Some(total) = info.total_frames {
            frames = frames.min(total);
        }
        let position_ms = frames_to_ms(frames, info.sample_rate);
        // The callback outputs silence
        // without consuming audio or advancing the position, so seeks can still
        // complete their flush handshake and output errors remain detectable.
        active.output.control.paused.store(true, Ordering::Release);
        self.state.status = PlaybackStatus::Paused;
        self.state.position_ms = position_ms;
        self.sync_shared();
    }

    fn resume(&mut self) {
        if self.state.status != PlaybackStatus::Paused {
            return;
        }
        let Some(active) = self.active.as_ref() else {
            // No output stream remains: clear stale track metadata instead of
            // publishing a stopped state that still points at the old track.
            self.reset_state();
            return;
        };
        active.output.control.paused.store(false, Ordering::Release);
        self.state.status = PlaybackStatus::Playing;
        self.last_position_emit = Instant::now();
        self.stall_watchdog.reset(Instant::now());
        self.sync_shared();
    }

    fn set_volume(&mut self, volume: u8) {
        let volume = volume.min(100);
        self.volume = volume;
        self.state.volume = volume;
        if let Some(active) = self.active.as_ref() {
            active.output.control.set_volume(volume);
        }
        self.sync_shared();
    }

    fn handle_seek(&mut self, position_ms: u64) -> Result<SeekOutcome, AudioError> {
        let (sample_rate, total_frames, was_playing) = {
            let active = match self.active.as_ref() {
                Some(active) => active,
                None => {
                    let mut error = AudioError::no_active_track();
                    error.playback_id = self.state.playback_id;
                    error.state_revision = self.state.state_revision;
                    return Err(error);
                }
            };
            let info = active.decoder.info();
            (
                info.sample_rate.max(1),
                info.total_frames,
                self.state.is_playing(),
            )
        };

        let target_frame = ((position_ms as u128 * sample_rate as u128) / 1000) as u64;
        if let Some(total) = total_frames {
            if target_frame >= total {
                // Seeking at or past the end finishes the track once. The
                // returned snapshot is already published; command_seek must
                // not publish state a second time.
                return match self.finish_natural() {
                    Some(state) => Ok(SeekOutcome::Finished(state)),
                    None => {
                        let mut error = AudioError::no_active_track();
                        error.playback_id = self.state.playback_id;
                        error.state_revision = self.state.state_revision;
                        Err(error)
                    }
                };
            }
        }

        let failure: Option<AudioError> = {
            let active = match self.active.as_mut() {
                Some(active) => active,
                None => return Err(AudioError::no_active_track()),
            };
            let control = Arc::clone(&active.output.control);

            // 1. Pause output before the flush handshake.
            control.paused.store(true, Ordering::Release);

            // 2. Request and await the flush acknowledgment.
            let epoch = control.flush_epoch.fetch_add(1, Ordering::AcqRel) + 1;
            if !wait_for_flush(&control, epoch, SEEK_FLUSH_TIMEOUT) {
                // Do not continue as if the flush succeeded. The engine aborts
                // this stream below, dropping the old ring/stream so a delayed
                // callback cannot discard newly prefetched audio.
                Some(AudioError::output_stream_failed(
                    "The audio output stopped responding during seek.",
                    Some(format!(
                        "seek flush epoch {epoch} was not acknowledged within {} ms",
                        SEEK_FLUSH_TIMEOUT.as_millis()
                    )),
                ))
            } else {
                // 3. Seek the decoder (stream remains paused).
                match active.decoder.seek(target_frame) {
                    Err(err) => Some(err),
                    Ok(actual_frame) => {
                        let refreshed = active.decoder.info().clone();
                        if !active.output.can_reuse_for_source(
                            refreshed.channels as u16,
                            refreshed.sample_rate,
                            refreshed.bits_per_sample,
                        ) {
                            Some(AudioError::output_format_unsupported(
                                "The audio file changed format during playback and no longer matches the active output stream.",
                                Some(format!(
                                    "reopened decoder is {} Hz / {} ch / {}-bit while active output is {} Hz / {} ch",
                                    refreshed.sample_rate,
                                    refreshed.channels,
                                    refreshed.bits_per_sample,
                                    active.output.sample_rate,
                                    active.output.channels
                                )),
                            ))
                        } else {
                            // 4. Reset frame counters consistently.
                            active.seek_base = actual_frame;
                            active.pushed_frames = 0;
                            active.decoder_done = false;
                            active.eof_since = None;
                            active.pending.clear();
                            active.pending_offset = 0;
                            control.rendered_frames.store(0, Ordering::Release);

                            // 5. Prefill the ring while output is still paused.
                            match fill_buffer(active) {
                                Err(err) => Some(err),
                                Ok(()) => {
                                    self.state.position_ms =
                                        frames_to_ms(actual_frame, refreshed.sample_rate);
                                    self.state.duration_ms = refreshed.duration_ms;
                                    self.state.sample_rate = Some(refreshed.sample_rate);
                                    self.state.bits_per_sample = (refreshed.bits_per_sample > 0)
                                        .then_some(refreshed.bits_per_sample);
                                    self.state.channels = Some(refreshed.channels);
                                    self.state.status = if was_playing {
                                        PlaybackStatus::Playing
                                    } else {
                                        PlaybackStatus::Paused
                                    };
                                    self.last_position_emit = Instant::now();
                                    self.stall_watchdog.reset(Instant::now());

                                    // 6. Unpause only after successful prefill, and
                                    // only if playback was active before the seek.
                                    apply_seek_resume_pause(&control, was_playing, true);
                                    None
                                }
                            }
                        }
                    }
                }
            }
        };

        if let Some(error) = failure {
            let attached = self.abort_with_error(error, false);
            return Err(attached);
        }
        self.sync_shared();
        Ok(SeekOutcome::Updated)
    }

    /// Track reached its end: stop the stream, keep the track metadata in the
    /// state, and park the position at the end. Idempotent per playback id.
    fn finish_natural(&mut self) -> Option<PlaybackState> {
        let active = self.active.as_ref()?;
        let playback_id = self.state.playback_id;
        if !self.completion_gate.try_complete(playback_id) {
            return None;
        }
        let info = active.decoder.info();
        let rendered = active
            .output
            .control
            .rendered_frames
            .load(Ordering::Acquire);
        let mut pos_frames = active.seek_base.saturating_add(rendered);
        if let Some(total) = info.total_frames {
            pos_frames = pos_frames.min(total);
        }
        let duration_ms = self.state.duration_ms;
        let position_ms = duration_ms.unwrap_or_else(|| frames_to_ms(pos_frames, info.sample_rate));
        let final_frames = info.total_frames.unwrap_or(pos_frames);
        let path = self.state.path.clone();
        self.capture_output_diagnostics(&active.output);

        // Dropping the handle stops and releases the CPAL stream.
        self.active = None;
        self.state.status = PlaybackStatus::Stopped;
        self.state.position_ms = position_ms;
        let published_state = self.publish_state();
        let state_revision = published_state.state_revision;
        self.emitter.emit_position(&PositionEvent {
            playback_id,
            state_revision,
            position_ms,
            duration_ms,
            position_frames: final_frames,
        });
        self.emitter.emit_track_ended(&TrackEndedEvent {
            playback_id,
            path,
            position_ms,
            duration_ms,
        });
        Some(published_state)
    }

    /// Stop playback because of an error and publish exactly one stopped state.
    /// Returns the structured error with the resulting state revision attached.
    fn abort_with_error(&mut self, mut error: AudioError, emit_event: bool) -> AudioError {
        let failing_playback_id = self.state.playback_id;
        if let Some(active) = self.active.as_ref() {
            self.capture_output_diagnostics(&active.output);
        }
        self.active = None;
        self.reset_state();
        let state = self.publish_state();
        let attached_playback_id = if error.playback_id == 0 {
            failing_playback_id
        } else {
            error.playback_id
        };
        error = error.with_context(attached_playback_id, state.state_revision);
        self.note_error_diagnostics(&error);
        if emit_event {
            self.emitter.emit_error(&error);
        }
        error
    }

    fn reset_state(&mut self) {
        self.state = PlaybackState::stopped(self.volume);
    }

    fn sync_shared(&self) {
        match self.shared.lock() {
            Ok(mut guard) => *guard = self.state.clone(),
            Err(poisoned) => *poisoned.into_inner() = self.state.clone(),
        }
    }

    fn publish_state(&mut self) -> PlaybackState {
        self.state_revision = self.state_revision.saturating_add(1);
        self.state.state_revision = self.state_revision;
        let state = self.state.clone();
        self.sync_shared();
        self.emitter.emit_state(&state);
        state
    }

    fn capture_output_diagnostics(&self, output: &OutputHandle) {
        let mut diagnostics = lock_diagnostics(&self.diagnostics);
        diagnostics.underruns = output.control.underruns.load(Ordering::Relaxed);
        diagnostics.callback_count = output.control.callback_count.load(Ordering::Relaxed);
        diagnostics.delivered_frames = output.control.rendered_frames.load(Ordering::Acquire);
        diagnostics.output_latency_ms = output.control.latency_ms();
        diagnostics.output_device = Some(output.device_name.clone());
        diagnostics.output_device_id = Some(output.device_id.clone());
        diagnostics.output_channels = Some(u32::from(output.channels));
        diagnostics.output_channel_mapping = Some(
            if output.duplicate_mono_to_stereo {
                "mono duplicated to stereo"
            } else if output.downmix_stereo_to_mono {
                "stereo downmixed to mono"
            } else {
                "exact channel layout"
            }
            .to_string(),
        );
        diagnostics.output_device_fallback = output.fallback_reason.clone();
    }

    fn note_recovery_attempt(&self) {
        lock_diagnostics(&self.diagnostics).recovery_attempts += 1;
    }

    fn note_stall(&self) {
        lock_diagnostics(&self.diagnostics).stall_count += 1;
    }

    fn note_error_diagnostics(&self, error: &AudioError) {
        lock_diagnostics(&self.diagnostics).last_error_kind = Some(error.kind);
    }
}

fn lock_diagnostics(
    diagnostics: &Mutex<PlaybackDiagnostics>,
) -> std::sync::MutexGuard<'_, PlaybackDiagnostics> {
    match diagnostics.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Top up the ring with decoded audio until the ring is full or the decoder is
/// exhausted. Runs on the engine thread, where allocation and blocking I/O are
/// fine. Never pushes partial frames.
fn fill_buffer(active: &mut ActivePlayback) -> Result<(), AudioError> {
    let src_channels = active.decoder.info().channels as usize;
    let out_channels = active.output.channels as usize;
    let duplicate = active.output.duplicate_mono_to_stereo;
    let downmix = active.output.downmix_stereo_to_mono;
    let expected_out = if duplicate {
        src_channels * 2
    } else if downmix {
        1
    } else {
        src_channels
    };
    debug_assert_eq!(out_channels, expected_out);
    let mut budget = FillBudget::new();

    loop {
        if active.pending_offset >= active.pending.len() {
            if active.decoder_done {
                break;
            }
            if !budget.take() {
                // Yield back to the engine loop so Pause/Stop/Next/Shutdown
                // commands can be handled during expensive decoding.
                break;
            }
            match active.decoder.next_block()? {
                Some(block) => {
                    active.pending.clear();
                    active.pending.extend_from_slice(block.samples);
                    active.pending_offset = 0;
                }
                None => {
                    active.pending.clear();
                    active.pending_offset = 0;
                    active.decoder_done = true;
                    break;
                }
            }
        }

        let available = active.pending.len() - active.pending_offset;
        let remaining_source_frames = available / src_channels;
        if remaining_source_frames == 0 {
            active.pending.clear();
            active.pending_offset = 0;
            continue;
        }
        let free_frames = active.output.producer.slots() / out_channels;
        if free_frames == 0 {
            break;
        }

        let frames = free_frames.min(remaining_source_frames);
        for _ in 0..frames {
            let frame_start = active.pending_offset;
            active.pending_offset += src_channels;
            if downmix {
                let left = active.pending[frame_start];
                let right = active.pending[frame_start + 1];
                active
                    .output
                    .producer
                    .push_i32(downmix_stereo_sample(left, right));
            } else {
                for channel in 0..src_channels {
                    let sample = active.pending[frame_start + channel];
                    active.output.producer.push_i32(sample);
                    if duplicate {
                        active.output.producer.push_i32(sample);
                    }
                }
            }
        }
        active.pushed_frames += frames as u64;
    }
    Ok(())
}

fn downmix_stereo_sample(left: i32, right: i32) -> i32 {
    ((i64::from(left) + i64::from(right)) / 2) as i32
}

fn frames_to_ms(frames: u64, sample_rate: u32) -> u64 {
    let sample_rate = sample_rate.max(1) as u128;
    ((frames as u128 * 1000) / sample_rate) as u64
}

fn validate_output_device_selection<F>(
    device_id: Option<String>,
    exists: F,
) -> Result<Option<String>, AudioError>
where
    F: Fn(&str) -> bool,
{
    match device_id {
        None => Ok(None),
        Some(id) if id.trim().is_empty() => Ok(None),
        Some(id) => {
            if exists(&id) {
                Ok(Some(id))
            } else {
                Err(AudioError::output_device_unavailable(
                    "The selected audio output device is not available.",
                    Some(format!(
                        "output device id {id} is not currently exposed by CPAL"
                    )),
                ))
            }
        }
    }
}

/// Convert rendered (device-buffer submitted) frames into an approximate
/// audible position by subtracting the CPAL-reported latency. When the
/// backend reports zero latency this is a no-op; the result never goes behind
/// the segment's seek base.
fn audible_position_frames(
    seek_base: u64,
    rendered_frames: u64,
    latency_ms: u64,
    sample_rate: u32,
) -> u64 {
    let rate = sample_rate.max(1) as u128;
    let latency_frames = ((latency_ms as u128 * rate) / 1000).min(u64::MAX as u128) as u64;
    seek_base.saturating_add(rendered_frames.saturating_sub(latency_frames))
}

/// Seek a freshly opened decoder to the requested playback start before any
/// output stream is started. Returns `(actual_frame, actual_position_ms)`.
/// Positions at or beyond the end are clamped to the last frame so pressing
/// Play at a saved end position still has a well-defined last-sample start.
fn seek_decoder_to_start(
    decoder: &mut TrackDecoder,
    start_position_ms: u64,
) -> Result<(u64, u64), AudioError> {
    if start_position_ms == 0 {
        return Ok((0, 0));
    }
    let (sample_rate, total_frames) = {
        let info = decoder.info();
        (info.sample_rate.max(1), info.total_frames)
    };
    let requested =
        ((start_position_ms as u128 * sample_rate as u128) / 1000).min(u64::MAX as u128) as u64;
    let target_frame = match total_frames {
        Some(0) => 0,
        Some(total) => requested.min(total - 1),
        None => requested,
    };
    let actual_frame = if target_frame > 0 {
        decoder.seek(target_frame)?
    } else {
        0
    };
    let actual_ms = frames_to_ms(actual_frame, sample_rate);
    Ok((actual_frame, actual_ms))
}

#[cfg(test)]
mod tests {
    use super::super::output::OutputControl;
    use super::*;

    #[derive(Default)]
    struct RecordingEmitter {
        states: Mutex<Vec<PlaybackState>>,
        positions: Mutex<Vec<PositionEvent>>,
        errors: Mutex<Vec<AudioError>>,
        ended: Mutex<Vec<TrackEndedEvent>>,
    }

    impl EngineEmitter for RecordingEmitter {
        fn emit_state(&self, state: &PlaybackState) {
            self.states.lock().unwrap().push(state.clone());
        }
        fn emit_position(&self, position: &PositionEvent) {
            self.positions.lock().unwrap().push(position.clone());
        }
        fn emit_error(&self, error: &AudioError) {
            self.errors.lock().unwrap().push(error.clone());
        }
        fn emit_track_ended(&self, ended: &TrackEndedEvent) {
            self.ended.lock().unwrap().push(ended.clone());
        }
    }

    fn test_engine(
        cmd_rx: Receiver<QueuedCommand>,
        shared: Arc<Mutex<PlaybackState>>,
        diagnostics: Arc<Mutex<PlaybackDiagnostics>>,
        emitter: Arc<RecordingEmitter>,
        state: PlaybackState,
        volume: u8,
        next_playback_id: u64,
        state_revision: u64,
    ) -> Engine {
        Engine {
            emitter,
            cmd_rx,
            shared,
            diagnostics,
            state,
            volume,
            active: None,
            next_playback_id,
            state_revision,
            last_position_emit: Instant::now(),
            stall_watchdog: StallWatchdog::new(Instant::now()),
            completion_gate: CompletionGate::default(),
            shutdown_requested: false,
            last_device_reconnect_check: None,
        }
    }

    fn write_test_wav(path: &Path, frames: usize) {
        let channels: u16 = 2;
        let sample_rate: u32 = 8000;
        let bits_per_sample: u16 = 16;
        let data_len = frames * channels as usize * 2;
        let mut bytes = Vec::with_capacity(44 + data_len);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
        bytes.extend_from_slice(&(channels * 2).to_le_bytes());
        bytes.extend_from_slice(&bits_per_sample.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
        for index in 0..frames * channels as usize {
            let sample = ((index % 2000) as i16 - 1000).to_le_bytes();
            bytes.extend_from_slice(&sample);
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn positioned_play_seeks_decoder_before_prefill() {
        let dir =
            std::env::temp_dir().join(format!("my-music-player-play-at-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.wav");
        write_test_wav(&path, 800);

        let mut decoder = TrackDecoder::open(&path).unwrap();
        assert_eq!(seek_decoder_to_start(&mut decoder, 0).unwrap(), (0, 0));
        drop(decoder);

        // 50 ms at 8 kHz is frame 400; the initial state reports 50 ms, not 0.
        let mut decoder = TrackDecoder::open(&path).unwrap();
        assert_eq!(seek_decoder_to_start(&mut decoder, 50).unwrap(), (400, 50));
        drop(decoder);

        // Positions at or beyond the end clamp to the final frame.
        let mut decoder = TrackDecoder::open(&path).unwrap();
        let (frame, ms) = seek_decoder_to_start(&mut decoder, 5_000).unwrap();
        assert_eq!(frame, 799);
        assert_eq!(ms, frames_to_ms(799, 8_000));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shutdown_command_stops_active_playing_state_and_terminates_thread() {
        let (tx, rx) = mpsc::channel();
        let emitter = Arc::new(RecordingEmitter::default());
        let playing = PlaybackState {
            status: PlaybackStatus::Playing,
            playback_id: 9,
            state_revision: 4,
            path: Some("/music/a.flac".to_string()),
            duration_ms: Some(180_000),
            position_ms: 1000,
            sample_rate: Some(44_100),
            bits_per_sample: Some(16),
            channels: Some(2),
            output_sample_rate: Some(44_100),
            output_sample_format: Some("i16".to_string()),
            volume: 80,
        };
        let shared = Arc::new(Mutex::new(playing.clone()));
        let diagnostics = Arc::new(Mutex::new(PlaybackDiagnostics::default()));
        let engine = test_engine(
            rx,
            Arc::clone(&shared),
            Arc::clone(&diagnostics),
            Arc::clone(&emitter),
            playing,
            80,
            9,
            4,
        );
        let handle = thread::spawn(move || {
            let mut engine = engine;
            engine.run();
        });

        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(QueuedCommand {
            command: EngineCommand::Shutdown { reply: reply_tx },
            cancelled: Arc::new(AtomicBool::new(false)),
        })
        .unwrap();
        let state = reply_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("shutdown reply")
            .expect("shutdown state");
        assert_eq!(state.status, PlaybackStatus::Stopped);
        assert_eq!(state.playback_id, 0);
        assert!(state.path.is_none());
        handle.join().expect("engine thread terminates");

        let shared_state = shared.lock().unwrap();
        assert_eq!(shared_state.status, PlaybackStatus::Stopped);
        assert!(emitter
            .states
            .lock()
            .unwrap()
            .iter()
            .any(|snapshot| snapshot.status == PlaybackStatus::Stopped));
    }

    #[test]
    fn engine_health_after_simulated_panic_clears_stale_state() {
        let playing = PlaybackState {
            status: PlaybackStatus::Playing,
            playback_id: 7,
            state_revision: 5,
            path: Some("/music/a.flac".to_string()),
            duration_ms: Some(120_000),
            position_ms: 2000,
            sample_rate: Some(44_100),
            bits_per_sample: Some(16),
            channels: Some(2),
            output_sample_rate: Some(44_100),
            output_sample_format: Some("i16".to_string()),
            volume: 100,
        };
        let shared = Arc::new(Mutex::new(playing));
        let health = Arc::new(AtomicU8::new(EngineStatus::Running as u8));
        let diagnostics = Arc::new(Mutex::new(PlaybackDiagnostics::default()));
        let emitter = Arc::new(RecordingEmitter::default());

        run_monitored_engine(
            Arc::clone(&shared),
            Arc::clone(&health),
            Arc::clone(&diagnostics),
            emitter.clone(),
            || panic!("simulated engine panic"),
        );

        assert_eq!(
            EngineStatus::from_raw(health.load(Ordering::Acquire)),
            EngineStatus::Panicked
        );
        let state = shared.lock().unwrap();
        assert_eq!(state.status, PlaybackStatus::Stopped);
        assert_eq!(state.playback_id, 0);
        assert!(state.path.is_none());
        assert_eq!(state.state_revision, 6);
        drop(state);

        let errors = emitter.errors.lock().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind, AudioErrorKind::EngineError);
        assert_eq!(errors[0].playback_id, 7);
        assert_eq!(errors[0].state_revision, 6);
        assert!(emitter
            .states
            .lock()
            .unwrap()
            .iter()
            .any(|snapshot| snapshot.status == PlaybackStatus::Stopped));
        assert_eq!(
            diagnostics.lock().unwrap().last_error_kind,
            Some(AudioErrorKind::EngineError)
        );
    }

    #[test]
    fn blocking_command_timeout_marks_cancelled_and_returns_engine_error() {
        let (_reply_tx, reply_rx) = mpsc::sync_channel::<Result<PlaybackState, AudioError>>(1);
        let cancelled = AtomicBool::new(false);
        let err = wait_for_reply(reply_rx, Duration::from_millis(10), &cancelled)
            .expect_err("timeout must be reported");
        assert_eq!(err.kind, AudioErrorKind::EngineError);
        assert!(err.message.contains("did not respond"), "{}", err.message);
        assert!(cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn cancelled_queued_command_is_skipped_without_state_change() {
        let (tx, rx) = mpsc::channel();
        let emitter = Arc::new(RecordingEmitter::default());
        let stopped = PlaybackState::stopped(100);
        let shared = Arc::new(Mutex::new(stopped.clone()));
        let diagnostics = Arc::new(Mutex::new(PlaybackDiagnostics::default()));
        let engine = test_engine(
            rx,
            Arc::clone(&shared),
            Arc::clone(&diagnostics),
            Arc::clone(&emitter),
            stopped,
            100,
            0,
            0,
        );
        let handle = thread::spawn(move || {
            let mut engine = engine;
            engine.run();
        });

        let (cancelled_reply_tx, cancelled_reply_rx) = mpsc::sync_channel(1);
        tx.send(QueuedCommand {
            command: EngineCommand::Pause {
                reply: cancelled_reply_tx,
            },
            cancelled: Arc::new(AtomicBool::new(true)),
        })
        .unwrap();
        // The skipped command drops its reply sender without executing.
        assert!(cancelled_reply_rx
            .recv_timeout(Duration::from_millis(100))
            .is_err());

        let (shutdown_tx, shutdown_rx) = mpsc::sync_channel(1);
        tx.send(QueuedCommand {
            command: EngineCommand::Shutdown { reply: shutdown_tx },
            cancelled: Arc::new(AtomicBool::new(false)),
        })
        .unwrap();
        shutdown_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("shutdown reply")
            .expect("shutdown state");
        handle.join().expect("engine thread terminates");
        assert_eq!(shared.lock().unwrap().status, PlaybackStatus::Stopped);
    }

    #[test]
    fn fill_decode_budget_bounds_work_per_tick() {
        let mut budget = FillBudget::new();
        let mut allowed = 0usize;
        while budget.take() {
            allowed += 1;
        }
        assert_eq!(allowed, MAX_FILL_DECODE_BLOCKS);
        assert!(!budget.take());
    }

    #[test]
    fn frames_to_ms_uses_source_sample_rate() {
        assert_eq!(frames_to_ms(0, 44_100), 0);
        assert_eq!(frames_to_ms(44_100, 44_100), 1000);
        assert_eq!(frames_to_ms(22_050, 44_100), 500);
        assert_eq!(frames_to_ms(48_000, 48_000), 1000);
        assert_eq!(frames_to_ms(1, 44_100), 0);
        assert_eq!(frames_to_ms(100, 0), 100_000); // defensive: never divides by zero
    }

    #[test]
    fn playback_state_serializes_with_camel_case_keys_and_lowercase_status() {
        let state = PlaybackState {
            status: PlaybackStatus::Playing,
            playback_id: 7,
            state_revision: 11,
            path: Some("/music/track.flac".to_string()),
            duration_ms: Some(123_456),
            position_ms: 4200,
            sample_rate: Some(44_100),
            bits_per_sample: Some(16),
            channels: Some(2),
            output_sample_rate: Some(44_100),
            output_sample_format: Some("i16".to_string()),
            volume: 80,
        };
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["status"], "playing");
        assert_eq!(json["playbackId"], 7);
        assert_eq!(json["stateRevision"], 11);
        assert_eq!(json["path"], "/music/track.flac");
        assert_eq!(json["durationMs"], 123_456);
        assert_eq!(json["positionMs"], 4200);
        assert_eq!(json["sampleRate"], 44_100);
        assert_eq!(json["bitsPerSample"], 16);
        assert_eq!(json["channels"], 2);
        assert_eq!(json["outputSampleRate"], 44_100);
        assert_eq!(json["outputSampleFormat"], "i16");
        assert_eq!(json["volume"], 80);
        assert!(json.get("duration_ms").is_none());
        assert!(json.get("position_ms").is_none());

        let paused = serde_json::to_value(PlaybackStatus::Paused).unwrap();
        assert_eq!(paused, "paused");
        let stopped = serde_json::to_value(PlaybackStatus::Stopped).unwrap();
        assert_eq!(stopped, "stopped");

        let stopped_state = PlaybackState::stopped(55);
        let json = serde_json::to_value(&stopped_state).unwrap();
        assert_eq!(json["status"], "stopped");
        assert_eq!(json["playbackId"], 0);
        assert_eq!(json["stateRevision"], 0);
        assert_eq!(json["volume"], 55);
        assert!(json["path"].is_null());
        assert_eq!(json["positionMs"], 0);
    }

    #[test]
    fn event_payloads_serialize_with_camel_case_keys() {
        let position = PositionEvent {
            playback_id: 3,
            state_revision: 11,
            position_ms: 1500,
            duration_ms: Some(200_000),
            position_frames: 72_000,
        };
        let json = serde_json::to_value(&position).unwrap();
        assert_eq!(json["playbackId"], 3);
        assert_eq!(json["stateRevision"], 11);
        assert_eq!(json["positionMs"], 1500);
        assert_eq!(json["durationMs"], 200_000);
        assert_eq!(json["positionFrames"], 72_000);

        let ended = TrackEndedEvent {
            playback_id: 3,
            path: Some("/music/track.flac".to_string()),
            position_ms: 200_000,
            duration_ms: Some(200_000),
        };
        let json = serde_json::to_value(&ended).unwrap();
        assert_eq!(json["playbackId"], 3);
        assert_eq!(json["path"], "/music/track.flac");
        assert_eq!(json["positionMs"], 200_000);
        assert_eq!(json["durationMs"], 200_000);

        let error = AudioError::output_stream_failed(
            "The audio output stream failed.",
            Some("CPAL backend error".to_string()),
        )
        .with_context(3, 11);
        let json = serde_json::to_value(&error).unwrap();
        assert_eq!(json["kind"], "output_stream_failed");
        assert_eq!(json["message"], "The audio output stream failed.");
        assert_eq!(json["playbackId"], 3);
        assert_eq!(json["recoverable"], true);
        assert_eq!(json["detail"], "CPAL backend error");
        assert_eq!(json["stateRevision"], 11);
    }

    #[test]
    fn event_names_only_use_characters_tauri_accepts() {
        for name in [EVENT_STATE, EVENT_POSITION, EVENT_ERROR, EVENT_TRACK_ENDED] {
            assert!(
                name.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '/' | ':' | '_')),
                "invalid event name: {name}"
            );
        }
    }

    #[test]
    fn device_failure_while_playing_selects_resume_and_is_recoverable() {
        assert_eq!(
            recovery_mode_for_status(PlaybackStatus::Playing),
            Some(RecoveryMode::ResumePlaying)
        );
        let error = StreamErrorCode::DeviceUnavailable
            .into_audio_error()
            .unwrap();
        assert_eq!(error.kind, AudioErrorKind::OutputDeviceUnavailable);
        assert!(error.recoverable);
        assert!(recovery_backoff(0).is_some());
    }

    #[test]
    fn device_failure_while_paused_is_detected_and_stays_paused() {
        assert_eq!(
            recovery_mode_for_status(PlaybackStatus::Paused),
            Some(RecoveryMode::StayPaused)
        );
        assert_eq!(recovery_mode_for_status(PlaybackStatus::Stopped), None);

        // A paused control records a fatal CPAL error and is detectable by the
        // engine's paused poll path without touching the ring.
        let control = OutputControl::new(100);
        assert!(control.paused.load(Ordering::Acquire));
        control.record_stream_error(StreamErrorCode::StreamFailed);
        assert_eq!(control.stream_error(), Some(StreamErrorCode::StreamFailed));
        let error = control.stream_error().unwrap().into_audio_error().unwrap();
        assert_eq!(error.kind, AudioErrorKind::OutputStreamFailed);
        assert!(error.recoverable);
        assert!(control.paused.load(Ordering::Acquire));
    }

    #[test]
    fn recovery_attempts_are_bounded_with_backoff() {
        let delays: Vec<Duration> = (0..=OUTPUT_RECOVERY_ATTEMPTS)
            .filter_map(recovery_backoff)
            .collect();
        assert_eq!(delays.len(), OUTPUT_RECOVERY_ATTEMPTS as usize);
        assert_eq!(
            delays,
            vec![Duration::from_millis(80), Duration::from_millis(200)]
        );
        assert!(recovery_backoff(OUTPUT_RECOVERY_ATTEMPTS).is_none());
        assert!(recovery_backoff(u8::MAX).is_none());
    }

    #[test]
    fn seek_flush_timeout_prevents_unpause_and_late_flush_is_rejected() {
        let control = OutputControl::new(100);
        control.paused.store(false, Ordering::Release);
        let epoch = control.flush_epoch.fetch_add(1, Ordering::AcqRel) + 1;

        // No callback acknowledges the flush: timeout must fail, and the
        // seek-ordering helper must keep output paused even if prefill failed.
        assert!(!wait_for_flush(&control, epoch, Duration::from_millis(5)));
        apply_seek_resume_pause(&control, true, false);
        assert!(control.paused.load(Ordering::Acquire));

        // A late acknowledgment after the timeout must not cause the helper to
        // unpause; the engine aborts/drops the timed-out stream instead.
        control.flushed_epoch.store(epoch, Ordering::Release);
        assert!(wait_for_flush(&control, epoch, Duration::from_millis(5)));
        apply_seek_resume_pause(&control, true, false);
        assert!(control.paused.load(Ordering::Acquire));

        // Successful prefill unpauses only when playback was previously playing.
        apply_seek_resume_pause(&control, true, true);
        assert!(!control.paused.load(Ordering::Acquire));
        apply_seek_resume_pause(&control, false, true);
        assert!(control.paused.load(Ordering::Acquire));
    }

    #[test]
    fn eof_drain_delay_accounts_for_reported_output_latency() {
        assert_eq!(eof_drain_delay(0), Duration::from_millis(100));
        assert_eq!(eof_drain_delay(250), Duration::from_millis(350));
        assert_eq!(
            eof_drain_delay(u64::MAX),
            Duration::from_millis(100 + EOF_DRAIN_MAX_LATENCY_MS)
        );
    }

    #[test]
    fn natural_completion_is_idempotent_per_playback_session() {
        let mut gate = CompletionGate::default();
        assert!(gate.try_complete(4));
        assert!(!gate.try_complete(4));
        assert!(gate.try_complete(5));
        assert!(!gate.try_complete(5));
    }

    #[test]
    fn seek_to_end_result_is_already_published_and_not_published_again() {
        let stopped = PlaybackState::stopped(100);
        let finished = SeekOutcome::Finished(stopped.clone());
        assert!(finished.already_published());
        assert_eq!(finished.into_state(), Some(stopped));

        let updated = SeekOutcome::Updated;
        assert!(!updated.already_published());
        assert_eq!(updated.into_state(), None);
    }

    #[test]
    fn stall_watchdog_detects_missing_callback_progress_without_false_positives() {
        let base = Instant::now();
        let mut watchdog = StallWatchdog::new(base);

        // First observation establishes a baseline.
        assert!(!watchdog.observe(base, 10, 1000));
        assert!(!watchdog.observe(base + Duration::from_millis(1000), 10, 1000));

        // Callback or rendered progress resets the timer.
        assert!(!watchdog.observe(base + Duration::from_millis(1200), 11, 1000));
        assert!(!watchdog.observe(base + Duration::from_millis(2500), 11, 1000));
        assert!(!watchdog.observe(base + Duration::from_millis(3000), 11, 1200));

        // No progress for the stall timeout triggers.
        assert!(watchdog.observe(base + Duration::from_millis(5000), 11, 1200));

        // Resetting after seek/resume prevents carrying stale stall time over.
        watchdog.reset(base + Duration::from_millis(5000));
        assert!(!watchdog.observe(base + Duration::from_millis(5001), 11, 1200));
        assert!(!watchdog.observe(base + Duration::from_millis(6500), 11, 1200));
    }

    #[test]
    fn stereo_downmix_averages_without_overflow() {
        assert_eq!(downmix_stereo_sample(0, 0), 0);
        assert_eq!(downmix_stereo_sample(i32::MAX, i32::MAX), i32::MAX);
        assert_eq!(downmix_stereo_sample(i32::MIN, i32::MIN), i32::MIN);
        assert_eq!(downmix_stereo_sample(100, -200), -50);
    }

    #[test]
    fn diagnostics_serialize_in_camel_case() {
        let diagnostics = PlaybackDiagnostics {
            underruns: 2,
            callback_count: 100,
            delivered_frames: 48_000,
            output_latency_ms: 12,
            stall_count: 1,
            recovery_attempts: 2,
            last_error_kind: Some(AudioErrorKind::AudioStalled),
            output_device: Some("Built-in Audio".into()),
            output_device_id: Some("Built-in Audio".into()),
            output_channels: Some(2),
            output_channel_mapping: Some("exact channel layout".into()),
            output_device_fallback: None,
        };
        let json = serde_json::to_value(&diagnostics).unwrap();
        assert_eq!(json["underruns"], 2);
        assert_eq!(json["callbackCount"], 100);
        assert_eq!(json["deliveredFrames"], 48_000);
        assert_eq!(json["outputLatencyMs"], 12);
        assert_eq!(json["stallCount"], 1);
        assert_eq!(json["recoveryAttempts"], 2);
        assert_eq!(json["lastErrorKind"], "audio_stalled");
        assert_eq!(json["outputChannels"], 2);
        assert_eq!(json["outputChannelMapping"], "exact channel layout");
    }

    #[test]
    fn audible_position_subtracts_reported_latency_without_rewinding_before_seek_base() {
        // 100 ms at 8 kHz is 800 frames; rendered 4000 from a 8000 seek base
        // maps to an audible position of frame 11200 (1400 ms).
        assert_eq!(audible_position_frames(8000, 4000, 100, 8000), 11200);
        // Zero reported latency leaves the rendered position unchanged.
        assert_eq!(audible_position_frames(400, 1200, 0, 48000), 1600);
        // Latency larger than rendered frames clamps at the seek base.
        assert_eq!(audible_position_frames(8000, 200, 100, 8000), 8000);
        assert_eq!(audible_position_frames(0, 200, 100, 8000), 0);
        // Fractional frame conversion floors rather than overshooting.
        assert_eq!(audible_position_frames(0, 4800, 50, 44100), 2595);
        assert_eq!(frames_to_ms(2595, 44100), 58);
    }

    #[test]
    fn position_emit_interval_is_fine_grained_for_lyric_sync() {
        assert!(POSITION_EMIT_INTERVAL <= Duration::from_millis(50));
        assert!(ENGINE_TICK < POSITION_EMIT_INTERVAL);
    }

    #[test]
    fn output_device_selection_rejects_missing_devices_before_changing_state() {
        assert_eq!(
            validate_output_device_selection(None, |_| false).unwrap(),
            None
        );
        assert_eq!(
            validate_output_device_selection(Some("  ".into()), |_| false).unwrap(),
            None
        );
        assert_eq!(
            validate_output_device_selection(Some("alsa:hw:0,0".into()), |id| {
                id == "alsa:hw:0,0"
            })
            .unwrap(),
            Some("alsa:hw:0,0".to_string())
        );
        let error =
            validate_output_device_selection(Some("missing:device".into()), |_| false).unwrap_err();
        assert_eq!(error.kind, AudioErrorKind::OutputDeviceUnavailable);
        assert!(error.recoverable);
        assert_eq!(
            error.message,
            "The selected audio output device is not available."
        );
    }

    #[test]
    fn preferred_device_reconnect_waits_for_fallback_and_interval() {
        let now = Instant::now();
        let interval = Duration::from_millis(1_500);

        assert!(!preferred_device_reconnect_due(
            now, None, None, "default", true, interval,
        ));
        assert!(!preferred_device_reconnect_due(
            now,
            None,
            Some("preferred"),
            "preferred",
            true,
            interval,
        ));
        assert!(!preferred_device_reconnect_due(
            now,
            None,
            Some("preferred"),
            "default",
            false,
            interval,
        ));
        assert!(preferred_device_reconnect_due(
            now,
            None,
            Some("preferred"),
            "default",
            true,
            interval,
        ));
        assert!(!preferred_device_reconnect_due(
            now,
            Some(now),
            Some("preferred"),
            "default",
            true,
            interval,
        ));
        assert!(preferred_device_reconnect_due(
            now + interval,
            Some(now),
            Some("preferred"),
            "default",
            true,
            interval,
        ));
    }

    #[test]
    fn output_switch_state_preserves_playback_identity() {
        let mut state = PlaybackState {
            status: PlaybackStatus::Playing,
            playback_id: 42,
            state_revision: 9,
            path: Some("/music/track.flac".to_string()),
            duration_ms: Some(180_000),
            position_ms: 1_000,
            sample_rate: Some(44_100),
            bits_per_sample: Some(24),
            channels: Some(2),
            output_sample_rate: Some(44_100),
            output_sample_format: Some("i32".to_string()),
            volume: 73,
        };
        apply_output_switch_state(
            &mut state,
            RecoveryMode::StayPaused,
            88_200,
            44_100,
            48_000,
            "f32".to_string(),
        );
        assert_eq!(state.status, PlaybackStatus::Paused);
        assert_eq!(state.playback_id, 42);
        assert_eq!(state.state_revision, 9);
        assert_eq!(state.path.as_deref(), Some("/music/track.flac"));
        assert_eq!(state.duration_ms, Some(180_000));
        assert_eq!(state.position_ms, 2_000);
        assert_eq!(state.sample_rate, Some(44_100));
        assert_eq!(state.bits_per_sample, Some(24));
        assert_eq!(state.channels, Some(2));
        assert_eq!(state.output_sample_rate, Some(48_000));
        assert_eq!(state.output_sample_format.as_deref(), Some("f32"));
        assert_eq!(state.volume, 73);
    }

    #[test]
    fn resume_without_active_stream_resets_stale_track_state() {
        let (_tx, rx) = mpsc::channel();
        let emitter = Arc::new(RecordingEmitter::default());
        let paused = PlaybackState {
            status: PlaybackStatus::Paused,
            playback_id: 12,
            state_revision: 4,
            path: Some("/music/missing.flac".to_string()),
            duration_ms: Some(60_000),
            position_ms: 12_000,
            sample_rate: Some(44_100),
            bits_per_sample: Some(16),
            channels: Some(2),
            output_sample_rate: Some(44_100),
            output_sample_format: Some("i16".to_string()),
            volume: 65,
        };
        let shared = Arc::new(Mutex::new(paused.clone()));
        let diagnostics = Arc::new(Mutex::new(PlaybackDiagnostics::default()));
        let mut engine = test_engine(
            rx,
            Arc::clone(&shared),
            diagnostics,
            emitter,
            paused,
            65,
            12,
            4,
        );

        engine.resume();
        assert_eq!(engine.state.status, PlaybackStatus::Stopped);
        assert_eq!(engine.state.playback_id, 0);
        assert_eq!(engine.state.path, None);
        assert_eq!(engine.state.position_ms, 0);
        assert_eq!(engine.state.volume, 65);
    }
}
