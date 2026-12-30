//! Local-only lyrics support: embedded tags first, then deterministic sidecar
//! files in the audio file's own directory. No network access is ever used.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::metadata::{self, EmbeddedLyrics};

/// Maximum local sidecar file size read from disk.
const MAX_SIDECAR_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum number of diagnostic parser messages retained.
const MAX_DIAGNOSTIC_MESSAGES: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LyricsSource {
    UserSynced,
    UserPlain,
    EmbeddedSynced,
    EmbeddedPlain,
    LrcSynced,
    LrcPlain,
    TxtPlain,
    NotFound,
    Invalid,
}

impl Default for LyricsSource {
    fn default() -> Self {
        Self::NotFound
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LyricsCoverageStatus {
    EmbeddedSynced,
    EmbeddedPlain,
    UserSynced,
    UserPlain,
    LocalLrcSynced,
    LocalLrcPlain,
    LocalTxt,
    IdentityMismatch,
    ParseFailed,
    Empty,
    #[default]
    NoLocalLyrics,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    pub time_ms: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsDocument {
    pub source: LyricsSource,
    pub synchronized: bool,
    pub lines: Vec<LyricLine>,
    pub plain_text: Option<String>,
    pub metadata: LyricsMetadata,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Human-readable selected source, without exposing full filesystem paths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_detail: Option<String>,
    /// Per-track manual synchronization adjustment in milliseconds (positive
    /// delays lyric display, negative advances it).
    #[serde(default)]
    pub sync_offset_ms: i64,
    /// Whether a saved/imported local lyrics override exists for this track,
    /// even when a higher-priority source is currently displayed.
    #[serde(default)]
    pub user_lyrics_available: bool,
    /// Stable classification of the local lyrics result for UI diagnostics.
    #[serde(default)]
    pub coverage_status: LyricsCoverageStatus,
    /// Human-readable explanation when no usable lyrics were selected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_reason: Option<String>,
}

/// User-created or user-imported local lyrics persisted in the library DB.
/// Original audio files and embedded lyric tags are never modified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserLyrics {
    pub synchronized: bool,
    pub text: String,
    /// Base name of an imported local file, or `None` for manually edited text.
    pub source_file_name: Option<String>,
}

/// A local `.lrc`/`.txt` file chosen through the native file picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedLyricsFile {
    pub file_name: String,
    pub text: String,
    pub synchronized: bool,
}

impl LyricsDocument {
    pub fn not_found(language: Option<String>) -> Self {
        Self {
            source: LyricsSource::NotFound,
            synchronized: false,
            lines: Vec::new(),
            plain_text: None,
            metadata: LyricsMetadata::default(),
            language,
            source_detail: None,
            sync_offset_ms: 0,
            user_lyrics_available: false,
            coverage_status: LyricsCoverageStatus::NoLocalLyrics,
            status_reason: None,
        }
    }

    pub fn invalid(language: Option<String>) -> Self {
        Self {
            source: LyricsSource::Invalid,
            synchronized: false,
            lines: Vec::new(),
            plain_text: None,
            metadata: LyricsMetadata::default(),
            language,
            source_detail: None,
            sync_offset_ms: 0,
            user_lyrics_available: false,
            coverage_status: LyricsCoverageStatus::NoLocalLyrics,
            status_reason: None,
        }
    }

    #[cfg(test)]
    pub fn has_lyrics(&self) -> bool {
        !self.lines.is_empty()
            || self
                .plain_text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
    }
}

/// Track metadata used only to detect obvious lyric/track identity conflicts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackContext {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub file_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarCandidateDiagnostics {
    pub file_name: String,
    pub format: String,
    pub exact_stem_match: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_reason: Option<String>,
    pub selected: bool,
    pub accepted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub synchronized: bool,
    pub line_count: usize,
    pub timestamped_line_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsDiagnostics {
    pub audio_file_name: Option<String>,
    pub track_title: Option<String>,
    pub track_artist: Option<String>,
    pub embedded_detected: bool,
    pub embedded_types: Vec<String>,
    pub embedded_tags: Vec<String>,
    pub embedded_language: Option<String>,
    pub embedded_errors: Vec<String>,
    pub sidecar_candidates: Vec<SidecarCandidateDiagnostics>,
    pub selected_source: LyricsSource,
    pub selected_detail: Option<String>,
    pub line_count: usize,
    pub timestamped_line_count: usize,
    pub malformed_line_count: usize,
    pub synchronized: bool,
    pub sync_offset_ms: i64,
    pub coverage_status: LyricsCoverageStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage_reason: Option<String>,
    pub selection_reason: String,
    pub user_lyrics_present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_lyrics_source_file_name: Option<String>,
    pub user_lyrics_synchronized: bool,
    pub parse_errors: Vec<String>,
    pub rejected_reasons: Vec<String>,
    pub plain_text_length: usize,
    pub plain_text_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricsResolution {
    pub document: LyricsDocument,
    pub diagnostics: LyricsDiagnostics,
}

/// Result of parsing an LRC text. Either timed `lines` or `plain_text` is
/// populated, never both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedLrc {
    pub lines: Vec<LyricLine>,
    pub plain_text: Option<String>,
    pub metadata: LyricsMetadata,
    pub parse_errors: Vec<String>,
}

fn push_message(list: &mut Vec<String>, message: String) {
    if list.len() >= MAX_DIAGNOSTIC_MESSAGES {
        return;
    }
    if !list.iter().any(|existing| existing == &message) {
        list.push(message);
    }
}

fn parse_digits(raw: &str, min_len: usize, max_len: usize) -> Option<u64> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() < min_len
        || raw.len() > max_len
        || !raw.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    raw.parse().ok()
}

fn fraction_digits_millis(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 3 || !raw.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let padded = format!("{raw:0<3}");
    padded.parse().ok()
}

/// Split a `seconds[.fraction]` or `seconds[,fraction]` field.
fn split_seconds_fraction(raw: &str) -> Option<(&str, Option<&str>)> {
    let raw = raw.trim();
    let (seconds, fraction) = match raw.split_once(['.', ',']) {
        Some((seconds, fraction)) => (seconds, Some(fraction)),
        None => (raw, None),
    };
    let seconds = seconds.trim();
    if seconds.is_empty() || seconds.len() > 2 || !seconds.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((seconds, fraction))
}

/// Parse standard LRC timestamp tags: `[mm:ss]`, `[mm:ss.xx]`, `[mm:ss.xxx]`,
/// `[hh:mm:ss]`, `[hh:mm:ss.xx]`, comma decimal separators, and 1-3 fraction
/// digits. Enhanced-LRC `<...>` inline tags use the same parser.
fn parse_time_tag(content: &str) -> Option<u64> {
    let content = content.trim();
    let parts: Vec<&str> = content.split(':').collect();
    let (hours, minutes, seconds, fraction_raw) = match parts.len() {
        2 => {
            let minutes = parse_digits(parts[0], 1, 3)?;
            let (seconds_raw, fraction) = split_seconds_fraction(parts[1])?;
            let seconds = parse_digits(seconds_raw, 1, 2)?;
            (0u64, minutes, seconds, fraction)
        }
        // Three colon fields are parsed with the standard [hh:mm:ss[.xx]]
        // grammar. Legacy [mm:ss:xx] colon-centisecond tags are inherently
        // ambiguous and are not heuristically guessed.
        3 => {
            let hours = parse_digits(parts[0], 1, 2)?;
            let minutes = parse_digits(parts[1], 1, 2)?;
            let (seconds_raw, fraction) = split_seconds_fraction(parts[2])?;
            let seconds = parse_digits(seconds_raw, 1, 2)?;
            (hours, minutes, seconds, fraction)
        }
        _ => return None,
    };
    if seconds >= 60 || (parts.len() >= 3 && minutes >= 60) {
        return None;
    }
    let millis = match fraction_raw {
        Some(fraction) => fraction_digits_millis(fraction)?,
        None => 0,
    };
    hours
        .checked_mul(3_600_000)?
        .checked_add(minutes.checked_mul(60_000)?)?
        .checked_add(seconds.checked_mul(1_000)?)?
        .checked_add(millis)
}

fn looks_like_time_tag(content: &str) -> bool {
    let mut parts = content.trim().split(':');
    let first = parts.next().unwrap_or("");
    !first.is_empty()
        && first.chars().all(|c| c.is_ascii_digit())
        && parts.all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
        })
}

fn metadata_key(content: &str) -> Option<&str> {
    let (key, _) = content.split_once(':')?;
    let key = key.trim();
    if key.is_empty() || key.len() > 16 {
        return None;
    }
    let lower = key.to_ascii_lowercase();
    let known = matches!(
        lower.as_str(),
        "ar" | "ti" | "al" | "by" | "offset" | "length" | "re" | "ve" | "tool" | "au" | "lr"
    );
    if known {
        Some(key)
    } else {
        None
    }
}

fn strip_enhanced_timestamps(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(open) = rest.find('<') {
        output.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('>') {
            let inner = &after_open[..close];
            if parse_time_tag(inner).is_some() {
                rest = &after_open[close + 1..];
                continue;
            }
        }
        output.push('<');
        rest = after_open;
    }
    output.push_str(rest);
    output
}

fn apply_lrc_metadata(
    content: &str,
    metadata: &mut LyricsMetadata,
    offset_ms: &mut i64,
    offset_present: &mut bool,
    parse_errors: &mut Vec<String>,
    line_no: usize,
) {
    let Some((key, raw_value)) = content.split_once(':') else {
        return;
    };
    let key = key.trim().to_ascii_lowercase();
    let value = raw_value.trim();
    match key.as_str() {
        "ar" => {
            if metadata.artist.is_none() && !value.is_empty() {
                metadata.artist = Some(value.to_string());
            }
        }
        "ti" => {
            if metadata.title.is_none() && !value.is_empty() {
                metadata.title = Some(value.to_string());
            }
        }
        "al" => {
            if metadata.album.is_none() && !value.is_empty() {
                metadata.album = Some(value.to_string());
            }
        }
        "by" => {
            if metadata.by.is_none() && !value.is_empty() {
                metadata.by = Some(value.to_string());
            }
        }
        "offset" => match value.replace('+', "").parse::<i64>() {
            Ok(parsed) => {
                *offset_ms = parsed;
                *offset_present = true;
            }
            Err(_) => push_message(
                parse_errors,
                format!("Line {line_no}: invalid offset value \"{value}\""),
            ),
        },
        _ => {}
    }
}

/// Parse common LRC syntax, including multiple timestamps per line, metadata
/// tags, offsets, malformed lines, Unicode/Bangla text, and plain fallback.
pub fn parse_lrc(raw: &str) -> ParsedLrc {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut metadata = LyricsMetadata::default();
    let mut offset_ms = 0i64;
    let mut offset_present = false;
    let mut timed: Vec<(u64, String)> = Vec::new();
    let mut plain_lines: Vec<String> = Vec::new();
    let mut parse_errors: Vec<String> = Vec::new();

    for (index, raw_line) in text.split('\n').enumerate() {
        let line_no = index + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.trim().is_empty() {
            continue;
        }
        let mut rest = line.trim_start();
        let mut times: Vec<u64> = Vec::new();
        let mut consumed_tag = false;
        let mut line_malformed = false;
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                push_message(
                    &mut parse_errors,
                    format!("Line {line_no}: unterminated bracket tag"),
                );
                line_malformed = true;
                break;
            };
            let content = &rest[1..end];
            if let Some(time_ms) = parse_time_tag(content) {
                times.push(time_ms);
                consumed_tag = true;
                rest = rest[end + 1..].trim_start();
            } else if metadata_key(content).is_some() {
                apply_lrc_metadata(
                    content,
                    &mut metadata,
                    &mut offset_ms,
                    &mut offset_present,
                    &mut parse_errors,
                    line_no,
                );
                consumed_tag = true;
                rest = rest[end + 1..].trim_start();
            } else if looks_like_time_tag(content) {
                push_message(
                    &mut parse_errors,
                    format!("Line {line_no}: invalid timestamp [{content}]"),
                );
                consumed_tag = true;
                rest = rest[end + 1..].trim_start();
            } else {
                break;
            }
        }

        if line_malformed {
            continue;
        }
        if !times.is_empty() {
            let lyric_text = strip_enhanced_timestamps(rest.trim_end());
            let lyric_text = lyric_text.trim().to_string();
            // Blank timestamp markers are common valid LRC interlude markers.
            // Skip them without emitting a parse error or a blank active line.
            if !lyric_text.is_empty() {
                for time_ms in times {
                    timed.push((time_ms, lyric_text.clone()));
                }
            }
            continue;
        }
        if consumed_tag {
            continue;
        }
        plain_lines.push(line.trim_end().to_string());
    }

    if !timed.is_empty() {
        let mut lines: Vec<LyricLine> = timed
            .into_iter()
            .map(|(time_ms, text)| LyricLine {
                time_ms: Some(((time_ms as i64) + offset_ms).max(0) as u64),
                text,
            })
            .collect();
        lines.sort_by_key(|line| line.time_ms.unwrap_or(0));
        if offset_present {
            metadata.offset_ms = Some(offset_ms);
        }
        ParsedLrc {
            lines,
            plain_text: None,
            metadata,
            parse_errors,
        }
    } else {
        let plain = plain_lines.join("\n");
        let plain = plain.trim_matches('\n').trim().to_string();
        ParsedLrc {
            lines: Vec::new(),
            plain_text: (!plain.is_empty()).then_some(plain),
            metadata,
            parse_errors,
        }
    }
}

