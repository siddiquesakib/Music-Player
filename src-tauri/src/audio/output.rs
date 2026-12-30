//! CPAL output stream management.
//!
//! The output callback runs on the audio thread and must stay real-time safe:
//! it only touches atomics and the lock-free ring buffer consumer — no locks,
//! allocations, logging, or file I/O.

use std::collections::BTreeMap;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceId, FromSample, Sample, SampleFormat, SizedSample, StreamConfig, I24, U24};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};

use super::AudioError;

/// Target amount of audio buffered in the ring between the engine thread and
/// the output callback.
pub const TARGET_BUFFER_MS: u64 = 500;
const MIN_RING_CAPACITY_SAMPLES: usize = 8192;

/// Simplified description of a supported device configuration range, used by
/// the pure output-selection logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatRange {
    pub sample_format: SampleFormat,
    pub channels: u16,
    pub min_sample_rate: u32,
    pub max_sample_rate: u32,
}

/// The device configuration chosen for a source stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChosenOutput {
    pub sample_format: SampleFormat,
    pub channels: u16,
    pub sample_rate: u32,
    /// True when a mono source is duplicated to both channels of a stereo device.
    pub duplicate_mono_to_stereo: bool,
    /// True when a stereo source is averaged down to a single mono device channel.
    pub downmix_stereo_to_mono: bool,
}

/// Real-time-safe classification written by CPAL's error callback and read by
/// the engine thread. The callback only performs an atomic store.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamErrorCode {
    None = 0,
    DeviceUnavailable = 1,
    StreamFailed = 2,
}

impl StreamErrorCode {
    pub fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::DeviceUnavailable,
            2 => Self::StreamFailed,
            _ => Self::None,
        }
    }

    pub fn is_failure(self) -> bool {
        self != Self::None
    }

    /// Convert the atomic classification into a structured, user-readable
    /// error with static technical detail (no formatting needed in the callback).
    pub fn into_audio_error(self) -> Option<AudioError> {
        match self {
            Self::None => None,
            Self::DeviceUnavailable => Some(AudioError::output_device_unavailable(
                "The audio output device became unavailable.",
                Some(
                    "CPAL reported that the output device is unavailable or was disconnected."
                        .to_string(),
                ),
            )),
            Self::StreamFailed => Some(AudioError::output_stream_failed(
                "The audio output stream failed.",
                Some("CPAL reported an unrecoverable output stream error.".to_string()),
            )),
        }
    }
}

/// Classify a CPAL error callback into a real-time-safe atomic code.
/// Non-fatal notifications (xruns, route changes, scheduling hints) are ignored
/// so they do not tear down a healthy stream.
pub fn classify_cpal_stream_error(err: &cpal::Error) -> StreamErrorCode {
    use cpal::ErrorKind;
    match err.kind() {
        ErrorKind::DeviceNotAvailable
        | ErrorKind::HostUnavailable
        | ErrorKind::DeviceBusy
        | ErrorKind::PermissionDenied => StreamErrorCode::DeviceUnavailable,
        ErrorKind::StreamInvalidated
        | ErrorKind::UnsupportedConfig
        | ErrorKind::UnsupportedOperation
        | ErrorKind::InvalidInput
        | ErrorKind::ResourceExhausted
        | ErrorKind::BackendError
        | ErrorKind::Other => StreamErrorCode::StreamFailed,
        ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {
            StreamErrorCode::None
        }
        // CPAL's ErrorKind is non-exhaustive; treat unknown errors as stream
        // failures so they are surfaced instead of silently ignored.
        _ => StreamErrorCode::StreamFailed,
    }
}

fn cpal_operation_error(err: cpal::Error, context: &str) -> AudioError {
    use cpal::ErrorKind;
    let detail = Some(format!("{context}: {err}"));
    match err.kind() {
        ErrorKind::DeviceNotAvailable
        | ErrorKind::HostUnavailable
        | ErrorKind::DeviceBusy
        | ErrorKind::PermissionDenied => {
            AudioError::output_device_unavailable("The audio output device is unavailable.", detail)
        }
        ErrorKind::UnsupportedConfig | ErrorKind::InvalidInput => {
            AudioError::output_format_unsupported(
                "The audio output device does not support the requested configuration.",
                detail,
            )
        }
        _ => AudioError::output_stream_failed(
            "The audio output stream could not be started.",
            detail,
        ),
    }
}

/// Sample formats the playback callback knows how to render, ordered by
/// preference for a given source bit depth.
pub fn format_preference(bits_per_sample: u32) -> &'static [SampleFormat] {
    if bits_per_sample <= 16 {
        &[
            SampleFormat::I16,
            SampleFormat::I32,
            SampleFormat::F32,
            SampleFormat::I24,
            SampleFormat::F64,
            SampleFormat::U16,
            SampleFormat::I8,
            SampleFormat::U8,
            SampleFormat::U24,
            SampleFormat::U32,
        ]
    } else {
        &[
            SampleFormat::I24,
            SampleFormat::I32,
            SampleFormat::F32,
            SampleFormat::F64,
            SampleFormat::I16,
            SampleFormat::U16,
            SampleFormat::U24,
            SampleFormat::U32,
            SampleFormat::I8,
            SampleFormat::U8,
        ]
    }
}

/// Pick an output configuration that matches the source's native sample rate
/// and channel layout. Native-rate playback is always preferred; resampling is
/// not implemented, so an unsupported native rate returns a structured
/// `output_format_unsupported` error rather than a low-quality conversion.
/// Safe mono/stereo mappings are used only when no exact channel layout exists.
pub fn choose_output(
    source_channels: u16,
    source_sample_rate: u32,
    bits_per_sample: u32,
    supported: &[FormatRange],
) -> Result<ChosenOutput, AudioError> {
    if source_channels == 0 || source_channels > 2 {
        return Err(AudioError::output_format_unsupported(
            "Only mono and stereo channel layouts are supported.",
            Some(format!(
                "unsupported source channel count {source_channels}: only mono and stereo playback are supported"
            )),
        ));
    }
    if source_sample_rate == 0 {
        return Err(AudioError::output_format_unsupported(
            "The audio source has an invalid sample rate.",
            Some("invalid source sample rate 0 Hz".into()),
        ));
    }

    // Prefer an exact channel layout match at the native rate. Mono -> stereo
    // duplication and stereo -> mono averaging are controlled fallbacks only
    // when the exact layout is unavailable at the native rate.
    let mut layouts: Vec<(u16, bool, bool)> = vec![(source_channels, false, false)];
    if source_channels == 1 {
        layouts.push((2, true, false));
    } else {
        layouts.push((1, false, true));
    }

    for (channels, duplicate_mono_to_stereo, downmix_stereo_to_mono) in &layouts {
        let channels = *channels;
        let matching_rate = |range: &&FormatRange| {
            range.channels == channels
                && range.min_sample_rate <= source_sample_rate
                && source_sample_rate <= range.max_sample_rate
        };
        for &format in format_preference(bits_per_sample) {
            if supported
                .iter()
                .filter(matching_rate)
                .any(|range| range.sample_format == format)
            {
                return Ok(ChosenOutput {
                    sample_format: format,
                    channels,
                    sample_rate: source_sample_rate,
                    duplicate_mono_to_stereo: *duplicate_mono_to_stereo,
                    downmix_stereo_to_mono: *downmix_stereo_to_mono,
                });
            }
        }
    }

    let supported_channels: Vec<u16> = {
        let mut channels: Vec<u16> = supported
            .iter()
            .map(|range| range.channels)
            .filter(|&count| {
                count == source_channels
                    || (source_channels == 1 && count == 2)
                    || (source_channels == 2 && count == 1)
            })
            .collect();
        channels.sort_unstable();
        channels.dedup();
        channels
    };
    if supported_channels.is_empty() {
        return Err(AudioError::output_format_unsupported(
            "The audio output device does not support a compatible channel layout.",
            Some(format!(
                "audio output device does not support {source_channels} channel(s) (source is {source_channels} channel(s))"
            )),
        ));
    }

    let any_layout = |range: &FormatRange| supported_channels.contains(&range.channels);
    let any_native_rate = |range: &FormatRange| {
        any_layout(range)
            && range.min_sample_rate <= source_sample_rate
            && source_sample_rate <= range.max_sample_rate
    };
    if !supported.iter().any(any_native_rate) {
        return Err(AudioError::output_format_unsupported(
            format!(
                "The audio output device does not support the source sample rate of {source_sample_rate} Hz."
            ),
            Some(format!(
                "audio output device does not support the source sample rate of {source_sample_rate} Hz for \
                 {source_channels} channel(s); resampling is not implemented, so playback at the native rate is required"
            )),
        ));
    }

    Err(AudioError::output_format_unsupported(
        format!(
            "The audio output device has no supported sample format at {source_sample_rate} Hz."
        ),
        Some(format!(
            "audio output device has no supported sample format at {source_sample_rate} Hz with \
             {source_channels} channel(s) (supported formats: i8, i16, i24, i32, u8, u16, u24, u32, f32, f64)"
        )),
    ))
}

