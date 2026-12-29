//! Read-only metadata and embedded artwork extraction for FLAC and WAV files.
//!
//! FLAC Vorbis comments, FLAC PICTURE blocks, WAV `LIST INFO` tags, and WAV
//! `id3 ` chunks are parsed through Symphonia. Original audio files are only
//! ever opened read-only; nothing in this module writes to them.

use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::common::Limit;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{
    MetadataOptions, MetadataReader, RawValue, StandardTag, StandardVisualKey, Tag, Visual,
};
use symphonia::default::meta::Id3v2Reader;

/// Largest embedded artwork accepted for storage. Larger images are ignored so
/// a pathological tag cannot consume unbounded memory or disk space.
pub const MAX_ARTWORK_BYTES: usize = 10 * 1024 * 1024;
/// Largest WAV `id3 ` chunk read for metadata parsing.
const MAX_WAV_ID3_CHUNK_BYTES: usize = 16 * 1024 * 1024;
/// Largest WAV `LIST/INFO` chunk read for metadata parsing.
const MAX_WAV_INFO_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// Upper bound on stored text tag values (characters).
const MAX_TEXT_CHARS: usize = 1024;
/// Upper bound on stored date strings (characters).
const MAX_DATE_CHARS: usize = 64;
/// Upper bound on embedded/local lyrics text retained in memory.
const MAX_LYRICS_CHARS: usize = 200_000;
/// Upper bound on a FLAC VorbisComment block read for lyrics extraction.
const MAX_FLAC_LYRICS_BLOCK_BYTES: usize = 4 * 1024 * 1024;

/// One timed lyric line extracted from a format-native synchronized source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedTimedLine {
    pub time_ms: u64,
    pub text: String,
}

/// One text lyric tag value together with the actual tag name it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbeddedLyricsCandidate {
    pub tag: String,
    pub text: String,
}

/// Embedded lyrics extracted from audio file tags. Kept independent from the
/// regular metadata fields so large multiline lyric content never affects
/// normal tag sanitization or artwork extraction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmbeddedLyrics {
    /// LRC-formatted synchronized text candidates (e.g. FLAC `SYNCEDLYRICS`).
    pub synced: Vec<EmbeddedLyricsCandidate>,
    /// Unsynchronized/plain text candidates (e.g. FLAC `LYRICS`, ID3 `USLT`).
    pub unsynced: Vec<EmbeddedLyricsCandidate>,
    /// Pre-timed lines (e.g. ID3v2 SYLT).
    pub timed_lines: Vec<EmbeddedTimedLine>,
    /// Actual tag name that supplied `timed_lines`.
    pub timed_lines_tag: Option<String>,
    /// ISO-639-2 language code when supplied by the tag.
    pub language: Option<String>,
    /// Non-fatal extraction issues (empty tags, unsupported SYLT timestamps).
    pub tag_errors: Vec<String>,
    /// Every lyric-looking tag encountered, including empty tags.
    pub tags_seen: Vec<String>,
}

impl EmbeddedLyrics {
    fn note_tag(&mut self, tag: &str) {
        let tag = tag.trim();
        if !tag.is_empty() && !self.tags_seen.iter().any(|seen| seen == tag) {
            self.tags_seen.push(tag.to_string());
        }
    }

    fn push_synced(&mut self, tag: &str, text: &str) {
        if !self.synced.iter().any(|candidate| candidate.text == text) {
            self.synced.push(EmbeddedLyricsCandidate {
                tag: tag.to_string(),
                text: text.to_string(),
            });
        }
    }

    fn push_unsynced(&mut self, tag: &str, text: &str) {
        if !self.unsynced.iter().any(|candidate| candidate.text == text) {
            self.unsynced.push(EmbeddedLyricsCandidate {
                tag: tag.to_string(),
                text: text.to_string(),
            });
        }
    }

    fn push_error(&mut self, message: String) {
        if !self.tag_errors.contains(&message) {
            self.tag_errors.push(message);
        }
    }
}

fn clean_lyrics_text(value: &str) -> Option<String> {
    let cleaned = value
        .trim_matches('\0')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    if cleaned.trim().is_empty() {
        return None;
    }
    Some(cleaned.chars().take(MAX_LYRICS_CHARS).collect())
}

fn raw_value_lyrics_text(value: &RawValue) -> Option<String> {
    match value {
        RawValue::String(text) => clean_lyrics_text(text.as_ref()),
        RawValue::StringList(list) => clean_lyrics_text(&list.join("\n")),
        _ => None,
    }
}

/// Extract embedded lyrics from FLAC Vorbis comments or WAV ID3v2 chunks.
/// FLAC files are parsed with a targeted metadata-block reader so large
/// artwork blocks are skipped rather than decoded for a lyrics request.
pub fn extract_embedded_lyrics(path: &Path, format: &str) -> Result<EmbeddedLyrics, String> {
    if format == "flac" {
        if let Some(lyrics) = read_flac_vorbis_lyrics(path) {
            return Ok(lyrics);
        }
    }
    if format == "wav" {
        let (_info_chunk, id3_chunk) = read_wav_metadata_chunks(path);
        if let Some(chunk) = id3_chunk {
            if let Some(tags) = parse_id3_tags(&chunk) {
                return Ok(embedded_lyrics_from_tags(&tags));
            }
        }
        return Ok(EmbeddedLyrics::default());
    }

    let file = File::open(path).map_err(|err| format!("cannot open audio file: {err}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|ext| ext.to_str()) {
        hint.with_extension(extension);
    }
    let options = MetadataOptions::default()
        .limit_tag_bytes(Limit::Maximum(2 * 1024 * 1024))
        .limit_visual_bytes(Limit::Maximum(0));
    let mut format_reader = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), options)
        .map_err(|err| format!("cannot read audio metadata: {err}"))?;
    let mut lyrics = EmbeddedLyrics::default();
    if let Some(revision) = format_reader.metadata().skip_to_latest() {
        lyrics = embedded_lyrics_from_tags(&revision.media.tags);
    }
    Ok(lyrics)
}

