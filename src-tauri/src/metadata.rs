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
}