/// Whether an existing output channel mapping is valid for a source channel count.
pub fn channel_mapping_matches_source(
    source_channels: u16,
    output_channels: u16,
    duplicate_mono_to_stereo: bool,
    downmix_stereo_to_mono: bool,
) -> bool {
    match source_channels {
        1 => {
            (output_channels == 1 && !duplicate_mono_to_stereo && !downmix_stereo_to_mono)
                || (output_channels == 2 && duplicate_mono_to_stereo && !downmix_stereo_to_mono)
        }
        2 => {
            (output_channels == 2 && !duplicate_mono_to_stereo && !downmix_stereo_to_mono)
                || (output_channels == 1 && !duplicate_mono_to_stereo && downmix_stereo_to_mono)
        }
        _ => false,
    }
}

fn format_supports_bit_depth(format: SampleFormat, bits_per_sample: u32) -> bool {
    if bits_per_sample == 0 {
        return format_preference(0).contains(&format);
    }
    match format {
        SampleFormat::I8 | SampleFormat::U8 => bits_per_sample <= 8,
        SampleFormat::I16 | SampleFormat::U16 => bits_per_sample <= 16,
        SampleFormat::I24 | SampleFormat::U24 => bits_per_sample <= 24,
        SampleFormat::I32 | SampleFormat::U32 | SampleFormat::F32 | SampleFormat::F64 => {
            bits_per_sample <= 32
        }
        _ => false,
    }
}

/// Determine whether an existing output stream can safely render a new source
/// without rebuilding. Native sample rate and channel mapping must match, and
/// the existing sample format must not silently narrow a higher-bit-depth source
/// when it was originally chosen for a lower bit depth.
#[allow(clippy::too_many_arguments)]
pub fn can_reuse_output_config(
    existing_sample_rate: u32,
    existing_channels: u16,
    existing_duplicate_mono_to_stereo: bool,
    existing_downmix_stereo_to_mono: bool,
    existing_format: SampleFormat,
    built_for_bits_per_sample: u32,
    source_channels: u16,
    source_sample_rate: u32,
    source_bits_per_sample: u32,
) -> bool {
    if !matches!(source_channels, 1 | 2)
        || source_sample_rate == 0
        || existing_sample_rate != source_sample_rate
    {
        return false;
    }
    if !channel_mapping_matches_source(
        source_channels,
        existing_channels,
        existing_duplicate_mono_to_stereo,
        existing_downmix_stereo_to_mono,
    ) {
        return false;
    }
    if !format_preference(source_bits_per_sample).contains(&existing_format) {
        return false;
    }
    if built_for_bits_per_sample > 0
        && source_bits_per_sample > built_for_bits_per_sample
        && !format_supports_bit_depth(existing_format, source_bits_per_sample)
    {
        return false;
    }
    true
}

/// Ring buffer capacity in samples (interleaved) for the given stream format.
pub fn ring_capacity(sample_rate: u32, channels: u16) -> usize {
    let frames = (sample_rate as u128 * TARGET_BUFFER_MS as u128 / 1000) as usize;
    let samples = frames.saturating_mul(channels.max(1) as usize);
    samples.max(MIN_RING_CAPACITY_SAMPLES).next_power_of_two()
}

/// Linear gain for a 0-100 volume value. 100 maps to exactly 1.0.
pub fn gain_for_volume(volume: u8) -> f32 {
    f32::from(volume.min(100)) / 100.0
}

pub fn sample_format_label(format: SampleFormat) -> &'static str {
    match format {
        SampleFormat::I8 => "i8",
        SampleFormat::I16 => "i16",
        SampleFormat::I24 => "i24",
        SampleFormat::I32 => "i32",
        SampleFormat::U8 => "u8",
        SampleFormat::U16 => "u16",
        SampleFormat::U24 => "u24",
        SampleFormat::U32 => "u32",
        SampleFormat::F32 => "f32",
        SampleFormat::F64 => "f64",
        _ => "unknown",
    }
}

/// State shared between the engine thread and the output callback. Everything
/// here is lock-free: the callback only uses atomics and the ring consumer.
#[derive(Debug)]
pub struct OutputControl {
    /// When true the callback emits silence without consuming audio or
    /// advancing the playback position.
    pub paused: AtomicBool,
    /// Linear gain stored as `f32` bits.
    pub volume_bits: AtomicU32,
    /// Number of frames copied from the ring into output callback buffers since
    /// the last seek. Device/DAC latency means these frames are delivered but
    /// may not have reached the speaker yet.
    pub rendered_frames: AtomicU64,
    /// Total data callbacks invoked by the audio thread. Used by the stall
    /// watchdog and diagnostics.
    pub callback_count: AtomicU64,
    /// Most recent CPAL-reported playback latency (playback timestamp minus
    /// callback timestamp), in nanoseconds. Zero when the backend does not report it.
    pub output_latency_ns: AtomicU64,
    /// Incremented by the engine to request that the callback drain the ring
    /// (used for the seek handshake).
    pub flush_epoch: AtomicU64,
    /// Set by the callback to the latest flush epoch it has drained.
    pub flushed_epoch: AtomicU64,
    /// Number of callbacks that ran short of audio and emitted silence.
    pub underruns: AtomicU64,
    /// First fatal CPAL stream error classification, encoded as
    /// [`StreamErrorCode`] raw value. Written lock-free by the error callback.
    pub stream_error: AtomicU8,
}

impl OutputControl {
    pub(crate) fn new(volume: u8) -> Self {
        Self {
            // New streams start paused until the engine has pre-filled the ring
            // and started the stream.
            paused: AtomicBool::new(true),
            volume_bits: AtomicU32::new(gain_for_volume(volume).to_bits()),
            rendered_frames: AtomicU64::new(0),
            callback_count: AtomicU64::new(0),
            output_latency_ns: AtomicU64::new(0),
            flush_epoch: AtomicU64::new(0),
            flushed_epoch: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            stream_error: AtomicU8::new(StreamErrorCode::None as u8),
        }
    }

