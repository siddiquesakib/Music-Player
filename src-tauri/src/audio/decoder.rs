//! FLAC/WAV decoding built on Symphonia.
//!
//! `TrackDecoder` exposes interleaved, full-scale 32-bit signed samples so the
//! rest of the engine does not need to care which Symphonia buffer format a
//! codec decodes into.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};

use super::{AudioError, EngineError};

/// Maximum number of source channels the engine accepts (mono and stereo).
pub const MAX_CHANNELS: u32 = 2;
/// Consecutive per-packet decode failures tolerated before treating the file
/// as corrupted instead of silently playing the remaining stream.
const MAX_CONSECUTIVE_DECODE_ERRORS: u32 = 32;

fn map_probe_error(path: &Path, err: SymphoniaError) -> AudioError {
    let detail = format!("{}: {err}", path.display());
    match err {
        SymphoniaError::IoError(ref io) => {
            if matches!(
                io.kind(),
                std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::InvalidData
            ) {
                AudioError::corrupt_file(
                    "The audio file appears to be corrupted or truncated.",
                    Some(detail),
                )
            } else {
                AudioError::from_file_open(path, io)
            }
        }
        SymphoniaError::Unsupported(_) => AudioError::unsupported_format(
            "This file uses an unsupported audio format or codec.",
            Some(detail),
        ),
        SymphoniaError::DecodeError(_) | SymphoniaError::ResetRequired => {
            AudioError::corrupt_file("The audio file appears to be corrupted.", Some(detail))
        }
        _ => AudioError::decoder_error("The audio file could not be opened.", Some(detail)),
    }
}

fn map_packet_error(path: &Path, err: SymphoniaError) -> AudioError {
    let detail = format!("{}: {err}", path.display());
    match err {
        SymphoniaError::IoError(ref io) => AudioError::from_io(path, io),
        SymphoniaError::Unsupported(_) => AudioError::unsupported_format(
            "This audio file uses an unsupported feature.",
            Some(detail),
        ),
        SymphoniaError::DecodeError(_) => {
            AudioError::corrupt_file("The audio file appears to be corrupted.", Some(detail))
        }
        SymphoniaError::ResetRequired => reset_required_error(path),
        _ => AudioError::decoder_error("The audio file could not be read.", Some(detail)),
    }
}

fn reset_required_error(path: &Path) -> AudioError {
    AudioError::decoder_error(
        "The audio decoder needs to be reset and playback cannot continue safely.",
        Some(format!(
            "{}: Symphonia requested a decoder reset",
            path.display()
        )),
    )
}

/// A seekable FLAC source that serves a minimal synthetic header (marker +
/// STREAMINFO) followed by the original file's audio frames. Used when a
/// backward seek must rebuild the demuxer without re-parsing large metadata,
/// artwork, or comment blocks.
struct FlacTailSource {
    header: Vec<u8>,
    file: File,
    tail_start: u64,
    pos: u64,
    total_len: u64,
}

impl FlacTailSource {
    fn new(path: &Path, header: Vec<u8>, tail_start: u64) -> Result<Self, AudioError> {
        let file = File::open(path).map_err(|err| AudioError::from_file_open(path, &err))?;
        let file_len = file
            .metadata()
            .map(|metadata| metadata.len())
            .unwrap_or(tail_start);
        let total_len = header.len() as u64 + file_len.saturating_sub(tail_start);
        Ok(Self {
            header,
            file,
            tail_start,
            pos: 0,
            total_len,
        })
    }
}

impl Read for FlacTailSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() || self.pos >= self.total_len {
            return Ok(0);
        }
        let header_len = self.header.len() as u64;
        if self.pos < header_len {
            let start = self.pos as usize;
            let available = self.header.len() - start;
            let count = available
                .min(buf.len())
                .min((self.total_len - self.pos) as usize);
            buf[..count].copy_from_slice(&self.header[start..start + count]);
            self.pos += count as u64;
            return Ok(count);
        }
        let file_pos = self.tail_start + (self.pos - header_len);
        self.file.seek(SeekFrom::Start(file_pos))?;
        let remaining = (self.total_len - self.pos) as usize;
        let max_read = buf.len().min(remaining);
        let count = self.file.read(&mut buf[..max_read])?;
        self.pos += count as u64;
        Ok(count)
    }
}