fn embedded_lyrics_from_tags(tags: &[Tag]) -> EmbeddedLyrics {
    let mut lyrics = EmbeddedLyrics::default();
    for tag in tags {
        let raw_tag_name = tag.raw.key.trim();
        if let Some(StandardTag::Lyrics(text)) = &tag.std {
            if let Some(cleaned) = clean_lyrics_text(text.as_ref()) {
                lyrics.push_unsynced(
                    if raw_tag_name.is_empty() {
                        "USLT"
                    } else {
                        raw_tag_name
                    },
                    &cleaned,
                );
            }
        }
        let key = raw_tag_name.to_ascii_lowercase();
        if key == "uslt" {
            lyrics.note_tag("USLT");
            if let Some(sub_fields) = tag.raw.sub_fields.as_deref() {
                for field in sub_fields {
                    if field.field.eq_ignore_ascii_case("LANGUAGE") {
                        if let RawValue::String(language) = &field.value {
                            let language = language.trim();
                            if !language.is_empty() && lyrics.language.is_none() {
                                lyrics.language = Some(language.to_string());
                            }
                        }
                    }
                }
            }
            match raw_value_lyrics_text(&tag.raw.value) {
                Some(text) => lyrics.push_unsynced("USLT", &text),
                None => {
                    lyrics.push_error("ID3 USLT lyrics frame is empty or unreadable".to_string())
                }
            }
            continue;
        }
        match key.as_str() {
            "sylt" => {
                lyrics.note_tag("SYLT");
                if let RawValue::Binary(data) = &tag.raw.value {
                    let (language, lines) = parse_sylt_frame(data.as_ref());
                    if lyrics.language.is_none() {
                        lyrics.language = language;
                    }
                    if lines.is_empty() {
                        lyrics.push_error(
                            "ID3 SYLT frame has no usable millisecond-timed lines".to_string(),
                        );
                    } else if lyrics.timed_lines.is_empty() {
                        lyrics.timed_lines = lines;
                        lyrics.timed_lines_tag = Some("SYLT".to_string());
                    }
                } else {
                    lyrics.push_error("ID3 SYLT frame is not binary data".to_string());
                }
            }
            "lyrics" | "unsyncedlyrics" | "unsynced_lyrics" | "unsynced lyrics" => {
                lyrics.note_tag(raw_tag_name);
                match raw_value_lyrics_text(&tag.raw.value) {
                    Some(text) => lyrics.push_unsynced(raw_tag_name, &text),
                    None => lyrics.push_error(format!("Lyrics tag {raw_tag_name} is empty")),
                }
            }
            "syncedlyrics" | "synced_lyrics" | "synced lyrics" => {
                lyrics.note_tag(raw_tag_name);
                match raw_value_lyrics_text(&tag.raw.value) {
                    Some(text) => lyrics.push_synced(raw_tag_name, &text),
                    None => lyrics.push_error(format!("Lyrics tag {raw_tag_name} is empty")),
                }
            }
            _ => {}
        }
    }
    lyrics
}

fn parse_id3_tags(chunk: &[u8]) -> Option<Vec<Tag>> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(chunk.to_vec())), Default::default());
    let mut reader = Id3v2Reader::try_new(mss, MetadataOptions::default()).ok()?;
    let buffer = reader.read_all().ok()?;
    Some(buffer.revision.media.tags.clone())
}

fn read_flac_vorbis_lyrics(path: &Path) -> Option<EmbeddedLyrics> {
    let mut file = File::open(path).ok()?;
    let mut marker = [0u8; 4];
    file.read_exact(&mut marker).ok()?;
    if &marker != b"fLaC" {
        return None;
    }
    let mut offset = 4u64;
    loop {
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0u8; 4];
        file.read_exact(&mut header).ok()?;
        let is_last = header[0] & 0x80 != 0;
        let block_type = header[0] & 0x7f;
        let block_len = ((header[1] as u32) << 16) | ((header[2] as u32) << 8) | header[3] as u32;
        let data_pos = offset.checked_add(4)?;
        let data_end = data_pos.checked_add(u64::from(block_len))?;
        if block_type == 4 && block_len as usize <= MAX_FLAC_LYRICS_BLOCK_BYTES {
            let mut data = vec![0u8; block_len as usize];
            file.seek(SeekFrom::Start(data_pos)).ok()?;
            file.read_exact(&mut data).ok()?;
            return Some(parse_vorbis_comment_lyrics(&data));
        }
        if is_last {
            break;
        }
        offset = data_end;
    }
    None
}