    pub fn set_volume(&self, volume: u8) {
        self.volume_bits
            .store(gain_for_volume(volume).to_bits(), Ordering::Relaxed);
    }

    /// Real-time-safe record of the first fatal stream error. Later errors do
    /// not overwrite the original classification.
    pub fn record_stream_error(&self, code: StreamErrorCode) {
        if code == StreamErrorCode::None {
            return;
        }
        let _ = self.stream_error.compare_exchange(
            StreamErrorCode::None as u8,
            code as u8,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
    }

    pub fn stream_error(&self) -> Option<StreamErrorCode> {
        let code = StreamErrorCode::from_raw(self.stream_error.load(Ordering::Acquire));
        if code.is_failure() {
            Some(code)
        } else {
            None
        }
    }

    pub fn latency_ms(&self) -> u64 {
        self.output_latency_ns.load(Ordering::Relaxed) / 1_000_000
    }
}

/// Device-format conversion of Symphonia's full-scale `i32` samples.
pub enum OutputProducer {
    I8(Producer<i8>),
    I16(Producer<i16>),
    I24(Producer<I24>),
    I32(Producer<i32>),
    U8(Producer<u8>),
    U16(Producer<u16>),
    U24(Producer<U24>),
    U32(Producer<u32>),
    F32(Producer<f32>),
    F64(Producer<f64>),
}

impl OutputProducer {
    /// Free sample slots in the ring.
    pub fn slots(&self) -> usize {
        match self {
            Self::I8(producer) => producer.slots(),
            Self::I16(producer) => producer.slots(),
            Self::I24(producer) => producer.slots(),
            Self::I32(producer) => producer.slots(),
            Self::U8(producer) => producer.slots(),
            Self::U16(producer) => producer.slots(),
            Self::U24(producer) => producer.slots(),
            Self::U32(producer) => producer.slots(),
            Self::F32(producer) => producer.slots(),
            Self::F64(producer) => producer.slots(),
        }
    }

    /// Convert a full-scale `i32` sample to the device sample format and push
    /// it. Callers must check `slots()` first; a full ring drops the sample.
    pub fn push_i32(&mut self, sample: i32) {
        match self {
            Self::I8(producer) => {
                let _ = producer.push(i8::from_sample(sample));
            }
            Self::I16(producer) => {
                let _ = producer.push(i16::from_sample(sample));
            }
            Self::I24(producer) => {
                let _ = producer.push(I24::from_sample(sample));
            }
            Self::I32(producer) => {
                let _ = producer.push(i32::from_sample(sample));
            }
            Self::U8(producer) => {
                let _ = producer.push(u8::from_sample(sample));
            }
            Self::U16(producer) => {
                let _ = producer.push(u16::from_sample(sample));
            }
            Self::U24(producer) => {
                let _ = producer.push(U24::from_sample(sample));
            }
            Self::U32(producer) => {
                let _ = producer.push(u32::from_sample(sample));
            }
            Self::F32(producer) => {
                let _ = producer.push(f32::from_sample(sample));
            }
            Self::F64(producer) => {
                let _ = producer.push(f64::from_sample(sample));
            }
        }
    }
}

struct CallbackState<T> {
    consumer: Consumer<T>,
    control: Arc<OutputControl>,
    channels: usize,
}

fn callback_latency_ns(info: &cpal::OutputCallbackInfo) -> u64 {
    let timestamp = info.timestamp();
    timestamp
        .playback
        .checked_duration_since(timestamp.callback)
        .map(|duration| duration.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

/// Real-time audio callback body: copy whole frames from the ring into the
/// device buffer, applying pause, seek-flush, and volume handling.
#[cfg(test)]
fn process_output<T>(data: &mut [T], state: &mut CallbackState<T>)
where
    T: SizedSample + FromSample<f32>,
    f32: FromSample<T>,
{
    process_output_with_latency(data, state, None);
}

fn process_output_with_latency<T>(
    data: &mut [T],
    state: &mut CallbackState<T>,
    latency_ns: Option<u64>,
) where
    T: SizedSample + FromSample<f32>,
    f32: FromSample<T>,
{
    let control = &state.control;
    control.callback_count.fetch_add(1, Ordering::Relaxed);
    if let Some(latency_ns) = latency_ns {
        control
            .output_latency_ns
            .store(latency_ns, Ordering::Relaxed);
    }

    // Seek handshake: drop queued audio and acknowledge the flush. This runs
    // even while paused so seeks work without resuming the stream.
    let epoch = control.flush_epoch.load(Ordering::Acquire);
    if epoch != control.flushed_epoch.load(Ordering::Relaxed) {
        while state.consumer.pop().is_ok() {}
        control.flushed_epoch.store(epoch, Ordering::Release);
    }

    let silence = T::from_sample(0.0_f32);
    if control.paused.load(Ordering::Acquire) {
        data.fill(silence);
        return;
    }

    let gain = f32::from_bits(control.volume_bits.load(Ordering::Relaxed));
    let unity = (gain - 1.0).abs() < f32::EPSILON;
    let channels = state.channels.max(1);
    let frames = data.len() / channels;
    let mut played_frames: u64 = 0;
    let mut underrun = false;

    for frame in 0..frames {
        let base = frame * channels;
        if state.consumer.slots() >= channels {
            for channel in 0..channels {
                let value = match state.consumer.pop() {
                    Ok(value) => value,
                    Err(_) => silence,
                };
                data[base + channel] = if unity {
                    value
                } else {
                    T::from_sample(f32::from_sample(value) * gain)
                };
            }
            played_frames += 1;
        } else {
            underrun = true;
            for channel in 0..channels {
                data[base + channel] = silence;
            }
        }
    }
    for sample in data.iter_mut().skip(frames * channels) {
        *sample = silence;
    }

    if played_frames > 0 {
        control
            .rendered_frames
            .fetch_add(played_frames, Ordering::Release);
    }
    if underrun {
        control.underruns.fetch_add(1, Ordering::Relaxed);
    }
}

/// A running output stream plus the engine-side handles for it.
pub struct OutputHandle {
    stream: cpal::Stream,
    pub producer: OutputProducer,
    pub control: Arc<OutputControl>,
    pub device_name: String,
    pub device_id: String,
    pub fallback_reason: Option<String>,
    pub sample_rate: u32,
    /// Device output channel count (may differ from source for mono/stereo mapping).
    pub channels: u16,
    pub duplicate_mono_to_stereo: bool,
    pub downmix_stereo_to_mono: bool,
    sample_format: SampleFormat,
    source_bits_per_sample: u32,
    started: bool,
}

impl OutputHandle {
    /// Start the output stream. The stream is built stopped; call this after
    /// the ring has been pre-filled. Calling this on an already-started reused
    /// stream is a no-op.
    pub fn play(&mut self) -> Result<(), AudioError> {
        if self.started {
            return Ok(());
        }
        self.stream
            .play()
            .map_err(|err| cpal_operation_error(err, "failed to start audio output stream"))?;
        self.started = true;
        Ok(())
    }

    pub fn can_reuse_for_source(
        &self,
        source_channels: u16,
        source_sample_rate: u32,
        source_bits_per_sample: u32,
    ) -> bool {
        can_reuse_output_config(
            self.sample_rate,
            self.channels,
            self.duplicate_mono_to_stereo,
            self.downmix_stereo_to_mono,
            self.sample_format,
            self.source_bits_per_sample,
            source_channels,
            source_sample_rate,
            source_bits_per_sample,
        )
    }

    pub fn format_label(&self) -> &'static str {
        sample_format_label(self.sample_format)
    }

    pub fn stream_error(&self) -> Option<StreamErrorCode> {
        self.control.stream_error()
    }

    pub fn latency_ms(&self) -> u64 {
        self.control.latency_ms()
    }
}

fn build_typed_stream<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    channels: usize,
    capacity: usize,
    control: Arc<OutputControl>,
) -> Result<(cpal::Stream, Producer<T>), AudioError>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
    f32: FromSample<T>,
{
    let (producer, consumer) = RingBuffer::<T>::new(capacity);
    let mut state = CallbackState {
        consumer,
        control: Arc::clone(&control),
        channels,
    };
    let error_control = control;

    let stream = device
        .build_output_stream::<T, _, _>(
            config.clone(),
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                process_output_with_latency(data, &mut state, Some(callback_latency_ns(info)));
            },
            move |err: cpal::Error| {
                // Real-time safe: classify without allocation, logging, or I/O.
                let code = classify_cpal_stream_error(&err);
                if code.is_failure() {
                    error_control.record_stream_error(code);
                }
            },
            None,
        )
        .map_err(|err| cpal_operation_error(err, "failed to build audio output stream"))?;