impl Seek for FlacTailSource {
    fn seek(&mut self, style: SeekFrom) -> std::io::Result<u64> {
        let target = match style {
            SeekFrom::Start(offset) => offset as i128,
            SeekFrom::End(offset) => self.total_len as i128 + offset as i128,
            SeekFrom::Current(offset) => self.pos as i128 + offset as i128,
        };
        if target < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek before start of stream",
            ));
        }
        self.pos = target.min(u64::MAX as i128) as u64;
        Ok(self.pos)
    }
}

impl MediaSource for FlacTailSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.total_len)
    }
}

/// Build a minimal FLAC header containing only STREAMINFO and return
/// `(header_bytes, first_audio_frame_offset)`. Returns None for non-FLAC or
/// malformed streams, in which case normal probing is used.
fn build_compact_flac_header(path: &Path) -> Option<(Vec<u8>, u64)> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let mut marker = [0u8; 4];
    file.read_exact(&mut marker).ok()?;
    if &marker != b"fLaC" {
        return None;
    }
    let mut offset = 4u64;
    let mut streaminfo: Option<Vec<u8>> = None;
    loop {
        if offset + 4 > file_len {
            return None;
        }
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0u8; 4];
        file.read_exact(&mut header).ok()?;
        let is_last = header[0] & 0x80 != 0;
        let block_type = header[0] & 0x7f;
        let block_len = ((header[1] as u32) << 16) | ((header[2] as u32) << 8) | header[3] as u32;
        let data_start = offset + 4;
        let data_end = data_start.checked_add(u64::from(block_len))?;
        if data_end > file_len {
            return None;
        }
        if streaminfo.is_none() && block_type == 0 {
            let mut data = vec![0u8; block_len as usize];
            file.seek(SeekFrom::Start(data_start)).ok()?;
            file.read_exact(&mut data).ok()?;
            streaminfo = Some(data);
        }
        offset = data_end;
        if is_last {
            break;
        }
    }
    let streaminfo = streaminfo?;
    let len = streaminfo.len() as u32;
    let mut compact = Vec::with_capacity(8 + streaminfo.len());
    compact.extend_from_slice(b"fLaC");
    compact.push(0x80); // last metadata block, type 0 (STREAMINFO)
    compact.push(((len >> 16) & 0xff) as u8);
    compact.push(((len >> 8) & 0xff) as u8);
    compact.push((len & 0xff) as u8);
    compact.extend_from_slice(&streaminfo);
    Some((compact, offset))
}

/// Properties of the opened audio stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackInfo {
    pub sample_rate: u32,
    pub bits_per_sample: u32,
    pub channels: u32,
    pub total_frames: Option<u64>,
    pub duration_ms: Option<u64>,
}

/// One decoded block of interleaved, full-scale 32-bit samples.
#[derive(Debug, Clone, Copy)]
pub struct DecodedBlock<'a> {
    /// Interleaved samples, `frames * channels` entries.
    pub samples: &'a [i32],
}

/// Sequential FLAC/WAV decoder with frame-accurate seeking.
pub struct TrackDecoder {
    path: PathBuf,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    info: TrackInfo,
    /// Scratch buffer holding the most recently decoded interleaved block.
    interleaved: Vec<i32>,
    /// Frames still to drop from upcoming blocks after a seek (a demuxer may
    /// land on the packet/frame before the requested frame).
    frames_to_skip: u64,
    /// Absolute frame index at which the next decoded block starts. Used to
    /// detect backward seeks, which rebuild the demuxer (see [`Self::seek`]).
    stream_frame: u64,
    eof: bool,
    /// Number of consecutive packets that failed to decode. Bounded so a
    /// heavily corrupted file surfaces a structured `corrupt_file` error.
    consecutive_decode_errors: u32,
}

struct ReaderParts {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    info: TrackInfo,
}