fn parse_vorbis_comment_lyrics(data: &[u8]) -> EmbeddedLyrics {
    let mut lyrics = EmbeddedLyrics::default();
    let mut pos = 0usize;
    let read_u32 = |data: &[u8], pos: &mut usize| -> Option<u32> {
        if *pos + 4 > data.len() {
            return None;
        }
        let value =
            u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
        *pos += 4;
        Some(value)
    };
    let vendor_len = match read_u32(data, &mut pos) {
        Some(value) => value as usize,
        None => return lyrics,
    };
    if pos
        .checked_add(vendor_len)
        .is_none_or(|end| end > data.len())
    {
        return lyrics;
    }
    pos += vendor_len;
    let count = match read_u32(data, &mut pos) {
        Some(value) => value,
        None => return lyrics,
    };
    for _ in 0..count.min(4096) {
        let len = match read_u32(data, &mut pos) {
            Some(value) => value as usize,
            None => break,
        };
        let Some(end) = pos.checked_add(len) else {
            break;
        };
        if end > data.len() {
            break;
        }
        let comment = String::from_utf8_lossy(&data[pos..end]);
        pos = end;
        let Some((key, value)) = comment.split_once('=') else {
            continue;
        };
        let tag_name = key.trim();
        let key = tag_name.to_ascii_lowercase();
        let lyric_key = matches!(
            key.as_str(),
            "lyrics"
                | "unsyncedlyrics"
                | "unsynced_lyrics"
                | "unsynced lyrics"
                | "syncedlyrics"
                | "synced_lyrics"
                | "synced lyrics"
        );
        if lyric_key {
            lyrics.note_tag(tag_name);
        }
        let cleaned = clean_lyrics_text(value);
        if lyric_key && cleaned.is_none() {
            lyrics.push_error(format!("Vorbis tag {tag_name} is empty"));
            continue;
        }
        let Some(cleaned) = cleaned else {
            if key == "language" {
                let language = value.trim();
                if !language.is_empty() && language.len() <= 16 && lyrics.language.is_none() {
                    lyrics.language = Some(language.to_string());
                }
            }
            continue;
        };
        match key.as_str() {
            "lyrics" | "unsyncedlyrics" | "unsynced_lyrics" | "unsynced lyrics" => {
                lyrics.push_unsynced(tag_name, &cleaned);
            }
            "syncedlyrics" | "synced_lyrics" | "synced lyrics" => {
                lyrics.push_synced(tag_name, &cleaned);
            }
            "language" => {
                if lyrics.language.is_none() && cleaned.len() <= 16 {
                    lyrics.language = Some(cleaned);
                }
            }
            _ => {}
        }
    }
    lyrics
}

/// Parse an ID3v2 SYLT frame (millisecond timestamps only). Returns the
/// ISO-639-2 language (when present) and timed lyric lines.
pub fn parse_sylt_frame(data: &[u8]) -> (Option<String>, Vec<EmbeddedTimedLine>) {
    if data.len() < 6 {
        return (None, Vec::new());
    }
    let encoding = data[0];
    let language = {
        let raw = &data[1..4];
        if raw
            .iter()
            .all(|byte| byte.is_ascii_alphabetic() || *byte == 0)
        {
            let text = String::from_utf8_lossy(raw).trim_matches('\0').to_string();
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        } else {
            None
        }
    };
    let timestamp_format = data[4];
    if timestamp_format != 2 {
        // MPEG-frame based SYLT timestamps cannot be converted reliably without
        // codec frame timing; do not guess.
        return (language, Vec::new());
    }
    let mut pos = 6usize;
    // Skip the content descriptor.
    if read_id3_encoded_string(data, &mut pos, encoding, true).is_none() {
        return (language, Vec::new());
    }
    let mut lines = Vec::new();
    while pos < data.len() {
        let Some(text) = read_id3_encoded_string(data, &mut pos, encoding, true) else {
            break;
        };
        if pos + 4 > data.len() {
            break;
        }
        let time_ms =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as u64;
        pos += 4;
        let text = text.trim_matches('\0').trim().to_string();
        if !text.is_empty() {
            lines.push(EmbeddedTimedLine { time_ms, text });
        }
    }
    (language, lines)
}

fn read_id3_encoded_string(
    data: &[u8],
    pos: &mut usize,
    encoding: u8,
    terminated: bool,
) -> Option<String> {
    if *pos >= data.len() {
        return None;
    }
    let wide = matches!(encoding, 1 | 2);
    let terminator_len = if wide { 2 } else { 1 };
    let start = *pos;
    let mut end = data.len();
    if terminated {
        let mut scan = start;
        if wide && (scan - start) % 2 == 1 {
            scan += 1;
        }
        let mut found = false;
        while scan + terminator_len <= data.len() {
            if data[scan..scan + terminator_len]
                .iter()
                .all(|&byte| byte == 0)
            {
                end = scan;
                *pos = scan + terminator_len;
                found = true;
                break;
            }
            scan += terminator_len;
        }
        if !found {
            end = data.len();
            *pos = data.len();
        }
    } else {
        *pos = data.len();
    }
    let bytes = &data[start..end.min(data.len())];
    let text = match encoding {
        0 => bytes.iter().map(|&byte| byte as char).collect::<String>(),
        1 => decode_utf16(bytes, true),
        2 => decode_utf16(bytes, false),
        3 => String::from_utf8_lossy(bytes).into_owned(),
        _ => return None,
    };
    Some(text)
}

