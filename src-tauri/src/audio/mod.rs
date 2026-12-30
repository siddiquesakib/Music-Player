//! Native audio playback engine: Symphonia decodes FLAC/WAV into a lock-free
//! ring buffer, and CPAL's output callback drains it in the device's native
//! sample format.

pub mod decoder;
pub mod engine;
pub mod output;

use std::fmt;
use std::io::ErrorKind as IoErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use engine::{AudioEngine, EngineHealth, PlaybackDiagnostics, PlaybackState};
pub use output::OutputDevicesSnapshot;

/// Stable categories for audio failures crossing the Tauri IPC boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioErrorKind {
    /// The requested audio file does not exist.
    FileNotFound,
    /// The operating system denied access to the audio file.
    PermissionDenied,
    /// The source file format/codec/channel layout is not supported.
    UnsupportedFormat,
    /// The source file appears malformed or truncated.
    CorruptFile,
    /// Generic decoding/seeking failure.
    DecoderError,
    /// No default output device is available or it disappeared.
    OutputDeviceUnavailable,
    /// The output stream failed or could not be built/started.
    OutputStreamFailed,
    /// The output device cannot render the required native configuration.
    OutputFormatUnsupported,
    /// Audio output callbacks stopped making progress while playing.
    AudioStalled,
    /// The engine is unavailable or the request is invalid for the engine state.
    EngineError,
}

impl AudioErrorKind {
    /// Failures caused by the track/container/decoder. Queue recovery may skip
    /// the entry and try the next eligible track.
    pub fn is_track_specific(self) -> bool {
        matches!(
            self,
            Self::FileNotFound
                | Self::PermissionDenied
                | Self::UnsupportedFormat
                | Self::CorruptFile
                | Self::DecoderError
        )
    }

    /// Failures caused by the output device/stream/engine. Queue recovery must
    /// stop traversal instead of skipping every entry.
    pub fn is_output_or_engine(self) -> bool {
        matches!(
            self,
            Self::OutputDeviceUnavailable
                | Self::OutputStreamFailed
                | Self::OutputFormatUnsupported
                | Self::AudioStalled
                | Self::EngineError
        )
    }

    /// Whether a user-initiated retry may reasonably succeed.
    pub fn default_recoverable(self) -> bool {
        matches!(
            self,
            Self::OutputDeviceUnavailable
                | Self::OutputStreamFailed
                | Self::AudioStalled
                | Self::EngineError
        )
    }
}

/// Structured audio failure returned by Tauri commands and emitted on
/// `player://error`. `message` is suitable for normal UI; `detail` carries
/// optional technical context (OS/CPAL/Symphonia error text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioError {
    pub kind: AudioErrorKind,
    pub message: String,
    #[serde(default)]
    pub playback_id: u64,
    #[serde(default)]
    pub recoverable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default)]
    pub state_revision: u64,
}

impl AudioError {
    pub fn new(kind: AudioErrorKind, message: impl Into<String>, detail: Option<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            playback_id: 0,
            recoverable: kind.default_recoverable(),
            detail,
            state_revision: 0,
        }
    }

    pub fn with_context(mut self, playback_id: u64, state_revision: u64) -> Self {
        self.playback_id = playback_id;
        self.state_revision = state_revision;
        self.recoverable = self.kind.default_recoverable();
        self
    }

    pub fn with_recoverable(mut self, recoverable: bool) -> Self {
        self.recoverable = recoverable;
        self
    }

    pub fn file_not_found(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::FileNotFound, message, detail)
    }

    pub fn permission_denied(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::PermissionDenied, message, detail)
    }

    pub fn unsupported_format(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::UnsupportedFormat, message, detail)
    }

    pub fn corrupt_file(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::CorruptFile, message, detail)
    }

    pub fn decoder_error(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::DecoderError, message, detail)
    }

    pub fn output_device_unavailable(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::OutputDeviceUnavailable, message, detail)
    }

    pub fn output_stream_failed(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::OutputStreamFailed, message, detail)
    }

    pub fn output_format_unsupported(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::OutputFormatUnsupported, message, detail)
    }

    pub fn audio_stalled(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::AudioStalled, message, detail)
    }

    pub fn engine_error(message: impl Into<String>, detail: Option<String>) -> Self {
        Self::new(AudioErrorKind::EngineError, message, detail)
    }

    pub fn no_active_track() -> Self {
        Self::engine_error("No track is loaded.", None).with_recoverable(false)
    }

    pub fn engine_unavailable() -> Self {
        Self::engine_error("The audio engine is not running.", None)
    }

    /// Map an OS file error while opening an audio source. Preserves the raw
    /// OS message in `detail` rather than using it as the user-facing text.
    pub fn from_file_open(path: &Path, err: &std::io::Error) -> Self {
        let detail = Some(format!("{}: {err}", path.display()));
        match err.kind() {
            IoErrorKind::NotFound => Self::file_not_found(
                "The audio file could not be found. It may have been moved or deleted.",
                detail,
            ),
            IoErrorKind::PermissionDenied => Self::permission_denied(
                "Permission was denied while opening the audio file.",
                detail,
            ),
            _ => Self::decoder_error("The audio file could not be opened.", detail),
        }
    }

    /// Map an I/O error encountered while reading/decoding an already-open file.
    pub fn from_io(path: &Path, err: &std::io::Error) -> Self {
        let detail = Some(format!("{}: {err}", path.display()));
        match err.kind() {
            IoErrorKind::NotFound => {
                Self::file_not_found("The audio file could not be found.", detail)
            }
            IoErrorKind::PermissionDenied => Self::permission_denied(
                "Permission was denied while reading the audio file.",
                detail,
            ),
            IoErrorKind::InvalidData | IoErrorKind::UnexpectedEof => Self::corrupt_file(
                "The audio file appears to be corrupted or truncated.",
                detail,
            ),
            _ => Self::decoder_error("The audio file could not be read.", detail),
        }
    }
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for AudioError {}