    Ok((stream, producer))
}

/// Persisted/in-memory preference for a specific CPAL output device.
/// `None` means "follow the system default output device".
static PREFERRED_OUTPUT_DEVICE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn preferred_device_slot() -> &'static Mutex<Option<String>> {
    PREFERRED_OUTPUT_DEVICE.get_or_init(|| Mutex::new(None))
}

pub fn preferred_output_device_id() -> Option<String> {
    match preferred_device_slot().lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

fn normalize_preferred_device_id(raw: Option<String>) -> Option<String> {
    raw.as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Set or clear the preferred output device ID. Blank strings clear the
/// preference so the system default is followed again.
pub fn set_preferred_output_device_id(id: Option<String>) {
    let normalized = normalize_preferred_device_id(id);
    match preferred_device_slot().lock() {
        Ok(mut guard) => *guard = normalized,
        Err(poisoned) => *poisoned.into_inner() = normalized,
    }
}

fn device_id_string(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.to_string())
}

fn device_name_string(device: &cpal::Device) -> String {
    device
        .description()
        .ok()
        .map(|description| description.name().trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Unknown output device".to_string())
}

/// Human-readable description of a locally available output device, including
/// the native-rate capabilities used by our no-resampling output selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_selected: bool,
    pub sample_rates: Vec<u32>,
    pub channels: Vec<u16>,
    pub sample_formats: Vec<String>,
}

/// Snapshot returned to the UI for output device selection and diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDevicesSnapshot {
    pub devices: Vec<OutputDeviceInfo>,
    /// `None` means the system default device is selected.
    pub selected_device_id: Option<String>,
    /// Whether the persisted/selected device ID is currently available.
    pub selected_device_available: bool,
    pub default_device_id: Option<String>,
    pub active_device_name: Option<String>,
    /// Non-empty when the preferred device was missing and the engine fell
    /// back to the system default.
    pub fallback_reason: Option<String>,
}

fn device_capabilities(device: &cpal::Device) -> (Vec<u32>, Vec<u16>, Vec<String>) {
    let mut rates = BTreeMap::new();
    let mut channels = BTreeMap::new();
    let mut formats = BTreeMap::new();
    if let Ok(configs) = device.supported_output_configs() {
        for config in configs {
            let mut rate = config.min_sample_rate();
            loop {
                rates.insert(rate, ());
                if rate >= config.max_sample_rate() {
                    break;
                }
                rate = rate.saturating_mul(2).max(rate + 1);
            }
            channels.insert(config.channels(), ());
            formats.insert(sample_format_label(config.sample_format()), ());
        }
    }
    (
        rates.keys().copied().collect(),
        channels.keys().copied().collect(),
        formats.keys().copied().map(|s| (*s).to_string()).collect(),
    )
}