fn decode_utf16(bytes: &[u8], with_bom: bool) -> String {
    let mut chunks = bytes.chunks_exact(2);
    let mut units: Vec<u16> = chunks
        .by_ref()
        .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]))
        .collect();
    if with_bom && !units.is_empty() {
        if units[0] == 0xFEFF {
            units.remove(0);
        } else if units[0] == 0xFFFE {
            units.remove(0);
            units = units.into_iter().map(|unit| unit.swap_bytes()).collect();
        }
    } else if !with_bom {
        // ID3 UTF-16BE.
    } else {
        // Without an explicit BOM, ID3 UTF-16 defaults to little-endian on
        // several writers; detect from zero bytes in the first unit.
        if let Some(first) = units.first().copied() {
            if first & 0xFF00 == 0 && first & 0x00FF != 0 {
                units = units.into_iter().map(|unit| unit.swap_bytes()).collect();
            }
        }
    }
    String::from_utf16_lossy(&units)
}

/// Validated embedded artwork bytes and their detected image type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtworkData {
    pub bytes: Vec<u8>,
    pub mime_type: &'static str,
    pub extension: &'static str,
}

/// Normalized metadata and artwork read from one audio file. Missing or
/// malformed tags simply leave the corresponding field as `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub date: Option<String>,
    pub composer: Option<String>,
    pub comment: Option<String>,
    pub artwork: Option<ArtworkData>,
}

impl ExtractedMetadata {
    /// Whether at least one metadata field or artwork was found.
    pub fn has_content(&self) -> bool {
        self.title.is_some()
            || self.artist.is_some()
            || self.album.is_some()
            || self.album_artist.is_some()
            || self.genre.is_some()
            || self.track_number.is_some()
            || self.disc_number.is_some()
            || self.year.is_some()
            || self.date.is_some()
            || self.composer.is_some()
            || self.comment.is_some()
            || self.artwork.is_some()
    }

    /// Fill in fields that are still unset from `other`. Existing values win.
    fn merge_missing(&mut self, other: ExtractedMetadata) {
        if self.title.is_none() {
            self.title = other.title;
        }
        if self.artist.is_none() {
            self.artist = other.artist;
        }
        if self.album.is_none() {
            self.album = other.album;
        }
        if self.album_artist.is_none() {
            self.album_artist = other.album_artist;
        }
        if self.genre.is_none() {
            self.genre = other.genre;
        }
        if self.track_number.is_none() {
            self.track_number = other.track_number;
        }
        if self.disc_number.is_none() {
            self.disc_number = other.disc_number;
        }
        if self.year.is_none() {
            self.year = other.year;
        }
        if self.date.is_none() {
            self.date = other.date;
        }
        if self.composer.is_none() {
            self.composer = other.composer;
        }
        if self.comment.is_none() {
            self.comment = other.comment;
        }
        if self.artwork.is_none() {
            self.artwork = other.artwork;
        }
    }
}

/// Open `path` read-only and extract embedded metadata and artwork. Any error
/// reading tags is reported to the caller; the audio header itself is validated
/// separately by [`crate::audio::decoder::TrackDecoder`].
pub fn extract_file_metadata(path: &Path, format: &str) -> Result<ExtractedMetadata, String> {
    let file = File::open(path).map_err(|err| format!("cannot open audio file: {err}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|ext| ext.to_str()) {
        hint.with_extension(extension);
    }
    let options = MetadataOptions::default()
        .limit_tag_bytes(Limit::Maximum(1024 * 1024))
        .limit_visual_bytes(Limit::Maximum(MAX_ARTWORK_BYTES));
    let mut format_reader = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), options)
        .map_err(|err| format!("cannot read audio metadata: {err}"))?;

    let mut extracted = {
        let mut metadata = format_reader.metadata();
        match metadata.skip_to_latest() {
            Some(revision) => from_tags_and_visuals(&revision.media.tags, &revision.media.visuals),
            None => ExtractedMetadata::default(),
        }
    };

    // Symphonia's WAV reader parses `LIST/INFO` and ignores `id3 ` chunks, but
    // does not expose the INFO metadata on the reader (and never parses the
    // ID3 chunk), so read both directly from the RIFF container.
    if format == "wav" {
        let (info_chunk, id3_chunk) = read_wav_metadata_chunks(path);
        if let Some(info) = info_chunk {
            extracted.merge_missing(parse_riff_info(&info));
        }
        if let Some(id3) = id3_chunk {
            if let Some(metadata) = parse_wav_id3_metadata(&id3) {
                extracted.merge_missing(metadata);
            }
        }
    }
    Ok(extracted)
}

/// Validate raw image bytes and detect the image type from magic bytes rather
/// than trusting an embedded MIME label.
pub fn validate_artwork_image(data: &[u8]) -> Option<(&'static str, &'static str)> {
    if data.is_empty() || data.len() > MAX_ARTWORK_BYTES {
        return None;
    }
    if data.len() >= 24
        && data.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a])
        && &data[8..12] == [0, 0, 0, 13]
        && &data[12..16] == b"IHDR"
    {
        return Some(("image/png", "png"));
    }
    if data.len() >= 3 && data[0] == 0xff && data[1] == 0xd8 && data[2] == 0xff {
        return Some(("image/jpeg", "jpg"));
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some(("image/gif", "gif"));
    }
    if data.len() >= 14 && data.starts_with(b"BM") {
        return Some(("image/bmp", "bmp"));
    }
    if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        return Some(("image/webp", "webp"));
    }
    None
}