/// Open `path` with Symphonia and build a decoder for its default audio track.
/// Only streams decodable by the enabled Symphonia codecs (FLAC, WAV/PCM) and
/// with mono/stereo channel layouts are accepted.
fn open_reader(
    path: &Path,
    compact_flac_header: Option<&(Vec<u8>, u64)>,
) -> Result<ReaderParts, EngineError> {
    let source: Box<dyn MediaSource> = match compact_flac_header {
        Some((header, tail_start)) => {
            Box::new(FlacTailSource::new(path, header.clone(), *tail_start)?)
        }
        None => Box::new(File::open(path).map_err(|err| AudioError::from_file_open(path, &err))?),
    };
    let mss = MediaSourceStream::new(source, Default::default());

    let mut hint = Hint::new();
    if compact_flac_header.is_some() {
        hint.with_extension("flac");
    } else if let Some(ext) = path.extension().and_then(|ext| ext.to_str()) {
        hint.with_extension(ext);
    }

    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|err| map_probe_error(path, err))?;

    let track = format.default_track(TrackType::Audio).ok_or_else(|| {
        AudioError::unsupported_format(
            "The file does not contain a supported audio track.",
            Some(format!("{}: no audio track found", path.display())),
        )
    })?;

    let track_id = track.id;
    let track_time_base = track.time_base;
    let track_num_frames = track.num_frames;
    let track_duration = track.duration;

    let audio_params = match track.codec_params.as_ref() {
        Some(CodecParameters::Audio(params)) => params.clone(),
        _ => {
            return Err(AudioError::unsupported_format(
                "The audio track has no usable codec parameters.",
                Some(format!(
                    "{}: audio track has no codec parameters",
                    path.display()
                )),
            ));
        }
    };

    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
        .map_err(|err| {
            AudioError::unsupported_format(
                "This audio file uses a codec that is not supported.",
                Some(format!("{}: {err}", path.display())),
            )
        })?;

    // The FLAC decoder amends the codec parameters with values from the
    // STREAMINFO block, so prefer the decoder's final parameters.
    let params = decoder.codec_params();
    let sample_rate = params
        .sample_rate
        .or(audio_params.sample_rate)
        .filter(|&rate| rate > 0)
        .ok_or_else(|| {
            AudioError::unsupported_format(
                "The audio stream has no valid sample rate.",
                Some(format!("{}: stream has no sample rate", path.display())),
            )
        })?;
    let channels = params
        .channels
        .as_ref()
        .or(audio_params.channels.as_ref())
        .map(|channels| channels.count() as u32)
        .filter(|&count| count > 0)
        .ok_or_else(|| {
            AudioError::unsupported_format(
                "The audio stream has no valid channel layout.",
                Some(format!("{}: stream has no channel layout", path.display())),
            )
        })?;
    if channels > MAX_CHANNELS {
        return Err(AudioError::unsupported_format(
            format!(
                "This audio file has {channels} channels; only mono and stereo playback are supported."
            ),
            Some(format!(
                "{}: unsupported channel count {channels} (only mono and stereo are supported)",
                path.display()
            )),
        ));
    }

    let bits_per_sample = params
        .bits_per_sample
        .or(audio_params.bits_per_sample)
        .or(params.bits_per_coded_sample)
        .or(audio_params.bits_per_coded_sample)
        .unwrap_or(0);

    let total_frames = track_num_frames;
    let duration_ms = total_frames
        .map(|frames| ((frames as u128 * 1000) / sample_rate as u128) as u64)
        .or_else(|| {
            let time_base = track_time_base?;
            let duration = track_duration?;
            let time = time_base.calc_duration(duration)?;
            Some(time.as_millis().max(0) as u64)
        });

    Ok(ReaderParts {
        format,
        decoder,
        track_id,
        time_base: track_time_base,
        info: TrackInfo {
            sample_rate,
            bits_per_sample,
            channels,
            total_frames,
            duration_ms,
        },
    })
}