/// Enumerate output devices on the default CPAL host. The system default is
/// always included even when the backend omits it from `host.devices()`.
pub fn list_output_devices(
    active_device_name: Option<String>,
    fallback_reason: Option<String>,
) -> OutputDevicesSnapshot {
    let host = cpal::default_host();
    let default_device = host.default_output_device();
    let default_id = default_device.as_ref().and_then(device_id_string);
    let selected = preferred_output_device_id();

    let mut seen = std::collections::BTreeSet::new();
    let mut devices = Vec::new();
    let mut candidates: Vec<cpal::Device> = host.devices().ok().into_iter().flatten().collect();
    if let Some(default) = default_device {
        let already_listed = default_id.as_deref().is_some_and(|id| {
            candidates
                .iter()
                .any(|device| device_id_string(device).as_deref() == Some(id))
        });
        if !already_listed {
            candidates.push(default);
        }
    }

    for device in candidates {
        let id = match device_id_string(&device) {
            Some(id) => id,
            None => format!("name:{}", device_name_string(&device)),
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let (sample_rates, channels, sample_formats) = device_capabilities(&device);
        devices.push(OutputDeviceInfo {
            is_default: default_id.as_deref() == Some(id.as_str()),
            is_selected: selected.as_deref() == Some(id.as_str()),
            id,
            name: device_name_string(&device),
            sample_rates,
            channels,
            sample_formats,
        });
    }
    devices.sort_by(|a, b| {
        a.is_default
            .cmp(&b.is_default)
            .reverse()
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });

    let selected_available = selected_device_available(&devices, selected.as_deref());
    let fallback_reason = if selected.is_some() && !selected_available {
        fallback_reason.or_else(|| {
            Some(
                "The selected output device is unavailable; the system default will be used."
                    .to_string(),
            )
        })
    } else {
        None
    };

    OutputDevicesSnapshot {
        devices,
        selected_device_id: selected,
        selected_device_available: selected_available,
        default_device_id: default_id,
        active_device_name,
        fallback_reason,
    }
}

fn selected_device_available(devices: &[OutputDeviceInfo], selected: Option<&str>) -> bool {
    match selected {
        None => true,
        Some(selected_id) => devices.iter().any(|device| device.id == selected_id),
    }
}

fn device_matches_id(device: &cpal::Device, id: &str) -> bool {
    device_id_string(device).as_deref() == Some(id)
        || format!("name:{}", device_name_string(device)) == id
}

/// Whether a preferred device ID is currently exposed by the CPAL host.
pub fn output_device_exists(device_id: &str) -> bool {
    let device_id = device_id.trim();
    if device_id.is_empty() {
        return false;
    }
    let host = cpal::default_host();
    if let Some(default) = host.default_output_device() {
        if device_matches_id(&default, device_id) {
            return true;
        }
    }
    host.devices()
        .ok()
        .into_iter()
        .flatten()
        .any(|device| device_matches_id(&device, device_id))
}

fn resolve_preferred_device(preferred: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if preferred.starts_with("name:") {
        if let Some(default) = host.default_output_device() {
            if device_matches_id(&default, preferred) {
                return Some(default);
            }
        }
        return host
            .devices()
            .ok()?
            .find(|device| device_matches_id(device, preferred));
    }
    DeviceId::from_str(preferred)
        .ok()
        .and_then(|id| host.device_by_id(&id))
}

/// Resolve the preferred output device, falling back to the system default when
/// the preferred device has been disconnected or is no longer valid.
fn resolve_output_device() -> Result<(cpal::Device, String, String, Option<String>), AudioError> {
    let host = cpal::default_host();
    let fallback_reason;
    let device = match preferred_output_device_id() {
        Some(preferred) => match resolve_preferred_device(&preferred) {
            Some(device) => {
                fallback_reason = None;
                device
            }
            None => {
                fallback_reason = Some(
                    "The selected output device is no longer available; using the system default."
                        .to_string(),
                );
                host.default_output_device().ok_or_else(|| {
                    AudioError::output_device_unavailable(
                        "No audio output device is available.",
                        fallback_reason.clone(),
                    )
                })?
            }
        },
        None => {
            fallback_reason = None;
            host.default_output_device().ok_or_else(|| {
                AudioError::output_device_unavailable("No audio output device is available.", None)
            })?
        }
    };
    let name = device_name_string(&device);
    let id = device_id_string(&device).unwrap_or_else(|| format!("name:{name}"));
    Ok((device, name, id, fallback_reason))
}

/// Validated output device/config selection. Keeping preparation separate from
/// stream construction lets the engine validate a new track's output
/// compatibility before tearing down currently working playback.
pub struct PreparedOutput {
    device: cpal::Device,
    pub device_name: String,
    pub device_id: String,
    pub fallback_reason: Option<String>,
    config: StreamConfig,
    chosen: ChosenOutput,
    capacity: usize,
    source_bits_per_sample: u32,
}

/// Query the selected (or default) output device and validate a native-rate
/// configuration for the source. Performs device/config validation only; no
/// stream is created and no existing stream is disturbed.
pub fn prepare_output(
    source_channels: u16,
    source_sample_rate: u32,
    source_bits_per_sample: u32,
) -> Result<PreparedOutput, AudioError> {
    let (device, device_name, device_id, fallback_reason) = resolve_output_device()?;

    let supported: Vec<cpal::SupportedStreamConfigRange> = device
        .supported_output_configs()
        .map_err(|err| cpal_operation_error(err, "failed to query output device configurations"))?
        .collect();
    let ranges: Vec<FormatRange> = supported
        .iter()
        .map(|range| FormatRange {
            sample_format: range.sample_format(),
            channels: range.channels(),
            min_sample_rate: range.min_sample_rate(),
            max_sample_rate: range.max_sample_rate(),
        })
        .collect();

    let chosen = choose_output(
        source_channels,
        source_sample_rate,
        source_bits_per_sample,
        &ranges,
    )?;

    let supported_config = supported
        .iter()
        .filter(|range| {
            range.sample_format() == chosen.sample_format
                && range.channels() == chosen.channels
                && range.min_sample_rate() <= chosen.sample_rate
                && chosen.sample_rate <= range.max_sample_rate()
        })
        .find_map(|range| range.try_with_sample_rate(chosen.sample_rate))
        .ok_or_else(|| {
            AudioError::output_format_unsupported(
                "The audio output device no longer offers the selected configuration.",
                Some(format!(
                    "output device no longer offers {} at {} Hz with {} channel(s)",
                    sample_format_label(chosen.sample_format),
                    chosen.sample_rate,
                    chosen.channels
                )),
            )
        })?;

    let config = supported_config.config();
    let capacity = ring_capacity(chosen.sample_rate, chosen.channels);
    Ok(PreparedOutput {
        device,
        device_name,
        device_id,
        fallback_reason,
        config,
        chosen,
        capacity,
        source_bits_per_sample,
    })
}

/// Build the CPAL stream and ring producer from a validated configuration.
pub fn build_output_from_prepared(
    prepared: PreparedOutput,
    volume: u8,
) -> Result<OutputHandle, AudioError> {
    let PreparedOutput {
        device,
        device_name,
        device_id,
        fallback_reason,
        config,
        chosen,
        capacity,
        source_bits_per_sample,
    } = prepared;
    let channels = chosen.channels as usize;
    let control = Arc::new(OutputControl::new(volume));

    let (stream, producer) = match chosen.sample_format {
        SampleFormat::I8 => {
            let (stream, producer) = build_typed_stream::<i8>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::I8(producer))
        }
        SampleFormat::I16 => {
            let (stream, producer) = build_typed_stream::<i16>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::I16(producer))
        }
        SampleFormat::I24 => {
            let (stream, producer) = build_typed_stream::<I24>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::I24(producer))
        }
        SampleFormat::I32 => {
            let (stream, producer) = build_typed_stream::<i32>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::I32(producer))
        }
        SampleFormat::U8 => {
            let (stream, producer) = build_typed_stream::<u8>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::U8(producer))
        }
        SampleFormat::U16 => {
            let (stream, producer) = build_typed_stream::<u16>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::U16(producer))
        }
        SampleFormat::U24 => {
            let (stream, producer) = build_typed_stream::<U24>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::U24(producer))
        }
        SampleFormat::U32 => {
            let (stream, producer) = build_typed_stream::<u32>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::U32(producer))
        }
        SampleFormat::F32 => {
            let (stream, producer) = build_typed_stream::<f32>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::F32(producer))
        }
        SampleFormat::F64 => {
            let (stream, producer) = build_typed_stream::<f64>(
                &device,
                &config,
                channels,
                capacity,
                Arc::clone(&control),
            )?;
            (stream, OutputProducer::F64(producer))
        }
        other => {
            return Err(AudioError::output_format_unsupported(
                "The audio output device uses an unsupported sample format.",
                Some(format!(
                    "unsupported output sample format {}",
                    sample_format_label(other)
                )),
            ));
        }
    };

    Ok(OutputHandle {
        stream,
        producer,
        control,
        device_name,
        device_id,
        fallback_reason,
        sample_rate: chosen.sample_rate,
        channels: chosen.channels,
        duplicate_mono_to_stereo: chosen.duplicate_mono_to_stereo,
        downmix_stereo_to_mono: chosen.downmix_stereo_to_mono,
        sample_format: chosen.sample_format,
        source_bits_per_sample,
        started: false,
    })
}

#[cfg(test)]
mod tests {
    use super::super::AudioErrorKind;
    use super::*;

    fn range(format: SampleFormat, channels: u16, min: u32, max: u32) -> FormatRange {
        FormatRange {
            sample_format: format,
            channels,
            min_sample_rate: min,
            max_sample_rate: max,
        }
    }

    fn device_info(id: &str, name: &str) -> OutputDeviceInfo {
        OutputDeviceInfo {
            id: id.into(),
            name: name.into(),
            is_default: false,
            is_selected: false,
            sample_rates: vec![48_000],
            channels: vec![2],
            sample_formats: vec!["f32".into()],
        }
    }

    #[test]
    fn selected_device_availability_handles_default_available_and_missing_ids() {
        let devices = vec![device_info("a", "Alpha"), device_info("b", "Beta")];
        assert!(selected_device_available(&devices, None));
        assert!(selected_device_available(&devices, Some("b")));
        assert!(!selected_device_available(&devices, Some("missing")));
        assert!(!output_device_exists("  "));
        assert!(!output_device_exists(""));
    }

    #[test]
    fn preferred_device_id_trims_and_blank_clears_selection() {
        assert_eq!(
            normalize_preferred_device_id(Some("  alsa:hw:0,0  ".into())).as_deref(),
            Some("alsa:hw:0,0")
        );
        assert_eq!(normalize_preferred_device_id(Some("   ".into())), None);
        assert_eq!(normalize_preferred_device_id(None), None);
    }