fn from_tags_and_visuals(tags: &[Tag], visuals: &[Visual]) -> ExtractedMetadata {
    let mut extracted = ExtractedMetadata::default();

    for tag in tags {
        if let Some(std) = &tag.std {
            match std {
                StandardTag::TrackTitle(value) => set_text(&mut extracted.title, value),
                StandardTag::Artist(value) => set_text(&mut extracted.artist, value),
                StandardTag::Album(value) => set_text(&mut extracted.album, value),
                StandardTag::AlbumArtist(value) => set_text(&mut extracted.album_artist, value),
                StandardTag::Genre(value) => set_text(&mut extracted.genre, value),
                StandardTag::Composer(value) => set_text(&mut extracted.composer, value),
                StandardTag::Comment(value) => set_text(&mut extracted.comment, value),
                StandardTag::TrackNumber(number) => {
                    set_number(&mut extracted.track_number, *number)
                }
                StandardTag::DiscNumber(number) => set_number(&mut extracted.disc_number, *number),
                StandardTag::RecordingDate(value)
                | StandardTag::ReleaseDate(value)
                | StandardTag::OriginalReleaseDate(value)
                | StandardTag::OriginalRecordingDate(value) => set_date(&mut extracted, value),
                StandardTag::RecordingYear(year)
                | StandardTag::ReleaseYear(year)
                | StandardTag::OriginalReleaseYear(year)
                | StandardTag::OriginalRecordingYear(year) => {
                    set_year(&mut extracted, u32::from(*year))
                }
                _ => {}
            }
        }
        apply_raw_fallback(&mut extracted, tag);
    }

    extracted.artwork = select_artwork(visuals);
    extracted
}

fn apply_raw_fallback(extracted: &mut ExtractedMetadata, tag: &Tag) {
    let key = tag.raw.key.trim().to_ascii_lowercase();
    if key.is_empty() {
        return;
    }
    let Some(text) = raw_value_text(&tag.raw.value) else {
        return;
    };
    match key.as_str() {
        "title" | "inam" | "titl" => set_text(&mut extracted.title, &text),
        "artist" | "iart" => set_text(&mut extracted.artist, &text),
        "album" | "iprd" => set_text(&mut extracted.album, &text),
        "album artist" | "albumartist" | "album_artist" => {
            set_text(&mut extracted.album_artist, &text)
        }
        "genre" | "ignr" => set_text(&mut extracted.genre, &text),
        "composer" | "imus" => set_text(&mut extracted.composer, &text),
        "comment" | "description" | "icmt" | "cmnt" | "comm" => {
            set_text(&mut extracted.comment, &text)
        }
        "tracknumber" | "track" | "trck" | "itrk" | "iprt" => {
            set_parsed_number(&mut extracted.track_number, &text)
        }
        "discnumber" | "disc" | "disk" | "disknumber" | "tpos" => {
            set_parsed_number(&mut extracted.disc_number, &text)
        }
        "date" | "year" | "icrd" | "tdrc" | "tyer" | "tdat" => set_date(extracted, &text),
        _ => {}
    }
}

fn raw_value_text(value: &RawValue) -> Option<String> {
    match value {
        RawValue::String(text) => Some(text.as_ref().clone()),
        RawValue::StringList(list) => list.first().cloned(),
        RawValue::UnsignedInt(value) => Some(value.to_string()),
        RawValue::SignedInt(value) => Some(value.to_string()),
        RawValue::Float(value) => Some(value.to_string()),
        RawValue::Boolean(value) => Some(value.to_string()),
        RawValue::Flag | RawValue::Binary(_) => None,
        _ => None,
    }
}

fn select_artwork(visuals: &[Visual]) -> Option<ArtworkData> {
    let mut fallback = None;
    for visual in visuals {
        if visual.usage == Some(StandardVisualKey::FrontCover) {
            if let Some(artwork) = artwork_from_bytes(&visual.data) {
                return Some(artwork);
            }
        } else if fallback.is_none() {
            if let Some(artwork) = artwork_from_bytes(&visual.data) {
                fallback = Some(artwork);
            }
        }
    }
    fallback
}

fn artwork_from_bytes(bytes: &[u8]) -> Option<ArtworkData> {
    let (mime_type, extension) = validate_artwork_image(bytes)?;
    Some(ArtworkData {
        bytes: bytes.to_vec(),
        mime_type,
        extension,
    })
}

fn set_text(slot: &mut Option<String>, value: &str) {
    if slot.is_none() {
        *slot = sanitize_text(value);
    }
}

fn set_number(slot: &mut Option<u32>, value: u64) {
    if slot.is_none() {
        *slot = u32::try_from(value).ok().filter(|&number| number > 0);
    }
}

fn set_parsed_number(slot: &mut Option<u32>, value: &str) {
    if slot.is_none() {
        *slot = parse_leading_number(value);
    }
}

fn set_year(extracted: &mut ExtractedMetadata, year: u32) {
    if extracted.year.is_none() && (1..=9999).contains(&year) {
        extracted.year = Some(year);
    }
}

fn set_date(extracted: &mut ExtractedMetadata, value: &str) {
    let Some(clean) = sanitize_text(value) else {
        return;
    };
    if extracted.date.is_none() {
        extracted.date = Some(clean.chars().take(MAX_DATE_CHARS).collect());
    }
    if extracted.year.is_none() {
        extracted.year = parse_year(&clean);
    }
}

