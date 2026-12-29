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
    pub synchronized: bool,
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

fn parse_time_tag(content: &str) -> Option<u64> {
    let (minutes_raw, rest) = content.trim().split_once(':')?;
    let minutes_raw = minutes_raw.trim();
    if minutes_raw.is_empty() || !minutes_raw.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let (seconds_raw, fraction_raw) = match rest.split_once('.') {
        Some((seconds, fraction)) => (seconds, Some(fraction)),
        None => (rest, None),
    };
    let seconds_raw = seconds_raw.trim();
    if seconds_raw.is_empty()
        || seconds_raw.len() > 2
        || !seconds_raw.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let minutes: u64 = minutes_raw.parse().ok()?;
    let seconds: u64 = seconds_raw.parse().ok()?;
    if seconds >= 60 {
        return None;
    }
    let millis = if let Some(fraction) = fraction_raw {
        let fraction = fraction.trim();
        if fraction.is_empty()
            || fraction.len() > 3
            || !fraction.chars().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let padded = format!("{fraction:0<3}");
        padded.parse::<u64>().ok()?
    } else {
        0
    };
    minutes
        .checked_mul(60_000)?
        .checked_add(seconds.checked_mul(1_000)?)?
        .checked_add(millis)
}

fn looks_like_time_tag(content: &str) -> bool {
    let Some((first, _)) = content.split_once(':') else {
        return false;
    };
    !first.trim().is_empty() && first.trim().chars().all(|c| c.is_ascii_digit())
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
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                push_message(
                    &mut parse_errors,
                    format!("Line {line_no}: unterminated bracket tag"),
                );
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

        if !times.is_empty() {
            let lyric_text = strip_enhanced_timestamps(rest.trim_end());
            let lyric_text = lyric_text.trim().to_string();
            if lyric_text.is_empty() {
                push_message(
                    &mut parse_errors,
                    format!("Line {line_no}: timestamped line has no lyric text"),
                );
            } else {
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

fn titles_compatible(track_title: &str, lyric_title: &str) -> bool {
    let track = strip_featured(&normalize_identity(track_title));
    let lyric = strip_featured(&normalize_identity(lyric_title));
    if track.is_empty() || lyric.is_empty() {
        return true;
    }
    if track == lyric {
        return true;
    }
    if version_markers(&track) != version_markers(&lyric) {
        return false;
    }
    let (shorter, longer) = if track.len() <= lyric.len() {
        (track.as_str(), lyric.as_str())
    } else {
        (lyric.as_str(), track.as_str())
    };
    shorter.len() >= 4 && contains_phrase(longer, shorter)
}

fn artist_tokens(normalized: &str) -> Vec<&str> {
    normalized
        .split_whitespace()
        .filter(|token| {
            token.len() > 1
                && !matches!(
                    *token,
                    "the" | "and" | "feat" | "ft" | "featuring" | "with" | "vs" | "x"
                )
        })
        .collect()
}

fn artists_compatible(track_artist: &str, lyric_artist: &str) -> bool {
    let track = strip_featured(&normalize_identity(track_artist));
    let lyric = strip_featured(&normalize_identity(lyric_artist));
    if track.is_empty() || lyric.is_empty() || track == lyric {
        return true;
    }
    if contains_phrase(&track, &lyric) || contains_phrase(&lyric, &track) {
        return true;
    }
    let track_tokens = artist_tokens(&track);
    let lyric_tokens = artist_tokens(&lyric);
    track_tokens
        .iter()
        .any(|token| lyric_tokens.contains(token))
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

fn discover_sidecars(audio_path: &Path) -> Vec<SidecarFile> {
    let Some(parent) = audio_path.parent() else {
        return Vec::new();
    };
    let Some(audio_stem) = audio_path.file_stem().and_then(|stem| stem.to_str()) else {
        return Vec::new();
    };
    let audio_stem_lower = audio_stem.to_lowercase();
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };

    let mut files = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // Do not follow symlinks: sidecars must be regular files in the same
        // directory, never a path pointing elsewhere.
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
            continue;
        };
        let format = match extension.to_ascii_lowercase().as_str() {
            "lrc" => SidecarFormat::Lrc,
            "txt" => SidecarFormat::Txt,
            _ => continue,
        };
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let exact_stem = stem == audio_stem;
        if !exact_stem && stem.to_lowercase() != audio_stem_lower {
            continue;
        }
        let Some(file_name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        files.push(SidecarFile {
            path,
            file_name,
            format,
            exact_stem,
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

fn resolve_with_embedded(
    audio_path: &Path,
    embedded: EmbeddedLyrics,
    context: &TrackContext,
) -> LyricsResolution {
    let analysis = analyze_embedded(&embedded, context);
    let sidecar_results: Vec<SidecarResult> = discover_sidecars(audio_path)
        .iter()
        .map(|file| process_sidecar(file, context))
        .collect();
    let language = embedded.language.clone();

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

    // 2. Synchronized local LRC.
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

    // 3. Embedded plain-text lyrics.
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

    // 4. Plain-text local LRC.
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

    // 5. Plain-text local `.txt` fallback.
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
            selected,
            accepted: result.accepted,
            reason: result.reason.clone(),
            synchronized: result.synchronized,
            line_count: result.line_count,
            timestamped_line_count: result.timestamped_line_count,
        });
    }

    let invalid = document.is_none()
        && (!rejected_reasons.is_empty()
            || !embedded.tag_errors.is_empty()
            || !sidecar_candidates.is_empty());
    let document = document.unwrap_or_else(|| {
        if invalid {
            LyricsDocument::invalid(language.clone())
        } else {
            LyricsDocument::not_found(language.clone())
        }
    });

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
        synchronized: document.synchronized,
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

/// Resolve local lyrics and diagnostics for a track using the priority:
/// embedded synchronized → local `.lrc` synchronized → embedded plain →
/// local `.lrc` plain → local `.txt` plain → invalid/not found.
pub fn resolve_lyrics(audio_path: &Path, format: &str, context: &TrackContext) -> LyricsResolution {
    let embedded = match metadata::extract_embedded_lyrics(audio_path, format) {
        Ok(embedded) => embedded,
        Err(error) => {
            let mut empty = EmbeddedLyrics::default();
            empty
                .tag_errors
                .push(format!("Embedded tag extraction failed: {error}"));
            empty
        }
    };
    resolve_with_embedded(audio_path, embedded, context)
}

pub fn load_lyrics_for_track(
    audio_path: &Path,
    format: &str,
    context: &TrackContext,
) -> LyricsResolution {
    resolve_lyrics(audio_path, format, context)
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
    fn identity_validation_rejects_conflicting_lrc_metadata_and_versions() {
        let dir = temp_dir("identity");
        let audio = dir.join("Song.flac");
        fs::write(&audio, b"not audio").unwrap();
        let ctx = context("Kichchu Chaini Aami", "Anirban Bhattacharya");

        // Version mismatch: "(Male Version)" is not present on the track title.
        fs::write(
            dir.join("Song.lrc"),
            "[ti:Kichchu Chaini Aami (Male Version)]\n[ar:Anirban Bhattacharya]\n[00:01.00]Wrong version\n",
        )
        .unwrap();
        let resolution = resolve_with_embedded(&audio, EmbeddedLyrics::default(), &ctx);
        assert_eq!(resolution.document.source, LyricsSource::Invalid);
        assert!(!resolution.document.has_lyrics());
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
}