    #[test]
    fn prefers_native_rate_exact_channels_and_recommended_format() {
        let supported = [
            range(SampleFormat::I16, 2, 44_100, 48_000),
            range(SampleFormat::F32, 2, 44_100, 96_000),
            range(SampleFormat::I16, 2, 88_200, 96_000),
        ];
        let chosen = choose_output(2, 44_100, 16, &supported).expect("supported");
        assert_eq!(
            chosen,
            ChosenOutput {
                sample_format: SampleFormat::I16,
                channels: 2,
                sample_rate: 44_100,
                duplicate_mono_to_stereo: false,
                downmix_stereo_to_mono: false,
            }
        );
    }

    #[test]
    fn bit16_preference_falls_back_through_supported_formats() {
        let i32_f32 = [
            range(SampleFormat::F32, 2, 44_100, 48_000),
            range(SampleFormat::I32, 2, 44_100, 48_000),
        ];
        let chosen = choose_output(2, 44_100, 16, &i32_f32).unwrap();
        assert_eq!(chosen.sample_format, SampleFormat::I32);

        let f32_u16 = [
            range(SampleFormat::U16, 2, 44_100, 48_000),
            range(SampleFormat::F32, 2, 44_100, 48_000),
        ];
        let chosen = choose_output(2, 44_100, 16, &f32_u16).unwrap();
        assert_eq!(chosen.sample_format, SampleFormat::F32);

        let only_u16 = [range(SampleFormat::U16, 2, 44_100, 48_000)];
        let chosen = choose_output(2, 44_100, 16, &only_u16).unwrap();
        assert_eq!(chosen.sample_format, SampleFormat::U16);
    }

    #[test]
    fn bit24_preference_prefers_i24_then_i32_over_f32_i16() {
        let supported = [
            range(SampleFormat::I16, 2, 88_200, 96_000),
            range(SampleFormat::F32, 2, 88_200, 96_000),
            range(SampleFormat::I32, 2, 88_200, 96_000),
            range(SampleFormat::I24, 2, 88_200, 96_000),
            range(SampleFormat::I32, 2, 44_100, 48_000),
        ];
        let chosen = choose_output(2, 96_000, 24, &supported).unwrap();
        assert_eq!(chosen.sample_format, SampleFormat::I24);
        assert_eq!(chosen.sample_rate, 96_000);

        let without_i24 = [
            range(SampleFormat::I16, 2, 88_200, 96_000),
            range(SampleFormat::F32, 2, 88_200, 96_000),
            range(SampleFormat::I32, 2, 88_200, 96_000),
        ];
        let chosen = choose_output(2, 96_000, 24, &without_i24).unwrap();
        assert_eq!(chosen.sample_format, SampleFormat::I32);

        let without_i32 = [
            range(SampleFormat::I16, 2, 88_200, 96_000),
            range(SampleFormat::F32, 2, 88_200, 96_000),
        ];
        let chosen = choose_output(2, 96_000, 24, &without_i32).unwrap();
        assert_eq!(chosen.sample_format, SampleFormat::F32);
    }

    #[test]
    fn supports_additional_common_sample_formats() {
        let supported = [
            range(SampleFormat::I8, 2, 44_100, 48_000),
            range(SampleFormat::U24, 2, 44_100, 48_000),
            range(SampleFormat::F64, 2, 44_100, 48_000),
        ];
        let chosen = choose_output(2, 44_100, 24, &supported).unwrap();
        assert_eq!(chosen.sample_format, SampleFormat::F64);

        let only_i8 = [range(SampleFormat::I8, 2, 44_100, 48_000)];
        let chosen = choose_output(2, 44_100, 16, &only_i8).unwrap();
        assert_eq!(chosen.sample_format, SampleFormat::I8);

        let only_u24 = [range(SampleFormat::U24, 2, 44_100, 48_000)];
        let chosen = choose_output(2, 44_100, 24, &only_u24).unwrap();
        assert_eq!(chosen.sample_format, SampleFormat::U24);
    }

    #[test]
    fn errors_when_native_sample_rate_is_unsupported() {
        let supported = [
            range(SampleFormat::I16, 2, 44_100, 48_000),
            range(SampleFormat::F32, 2, 44_100, 96_000),
        ];
        let err = choose_output(2, 192_000, 24, &supported).unwrap_err();
        assert_eq!(err.kind, AudioErrorKind::OutputFormatUnsupported);
        assert!(err.message.contains("192000"), "{}", err.message);
        assert!(err.detail.unwrap().contains("resampling"));
    }

    #[test]
    fn errors_on_unsupported_channel_layout_and_channel_count() {
        let six_channel = [range(SampleFormat::I16, 6, 44_100, 48_000)];
        let err = choose_output(6, 44_100, 16, &six_channel).unwrap_err();
        assert_eq!(err.kind, AudioErrorKind::OutputFormatUnsupported);
        assert!(err.message.contains("channel"), "{}", err.message);

        let err = choose_output(0, 44_100, 16, &six_channel).unwrap_err();
        assert_eq!(err.kind, AudioErrorKind::OutputFormatUnsupported);
        assert!(err.message.contains("channel"), "{}", err.message);

        // A stereo source with no stereo/mono configurations at all.
        let unsupported_channels = [range(SampleFormat::I16, 4, 44_100, 48_000)];
        let err = choose_output(2, 44_100, 16, &unsupported_channels).unwrap_err();
        assert!(err.message.contains("channel"), "{}", err.message);
    }

    #[test]
    fn errors_when_only_unsupported_sample_formats_exist() {
        let supported = [
            range(SampleFormat::I64, 2, 44_100, 48_000),
            range(SampleFormat::I64, 2, 88_200, 96_000),
        ];
        let err = choose_output(2, 44_100, 24, &supported).unwrap_err();
        assert_eq!(err.kind, AudioErrorKind::OutputFormatUnsupported);
        assert!(err.detail.unwrap().contains("sample format"));
    }

    #[test]
    fn mono_source_prefers_mono_output_and_can_duplicate_to_stereo() {
        let both = [
            range(SampleFormat::F32, 1, 44_100, 48_000),
            range(SampleFormat::I16, 2, 44_100, 48_000),
        ];
        let chosen = choose_output(1, 44_100, 16, &both).unwrap();
        assert_eq!(chosen.channels, 1);
        assert_eq!(chosen.sample_format, SampleFormat::F32);
        assert!(!chosen.duplicate_mono_to_stereo);
        assert!(!chosen.downmix_stereo_to_mono);

        let stereo_only = [range(SampleFormat::I16, 2, 44_100, 48_000)];
        let chosen = choose_output(1, 44_100, 16, &stereo_only).unwrap();
        assert_eq!(chosen.channels, 2);
        assert_eq!(chosen.sample_format, SampleFormat::I16);
        assert!(chosen.duplicate_mono_to_stereo);
        assert!(!chosen.downmix_stereo_to_mono);

        let mono_wrong_rate = [
            range(SampleFormat::I16, 1, 44_100, 48_000),
            range(SampleFormat::F32, 2, 88_200, 96_000),
        ];
        let chosen = choose_output(1, 96_000, 16, &mono_wrong_rate).unwrap();
        assert_eq!(chosen.channels, 2);
        assert_eq!(chosen.sample_format, SampleFormat::F32);
        assert!(chosen.duplicate_mono_to_stereo);
    }