fn parse_leading_number(value: &str) -> Option<u32> {
    let digits: String = value
        .trim()
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u32>().ok().filter(|&number| number > 0)
}

fn parse_year(value: &str) -> Option<u32> {
    let mut run = String::new();
    for ch in value.chars() {
        if ch.is_ascii_digit() {
            run.push(ch);
        } else if !run.is_empty() {
            if let Some(year) = year_from_run(&run) {
                return Some(year);
            }
            run.clear();
        }
    }
    year_from_run(&run)
}

fn year_from_run(run: &str) -> Option<u32> {
    if run.len() < 4 {
        return None;
    }
    run.get(..4)
        .and_then(|prefix| prefix.parse::<u32>().ok())
        .filter(|&year| (1000..=9999).contains(&year))
}

/// Normalize a tag value: drop NULs, collapse control/whitespace characters to
/// single spaces, trim, and cap the length.
fn sanitize_text(value: &str) -> Option<String> {
    let mut cleaned = String::new();
    let mut previous_space = false;
    for ch in value.chars() {
        if ch == '\0' {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !cleaned.is_empty() && !previous_space {
                cleaned.push(' ');
                previous_space = true;
            }
        } else {
            cleaned.push(ch);
            previous_space = false;
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_TEXT_CHARS).collect())
}

fn parse_wav_id3_metadata(chunk: &[u8]) -> Option<ExtractedMetadata> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(chunk.to_vec())), Default::default());
    let mut reader = Id3v2Reader::try_new(mss, MetadataOptions::default()).ok()?;
    let buffer = reader.read_all().ok()?;
    Some(from_tags_and_visuals(
        &buffer.revision.media.tags,
        &buffer.revision.media.visuals,
    ))
}

/// Parse a WAV `LIST/INFO` payload (starting right after the `INFO` form type).
fn parse_riff_info(data: &[u8]) -> ExtractedMetadata {
    let mut extracted = ExtractedMetadata::default();
    let mut position = 0usize;
    while position + 8 <= data.len() {
        let id = &data[position..position + 4];
        let size = u32::from_le_bytes([
            data[position + 4],
            data[position + 5],
            data[position + 6],
            data[position + 7],
        ]) as usize;
        let start = position + 8;
        let Some(end) = start.checked_add(size) else {
            break;
        };
        if end > data.len() {
            break;
        }
        let value = String::from_utf8_lossy(&data[start..end]);
        apply_wav_info_tag(&mut extracted, id, &value);

        let padded = size.checked_add(size & 1).unwrap_or(size);
        let Some(next) = start.checked_add(padded) else {
            break;
        };
        if next <= position {
            break;
        }
        position = next;
    }
    extracted
}

fn apply_wav_info_tag(extracted: &mut ExtractedMetadata, id: &[u8], value: &str) {
    let key = String::from_utf8_lossy(id).trim().to_ascii_lowercase();
    match key.as_str() {
        "inam" | "titl" => set_text(&mut extracted.title, value),
        "iart" => set_text(&mut extracted.artist, value),
        "iprd" => set_text(&mut extracted.album, value),
        "iaar" => set_text(&mut extracted.album_artist, value),
        "ignr" | "isgn" => set_text(&mut extracted.genre, value),
        "icrd" | "idit" | "year" => set_date(extracted, value),
        "itrk" | "iprt" | "trck" => set_parsed_number(&mut extracted.track_number, value),
        "imus" => set_text(&mut extracted.composer, value),
        "icmt" | "cmnt" | "comm" => set_text(&mut extracted.comment, value),
        _ => {}
    }
}