/// Backwards-compatible internal alias used by decoder/output modules.
pub type EngineError = AudioError;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_error_serializes_with_expected_fields_and_snake_case_kind() {
        let error = AudioError::corrupt_file(
            "The audio file appears to be corrupted.",
            Some("flac: bad frame".to_string()),
        )
        .with_context(7, 12);
        let json = serde_json::to_value(&error).unwrap();
        assert_eq!(json["kind"], "corrupt_file");
        assert_eq!(json["message"], "The audio file appears to be corrupted.");
        assert_eq!(json["playbackId"], 7);
        assert_eq!(json["recoverable"], false);
        assert_eq!(json["detail"], "flac: bad frame");
        assert_eq!(json["stateRevision"], 12);

        let device =
            AudioError::output_device_unavailable("No audio output device is available.", None);
        let json = serde_json::to_value(&device).unwrap();
        assert_eq!(json["kind"], "output_device_unavailable");
        assert_eq!(json["recoverable"], true);
        assert!(json.get("detail").is_none());
    }

    #[test]
    fn error_categories_map_to_track_and_device_sets() {
        assert!(AudioErrorKind::FileNotFound.is_track_specific());
        assert!(AudioErrorKind::PermissionDenied.is_track_specific());
        assert!(AudioErrorKind::UnsupportedFormat.is_track_specific());
        assert!(AudioErrorKind::CorruptFile.is_track_specific());
        assert!(AudioErrorKind::DecoderError.is_track_specific());

        assert!(AudioErrorKind::OutputDeviceUnavailable.is_output_or_engine());
        assert!(AudioErrorKind::OutputStreamFailed.is_output_or_engine());
        assert!(AudioErrorKind::OutputFormatUnsupported.is_output_or_engine());
        assert!(AudioErrorKind::AudioStalled.is_output_or_engine());
        assert!(AudioErrorKind::EngineError.is_output_or_engine());

        assert!(AudioErrorKind::OutputDeviceUnavailable.default_recoverable());
        assert!(AudioErrorKind::OutputStreamFailed.default_recoverable());
        assert!(AudioErrorKind::AudioStalled.default_recoverable());
        assert!(!AudioErrorKind::CorruptFile.default_recoverable());
        assert!(!AudioErrorKind::OutputFormatUnsupported.default_recoverable());

        for kind in [
            AudioErrorKind::FileNotFound,
            AudioErrorKind::PermissionDenied,
            AudioErrorKind::UnsupportedFormat,
            AudioErrorKind::CorruptFile,
            AudioErrorKind::DecoderError,
        ] {
            assert!(kind.is_track_specific());
            assert!(!kind.is_output_or_engine());
        }
    }

    #[test]
    fn io_error_mapping_preserves_os_detail_in_separate_field() {
        let path = Path::new("/music/missing.flac");
        let err = std::io::Error::from(IoErrorKind::NotFound);
        let mapped = AudioError::from_file_open(path, &err);
        assert_eq!(mapped.kind, AudioErrorKind::FileNotFound);
        assert!(!mapped.message.contains("os error"));
        assert!(mapped.detail.unwrap().contains("/music/missing.flac"));

        let err = std::io::Error::from(IoErrorKind::PermissionDenied);
        let mapped = AudioError::from_file_open(path, &err);
        assert_eq!(mapped.kind, AudioErrorKind::PermissionDenied);

        let err = std::io::Error::from(IoErrorKind::InvalidData);
        let mapped = AudioError::from_io(path, &err);
        assert_eq!(mapped.kind, AudioErrorKind::CorruptFile);
    }
}