// ---------------------------------------------------------------------------
// Identity validation
// ---------------------------------------------------------------------------

fn normalize_identity(value: &str) -> String {
    let mut output = String::new();
    let mut previous_space = true;
    for ch in value.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            output.push(ch);
            previous_space = false;
        } else if !previous_space {
            output.push(' ');
            previous_space = true;
        }
    }
    output.trim().to_string()
}

fn strip_featured(normalized: &str) -> String {
    let mut kept = Vec::new();
    for token in normalized.split_whitespace() {
        if matches!(token, "feat" | "ft" | "featuring") {
            break;
        }
        kept.push(token);
    }
    kept.join(" ")
}

const VERSION_MARKERS: &[&str] = &[
    "acoustic",
    "cover",
    "demo",
    "edit",
    "extended",
    "female",
    "instrumental",
    "karaoke",
    "live",
    "lofi",
    "male",
    "mix",
    "orchestral",
    "radio",
    "remix",
    "remixed",
    "reverb",
    "slowed",
    "sped",
    "unplugged",
    "version",
];

fn version_markers(normalized: &str) -> BTreeSet<&'static str> {
    normalized
        .split_whitespace()
        .filter_map(|token| {
            VERSION_MARKERS
                .iter()
                .copied()
                .find(|marker| *marker == token)
        })
        .collect()
}

fn contains_phrase(haystack: &str, needle: &str) -> bool {
    if haystack == needle {
        return true;
    }
    if haystack.starts_with(&format!("{needle} ")) {
        return true;
    }
    if haystack.ends_with(&format!(" {needle}")) {
        return true;
    }
    haystack.contains(&format!(" {needle} "))
}

fn is_allowed_title_extra(token: &str) -> bool {
    if token.len() == 4 && token.bytes().all(|byte| byte.is_ascii_digit()) {
        return true;
    }
    HARMLESS_RELEASE_TOKENS.contains(&token)
        || VERSION_MARKERS.contains(&token)
        || matches!(
            token,
            "single"
                | "album"
                | "track"
                | "from"
                | "movie"
                | "film"
                | "soundtrack"
                | "original"
                | "ost"
        )
}

fn is_blocking_title_extra(token: &str) -> bool {
    matches!(
        token,
        "part" | "pt" | "vol" | "volume" | "chapter" | "no" | "number"
    )
}

fn token_phrase_position(haystack: &[&str], needle: &[&str]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .find(|&index| haystack[index..index + needle.len()] == *needle)
}

fn titles_compatible(track_title: &str, lyric_title: &str) -> bool {
    let track = strip_featured(&normalize_identity(track_title));
    let lyric = strip_featured(&normalize_identity(lyric_title));
    if track.is_empty() || lyric.is_empty() {
        return true;
    }
    if track == lyric {
        return true;
    }
    let track_markers = version_markers(&track);
    let lyric_markers = version_markers(&lyric);
    // Conflicting explicit version markers (e.g. "Male Version" vs
    // "Female Version") indicate different recordings, but a lyric header
    // naming a version of the same base title (e.g. "[ti:Song (Male Version)]"
    // for "Song") must remain usable.
    if !track_markers.is_empty() && !lyric_markers.is_empty() && track_markers != lyric_markers {
        return false;
    }
    let track_tokens: Vec<&str> = track.split_whitespace().collect();
    let lyric_tokens: Vec<&str> = lyric.split_whitespace().collect();
    let (shorter, longer) = if track_tokens.len() <= lyric_tokens.len() {
        (&track_tokens, &lyric_tokens)
    } else {
        (&lyric_tokens, &track_tokens)
    };
    if shorter.join(" ").chars().count() < 3 {
        return false;
    }
    let Some(position) = token_phrase_position(longer, shorter) else {
        return false;
    };
    let before = &longer[..position];
    let after = &longer[position + shorter.len()..];
    let extras: Vec<&str> = before.iter().chain(after.iter()).copied().collect();
    if extras.is_empty() {
        return true;
    }
    if extras.iter().all(|token| is_allowed_title_extra(token)) {
        return true;
    }
    // A prefix base title with a short version suffix (including named
    // versions such as "Taylor's Version") is accepted, but arbitrary
    // surrounding words that change the title are not.
    position == 0
        && !after.is_empty()
        && after.last() == Some(&"version")
        && extras.len() <= 4
        && !extras.iter().any(|token| is_blocking_title_extra(token))
}

fn artists_compatible(track_artist: &str, lyric_artist: &str) -> bool {
    let track = strip_featured(&normalize_identity(track_artist));
    let lyric = strip_featured(&normalize_identity(lyric_artist));
    if track.is_empty() || lyric.is_empty() || track == lyric {
        return true;
    }
    contains_phrase(&track, &lyric) || contains_phrase(&lyric, &track)
}

fn validate_identity(metadata: &LyricsMetadata, context: &TrackContext) -> Result<(), String> {
    if let (Some(lyric_title), Some(track_title)) =
        (metadata.title.as_deref(), context.title.as_deref())
    {
        if !titles_compatible(track_title, lyric_title) {
            return Err(format!(
                "lyrics title \"{lyric_title}\" does not match track title \"{track_title}\""
            ));
        }
    }
    if let (Some(lyric_artist), Some(track_artist)) =
        (metadata.artist.as_deref(), context.artist.as_deref())
    {
        if !artists_compatible(track_artist, lyric_artist) {
            return Err(format!(
                "lyrics artist \"{lyric_artist}\" does not match track artist \"{track_artist}\""
            ));
        }
    }
    Ok(())
}

fn validate_plain_content(text: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("lyrics text is empty".to_string());
    }
    if !trimmed.chars().any(char::is_alphabetic) {
        return Err("lyrics text contains no readable lyric characters".to_string());
    }
    Ok(())
}

fn count_plain_lines(text: &str) -> usize {
    text.lines().filter(|line| !line.trim().is_empty()).count()
}

fn reason_is_identity_mismatch(message: &str) -> bool {
    message.to_lowercase().contains("does not match")
}

fn reason_is_empty(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("is empty")
        || lower.contains("are empty")
        || lower.contains("empty or unreadable")
        || lower.contains("contains no lyric text")
        || lower.contains("no lyric text")
}

fn reason_is_parse_failure(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("invalid timestamp")
        || lower.contains("invalid offset")
        || lower.contains("unterminated")
        || lower.contains("malformed")
        || lower.contains("truncated")
        || lower.contains("unsupported")
        || lower.contains("exceeds")
        || lower.contains("cannot read")
        || lower.contains("not a regular")
        || lower.contains("too short")
        || lower.contains("unreadable")
        || lower.contains("no readable lyric")
        || lower.contains("parse")
}

fn classify_coverage(
    source: LyricsSource,
    rejected_reasons: &[String],
    parse_errors: &[String],
    embedded_errors: &[String],
) -> (LyricsCoverageStatus, Option<String>) {
    match source {
        LyricsSource::EmbeddedSynced => (LyricsCoverageStatus::EmbeddedSynced, None),
        LyricsSource::EmbeddedPlain => (LyricsCoverageStatus::EmbeddedPlain, None),
        LyricsSource::UserSynced => (LyricsCoverageStatus::UserSynced, None),
        LyricsSource::UserPlain => (LyricsCoverageStatus::UserPlain, None),
        LyricsSource::LrcSynced => (LyricsCoverageStatus::LocalLrcSynced, None),
        LyricsSource::LrcPlain => (LyricsCoverageStatus::LocalLrcPlain, None),
        LyricsSource::TxtPlain => (LyricsCoverageStatus::LocalTxt, None),
        LyricsSource::NotFound => (LyricsCoverageStatus::NoLocalLyrics, None),
        LyricsSource::Invalid => {
            if let Some(reason) = rejected_reasons
                .iter()
                .find(|message| reason_is_identity_mismatch(message))
            {
                return (LyricsCoverageStatus::IdentityMismatch, Some(reason.clone()));
            }
            if let Some(error) = parse_errors.first() {
                return (LyricsCoverageStatus::ParseFailed, Some(error.clone()));
            }
            if let Some(reason) = embedded_errors
                .iter()
                .chain(rejected_reasons.iter())
                .find(|message| reason_is_empty(message))
            {
                return (LyricsCoverageStatus::Empty, Some(reason.clone()));
            }
            if let Some(reason) = embedded_errors
                .iter()
                .chain(rejected_reasons.iter())
                .find(|message| reason_is_parse_failure(message))
            {
                return (LyricsCoverageStatus::ParseFailed, Some(reason.clone()));
            }
            if let Some(error) = embedded_errors.first() {
                return (LyricsCoverageStatus::ParseFailed, Some(error.clone()));
            }
            if let Some(reason) = rejected_reasons.first() {
                return (LyricsCoverageStatus::ParseFailed, Some(reason.clone()));
            }
            (
                LyricsCoverageStatus::ParseFailed,
                Some("Local lyrics could not be used.".to_string()),
            )
        }
    }
}

fn selection_reason_for(source: LyricsSource, coverage_reason: Option<&str>) -> String {
    match source {
        LyricsSource::EmbeddedSynced => "Priority 1: embedded synchronized lyrics".to_string(),
        LyricsSource::UserSynced => {
            "Priority 2: user-imported synchronized lyrics; no embedded synchronized lyrics were selected"
                .to_string()
        }
        LyricsSource::LrcSynced => {
            "Priority 3: same-folder .lrc synchronized lyrics; no higher-priority synchronized source was selected"
                .to_string()
        }
        LyricsSource::EmbeddedPlain => {
            "Priority 4: embedded plain lyrics; no synchronized lyrics were available".to_string()
        }
        LyricsSource::UserPlain => {
            "Priority 5: user-imported plain lyrics; no higher-priority source was available"
                .to_string()
        }
        LyricsSource::LrcPlain => {
            "Priority 6: same-folder .lrc plain lyrics".to_string()
        }
        LyricsSource::TxtPlain => {
            "Priority 7: same-folder .txt plain lyrics".to_string()
        }
        LyricsSource::Invalid => match coverage_reason {
            Some(reason) => format!("No usable local lyrics: {reason}"),
            None => "No usable local lyrics were selected".to_string(),
        },
        LyricsSource::NotFound => {
            "No embedded lyrics or same-folder .lrc/.txt lyrics were found".to_string()
        }
    }
}

// ---------------------------------------------------------------------------
// Sidecar discovery and parsing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidecarFormat {
    Lrc,
    Txt,
}

impl SidecarFormat {
    fn label(self) -> &'static str {
        match self {
            Self::Lrc => "lrc",
            Self::Txt => "txt",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Lrc => 0,
            Self::Txt => 1,
        }
    }
}

#[derive(Debug, Clone)]
struct SidecarFile {
    path: PathBuf,
    file_name: String,
    format: SidecarFormat,
    exact_stem: bool,
    match_reason: String,
}

#[derive(Debug, Clone)]
struct SidecarResult {
    file: SidecarFile,
    accepted: bool,
    reason: Option<String>,
    synchronized: bool,
    line_count: usize,
    timestamped_line_count: usize,
    parsed: Option<ParsedLrc>,
    plain_text: Option<String>,
    parse_errors: Vec<String>,
}