/// Walk the top-level RIFF chunks of a WAV file once and return the payloads
/// of the first `LIST/INFO` chunk (after its form type) and the first
/// `id3 ` / `ID3 ` chunk, both bounded in size.
fn read_wav_metadata_chunks(path: &Path) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let mut info_chunk: Option<Vec<u8>> = None;
    let mut id3_chunk: Option<Vec<u8>> = None;

    let Ok(mut file) = File::open(path) else {
        return (None, None);
    };
    let Ok(file_len) = file.metadata().map(|meta| meta.len()) else {
        return (None, None);
    };
    let mut header = [0u8; 12];
    if file.read_exact(&mut header).is_err()
        || &header[0..4] != b"RIFF"
        || &header[8..12] != b"WAVE"
    {
        return (None, None);
    }

    let mut pos: u64 = 12;
    while pos.checked_add(8).is_some_and(|end| end <= file_len) {
        if file.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut chunk_header = [0u8; 8];
        if file.read_exact(&mut chunk_header).is_err() {
            break;
        }
        let Some(data_pos) = pos.checked_add(8) else {
            break;
        };
        let size = u32::from_le_bytes([
            chunk_header[4],
            chunk_header[5],
            chunk_header[6],
            chunk_header[7],
        ]) as u64;
        let chunk_id = &chunk_header[0..4];

        if info_chunk.is_none() && chunk_id == b"LIST" {
            if size >= 4 && size <= MAX_WAV_INFO_CHUNK_BYTES as u64 {
                if let Some(end) = data_pos.checked_add(size) {
                    if end <= file_len {
                        let mut data = vec![0u8; size as usize];
                        if file.read_exact(&mut data).is_ok() && &data[0..4] == b"INFO" {
                            info_chunk = Some(data[4..].to_vec());
                        }
                    }
                }
            }
        } else if id3_chunk.is_none() && (chunk_id == b"id3 " || chunk_id == b"ID3 ") {
            if size > 0 && size <= MAX_WAV_ID3_CHUNK_BYTES as u64 {
                if let Some(end) = data_pos.checked_add(size) {
                    if end <= file_len {
                        let mut data = vec![0u8; size as usize];
                        if file.read_exact(&mut data).is_ok() {
                            id3_chunk = Some(data);
                        }
                    }
                }
            }
        }

        if info_chunk.is_some() && id3_chunk.is_some() {
            break;
        }
        let Some(padded) = size.checked_add(size & 1) else {
            break;
        };
        let Some(next) = data_pos.checked_add(padded) else {
            break;
        };
        if next <= pos {
            break;
        }
        pos = next;
    }

    (info_chunk, id3_chunk)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_BYTES: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, b'I', b'D', b'A', b'T', 0x78, 0xda, 0x63, 0xfc,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00,
        0x00, 0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn validates_artwork_types_and_limits() {
        assert_eq!(
            validate_artwork_image(PNG_BYTES),
            Some(("image/png", "png"))
        );
        assert_eq!(
            validate_artwork_image(&[0xff, 0xd8, 0xff, 0xe0]),
            Some(("image/jpeg", "jpg"))
        );
        assert_eq!(
            validate_artwork_image(b"GIF89a\x01\x00\x01\x00"),
            Some(("image/gif", "gif"))
        );
        assert_eq!(
            validate_artwork_image(b"BM\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00"),
            Some(("image/bmp", "bmp"))
        );
        assert_eq!(
            validate_artwork_image(b"RIFF\x00\x00\x00\x00WEBPVP8 "),
            Some(("image/webp", "webp"))
        );
        assert_eq!(validate_artwork_image(b""), None);
        assert_eq!(validate_artwork_image(b"not an image at all"), None);
        assert_eq!(validate_artwork_image(b"<svg></svg>"), None);

        let mut oversized = vec![0u8; MAX_ARTWORK_BYTES + 1];
        oversized[..8].copy_from_slice(&PNG_BYTES[..8]);
        assert_eq!(validate_artwork_image(&oversized), None);
    }

    #[test]
    fn normalizes_text_and_parses_numbers_dates() {
        assert_eq!(
            sanitize_text("\0  Hello \n\t world \0 "),
            Some("Hello world".to_string())
        );
        assert_eq!(sanitize_text(" \0\n "), None);
        let long = "a".repeat(MAX_TEXT_CHARS + 50);
        assert_eq!(
            sanitize_text(&long).unwrap().chars().count(),
            MAX_TEXT_CHARS
        );

        assert_eq!(parse_leading_number("03/12"), Some(3));
        assert_eq!(parse_leading_number(" 7 "), Some(7));
        assert_eq!(parse_leading_number("0/2"), None);
        assert_eq!(parse_leading_number("disc one"), None);

        assert_eq!(parse_year("2021-05-01"), Some(2021));
        assert_eq!(parse_year("05/2021"), Some(2021));
        assert_eq!(parse_year("not a year"), None);
    }

    #[test]
    fn parses_riff_info_and_ignores_malformed_chunks() {
        let mut data = Vec::new();
        data.extend_from_slice(b"INAM");
        data.extend_from_slice(&6u32.to_le_bytes());
        data.extend_from_slice(b"Title\0");
        data.extend_from_slice(b"IART");
        data.extend_from_slice(&4u32.to_le_bytes());
        data.extend_from_slice(b"Art\0");
        // Truncated chunk header must stop parsing without panicking.
        data.extend_from_slice(b"IALB\xff\xff\xff\xff");

        let metadata = parse_riff_info(&data);
        assert_eq!(metadata.title.as_deref(), Some("Title"));
        assert_eq!(metadata.artist.as_deref(), Some("Art"));
        assert_eq!(metadata.album, None);

        assert!(parse_riff_info(b"").title.is_none());
        assert!(parse_riff_info(b"INAM").title.is_none());
    }

    fn write_synthetic_flac_with_comments(path: &Path, comments: &[&str]) {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"fLaC");
        // Non-final STREAMINFO metadata block (34 bytes, skipped by lyrics reader).
        bytes.push(0x00);
        bytes.extend_from_slice(&[0x00, 0x00, 34]);
        bytes.extend_from_slice(&[0u8; 34]);

        let mut block = Vec::new();
        let vendor = b"synthetic";
        block.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        block.extend_from_slice(vendor);
        block.extend_from_slice(&(comments.len() as u32).to_le_bytes());
        for comment in comments {
            let comment_bytes = comment.as_bytes();
            block.extend_from_slice(&(comment_bytes.len() as u32).to_le_bytes());
            block.extend_from_slice(comment_bytes);
        }
        let len = block.len() as u32;
        bytes.push(0x84); // last block, type 4 (VORBIS_COMMENT)
        bytes.push(((len >> 16) & 0xff) as u8);
        bytes.push(((len >> 8) & 0xff) as u8);
        bytes.push((len & 0xff) as u8);
        bytes.extend_from_slice(&block);
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn extracts_flac_embedded_lyrics_case_insensitively_with_unicode() {
        let dir = std::env::temp_dir().join(format!(
            "my-music-player-metadata-lyrics-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lyrics.flac");
        write_synthetic_flac_with_comments(
            &path,
            &[
                "ARTIST=শিল্পী",
                "lyrics=প্রথম লাইন\nSecond line — punctuation!",
                "UNSYNCEDLYRICS=Second plain value",
                "LYRICS=",
                "SyncedLyrics=[00:01.00]প্রথম\n[00:02.50]Second",
            ],
        );
        let lyrics = extract_embedded_lyrics(&path, "flac").unwrap();
        assert_eq!(lyrics.unsynced.len(), 2);
        assert_eq!(lyrics.unsynced[0].tag, "lyrics");
        assert_eq!(
            lyrics.unsynced[0].text,
            "প্রথম লাইন\nSecond line — punctuation!"
        );
        assert_eq!(lyrics.unsynced[1].tag, "UNSYNCEDLYRICS");
        assert_eq!(lyrics.unsynced[1].text, "Second plain value");
        assert_eq!(lyrics.synced.len(), 1);
        assert_eq!(lyrics.synced[0].tag, "SyncedLyrics");
        assert_eq!(lyrics.synced[0].text, "[00:01.00]প্রথম\n[00:02.50]Second");
        assert!(lyrics.timed_lines.is_empty());
        assert!(lyrics.tag_errors.iter().any(|err| err.contains("LYRICS")));

        // Malformed/truncated metadata files never panic and simply return none.
        let bad = dir.join("bad.flac");
        std::fs::write(&bad, b"fLaC\x84\xff\xff\xff").unwrap();
        let _ = extract_embedded_lyrics(&bad, "flac");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn id3v23_frame(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut frame = id.to_vec();
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&[0u8, 0u8]);
        frame.extend_from_slice(payload);
        frame
    }

    fn synchsafe_metadata(value: usize) -> [u8; 4] {
        [
            ((value >> 21) & 0x7f) as u8,
            ((value >> 14) & 0x7f) as u8,
            ((value >> 7) & 0x7f) as u8,
            (value & 0x7f) as u8,
        ]
    }

    fn write_synthetic_wav_with_id3(path: &Path, frames: &[Vec<u8>]) {
        let mut tag = b"ID3".to_vec();
        tag.push(3);
        tag.push(0);
        tag.push(0);
        let frames_len: usize = frames.iter().map(Vec::len).sum();
        tag.extend_from_slice(&synchsafe_metadata(frames_len));
        for frame in frames {
            tag.extend_from_slice(frame);
        }

        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"id3 ");
        bytes.extend_from_slice(&(tag.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&tag);
        if tag.len() % 2 == 1 {
            bytes.push(0);
        }
        let riff_size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn extracts_wav_id3_uslt_and_sylt_lyrics_with_language() {
        let dir = std::env::temp_dir().join(format!(
            "my-music-player-metadata-wav-lyrics-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("lyrics.wav");

        let lyric_text = "আমার গান\nSecond line";
        let mut uslt = vec![3u8, b'b', b'e', b'n', 0];
        uslt.extend_from_slice(lyric_text.as_bytes());

        let mut sylt = vec![3u8, b'e', b'n', b'g', 2, 1, 0];
        sylt.extend_from_slice("প্রথম".as_bytes());
        sylt.push(0);
        sylt.extend_from_slice(&1500u32.to_be_bytes());
        sylt.extend_from_slice(b"Second");
        sylt.push(0);
        sylt.extend_from_slice(&2500u32.to_be_bytes());

        write_synthetic_wav_with_id3(
            &path,
            &[id3v23_frame(b"USLT", &uslt), id3v23_frame(b"SYLT", &sylt)],
        );

        let lyrics = extract_embedded_lyrics(&path, "wav").unwrap();
        assert_eq!(lyrics.unsynced.len(), 1);
        assert_eq!(lyrics.unsynced[0].tag, "USLT");
        assert_eq!(lyrics.unsynced[0].text, lyric_text);
        assert_eq!(lyrics.language.as_deref(), Some("ben"));
        assert_eq!(lyrics.timed_lines.len(), 2);
        assert_eq!(lyrics.timed_lines_tag.as_deref(), Some("SYLT"));
        assert_eq!(lyrics.timed_lines[0].time_ms, 1500);
        assert_eq!(lyrics.timed_lines[0].text, "প্রথম");
        assert_eq!(lyrics.timed_lines[1].time_ms, 2500);
        assert_eq!(lyrics.timed_lines[1].text, "Second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_utf16_sylt_and_rejects_non_millisecond_timestamps() {
        let mut data = vec![1u8, b'e', b'n', b'g', 2, 1];
        // Empty UTF-16LE descriptor (BOM + terminator).
        data.extend_from_slice(&[0xff, 0xfe, 0x00, 0x00]);
        // "Hi" in UTF-16LE with BOM.
        data.extend_from_slice(&[0xff, 0xfe, b'H', 0x00, b'i', 0x00, 0x00, 0x00]);
        data.extend_from_slice(&700u32.to_be_bytes());
        let (language, lines) = parse_sylt_frame(&data);
        assert_eq!(language.as_deref(), Some("eng"));
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].time_ms, 700);
        assert_eq!(lines[0].text, "Hi");

        let mut mpeg_timed = data.clone();
        mpeg_timed[4] = 1;
        let (_, lines) = parse_sylt_frame(&mpeg_timed);
        assert!(lines.is_empty());
    }
}