    #[test]
    fn stereo_source_prefers_stereo_and_can_downmix_to_mono() {
        let both = [
            range(SampleFormat::F32, 2, 44_100, 48_000),
            range(SampleFormat::I16, 1, 44_100, 48_000),
        ];
        let chosen = choose_output(2, 44_100, 16, &both).unwrap();
        assert_eq!(chosen.channels, 2);
        assert!(!chosen.downmix_stereo_to_mono);

        let mono_only = [range(SampleFormat::I16, 1, 44_100, 48_000)];
        let chosen = choose_output(2, 44_100, 16, &mono_only).unwrap();
        assert_eq!(chosen.channels, 1);
        assert!(chosen.downmix_stereo_to_mono);
        assert!(!chosen.duplicate_mono_to_stereo);
    }

    #[test]
    fn ring_capacity_is_a_power_of_two_with_at_least_half_a_second() {
        for (rate, channels) in [
            (44_100u32, 2u16),
            (48_000, 2),
            (96_000, 2),
            (192_000, 2),
            (8_000, 1),
        ] {
            let capacity = ring_capacity(rate, channels);
            assert!(capacity.is_power_of_two());
            let target_frames = (rate as u64 * TARGET_BUFFER_MS) / 1000;
            assert!(capacity as u64 >= target_frames * channels as u64);
            assert!(capacity >= MIN_RING_CAPACITY_SAMPLES);
        }
        assert_eq!(ring_capacity(48_000, 2), 65_536);
        assert_eq!(ring_capacity(8_000, 1), MIN_RING_CAPACITY_SAMPLES);
    }

    #[test]
    fn volume_gain_maps_0_to_100_linearly() {
        assert_eq!(gain_for_volume(0), 0.0);
        assert_eq!(gain_for_volume(50), 0.5);
        assert_eq!(gain_for_volume(100), 1.0);
        assert_eq!(gain_for_volume(200), 1.0);
    }

    fn unpaused_control(volume: u8) -> Arc<OutputControl> {
        let control = Arc::new(OutputControl::new(volume));
        control.paused.store(false, Ordering::Release);
        control
    }

    #[test]
    fn callback_copies_whole_frames_and_reports_underruns() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(8);
        for value in [0.5f32, -0.5, 0.25, 0.75] {
            producer.push(value).unwrap();
        }
        let control = unpaused_control(100);
        let mut state = CallbackState {
            consumer,
            control: Arc::clone(&control),
            channels: 2,
        };

        let mut output = [1.0f32; 8];
        process_output(&mut output, &mut state);

        assert_eq!(&output[..4], &[0.5, -0.5, 0.25, 0.75]);
        assert_eq!(&output[4..], &[0.0, 0.0, 0.0, 0.0]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 2);
        assert_eq!(control.underruns.load(Ordering::Relaxed), 1);
        assert_eq!(control.callback_count.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn callback_records_cpal_latency_and_counts_paused_callbacks() {
        let (_producer, consumer) = RingBuffer::<f32>::new(8);
        let control = Arc::new(OutputControl::new(100)); // paused
        let mut state = CallbackState {
            consumer,
            control: Arc::clone(&control),
            channels: 2,
        };
        let mut output = [1.0f32; 4];
        process_output_with_latency(&mut output, &mut state, Some(125_000_000));
        assert_eq!(output, [0.0; 4]);
        assert_eq!(control.callback_count.load(Ordering::Relaxed), 1);
        assert_eq!(control.latency_ms(), 125);
    }

    #[test]
    fn callback_applies_volume_only_when_not_unity() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(8);
        producer.push(1.0).unwrap();
        producer.push(-1.0).unwrap();
        let control = unpaused_control(50);
        let mut state = CallbackState {
            consumer,
            control: Arc::clone(&control),
            channels: 1,
        };
        let mut output = [0.0f32; 2];
        process_output(&mut output, &mut state);
        assert_eq!(output, [0.5, -0.5]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 2);
        assert_eq!(control.underruns.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn callback_outputs_silence_without_consuming_while_paused() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(8);
        for value in [0.1f32, 0.2, 0.3, 0.4] {
            producer.push(value).unwrap();
        }
        let control = Arc::new(OutputControl::new(100));
        // New streams start paused.
        assert!(control.paused.load(Ordering::Acquire));
        let mut state = CallbackState {
            consumer,
            control: Arc::clone(&control),
            channels: 2,
        };

        let mut output = [1.0f32; 4];
        process_output(&mut output, &mut state);
        assert_eq!(output, [0.0; 4]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 0);

        // Resuming picks up exactly where the stream left off.
        control.paused.store(false, Ordering::Release);
        process_output(&mut output, &mut state);
        assert_eq!(output, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 2);
    }

    #[test]
    fn callback_flushes_ring_when_flush_epoch_changes_even_while_paused() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(8);
        for value in [0.1f32, 0.2, 0.3, 0.4] {
            producer.push(value).unwrap();
        }
        let control = Arc::new(OutputControl::new(100)); // paused
        let mut state = CallbackState {
            consumer,
            control: Arc::clone(&control),
            channels: 2,
        };

        control.flush_epoch.fetch_add(1, Ordering::AcqRel);
        let mut output = [1.0f32; 4];
        process_output(&mut output, &mut state);

        assert_eq!(output, [0.0; 4]);
        assert!(state.consumer.is_empty());
        assert_eq!(control.flushed_epoch.load(Ordering::Acquire), 1);
        // Flushed audio was never rendered, so the position does not advance.
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 0);