/// Allow a same-directory sidecar whose stem includes the audio stem as a
/// whole phrase (e.g. `Song (Male Version).lrc` for `Song.flac`), but only
/// when the audio stem is long enough to be distinctive. Short stems like
/// `Song` would otherwise match unrelated files such as `Other Song.lrc`.
fn stem_contains_phrase(haystack: &str, needle: &str) -> bool {
    let needle_len = needle.chars().count();
    let haystack_len = haystack.chars().count();
    if needle_len < 10 || haystack == needle || haystack_len > needle_len + 48 {
        return false;
    }
    let is_boundary = |ch: char| !ch.is_alphanumeric();
    for (start, _) in haystack.match_indices(needle) {
        let before_ok = start == 0
            || haystack[..start]
                .chars()
                .next_back()
                .is_some_and(is_boundary);
        let end = start + needle.len();
        let after_ok =
            end == haystack.len() || haystack[end..].chars().next().is_some_and(is_boundary);
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

const HARMLESS_RELEASE_TOKENS: &[&str] = &[
    "remaster",
    "remastered",
    "remastering",
    "deluxe",
    "explicit",
    "clean",
    "bonus",
    "anniversary",
    "expanded",
    "special",
    "collector",
    "collectors",
    "edition",
    "digital",
    "hd",
    "hq",
];

const CONFLICTING_VERSION_TOKENS: &[&str] = &[
    "live",
    "remix",
    "remixed",
    "acoustic",
    "male",
    "female",
    "instrumental",
    "demo",
    "cover",
    "karaoke",
    "extended",
    "edit",
    "radio",
    "slowed",
    "sped",
    "lofi",
    "orchestral",
    "unplugged",
    "reverb",
    "mix",
    "part",
    "pt",
    "vol",
    "volume",
    "chapter",
    "no",
    "number",
];

fn normalized_stem(value: &str) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, '-' | '_' | '–' | '—'))
        .trim()
        .to_lowercase()
}

fn decoration_tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|token| {
            token
                .trim_matches(|ch: char| !ch.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|token| !token.is_empty())
        .collect()
}

fn is_harmless_decoration(text: &str) -> bool {
    let tokens = decoration_tokens(text);
    if tokens.is_empty() {
        return false;
    }
    if tokens
        .iter()
        .any(|token| CONFLICTING_VERSION_TOKENS.contains(&token.as_str()))
    {
        return false;
    }
    tokens
        .iter()
        .any(|token| HARMLESS_RELEASE_TOKENS.contains(&token.as_str()))
}

fn earliest_bracket(text: &str) -> Option<(usize, char, char)> {
    let mut best: Option<(usize, char, char)> = None;
    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
        if let Some(index) = text.find(open) {
            if best.is_none_or(|(best_index, _, _)| index < best_index) {
                best = Some((index, open, close));
            }
        }
    }
    best
}

fn strip_harmless_brackets(stem: &str) -> String {
    let mut output = String::new();
    let mut rest = stem;
    while let Some((index, open, close)) = earliest_bracket(rest) {
        output.push_str(&rest[..index]);
        let after_open = &rest[index + 1..];
        if let Some(end) = after_open.find(close) {
            let content = &after_open[..end];
            if !is_harmless_decoration(content) {
                output.push(open);
                output.push_str(content);
                output.push(close);
            }
            rest = &after_open[end + 1..];
        } else {
            output.push(open);
            rest = after_open;
        }
    }
    output.push_str(rest);
    normalized_stem(&output)
}

fn strip_trailing_harmless_segments(stem: &str) -> String {
    let mut current = normalized_stem(stem);
    loop {
        let mut best: Option<(usize, usize)> = None;
        for delimiter in [" - ", " – ", " — "] {
            if let Some(index) = current.rfind(delimiter) {
                if best.is_none_or(|(best_index, _)| index > best_index) {
                    best = Some((index, delimiter.len()));
                }
            }
        }
        let Some((index, delimiter_len)) = best else {
            break;
        };
        let prefix = current[..index].trim_end();
        let suffix = current[index + delimiter_len..].trim();
        if prefix.is_empty() || !is_harmless_decoration(suffix) {
            break;
        }
        current = normalized_stem(prefix);
    }
    current
}

fn strip_leading_track_number(stem: &str) -> Option<String> {
    let mut current = stem.trim().to_string();
    let mut changed = false;
    for _ in 0..2 {
        let mut digit_count = 0usize;
        let mut index = 0usize;
        for ch in current.chars() {
            if ch.is_ascii_digit() {
                digit_count += 1;
                if digit_count > 3 {
                    break;
                }
                index += ch.len_utf8();
            } else {
                break;
            }
        }
        if digit_count == 0 || digit_count > 3 {
            break;
        }
        let mut rest = &current[index..];
        rest = rest.trim_start();
        let Some(first) = rest.chars().next() else {
            break;
        };
        if !matches!(first, '.' | '-' | '_' | ')' | ']') {
            break;
        }
        let after_separator = &rest[first.len_utf8()..];
        let next = after_separator
            .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '.' | '-' | '_'));
        if next.is_empty() {
            break;
        }
        current = next.to_string();
        changed = true;
    }
    changed.then_some(current)
}

fn split_artist_suffixes(stem: &str) -> Vec<String> {
    let mut suffixes = Vec::new();
    for delimiter in [" - ", " – ", " — "] {
        let mut offset = 0usize;
        while offset < stem.len() {
            let Some(position) = stem[offset..].find(delimiter) else {
                break;
            };
            let absolute = offset + position;
            let suffix = normalized_stem(&stem[absolute + delimiter.len()..]);
            if !suffix.is_empty() && !suffixes.contains(&suffix) {
                suffixes.push(suffix);
            }
            offset = absolute + delimiter.len();
        }
    }
    suffixes
}

fn add_stem_variant(output: &mut Vec<String>, value: &str) {
    let normalized = normalized_stem(value);
    if normalized.chars().count() >= 2 && !output.contains(&normalized) {
        output.push(normalized);
    }
}

fn collect_release_aliases(value: &str, include_artist: bool, output: &mut Vec<String>) {
    let normalized = normalized_stem(value);
    if normalized.is_empty() {
        return;
    }
    let bracketed = strip_harmless_brackets(&normalized);
    let trailing = strip_trailing_harmless_segments(&bracketed);
    let mut bases: Vec<&str> = Vec::new();
    for base in [&normalized, &bracketed, &trailing] {
        let slice = base.as_str();
        if !bases.contains(&slice) {
            bases.push(slice);
        }
    }
    for base in &bases {
        add_stem_variant(output, base);
    }
    if include_artist {
        for base in &bases {
            for suffix in split_artist_suffixes(base) {
                add_stem_variant(output, &suffix);
                let suffix_bracketed = strip_harmless_brackets(&suffix);
                add_stem_variant(output, &suffix_bracketed);
                let suffix_trailing = strip_trailing_harmless_segments(&suffix_bracketed);
                add_stem_variant(output, &suffix_trailing);
            }
        }
    }
}

fn audio_stem_aliases(audio_stem: &str) -> Vec<String> {
    let normalized = normalized_stem(audio_stem);
    let mut aliases = Vec::new();
    collect_release_aliases(&normalized, true, &mut aliases);
    if let Some(trimmed) = strip_leading_track_number(&normalized) {
        collect_release_aliases(&trimmed, true, &mut aliases);
    }
    aliases
}

fn sidecar_variant_aliases(sidecar_stem: &str) -> Vec<String> {
    let normalized = normalized_stem(sidecar_stem);
    let mut aliases = Vec::new();
    collect_release_aliases(&normalized, false, &mut aliases);
    if let Some(trimmed) = strip_leading_track_number(&normalized) {
        collect_release_aliases(&trimmed, false, &mut aliases);
    }
    aliases
}

fn audio_matches_sidecar(audio_stem: &str, sidecar_stem: &str) -> Option<&'static str> {
    let audio_norm = normalized_stem(audio_stem);
    let sidecar_norm = normalized_stem(sidecar_stem);
    if audio_norm == sidecar_norm {
        return Some(if audio_stem == sidecar_stem {
            "exact filename stem"
        } else {
            "case-insensitive filename stem"
        });
    }
    if audio_stem_aliases(audio_stem).contains(&sidecar_norm) {
        let bracketed = strip_harmless_brackets(&audio_norm);
        let trailing = strip_trailing_harmless_segments(&bracketed);
        if bracketed == sidecar_norm || trailing == sidecar_norm {
            return Some("release-decoration suffix removed");
        }
        if let Some(trimmed) = strip_leading_track_number(&audio_norm) {
            let trimmed_norm = normalized_stem(&trimmed);
            let trimmed_bracketed = strip_harmless_brackets(&trimmed_norm);
            let trimmed_trailing = strip_trailing_harmless_segments(&trimmed_bracketed);
            if trimmed_norm == sidecar_norm
                || trimmed_bracketed == sidecar_norm
                || trimmed_trailing == sidecar_norm
            {
                return Some("leading track number removed");
            }
        }
        return Some("artist-prefix or filename alias");
    }
    if sidecar_variant_aliases(sidecar_stem)
        .iter()
        .any(|alias| alias == &audio_norm)
    {
        return Some("lyrics filename has a release or track-number decoration");
    }
    if audio_norm.chars().count() >= 10 && stem_contains_phrase(&sidecar_norm, &audio_norm) {
        return Some("long filename phrase match");
    }
    None
}

fn match_sidecar_to_audio(
    audio_stem: &str,
    sidecar_stem: &str,
    all_audio_stems: &[String],
) -> Option<(bool, &'static str)> {
    if all_audio_stems.iter().any(|stem| stem == sidecar_stem) {
        if audio_stem == sidecar_stem {
            return Some((true, "exact filename stem"));
        }
        return None;
    }
    let sidecar_norm = normalized_stem(sidecar_stem);
    if all_audio_stems
        .iter()
        .any(|stem| normalized_stem(stem) == sidecar_norm)
    {
        if normalized_stem(audio_stem) == sidecar_norm {
            return Some((false, "case-insensitive filename stem"));
        }
        return None;
    }

    let mut matching_stems: Vec<&String> = Vec::new();
    let mut reason = None;
    for stem in all_audio_stems {
        if let Some(matched) = audio_matches_sidecar(stem, sidecar_stem) {
            matching_stems.push(stem);
            if stem == audio_stem {
                reason = Some(matched);
            }
        }
    }
    if matching_stems.len() == 1 && matching_stems[0] == audio_stem {
        Some((false, reason.unwrap_or("filename alias")))
    } else {
        None
    }
}

fn discover_sidecars(audio_path: &Path) -> Vec<SidecarFile> {
    let Some(parent) = audio_path.parent() else {
        return Vec::new();
    };
    let Some(audio_stem) = audio_path.file_stem().and_then(|stem| stem.to_str()) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };

    let mut all_audio_stems = Vec::new();
    let mut candidate_files = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // Do not follow symlinks: sidecars and audio stems must be regular
        // files in the same directory, never links pointing elsewhere.
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
            continue;
        };
        let extension = extension.to_ascii_lowercase();
        let Some(stem) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        if extension == "flac" || extension == "wav" {
            all_audio_stems.push(stem);
            continue;
        }
        let format = match extension.as_str() {
            "lrc" => SidecarFormat::Lrc,
            "txt" => SidecarFormat::Txt,
            _ => continue,
        };
        let Some(file_name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        candidate_files.push((path, file_name, stem, format));
    }

    let mut files = Vec::new();
    for (path, file_name, stem, format) in candidate_files {
        let Some((exact_stem, match_reason)) =
            match_sidecar_to_audio(audio_stem, &stem, &all_audio_stems)
        else {
            continue;
        };
        files.push(SidecarFile {
            path,
            file_name,
            format,
            exact_stem,
            match_reason: match_reason.to_string(),
        });
    }
    files.sort_by(|a, b| {
        (
            !a.exact_stem,
            a.format.rank(),
            a.file_name.to_lowercase(),
            a.file_name.as_str(),
        )
            .cmp(&(
                !b.exact_stem,
                b.format.rank(),
                b.file_name.to_lowercase(),
                b.file_name.as_str(),
            ))
    });
    files
}

pub(crate) fn sidecar_cache_stamps(audio_path: &Path) -> Vec<(String, u64, u128)> {
    discover_sidecars(audio_path)
        .into_iter()
        .filter_map(|file| {
            let metadata = fs::metadata(&file.path).ok()?;
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            Some((file.file_name, metadata.len(), modified))
        })
        .collect()
}