impl TrackDecoder {
    /// Open `path` and prepare it for playback.
    pub fn open(path: &Path) -> Result<Self, EngineError> {
        let parts = open_reader(path, None)?;
        Ok(Self {
            path: path.to_path_buf(),
            format: parts.format,
            decoder: parts.decoder,
            track_id: parts.track_id,
            time_base: parts.time_base,
            info: parts.info,
            interleaved: Vec::new(),
            frames_to_skip: 0,
            stream_frame: 0,
            eof: false,
            consecutive_decode_errors: 0,
        })
    }

    pub fn info(&self) -> &TrackInfo {
        &self.info
    }

    /// Decode the next block of audio. Returns `Ok(None)` at end of stream.
    ///
    /// Recoverable per-packet decode errors are skipped, as recommended by
    /// Symphonia; structural errors are surfaced.
    pub fn next_block(&mut self) -> Result<Option<DecodedBlock<'_>>, EngineError> {
        if self.eof {
            return Ok(None);
        }

        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.eof = true;
                    return Ok(None);
                }
                Err(SymphoniaError::IoError(ref err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    self.eof = true;
                    return Ok(None);
                }
                Err(SymphoniaError::ResetRequired) => {
                    return Err(reset_required_error(&self.path));
                }
                Err(err) => return Err(map_packet_error(&self.path, err)),
            };

            if packet.track_id != self.track_id {
                continue;
            }

            let decoded = match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    self.consecutive_decode_errors = 0;
                    decoded
                }
                Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => {
                    self.consecutive_decode_errors =
                        self.consecutive_decode_errors.saturating_add(1);
                    if self.consecutive_decode_errors >= MAX_CONSECUTIVE_DECODE_ERRORS {
                        return Err(AudioError::corrupt_file(
                            "The audio file appears to be corrupted (too many undecodable packets).",
                            Some(format!(
                                "{}: {} consecutive decode errors",
                                self.path.display(),
                                self.consecutive_decode_errors
                            )),
                        ));
                    }
                    // A single undecodable packet should not abort playback of the
                    // rest of the stream.
                    continue;
                }
                Err(SymphoniaError::ResetRequired) => {
                    return Err(reset_required_error(&self.path));
                }
                Err(SymphoniaError::Unsupported(feature)) => {
                    return Err(AudioError::unsupported_format(
                        "This audio file uses an unsupported feature.",
                        Some(format!(
                            "{}: unsupported stream feature: {feature}",
                            self.path.display()
                        )),
                    ));
                }
                Err(err) => {
                    return Err(AudioError::decoder_error(
                        "The audio file could not be decoded.",
                        Some(format!("{}: {err}", self.path.display())),
                    ))
                }
            };

            let frames = decoded.frames();
            let planes = decoded.num_planes();
            if frames == 0 || planes == 0 {
                continue;
            }
            if planes as u32 != self.info.channels {
                return Err(AudioError::corrupt_file(
                    "The audio stream is corrupted (channel layout changed unexpectedly).",
                    Some(format!(
                        "{}: decoded channel count {planes} does not match stream channel count {}",
                        self.path.display(),
                        self.info.channels
                    )),
                ));
            }
            self.stream_frame = self.stream_frame.saturating_add(frames as u64);

            let sample_count = frames.checked_mul(planes).ok_or_else(|| {
                AudioError::decoder_error(
                    "The decoded audio block is too large.",
                    Some(format!(
                        "{}: decoded block is too large",
                        self.path.display()
                    )),
                )
            })?;
            self.interleaved.resize(sample_count, 0);
            decoded.copy_to_slice_interleaved::<i32, _>(self.interleaved.as_mut_slice());

            if self.frames_to_skip > 0 {
                if self.frames_to_skip >= frames as u64 {
                    self.frames_to_skip -= frames as u64;
                    continue;
                }
                let skip = self.frames_to_skip as usize;
                let keep = frames - skip;
                self.interleaved.copy_within(skip * planes..sample_count, 0);
                self.frames_to_skip = 0;
                return Ok(Some(DecodedBlock {
                    samples: &self.interleaved[..keep * planes],
                }));
            }

            return Ok(Some(DecodedBlock {
                samples: &self.interleaved[..sample_count],
            }));
        }
    }

    /// Seek to `frame` (zero-based, in sample frames) and return the frame
    /// position playback will continue from. Decoding is sample-accurate: any
    /// frames between the demuxer's coarse landing point and `frame` are
    /// skipped before the next block is returned.
    pub fn seek(&mut self, frame: u64) -> Result<u64, EngineError> {
        let target = match self.info.total_frames {
            Some(total) => frame.min(total),
            None => frame,
        };

        // Symphonia's FLAC demuxer validates frame boundaries of the packet it
        // reads next against the last frame header it built. After a backward
        // seek that stale header rejects every frame between the target and
        // the old position, so the following packets merge several FLAC frames
        // into one (and only the first one is decoded). Rebuilding the reader
        // for backward seeks clears that state; a fresh reader's seek returns
        // single-frame packets again.
        if target < self.stream_frame {
            // Avoid re-parsing FLAC Vorbis comments/artwork blocks on reopen by
            // serving a compact STREAMINFO-only header followed by the audio
            // tail. WAV and non-FLAC streams use the normal probe path.
            let compact = build_compact_flac_header(&self.path);
            let parts = open_reader(&self.path, compact.as_ref())?;
            if parts.info.sample_rate != self.info.sample_rate
                || parts.info.channels != self.info.channels
            {
                return Err(AudioError::corrupt_file(
                    "The audio file changed during playback and is no longer compatible.",
                    Some(format!(
                        "{}: source changed from {} Hz / {} ch to {} Hz / {} ch",
                        self.path.display(),
                        self.info.sample_rate,
                        self.info.channels,
                        parts.info.sample_rate,
                        parts.info.channels
                    )),
                ));
            }
            // Refresh TrackInfo after reopening; duration/total frames and bit
            // depth may have changed even when the output-compatible rate and
            // channel layout stayed the same.
            self.info = parts.info;
            self.format = parts.format;
            self.decoder = parts.decoder;
            self.track_id = parts.track_id;
            self.time_base = parts.time_base;
            self.stream_frame = 0;
        }

        self.frames_to_skip = 0;
        self.interleaved.clear();
        self.decoder.reset();
        self.eof = false;
        self.consecutive_decode_errors = 0;

        if let Some(total) = self.info.total_frames {
            if target >= total {
                // Seeking to (or past) the end: there is nothing left to decode.
                self.eof = true;
                self.stream_frame = total;
                return Ok(total);
            }
        }

        let ts = self.frame_to_timestamp(target)?;
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Timestamp {
                    ts,
                    track_id: self.track_id,
                },
            )
            .map_err(|err| {
                AudioError::decoder_error(
                    "The audio file could not be seeked.",
                    Some(format!("{}: seek failed: {err}", self.path.display())),
                )
            })?;

        let actual_frame = self.timestamp_to_frame(seeked.actual_ts);
        self.stream_frame = actual_frame;
        self.frames_to_skip = target.saturating_sub(actual_frame);
        Ok(target)
    }

    fn frame_to_timestamp(&self, frame: u64) -> Result<Timestamp, EngineError> {
        if let Some(time_base) = self.time_base {
            if time_base.numer.get() == 1 && time_base.denom.get() == self.info.sample_rate {
                return Ok(Timestamp::new(frame.min(i64::MAX as u64) as i64));
            }
            let seconds = frame as f64 / self.info.sample_rate as f64;
            let time = Time::try_from_secs_f64(seconds).ok_or_else(|| {
                AudioError::decoder_error(
                    "The seek target is out of range.",
                    Some(format!(
                        "{}: seek target is out of range",
                        self.path.display()
                    )),
                )
            })?;
            if let Some(ts) = time_base.calc_timestamp(time) {
                return Ok(ts);
            }
        }
        // FLAC and WAV always use a timebase of 1/sample_rate; fall back to
        // treating the frame index as the timestamp.
        Ok(Timestamp::new(frame.min(i64::MAX as u64) as i64))
    }

    fn timestamp_to_frame(&self, ts: Timestamp) -> u64 {
        if let Some(time_base) = self.time_base {
            if time_base.numer.get() == 1 && time_base.denom.get() == self.info.sample_rate {
                return ts.get().max(0) as u64;
            }
            if let Some(time) = time_base.calc_time(ts) {
                let seconds = time.as_secs_f64();
                if seconds > 0.0 {
                    return (seconds * self.info.sample_rate as f64).round() as u64;
                }
                return 0;
            }
        }
        ts.get().max(0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioErrorKind;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_path(name: &str, extension: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "my-music-player-test-{}-{}-{}.{}",
            std::process::id(),
            name,
            id,
            extension
        ))
    }

    fn write_wav_i16(path: &Path, sample_rate: u32, channels: u16, frames: usize) -> Vec<i32> {
        let mut expected = Vec::with_capacity(frames * channels as usize);
        let mut data = Vec::with_capacity(frames * channels as usize * 2);
        for frame in 0..frames {
            for channel in 0..channels as usize {
                let value = ((frame as i32 * 61 + channel as i32 * 17) % 60_000 - 30_000) as i16;
                data.extend_from_slice(&value.to_le_bytes());
                expected.push((value as i32) << 16);
            }
        }
        write_wav(path, sample_rate, channels, 16, &data);
        expected
    }

    fn write_wav(path: &Path, sample_rate: u32, channels: u16, bits_per_sample: u16, data: &[u8]) {
        let block_align = channels * (bits_per_sample / 8);
        let byte_rate = sample_rate * block_align as u32;
        let riff_size = 36 + data.len() as u32;

        let mut bytes = Vec::with_capacity(44 + data.len());
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&riff_size.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&bits_per_sample.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(data);

        std::fs::write(path, bytes).expect("write wav fixture");
    }

    fn read_all(decoder: &mut TrackDecoder) -> Vec<i32> {
        let mut samples = Vec::new();
        while let Some(block) = decoder.next_block().expect("decode block") {
            samples.extend_from_slice(block.samples);
        }
        samples
    }

    #[test]
    fn decodes_wav_16bit_stereo_exactly() {
        let path = temp_path("stereo16", "wav");
        let frames = 2000;
        let expected = write_wav_i16(&path, 8000, 2, frames);

        let mut decoder = TrackDecoder::open(&path).expect("open wav");
        let info = decoder.info().clone();
        assert_eq!(info.sample_rate, 8000);
        assert_eq!(info.bits_per_sample, 16);
        assert_eq!(info.channels, 2);
        assert_eq!(info.total_frames, Some(frames as u64));
        assert_eq!(info.duration_ms, Some(250));

        let samples = read_all(&mut decoder);
        assert_eq!(samples, expected);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn decodes_wav_mono() {
        let path = temp_path("mono16", "wav");
        let frames = 500;
        let expected = write_wav_i16(&path, 22050, 1, frames);

        let mut decoder = TrackDecoder::open(&path).expect("open wav");
        assert_eq!(decoder.info().channels, 1);
        assert_eq!(decoder.info().sample_rate, 22050);
        assert_eq!(read_all(&mut decoder), expected);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn decodes_wav_24bit_to_full_scale_i32() {
        let path = temp_path("stereo24", "wav");
        let mut data = Vec::new();
        // One stereo frame: L = 0x123456, R = -2 (24-bit two's complement).
        let left: i32 = 0x12_3456;
        let right: i32 = -2;
        data.extend_from_slice(&left.to_le_bytes()[..3]);
        data.extend_from_slice(&right.to_le_bytes()[..3]);
        write_wav(&path, 48000, 2, 24, &data);

        let mut decoder = TrackDecoder::open(&path).expect("open 24-bit wav");
        let info = decoder.info().clone();
        assert_eq!(info.bits_per_sample, 24);
        assert_eq!(info.total_frames, Some(1));
        assert_eq!(read_all(&mut decoder), vec![left << 8, right << 8]);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn wav_seek_is_frame_accurate() {
        let path = temp_path("seek", "wav");
        let frames = 4000;
        let expected = write_wav_i16(&path, 16000, 2, frames);

        let mut decoder = TrackDecoder::open(&path).expect("open wav");
        // Consume part of the stream first so the seek moves backwards.
        let first = decoder
            .next_block()
            .expect("first block")
            .expect("some audio");
        assert!(!first.samples.is_empty());
        assert!(first.samples.len() < frames * 2);

        let target = 3001u64;
        let actual = decoder.seek(target).expect("seek");
        assert_eq!(actual, target);
        let samples = read_all(&mut decoder);
        assert_eq!(samples, expected[target as usize * 2..]);

        // Seek back to the start.
        decoder.seek(0).expect("seek to start");
        assert_eq!(read_all(&mut decoder), expected);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn flac_decodes_and_seeks_exactly() {
        let wav_path = temp_path("flac-src", "wav");
        let flac_path = temp_path("flac-src", "flac");
        let frames = 6000;
        let expected = write_wav_i16(&wav_path, 44100, 2, frames);

        let status = Command::new("flac")
            .arg("--silent")
            .arg("--force")
            .arg("-o")
            .arg(&flac_path)
            .arg(&wav_path)
            .status();
        let _ = std::fs::remove_file(&wav_path);

        match status {
            Ok(status) if status.success() => {}
            _ => {
                eprintln!("skipping FLAC test: `flac` encoder is not available");
                let _ = std::fs::remove_file(&flac_path);
                return;
            }
        }

        let mut decoder = TrackDecoder::open(&flac_path).expect("open flac");
        let info = decoder.info().clone();
        assert_eq!(info.sample_rate, 44100);
        assert_eq!(info.bits_per_sample, 16);
        assert_eq!(info.channels, 2);
        assert_eq!(info.total_frames, Some(frames as u64));
        assert_eq!(
            info.duration_ms,
            Some(((frames as u128 * 1000) / 44100) as u64)
        );

        assert_eq!(read_all(&mut decoder), expected);

        let target = 4321u64;
        let actual = decoder.seek(target).expect("seek flac");
        assert_eq!(actual, target);
        let samples = read_all(&mut decoder);
        assert_eq!(samples, expected[target as usize * 2..]);

        decoder.seek(0).expect("seek flac to start");
        assert_eq!(read_all(&mut decoder), expected);

        // Repeated backward and forward seeks within the same stream must stay
        // exact (the FLAC demuxer resets its frame history on backward seeks).
        decoder.seek(5000).expect("seek forward near end");
        assert_eq!(read_all(&mut decoder), expected[5000 * 2..]);
        decoder.seek(1500).expect("seek backward");
        assert_eq!(read_all(&mut decoder), expected[1500 * 2..]);
        let after_eof = decoder.seek(0).expect("seek from EOF to start");
        assert_eq!(after_eof, 0);
        assert_eq!(read_all(&mut decoder), expected);

        let _ = std::fs::remove_file(&flac_path);
    }

    #[test]
    fn rejects_non_audio_and_missing_files() {
        let path = temp_path("garbage", "txt");
        std::fs::write(&path, b"this is definitely not an audio file").unwrap();
        let err = TrackDecoder::open(&path).err().expect("garbage must fail");
        assert!(
            matches!(
                err.kind,
                AudioErrorKind::UnsupportedFormat | AudioErrorKind::CorruptFile
            ),
            "unexpected error: {err:?}"
        );
        let _ = std::fs::remove_file(&path);

        let missing = temp_path("missing", "flac");
        let err = TrackDecoder::open(&missing)
            .err()
            .expect("missing file must fail");
        assert_eq!(err.kind, AudioErrorKind::FileNotFound);
    }

    #[test]
    fn maps_corrupt_wav_to_structured_error() {
        let path = temp_path("corrupt", "wav");
        std::fs::write(&path, b"RIFF\x10\x00\x00\x00WAVEjunk").unwrap();
        let err = TrackDecoder::open(&path)
            .err()
            .expect("corrupt file must fail");
        assert!(
            matches!(
                err.kind,
                AudioErrorKind::CorruptFile | AudioErrorKind::UnsupportedFormat
            ),
            "unexpected error: {err:?}"
        );
        assert!(err.detail.is_some());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rejects_multichannel_audio() {
        let path = temp_path("surround", "wav");
        // 6 channels, 16-bit, 1 frame of silence.
        write_wav(&path, 48000, 6, 16, &[0u8; 12]);
        let err = TrackDecoder::open(&path)
            .err()
            .expect("6 channels must fail");
        assert_eq!(err.kind, AudioErrorKind::UnsupportedFormat);
        assert!(err.message.contains("channel"), "{}", err.message);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reset_required_is_explicit_decoder_error_not_eof() {
        let path = Path::new("/music/test.flac");
        let err = map_packet_error(path, SymphoniaError::ResetRequired);
        assert_eq!(err.kind, AudioErrorKind::DecoderError);
        assert!(err.message.contains("reset"), "{}", err.message);
        assert!(err.detail.is_some());
    }

    #[test]
    fn decoder_reopen_refreshes_track_info_and_rejects_incompatible_change() {
        let path = temp_path("reopen-refresh", "wav");
        let initial = write_wav_i16(&path, 8000, 2, 2000);
        let mut decoder = TrackDecoder::open(&path).expect("open initial wav");
        assert_eq!(decoder.info().total_frames, Some(2000));
        let first = decoder
            .next_block()
            .expect("decode initial block")
            .expect("some samples");
        assert!(!first.samples.is_empty());

        // Replace the file with same rate/channels but a different length.
        // A backward seek triggers decoder reopen and must refresh TrackInfo.
        let replacement = write_wav_i16(&path, 8000, 2, 3000);
        decoder.seek(0).expect("backward seek reopens decoder");
        let info = decoder.info().clone();
        assert_eq!(info.sample_rate, 8000);
        assert_eq!(info.channels, 2);
        assert_eq!(info.total_frames, Some(3000));
        assert_eq!(info.duration_ms, Some(375));
        // First/second fixture samples differ only past the original length;
        // all decoded frames must reflect the refreshed stream length.
        let samples = read_all(&mut decoder);
        assert_eq!(samples, replacement);
        assert!(samples.len() > initial.len());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn decoder_reopen_rejects_incompatible_sample_rate_change() {
        let path = temp_path("reopen-incompatible", "wav");
        write_wav_i16(&path, 8000, 2, 1200);
        let mut decoder = TrackDecoder::open(&path).expect("open initial wav");
        let _ = decoder
            .next_block()
            .expect("decode initial block")
            .expect("some samples");

        write_wav_i16(&path, 16000, 2, 1200);
        let err = decoder
            .seek(0)
            .expect_err("incompatible source must fail safely");
        assert!(matches!(
            err.kind,
            AudioErrorKind::CorruptFile | AudioErrorKind::DecoderError
        ));
        assert!(err.message.contains("changed"), "{}", err.message);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn compact_flac_header_contains_only_streaminfo_and_audio_offset() {
        let wav_path = temp_path("compact-src", "wav");
        let flac_path = temp_path("compact-src", "flac");
        write_wav_i16(&wav_path, 44100, 2, 1200);
        let status = Command::new("flac")
            .arg("--silent")
            .arg("--force")
            .arg("-o")
            .arg(&flac_path)
            .arg(&wav_path)
            .status();
        let _ = std::fs::remove_file(&wav_path);
        match status {
            Ok(status) if status.success() => {}
            _ => {
                let _ = std::fs::remove_file(&flac_path);
                return;
            }
        }

        let (header, tail_start) =
            build_compact_flac_header(&flac_path).expect("compact FLAC header");
        assert_eq!(&header[..4], b"fLaC");
        assert_eq!(
            header[4], 0x80,
            "STREAMINFO must be the last metadata block"
        );
        assert_eq!(header[4] & 0x7f, 0, "block type must be STREAMINFO");
        assert_eq!(header.len(), 42);
        let file_len = std::fs::metadata(&flac_path).unwrap().len();
        assert!(tail_start > 4 && tail_start < file_len);

        // The compact source still probes and seeks accurately.
        let compact = Some((header, tail_start));
        let parts = open_reader(&flac_path, compact.as_ref()).expect("open compact FLAC");
        assert_eq!(parts.info.sample_rate, 44100);
        assert_eq!(parts.info.channels, 2);
        let _ = std::fs::remove_file(&flac_path);
    }
}
