use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use serde::Serialize;

use crate::library::{Library, TrackLyricsSourceData, UserLyricsRecord};
use crate::lyrics::{
    self, LyricsCoverageStatus, LyricsDiagnostics, LyricsDocument, LyricsResolution, LyricsSource,
    TrackContext, UserLyrics,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified_ns: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SidecarStamp {
    file_name: String,
    len: u64,
    modified_ns: u128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CacheFingerprint {
    path: String,
    format: String,
    file_name: String,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    audio: Option<FileStamp>,
    sidecars: Vec<SidecarStamp>,
    user: Option<(bool, Option<String>, i64, usize, u64)>,
    offset_ms: i64,
}

#[derive(Debug, Clone)]
struct CacheEntry {
    fingerprint: CacheFingerprint,
    resolution: LyricsResolution,
}

#[derive(Debug, Default)]
struct CacheState {
    entries: HashMap<i64, CacheEntry>,
    hits: u64,
    misses: u64,
}

#[derive(Debug, Clone)]
pub struct LyricsCache {
    state: Arc<Mutex<CacheState>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsCoverageCounts {
    pub embedded_synced: usize,
    pub embedded_plain: usize,
    pub user_synced: usize,
    pub user_plain: usize,
    pub local_lrc: usize,
    pub local_txt: usize,
    pub identity_mismatch: usize,
    pub parse_failed: usize,
    pub empty: usize,
    pub no_local_lyrics: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsCoverageEntry {
    pub track_id: i64,
    pub file_name: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub status: LyricsCoverageStatus,
    pub selected_source: LyricsSource,
    pub selected_detail: Option<String>,
    pub synchronized: bool,
    pub line_count: usize,
    pub timestamped_line_count: usize,
    pub reason: Option<String>,
    pub selection_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsCoverageReport {
    pub total: usize,
    pub counts: LyricsCoverageCounts,
    pub entries: Vec<LyricsCoverageEntry>,
    pub cache_hits: u64,
    pub cache_misses: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = fs::metadata(path).ok()?;
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    Some(FileStamp {
        len: metadata.len(),
        modified_ns,
    })
}

fn user_fingerprint(
    record: Option<&UserLyricsRecord>,
) -> Option<(bool, Option<String>, i64, usize, u64)> {
    record.map(|user| {
        let mut hasher = DefaultHasher::new();
        user.text.hash(&mut hasher);
        (
            user.synchronized,
            user.source_file_name.clone(),
            user.updated_at,
            user.text.len(),
            hasher.finish(),
        )
    })
}

fn fingerprint_for(source: &TrackLyricsSourceData) -> CacheFingerprint {
    let path = Path::new(&source.context.path);
    let sidecars = lyrics::sidecar_cache_stamps(path)
        .into_iter()
        .map(|(file_name, len, modified_ns)| SidecarStamp {
            file_name,
            len,
            modified_ns,
        })
        .collect();
    CacheFingerprint {
        path: source.context.path.clone(),
        format: source.context.format.clone(),
        file_name: source.context.file_name.clone(),
        title: source.context.title.clone(),
        artist: source.context.artist.clone(),
        album: source.context.album.clone(),
        audio: file_stamp(path),
        sidecars,
        user: user_fingerprint(source.user_lyrics.as_ref()),
        offset_ms: source.sync_offset_ms,
    }
}

impl LyricsCache {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(CacheState::default())),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, CacheState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    pub fn resolve_track(
        &self,
        library: &Library,
        track_id: i64,
    ) -> Result<LyricsResolution, String> {
        let Some(source) = library.get_track_lyrics_source_data(track_id)? else {
            return Ok(LyricsResolution {
                document: LyricsDocument::not_found(None),
                diagnostics: LyricsDiagnostics {
                    coverage_status: LyricsCoverageStatus::NoLocalLyrics,
                    selection_reason:
                        "No embedded lyrics or same-folder .lrc/.txt lyrics were found".to_string(),
                    ..LyricsDiagnostics::default()
                },
            });
        };
        Ok(self.resolve_source_data(&source))
    }

    pub fn resolve_source_data(&self, source: &TrackLyricsSourceData) -> LyricsResolution {
        let fingerprint = fingerprint_for(source);
        {
            let mut state = self.lock_state();
            if let Some(entry) = state.entries.get(&source.track_id) {
                if entry.fingerprint == fingerprint {
                    let resolution = entry.resolution.clone();
                    state.hits += 1;
                    return resolution;
                }
            }
        }

        let user = source.user_lyrics.as_ref().map(|record| UserLyrics {
            synchronized: record.synchronized,
            text: record.text.clone(),
            source_file_name: record.source_file_name.clone(),
        });
        let context = TrackContext {
            title: source.context.title.clone(),
            artist: source.context.artist.clone(),
            album: source.context.album.clone(),
            file_name: Some(source.context.file_name.clone()),
        };
        let resolution = lyrics::resolve_track_lyrics(
            Path::new(&source.context.path),
            &source.context.format,
            &context,
            user.as_ref(),
            source.sync_offset_ms,
        );
        let mut state = self.lock_state();
        state.misses += 1;
        state.entries.insert(
            source.track_id,
            CacheEntry {
                fingerprint,
                resolution: resolution.clone(),
            },
        );
        resolution
    }

    pub fn invalidate_track(&self, track_id: i64) {
        self.lock_state().entries.remove(&track_id);
    }

    pub fn clear(&self) {
        self.lock_state().entries.clear();
    }

    pub fn stats(&self) -> (u64, u64) {
        let state = self.lock_state();
        (state.hits, state.misses)
    }

    pub fn coverage_report(&self, library: &Library) -> Result<LyricsCoverageReport, String> {
        let sources = library.get_all_track_lyrics_source_data()?;
        Ok(self.coverage_report_for_sources(&sources))
    }

    fn coverage_report_for_sources(
        &self,
        sources: &[TrackLyricsSourceData],
    ) -> LyricsCoverageReport {
        let (hits_before, misses_before) = self.stats();
        let mut counts = LyricsCoverageCounts::default();
        let mut entries = Vec::with_capacity(sources.len());
        for source in sources {
            let resolution = self.resolve_source_data(source);
            let diagnostics = &resolution.diagnostics;
            let document = &resolution.document;
            match diagnostics.coverage_status {
                LyricsCoverageStatus::EmbeddedSynced => counts.embedded_synced += 1,
                LyricsCoverageStatus::EmbeddedPlain => counts.embedded_plain += 1,
                LyricsCoverageStatus::UserSynced => counts.user_synced += 1,
                LyricsCoverageStatus::UserPlain => counts.user_plain += 1,
                LyricsCoverageStatus::LocalLrcSynced | LyricsCoverageStatus::LocalLrcPlain => {
                    counts.local_lrc += 1;
                }
                LyricsCoverageStatus::LocalTxt => counts.local_txt += 1,
                LyricsCoverageStatus::IdentityMismatch => counts.identity_mismatch += 1,
                LyricsCoverageStatus::ParseFailed => counts.parse_failed += 1,
                LyricsCoverageStatus::Empty => counts.empty += 1,
                LyricsCoverageStatus::NoLocalLyrics => counts.no_local_lyrics += 1,
            }
            entries.push(LyricsCoverageEntry {
                track_id: source.track_id,
                file_name: source.context.file_name.clone(),
                title: source.context.title.clone(),
                artist: source.context.artist.clone(),
                status: diagnostics.coverage_status,
                selected_source: document.source,
                selected_detail: document.source_detail.clone(),
                synchronized: document.synchronized,
                line_count: diagnostics.line_count,
                timestamped_line_count: diagnostics.timestamped_line_count,
                reason: diagnostics.coverage_reason.clone(),
                selection_reason: diagnostics.selection_reason.clone(),
            });
        }
        let (hits_after, misses_after) = self.stats();
        LyricsCoverageReport {
            total: entries.len(),
            counts,
            entries,
            cache_hits: hits_after.saturating_sub(hits_before),
            cache_misses: misses_after.saturating_sub(misses_before),
        }
    }
}

impl Default for LyricsCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::TrackLyricsContext;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "my-music-player-lyrics-cache-{}-{name}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn source_for(
        track_id: i64,
        audio: &Path,
        format: &str,
        user: Option<UserLyricsRecord>,
        offset: i64,
    ) -> TrackLyricsSourceData {
        TrackLyricsSourceData {
            track_id,
            context: TrackLyricsContext {
                path: audio.to_string_lossy().into_owned(),
                format: format.to_string(),
                file_name: audio
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("Track.flac")
                    .to_string(),
                title: Some("Synthetic Song".to_string()),
                artist: Some("Synthetic Artist".to_string()),
                album: None,
            },
            user_lyrics: user,
            sync_offset_ms: offset,
        }
    }

    fn write_minimal_flac(path: &Path) {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"fLaC");
        bytes.push(0x00);
        bytes.extend_from_slice(&[0x00, 0x00, 34]);
        bytes.extend_from_slice(&[0u8; 34]);
        let mut block = Vec::new();
        let vendor = b"synthetic";
        block.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        block.extend_from_slice(vendor);
        block.extend_from_slice(&0u32.to_le_bytes());
        let len = block.len() as u32;
        bytes.push(0x84);
        bytes.push(((len >> 16) & 0xff) as u8);
        bytes.push(((len >> 8) & 0xff) as u8);
        bytes.push((len & 0xff) as u8);
        bytes.extend_from_slice(&block);
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn cache_hits_and_invalidates_on_offset_user_and_sidecar_changes() {
        let dir = temp_dir("invalidate");
        let audio = dir.join("Synthetic Song.flac");
        write_minimal_flac(&audio);
        let lrc = dir.join("Synthetic Song.lrc");
        fs::write(
            &lrc,
            "[ti:Synthetic Song]\n[ar:Synthetic Artist]\n[00:01.00]Line one\n",
        )
        .unwrap();

        let cache = LyricsCache::new();
        let source = source_for(7, &audio, "flac", None, 0);
        let first = cache.resolve_source_data(&source);
        assert_eq!(first.document.source, LyricsSource::LrcSynced);
        assert_eq!(first.document.lines[0].time_ms, Some(1000));
        assert_eq!(cache.stats(), (0, 1));

        let second = cache.resolve_source_data(&source);
        assert_eq!(second.document.lines[0].time_ms, Some(1000));
        assert_eq!(cache.stats(), (1, 1));

        let shifted = cache.resolve_source_data(&source_for(7, &audio, "flac", None, 250));
        assert_eq!(shifted.document.lines[0].time_ms, Some(1250));
        assert_eq!(cache.stats(), (1, 2));

        let user = UserLyricsRecord {
            synchronized: true,
            text: "[00:02.00]User line".to_string(),
            source_file_name: Some("Imported.lrc".to_string()),
            updated_at: 50,
        };
        let with_user =
            cache.resolve_source_data(&source_for(7, &audio, "flac", Some(user.clone()), 0));
        assert_eq!(with_user.document.source, LyricsSource::UserSynced);
        assert_eq!(with_user.document.lines[0].time_ms, Some(2000));

        let expired = UserLyricsRecord {
            updated_at: 51,
            text: "[00:03.00]Edited line".to_string(),
            ..user
        };
        let edited = cache.resolve_source_data(&source_for(7, &audio, "flac", Some(expired), 0));
        assert_eq!(edited.document.lines[0].text, "Edited line");

        fs::write(
            &lrc,
            "[ti:Synthetic Song]\n[ar:Synthetic Artist]\n[00:01.00]Line one\n[00:04.00]Added line\n",
        )
        .unwrap();
        let without_user = cache.resolve_source_data(&source_for(7, &audio, "flac", None, 0));
        assert_eq!(without_user.document.lines.len(), 2);
        assert_eq!(without_user.document.lines[1].text, "Added line");

        cache.invalidate_track(7);
        assert_eq!(cache.stats(), (1, 5));
        let _ = cache.resolve_source_data(&source_for(7, &audio, "flac", None, 0));
        assert_eq!(cache.stats(), (1, 6));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn coverage_report_classifies_conversion_cases_and_uses_cache() {
        let dir = temp_dir("coverage");
        let flac_with_lrc = dir.join("A.flac");
        write_minimal_flac(&flac_with_lrc);
        fs::write(dir.join("A.lrc"), "[00:01.00]Synthetic line").unwrap();
        let no_lyrics = dir.join("B.flac");
        write_minimal_flac(&no_lyrics);
        let malformed = dir.join("C.flac");
        write_minimal_flac(&malformed);
        fs::write(dir.join("C.lrc"), "[00:99.00]Bad timestamp\n").unwrap();
        let mismatch = dir.join("D.flac");
        write_minimal_flac(&mismatch);
        fs::write(
            dir.join("D.lrc"),
            "[ti:Completely Different Song]\n[ar:Another Artist]\n[00:01.00]Wrong\n",
        )
        .unwrap();
        let empty_txt = dir.join("E.flac");
        write_minimal_flac(&empty_txt);
        fs::write(dir.join("E.txt"), "").unwrap();

        let cache = LyricsCache::new();
        let sources = vec![
            source_for(1, &flac_with_lrc, "flac", None, 0),
            source_for(2, &no_lyrics, "flac", None, 0),
            source_for(3, &malformed, "flac", None, 0),
            source_for(4, &mismatch, "flac", None, 0),
            source_for(5, &empty_txt, "flac", None, 0),
        ];
        let report = cache.coverage_report_for_sources(&sources);
        assert_eq!(report.total, 5);
        assert_eq!(report.counts.local_lrc, 1);
        assert_eq!(report.counts.no_local_lyrics, 1);
        assert_eq!(report.counts.parse_failed, 1);
        assert_eq!(report.counts.identity_mismatch, 1);
        assert_eq!(report.counts.empty, 1);
        assert_eq!(report.cache_misses, 5);
        assert_eq!(report.cache_hits, 0);

        let cached = cache.coverage_report_for_sources(&sources);
        assert_eq!(cached.cache_hits, 5);
        assert_eq!(cached.cache_misses, 0);
        assert_eq!(cached.counts, report.counts);

        let _ = fs::remove_dir_all(&dir);
    }
}