fn read_sidecar_text(path: &Path) -> Result<String, String> {
    let metadata = fs::metadata(path).map_err(|err| format!("cannot inspect file: {err}"))?;
    if !metadata.is_file() {
        return Err("not a regular file".to_string());
    }
    if metadata.len() == 0 {
        return Err("file is empty".to_string());
    }
    if metadata.len() > MAX_SIDECAR_BYTES {
        return Err(format!(
            "file exceeds the {} byte sidecar limit",
            MAX_SIDECAR_BYTES
        ));
    }
    let bytes = fs::read(path).map_err(|err| format!("cannot read file: {err}"))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

fn process_sidecar(file: &SidecarFile, context: &TrackContext) -> SidecarResult {
    let mut result = SidecarResult {
        file: file.clone(),
        accepted: false,
        reason: None,
        synchronized: false,
        line_count: 0,
        timestamped_line_count: 0,
        parsed: None,
        plain_text: None,
        parse_errors: Vec::new(),
    };
    let text = match read_sidecar_text(&file.path) {
        Ok(text) => text,
        Err(reason) => {
            result.reason = Some(reason);
            return result;
        }
    };

    match file.format {
        SidecarFormat::Lrc => {
            let parsed = parse_lrc(&text);
            result.parse_errors = parsed.parse_errors.clone();
            if !parsed.lines.is_empty() {
                match validate_identity(&parsed.metadata, context) {
                    Err(reason) => result.reason = Some(reason),
                    Ok(()) => {
                        result.accepted = true;
                        result.synchronized = true;
                        result.line_count = parsed.lines.len();
                        result.timestamped_line_count = parsed.lines.len();
                        result.parsed = Some(parsed);
                    }
                }
            } else if let Some(plain) = parsed.plain_text.clone() {
                if let Some(error) = parsed.parse_errors.first() {
                    result.reason =
                        Some(format!("LRC contains malformed timestamp lines: {error}"));
                } else {
                    match validate_identity(&parsed.metadata, context) {
                        Err(reason) => result.reason = Some(reason),
                        Ok(()) => match validate_plain_content(&plain) {
                            Err(reason) => result.reason = Some(reason),
                            Ok(()) => {
                                result.accepted = true;
                                result.line_count = count_plain_lines(&plain);
                                result.plain_text = Some(plain);
                                result.parsed = Some(parsed);
                            }
                        },
                    }
                }
            } else {
                result.reason = Some("LRC contains no lyric text after parsing".to_string());
            }
        }
        SidecarFormat::Txt => {
            let trimmed = text.trim();
            match validate_plain_content(trimmed) {
                Err(reason) => result.reason = Some(reason),
                Ok(()) => {
                    result.accepted = true;
                    let plain = trimmed.to_string();
                    result.line_count = count_plain_lines(&plain);
                    result.plain_text = Some(plain);
                }
            }
        }
    }
    result
}

// ---------------------------------------------------------------------------
// Sources and selection
// ---------------------------------------------------------------------------

fn synced_document(
    source: LyricsSource,
    lines: Vec<LyricLine>,
    metadata: LyricsMetadata,
    language: Option<String>,
    source_detail: String,
) -> LyricsDocument {
    LyricsDocument {
        source,
        synchronized: true,
        lines,
        plain_text: None,
        metadata,
        language,
        source_detail: Some(source_detail),
        sync_offset_ms: 0,
        user_lyrics_available: false,
        coverage_status: LyricsCoverageStatus::NoLocalLyrics,
        status_reason: None,
    }
}

fn plain_document(
    source: LyricsSource,
    text: String,
    metadata: LyricsMetadata,
    language: Option<String>,
    source_detail: String,
) -> LyricsDocument {
    LyricsDocument {
        source,
        synchronized: false,
        lines: Vec::new(),
        plain_text: Some(text),
        metadata,
        language,
        source_detail: Some(source_detail),
        sync_offset_ms: 0,
        user_lyrics_available: false,
        coverage_status: LyricsCoverageStatus::NoLocalLyrics,
        status_reason: None,
    }
}

struct EmbeddedAnalysis {
    pre_timed: Option<(Vec<LyricLine>, LyricsMetadata, String)>,
    synced: Option<(Vec<LyricLine>, LyricsMetadata, String)>,
    plain: Option<(String, LyricsMetadata, String)>,
    parse_errors: Vec<String>,
    rejected: Vec<String>,
}

fn analyze_embedded(embedded: &EmbeddedLyrics, context: &TrackContext) -> EmbeddedAnalysis {
    let mut analysis = EmbeddedAnalysis {
        pre_timed: None,
        synced: None,
        plain: None,
        parse_errors: Vec::new(),
        rejected: Vec::new(),
    };

    if !embedded.timed_lines.is_empty() {
        let mut lines: Vec<LyricLine> = embedded
            .timed_lines
            .iter()
            .map(|line| LyricLine {
                time_ms: Some(line.time_ms),
                text: line.text.clone(),
            })
            .collect();
        lines.sort_by_key(|line| line.time_ms.unwrap_or(0));
        let tag = embedded
            .timed_lines_tag
            .clone()
            .unwrap_or_else(|| "SYLT".to_string());
        analysis.pre_timed = Some((
            lines,
            LyricsMetadata::default(),
            format!("Embedded tag {tag}"),
        ));
    }

    for candidate in embedded.synced.iter().chain(embedded.unsynced.iter()) {
        let parsed = parse_lrc(&candidate.text);
        for error in &parsed.parse_errors {
            push_message(
                &mut analysis.parse_errors,
                format!("Embedded {}: {error}", candidate.tag),
            );
        }
        if !parsed.lines.is_empty() {
            match validate_identity(&parsed.metadata, context) {
                Ok(()) => {
                    if analysis.synced.is_none() {
                        analysis.synced = Some((
                            parsed.lines.clone(),
                            parsed.metadata.clone(),
                            format!("Embedded tag {}", candidate.tag),
                        ));
                    }
                }
                Err(reason) => push_message(
                    &mut analysis.rejected,
                    format!("Embedded tag {}: {reason}", candidate.tag),
                ),
            }
            continue;
        }
        if let Some(plain) = parsed.plain_text.clone() {
            if let Some(error) = parsed.parse_errors.first() {
                push_message(
                    &mut analysis.rejected,
                    format!("Embedded tag {}: malformed LRC: {error}", candidate.tag),
                );
            } else {
                match validate_identity(&parsed.metadata, context) {
                    Ok(()) => match validate_plain_content(&plain) {
                        Ok(()) => {
                            if analysis.plain.is_none() {
                                analysis.plain = Some((
                                    plain,
                                    parsed.metadata.clone(),
                                    format!("Embedded tag {}", candidate.tag),
                                ));
                            }
                        }
                        Err(reason) => push_message(
                            &mut analysis.rejected,
                            format!("Embedded tag {}: {reason}", candidate.tag),
                        ),
                    },
                    Err(reason) => push_message(
                        &mut analysis.rejected,
                        format!("Embedded tag {}: {reason}", candidate.tag),
                    ),
                }
            }
        } else {
            push_message(
                &mut analysis.rejected,
                format!(
                    "Embedded tag {}: contains no readable lyric text",
                    candidate.tag
                ),
            );
        }
    }
    analysis
}

#[cfg(test)]
fn resolve_with_embedded(
    audio_path: &Path,
    embedded: EmbeddedLyrics,
    context: &TrackContext,
) -> LyricsResolution {
    resolve_with_embedded_user(audio_path, embedded, context, None)
}

fn resolve_with_embedded_user(
    audio_path: &Path,
    embedded: EmbeddedLyrics,
    context: &TrackContext,
    user_lyrics: Option<&UserLyrics>,
) -> LyricsResolution {
    let analysis = analyze_embedded(&embedded, context);
    let sidecar_results: Vec<SidecarResult> = discover_sidecars(audio_path)
        .iter()
        .map(|file| process_sidecar(file, context))
        .collect();
    let language = embedded.language.clone();

    let user_synced_doc = user_lyrics.and_then(|user| {
        if !user.synchronized {
            return None;
        }
        user_document(user, language.clone()).filter(|doc| doc.synchronized)
    });
    let user_plain_doc = if user_synced_doc.is_some() {
        None
    } else {
        user_lyrics.and_then(|user| {
            let text = user.text.trim();
            if validate_plain_content(text).is_err() {
                return None;
            }
            let metadata = parse_lrc(&user.text).metadata;
            Some(plain_document(
                LyricsSource::UserPlain,
                text.to_string(),
                metadata,
                language.clone(),
                user_detail(user),
            ))
        })
    };
    let user_invalid =
        user_lyrics.is_some() && user_synced_doc.is_none() && user_plain_doc.is_none();

    let mut selected_sidecar: Option<usize> = None;
    let mut document: Option<LyricsDocument> = None;

    // 1. Embedded synchronized lyrics.
    if let Some((lines, metadata, detail)) = analysis.pre_timed.as_ref() {
        document = Some(synced_document(
            LyricsSource::EmbeddedSynced,
            lines.clone(),
            metadata.clone(),
            language.clone(),
            detail.clone(),
        ));
    }
    if document.is_none() {
        if let Some((lines, metadata, detail)) = analysis.synced.as_ref() {
            document = Some(synced_document(
                LyricsSource::EmbeddedSynced,
                lines.clone(),
                metadata.clone(),
                language.clone(),
                detail.clone(),
            ));
        }
    }

    // 2. User-imported synchronized lyrics.
    if document.is_none() {
        if let Some(user_doc) = user_synced_doc.clone() {
            document = Some(user_doc);
        }
    }

    // 3. Synchronized local LRC.
    if document.is_none() {
        if let Some((index, result)) = sidecar_results.iter().enumerate().find(|(_, result)| {
            result.accepted
                && result.synchronized
                && result.file.format == SidecarFormat::Lrc
                && result.parsed.is_some()
        }) {
            selected_sidecar = Some(index);
            let parsed = result.parsed.as_ref().expect("checked parsed");
            document = Some(synced_document(
                LyricsSource::LrcSynced,
                parsed.lines.clone(),
                parsed.metadata.clone(),
                language.clone(),
                format!("Local file {}", result.file.file_name),
            ));
        }
    }

    // 4. Embedded plain-text lyrics.
    if document.is_none() {
        if let Some((plain, metadata, detail)) = analysis.plain.as_ref() {
            document = Some(plain_document(
                LyricsSource::EmbeddedPlain,
                plain.clone(),
                metadata.clone(),
                language.clone(),
                detail.clone(),
            ));
        }
    }

    // 5. User-imported plain-text lyrics.
    if document.is_none() {
        if let Some(user_doc) = user_plain_doc.clone() {
            document = Some(user_doc);
        }
    }

    // 6. Plain-text local LRC.
    if document.is_none() {
        if let Some((index, result)) = sidecar_results.iter().enumerate().find(|(_, result)| {
            result.accepted
                && !result.synchronized
                && result.file.format == SidecarFormat::Lrc
                && result.plain_text.is_some()
        }) {
            selected_sidecar = Some(index);
            let metadata = result
                .parsed
                .as_ref()
                .map(|parsed| parsed.metadata.clone())
                .unwrap_or_default();
            document = Some(plain_document(
                LyricsSource::LrcPlain,
                result.plain_text.clone().unwrap_or_default(),
                metadata,
                language.clone(),
                format!("Local file {}", result.file.file_name),
            ));
        }
    }

    // 7. Plain-text local `.txt` fallback.
    if document.is_none() {
        if let Some((index, result)) = sidecar_results.iter().enumerate().find(|(_, result)| {
            result.accepted
                && !result.synchronized
                && result.file.format == SidecarFormat::Txt
                && result.plain_text.is_some()
        }) {
            selected_sidecar = Some(index);
            document = Some(plain_document(
                LyricsSource::TxtPlain,
                result.plain_text.clone().unwrap_or_default(),
                LyricsMetadata::default(),
                language.clone(),
                format!("Local file {}", result.file.file_name),
            ));
        }
    }

    let mut rejected_reasons = analysis.rejected.clone();
    let mut parse_errors = analysis.parse_errors.clone();
    if user_invalid {
        push_message(
            &mut rejected_reasons,
            "User-imported lyrics are empty or unreadable".to_string(),
        );
    }
    let mut sidecar_candidates = Vec::with_capacity(sidecar_results.len());
    for (index, result) in sidecar_results.iter().enumerate() {
        let selected = selected_sidecar == Some(index);
        if !result.accepted {
            if let Some(reason) = &result.reason {
                push_message(
                    &mut rejected_reasons,
                    format!("Sidecar {}: {reason}", result.file.file_name),
                );
            }
        }
        for error in &result.parse_errors {
            push_message(
                &mut parse_errors,
                format!("Sidecar {}: {error}", result.file.file_name),
            );
        }
        sidecar_candidates.push(SidecarCandidateDiagnostics {
            file_name: result.file.file_name.clone(),
            format: result.file.format.label().to_string(),
            exact_stem_match: result.file.exact_stem,
            match_reason: Some(result.file.match_reason.clone()),
            selected,
            accepted: result.accepted,
            reason: result.reason.clone(),
            synchronized: result.synchronized,
            line_count: result.line_count,
            timestamped_line_count: result.timestamped_line_count,
        });
    }

    let invalid = document.is_none()
        && (user_invalid
            || !rejected_reasons.is_empty()
            || !embedded.tag_errors.is_empty()
            || !sidecar_candidates.is_empty());
    let mut document = document.unwrap_or_else(|| {
        if invalid {
            LyricsDocument::invalid(language.clone())
        } else {
            LyricsDocument::not_found(language.clone())
        }
    });
    document.user_lyrics_available = user_lyrics.is_some();
    let (coverage_status, coverage_reason) = classify_coverage(
        document.source,
        &rejected_reasons,
        &parse_errors,
        &embedded.tag_errors,
    );
    let selection_reason = selection_reason_for(document.source, coverage_reason.as_deref());
    document.coverage_status = coverage_status;
    document.status_reason = coverage_reason.clone();

    let mut embedded_tags = embedded.tags_seen.clone();
    for tag in embedded
        .synced
        .iter()
        .chain(embedded.unsynced.iter())
        .map(|candidate| candidate.tag.as_str())
        .chain(embedded.timed_lines_tag.iter().map(String::as_str))
    {
        if !tag.is_empty() && !embedded_tags.iter().any(|seen| seen == tag) {
            embedded_tags.push(tag.to_string());
        }
    }
    let mut embedded_types = Vec::new();
    if !embedded.synced.is_empty() {
        embedded_types.push("synced_text".to_string());
    }
    if !embedded.unsynced.is_empty() {
        embedded_types.push("unsynced_text".to_string());
    }
    if !embedded.timed_lines.is_empty() {
        embedded_types.push("timed_lines".to_string());
    }
    let embedded_detected = !embedded.synced.is_empty()
        || !embedded.unsynced.is_empty()
        || !embedded.timed_lines.is_empty();

    let (line_count, timestamped_line_count) = if document.synchronized {
        let timestamped = document
            .lines
            .iter()
            .filter(|line| line.time_ms.is_some())
            .count();
        (document.lines.len(), timestamped)
    } else {
        let lines = document
            .plain_text
            .as_deref()
            .map(count_plain_lines)
            .unwrap_or(0);
        (lines, 0)
    };
    let plain_text = document.plain_text.as_deref().unwrap_or("");
    let diagnostics = LyricsDiagnostics {
        audio_file_name: context.file_name.clone(),
        track_title: context.title.clone(),
        track_artist: context.artist.clone(),
        embedded_detected,
        embedded_types,
        embedded_tags,
        embedded_language: embedded.language.clone(),
        embedded_errors: embedded.tag_errors.clone(),
        sidecar_candidates,
        selected_source: document.source,
        selected_detail: document.source_detail.clone(),
        line_count,
        timestamped_line_count,
        malformed_line_count: parse_errors.len(),
        synchronized: document.synchronized,
        sync_offset_ms: document.sync_offset_ms,
        coverage_status,
        coverage_reason,
        selection_reason,
        user_lyrics_present: user_lyrics.is_some(),
        user_lyrics_source_file_name: user_lyrics.and_then(|user| user.source_file_name.clone()),
        user_lyrics_synchronized: user_lyrics.map(|user| user.synchronized).unwrap_or(false),
        parse_errors,
        rejected_reasons,
        plain_text_length: plain_text.chars().count(),
        plain_text_lines: if document.synchronized {
            0
        } else {
            count_plain_lines(plain_text)
        },
    };

    LyricsResolution {
        document,
        diagnostics,
    }
}

fn extract_embedded_for_lyrics(audio_path: &Path, format: &str) -> EmbeddedLyrics {
    match metadata::extract_embedded_lyrics(audio_path, format) {
        Ok(embedded) => embedded,
        Err(error) => {
            let mut empty = EmbeddedLyrics::default();
            empty
                .tag_errors
                .push(format!("Embedded tag extraction failed: {error}"));
            empty
        }
    }
}

fn user_detail(user: &UserLyrics) -> String {
    match user.source_file_name.as_deref() {
        Some(name) if !name.trim().is_empty() => format!("Imported {}", name.trim()),
        _ => "Saved local lyrics".to_string(),
    }
}

fn apply_sync_offset(document: &mut LyricsDocument, sync_offset_ms: i64) {
    if sync_offset_ms != 0 && document.synchronized {
        for line in &mut document.lines {
            if let Some(time_ms) = line.time_ms {
                line.time_ms = Some((time_ms as i64 + sync_offset_ms).max(0) as u64);
            }
        }
        document.lines.sort_by_key(|line| line.time_ms.unwrap_or(0));
    }
    document.sync_offset_ms = sync_offset_ms;
}

/// Resolve local lyrics and diagnostics for a track using the local-source
/// priority: embedded synchronized → local `.lrc` synchronized → embedded
/// plain → local `.lrc` plain → local `.txt` plain → invalid/not found.
#[cfg(test)]
pub fn resolve_lyrics(audio_path: &Path, format: &str, context: &TrackContext) -> LyricsResolution {
    let embedded = extract_embedded_for_lyrics(audio_path, format);
    resolve_with_embedded(audio_path, embedded, context)
}

/// Build the user-managed override document. Timed user lyrics are parsed with
/// the same local LRC parser as sidecars; plain user lyrics are never given
/// fake synchronization.
pub fn user_document(user: &UserLyrics, language: Option<String>) -> Option<LyricsDocument> {
    let detail = user_detail(user);
    if user.synchronized {
        let parsed = parse_lrc(&user.text);
        if !parsed.lines.is_empty() {
            return Some(synced_document(
                LyricsSource::UserSynced,
                parsed.lines,
                parsed.metadata,
                language,
                detail,
            ));
        }
    }
    let plain = user.text.trim();
    if validate_plain_content(plain).is_err() {
        return None;
    }
    Some(plain_document(
        LyricsSource::UserPlain,
        plain.to_string(),
        parse_lrc(&user.text).metadata,
        language,
        detail,
    ))
}

/// Resolve lyrics with the full local-only priority:
/// 1 embedded synchronized
/// 2 user-imported synchronized
/// 3 matching local `.lrc` synchronized
/// 4 embedded plain
/// 5 user-imported plain
/// 6 matching local `.lrc` plain
/// 7 matching local `.txt` plain
/// 8 invalid / not found
/// `sync_offset_ms` is the persisted per-track manual sync adjustment.
pub fn resolve_track_lyrics(
    audio_path: &Path,
    format: &str,
    context: &TrackContext,
    user_lyrics: Option<&UserLyrics>,
    sync_offset_ms: i64,
) -> LyricsResolution {
    let embedded = extract_embedded_for_lyrics(audio_path, format);
    let mut resolution = resolve_with_embedded_user(audio_path, embedded, context, user_lyrics);
    apply_sync_offset(&mut resolution.document, sync_offset_ms);
    resolution.diagnostics.sync_offset_ms = sync_offset_ms;
    resolution
}

/// Compatibility wrapper for tests/callers that only have a path/format.
#[cfg(test)]
pub fn load_lyrics(audio_path: &Path, format: &str) -> Result<LyricsDocument, String> {
    let context = TrackContext {
        file_name: audio_path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned),
        ..TrackContext::default()
    };
    Ok(resolve_lyrics(audio_path, format, &context).document)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::{EmbeddedLyricsCandidate, EmbeddedTimedLine};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "my-music-player-lyrics-{}-{name}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn context(title: &str, artist: &str) -> TrackContext {
        TrackContext {
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            album: None,
            file_name: Some("Song.flac".to_string()),
        }
    }

    fn candidate(tag: &str, text: &str) -> EmbeddedLyricsCandidate {
        EmbeddedLyricsCandidate {
            tag: tag.to_string(),
            text: text.to_string(),
        }
    }

    #[test]
    fn parses_multiple_timestamps_metadata_and_offset() {
        let parsed = parse_lrc(
            "\u{feff}[ar:Artist]\r\n[ti:Song]\r\n[al:Album]\r\n[by:Writer]\r\n[offset:500]\r\n[00:01.00][00:02.50]Hello\r\n[00:03.123]World\r\n",
        );
        assert_eq!(parsed.metadata.artist.as_deref(), Some("Artist"));
        assert_eq!(parsed.metadata.title.as_deref(), Some("Song"));
        assert_eq!(parsed.metadata.album.as_deref(), Some("Album"));
        assert_eq!(parsed.metadata.by.as_deref(), Some("Writer"));
        assert_eq!(parsed.metadata.offset_ms, Some(500));
        assert_eq!(parsed.lines.len(), 3);
        assert_eq!(parsed.lines[0].time_ms, Some(1500));
        assert_eq!(parsed.lines[0].text, "Hello");
        assert_eq!(parsed.lines[1].time_ms, Some(3000));
        assert_eq!(parsed.lines[1].text, "Hello");
        assert_eq!(parsed.lines[2].time_ms, Some(3623));
        assert_eq!(parsed.lines[2].text, "World");
        assert!(parsed.plain_text.is_none());
        assert!(parsed.parse_errors.is_empty());
    }

    #[test]
    fn negative_offset_clamps_to_zero_and_equal_timestamps_are_stable() {
        let parsed = parse_lrc("[offset:-1000]\n[00:00.50]A\n[00:02.00]B\n[00:02.00]C\n");
        assert_eq!(parsed.lines[0].time_ms, Some(0));
        assert_eq!(parsed.lines[0].text, "A");
        assert_eq!(parsed.lines[1].time_ms, Some(1000));
        assert_eq!(parsed.lines[1].text, "B");
        assert_eq!(parsed.lines[2].time_ms, Some(1000));
        assert_eq!(parsed.lines[2].text, "C");
    }

    #[test]
    fn malformed_lines_are_safe_and_plain_fallback_preserves_unicode() {
        let timed =
            parse_lrc("[00:01.00]Good\n[00:99.00]Bad seconds\n[bad timestamp\n[00:02.00]Next\n");
        assert_eq!(timed.lines.len(), 2);
        assert_eq!(timed.lines[0].text, "Good");
        assert_eq!(timed.lines[1].text, "Next");
        assert!(timed
            .parse_errors
            .iter()
            .any(|error| error.contains("invalid timestamp")));

        let bangla = "প্রথম লাইন\nদ্বিতীয় লাইন";
        let plain = parse_lrc(bangla);
        assert!(plain.lines.is_empty());
        assert_eq!(plain.plain_text.as_deref(), Some(bangla));

        // Bracketed section labels in plain text are not mistaken for LRC tags.
        let section = parse_lrc("[Verse: 1]\nLine one\n[Chorus]\nLine two");
        assert_eq!(
            section.plain_text.as_deref(),
            Some("[Verse: 1]\nLine one\n[Chorus]\nLine two")
        );

        assert_eq!(parse_lrc("").plain_text, None);
        assert_eq!(parse_lrc("   \n\t").plain_text, None);
        // Enhanced LRC inline word timestamps are stripped for display.
        let enhanced = parse_lrc("[00:01.00]<00:01.00>Hel<00:01.20>lo");
        assert_eq!(enhanced.lines[0].text, "Hello");

        let unterminated = parse_lrc("[bad timestamp without bracket");
        assert!(unterminated.lines.is_empty());
        assert_eq!(unterminated.plain_text, None);
        assert!(unterminated
            .parse_errors
            .iter()
            .any(|error| error.contains("unterminated bracket tag")));
    }

    #[test]
    fn sidecar_matching_supports_bom_unicode_uppercase_ext_and_only_same_dir() {
        let dir = temp_dir("local");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let lrc = dir.join("Song.LRC");
        fs::write(&lrc, "\u{feff}[00:01.00]আমার গান\n[00:02.00]Second line\n").unwrap();

        let files = discover_sidecars(&audio);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, lrc);
        assert!(files[0].exact_stem);
        assert_eq!(files[0].format, SidecarFormat::Lrc);
        let text = read_sidecar_text(&files[0].path).unwrap();
        assert!(text.starts_with("[00:01.00]"));
        let parsed = parse_lrc(&text);
        assert_eq!(parsed.lines[0].text, "আমার গান");
        assert_eq!(parsed.lines[1].text, "Second line");

        // A file outside the audio directory is never discovered.
        let outside = temp_dir("outside");
        let outside_lrc = outside.join("Song.lrc");
        fs::write(&outside_lrc, "[00:00.00]Outside").unwrap();
        fs::remove_file(&lrc).unwrap();
        assert!(discover_sidecars(&audio).is_empty());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn source_priority_follows_embedded_lrc_embedded_plain_lrc_plain_txt_plain() {
        let dir = temp_dir("priority");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = context("Song", "Artist");

        let embedded_synced = EmbeddedLyrics {
            timed_lines: vec![EmbeddedTimedLine {
                time_ms: 1000,
                text: "Embedded timed".to_string(),
            }],
            timed_lines_tag: Some("SYLT".to_string()),
            unsynced: vec![candidate("LYRICS", "Embedded plain")],
            synced: vec![candidate("SYNCEDLYRICS", "[00:01.00]Embedded lrc")],
            language: Some("eng".to_string()),
            ..Default::default()
        };
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Song]\n[ar:Artist]\n[00:02.00]Local LRC\n",
        )
        .unwrap();
        let resolution = resolve_with_embedded(&audio, embedded_synced, &ctx);
        let doc = resolution.document;
        assert_eq!(doc.source, LyricsSource::EmbeddedSynced);
        assert_eq!(doc.lines[0].text, "Embedded timed");
        assert_eq!(doc.language.as_deref(), Some("eng"));
        assert_eq!(doc.source_detail.as_deref(), Some("Embedded tag SYLT"));

        let embedded_lrc = EmbeddedLyrics {
            synced: vec![candidate("SYNCEDLYRICS", "[00:01.00]Embedded lrc")],
            unsynced: vec![candidate("LYRICS", "Embedded plain")],
            ..Default::default()
        };
        let doc = resolve_with_embedded(&audio, embedded_lrc, &ctx).document;
        assert_eq!(doc.source, LyricsSource::EmbeddedSynced);
        assert_eq!(doc.lines[0].text, "Embedded lrc");

        let embedded_plain = EmbeddedLyrics {
            unsynced: vec![candidate("LYRICS", "Embedded plain\nLine 2")],
            ..Default::default()
        };
        let doc = resolve_with_embedded(&audio, embedded_plain.clone(), &ctx).document;
        assert_eq!(doc.source, LyricsSource::LrcSynced);
        assert_eq!(doc.lines[0].text, "Local LRC");

        fs::write(dir.join("Song.lrc"), "Local plain\n[ti:Song]\n[ar:Artist]").unwrap();
        let doc = resolve_with_embedded(&audio, embedded_plain.clone(), &ctx).document;
        assert_eq!(doc.source, LyricsSource::EmbeddedPlain);
        assert_eq!(doc.plain_text.as_deref(), Some("Embedded plain\nLine 2"));

        fs::write(dir.join("Song.txt"), "Plain text file\nSecond line").unwrap();
        let doc = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx).document;
        assert_eq!(doc.source, LyricsSource::LrcPlain);
        assert_eq!(doc.plain_text.as_deref(), Some("Local plain"));

        fs::remove_file(dir.join("Song.lrc")).unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        let doc = resolution.document;
        assert_eq!(doc.source, LyricsSource::TxtPlain);
        assert_eq!(
            doc.plain_text.as_deref(),
            Some("Plain text file\nSecond line")
        );
        assert_eq!(doc.source_detail.as_deref(), Some("Local file Song.txt"));
        assert_eq!(
            resolution.diagnostics.selected_source,
            LyricsSource::TxtPlain
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn embedded_empty_tag_is_invalid_and_no_sources_is_not_found() {
        let dir = temp_dir("empty");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = context("Song", "Artist");

        let doc = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx).document;
        assert_eq!(doc.source, LyricsSource::NotFound);
        assert!(!doc.has_lyrics());

        let mut empty = EmbeddedLyrics::default();
        empty.tags_seen.push("LYRICS".to_string());
        empty
            .tag_errors
            .push("Vorbis tag LYRICS is empty".to_string());
        let resolution = resolve_with_embedded(&audio, empty, &ctx);
        assert_eq!(resolution.document.source, LyricsSource::Invalid);
        assert!(resolution
            .diagnostics
            .embedded_errors
            .iter()
            .any(|error| error.contains("empty")));
        assert!(!resolution.document.has_lyrics());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn identity_validation_accepts_versioned_base_title_and_rejects_conflicts() {
        let dir = temp_dir("identity");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = context("Kichchu Chaini Aami", "Anirban Bhattacharya");

        // A lyric header naming a version of the same base title is valid.
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Kichchu Chaini Aami (Male Version)]\n[ar:Anirban Bhattacharya]\n[00:01.00]Correct version\n",
        )
        .unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::LrcSynced);
        assert_eq!(resolution.document.lines[0].text, "Correct version");

        // Conflicting explicit versions on both sides are rejected.
        let male_ctx = context("Kichchu Chaini Aami (Male Version)", "Anirban Bhattacharya");
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Kichchu Chaini Aami (Female Version)]\n[ar:Anirban Bhattacharya]\n[00:01.00]Wrong version\n",
        )
        .unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &male_ctx);
        assert_eq!(resolution.document.source, LyricsSource::Invalid);
        assert!(resolution
            .diagnostics
            .rejected_reasons
            .iter()
            .any(|reason| reason.contains("does not match track title")));

        // Different artist with same title must be rejected.
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Kichchu Chaini Aami]\n[ar:Completely Different Artist]\n[00:01.00]Wrong artist\n",
        )
        .unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::Invalid);
        assert!(resolution
            .diagnostics
            .rejected_reasons
            .iter()
            .any(|reason| reason.contains("does not match track artist")));

        // Matching metadata is accepted, including featured-artist suffixes.
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Kichchu Chaini Aami]\n[ar:Anirban Bhattacharya feat. Guest]\n[00:01.00]Correct\n",
        )
        .unwrap();
        let doc = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx).document;
        assert_eq!(doc.source, LyricsSource::LrcSynced);
        assert_eq!(doc.lines[0].text, "Correct");

        // An unrelated artist/title sidecar in the same directory is never
        // discovered merely because the artist matches.
        fs::remove_file(dir.join("Song.lrc")).unwrap();
        fs::write(
            dir.join("Other Song.lrc"),
            "[ti:Other Song]\n[ar:Anirban Bhattacharya]\n[00:01.00]Other\n",
        )
        .unwrap();
        let doc = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx).document;
        assert_eq!(doc.source, LyricsSource::NotFound);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn txt_fallback_is_plain_and_diagnostics_list_all_candidates() {
        let dir = temp_dir("txt");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = context("Song", "Artist");
        fs::write(dir.join("Song.txt"), "প্রথম লাইন\nদ্বিতীয় লাইন").unwrap();
        fs::write(
            dir.join("Song.lrc"),
            "[00:99.00]Bad line\n[00:01.00]Good line",
        )
        .unwrap();

        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::LrcSynced);
        assert_eq!(resolution.document.lines[0].text, "Good line");
        let diagnostics = resolution.diagnostics;
        assert_eq!(diagnostics.sidecar_candidates.len(), 2);
        let lrc = diagnostics
            .sidecar_candidates
            .iter()
            .find(|candidate| candidate.format == "lrc")
            .unwrap();
        let txt = diagnostics
            .sidecar_candidates
            .iter()
            .find(|candidate| candidate.format == "txt")
            .unwrap();
        assert!(lrc.selected);
        assert!(lrc.accepted);
        assert_eq!(lrc.line_count, 1);
        assert_eq!(lrc.timestamped_line_count, 1);
        assert!(!txt.selected);
        assert!(txt.accepted);
        assert_eq!(txt.line_count, 2);
        assert_eq!(txt.timestamped_line_count, 0);
        assert!(diagnostics
            .parse_errors
            .iter()
            .any(|error| error.contains("invalid timestamp")));
        assert_eq!(diagnostics.selected_source, LyricsSource::LrcSynced);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn txt_fallback_handles_unicode_and_rejects_non_lyric_content() {
        let dir = temp_dir("txt-unicode");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = context("Song", "Artist");
        fs::write(
            dir.join("Song.txt"),
            "\u{feff}প্রথম লাইন\nদ্বিতীয় লাইন\nThird line",
        )
        .unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::TxtPlain);
        assert_eq!(
            resolution.document.plain_text.as_deref(),
            Some("প্রথম লাইন\nদ্বিতীয় লাইন\nThird line")
        );
        assert_eq!(resolution.diagnostics.line_count, 3);
        assert!(!resolution.document.synchronized);

        fs::write(dir.join("Song.txt"), "1234 ... !!!").unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::Invalid);
        assert!(resolution
            .diagnostics
            .rejected_reasons
            .iter()
            .any(|reason| reason.contains("no readable lyric characters")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn embedded_diagnostics_report_tags_types_lines_and_timestamp_detection() {
        let dir = temp_dir("diag");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = context("Song", "Artist");
        let embedded = EmbeddedLyrics {
            synced: vec![candidate(
                "SYNCEDLYRICS",
                "[00:01.00]Line one\n[00:02.00]Line two",
            )],
            unsynced: vec![candidate("LYRICS", "Plain line")],
            tags_seen: vec!["SYNCEDLYRICS".to_string(), "LYRICS".to_string()],
            ..Default::default()
        };
        let resolution = resolve_with_embedded(&audio, embedded, &ctx);
        assert_eq!(resolution.document.source, LyricsSource::EmbeddedSynced);
        let diagnostics = resolution.diagnostics;
        assert!(diagnostics.embedded_detected);
        assert_eq!(
            diagnostics.embedded_types,
            vec!["synced_text".to_string(), "unsynced_text".to_string()]
        );
        assert_eq!(
            diagnostics.embedded_tags,
            vec!["SYNCEDLYRICS".to_string(), "LYRICS".to_string()]
        );
        assert_eq!(diagnostics.line_count, 2);
        assert_eq!(diagnostics.timestamped_line_count, 2);
        assert!(diagnostics.synchronized);
        assert_eq!(
            diagnostics.selected_detail.as_deref(),
            Some("Embedded tag SYNCEDLYRICS")
        );
        assert!(diagnostics.sidecar_candidates.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_lyrics_reads_local_lrc_when_no_embedded_lyrics_exist() {
        let dir = temp_dir("load");
        let audio = dir.join("Track.wav");
        fs::write(&audio, b"not a real wav").unwrap();
        fs::write(
            dir.join("Track.lrc"),
            "[00:00.50]Line one\n[00:01.50]Line two\n",
        )
        .unwrap();
        let doc = load_lyrics(&audio, "wav").unwrap();
        assert_eq!(doc.source, LyricsSource::LrcSynced);
        assert!(doc.synchronized);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].time_ms, Some(500));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_lyrics_follow_recommended_priority_and_report_diagnostics() {
        let dir = temp_dir("user-priority");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = context("Song", "Artist");
        let embedded_synced = EmbeddedLyrics {
            synced: vec![candidate(
                "SYNCEDLYRICS",
                "[ti:Song]\n[ar:Artist]\n[00:01.00]Embedded synced",
            )],
            ..Default::default()
        };
        let embedded_plain = EmbeddedLyrics {
            unsynced: vec![candidate("LYRICS", "Embedded plain\nSecond line")],
            ..Default::default()
        };
        let user_synced = UserLyrics {
            synchronized: true,
            text: "[00:03.00]User synced\n[00:02.00]User second".to_string(),
            source_file_name: Some("Song.lrc".to_string()),
        };
        let user_plain = UserLyrics {
            synchronized: false,
            text: "User plain\nLine two".to_string(),
            source_file_name: None,
        };
        let local_lrc = "[ti:Song]\n[ar:Artist]\n[00:02.00]Local synced\n";
        fs::write(dir.join("Song.lrc"), local_lrc).unwrap();

        // 1 embedded synchronized > 2 user synchronized.
        let resolution =
            resolve_with_embedded_user(&audio, embedded_synced.clone(), &ctx, Some(&user_synced));
        assert_eq!(resolution.document.source, LyricsSource::EmbeddedSynced);
        assert!(resolution.document.user_lyrics_available);
        assert!(resolution.diagnostics.user_lyrics_present);
        assert_eq!(
            resolution
                .diagnostics
                .user_lyrics_source_file_name
                .as_deref(),
            Some("Song.lrc")
        );
        assert!(resolution.diagnostics.user_lyrics_synchronized);

        // 2 user synchronized > 3 local synchronized lrc.
        let resolution =
            resolve_with_embedded_user(&audio, EmbeddedLyrics::default(), &ctx, Some(&user_synced));
        let doc = resolution.document;
        assert_eq!(doc.source, LyricsSource::UserSynced);
        assert_eq!(doc.source_detail.as_deref(), Some("Imported Song.lrc"));
        assert_eq!(doc.lines[0].time_ms, Some(2000));
        assert_eq!(doc.lines[0].text, "User second");
        assert_eq!(doc.lines[1].time_ms, Some(3000));
        assert_eq!(
            resolution.diagnostics.selected_source,
            LyricsSource::UserSynced
        );

        // 3 local synchronized lrc > 5 user plain.
        let resolution =
            resolve_with_embedded_user(&audio, EmbeddedLyrics::default(), &ctx, Some(&user_plain));
        assert_eq!(resolution.document.source, LyricsSource::LrcSynced);
        assert!(resolution.document.user_lyrics_available);
        assert_eq!(resolution.document.lines[0].text, "Local synced");

        // 4 embedded plain > 5 user plain once no local synced source exists.
        fs::remove_file(dir.join("Song.lrc")).unwrap();
        let resolution =
            resolve_with_embedded_user(&audio, embedded_plain.clone(), &ctx, Some(&user_plain));
        assert_eq!(resolution.document.source, LyricsSource::EmbeddedPlain);
        assert_eq!(
            resolution.document.plain_text.as_deref(),
            Some("Embedded plain\nSecond line")
        );

        // 5 user plain > 6 local lrc plain.
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Song]\n[ar:Artist]\nLocal plain\nSecond local line",
        )
        .unwrap();
        let resolution =
            resolve_with_embedded_user(&audio, EmbeddedLyrics::default(), &ctx, Some(&user_plain));
        let doc = resolution.document;
        assert_eq!(doc.source, LyricsSource::UserPlain);
        assert_eq!(doc.source_detail.as_deref(), Some("Saved local lyrics"));
        assert_eq!(doc.plain_text.as_deref(), Some("User plain\nLine two"));
        assert_eq!(
            resolution.diagnostics.selected_source,
            LyricsSource::UserPlain
        );
        assert_eq!(resolution.diagnostics.user_lyrics_present, true);

        // Removing the user copy falls through to local lrc plain, then txt.
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::LrcPlain);
        fs::remove_file(dir.join("Song.lrc")).unwrap();
        fs::write(dir.join("Song.txt"), "Plain text file\nSecond line").unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::TxtPlain);
        assert!(!resolution.document.user_lyrics_available);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_offset_applies_to_synchronized_user_and_file_lyrics() {
        let dir = temp_dir("offset");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = context("Song", "Artist");
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Song]\n[ar:Artist]\n[00:01.00]A\n[00:02.00]B\n",
        )
        .unwrap();

        let later = resolve_track_lyrics(&audio, "flac", &ctx, None, 250);
        assert_eq!(later.document.lines[0].time_ms, Some(1250));
        assert_eq!(later.document.lines[1].time_ms, Some(2250));
        assert_eq!(later.document.sync_offset_ms, 250);
        assert_eq!(later.diagnostics.sync_offset_ms, 250);

        let earlier = resolve_track_lyrics(&audio, "flac", &ctx, None, -1500);
        assert_eq!(earlier.document.lines[0].time_ms, Some(0));
        assert_eq!(earlier.document.lines[0].text, "A");
        assert_eq!(earlier.document.lines[1].time_ms, Some(500));
        assert_eq!(earlier.document.lines[1].text, "B");

        let user_synced = UserLyrics {
            synchronized: true,
            text: "[00:03.00]One\n[00:01.00]Two".to_string(),
            source_file_name: None,
        };
        let resolution = resolve_track_lyrics(&audio, "flac", &ctx, Some(&user_synced), 100);
        assert_eq!(resolution.document.source, LyricsSource::UserSynced);
        assert_eq!(resolution.document.lines[0].time_ms, Some(1100));
        assert_eq!(resolution.document.lines[0].text, "Two");
        assert_eq!(resolution.document.lines[1].time_ms, Some(3100));
        assert_eq!(resolution.document.lines[1].text, "One");

        // Plain lyrics remain plain and are not given invented timestamps.
        std::fs::remove_file(dir.join("Song.lrc")).unwrap();
        let user_plain = UserLyrics {
            synchronized: false,
            text: "Plain user line\nSecond line".to_string(),
            source_file_name: None,
        };
        let plain = resolve_track_lyrics(&audio, "flac", &ctx, Some(&user_plain), 500);
        assert_eq!(plain.document.source, LyricsSource::UserPlain);
        assert!(!plain.document.synchronized);
        assert!(plain.document.lines.is_empty());
        assert_eq!(
            plain.document.plain_text.as_deref(),
            Some("Plain user line\nSecond line")
        );
        assert_eq!(plain.document.sync_offset_ms, 500);
        assert_eq!(plain.diagnostics.sync_offset_ms, 500);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_all_standard_timestamp_forms_precision_and_rejects_bad_fractions() {
        let parsed = parse_lrc(
            "[00:01.00][00:02.50]Hello\n[00:03.123]World\n[01:02:03.250]Long\n[00:01,25]Comma\n[00:01:23]HoursForm\n[00:02]NoFraction\n",
        );
        assert!(parsed.parse_errors.is_empty());
        let expected = [
            (1000, "Hello"),
            (1250, "Comma"),
            (2000, "NoFraction"),
            (2500, "Hello"),
            (3123, "World"),
            (83_000, "HoursForm"),
            (3_723_250, "Long"),
        ];
        assert_eq!(parsed.lines.len(), expected.len());
        for (line, (time_ms, text)) in parsed.lines.iter().zip(expected) {
            assert_eq!(line.time_ms, Some(time_ms));
            assert_eq!(line.text, text);
        }

        let invalid =
            parse_lrc("[00:01.2345]TooPrecise\n[00:60.00]BadSeconds\n[00:01:60]BadMinutes");
        assert!(invalid.lines.is_empty());
        assert_eq!(invalid.parse_errors.len(), 3);

        // Blank timestamp markers are skipped silently and never become an
        // erroneous active line or parser failure.
        let blank_markers = parse_lrc("[00:01.00]\n[00:02.00]Line\n[00:12.00] \n");
        assert!(blank_markers.parse_errors.is_empty());
        assert_eq!(blank_markers.lines.len(), 1);
        assert_eq!(blank_markers.lines[0].time_ms, Some(2000));
        assert_eq!(blank_markers.lines[0].text, "Line");
    }

    fn track_context(file_name: &str, title: &str, artist: &str) -> TrackContext {
        TrackContext {
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            album: None,
            file_name: Some(file_name.to_string()),
        }
    }

    #[test]
    fn sidecar_matching_supports_remastered_artist_prefix_unicode_and_safe_rejections() {
        let base = temp_dir("sidecar-alias");
        let ctx = context("Synthetic Song", "Synthetic Artist");

        let remastered_dir = base.join("remastered");
        fs::create_dir_all(&remastered_dir).unwrap();
        let remastered_audio = remastered_dir.join("Synthetic Song (Remastered).flac");
        fs::write(&remastered_audio, b"not audio").unwrap();
        fs::write(
            remastered_dir.join("Synthetic Song.lrc"),
            "[ti:Synthetic Song]\n[ar:Synthetic Artist]\n[00:01.00]Remastered line",
        )
        .unwrap();
        let remastered_ctx = track_context(
            "Synthetic Song (Remastered).flac",
            "Synthetic Song (Remastered)",
            "Synthetic Artist",
        );
        let resolution = resolve_with_embedded(
            &remastered_audio,
            EmbeddedLyrics::default(),
            &remastered_ctx,
        );
        assert_eq!(resolution.document.source, LyricsSource::LrcSynced);
        assert_eq!(resolution.document.lines[0].text, "Remastered line");
        assert_eq!(resolution.diagnostics.sidecar_candidates.len(), 1);
        assert!(resolution.diagnostics.sidecar_candidates[0]
            .match_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("release-decoration")));

        let artist_dir = base.join("artist");
        fs::create_dir_all(&artist_dir).unwrap();
        let artist_audio = artist_dir.join("Synthetic Artist - Artist Prefix Song.flac");
        fs::write(&artist_audio, b"not audio").unwrap();
        fs::write(
            artist_dir.join("Artist Prefix Song.lrc"),
            "[ti:Artist Prefix Song]\n[ar:Synthetic Artist]\n[00:02.00]Artist prefix line",
        )
        .unwrap();
        let artist_ctx = track_context(
            "Synthetic Artist - Artist Prefix Song.flac",
            "Artist Prefix Song",
            "Synthetic Artist",
        );
        let resolution =
            resolve_with_embedded(&artist_audio, EmbeddedLyrics::default(), &artist_ctx);
        assert_eq!(resolution.document.source, LyricsSource::LrcSynced);
        assert_eq!(resolution.document.lines[0].text, "Artist prefix line");
        assert!(resolution.diagnostics.sidecar_candidates[0]
            .match_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("artist-prefix")));

        let unicode_dir = base.join("unicode");
        fs::create_dir_all(&unicode_dir).unwrap();
        let unicode_audio = unicode_dir.join("শিল্পী - গান (Remastered).flac");
        let unicode_lrc = unicode_dir.join("গান.lrc");
        fs::write(&unicode_audio, b"not audio").unwrap();
        fs::write(&unicode_lrc, "[ti:গান]\n[ar:শিল্পী]\n[00:01.00]প্রথম লাইন").unwrap();
        let unicode_ctx = track_context("গান (Remastered).flac", "গান", "শিল্পী");
        let resolution =
            resolve_with_embedded(&unicode_audio, EmbeddedLyrics::default(), &unicode_ctx);
        assert_eq!(resolution.document.source, LyricsSource::LrcSynced);
        assert_eq!(resolution.document.lines[0].text, "প্রথম লাইন");

        let owner_dir = base.join("owner");
        fs::create_dir_all(&owner_dir).unwrap();
        let exact_audio = owner_dir.join("Synthetic Song.flac");
        let remastered_audio = owner_dir.join("Synthetic Song (Remastered).flac");
        fs::write(&exact_audio, b"not audio").unwrap();
        fs::write(&remastered_audio, b"not audio").unwrap();
        fs::write(
            owner_dir.join("Synthetic Song.lrc"),
            "[ti:Synthetic Song]\n[ar:Synthetic Artist]\n[00:01.00]Owned line",
        )
        .unwrap();
        let exact_resolution = resolve_with_embedded(&exact_audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(exact_resolution.document.source, LyricsSource::LrcSynced);
        let other_ctx = track_context(
            "Synthetic Song (Remastered).flac",
            "Synthetic Song (Remastered)",
            "Synthetic Artist",
        );
        let blocked =
            resolve_with_embedded(&remastered_audio, EmbeddedLyrics::default(), &other_ctx);
        assert_eq!(blocked.document.source, LyricsSource::NotFound);

        let ambiguous_dir = base.join("ambiguous");
        fs::create_dir_all(&ambiguous_dir).unwrap();
        let a_audio = ambiguous_dir.join("Artist A - Ambiguous Song.flac");
        let b_audio = ambiguous_dir.join("Artist B - Ambiguous Song (Remastered).flac");
        fs::write(&a_audio, b"not audio").unwrap();
        fs::write(&b_audio, b"not audio").unwrap();
        fs::write(
            ambiguous_dir.join("Ambiguous Song.lrc"),
            "[00:01.00]Ambiguous line",
        )
        .unwrap();
        let a_ctx = track_context(
            "Artist A - Ambiguous Song.flac",
            "Ambiguous Song",
            "Artist A",
        );
        let b_ctx = track_context(
            "Artist B - Ambiguous Song (Remastered).flac",
            "Ambiguous Song (Remastered)",
            "Artist B",
        );
        assert_eq!(
            resolve_with_embedded(&a_audio, EmbeddedLyrics::default(), &a_ctx)
                .document
                .source,
            LyricsSource::NotFound
        );
        assert_eq!(
            resolve_with_embedded(&b_audio, EmbeddedLyrics::default(), &b_ctx)
                .document
                .source,
            LyricsSource::NotFound
        );

        let live_dir = base.join("live");
        fs::create_dir_all(&live_dir).unwrap();
        let live_audio = live_dir.join("Song.flac");
        fs::write(&live_audio, b"not audio").unwrap();
        fs::write(live_dir.join("Song (Live).lrc"), "[00:01.00]Live line").unwrap();
        let live_ctx = track_context("Song.flac", "Song", "Artist");
        assert_eq!(
            resolve_with_embedded(&live_audio, EmbeddedLyrics::default(), &live_ctx)
                .document
                .source,
            LyricsSource::NotFound
        );

        let decorated_sidecar_dir = base.join("decorated-sidecar");
        fs::create_dir_all(&decorated_sidecar_dir).unwrap();
        let decorated_audio = decorated_sidecar_dir.join("Short Song.flac");
        fs::write(&decorated_audio, b"not audio").unwrap();
        fs::write(
            decorated_sidecar_dir.join("Short Song (Remastered).lrc"),
            "[00:01.00]Decorated sidecar line",
        )
        .unwrap();
        let decorated_ctx = track_context("Short Song.flac", "Short Song", "Artist");
        let decorated_resolution =
            resolve_with_embedded(&decorated_audio, EmbeddedLyrics::default(), &decorated_ctx);
        assert_eq!(
            decorated_resolution.document.source,
            LyricsSource::LrcSynced
        );
        assert_eq!(
            decorated_resolution.document.lines[0].text,
            "Decorated sidecar line"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn realistic_lrc_examples_parse_timestamps_offsets_unicode_and_diagnostics() {
        let raw = "\u{feff}[ti:Synthetic Song]\r\n[ar:Synthetic Artist]\r\n[offset:+500]\r\n\
[00:12,34]Comma line\r\n[00:12.34]Two decimals\r\n[00:12.345]Three decimals\r\n\
[01:02:12.34]Hour long\r\n[00:20.00][00:25.00]Repeated\r\n[00:30.00]\r\n\
[00:35.00]প্রথম লাইন\r\n[00:99.00][00:40.00]Mixed valid\r\n[bad line\r\n";
        let parsed = parse_lrc(raw);
        assert_eq!(parsed.metadata.title.as_deref(), Some("Synthetic Song"));
        assert_eq!(parsed.metadata.artist.as_deref(), Some("Synthetic Artist"));
        assert_eq!(parsed.metadata.offset_ms, Some(500));
        assert_eq!(parsed.plain_text, None);
        assert_eq!(
            parsed
                .lines
                .iter()
                .map(|line| (line.time_ms, line.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (Some(12_840), "Comma line"),
                (Some(12_840), "Two decimals"),
                (Some(12_845), "Three decimals"),
                (Some(20_500), "Repeated"),
                (Some(25_500), "Repeated"),
                (Some(35_500), "প্রথম লাইন"),
                (Some(40_500), "Mixed valid"),
                (Some(3_732_840), "Hour long"),
            ]
        );
        assert!(parsed
            .parse_errors
            .iter()
            .any(|error| error.contains("invalid timestamp")));
        assert!(parsed
            .parse_errors
            .iter()
            .any(|error| error.contains("unterminated bracket tag")));
    }

    #[test]
    fn coverage_diagnostic_distinguishes_all_missing_and_found_cases() {
        let base = temp_dir("coverage-classes");
        let make_case = |name: &str| {
            let dir = base.join(name);
            fs::create_dir_all(&dir).unwrap();
            let audio = dir.join("Song.flac");
            (dir, audio)
        };
        let ctx = context("Song", "Artist");

        let (_dir, audio) = make_case("embedded-synced");
        fs::write(&audio, b"not audio").unwrap();
        let embedded = EmbeddedLyrics {
            synced: vec![candidate(
                "SYNCEDLYRICS",
                "[00:01.00]Embedded synced\n[00:02.00]Second",
            )],
            ..Default::default()
        };
        let res = resolve_with_embedded(&audio, embedded, &ctx);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::EmbeddedSynced
        );
        assert_eq!(
            res.diagnostics.coverage_status,
            LyricsCoverageStatus::EmbeddedSynced
        );
        assert!(res.diagnostics.selection_reason.contains("Priority 1"));
        assert!(res.document.status_reason.is_none());

        // A timed LRC payload inside an ID3 USLT-style unsynced candidate is
        // still classified as synchronized because it contains valid timestamps.
        let embedded = EmbeddedLyrics {
            unsynced: vec![candidate("USLT", "[00:01.00]USLT timed LRC")],
            ..Default::default()
        };
        let res = resolve_with_embedded(&audio, embedded, &ctx);
        assert_eq!(res.document.source, LyricsSource::EmbeddedSynced);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::EmbeddedSynced
        );

        let (_dir, audio) = make_case("embedded-plain");
        fs::write(&audio, b"not audio").unwrap();
        let embedded = EmbeddedLyrics {
            unsynced: vec![candidate("LYRICS", "Plain line\nSecond")],
            ..Default::default()
        };
        let res = resolve_with_embedded(&audio, embedded.clone(), &ctx);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::EmbeddedPlain
        );
        assert!(res.diagnostics.selection_reason.contains("Priority 4"));

        let user_synced = UserLyrics {
            synchronized: true,
            text: "[00:03.00]User synced".to_string(),
            source_file_name: Some("Imported.lrc".to_string()),
        };
        let res =
            resolve_with_embedded_user(&audio, EmbeddedLyrics::default(), &ctx, Some(&user_synced));
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::UserSynced
        );
        assert!(res.diagnostics.selection_reason.contains("Priority 2"));

        let user_plain = UserLyrics {
            synchronized: false,
            text: "User plain".to_string(),
            source_file_name: None,
        };
        let res =
            resolve_with_embedded_user(&audio, EmbeddedLyrics::default(), &ctx, Some(&user_plain));
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::UserPlain
        );
        assert!(res.diagnostics.selection_reason.contains("Priority 5"));

        let (dir, audio) = make_case("local-lrc-synced");
        fs::write(&audio, b"not audio").unwrap();
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Song]\n[ar:Artist]\n[00:01.00]Local synced",
        )
        .unwrap();
        let res = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::LocalLrcSynced
        );
        assert!(res.diagnostics.selection_reason.contains("Priority 3"));
        assert!(res.diagnostics.sidecar_candidates[0].match_reason.is_some());

        fs::write(
            dir.join("Song.lrc"),
            "[ti:Song]\n[ar:Artist]\nLocal plain\nSecond local",
        )
        .unwrap();
        let res = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::LocalLrcPlain
        );
        assert!(res.diagnostics.selection_reason.contains("Priority 6"));

        fs::remove_file(dir.join("Song.lrc")).unwrap();
        fs::write(dir.join("Song.txt"), "Plain local line\nSecond").unwrap();
        let res = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(res.document.coverage_status, LyricsCoverageStatus::LocalTxt);
        assert!(res.diagnostics.selection_reason.contains("Priority 7"));

        let (dir, audio) = make_case("identity-mismatch");
        fs::write(&audio, b"not audio").unwrap();
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Totally Different Song]\n[ar:Artist]\n[00:01.00]Wrong",
        )
        .unwrap();
        let res = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(res.document.source, LyricsSource::Invalid);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::IdentityMismatch
        );
        assert!(res
            .document
            .status_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("does not match")));
        assert!(res
            .diagnostics
            .selection_reason
            .contains("No usable local lyrics"));

        let (dir, audio) = make_case("parse-failed");
        fs::write(&audio, b"not audio").unwrap();
        fs::write(dir.join("Song.lrc"), "[00:99.00]Bad timestamp\n").unwrap();
        let res = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(res.document.source, LyricsSource::Invalid);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::ParseFailed
        );
        assert!(res.diagnostics.malformed_line_count >= 1);
        assert!(res.document.status_reason.is_some());

        fs::remove_file(dir.join("Song.lrc")).unwrap();
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Song]\n[ar:Artist]\n[00:99.00]Bad timestamp\nPlain fallback line\nSecond\n",
        )
        .unwrap();
        let res = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(res.document.source, LyricsSource::Invalid);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::ParseFailed
        );

        fs::remove_file(dir.join("Song.lrc")).unwrap();
        let malformed_embedded = EmbeddedLyrics {
            unsynced: vec![candidate("LYRICS", "[00:99.00]Bad\nPlain fallback line")],
            ..Default::default()
        };
        let res = resolve_with_embedded(&audio, malformed_embedded, &ctx);
        assert_eq!(res.document.source, LyricsSource::Invalid);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::ParseFailed
        );

        let (dir, audio) = make_case("empty");
        fs::write(&audio, b"not audio").unwrap();
        fs::write(dir.join("Song.txt"), "").unwrap();
        let res = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(res.document.coverage_status, LyricsCoverageStatus::Empty);
        assert!(res
            .document
            .status_reason
            .as_deref()
            .is_some_and(|reason| reason.to_lowercase().contains("empty")));

        let mut empty_tag = EmbeddedLyrics::default();
        empty_tag.tags_seen.push("LYRICS".to_string());
        empty_tag
            .tag_errors
            .push("Vorbis tag LYRICS is empty".to_string());
        let res = resolve_with_embedded(&audio, empty_tag, &ctx);
        assert_eq!(res.document.coverage_status, LyricsCoverageStatus::Empty);

        let (_dir, audio) = make_case("none");
        fs::write(&audio, b"not audio").unwrap();
        let res = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(res.document.source, LyricsSource::NotFound);
        assert_eq!(
            res.document.coverage_status,
            LyricsCoverageStatus::NoLocalLyrics
        );
        assert!(res.document.status_reason.is_none());
        assert!(res
            .diagnostics
            .selection_reason
            .contains("No embedded lyrics"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn identity_rejects_short_title_phrase_and_partial_artist_overlap() {
        let dir = temp_dir("identity-tight");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = track_context("Song.flac", "Song", "John Mayer");

        fs::write(
            dir.join("Song.lrc"),
            "[ti:Totally Different Song]\n[ar:John Legend]\n[00:01.00]Wrong",
        )
        .unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::Invalid);
        assert_eq!(
            resolution.document.coverage_status,
            LyricsCoverageStatus::IdentityMismatch
        );
        assert!(resolution
            .diagnostics
            .rejected_reasons
            .iter()
            .any(|reason| reason.contains("does not match track title")));

        fs::write(
            dir.join("Song.lrc"),
            "[ti:Song]\n[ar:John Legend]\n[00:01.00]Wrong artist",
        )
        .unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::Invalid);
        assert!(resolution
            .diagnostics
            .rejected_reasons
            .iter()
            .any(|reason| reason.contains("does not match track artist")));

        fs::write(
            dir.join("Song.lrc"),
            "[ti:Song (Remastered)]\n[ar:John Mayer]\n[00:01.00]Remaster valid",
        )
        .unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::LrcSynced);
        assert_eq!(resolution.document.lines[0].text, "Remaster valid");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_filename_version_suffix_matching_is_preserved() {
        let dir = temp_dir("long-version-suffix");
        let audio = dir.join("Synthetic Long Song Title.flac");
        fs::write(&audio, b"not audio").unwrap();
        fs::write(
            dir.join("Synthetic Long Song Title (Male Version).lrc"),
            "[00:01.00]Long suffix line",
        )
        .unwrap();
        let ctx = track_context(
            "Synthetic Long Song Title.flac",
            "Synthetic Long Song Title",
            "Synthetic Artist",
        );
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::LrcSynced);
        assert_eq!(resolution.document.lines[0].text, "Long suffix line");
        assert!(resolution.diagnostics.sidecar_candidates[0]
            .match_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("long filename phrase")));

        let _ = fs::remove_dir_all(&dir);
    }
}