        // Audio pushed after the flush plays from the first sample.
        for value in [0.5f32, 0.6] {
            producer.push(value).unwrap();
        }
        control.paused.store(false, Ordering::Release);
        process_output(&mut output, &mut state);
        assert_eq!(output, [0.5, 0.6, 0.0, 0.0]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 1);
    }

    #[test]
    fn prefilled_seek_audio_waits_while_paused_until_unpaused() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(8);
        let control = Arc::new(OutputControl::new(100));
        control.paused.store(true, Ordering::Release);
        // Simulate a flushed ring followed by an engine-side prefill.
        control.flush_epoch.fetch_add(1, Ordering::AcqRel);
        let mut state = CallbackState {
            consumer,
            control: Arc::clone(&control),
            channels: 2,
        };
        let mut output = [1.0f32; 4];
        process_output(&mut output, &mut state);
        producer.push(0.25).unwrap();
        producer.push(0.75).unwrap();

        // Paused callback must not consume the prefill.
        process_output(&mut output, &mut state);
        assert_eq!(output, [0.0; 4]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 0);
        assert_eq!(state.consumer.slots(), 2);

        // Only after the engine unpauses does the prefilled audio play.
        control.paused.store(false, Ordering::Release);
        process_output(&mut output, &mut state);
        assert_eq!(output, [0.25, 0.75, 0.0, 0.0]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 1);
    }

    #[test]
    fn callback_keeps_frame_alignment_with_partial_frames_in_ring() {
        let (mut producer, consumer) = RingBuffer::<f32>::new(8);
        for value in [0.25f32, 0.5, 0.75] {
            producer.push(value).unwrap();
        }
        let control = unpaused_control(100);
        let mut state = CallbackState {
            consumer,
            control: Arc::clone(&control),
            channels: 2,
        };
        let mut output = [1.0f32; 4];
        process_output(&mut output, &mut state);

        assert_eq!(output, [0.25, 0.5, 0.0, 0.0]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 1);
        assert_eq!(state.consumer.slots(), 1);

        producer.push(0.125).unwrap();
        process_output(&mut output, &mut state);
        assert_eq!(output, [0.75, 0.125, 0.0, 0.0]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 2);
    }

    #[test]
    fn callback_handles_integer_device_formats() {
        let (mut producer, consumer) = RingBuffer::<i16>::new(4);
        for value in [i16::MAX, i16::MIN, 0] {
            producer.push(value).unwrap();
        }
        let control = unpaused_control(100);
        let mut state = CallbackState {
            consumer,
            control: Arc::clone(&control),
            channels: 1,
        };
        let mut output = [1i16; 4];
        process_output(&mut output, &mut state);
        assert_eq!(output, [i16::MAX, i16::MIN, 0, 0]);
        assert_eq!(control.rendered_frames.load(Ordering::Acquire), 3);
        assert_eq!(control.underruns.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn producer_converts_full_scale_i32_to_device_formats() {
        let (producer, mut consumer) = RingBuffer::<i16>::new(4);
        let mut out = OutputProducer::I16(producer);
        out.push_i32(i32::MAX);
        out.push_i32(i32::MIN);
        out.push_i32(0);
        assert_eq!(consumer.pop().unwrap(), i16::MAX);
        assert_eq!(consumer.pop().unwrap(), i16::MIN);
        assert_eq!(consumer.pop().unwrap(), 0);
        assert_eq!(out.slots(), 4);

        let (producer, mut consumer) = RingBuffer::<i32>::new(4);
        let mut out = OutputProducer::I32(producer);
        out.push_i32(i32::MAX);
        out.push_i32(i32::MIN);
        assert_eq!(consumer.pop().unwrap(), i32::MAX);
        assert_eq!(consumer.pop().unwrap(), i32::MIN);

        let (producer, mut consumer) = RingBuffer::<f32>::new(4);
        let mut out = OutputProducer::F32(producer);
        out.push_i32(i32::MAX);
        out.push_i32(i32::MIN);
        out.push_i32(0);
        assert!((consumer.pop().unwrap() - 1.0).abs() < 1e-6);
        assert_eq!(consumer.pop().unwrap(), -1.0);
        assert_eq!(consumer.pop().unwrap(), 0.0);

        let (producer, mut consumer) = RingBuffer::<u16>::new(4);
        let mut out = OutputProducer::U16(producer);
        out.push_i32(i32::MAX);
        out.push_i32(i32::MIN);
        out.push_i32(0);
        assert_eq!(consumer.pop().unwrap(), u16::MAX);
        assert_eq!(consumer.pop().unwrap(), 0);
        assert_eq!(consumer.pop().unwrap(), 32_768);
        assert_eq!(out.slots(), 4);

        let (producer, mut consumer) = RingBuffer::<f64>::new(2);
        let mut out = OutputProducer::F64(producer);
        out.push_i32(i32::MAX);
        assert!((consumer.pop().unwrap() - 1.0).abs() < 1e-6);

        let (producer, mut consumer) = RingBuffer::<i8>::new(2);
        let mut out = OutputProducer::I8(producer);
        out.push_i32(i32::MAX);
        assert_eq!(consumer.pop().unwrap(), i8::MAX);
    }

    #[test]
    fn control_set_volume_updates_gain_bits() {
        let control = OutputControl::new(100);
        assert_eq!(
            f32::from_bits(control.volume_bits.load(Ordering::Relaxed)),
            1.0
        );
        control.set_volume(25);
        assert_eq!(
            f32::from_bits(control.volume_bits.load(Ordering::Relaxed)),
            0.25
        );
        control.set_volume(255);
        assert_eq!(
            f32::from_bits(control.volume_bits.load(Ordering::Relaxed)),
            1.0
        );
    }

    #[test]
    fn stream_error_classification_is_atomic_and_real_time_safe() {
        let err = cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable);
        assert_eq!(
            classify_cpal_stream_error(&err),
            StreamErrorCode::DeviceUnavailable
        );
        let err = cpal::Error::new(cpal::ErrorKind::BackendError);
        assert_eq!(
            classify_cpal_stream_error(&err),
            StreamErrorCode::StreamFailed
        );
        let err = cpal::Error::new(cpal::ErrorKind::Xrun);
        assert_eq!(classify_cpal_stream_error(&err), StreamErrorCode::None);

        let control = Arc::new(OutputControl::new(100));
        // A paused stream can still record a fatal callback error; the engine
        // polls this even while paused.
        control.paused.store(true, Ordering::Release);
        control.record_stream_error(StreamErrorCode::DeviceUnavailable);
        control.record_stream_error(StreamErrorCode::StreamFailed);
        assert_eq!(
            control.stream_error(),
            Some(StreamErrorCode::DeviceUnavailable)
        );
        let error = control.stream_error().unwrap().into_audio_error().unwrap();
        assert_eq!(error.kind, AudioErrorKind::OutputDeviceUnavailable);
        assert!(error.recoverable);
    }

    #[test]
    fn cpal_operation_errors_map_to_structured_kinds() {
        let err = cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable);
        let mapped = cpal_operation_error(err, "build");
        assert_eq!(mapped.kind, AudioErrorKind::OutputDeviceUnavailable);
        let err = cpal::Error::new(cpal::ErrorKind::UnsupportedConfig);
        let mapped = cpal_operation_error(err, "build");
        assert_eq!(mapped.kind, AudioErrorKind::OutputFormatUnsupported);
        let err = cpal::Error::new(cpal::ErrorKind::BackendError);
        let mapped = cpal_operation_error(err, "build");
        assert_eq!(mapped.kind, AudioErrorKind::OutputStreamFailed);
    }

    #[test]
    fn compatible_output_stream_reuse_requires_matching_rate_channels_and_format() {
        // Same stereo/44.1k/i16 format can be reused for 16-bit and 24-bit sources.
        assert!(can_reuse_output_config(
            44_100,
            2,
            false,
            false,
            SampleFormat::I16,
            16,
            2,
            44_100,
            16
        ));
        assert!(can_reuse_output_config(
            44_100,
            2,
            false,
            false,
            SampleFormat::I32,
            16,
            2,
            44_100,
            24
        ));
        // i16 built for 16-bit must not silently narrow a 24-bit source (rebuild
        // so the device can choose a wider preferred format).
        assert!(!can_reuse_output_config(
            44_100,
            2,
            false,
            false,
            SampleFormat::I16,
            16,
            2,
            44_100,
            24
        ));
        // i16 built for 24-bit (device only offered i16) can be reused for
        // another 24-bit source, avoiding a rebuild loop.
        assert!(can_reuse_output_config(
            44_100,
            2,
            false,
            false,
            SampleFormat::I16,
            24,
            2,
            44_100,
            24
        ));
        // Sample-rate mismatch always rebuilds.
        assert!(!can_reuse_output_config(
            44_100,
            2,
            false,
            false,
            SampleFormat::I32,
            16,
            2,
            48_000,
            16
        ));
        // Mono duplicated to stereo only matches mono sources.
        assert!(can_reuse_output_config(
            44_100,
            2,
            true,
            false,
            SampleFormat::I16,
            16,
            1,
            44_100,
            16
        ));
        assert!(!can_reuse_output_config(
            44_100,
            2,
            true,
            false,
            SampleFormat::I16,
            16,
            2,
            44_100,
            16
        ));
        // Stereo downmixed to mono only matches stereo sources.
        assert!(can_reuse_output_config(
            44_100,
            1,
            false,
            true,
            SampleFormat::I16,
            16,
            2,
            44_100,
            16
        ));
        assert!(!can_reuse_output_config(
            44_100,
            1,
            false,
            true,
            SampleFormat::I16,
            16,
            1,
            44_100,
            16
        ));
    }
}
