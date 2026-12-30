//! Persistent music library: selected folders, indexed FLAC/WAV tracks, and
//! recursive scanning backed by SQLite.
//!
//! Only folders explicitly selected by the user are scanned. Music files are
//! opened read-only to validate their headers and read their duration; files
//! are never modified.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::artwork::{self, ARTWORK_DIR_NAME};
use crate::audio::decoder::TrackDecoder;
use crate::audio::AudioErrorKind;
use crate::metadata::{self, ExtractedMetadata};

/// Emitted periodically while a library scan is running with [`ScanProgress`]
/// payloads, and once more when the scan finishes.
pub const EVENT_SCAN_PROGRESS: &str = "library://scan-progress";

/// Name of the SQLite file stored in the app data directory.
pub const DATABASE_FILE_NAME: &str = "library.sqlite3";

/// Current `PRAGMA user_version` of the library database schema.
const SCHEMA_VERSION: i64 = 4;
/// Schema version that introduced playlists, queue state and settings.
const SCHEMA_V3: i64 = 3;
/// Maximum allowed playlist name length (characters).
const MAX_PLAYLIST_NAME_CHARS: usize = 80;
/// SQL selecting playlist summaries; append a WHERE/ORDER clause as needed.
const PLAYLIST_SELECT_SQL: &str = "SELECT p.id, p.name, p.created_at, p.updated_at,
        (SELECT COUNT(*) FROM playlist_tracks pt WHERE pt.playlist_id = p.id),
        (SELECT SUM(t.duration_ms)
           FROM playlist_tracks pt
           JOIN tracks t ON t.id = pt.track_id
          WHERE pt.playlist_id = p.id)
     FROM playlists p";
/// Metadata columns added by schema version 2, in migration order.
const METADATA_COLUMNS: &[(&str, &str)] = &[
    ("title", "TEXT"),
    ("artist", "TEXT"),
    ("album", "TEXT"),
    ("album_artist", "TEXT"),
    ("genre", "TEXT"),
    ("track_number", "INTEGER"),
    ("disc_number", "INTEGER"),
    ("year", "INTEGER"),
    ("date", "TEXT"),
    ("composer", "TEXT"),
    ("comment", "TEXT"),
    ("sample_rate", "INTEGER"),
    ("channels", "INTEGER"),
    ("bit_depth", "INTEGER"),
    ("codec", "TEXT"),
    ("artwork_file", "TEXT"),
    ("metadata_status", "TEXT"),
    ("file_modified_ms", "INTEGER"),
];

/// Minimum interval between progress events during a scan.
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(150);
/// Maximum number of skipped entries included in a [`ScanReport`]. The total
/// is always reported in `skipped_count`.
const MAX_REPORTED_SKIPPED: usize = 200;

/// A music folder selected by the user. `path` is canonicalized, so selecting
/// the same folder twice through different paths yields one entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicFolder {
    pub id: i64,
    pub path: String,
    pub track_count: u64,
}

/// A playable track stored in the library. `path` is unique: a file shared by
/// overlapping selected folders appears once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryTrack {
    pub id: i64,
    pub path: String,
    pub file_name: String,
    /// Lowercase source format: `flac` or `wav`.
    pub format: String,
    pub duration_ms: Option<u64>,
    pub size_bytes: u64,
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
    /// Source stream sample rate in Hz.
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    /// Source-file bit depth; distinct from the decoded/output representation.
    pub bit_depth: Option<u32>,
    pub codec: Option<String>,
    /// Absolute path to extracted artwork in the app data directory.
    pub artwork_path: Option<String>,
    /// `ok`, `empty`, `error`, or `None` for rows not yet rescanned after migration.
    pub metadata_status: Option<String>,
    /// True when the track metadata is preserved in SQLite but no selected
    /// library folder currently links to it. Re-adding/rescanning the folder
    /// restores availability using the same stable track row.
    pub offline: bool,
}

/// Minimal track data needed to resolve and validate local lyrics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackLyricsContext {
    pub path: String,
    pub format: String,
    pub file_name: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
}

/// User-created or user-imported local lyrics stored in SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserLyricsRecord {
    pub synchronized: bool,
    pub text: String,
    pub source_file_name: Option<String>,
    pub updated_at: i64,
}

/// Combined track lyrics inputs fetched with one SQLite connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackLyricsSourceData {
    pub track_id: i64,
    pub context: TrackLyricsContext,
    pub user_lyrics: Option<UserLyricsRecord>,
    pub sync_offset_ms: i64,
}

/// Focused application preferences persisted in `player_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub lyrics_auto_scroll: bool,
    pub lyrics_show_source: bool,
    pub output_device_id: Option<String>,
    pub lyrics_sync_step_ms: i64,
    pub lyrics_font_size: String,
    pub track_density: String,
    /// Whole-interface webview zoom percentage (85..=125 in steps of 5).
    pub ui_scale: u32,
}

const MAX_USER_LYRICS_CHARS: usize = 200_000;
const MAX_LYRICS_SYNC_OFFSET_MS: i64 = 600_000;
const DEFAULT_LYRICS_SYNC_STEP_MS: i64 = 100;
const LYRICS_SYNC_STEPS_MS: &[i64] = &[500, 1000, 250, 100, 50];
pub const DEFAULT_UI_SCALE_PERCENT: u32 = 100;
const UI_SCALE_PERCENTS: &[u32] = &[85, 90, 95, 100, 105, 110, 115, 120, 125];
const APP_SETTING_KEYS: &[&str] = &[
    "lyrics_auto_scroll",
    "lyrics_show_source",
    "output_device_id",
    "lyrics_sync_step_ms",
    "track_density",
    "lyrics_font_size",
    "ui_scale",
];

/// Categories used by scan diagnostics to distinguish excluded files.
pub const SCAN_CATEGORY_ACCESS: &str = "access";
pub const SCAN_CATEGORY_DECODING: &str = "decoding";
pub const SCAN_CATEGORY_UNSUPPORTED_AUDIO: &str = "unsupported-audio";
pub const SCAN_CATEGORY_OTHER_FILE: &str = "other-file";
pub const SCAN_CATEGORY_DATABASE: &str = "database";
pub const SCAN_CATEGORY_METADATA_FALLBACK: &str = "metadata-fallback";

/// One file or directory that was skipped while scanning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanIssue {
    /// Absolute path retained for internal diagnostics/legacy callers.
    pub path: String,
    /// Path relative to the selected folder when possible; safe to show in UI.
    pub relative_path: String,
    /// One of the `SCAN_CATEGORY_*` values.
    pub category: String,
    pub reason: String,
}

/// Live progress payload for `library://scan-progress`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub folders_scanned: usize,
    pub folders_total: usize,
    pub files_seen: u64,
    pub tracks_indexed: u64,
    pub skipped_count: u64,
    pub current_folder: String,
}

/// Summary returned by `scan_music_library`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub folders_scanned: usize,
    /// All regular files encountered during traversal.
    pub files_seen: u64,
    /// Tracks successfully linked to selected folders in this scan.
    pub tracks_indexed: u64,
    pub skipped_count: u64,
    /// Files with any audio extension discovered (supported + unsupported).
    pub total_audio_files: u64,
    /// Supported FLAC/WAV files discovered.
    pub supported_audio_files: u64,
    /// Supported files not previously present in the database.
    pub new_tracks: u64,
    /// Supported files whose path matched an existing database track.
    pub existing_tracks: u64,
    /// Audio files with extensions outside the FLAC/WAV product scope.
    pub unsupported_audio_files: u64,
    /// Non-audio files (text, artwork, cue sheets, etc.).
    pub other_excluded_files: u64,
    /// Files/folders skipped due to permission/access errors.
    pub access_errors: u64,
    /// Supported FLAC/WAV files skipped due to decode/header errors.
    pub decoding_errors: u64,
    /// Supported files imported with safe filename fallback metadata.
    pub metadata_fallback_tracks: u64,
    /// Tracks skipped because SQLite insert/update failed.
    pub database_errors: u64,
    /// Per-file metadata parse issues for tracks imported with fallback data.
    pub metadata_issues: Vec<ScanIssue>,
    /// Active library track count after this scan.
    pub active_tracks: u64,
    /// Preserved offline track count after this scan.
    pub offline_tracks: u64,
    /// Excluded entries with reasons (capped at 200; see skipped_count/errors).
    pub skipped_files: Vec<ScanIssue>,
}

/// Read-only availability summary for indexed library tracks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryFileStatus {
    pub total: usize,
    pub available: usize,
    pub missing: usize,
    pub missing_files: Vec<String>,
}

/// A persisted user playlist and its summary information.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub track_count: u64,
    pub total_duration_ms: Option<u64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistBulkAddItem {
    pub playlist_id: i64,
    pub name: String,
    pub added: u64,
    pub skipped_existing: u64,
    pub track_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistBulkAddResult {
    pub playlists: Vec<PlaylistBulkAddItem>,
    pub added_entries: u64,
    pub skipped_existing: u64,
    pub selected_tracks: u64,
}

/// One entry in the persisted playback queue. `entry_id` is generated by the
/// frontend so duplicate tracks can coexist as distinct queue entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueEntry {
    pub entry_id: String,
    pub track_id: i64,
}

/// Persisted playback queue state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueState {
    pub entries: Vec<QueueEntry>,
    pub current_entry_id: Option<String>,
    pub shuffle: bool,
    pub repeat_mode: String,
    pub play_order: Vec<String>,
    /// Monotonic client revision used to reject stale asynchronous saves.
    #[serde(default)]
    pub revision: u64,
}

impl Default for QueueState {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            current_entry_id: None,
            shuffle: false,
            repeat_mode: "off".to_string(),
            play_order: Vec::new(),
            revision: 0,
        }
    }
}

/// Persisted playback session checkpoint. Restored paused and never autoplay.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackSession {
    pub track_id: Option<i64>,
    pub entry_id: Option<String>,
    pub position_ms: u64,
    /// Monotonic client revision used to reject stale checkpoint writes.
    #[serde(default)]
    pub revision: u64,
}

#[derive(Debug, Clone)]
struct ScannedTrack {
    path: String,
    file_name: String,
    format: &'static str,
    duration_ms: Option<u64>,
    size_bytes: u64,
    file_modified_ms: Option<i64>,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    album_artist: Option<String>,
    genre: Option<String>,
    track_number: Option<u32>,
    disc_number: Option<u32>,
    year: Option<u32>,
    date: Option<String>,
    composer: Option<String>,
    comment: Option<String>,
    sample_rate: Option<u32>,
    channels: Option<u32>,
    bit_depth: Option<u32>,
    codec: Option<String>,
    artwork_file: Option<String>,
    metadata_status: String,
    metadata_error: Option<String>,
    /// True when this path already existed in SQLite before this scan.
    was_existing: bool,
}

struct TrackIndexError {
    category: &'static str,
    reason: String,
}

/// Previously indexed metadata used to skip re-extraction when a file's size
/// and modification time have not changed.
#[derive(Debug, Clone)]
struct CachedTrack {
    duration_ms: Option<u64>,
    size_bytes: u64,
    file_modified_ms: Option<i64>,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    album_artist: Option<String>,
    genre: Option<String>,
    track_number: Option<u32>,
    disc_number: Option<u32>,
    year: Option<u32>,
    date: Option<String>,
    composer: Option<String>,
    comment: Option<String>,
    sample_rate: Option<u32>,
    channels: Option<u32>,
    bit_depth: Option<u32>,
    codec: Option<String>,
    artwork_file: Option<String>,
    metadata_status: Option<String>,
}

impl CachedTrack {
    fn is_reusable(&self, size_bytes: u64, modified_ms: Option<i64>) -> bool {
        self.size_bytes == size_bytes
            && self
                .metadata_status
                .as_deref()
                .is_some_and(|status| status != "error")
            && self.file_modified_ms.is_some()
            && self.file_modified_ms == modified_ms
    }

    fn into_scanned(self, path: String, file_name: String, format: &'static str) -> ScannedTrack {
        ScannedTrack {
            path,
            file_name,
            format,
            duration_ms: self.duration_ms,
            size_bytes: self.size_bytes,
            file_modified_ms: self.file_modified_ms,
            title: self.title,
            artist: self.artist,
            album: self.album,
            album_artist: self.album_artist,
            genre: self.genre,
            track_number: self.track_number,
            disc_number: self.disc_number,
            year: self.year,
            date: self.date,
            composer: self.composer,
            comment: self.comment,
            sample_rate: self.sample_rate,
            channels: self.channels,
            bit_depth: self.bit_depth,
            codec: self.codec,
            artwork_file: self.artwork_file,
            metadata_status: self.metadata_status.unwrap_or_else(|| "ok".to_string()),
            metadata_error: None,
            was_existing: true,
        }
    }
}

/// Cheap, cloneable handle to the library database, managed as Tauri state.
/// Each operation opens its own SQLite connection so a long-running scan does
/// not hold a connection or lock used by reads.
#[derive(Clone)]
pub struct Library {
    db_path: PathBuf,
    artwork_dir: PathBuf,
    scanning: Arc<AtomicBool>,
    write_lock: Arc<Mutex<()>>,
}

impl Library {
    /// Open (creating if needed) the library database in the app data
    /// directory.
    pub fn new(app: &AppHandle) -> Result<Self, String> {
        let data_dir = app
            .path()
            .app_data_dir()
            .map_err(|err| format!("cannot resolve app data directory: {err}"))?;
        let db_path = data_dir.join(DATABASE_FILE_NAME);
        Self::open(db_path)
    }

    pub(crate) fn open(db_path: PathBuf) -> Result<Self, String> {
        let artwork_dir = db_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|parent| parent.join(ARTWORK_DIR_NAME))
            .unwrap_or_else(|| PathBuf::from(ARTWORK_DIR_NAME));
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "cannot create library data directory {}: {err}",
                    parent.display()
                )
            })?;
        }
        fs::create_dir_all(&artwork_dir).map_err(|err| {
            format!(
                "cannot create artwork directory {}: {err}",
                artwork_dir.display()
            )
        })?;
        let library = Self {
            db_path,
            artwork_dir,
            scanning: Arc::new(AtomicBool::new(false)),
            write_lock: Arc::new(Mutex::new(())),
        };
        library.init_schema()?;
        Ok(library)
    }

    pub fn data_dir(&self) -> &Path {
        self.db_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
    }

    pub fn artwork_dir(&self) -> &Path {
        &self.artwork_dir
    }

    pub fn is_scanning(&self) -> bool {
        self.scanning.load(Ordering::Acquire)
    }

    #[allow(dead_code)]
    pub fn database_path(&self) -> &Path {
        &self.db_path
    }

    pub fn library_file_status(&self) -> Result<LibraryFileStatus, String> {
        let conn = self.connect()?;
        let mut statement = conn
            .prepare(
                "SELECT t.path, t.file_name FROM tracks t
                  WHERE EXISTS (
                      SELECT 1 FROM folder_tracks ft WHERE ft.track_id = t.id
                  )
                  ORDER BY t.file_name COLLATE NOCASE, t.id",
            )
            .map_err(db_err)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        let mut total = 0usize;
        let mut available = 0usize;
        let mut missing_files = Vec::new();
        for row in rows {
            let (path, file_name) = row.map_err(db_err)?;
            total += 1;
            let is_available = fs::metadata(&path)
                .map(|meta| meta.is_file() && meta.len() > 0)
                .unwrap_or(false)
                && fs::File::open(&path).is_ok();
            if is_available {
                available += 1;
            } else if missing_files.len() < 100 {
                missing_files.push(file_name);
            }
        }
        Ok(LibraryFileStatus {
            total,
            available,
            missing: total.saturating_sub(available),
            missing_files,
        })
    }

    /// Create a consistent SQLite snapshot while write operations are blocked.
    pub fn create_database_snapshot(&self, destination: &Path) -> Result<(), String> {
        if self.is_scanning() {
            return Err(
                "cannot create a consistent backup while a library scan is in progress".to_string(),
            );
        }
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        if self.is_scanning() {
            return Err(
                "cannot create a consistent backup while a library scan is in progress".to_string(),
            );
        }
        let conn = self.connect()?;
        let checkpoint: (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(db_err)?;
        if checkpoint.0 != 0 {
            return Err(
                "cannot create a consistent backup while the library database is busy".to_string(),
            );
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create backup directory: {err}"))?;
        }
        fs::copy(&self.db_path, destination)
            .map_err(|err| format!("cannot create database snapshot: {err}"))?;
        let file = fs::File::open(destination)
            .map_err(|err| format!("cannot verify database snapshot: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("cannot flush database snapshot: {err}"))?;
        Ok(())
    }

    pub fn validate_restorable_database(path: &Path) -> Result<(), String> {
        if !path.is_file() {
            return Err("backup database file is missing".to_string());
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)
            .map_err(|err| format!("cannot open backup database: {err}"))?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(db_err)?;
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .map_err(db_err)?;
        if integrity != "ok" {
            return Err(format!(
                "backup database failed integrity check: {integrity}"
            ));
        }
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_err)?;
        if version != SCHEMA_VERSION {
            return Err(format!(
                "backup database schema version {version} is not supported (expected {SCHEMA_VERSION})"
            ));
        }
        for table in [
            "folders",
            "tracks",
            "folder_tracks",
            "playlists",
            "playlist_tracks",
            "queue_entries",
            "player_settings",
            "user_lyrics",
            "lyrics_sync_offsets",
        ] {
            let exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                    params![table],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if !exists {
                return Err(format!("backup database is missing table {table}"));
            }
        }
        let mut fk_statement = conn.prepare("PRAGMA foreign_key_check").map_err(db_err)?;
        let mut fk_rows = fk_statement.query([]).map_err(db_err)?;
        if let Some(row) = fk_rows.next().map_err(db_err)? {
            let table: String = row.get(0).unwrap_or_default();
            return Err(format!(
                "backup database failed foreign key check (table {table})"
            ));
        }
        Ok(())
    }

    /// Atomically replace the current database and managed artwork directory
    /// from pre-validated staging paths. Music files are never touched.
    pub fn apply_backup_restore(
        &self,
        staged_database: &Path,
        staged_artwork: &Path,
    ) -> Result<(), String> {
        self.apply_backup_restore_with_hook(staged_database, staged_artwork, |_| Ok(()))
    }

    fn apply_backup_restore_with_hook<F>(
        &self,
        staged_database: &Path,
        staged_artwork: &Path,
        mut hook: F,
    ) -> Result<(), String>
    where
        F: FnMut(&str) -> Result<(), String>,
    {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        if self.is_scanning() {
            return Err("cannot restore while a library scan is in progress".to_string());
        }
        Self::validate_restorable_database(staged_database)?;
        if !staged_artwork.is_dir() {
            return Err("staged artwork directory is missing".to_string());
        }
        let unique = format!("{}-{}", std::process::id(), unix_time_ms());
        if let Some(parent) = self.db_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("cannot prepare data directory: {err}"))?;
        }

        // Checkpoint the current database and fail before touching live files
        // if another connection is holding a transaction.
        {
            let conn = self.connect()?;
            let checkpoint: (i64, i64, i64) = conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })
                .map_err(db_err)?;
            if checkpoint.0 != 0 {
                return Err("cannot restore while the library database is busy".to_string());
            }
        }
        for suffix in ["-wal", "-shm"] {
            let mut path = self.db_path.as_os_str().to_os_string();
            path.push(suffix);
            let path = PathBuf::from(path);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(format!("cannot clear database journal for restore: {err}"));
                }
            }
        }

        let temp_db = self
            .db_path
            .with_file_name(format!("{}.restore-{unique}.tmp", DATABASE_FILE_NAME));
        let old_db = self.db_path.with_file_name(format!(
            "{}.restore-previous-{unique}.tmp",
            DATABASE_FILE_NAME
        ));
        let old_artwork = self
            .artwork_dir
            .with_file_name(format!("{ARTWORK_DIR_NAME}.restore-previous-{unique}"));
        let had_artwork = self.artwork_dir.exists();

        if let Err(err) = fs::copy(staged_database, &temp_db) {
            return Err(format!("cannot stage backup database: {err}"));
        }
        if let Err(err) = fs::File::open(&temp_db).and_then(|file| file.sync_all()) {
            let _ = fs::remove_file(&temp_db);
            return Err(format!("cannot flush staged backup database: {err}"));
        }
        if let Err(err) = fs::copy(&self.db_path, &old_db) {
            let _ = fs::remove_file(&temp_db);
            return Err(format!(
                "cannot copy current database for rollback protection: {err}"
            ));
        }
        if let Err(err) = fs::File::open(&old_db).and_then(|file| file.sync_all()) {
            let _ = fs::remove_file(&temp_db);
            let _ = fs::remove_file(&old_db);
            return Err(format!("cannot flush rollback database snapshot: {err}"));
        }

        if had_artwork {
            if let Err(err) = fs::rename(&self.artwork_dir, &old_artwork) {
                let _ = fs::remove_file(&temp_db);
                let _ = fs::remove_file(&old_db);
                return Err(format!("cannot stage current artwork for rollback: {err}"));
            }
        }
        if let Err(err) = fs::rename(staged_artwork, &self.artwork_dir) {
            if had_artwork {
                let _ = fs::rename(&old_artwork, &self.artwork_dir);
            }
            let _ = fs::remove_file(&temp_db);
            let _ = fs::remove_file(&old_db);
            return Err(format!("cannot install restored artwork: {err}"));
        }

        if let Err(err) = hook("before-replace-database") {
            let rollback = self.rollback_restore_artwork(&old_artwork, had_artwork);
            let _ = fs::remove_file(&temp_db);
            let _ = fs::remove_file(&old_db);
            return Err(restore_rollback_message(
                format!("restore aborted before database replacement: {err}"),
                rollback,
            ));
        }

        if let Err(err) = fs::rename(&temp_db, &self.db_path) {
            let rollback = self.rollback_restore_artwork(&old_artwork, had_artwork);
            let _ = fs::remove_file(&temp_db);
            let _ = fs::remove_file(&old_db);
            return Err(restore_rollback_message(
                format!("cannot replace library database: {err}"),
                rollback,
            ));
        }

        if let Err(err) = hook("after-replace-database") {
            let db_rollback = fs::rename(&old_db, &self.db_path)
                .map_err(|err| format!("cannot restore previous database: {err}"));
            if db_rollback.is_ok() {
                for suffix in ["-wal", "-shm"] {
                    let mut path = self.db_path.as_os_str().to_os_string();
                    path.push(suffix);
                    let _ = fs::remove_file(PathBuf::from(path));
                }
            }
            let art_rollback = self.rollback_restore_artwork(&old_artwork, had_artwork);
            let _ = fs::remove_file(&temp_db);
            let rollback = match (db_rollback, art_rollback) {
                (Ok(()), Ok(())) => Ok(()),
                (Err(db_err), Ok(())) => Err(db_err),
                (Ok(()), Err(art_err)) => Err(art_err),
                (Err(db_err), Err(art_err)) => Err(format!("{db_err}; {art_err}")),
            };
            return Err(restore_rollback_message(
                format!("restore failed after database replacement: {err}"),
                rollback,
            ));
        }

        let _ = fs::remove_file(&old_db);
        let _ = fs::remove_file(&temp_db);
        if had_artwork {
            let _ = fs::remove_dir_all(&old_artwork);
        }
        Ok(())
    }

    fn rollback_restore_artwork(
        &self,
        old_artwork: &Path,
        had_artwork: bool,
    ) -> Result<(), String> {
        if self.artwork_dir.exists() {
            fs::remove_dir_all(&self.artwork_dir).map_err(|err| {
                format!("cannot remove newly installed artwork during rollback: {err}")
            })?;
        }
        if had_artwork {
            fs::rename(old_artwork, &self.artwork_dir)
                .map_err(|err| format!("cannot restore previous artwork: {err}"))?;
        }
        Ok(())
    }

    fn connect(&self) -> Result<Connection, String> {
        let conn = Connection::open(&self.db_path).map_err(|err| {
            format!(
                "cannot open library database {}: {err}",
                self.db_path.display()
            )
        })?;
        conn.busy_timeout(Duration::from_secs(5)).map_err(db_err)?;
        // Foreign keys are a per-connection setting in SQLite.
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(db_err)?;
        Ok(conn)
    }

    /// Create or migrate the schema using `PRAGMA user_version`. Existing
    /// folders, tracks, IDs and folder-track links are preserved.
    fn init_schema(&self) -> Result<(), String> {
        let mut conn = self.connect()?;
        let mut version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_err)?;
        if version > SCHEMA_VERSION {
            return Err(format!(
                "library database schema version {version} is newer than this version supports ({SCHEMA_VERSION}); refusing to modify it"
            ));
        }
        conn.execute_batch("PRAGMA journal_mode = WAL;")
            .map_err(db_err)?;

        if version < 1 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS folders (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     path TEXT NOT NULL UNIQUE,
                     added_at INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS tracks (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     path TEXT NOT NULL UNIQUE,
                     file_name TEXT NOT NULL,
                     format TEXT NOT NULL,
                     duration_ms INTEGER,
                     size_bytes INTEGER NOT NULL,
                     updated_at INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS folder_tracks (
                     folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
                     track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                     PRIMARY KEY (folder_id, track_id)
                 );
                 CREATE INDEX IF NOT EXISTS idx_folder_tracks_track
                     ON folder_tracks(track_id);
                 CREATE INDEX IF NOT EXISTS idx_tracks_file_name
                     ON tracks(file_name COLLATE NOCASE);",
            )
            .map_err(|err| format!("cannot initialize library database: {err}"))?;
            conn.pragma_update(None, "user_version", 1i64)
                .map_err(db_err)?;
            version = 1;
        }

        if version < 2 {
            let tx = conn.transaction().map_err(db_err)?;
            for (name, declaration) in METADATA_COLUMNS {
                if !table_has_column(&tx, "tracks", name)? {
                    tx.execute_batch(&format!(
                        "ALTER TABLE tracks ADD COLUMN {name} {declaration}"
                    ))
                    .map_err(|err| format!("cannot migrate library database: {err}"))?;
                }
            }
            tx.pragma_update(None, "user_version", 2i64)
                .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            version = 2;
        }

        if version < SCHEMA_V3 {
            let tx = conn.transaction().map_err(db_err)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS playlists (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     name TEXT NOT NULL,
                     created_at INTEGER NOT NULL,
                     updated_at INTEGER NOT NULL
                 );
                 CREATE UNIQUE INDEX IF NOT EXISTS idx_playlists_name_nocase
                     ON playlists(name COLLATE NOCASE);
                 CREATE TABLE IF NOT EXISTS playlist_tracks (
                     playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                     track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                     position INTEGER NOT NULL,
                     PRIMARY KEY (playlist_id, track_id)
                 );
                 CREATE INDEX IF NOT EXISTS idx_playlist_tracks_position
                     ON playlist_tracks(playlist_id, position);
                 CREATE INDEX IF NOT EXISTS idx_playlist_tracks_track
                     ON playlist_tracks(track_id);
                 CREATE TABLE IF NOT EXISTS queue_entries (
                     entry_id TEXT PRIMARY KEY,
                     track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                     position INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_queue_entries_position
                     ON queue_entries(position);
                 CREATE TABLE IF NOT EXISTS player_settings (
                     key TEXT PRIMARY KEY,
                     value TEXT NOT NULL
                 );",
            )
            .map_err(|err| format!("cannot migrate library database: {err}"))?;
            tx.pragma_update(None, "user_version", SCHEMA_V3)
                .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            version = SCHEMA_V3;
        }

        if version < SCHEMA_VERSION {
            let tx = conn.transaction().map_err(db_err)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS user_lyrics (
                     track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                     synchronized INTEGER NOT NULL,
                     text TEXT NOT NULL,
                     source_file_name TEXT,
                     updated_at INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS lyrics_sync_offsets (
                     track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                     offset_ms INTEGER NOT NULL,
                     updated_at INTEGER NOT NULL
                 );",
            )
            .map_err(|err| format!("cannot migrate library database: {err}"))?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
        }

        Ok(())
    }

    /// Validate and store a music folder. Selecting an existing folder again
    /// returns the existing row instead of creating a duplicate.
    pub fn add_folder(&self, raw_path: &str) -> Result<MusicFolder, String> {
        let canonical = normalize_folder_path(raw_path)?;
        let path = path_to_string(&canonical)?;

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        let now = unix_time_ms();
        conn.execute(
            "INSERT INTO folders (path, added_at) VALUES (?1, ?2)
             ON CONFLICT(path) DO NOTHING",
            params![path, now],
        )
        .map_err(db_err)?;

        let (id, track_count): (i64, i64) = conn
            .query_row(
                "SELECT f.id,
                        (SELECT COUNT(*) FROM folder_tracks ft WHERE ft.folder_id = f.id)
                 FROM folders f
                 WHERE f.path = ?1",
                params![path],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(db_err)?;

        Ok(MusicFolder {
            id,
            path,
            track_count: track_count.max(0) as u64,
        })
    }

    /// Selected folders sorted by path.
    pub fn get_folders(&self) -> Result<Vec<MusicFolder>, String> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare(
                "SELECT f.id, f.path, COUNT(ft.track_id)
                 FROM folders f
                 LEFT JOIN folder_tracks ft ON ft.folder_id = f.id
                 GROUP BY f.id, f.path
                 ORDER BY f.path COLLATE NOCASE, f.id",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                let track_count: i64 = row.get(2)?;
                Ok(MusicFolder {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    track_count: track_count.max(0) as u64,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    fn query_tracks(&self, offline: bool) -> Result<Vec<LibraryTrack>, String> {
        let conn = self.connect()?;
        let artwork_dir = &self.artwork_dir;
        let membership = if offline { "NOT EXISTS" } else { "EXISTS" };
        let sql = format!(
            "SELECT t.id, t.path, t.file_name, t.format, t.duration_ms, t.size_bytes,
                    t.title, t.artist, t.album, t.album_artist, t.genre,
                    t.track_number, t.disc_number, t.year, t.date,
                    t.composer, t.comment, t.sample_rate, t.channels, t.bit_depth,
                    t.codec, t.artwork_file, t.metadata_status
             FROM tracks t
             WHERE {membership} (
                 SELECT 1 FROM folder_tracks ft WHERE ft.track_id = t.id
             )
             ORDER BY t.file_name COLLATE NOCASE, t.path COLLATE NOCASE"
        );
        let mut stmt = conn.prepare(&sql).map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                let duration_ms: Option<i64> = row.get(4)?;
                let size_bytes: i64 = row.get(5)?;
                let artwork_file: Option<String> = row.get(21)?;
                let artwork_path = artwork_file
                    .filter(|file| artwork::is_managed_artwork_file_name(file))
                    .map(|file| artwork_dir.join(file).to_string_lossy().into_owned());
                Ok(LibraryTrack {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    file_name: row.get(2)?,
                    format: row.get(3)?,
                    duration_ms: duration_ms.map(|ms| ms.max(0) as u64),
                    size_bytes: size_bytes.max(0) as u64,
                    title: row.get(6)?,
                    artist: row.get(7)?,
                    album: row.get(8)?,
                    album_artist: row.get(9)?,
                    genre: row.get(10)?,
                    track_number: opt_u32(row, 11)?,
                    disc_number: opt_u32(row, 12)?,
                    year: opt_u32(row, 13)?,
                    date: row.get(14)?,
                    composer: row.get(15)?,
                    comment: row.get(16)?,
                    sample_rate: opt_u32(row, 17)?,
                    channels: opt_u32(row, 18)?,
                    bit_depth: opt_u32(row, 19)?,
                    codec: row.get(20)?,
                    artwork_path,
                    metadata_status: row.get(22)?,
                    offline,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    /// All unique indexed tracks belonging to at least one selected folder.
    pub fn get_tracks(&self) -> Result<Vec<LibraryTrack>, String> {
        self.query_tracks(false)
    }

    /// Tracks preserved in SQLite whose folders are currently not selected.
    /// They retain stable IDs, metadata, playlists, lyrics, offsets, and queue
    /// references until a matching folder is added and rescanned.
    pub fn get_offline_tracks(&self) -> Result<Vec<LibraryTrack>, String> {
        self.query_tracks(true)
    }

    fn track_counts(&self) -> Result<(u64, u64), String> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT
                 COALESCE(SUM(CASE WHEN EXISTS (
                     SELECT 1 FROM folder_tracks ft WHERE ft.track_id = t.id
                 ) THEN 1 ELSE 0 END), 0),
                 COALESCE(SUM(CASE WHEN NOT EXISTS (
                     SELECT 1 FROM folder_tracks ft WHERE ft.track_id = t.id
                 ) THEN 1 ELSE 0 END), 0)
             FROM tracks t",
            [],
            |row| {
                let active: i64 = row.get(0)?;
                let offline: i64 = row.get(1)?;
                Ok((active.max(0) as u64, offline.max(0) as u64))
            },
        )
        .map_err(db_err)
    }

    /// Remove a selected folder from the library index. The folder's
    /// `folder_tracks` links are removed by cascade, but track rows are kept as
    /// offline records so playlists, queue entries, user lyrics, offsets, and
    /// metadata survive. Music files on disk are never touched.
    pub fn remove_folder(&self, folder_id: i64) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        conn.execute("DELETE FROM folders WHERE id = ?1", params![folder_id])
            .map_err(db_err)?;
        cleanup_orphaned_artwork_files(&conn, &self.artwork_dir);
        Ok(())
    }

    /// Scan every selected folder on the calling thread, emitting
    /// `library://scan-progress` events through `app`. Call this from a
    /// blocking worker, not from the UI thread.
    pub fn scan(&self, app: &AppHandle) -> Result<ScanReport, String> {
        self.scan_with_progress(|progress| {
            let _ = app.emit(EVENT_SCAN_PROGRESS, progress);
        })
    }

    fn scan_with_progress<F>(&self, mut on_progress: F) -> Result<ScanReport, String>
    where
        F: FnMut(&ScanProgress),
    {
        if self.scanning.swap(true, Ordering::AcqRel) {
            return Err("a library scan is already in progress".to_string());
        }
        let _scan_guard = ScanGuard(&self.scanning);

        let folders = self.get_folders()?;
        let folders_total = folders.len();
        let mut progress = ScanProgress {
            folders_scanned: 0,
            folders_total,
            files_seen: 0,
            tracks_indexed: 0,
            skipped_count: 0,
            current_folder: String::new(),
        };
        let mut report = ScanReport {
            folders_scanned: 0,
            files_seen: 0,
            tracks_indexed: 0,
            skipped_count: 0,
            total_audio_files: 0,
            supported_audio_files: 0,
            new_tracks: 0,
            existing_tracks: 0,
            unsupported_audio_files: 0,
            other_excluded_files: 0,
            access_errors: 0,
            decoding_errors: 0,
            metadata_fallback_tracks: 0,
            database_errors: 0,
            metadata_issues: Vec::new(),
            active_tracks: 0,
            offline_tracks: 0,
            skipped_files: Vec::new(),
        };
        if folders.is_empty() {
            let (active, offline) = self.track_counts()?;
            report.active_tracks = active;
            report.offline_tracks = offline;
            return Ok(report);
        }

        let cache = self.load_track_cache()?;

        let mut last_emit = Instant::now();
        let mut emit = |progress: &ScanProgress, force: bool| {
            if force || last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                on_progress(progress);
                last_emit = Instant::now();
            }
        };

        for folder in &folders {
            progress.current_folder = folder.path.clone();
            emit(&progress, false);

            let scanned = self.scan_folder(folder, &mut progress, &mut report, &mut emit, &cache);

            // An inaccessible folder root (moved folder, disconnected storage,
            // permission failure) must never prune existing library entries.
            if let Some(scanned) = scanned {
                let linked =
                    self.replace_folder_tracks(folder.id, &folder.path, &scanned, &mut report)?;
                progress.tracks_indexed += linked;
            }
            progress.folders_scanned += 1;
            emit(&progress, true);
        }

        if let Err(err) = self.cleanup_orphaned_artwork() {
            eprintln!("failed to clean up orphaned artwork: {err}");
        }

        let (active, offline) = self.track_counts()?;
        report.folders_scanned = progress.folders_scanned;
        report.files_seen = progress.files_seen;
        report.tracks_indexed = progress.tracks_indexed;
        report.skipped_count = progress.skipped_count;
        report.active_tracks = active;
        report.offline_tracks = offline;
        Ok(report)
    }

    fn scan_folder<F>(
        &self,
        folder: &MusicFolder,
        progress: &mut ScanProgress,
        report: &mut ScanReport,
        emit: &mut F,
        cache: &HashMap<String, CachedTrack>,
    ) -> Option<Vec<ScannedTrack>>
    where
        F: FnMut(&ScanProgress, bool),
    {
        let root = PathBuf::from(&folder.path);
        let mut scanned = Vec::new();
        let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
        let mut stack: Vec<PathBuf> = Vec::new();

        match fs::canonicalize(&root) {
            Ok(canonical) => {
                if let Err(err) = fs::read_dir(&root) {
                    progress.skipped_count += 1;
                    report.access_errors += 1;
                    record_issue(
                        &mut report.skipped_files,
                        folder.path.clone(),
                        relative_path_for(&folder.path, &root),
                        SCAN_CATEGORY_ACCESS,
                        format!("cannot read music folder (existing entries preserved): {err}"),
                    );
                    return None;
                }
                visited_dirs.insert(canonical);
                stack.push(root);
            }
            Err(err) => {
                progress.skipped_count += 1;
                report.access_errors += 1;
                record_issue(
                    &mut report.skipped_files,
                    folder.path.clone(),
                    relative_path_for(&folder.path, &root),
                    SCAN_CATEGORY_ACCESS,
                    format!("cannot open music folder (existing entries preserved): {err}"),
                );
                return None;
            }
        }

        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(err) => {
                    progress.skipped_count += 1;
                    report.access_errors += 1;
                    record_issue(
                        &mut report.skipped_files,
                        path_to_display(&dir),
                        relative_path_for(&folder.path, &dir),
                        SCAN_CATEGORY_ACCESS,
                        format!("cannot read folder: {err}"),
                    );
                    continue;
                }
            };

            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(err) => {
                        progress.skipped_count += 1;
                        report.access_errors += 1;
                        record_issue(
                            &mut report.skipped_files,
                            path_to_display(&dir),
                            relative_path_for(&folder.path, &dir),
                            SCAN_CATEGORY_ACCESS,
                            format!("cannot read folder entry: {err}"),
                        );
                        continue;
                    }
                };
                let path = entry.path();
                let file_type = match entry.file_type() {
                    Ok(file_type) => file_type,
                    Err(err) => {
                        progress.skipped_count += 1;
                        report.access_errors += 1;
                        record_issue(
                            &mut report.skipped_files,
                            path_to_display(&path),
                            relative_path_for(&folder.path, &path),
                            SCAN_CATEGORY_ACCESS,
                            format!("cannot inspect entry: {err}"),
                        );
                        emit(progress, false);
                        continue;
                    }
                };

                if file_type.is_dir() {
                    // Real subdirectories only; symlinked directories are not
                    // followed so scanning never leaves the selected folder.
                    match fs::canonicalize(&path) {
                        Ok(canonical) => {
                            if visited_dirs.insert(canonical) {
                                stack.push(path);
                            }
                        }
                        Err(err) => {
                            progress.skipped_count += 1;
                            report.access_errors += 1;
                            record_issue(
                                &mut report.skipped_files,
                                path_to_display(&path),
                                relative_path_for(&folder.path, &path),
                                SCAN_CATEGORY_ACCESS,
                                format!("cannot resolve folder: {err}"),
                            );
                        }
                    }
                    emit(progress, false);
                    continue;
                }

                let metadata = match fs::metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(err) => {
                        progress.skipped_count += 1;
                        report.access_errors += 1;
                        record_issue(
                            &mut report.skipped_files,
                            path_to_display(&path),
                            relative_path_for(&folder.path, &path),
                            SCAN_CATEGORY_ACCESS,
                            format!("cannot read file or folder: {err}"),
                        );
                        emit(progress, false);
                        continue;
                    }
                };
                if metadata.is_dir() {
                    // Symlink pointing to a directory: skip without following.
                    progress.skipped_count += 1;
                    report.other_excluded_files += 1;
                    record_issue(
                        &mut report.skipped_files,
                        path_to_display(&path),
                        relative_path_for(&folder.path, &path),
                        SCAN_CATEGORY_OTHER_FILE,
                        "symlinked directory is not followed".to_string(),
                    );
                    continue;
                }
                if !metadata.is_file() {
                    // Sockets, FIFOs, device nodes, etc.
                    progress.skipped_count += 1;
                    report.other_excluded_files += 1;
                    record_issue(
                        &mut report.skipped_files,
                        path_to_display(&path),
                        relative_path_for(&folder.path, &path),
                        SCAN_CATEGORY_OTHER_FILE,
                        "not a regular file".to_string(),
                    );
                    continue;
                }

                progress.files_seen += 1;
                let relative_path = relative_path_for(&folder.path, &path);
                match audio_format_from_path(&path) {
                    Some(format) => {
                        report.supported_audio_files += 1;
                        report.total_audio_files += 1;
                        match index_track(&path, format, metadata.len(), &self.artwork_dir, cache) {
                            Ok(track) => scanned.push(track),
                            Err(err) => {
                                progress.skipped_count += 1;
                                if err.category == SCAN_CATEGORY_ACCESS {
                                    report.access_errors += 1;
                                } else {
                                    report.decoding_errors += 1;
                                }
                                record_issue(
                                    &mut report.skipped_files,
                                    path_to_display(&path),
                                    relative_path,
                                    err.category,
                                    err.reason,
                                );
                            }
                        }
                    }
                    None => {
                        progress.skipped_count += 1;
                        let extension = path.extension().and_then(|ext| ext.to_str());
                        if is_audio_extension(&path) {
                            report.total_audio_files += 1;
                            report.unsupported_audio_files += 1;
                            let reason = match extension {
                                Some(ext) if !ext.is_empty() => format!(
                                    "unsupported audio format (.{ext}); supported formats are FLAC and WAV"
                                ),
                                _ => "unsupported audio format; supported formats are FLAC and WAV"
                                    .to_string(),
                            };
                            record_issue(
                                &mut report.skipped_files,
                                path_to_display(&path),
                                relative_path,
                                SCAN_CATEGORY_UNSUPPORTED_AUDIO,
                                reason,
                            );
                        } else {
                            report.other_excluded_files += 1;
                            let reason = match extension {
                                Some(ext) if !ext.is_empty() => {
                                    format!("unsupported file type (.{ext})")
                                }
                                _ => "unsupported file type".to_string(),
                            };
                            record_issue(
                                &mut report.skipped_files,
                                path_to_display(&path),
                                relative_path,
                                SCAN_CATEGORY_OTHER_FILE,
                                reason,
                            );
                        }
                    }
                }
                emit(progress, false);
            }
        }

        Some(scanned)
    }

    /// Replace the tracks linked to `folder_id` inside one transaction and
    /// upsert track rows by unique path. Existing track rows keep their stable
    /// row IDs; tracks no longer linked to any folder remain as offline records
    /// instead of being deleted. Returns `false` when the folder was removed
    /// while the scan was running.
    fn replace_folder_tracks(
        &self,
        folder_id: i64,
        folder_path: &str,
        tracks: &[ScannedTrack],
        report: &mut ScanReport,
    ) -> Result<u64, String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(db_err)?;

        let folder_exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM folders WHERE id = ?1)",
                params![folder_id],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        if !folder_exists {
            tx.commit().map_err(db_err)?;
            return Ok(0);
        }

        let now = unix_time_ms();
        let mut track_ids: Vec<i64> = Vec::with_capacity(tracks.len());
        for track in tracks {
            let duration_ms = track.duration_ms.map(|ms| ms.min(i64::MAX as u64) as i64);
            let size_bytes = track.size_bytes.min(i64::MAX as u64) as i64;
            let track_number = track.track_number.map(i64::from);
            let disc_number = track.disc_number.map(i64::from);
            let year = track.year.map(i64::from);
            let sample_rate = track.sample_rate.map(i64::from);
            let channels = track.channels.map(i64::from);
            let bit_depth = track.bit_depth.map(i64::from);
            let execute_result = tx.execute(
                "INSERT INTO tracks (
                     path, file_name, format, duration_ms, size_bytes, updated_at,
                     title, artist, album, album_artist, genre, track_number, disc_number,
                     year, date, composer, comment, sample_rate, channels, bit_depth,
                     codec, artwork_file, metadata_status, file_modified_ms
                 )
                 VALUES (
                     ?1, ?2, ?3, ?4, ?5, ?6,
                     ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                     ?14, ?15, ?16, ?17, ?18, ?19, ?20,
                     ?21, ?22, ?23, ?24
                 )
                 ON CONFLICT(path) DO UPDATE SET
                     file_name = excluded.file_name,
                     format = excluded.format,
                     duration_ms = excluded.duration_ms,
                     size_bytes = excluded.size_bytes,
                     updated_at = excluded.updated_at,
                     title = excluded.title,
                     artist = excluded.artist,
                     album = excluded.album,
                     album_artist = excluded.album_artist,
                     genre = excluded.genre,
                     track_number = excluded.track_number,
                     disc_number = excluded.disc_number,
                     year = excluded.year,
                     date = excluded.date,
                     composer = excluded.composer,
                     comment = excluded.comment,
                     sample_rate = excluded.sample_rate,
                     channels = excluded.channels,
                     bit_depth = excluded.bit_depth,
                     codec = excluded.codec,
                     artwork_file = excluded.artwork_file,
                     metadata_status = excluded.metadata_status,
                     file_modified_ms = excluded.file_modified_ms",
                params![
                    &track.path,
                    &track.file_name,
                    track.format,
                    duration_ms,
                    size_bytes,
                    now,
                    &track.title,
                    &track.artist,
                    &track.album,
                    &track.album_artist,
                    &track.genre,
                    track_number,
                    disc_number,
                    year,
                    &track.date,
                    &track.composer,
                    &track.comment,
                    sample_rate,
                    channels,
                    bit_depth,
                    &track.codec,
                    &track.artwork_file,
                    &track.metadata_status,
                    track.file_modified_ms,
                ],
            );
            if let Err(err) = execute_result {
                progress_database_failure(report, folder_path, track, err);
                continue;
            }
            let track_id: i64 = match tx.query_row(
                "SELECT id FROM tracks WHERE path = ?1",
                params![&track.path],
                |row| row.get(0),
            ) {
                Ok(id) => id,
                Err(err) => {
                    progress_database_failure(report, folder_path, track, err);
                    continue;
                }
            };
            if track.was_existing {
                report.existing_tracks += 1;
            } else {
                report.new_tracks += 1;
            }
            if track.metadata_status == "error" || track.metadata_error.is_some() {
                report.metadata_fallback_tracks += 1;
                record_issue(
                    &mut report.metadata_issues,
                    track.path.clone(),
                    relative_path_for(folder_path, Path::new(&track.path)),
                    SCAN_CATEGORY_METADATA_FALLBACK,
                    track.metadata_error.clone().unwrap_or_else(|| {
                        "metadata parsing failed; imported with filename fallback".to_string()
                    }),
                );
            }
            track_ids.push(track_id);
        }

        tx.execute(
            "DELETE FROM folder_tracks WHERE folder_id = ?1",
            params![folder_id],
        )
        .map_err(db_err)?;
        for track_id in &track_ids {
            tx.execute(
                "INSERT OR IGNORE INTO folder_tracks (folder_id, track_id)
                 VALUES (?1, ?2)",
                params![folder_id, track_id],
            )
            .map_err(db_err)?;
        }
        // Do not delete unlinked tracks here: preserving the row keeps stable
        // track IDs for playlist/queue/lyrics recovery when the folder returns.
        tx.commit().map_err(db_err)?;
        Ok(track_ids.len() as u64)
    }

    fn load_track_cache(&self) -> Result<HashMap<String, CachedTrack>, String> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare(
                "SELECT path, duration_ms, size_bytes, file_modified_ms,
                        title, artist, album, album_artist, genre,
                        track_number, disc_number, year, date, composer, comment,
                        sample_rate, channels, bit_depth, codec, artwork_file,
                        metadata_status
                 FROM tracks",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                let duration_ms: Option<i64> = row.get(1)?;
                let size_bytes: i64 = row.get(2)?;
                Ok((
                    row.get::<_, String>(0)?,
                    CachedTrack {
                        duration_ms: duration_ms.map(|ms| ms.max(0) as u64),
                        size_bytes: size_bytes.max(0) as u64,
                        file_modified_ms: row.get(3)?,
                        title: row.get(4)?,
                        artist: row.get(5)?,
                        album: row.get(6)?,
                        album_artist: row.get(7)?,
                        genre: row.get(8)?,
                        track_number: opt_u32(row, 9)?,
                        disc_number: opt_u32(row, 10)?,
                        year: opt_u32(row, 11)?,
                        date: row.get(12)?,
                        composer: row.get(13)?,
                        comment: row.get(14)?,
                        sample_rate: opt_u32(row, 15)?,
                        channels: opt_u32(row, 16)?,
                        bit_depth: opt_u32(row, 17)?,
                        codec: row.get(18)?,
                        artwork_file: row.get(19)?,
                        metadata_status: row.get(20)?,
                    },
                ))
            })
            .map_err(db_err)?;
        let mut cache = HashMap::new();
        for row in rows {
            let (path, cached) = row.map_err(db_err)?;
            cache.insert(path, cached);
        }
        Ok(cache)
    }

    fn cleanup_orphaned_artwork(&self) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        cleanup_orphaned_artwork_files(&conn, &self.artwork_dir);
        Ok(())
    }

    // ---------------------------------------------------------------------
    // Playlists
    // ---------------------------------------------------------------------

    pub fn create_playlist(&self, raw_name: &str) -> Result<Playlist, String> {
        let name = validate_playlist_name(raw_name)?;
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        let existing: Option<i64> = conn
            .query_row(
                "SELECT id FROM playlists WHERE name = ?1 COLLATE NOCASE",
                params![&name],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if existing.is_some() {
            return Err(format!("a playlist named \"{name}\" already exists"));
        }

        let now = unix_time_ms();
        conn.execute(
            "INSERT INTO playlists (name, created_at, updated_at) VALUES (?1, ?2, ?2)",
            params![&name, now],
        )
        .map_err(|err| match err {
            rusqlite::Error::SqliteFailure(code, _)
                if code.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                format!("a playlist named \"{name}\" already exists")
            }
            other => db_err(other),
        })?;
        let id = conn.last_insert_rowid();
        fetch_playlist_summary(&conn, id)
    }

    pub fn get_playlists(&self) -> Result<Vec<Playlist>, String> {
        let conn = self.connect()?;
        let sql = format!("{PLAYLIST_SELECT_SQL} ORDER BY p.name COLLATE NOCASE, p.id");
        let mut stmt = conn.prepare(&sql).map_err(db_err)?;
        let rows = stmt.query_map([], map_playlist_row).map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    pub fn rename_playlist(&self, playlist_id: i64, raw_name: &str) -> Result<Playlist, String> {
        let name = validate_playlist_name(raw_name)?;
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        if !playlist_exists(&conn, playlist_id)? {
            return Err("playlist not found".to_string());
        }
        let duplicate: Option<i64> = conn
            .query_row(
                "SELECT id FROM playlists
                  WHERE name = ?1 COLLATE NOCASE AND id <> ?2",
                params![&name, playlist_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if duplicate.is_some() {
            return Err(format!("a playlist named \"{name}\" already exists"));
        }
        let now = unix_time_ms();
        conn.execute(
            "UPDATE playlists SET name = ?1, updated_at = ?2 WHERE id = ?3",
            params![&name, now, playlist_id],
        )
        .map_err(|err| match err {
            rusqlite::Error::SqliteFailure(code, _)
                if code.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                format!("a playlist named \"{name}\" already exists")
            }
            other => db_err(other),
        })?;
        fetch_playlist_summary(&conn, playlist_id)
    }

    pub fn delete_playlist(&self, playlist_id: i64) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        // playlist_tracks rows are removed by ON DELETE CASCADE. Music files and
        // library tracks are never touched.
        conn.execute("DELETE FROM playlists WHERE id = ?1", params![playlist_id])
            .map_err(db_err)?;
        Ok(())
    }

    pub fn get_playlist_track_ids(&self, playlist_id: i64) -> Result<Vec<i64>, String> {
        let conn = self.connect()?;
        if !playlist_exists(&conn, playlist_id)? {
            return Err("playlist not found".to_string());
        }
        let mut stmt = conn
            .prepare(
                "SELECT track_id FROM playlist_tracks
                  WHERE playlist_id = ?1
                  ORDER BY position ASC, track_id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![playlist_id], |row| row.get::<_, i64>(0))
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    pub fn add_track_to_playlist(
        &self,
        playlist_id: i64,
        track_id: i64,
    ) -> Result<Playlist, String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(db_err)?;
        if !playlist_exists(&tx, playlist_id)? {
            return Err("playlist not found".to_string());
        }
        let track_exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM tracks WHERE id = ?1)",
                params![track_id],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        if !track_exists {
            return Err("track is not in the library".to_string());
        }
        let already_present: bool = tx
            .query_row(
                "SELECT EXISTS(
                     SELECT 1 FROM playlist_tracks
                      WHERE playlist_id = ?1 AND track_id = ?2
                 )",
                params![playlist_id, track_id],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        if already_present {
            return Err("track is already in this playlist".to_string());
        }
        let next_position: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(position), -1) + 1
                   FROM playlist_tracks
                  WHERE playlist_id = ?1",
                params![playlist_id],
                |row| row.get(0),
            )
            .map_err(db_err)?;
        tx.execute(
            "INSERT INTO playlist_tracks (playlist_id, track_id, position)
             VALUES (?1, ?2, ?3)",
            params![playlist_id, track_id, next_position],
        )
        .map_err(db_err)?;
        tx.execute(
            "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
            params![unix_time_ms(), playlist_id],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        fetch_playlist_summary(&conn, playlist_id)
    }

    /// Add selected tracks to one or more playlists atomically. Existing
    /// membership is skipped without duplicating rows; new tracks are appended
    /// to each playlist in the caller's selected order.
    pub fn add_tracks_to_playlists(
        &self,
        playlist_ids: &[i64],
        track_ids: &[i64],
    ) -> Result<PlaylistBulkAddResult, String> {
        if playlist_ids.is_empty() {
            return Err("select at least one playlist".to_string());
        }
        if track_ids.is_empty() {
            return Err("select at least one track".to_string());
        }
        let mut unique_playlists = Vec::new();
        for id in playlist_ids {
            if !unique_playlists.contains(id) {
                unique_playlists.push(*id);
            }
        }
        let mut unique_tracks = Vec::new();
        for id in track_ids {
            if !unique_tracks.contains(id) {
                unique_tracks.push(*id);
            }
        }

        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(db_err)?;

        for track_id in &unique_tracks {
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM tracks WHERE id = ?1)",
                    params![track_id],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if !exists {
                return Err("one of the selected tracks is not in the library".to_string());
            }
        }

        let mut results = Vec::with_capacity(unique_playlists.len());
        let now = unix_time_ms();
        let mut total_added = 0u64;
        let mut total_skipped = 0u64;
        for playlist_id in unique_playlists {
            let playlist_name: Option<String> = tx
                .query_row(
                    "SELECT name FROM playlists WHERE id = ?1",
                    params![playlist_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db_err)?;
            let Some(playlist_name) = playlist_name else {
                return Err("one of the selected playlists no longer exists".to_string());
            };

            let mut present = HashSet::new();
            {
                let mut stmt = tx
                    .prepare("SELECT track_id FROM playlist_tracks WHERE playlist_id = ?1")
                    .map_err(db_err)?;
                let rows = stmt
                    .query_map(params![playlist_id], |row| row.get::<_, i64>(0))
                    .map_err(db_err)?;
                for row in rows {
                    present.insert(row.map_err(db_err)?);
                }
            }
            let mut next_position: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(position), -1) + 1
                       FROM playlist_tracks
                      WHERE playlist_id = ?1",
                    params![playlist_id],
                    |row| row.get(0),
                )
                .map_err(db_err)?;

            let mut added = 0u64;
            let mut skipped = 0u64;
            for track_id in &unique_tracks {
                if present.contains(track_id) {
                    skipped += 1;
                    continue;
                }
                tx.execute(
                    "INSERT INTO playlist_tracks (playlist_id, track_id, position)
                     VALUES (?1, ?2, ?3)",
                    params![playlist_id, track_id, next_position],
                )
                .map_err(db_err)?;
                present.insert(*track_id);
                next_position += 1;
                added += 1;
            }
            if added > 0 {
                tx.execute(
                    "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
                    params![now, playlist_id],
                )
                .map_err(db_err)?;
            }
            total_added += added;
            total_skipped += skipped;
            results.push(PlaylistBulkAddItem {
                playlist_id,
                name: playlist_name,
                added,
                skipped_existing: skipped,
                track_count: present.len() as u64,
            });
        }
        tx.commit().map_err(db_err)?;
        Ok(PlaylistBulkAddResult {
            playlists: results,
            added_entries: total_added,
            skipped_existing: total_skipped,
            selected_tracks: unique_tracks.len() as u64,
        })
    }

    pub fn remove_track_from_playlist(
        &self,
        playlist_id: i64,
        track_id: i64,
    ) -> Result<Playlist, String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(db_err)?;
        if !playlist_exists(&tx, playlist_id)? {
            return Err("playlist not found".to_string());
        }
        let removed = tx
            .execute(
                "DELETE FROM playlist_tracks
                  WHERE playlist_id = ?1 AND track_id = ?2",
                params![playlist_id, track_id],
            )
            .map_err(db_err)?;
        if removed > 0 {
            tx.execute(
                "UPDATE playlists SET updated_at = ?1 WHERE id = ?2",
                params![unix_time_ms(), playlist_id],
            )
            .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
        fetch_playlist_summary(&conn, playlist_id)
    }

    // ---------------------------------------------------------------------
    // Persisted play queue
    // ---------------------------------------------------------------------

    pub fn get_queue_state(&self) -> Result<QueueState, String> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare(
                "SELECT q.entry_id, q.track_id
                   FROM queue_entries q
                   JOIN tracks t ON t.id = q.track_id
                  ORDER BY q.position ASC, q.entry_id ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(QueueEntry {
                    entry_id: row.get(0)?,
                    track_id: row.get(1)?,
                })
            })
            .map_err(db_err)?;
        let entries = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)?;

        let entry_ids: HashSet<String> = entries.iter().map(|e| e.entry_id.clone()).collect();
        let current_entry_id =
            get_setting(&conn, "queue_current_entry_id")?.filter(|id| entry_ids.contains(id));
        let shuffle = matches!(
            get_setting(&conn, "queue_shuffle")?.as_deref(),
            Some("1") | Some("true")
        );
        let repeat_mode = normalize_repeat_mode(
            get_setting(&conn, "queue_repeat")?
                .as_deref()
                .unwrap_or("off"),
        )
        .to_string();
        let stored_order: Vec<String> = get_setting(&conn, "queue_play_order")?
            .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
            .unwrap_or_default();
        let mut seen = HashSet::new();
        let mut play_order = Vec::new();
        for id in stored_order {
            if entry_ids.contains(&id) && seen.insert(id.clone()) {
                play_order.push(id);
            }
        }
        let revision = get_setting(&conn, "queue_revision")?
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);

        Ok(QueueState {
            entries,
            current_entry_id,
            shuffle,
            repeat_mode,
            play_order,
            revision,
        })
    }

    pub fn get_track_audio_location(
        &self,
        track_id: i64,
    ) -> Result<Option<(String, String)>, String> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT path, format FROM tracks WHERE id = ?1",
            params![track_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(db_err)
    }

    #[allow(dead_code)]
    pub fn get_track_lyrics_context(
        &self,
        track_id: i64,
    ) -> Result<Option<TrackLyricsContext>, String> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT path, format, file_name, title, artist, album
               FROM tracks WHERE id = ?1",
            params![track_id],
            |row| {
                Ok(TrackLyricsContext {
                    path: row.get(0)?,
                    format: row.get(1)?,
                    file_name: row.get(2)?,
                    title: row.get(3)?,
                    artist: row.get(4)?,
                    album: row.get(5)?,
                })
            },
        )
        .optional()
        .map_err(db_err)
    }

    pub fn get_track_lyrics_source_data(
        &self,
        track_id: i64,
    ) -> Result<Option<TrackLyricsSourceData>, String> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT t.path, t.format, t.file_name, t.title, t.artist, t.album,
                    u.synchronized, u.text, u.source_file_name, u.updated_at, o.offset_ms, t.id
               FROM tracks t
               LEFT JOIN user_lyrics u ON u.track_id = t.id
               LEFT JOIN lyrics_sync_offsets o ON o.track_id = t.id
              WHERE t.id = ?1",
            params![track_id],
            lyrics_source_from_row,
        )
        .optional()
        .map_err(db_err)
    }

    pub fn get_all_track_lyrics_source_data(&self) -> Result<Vec<TrackLyricsSourceData>, String> {
        let conn = self.connect()?;
        let mut statement = conn
            .prepare(
                "SELECT t.path, t.format, t.file_name, t.title, t.artist, t.album,
                        u.synchronized, u.text, u.source_file_name, u.updated_at, o.offset_ms, t.id
                   FROM tracks t
                   LEFT JOIN user_lyrics u ON u.track_id = t.id
                   LEFT JOIN lyrics_sync_offsets o ON o.track_id = t.id
                  WHERE EXISTS (
                      SELECT 1 FROM folder_tracks ft WHERE ft.track_id = t.id
                  )
                  ORDER BY t.id",
            )
            .map_err(db_err)?;
        let rows = statement
            .query_map([], lyrics_source_from_row)
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    /// Whether a library track exists and its audio file can currently be
    /// opened for reading.
    pub fn check_track_available(&self, track_id: i64) -> Result<bool, String> {
        let Some((path, _format)) = self.get_track_audio_location(track_id)? else {
            return Ok(false);
        };
        let is_file = fs::metadata(&path)
            .map(|meta| meta.is_file())
            .unwrap_or(false);
        if !is_file {
            return Ok(false);
        }
        Ok(fs::File::open(&path).is_ok())
    }

    /// Read the saved volume. Missing or non-numeric values return `None`;
    /// numeric out-of-range values are clamped to 0..=100.
    pub fn get_saved_volume(&self) -> Result<Option<u8>, String> {
        let conn = self.connect()?;
        let Some(raw) = get_setting(&conn, "player_volume")? else {
            return Ok(None);
        };
        let Ok(parsed) = raw.trim().parse::<i64>() else {
            return Ok(None);
        };
        Ok(Some(parsed.clamp(0, 100) as u8))
    }

    pub fn save_volume(&self, volume: u8) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        set_setting(&conn, "player_volume", &volume.min(100).to_string())?;
        Ok(())
    }

    /// User-managed local lyrics override for one library track.
    pub fn get_user_lyrics(&self, track_id: i64) -> Result<Option<UserLyricsRecord>, String> {
        let conn = self.connect()?;
        conn.query_row(
            "SELECT synchronized, text, source_file_name, updated_at
               FROM user_lyrics WHERE track_id = ?1",
            params![track_id],
            |row| {
                Ok(UserLyricsRecord {
                    synchronized: row.get::<_, i64>(0)? != 0,
                    text: row.get(1)?,
                    source_file_name: row.get(2)?,
                    updated_at: row.get(3)?,
                })
            },
        )
        .optional()
        .map_err(db_err)
    }

    pub fn save_user_lyrics(
        &self,
        track_id: i64,
        text: &str,
        synchronized: bool,
        source_file_name: Option<&str>,
    ) -> Result<(), String> {
        if text.trim().is_empty() || text.chars().count() > MAX_USER_LYRICS_CHARS {
            return Err(format!(
                "lyrics text must be 1..={MAX_USER_LYRICS_CHARS} characters"
            ));
        }
        if text.contains('\0') {
            return Err("lyrics text contains invalid characters".to_string());
        }
        let file_name = source_file_name
            .map(Path::new)
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty());
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        let now = unix_time_ms();
        conn.execute(
            "INSERT INTO user_lyrics (track_id, synchronized, text, source_file_name, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(track_id) DO UPDATE SET
                 synchronized = excluded.synchronized,
                 text = excluded.text,
                 source_file_name = excluded.source_file_name,
                 updated_at = excluded.updated_at",
            params![track_id, i64::from(synchronized), text, file_name, now],
        )
        .map_err(db_err)?;
        Ok(())
    }

    pub fn delete_user_lyrics(&self, track_id: i64) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        conn.execute(
            "DELETE FROM user_lyrics WHERE track_id = ?1",
            params![track_id],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// Per-track manual sync adjustment in milliseconds (0 when unset).
    #[allow(dead_code)]
    pub fn get_lyrics_sync_offset(&self, track_id: i64) -> Result<i64, String> {
        let conn = self.connect()?;
        let value = conn
            .query_row(
                "SELECT offset_ms FROM lyrics_sync_offsets WHERE track_id = ?1",
                params![track_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(db_err)?;
        Ok(value
            .unwrap_or(0)
            .clamp(-MAX_LYRICS_SYNC_OFFSET_MS, MAX_LYRICS_SYNC_OFFSET_MS))
    }

    pub fn save_lyrics_sync_offset(&self, track_id: i64, offset_ms: i64) -> Result<(), String> {
        let offset = offset_ms.clamp(-MAX_LYRICS_SYNC_OFFSET_MS, MAX_LYRICS_SYNC_OFFSET_MS);
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let conn = self.connect()?;
        if offset == 0 {
            conn.execute(
                "DELETE FROM lyrics_sync_offsets WHERE track_id = ?1",
                params![track_id],
            )
            .map_err(db_err)?;
        } else {
            let now = unix_time_ms();
            conn.execute(
                "INSERT INTO lyrics_sync_offsets (track_id, offset_ms, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(track_id) DO UPDATE SET
                     offset_ms = excluded.offset_ms,
                     updated_at = excluded.updated_at",
                params![track_id, offset, now],
            )
            .map_err(db_err)?;
        }
        Ok(())
    }

    /// Focused application preferences stored in `player_settings`.
    pub fn get_app_settings(&self) -> Result<AppSettings, String> {
        let conn = self.connect()?;
        let auto_scroll =
            parse_bool_setting(get_setting(&conn, "lyrics_auto_scroll")?.as_deref(), true);
        let show_source =
            parse_bool_setting(get_setting(&conn, "lyrics_show_source")?.as_deref(), true);
        let output_device_id = get_setting(&conn, "output_device_id")?
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let sync_step = get_setting(&conn, "lyrics_sync_step_ms")?
            .and_then(|value| value.trim().parse::<i64>().ok())
            .filter(|value| LYRICS_SYNC_STEPS_MS.contains(value))
            .unwrap_or(DEFAULT_LYRICS_SYNC_STEP_MS);
        let font_size = match get_setting(&conn, "lyrics_font_size")?.as_deref() {
            Some("large") => "large",
            _ => "normal",
        }
        .to_string();
        let track_density = match get_setting(&conn, "track_density")?.as_deref() {
            Some("compact") => "compact",
            _ => "comfortable",
        }
        .to_string();
        let ui_scale = get_setting(&conn, "ui_scale")?
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|value| UI_SCALE_PERCENTS.contains(value))
            .unwrap_or(DEFAULT_UI_SCALE_PERCENT);
        Ok(AppSettings {
            lyrics_auto_scroll: auto_scroll,
            lyrics_show_source: show_source,
            output_device_id,
            lyrics_sync_step_ms: sync_step,
            lyrics_font_size: font_size,
            track_density,
            ui_scale,
        })
    }

    pub fn save_app_setting(&self, key: &str, value: &str) -> Result<(), String> {
        if !APP_SETTING_KEYS.contains(&key) {
            return Err(format!("unsupported setting key: {key}"));
        }
        let normalized = match key {
            "output_device_id" => value.trim().to_string(),
            "lyrics_auto_scroll" | "lyrics_show_source" => {
                let trimmed = value.trim();
                if !trimmed.is_empty()
                    && trimmed != "0"
                    && trimmed != "1"
                    && !trimmed.eq_ignore_ascii_case("true")
                    && !trimmed.eq_ignore_ascii_case("false")
                {
                    return Err(format!("invalid boolean setting value for {key}: {value}"));
                }
                if trimmed == "1" || trimmed.eq_ignore_ascii_case("true") {
                    "1".to_string()
                } else {
                    "0".to_string()
                }
            }
            "lyrics_sync_step_ms" => {
                let parsed = value
                    .trim()
                    .parse::<i64>()
                    .map_err(|_| "lyrics_sync_step_ms must be an integer".to_string())?;
                if !LYRICS_SYNC_STEPS_MS.contains(&parsed) {
                    return Err(format!(
                        "lyrics_sync_step_ms must be one of 50, 100, 250, 500, or 1000"
                    ));
                }
                parsed.to_string()
            }
            "lyrics_font_size" => match value.trim() {
                "normal" | "large" => value.trim().to_string(),
                _ => return Err("lyrics_font_size must be normal or large".to_string()),
            },
            "track_density" => match value.trim() {
                "comfortable" | "compact" => value.trim().to_string(),
                _ => {
                    return Err("track_density must be comfortable or compact".to_string());
                }
            },
            "ui_scale" => {
                let parsed = value
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "ui_scale must be an integer percentage".to_string())?;
                if !UI_SCALE_PERCENTS.contains(&parsed) {
                    return Err(format!(
                        "ui_scale must be one of {}",
                        UI_SCALE_PERCENTS
                            .iter()
                            .map(|value| value.to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                parsed.to_string()
            }
            _ => return Err(format!("unsupported setting key: {key}")),
        };
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "write_lock poisoned".to_string())?;
        let conn = self.connect()?;
        set_setting(&conn, key, &normalized)?;
        Ok(())
    }

    pub fn get_playback_session(&self) -> Result<PlaybackSession, String> {
        let conn = self.connect()?;
        let track_id = get_setting(&conn, "session_track_id")?
            .and_then(|value| value.trim().parse::<i64>().ok())
            .filter(|id| *id > 0);
        let entry_id = get_setting(&conn, "session_entry_id")?
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let position_ms = get_setting(&conn, "session_position_ms")?
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let revision = get_setting(&conn, "session_revision")?
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(0);
        Ok(PlaybackSession {
            track_id,
            entry_id,
            position_ms,
            revision,
        })
    }

    pub fn save_playback_session(&self, session: &PlaybackSession) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(db_err)?;
        let stored_revision = get_setting(&tx, "session_revision")?
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if session.revision > 0 {
            if session.revision < stored_revision {
                return Err(format!(
                    "stale playback session revision {} (stored revision {stored_revision})",
                    session.revision
                ));
            }
            if session.revision == stored_revision {
                return Ok(());
            }
        }
        let track_id = session.track_id.filter(|id| *id > 0);
        let entry_id = session
            .entry_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        set_setting(
            &tx,
            "session_track_id",
            &track_id.map(|id| id.to_string()).unwrap_or_default(),
        )?;
        set_setting(&tx, "session_entry_id", entry_id.unwrap_or(""))?;
        set_setting(&tx, "session_position_ms", &session.position_ms.to_string())?;
        if session.revision > 0 {
            set_setting(&tx, "session_revision", &session.revision.to_string())?;
        }
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    /// Best-effort checkpoint written during application exit using the
    /// engine's last successfully loaded track path. Does not advance the
    /// frontend session revision; only updates the saved values.
    pub fn save_exit_playback_session(
        &self,
        path: Option<&str>,
        position_ms: u64,
    ) -> Result<(), String> {
        let Some(path) = path else {
            return Ok(());
        };
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(db_err)?;
        let track_id: Option<i64> = tx
            .query_row(
                "SELECT id FROM tracks WHERE path = ?1",
                params![path],
                |row| row.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let Some(track_id) = track_id else {
            return Ok(());
        };
        let current_entry_id = get_setting(&tx, "queue_current_entry_id")?
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let mut entry_id: Option<String> = None;
        if let Some(current_id) = current_entry_id.as_deref() {
            let matches: bool = tx
                .query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM queue_entries
                          WHERE entry_id = ?1 AND track_id = ?2
                     )",
                    params![current_id, track_id],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            if matches {
                entry_id = Some(current_id.to_string());
            }
        }
        if entry_id.is_none() {
            entry_id = tx
                .query_row(
                    "SELECT entry_id FROM queue_entries
                      WHERE track_id = ?1
                      ORDER BY position ASC, entry_id ASC
                      LIMIT 1",
                    params![track_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db_err)?;
        }
        set_setting(&tx, "session_track_id", &track_id.to_string())?;
        set_setting(&tx, "session_entry_id", entry_id.as_deref().unwrap_or(""))?;
        set_setting(&tx, "session_position_ms", &position_ms.to_string())?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    pub fn save_queue_state(&self, state: &QueueState) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(db_err)?;

        // Reject stale asynchronous saves before touching any queue data.
        let stored_revision = get_setting(&tx, "queue_revision")?
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        if state.revision > 0 {
            if state.revision < stored_revision {
                return Err(format!(
                    "stale queue revision {} (stored revision {stored_revision})",
                    state.revision
                ));
            }
            if state.revision == stored_revision {
                // Duplicate delivery of the already-applied revision is a no-op.
                return Ok(());
            }
        }

        // Load current rows once so unchanged queue state avoids writes.
        let existing_entries: Vec<(String, i64, i64)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT entry_id, track_id, position
                       FROM queue_entries
                      ORDER BY position ASC, entry_id ASC",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .map_err(db_err)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)?
        };
        let existing_map: HashMap<String, (i64, i64)> = existing_entries
            .iter()
            .map(|(entry_id, track_id, position)| (entry_id.clone(), (*track_id, *position)))
            .collect();

        // Validate every referenced track id in a small number of batched
        // queries instead of one EXISTS query per queue entry.
        let mut unique_track_ids = Vec::new();
        let mut seen_track_ids = HashSet::new();
        for entry in &state.entries {
            if seen_track_ids.insert(entry.track_id) {
                unique_track_ids.push(entry.track_id);
            }
        }
        let existing_track_ids = load_existing_track_ids(&tx, &unique_track_ids)?;

        let mut valid_ids: HashSet<String> = HashSet::new();
        let mut desired_entries: Vec<QueueEntry> = Vec::new();
        for entry in &state.entries {
            let entry_id = entry.entry_id.trim();
            if entry_id.is_empty() || valid_ids.contains(entry_id) {
                continue;
            }
            if !existing_track_ids.contains(&entry.track_id) {
                // Stale queue references are dropped rather than failing the save.
                continue;
            }
            valid_ids.insert(entry_id.to_string());
            desired_entries.push(QueueEntry {
                entry_id: entry_id.to_string(),
                track_id: entry.track_id,
            });
        }

        let entries_unchanged = existing_entries.len() == desired_entries.len()
            && existing_entries
                .iter()
                .zip(desired_entries.iter())
                .enumerate()
                .all(|(index, ((existing_id, track_id, position), desired))| {
                    existing_id == &desired.entry_id
                        && *track_id == desired.track_id
                        && *position == index as i64
                });

        if !entries_unchanged {
            let desired_ids: HashSet<&str> = desired_entries
                .iter()
                .map(|entry| entry.entry_id.as_str())
                .collect();
            {
                let mut delete_stmt = tx
                    .prepare("DELETE FROM queue_entries WHERE entry_id = ?1")
                    .map_err(db_err)?;
                for (entry_id, _, _) in &existing_entries {
                    if !desired_ids.contains(entry_id.as_str()) {
                        delete_stmt.execute(params![entry_id]).map_err(db_err)?;
                    }
                }
            }
            {
                let mut upsert_stmt = tx
                    .prepare(
                        "INSERT INTO queue_entries (entry_id, track_id, position)
                         VALUES (?1, ?2, ?3)
                         ON CONFLICT(entry_id) DO UPDATE SET
                             track_id = excluded.track_id,
                             position = excluded.position
                         WHERE queue_entries.track_id <> excluded.track_id
                            OR queue_entries.position <> excluded.position",
                    )
                    .map_err(db_err)?;
                for (index, entry) in desired_entries.iter().enumerate() {
                    let position = index as i64;
                    let changed = match existing_map.get(&entry.entry_id) {
                        Some((track_id, existing_position)) => {
                            *track_id != entry.track_id || *existing_position != position
                        }
                        None => true,
                    };
                    if changed {
                        upsert_stmt
                            .execute(params![entry.entry_id, entry.track_id, position])
                            .map_err(db_err)?;
                    }
                }
            }
        }

        let current_entry_id = state
            .current_entry_id
            .as_deref()
            .map(str::trim)
            .filter(|id| valid_ids.contains(*id))
            .map(str::to_owned);
        let repeat_mode = normalize_repeat_mode(&state.repeat_mode);
        let mut seen = HashSet::new();
        let mut play_order = Vec::new();
        for id in &state.play_order {
            let id = id.trim();
            if valid_ids.contains(id) && seen.insert(id.to_string()) {
                play_order.push(id.to_string());
            }
        }
        let play_order_json = serde_json::to_string(&play_order)
            .map_err(|err| format!("cannot serialize queue order: {err}"))?;

        set_setting(
            &tx,
            "queue_current_entry_id",
            current_entry_id.as_deref().unwrap_or(""),
        )?;
        set_setting(&tx, "queue_shuffle", if state.shuffle { "1" } else { "0" })?;
        set_setting(&tx, "queue_repeat", repeat_mode)?;
        set_setting(&tx, "queue_play_order", &play_order_json)?;
        if state.revision > 0 {
            set_setting(&tx, "queue_revision", &state.revision.to_string())?;
        }
        tx.commit().map_err(db_err)?;
        Ok(())
    }
}

fn load_existing_track_ids(
    tx: &rusqlite::Transaction<'_>,
    track_ids: &[i64],
) -> Result<HashSet<i64>, String> {
    const CHUNK_SIZE: usize = 400;
    let mut existing = HashSet::new();
    for chunk in track_ids.chunks(CHUNK_SIZE) {
        if chunk.is_empty() {
            continue;
        }
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!("SELECT id FROM tracks WHERE id IN ({placeholders})");
        let mut stmt = tx.prepare(&sql).map_err(db_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                row.get::<_, i64>(0)
            })
            .map_err(db_err)?;
        for id in rows {
            existing.insert(id.map_err(db_err)?);
        }
    }
    Ok(existing)
}

fn validate_playlist_name(raw_name: &str) -> Result<String, String> {
    let name = raw_name.trim();
    if name.is_empty() {
        return Err("playlist name cannot be empty".to_string());
    }
    if name.chars().any(char::is_control) {
        return Err("playlist name contains invalid characters".to_string());
    }
    if name.chars().count() > MAX_PLAYLIST_NAME_CHARS {
        return Err(format!(
            "playlist name must be at most {MAX_PLAYLIST_NAME_CHARS} characters"
        ));
    }
    Ok(name.to_string())
}

fn parse_bool_setting(raw: Option<&str>, default: bool) -> bool {
    match raw.map(str::trim) {
        Some("1") => true,
        Some("0") => false,
        Some(value) if value.eq_ignore_ascii_case("true") => true,
        Some(value) if value.eq_ignore_ascii_case("false") => false,
        _ => default,
    }
}

fn normalize_repeat_mode(raw: &str) -> &'static str {
    match raw.trim() {
        "one" => "one",
        "all" => "all",
        _ => "off",
    }
}

fn playlist_exists(conn: &Connection, playlist_id: i64) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM playlists WHERE id = ?1)",
        params![playlist_id],
        |row| row.get(0),
    )
    .map_err(db_err)
}

fn map_playlist_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Playlist> {
    let track_count: i64 = row.get(4)?;
    let total_duration_ms: Option<i64> = row.get(5)?;
    Ok(Playlist {
        id: row.get(0)?,
        name: row.get(1)?,
        created_at: row.get(2)?,
        updated_at: row.get(3)?,
        track_count: track_count.max(0) as u64,
        total_duration_ms: total_duration_ms.map(|ms| ms.max(0) as u64),
    })
}

fn fetch_playlist_summary(conn: &Connection, playlist_id: i64) -> Result<Playlist, String> {
    let sql = format!("{PLAYLIST_SELECT_SQL} WHERE p.id = ?1");
    conn.query_row(&sql, params![playlist_id], map_playlist_row)
        .optional()
        .map_err(db_err)?
        .ok_or_else(|| "playlist not found".to_string())
}

fn get_setting(conn: &Connection, key: &str) -> Result<Option<String>, String> {
    conn.query_row(
        "SELECT value FROM player_settings WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .optional()
    .map_err(db_err)
}

fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO player_settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value
         WHERE player_settings.value <> excluded.value",
        params![key, value],
    )
    .map_err(db_err)?;
    Ok(())
}

struct ScanGuard<'a>(&'a AtomicBool);

impl Drop for ScanGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn normalize_folder_path(raw_path: &str) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("folder path is empty".to_string());
    }
    let path = PathBuf::from(trimmed);
    let metadata = fs::metadata(&path)
        .map_err(|err| format!("cannot access folder {}: {err}", path.display()))?;
    if !metadata.is_dir() {
        return Err(format!("not a folder: {}", path.display()));
    }
    fs::canonicalize(&path)
        .map_err(|err| format!("cannot resolve folder {}: {err}", path.display()))
}

fn audio_format_from_path(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "flac" => Some("flac"),
        "wav" => Some("wav"),
        _ => None,
    }
}

fn is_audio_extension(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "flac"
            | "wav"
            | "mp3"
            | "m4a"
            | "m4b"
            | "aac"
            | "ogg"
            | "oga"
            | "opus"
            | "wma"
            | "aiff"
            | "aif"
            | "alac"
            | "ape"
            | "wv"
            | "dsf"
            | "dff"
            | "mka"
            | "ac3"
            | "amr"
    )
}

fn index_track(
    path: &Path,
    format: &'static str,
    size_bytes: u64,
    artwork_dir: &Path,
    cache: &HashMap<String, CachedTrack>,
) -> Result<ScannedTrack, TrackIndexError> {
    let canonical = fs::canonicalize(path).map_err(|err| TrackIndexError {
        category: SCAN_CATEGORY_ACCESS,
        reason: format!("cannot resolve audio file: {err}"),
    })?;
    let canonical_str = path_to_string(&canonical).map_err(|reason| TrackIndexError {
        category: SCAN_CATEGORY_ACCESS,
        reason,
    })?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .or_else(|| canonical.file_name().and_then(|name| name.to_str()))
        .map(str::to_owned)
        .ok_or_else(|| TrackIndexError {
            category: SCAN_CATEGORY_ACCESS,
            reason: "file name is not valid UTF-8".to_string(),
        })?;
    let modified_ms = fs::metadata(&canonical)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(system_time_to_ms);
    let was_existing = cache.contains_key(&canonical_str);

    if let Some(cached) = cache.get(&canonical_str) {
        if cached.is_reusable(size_bytes, modified_ms) {
            return Ok(cached
                .clone()
                .into_scanned(canonical_str, file_name, format));
        }
    }

    // Opening with the existing decoder validates the header with the same
    // parser used for playback and yields the stream properties. Nothing is
    // decoded here and the file is opened read-only.
    let decoder = TrackDecoder::open(&canonical).map_err(|err| {
        let category = match err.kind {
            AudioErrorKind::FileNotFound | AudioErrorKind::PermissionDenied => SCAN_CATEGORY_ACCESS,
            _ => SCAN_CATEGORY_DECODING,
        };
        TrackIndexError {
            category,
            reason: format!("cannot index audio file: {}", err.message),
        }
    })?;
    let info = decoder.info().clone();
    drop(decoder);

    // Metadata errors are non-fatal: the track is still indexed with its
    // technical properties and filename fallback so one malformed tag block
    // never removes a supported audio file from the library.
    let (extracted, metadata_status, metadata_error) =
        match metadata::extract_file_metadata(&canonical, format) {
            Ok(metadata) => {
                let status = if metadata.has_content() {
                    "ok"
                } else {
                    "empty"
                };
                (metadata, status.to_string(), None)
            }
            Err(err) => (
                ExtractedMetadata::default(),
                "error".to_string(),
                Some(format!(
                    "metadata parsing failed; imported with filename fallback: {err}"
                )),
            ),
        };

    let artwork_file = extracted
        .artwork
        .as_ref()
        .and_then(|art| artwork::store_image(artwork_dir, &art.bytes));
    let codec = match format {
        "flac" => Some("FLAC".to_string()),
        "wav" => Some("PCM".to_string()),
        _ => None,
    };

    Ok(ScannedTrack {
        path: canonical_str,
        file_name,
        format,
        duration_ms: info.duration_ms,
        size_bytes,
        file_modified_ms: modified_ms,
        title: extracted.title,
        artist: extracted.artist,
        album: extracted.album,
        album_artist: extracted.album_artist,
        genre: extracted.genre,
        track_number: extracted.track_number,
        disc_number: extracted.disc_number,
        year: extracted.year,
        date: extracted.date,
        composer: extracted.composer,
        comment: extracted.comment,
        sample_rate: Some(info.sample_rate),
        channels: Some(info.channels),
        bit_depth: (info.bits_per_sample > 0).then_some(info.bits_per_sample),
        codec,
        artwork_file,
        metadata_status,
        metadata_error,
        was_existing,
    })
}

fn table_has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, String> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
            params![table, column],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    Ok(count > 0)
}

fn opt_u32(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<u32>> {
    let value: Option<i64> = row.get(index)?;
    Ok(value.and_then(|number| u32::try_from(number).ok()))
}

fn cleanup_orphaned_artwork_files(conn: &Connection, artwork_dir: &Path) {
    let referenced: HashSet<String> = {
        let Ok(mut stmt) =
            conn.prepare("SELECT artwork_file FROM tracks WHERE artwork_file IS NOT NULL")
        else {
            return;
        };
        let collected = match stmt.query_map([], |row| row.get::<_, String>(0)) {
            Ok(rows) => rows.flatten().collect(),
            Err(_) => return,
        };
        collected
    };

    let Ok(entries) = fs::read_dir(artwork_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if referenced.contains(&name) || !artwork::is_managed_artwork_file_name(&name) {
            continue;
        }
        let _ = fs::remove_file(entry.path());
    }
}

fn record_issue(
    issues: &mut Vec<ScanIssue>,
    path: String,
    relative_path: String,
    category: &'static str,
    reason: String,
) {
    if issues.len() < MAX_REPORTED_SKIPPED {
        issues.push(ScanIssue {
            path,
            relative_path,
            category: category.to_string(),
            reason,
        });
    }
}

fn progress_database_failure(
    report: &mut ScanReport,
    folder_path: &str,
    track: &ScannedTrack,
    err: rusqlite::Error,
) {
    report.database_errors += 1;
    report.skipped_count += 1;
    record_issue(
        &mut report.skipped_files,
        track.path.clone(),
        relative_path_for(folder_path, Path::new(&track.path)),
        SCAN_CATEGORY_DATABASE,
        format!("database insert/update failed: {err}"),
    );
}

fn relative_path_for(folder_path: &str, path: &Path) -> String {
    let root = Path::new(folder_path);
    if let Ok(relative) = path.strip_prefix(root) {
        if !relative.as_os_str().is_empty() {
            return path_to_display(relative);
        }
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .unwrap_or_else(|| path_to_display(path))
}

fn path_to_string(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("path is not valid UTF-8: {}", path.display()))
}

fn path_to_display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn system_time_to_ms(time: SystemTime) -> Option<i64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_millis().min(i64::MAX as u128) as i64)
}

fn unix_time_ms() -> i64 {
    system_time_to_ms(SystemTime::now()).unwrap_or(0)
}

fn lyrics_source_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TrackLyricsSourceData> {
    let synchronized = row.get::<_, Option<i64>>(6)?;
    let text = row.get::<_, Option<String>>(7)?;
    let user_lyrics = match (synchronized, text) {
        (Some(synchronized), Some(text)) => Some(UserLyricsRecord {
            synchronized: synchronized != 0,
            text,
            source_file_name: row.get(8)?,
            updated_at: row.get::<_, Option<i64>>(9)?.unwrap_or(0),
        }),
        _ => None,
    };
    Ok(TrackLyricsSourceData {
        track_id: row.get(11)?,
        context: TrackLyricsContext {
            path: row.get(0)?,
            format: row.get(1)?,
            file_name: row.get(2)?,
            title: row.get(3)?,
            artist: row.get(4)?,
            album: row.get(5)?,
        },
        user_lyrics,
        sync_offset_ms: row
            .get::<_, Option<i64>>(10)?
            .unwrap_or(0)
            .clamp(-MAX_LYRICS_SYNC_OFFSET_MS, MAX_LYRICS_SYNC_OFFSET_MS),
    })
}

fn db_err(err: rusqlite::Error) -> String {
    format!("library database error: {err}")
}

fn restore_rollback_message(message: String, rollback: Result<(), String>) -> String {
    match rollback {
        Ok(()) => message,
        Err(err) => format!(
            "{message}; rollback failed: {err}. The pre-restore safety backup remains available."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "my-music-player-library-{}-{name}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create test dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn open_library(dir: &TestDir) -> Library {
        Library::open(dir.path().join(DATABASE_FILE_NAME)).expect("open library")
    }

    /// Write a valid 16-bit stereo 8 kHz PCM WAV file.
    fn write_test_wav(path: &Path, frames: usize) {
        assert!(path.file_name().is_some());
        let channels: u16 = 2;
        let sample_rate: u32 = 8000;
        let bits_per_sample: u16 = 16;
        let data_len = frames * channels as usize * (bits_per_sample as usize / 8);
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
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create wav parent");
        }
        fs::write(path, bytes).expect("write wav fixture");
    }

    #[test]
    fn add_folder_validates_and_dedupes_paths() {
        let dir = TestDir::new("add");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let file = dir.path().join("song.wav");
        write_test_wav(&file, 100);
        let library = open_library(&dir);

        assert!(library.add_folder("").is_err());
        assert!(library
            .add_folder(dir.path().join("missing").to_str().unwrap())
            .is_err());
        assert!(library.add_folder(file.to_str().unwrap()).is_err());

        let first = library.add_folder(music.to_str().unwrap()).unwrap();
        let with_dot = format!("{}/.", music.to_str().unwrap());
        let second = library.add_folder(&with_dot).unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(first.path, second.path);
        assert_eq!(library.get_folders().unwrap().len(), 1);
    }

    #[test]
    fn scans_recursively_and_reports_skipped_files() {
        let dir = TestDir::new("scan");
        let music = dir.path().join("music");
        fs::create_dir_all(music.join("nested")).unwrap();
        write_test_wav(&music.join("alpha.wav"), 800);
        write_test_wav(&music.join("nested").join("beta.WAV"), 1600);
        fs::write(music.join("nested").join("broken.flac"), b"not a flac file").unwrap();
        fs::write(music.join("cover.jpg"), b"image").unwrap();
        fs::write(music.join("readme.txt"), b"text").unwrap();

        let library = open_library(&dir);
        let folder = library.add_folder(music.to_str().unwrap()).unwrap();
        assert_eq!(folder.track_count, 0);

        let mut progress_events = Vec::new();
        let report = library
            .scan_with_progress(|progress| progress_events.push(progress.clone()))
            .unwrap();

        assert_eq!(report.folders_scanned, 1);
        assert_eq!(report.files_seen, 5);
        assert_eq!(report.tracks_indexed, 2);
        assert_eq!(report.skipped_count, 3);
        assert_eq!(report.skipped_files.len(), 3);
        assert!(report.skipped_files.iter().any(|issue| {
            issue.path.ends_with("broken.flac") && issue.reason.contains("unsupported audio format")
        }));
        assert!(report.skipped_files.iter().any(|issue| {
            issue.path.ends_with("cover.jpg") && issue.reason.contains("unsupported file type")
        }));
        assert!(report
            .skipped_files
            .iter()
            .any(|issue| issue.path.ends_with("readme.txt")));

        let last = progress_events.last().expect("progress event");
        assert_eq!(last.folders_scanned, 1);
        assert_eq!(last.folders_total, 1);
        assert_eq!(last.tracks_indexed, 2);
        assert_eq!(last.files_seen, 5);

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].file_name, "alpha.wav");
        assert_eq!(tracks[0].format, "wav");
        assert_eq!(tracks[0].duration_ms, Some(100));
        assert_eq!(tracks[0].size_bytes, 44 + 800 * 4);
        assert_eq!(tracks[1].file_name, "beta.WAV");
        assert_eq!(tracks[1].format, "wav");
        assert_eq!(tracks[1].duration_ms, Some(200));

        let folders = library.get_folders().unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].track_count, 2);
    }

    #[test]
    fn overlapping_folders_dedupe_and_removing_folder_preserves_shared_tracks() {
        let dir = TestDir::new("overlap");
        let parent = dir.path().join("parent");
        let child = parent.join("child");
        fs::create_dir_all(&child).unwrap();
        write_test_wav(&parent.join("top.wav"), 800);
        write_test_wav(&child.join("inner.wav"), 800);

        let library = open_library(&dir);
        let parent_folder = library.add_folder(parent.to_str().unwrap()).unwrap();
        let child_folder = library.add_folder(child.to_str().unwrap()).unwrap();
        library.scan_with_progress(|_| {}).unwrap();

        // Scanning both folders through overlap indexes each file once.
        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 2);
        let folders = library.get_folders().unwrap();
        assert_eq!(folders.len(), 2);
        let parent_count = folders
            .iter()
            .find(|folder| folder.id == parent_folder.id)
            .unwrap()
            .track_count;
        let child_count = folders
            .iter()
            .find(|folder| folder.id == child_folder.id)
            .unwrap()
            .track_count;
        assert_eq!(parent_count, 2);
        assert_eq!(child_count, 1);

        // Removing the child folder keeps inner.wav because parent still owns it.
        library.remove_folder(child_folder.id).unwrap();
        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 2);
        assert!(tracks.iter().any(|track| track.file_name == "inner.wav"));
        assert_eq!(library.get_folders().unwrap().len(), 1);

        // Removing the last folder orphans and deletes all tracks.
        library.remove_folder(parent_folder.id).unwrap();
        assert!(library.get_folders().unwrap().is_empty());
        assert!(library.get_tracks().unwrap().is_empty());
    }

    #[test]
    fn rescan_updates_library_without_duplicates() {
        let dir = TestDir::new("rescan");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let one = music.join("one.wav");
        let two = music.join("two.wav");
        write_test_wav(&one, 800);

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        let first = library.get_tracks().unwrap();
        assert_eq!(first.len(), 1);
        let first_id = first[0].id;

        // Rescanning unchanged files keeps the same row.
        let report = library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(report.tracks_indexed, 1);
        let again = library.get_tracks().unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].id, first_id);

        // New files are added without duplicating existing ones.
        write_test_wav(&two, 800);
        library.scan_with_progress(|_| {}).unwrap();
        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 2);
        assert!(tracks.iter().any(|track| track.id == first_id));

        // Files removed from disk are pruned on the next scan.
        fs::remove_file(&one).unwrap();
        let report = library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(report.files_seen, 1);
        assert_eq!(report.tracks_indexed, 1);
        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].file_name, "two.wav");
    }

    #[test]
    fn skipped_report_is_capped_but_count_is_exact() {
        let dir = TestDir::new("cap");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        for index in 0..(MAX_REPORTED_SKIPPED + 5) {
            fs::write(music.join(format!("note-{index}.txt")), b"text").unwrap();
        }

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        let report = library.scan_with_progress(|_| {}).unwrap();

        assert_eq!(report.files_seen, (MAX_REPORTED_SKIPPED + 5) as u64);
        assert_eq!(report.skipped_count, (MAX_REPORTED_SKIPPED + 5) as u64);
        assert_eq!(report.skipped_files.len(), MAX_REPORTED_SKIPPED);
        assert_eq!(report.tracks_indexed, 0);
    }

    #[test]
    fn rejects_concurrent_scan_and_handles_empty_library() {
        let dir = TestDir::new("concurrent");
        let library = open_library(&dir);

        let report = library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(report.folders_scanned, 0);
        assert_eq!(report.files_seen, 0);
        assert!(report.skipped_files.is_empty());

        library.scanning.store(true, Ordering::Release);
        let err = library.scan_with_progress(|_| {}).unwrap_err();
        assert!(err.contains("already in progress"));
        library.scanning.store(false, Ordering::Release);
        assert!(library.scan_with_progress(|_| {}).is_ok());
    }

    #[test]
    fn scans_flac_files_when_encoder_is_available() {
        if std::process::Command::new("flac")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = TestDir::new("flac");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let source = dir.path().join("source.wav");
        write_test_wav(&source, 800);
        let flac_path = music.join("encoded.flac");
        let status = std::process::Command::new("flac")
            .arg("-s")
            .arg("-f")
            .arg("-o")
            .arg(&flac_path)
            .arg(&source)
            .status()
            .expect("run flac");
        if !status.success() {
            return;
        }

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        let report = library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(report.tracks_indexed, 1);
        assert_eq!(report.skipped_count, 0);

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].file_name, "encoded.flac");
        assert_eq!(tracks[0].format, "flac");
        assert_eq!(tracks[0].duration_ms, Some(100));
    }

    #[test]
    fn does_not_follow_directory_symlinks() {
        let dir = TestDir::new("symlink");
        let music = dir.path().join("music");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&music).unwrap();
        fs::create_dir_all(&outside).unwrap();
        write_test_wav(&outside.join("outside.wav"), 800);
        write_test_wav(&music.join("inside.wav"), 800);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, music.join("linked-outside")).unwrap();

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        library.scan_with_progress(|_| {}).unwrap();

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].file_name, "inside.wav");
    }

    fn riff_chunk(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len() + (payload.len() & 1));
        out.extend_from_slice(tag);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    fn info_list_chunk(entries: &[(&[u8; 4], &str)]) -> Vec<u8> {
        let mut payload = b"INFO".to_vec();
        for (tag, value) in entries {
            let mut data = value.as_bytes().to_vec();
            data.push(0);
            payload.extend_from_slice(&riff_chunk(tag, &data));
        }
        riff_chunk(b"LIST", &payload)
    }

    fn write_wav_with_chunks(path: &Path, frames: usize, extra_chunks: &[Vec<u8>]) {
        let channels: u16 = 2;
        let sample_rate: u32 = 8000;
        let bits_per_sample: u16 = 16;
        let data_len = frames * channels as usize * (bits_per_sample as usize / 8);

        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");

        let mut fmt_payload = Vec::new();
        fmt_payload.extend_from_slice(&1u16.to_le_bytes());
        fmt_payload.extend_from_slice(&channels.to_le_bytes());
        fmt_payload.extend_from_slice(&sample_rate.to_le_bytes());
        fmt_payload.extend_from_slice(&(sample_rate * channels as u32 * 2).to_le_bytes());
        fmt_payload.extend_from_slice(&(channels * 2).to_le_bytes());
        fmt_payload.extend_from_slice(&bits_per_sample.to_le_bytes());
        bytes.extend_from_slice(&riff_chunk(b"fmt ", &fmt_payload));

        for chunk in extra_chunks {
            bytes.extend_from_slice(chunk);
        }

        let mut data_payload = Vec::with_capacity(data_len);
        for index in 0..frames * channels as usize {
            let sample = ((index % 2000) as i16 - 1000).to_le_bytes();
            data_payload.extend_from_slice(&sample);
        }
        bytes.extend_from_slice(&riff_chunk(b"data", &data_payload));

        let riff_size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create wav parent");
        }
        fs::write(path, bytes).expect("write wav fixture");
    }

    fn synchsafe(number: usize) -> [u8; 4] {
        [
            ((number >> 21) & 0x7f) as u8,
            ((number >> 14) & 0x7f) as u8,
            ((number >> 7) & 0x7f) as u8,
            (number & 0x7f) as u8,
        ]
    }

    fn id3v23_apic_chunk(image: &[u8], mime: &str, picture_type: u8) -> Vec<u8> {
        let mut payload = vec![0u8];
        payload.extend_from_slice(mime.as_bytes());
        payload.push(0);
        payload.push(picture_type);
        payload.push(0);
        payload.extend_from_slice(image);

        let mut frame = b"APIC".to_vec();
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(&[0u8, 0u8]);
        frame.extend_from_slice(&payload);

        let mut tag = b"ID3".to_vec();
        tag.push(3);
        tag.push(0);
        tag.push(0);
        tag.extend_from_slice(&synchsafe(frame.len()));
        tag.extend_from_slice(&frame);
        riff_chunk(b"id3 ", &tag)
    }

    fn tiny_png() -> Vec<u8> {
        vec![
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, b'I', b'D', b'A', b'T', 0x78,
            0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0xc9, 0xfe, 0x92,
            0xef, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
        ]
    }

    fn artwork_entry_count(dir: &TestDir) -> usize {
        fs::read_dir(dir.path().join(ARTWORK_DIR_NAME))
            .map(|entries| entries.flatten().count())
            .unwrap_or(0)
    }

    #[test]
    fn migrates_legacy_database_without_losing_folders_tracks_or_ids() {
        let dir = TestDir::new("migrate");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let file = music.join("legacy.wav");
        write_test_wav(&file, 800);
        let canonical_music = fs::canonicalize(&music).unwrap();
        let canonical_file = fs::canonicalize(&file).unwrap();
        let db_path = dir.path().join(DATABASE_FILE_NAME);

        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE folders (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     path TEXT NOT NULL UNIQUE,
                     added_at INTEGER NOT NULL
                 );
                 CREATE TABLE tracks (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     path TEXT NOT NULL UNIQUE,
                     file_name TEXT NOT NULL,
                     format TEXT NOT NULL,
                     duration_ms INTEGER,
                     size_bytes INTEGER NOT NULL,
                     updated_at INTEGER NOT NULL
                 );
                 CREATE TABLE folder_tracks (
                     folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
                     track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                     PRIMARY KEY (folder_id, track_id)
                 );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO folders (id, path, added_at) VALUES (7, ?1, 1)",
                params![canonical_music.to_str().unwrap()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tracks
                     (id, path, file_name, format, duration_ms, size_bytes, updated_at)
                 VALUES (42, ?1, 'legacy.wav', 'wav', 100, 999, 1)",
                params![canonical_file.to_str().unwrap()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO folder_tracks (folder_id, track_id) VALUES (7, 42)",
                [],
            )
            .unwrap();
        }

        let library = Library::open(db_path.clone()).expect("migrate legacy database");
        {
            let conn = Connection::open(&db_path).unwrap();
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version, SCHEMA_VERSION);
        }

        let folders = library.get_folders().unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].id, 7);
        assert_eq!(folders[0].track_count, 1);

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, 42);
        assert_eq!(tracks[0].file_name, "legacy.wav");
        assert_eq!(tracks[0].title, None);
        assert_eq!(tracks[0].metadata_status, None);
        assert_eq!(tracks[0].artwork_path, None);

        // Reopening must be idempotent.
        let reopened = Library::open(db_path).expect("reopen migrated database");
        assert_eq!(reopened.get_tracks().unwrap()[0].id, 42);

        // First scan after migration extracts technical info while keeping the ID.
        let report = reopened.scan_with_progress(|_| {}).unwrap();
        assert_eq!(report.tracks_indexed, 1);
        let tracks = reopened.get_tracks().unwrap();
        assert_eq!(tracks[0].id, 42);
        assert_eq!(tracks[0].metadata_status.as_deref(), Some("empty"));
        assert_eq!(tracks[0].sample_rate, Some(8000));
        assert_eq!(tracks[0].channels, Some(2));
        assert_eq!(tracks[0].bit_depth, Some(16));
        assert_eq!(tracks[0].codec.as_deref(), Some("PCM"));
    }

    #[test]
    fn extracts_wav_info_metadata_and_technical_properties() {
        let dir = TestDir::new("wav-meta");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let file = music.join("song.wav");
        let list = info_list_chunk(&[
            (b"inam", "টেস্ট গান"),
            (b"inam", "Second Title"),
            (b"iart", "শিল্পী"),
            (b"iprd", "অ্যালবাম"),
            (b"ignr", "Rock"),
            (b"icrd", "2024-05-01"),
            (b"itrk", "3"),
            (b"imus", "Test Composer"),
            (b"icmt", "A test comment"),
        ]);
        write_wav_with_chunks(&file, 1600, &[list]);

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        let report = library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(report.tracks_indexed, 1);
        assert_eq!(report.skipped_count, 0);

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 1);
        let track = &tracks[0];
        assert_eq!(track.title.as_deref(), Some("টেস্ট গান"));
        assert_eq!(track.artist.as_deref(), Some("শিল্পী"));
        assert_eq!(track.album.as_deref(), Some("অ্যালবাম"));
        assert_eq!(track.album_artist, None);
        assert_eq!(track.genre.as_deref(), Some("Rock"));
        assert_eq!(track.track_number, Some(3));
        assert_eq!(track.disc_number, None);
        assert_eq!(track.date.as_deref(), Some("2024-05-01"));
        assert_eq!(track.year, Some(2024));
        assert_eq!(track.composer.as_deref(), Some("Test Composer"));
        assert_eq!(track.comment.as_deref(), Some("A test comment"));
        assert_eq!(track.format, "wav");
        assert_eq!(track.codec.as_deref(), Some("PCM"));
        assert_eq!(track.sample_rate, Some(8000));
        assert_eq!(track.channels, Some(2));
        assert_eq!(track.bit_depth, Some(16));
        assert_eq!(track.duration_ms, Some(200));
        assert_eq!(track.metadata_status.as_deref(), Some("ok"));
        assert_eq!(track.artwork_path, None);
        assert!(track.size_bytes > 0);
    }

    #[test]
    fn extracts_wav_id3_artwork_dedupes_and_survives_restart() {
        let dir = TestDir::new("wav-art");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let png = tiny_png();
        for (name, title) in [("one.wav", "One"), ("two.wav", "Two")] {
            let list = info_list_chunk(&[(b"inam", title)]);
            let apic = id3v23_apic_chunk(&png, "image/png", 3);
            write_wav_with_chunks(&music.join(name), 800, &[list, apic]);
        }

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        library.scan_with_progress(|_| {}).unwrap();

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 2);
        let first = tracks
            .iter()
            .find(|track| track.file_name == "one.wav")
            .unwrap();
        let second = tracks
            .iter()
            .find(|track| track.file_name == "two.wav")
            .unwrap();
        assert_eq!(first.title.as_deref(), Some("One"));
        assert_eq!(second.title.as_deref(), Some("Two"));
        let art_one = first.artwork_path.clone().expect("artwork path");
        let art_two = second.artwork_path.clone().expect("artwork path");
        assert_eq!(art_one, art_two);
        assert!(art_one.starts_with(dir.path().join(ARTWORK_DIR_NAME).to_str().unwrap()));
        assert_eq!(fs::read(&art_one).unwrap(), png);
        assert_eq!(artwork_entry_count(&dir), 1);

        // Artwork references remain valid after reopening the library.
        let reopened = open_library(&dir);
        let tracks = reopened.get_tracks().unwrap();
        assert!(tracks
            .iter()
            .all(|track| track.artwork_path.as_deref() == Some(art_one.as_str())));
        assert!(Path::new(&art_one).is_file());

        // Rescanning creates neither duplicate tracks nor duplicate artwork.
        let ids: HashSet<i64> = tracks.iter().map(|track| track.id).collect();
        reopened.scan_with_progress(|_| {}).unwrap();
        let tracks = reopened.get_tracks().unwrap();
        assert_eq!(tracks.len(), 2);
        assert_eq!(
            tracks.iter().map(|track| track.id).collect::<HashSet<_>>(),
            ids
        );
        assert_eq!(artwork_entry_count(&dir), 1);
    }

    #[test]
    fn rescan_reuses_unchanged_metadata_and_updates_changed_files() {
        let dir = TestDir::new("cache");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let file = music.join("cached.wav");
        write_wav_with_chunks(&file, 800, &[info_list_chunk(&[(b"inam", "Original")])]);

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        let first = library.get_tracks().unwrap().remove(0);
        let original_id = first.id;
        assert_eq!(first.title.as_deref(), Some("Original"));
        let original_modified = fs::metadata(&file).unwrap().modified().unwrap();

        // Same size and mtime but different content: cache hit avoids re-extraction.
        write_wav_with_chunks(&file, 800, &[info_list_chunk(&[(b"inam", "Changed!")])]);
        fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(original_modified)
            .unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        let cached = library.get_tracks().unwrap().remove(0);
        assert_eq!(cached.id, original_id);
        assert_eq!(cached.title.as_deref(), Some("Original"));

        // A changed file (different size) is re-extracted while keeping its ID.
        write_wav_with_chunks(&file, 1600, &[info_list_chunk(&[(b"inam", "Updated")])]);
        library.scan_with_progress(|_| {}).unwrap();
        let updated = library.get_tracks().unwrap().remove(0);
        assert_eq!(updated.id, original_id);
        assert_eq!(updated.title.as_deref(), Some("Updated"));
        assert_eq!(updated.duration_ms, Some(200));
    }

    #[test]
    fn retains_artwork_for_offline_tracks_and_cleans_only_unreferenced_files() {
        let dir = TestDir::new("art-cleanup");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let png = tiny_png();
        let mut other_png = png.clone();
        other_png.push(0);

        let file_a = music.join("a.wav");
        let file_b = music.join("b.wav");
        let file_c = music.join("c.wav");
        write_wav_with_chunks(&file_a, 800, &[id3v23_apic_chunk(&png, "image/png", 3)]);
        write_wav_with_chunks(&file_b, 800, &[id3v23_apic_chunk(&png, "image/png", 3)]);
        write_wav_with_chunks(
            &file_c,
            800,
            &[id3v23_apic_chunk(&other_png, "image/png", 3)],
        );

        let library = open_library(&dir);
        let folder = library.add_folder(music.to_str().unwrap()).unwrap();
        library.scan_with_progress(|_| {}).unwrap();

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 3);
        let art_a = tracks
            .iter()
            .find(|track| track.file_name == "a.wav")
            .unwrap()
            .artwork_path
            .clone()
            .expect("a artwork");
        let art_b = tracks
            .iter()
            .find(|track| track.file_name == "b.wav")
            .unwrap()
            .artwork_path
            .clone()
            .expect("b artwork");
        let art_c = tracks
            .iter()
            .find(|track| track.file_name == "c.wav")
            .unwrap()
            .artwork_path
            .clone()
            .expect("c artwork");
        assert_eq!(art_a, art_b);
        assert_ne!(art_a, art_c);
        assert_eq!(artwork_entry_count(&dir), 2);

        // Removing one of two tracks sharing artwork keeps the shared file and
        // preserves the disappeared track as an offline record.
        fs::remove_file(&file_a).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(library.get_tracks().unwrap().len(), 2);
        let offline = library.get_offline_tracks().unwrap();
        assert_eq!(offline.len(), 1);
        assert_eq!(offline[0].file_name, "a.wav");
        assert!(offline[0].offline);
        assert_eq!(offline[0].artwork_path.as_deref(), Some(art_a.as_str()));
        assert!(Path::new(&art_a).is_file());
        assert!(Path::new(&art_c).is_file());
        assert_eq!(artwork_entry_count(&dir), 2);

        // Removing the second track sharing that artwork still preserves both
        // offline metadata records and the shared artwork file.
        fs::remove_file(&file_b).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(library.get_tracks().unwrap().len(), 1);
        assert_eq!(library.get_offline_tracks().unwrap().len(), 2);
        assert!(Path::new(&art_a).is_file());
        assert!(Path::new(&art_c).is_file());
        assert_eq!(artwork_entry_count(&dir), 2);

        // Artwork not referenced by any preserved track row is still cleaned.
        let artwork_dir = dir.path().join(ARTWORK_DIR_NAME);
        let unreferenced = artwork_dir.join(format!("{}.png", "0".repeat(32)));
        fs::write(&unreferenced, &png).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        assert!(!unreferenced.exists());
        assert_eq!(artwork_entry_count(&dir), 2);

        // Removing the folder keeps offline track metadata and its artwork for
        // playlist restoration; only active browsing becomes empty.
        library.remove_folder(folder.id).unwrap();
        assert!(library.get_tracks().unwrap().is_empty());
        assert_eq!(library.get_offline_tracks().unwrap().len(), 3);
        assert!(Path::new(&art_a).is_file());
        assert!(Path::new(&art_c).is_file());
        assert_eq!(artwork_entry_count(&dir), 2);
    }

    #[test]
    fn malformed_metadata_and_artwork_do_not_fail_the_scan() {
        let dir = TestDir::new("bad-meta");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        write_wav_with_chunks(
            &music.join("garbage-id3.wav"),
            800,
            &[riff_chunk(b"id3 ", b"ID3\x03\x00\x00\x7f\x7f\x7f\x7f\0\0")],
        );
        write_wav_with_chunks(
            &music.join("bad-picture.wav"),
            800,
            &[id3v23_apic_chunk(b"not an image", "image/png", 3)],
        );
        fs::write(music.join("broken.flac"), b"definitely not flac").unwrap();

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        let report = library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(report.files_seen, 3);
        assert_eq!(report.tracks_indexed, 2);
        assert_eq!(report.skipped_count, 1);

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 2);
        for track in &tracks {
            assert_eq!(track.artwork_path, None);
            assert_eq!(track.title, None);
            assert_eq!(track.artist, None);
        }
        assert_eq!(artwork_entry_count(&dir), 0);
    }

    #[test]
    fn extracts_flac_tags_and_embedded_picture_when_encoder_is_available() {
        if std::process::Command::new("flac")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = TestDir::new("flac-meta");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let source = dir.path().join("source.wav");
        write_test_wav(&source, 800);
        let cover = dir.path().join("cover.png");
        let png = tiny_png();
        fs::write(&cover, &png).unwrap();

        let tags = [
            "--tag=Title=টেস্ট গান",
            "--tag=Artist=Test Artist",
            "--tag=Album=Test Album",
            "--tag=ALBUMARTIST=Album Artist",
            "--tag=Genre=Rock",
            "--tag=TRACKNUMBER=3/12",
            "--tag=DISCNUMBER=2",
            "--tag=DATE=2024-05-01",
            "--tag=COMPOSER=Test Composer",
            "--tag=COMMENT=Test Comment",
        ];
        for name in ["one.flac", "two.flac"] {
            let mut command = std::process::Command::new("flac");
            command.arg("-s").arg("-f");
            for tag in tags {
                command.arg(tag);
            }
            command.arg(format!("--picture={}", cover.display()));
            command.arg("-o").arg(music.join(name)).arg(&source);
            let status = command.status().expect("run flac");
            if !status.success() {
                return;
            }
        }

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        let report = library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(report.tracks_indexed, 2);
        assert_eq!(report.skipped_count, 0);

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 2);
        let track = tracks
            .iter()
            .find(|track| track.file_name == "one.flac")
            .unwrap();
        assert_eq!(track.title.as_deref(), Some("টেস্ট গান"));
        assert_eq!(track.artist.as_deref(), Some("Test Artist"));
        assert_eq!(track.album.as_deref(), Some("Test Album"));
        assert_eq!(track.album_artist.as_deref(), Some("Album Artist"));
        assert_eq!(track.genre.as_deref(), Some("Rock"));
        assert_eq!(track.track_number, Some(3));
        assert_eq!(track.disc_number, Some(2));
        assert_eq!(track.date.as_deref(), Some("2024-05-01"));
        assert_eq!(track.year, Some(2024));
        assert_eq!(track.composer.as_deref(), Some("Test Composer"));
        assert_eq!(track.comment.as_deref(), Some("Test Comment"));
        assert_eq!(track.format, "flac");
        assert_eq!(track.codec.as_deref(), Some("FLAC"));
        assert_eq!(track.sample_rate, Some(8000));
        assert_eq!(track.channels, Some(2));
        assert_eq!(track.bit_depth, Some(16));
        assert_eq!(track.duration_ms, Some(100));
        assert_eq!(track.metadata_status.as_deref(), Some("ok"));

        let artwork = track.artwork_path.clone().expect("embedded picture");
        assert!(artwork.ends_with(".png"));
        assert_eq!(fs::read(&artwork).unwrap(), png);
        assert_eq!(artwork_entry_count(&dir), 1);
        assert!(tracks
            .iter()
            .all(|track| track.artwork_path.as_deref() == Some(artwork.as_str())));
    }

    fn library_with_test_tracks(name: &str, count: usize) -> (TestDir, Library, Vec<i64>) {
        let dir = TestDir::new(name);
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        for index in 0..count {
            write_test_wav(&music.join(format!("track-{index}.wav")), 800);
        }
        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        let mut ids: Vec<i64> = library
            .get_tracks()
            .unwrap()
            .into_iter()
            .map(|track| track.id)
            .collect();
        ids.sort_unstable();
        (dir, library, ids)
    }

    #[test]
    fn playlist_crud_validation_ordering_and_restart_persistence() {
        let (dir, library, ids) = library_with_test_tracks("playlists", 3);
        assert_eq!(ids.len(), 3);

        // Name validation and trimming.
        assert!(library.create_playlist("").is_err());
        assert!(library.create_playlist("   ").is_err());
        assert!(library
            .create_playlist(&"a".repeat(MAX_PLAYLIST_NAME_CHARS + 1))
            .is_err());
        assert!(library.create_playlist("bad\nname").is_err());

        let trip = library.create_playlist("  Road Trip  ").unwrap();
        assert_eq!(trip.name, "Road Trip");
        assert_eq!(trip.track_count, 0);
        assert_eq!(trip.total_duration_ms, None);

        let chill = library.create_playlist("Chill").unwrap();
        let duplicate = library.create_playlist("  road trip  ").unwrap_err();
        assert!(duplicate.contains("already exists"));

        // Rename and duplicate-name handling.
        let renamed = library.rename_playlist(chill.id, "Focus").unwrap();
        assert_eq!(renamed.name, "Focus");
        assert_eq!(renamed.id, chill.id);
        assert!(library.rename_playlist(chill.id, "ROAD TRIP").is_err());
        assert!(library.rename_playlist(99_999, "Nope").is_err());

        // Add tracks in a deliberate order; duplicates are rejected.
        let first = library.add_track_to_playlist(trip.id, ids[2]).unwrap();
        assert_eq!(first.track_count, 1);
        assert_eq!(first.total_duration_ms, Some(100));
        let second = library.add_track_to_playlist(trip.id, ids[0]).unwrap();
        assert_eq!(second.track_count, 2);
        assert_eq!(second.total_duration_ms, Some(200));
        let third = library.add_track_to_playlist(trip.id, ids[1]).unwrap();
        assert_eq!(third.track_count, 3);
        assert_eq!(third.total_duration_ms, Some(300));
        assert!(library
            .add_track_to_playlist(trip.id, ids[0])
            .unwrap_err()
            .contains("already in this playlist"));
        assert!(library
            .add_track_to_playlist(trip.id, 999_999)
            .unwrap_err()
            .contains("not in the library"));
        assert!(library.add_track_to_playlist(999_999, ids[0]).is_err());

        assert_eq!(
            library.get_playlist_track_ids(trip.id).unwrap(),
            vec![ids[2], ids[0], ids[1]]
        );

        // Removing a track preserves the relative order of the rest.
        let after_remove = library.remove_track_from_playlist(trip.id, ids[0]).unwrap();
        assert_eq!(after_remove.track_count, 2);
        assert_eq!(after_remove.total_duration_ms, Some(200));
        assert_eq!(
            library.get_playlist_track_ids(trip.id).unwrap(),
            vec![ids[2], ids[1]]
        );
        // Removing a track that is not present is a safe no-op.
        let unchanged = library.remove_track_from_playlist(trip.id, ids[0]).unwrap();
        assert_eq!(unchanged.track_count, 2);

        // Summaries are sorted by name.
        let playlists = library.get_playlists().unwrap();
        let names: Vec<&str> = playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["Focus", "Road Trip"]);

        // Restart persistence.
        let db_path = dir.path().join(DATABASE_FILE_NAME);
        let reopened = Library::open(db_path).unwrap();
        let persisted = reopened.get_playlists().unwrap();
        assert_eq!(persisted.len(), 2);
        assert_eq!(
            reopened.get_playlist_track_ids(trip.id).unwrap(),
            vec![ids[2], ids[1]]
        );

        // Deleting a playlist removes only playlist data, never library tracks.
        reopened.delete_playlist(trip.id).unwrap();
        assert!(reopened.get_playlist_track_ids(trip.id).is_err());
        assert_eq!(reopened.get_playlists().unwrap().len(), 1);
        assert_eq!(reopened.get_tracks().unwrap().len(), 3);
        // Deleting again is idempotent.
        reopened.delete_playlist(trip.id).unwrap();
    }

    #[test]
    fn removing_files_and_folders_preserves_playlist_queue_and_lyrics_as_offline() {
        let dir = TestDir::new("track-cascade");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let file_a = music.join("a.wav");
        let file_b = music.join("b.wav");
        write_test_wav(&file_a, 800);
        write_test_wav(&file_b, 800);

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        let tracks = library.get_tracks().unwrap();
        let id_a = tracks
            .iter()
            .find(|track| track.file_name == "a.wav")
            .unwrap()
            .id;
        let id_b = tracks
            .iter()
            .find(|track| track.file_name == "b.wav")
            .unwrap()
            .id;

        let playlist = library.create_playlist("Mixed").unwrap();
        library.add_track_to_playlist(playlist.id, id_a).unwrap();
        library.add_track_to_playlist(playlist.id, id_b).unwrap();
        library
            .save_user_lyrics(id_a, "[00:01.00]Offline lyric", true, Some("a.lrc"))
            .unwrap();
        library.save_lyrics_sync_offset(id_a, -180).unwrap();

        let saved_queue = QueueState {
            entries: vec![
                QueueEntry {
                    entry_id: "qa".to_string(),
                    track_id: id_a,
                },
                QueueEntry {
                    entry_id: "qb".to_string(),
                    track_id: id_b,
                },
                QueueEntry {
                    entry_id: "qa2".to_string(),
                    track_id: id_a,
                },
            ],
            current_entry_id: Some("qa2".to_string()),
            shuffle: true,
            repeat_mode: "all".to_string(),
            play_order: vec!["qa2".to_string(), "qb".to_string(), "qa".to_string()],
            revision: 0,
        };
        library.save_queue_state(&saved_queue).unwrap();

        // Removing one file and rescanning keeps its track row, playlist order,
        // queue entries, user lyrics, and offset as an offline record.
        fs::remove_file(&file_a).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(
            library.get_playlist_track_ids(playlist.id).unwrap(),
            vec![id_a, id_b]
        );
        let summaries = library.get_playlists().unwrap();
        assert_eq!(summaries[0].track_count, 2);
        let offline = library.get_offline_tracks().unwrap();
        assert_eq!(offline.len(), 1);
        assert_eq!(offline[0].id, id_a);
        assert_eq!(offline[0].file_name, "a.wav");
        assert!(offline[0].offline);
        assert_eq!(library.get_queue_state().unwrap(), saved_queue);
        assert_eq!(
            library.get_user_lyrics(id_a).unwrap().unwrap().text,
            "[00:01.00]Offline lyric"
        );
        assert_eq!(library.get_lyrics_sync_offset(id_a).unwrap(), -180);
        // Coverage scans active library rows only while direct track data
        // remains available for offline playlist tracks.
        assert_eq!(library.get_all_track_lyrics_source_data().unwrap().len(), 1);
        assert!(library
            .get_track_lyrics_source_data(id_a)
            .unwrap()
            .is_some());

        // Removing the remaining folder keeps every playlist/queue/lyric row.
        let folder_id = library.get_folders().unwrap()[0].id;
        library.remove_folder(folder_id).unwrap();
        assert!(library.get_tracks().unwrap().is_empty());
        assert_eq!(library.get_offline_tracks().unwrap().len(), 2);
        assert_eq!(
            library.get_playlist_track_ids(playlist.id).unwrap(),
            vec![id_a, id_b]
        );
        assert_eq!(library.get_playlists().unwrap()[0].track_count, 2);
        assert_eq!(library.get_queue_state().unwrap(), saved_queue);
        assert!(library.get_user_lyrics(id_a).unwrap().is_some());
        assert_eq!(library.get_lyrics_sync_offset(id_a).unwrap(), -180);
        assert!(file_b.is_file());
    }

    #[test]
    fn queue_state_round_trip_duplicates_normalization_and_restart() {
        let (dir, library, ids) = library_with_test_tracks("queue-state", 2);

        let state = QueueState {
            entries: vec![
                QueueEntry {
                    entry_id: "e1".to_string(),
                    track_id: ids[0],
                },
                QueueEntry {
                    entry_id: "e2".to_string(),
                    track_id: ids[1],
                },
                QueueEntry {
                    entry_id: "e3".to_string(),
                    track_id: ids[0],
                },
            ],
            current_entry_id: Some("e3".to_string()),
            shuffle: true,
            repeat_mode: "one".to_string(),
            play_order: vec!["e3".to_string(), "e1".to_string(), "e2".to_string()],
            revision: 0,
        };
        library.save_queue_state(&state).unwrap();

        let db_path = dir.path().join(DATABASE_FILE_NAME);
        let reopened = Library::open(db_path).unwrap();
        let loaded = reopened.get_queue_state().unwrap();
        assert_eq!(loaded, state);
        // Duplicate track references remain distinct queue entries.
        assert_eq!(loaded.entries[0].track_id, loaded.entries[2].track_id);
        assert_ne!(loaded.entries[0].entry_id, loaded.entries[2].entry_id);

        // Invalid entries, duplicate ids, stale tracks, and unknown repeat modes
        // are normalized/dropped safely.
        reopened
            .save_queue_state(&QueueState {
                entries: vec![
                    QueueEntry {
                        entry_id: " ".to_string(),
                        track_id: ids[0],
                    },
                    QueueEntry {
                        entry_id: "ok".to_string(),
                        track_id: ids[0],
                    },
                    QueueEntry {
                        entry_id: "ok".to_string(),
                        track_id: ids[1],
                    },
                    QueueEntry {
                        entry_id: "ghost".to_string(),
                        track_id: 888_888,
                    },
                ],
                current_entry_id: Some("missing".to_string()),
                shuffle: false,
                repeat_mode: "weird".to_string(),
                play_order: vec!["ok".to_string(), "ghost".to_string(), "ok".to_string()],
                revision: 0,
            })
            .unwrap();
        let normalized = reopened.get_queue_state().unwrap();
        assert_eq!(normalized.entries.len(), 1);
        assert_eq!(normalized.entries[0].entry_id, "ok");
        assert_eq!(normalized.entries[0].track_id, ids[0]);
        assert_eq!(normalized.current_entry_id, None);
        assert_eq!(normalized.repeat_mode, "off");
        assert!(!normalized.shuffle);
        assert_eq!(normalized.play_order, vec!["ok".to_string()]);

        // Empty queue round-trips cleanly.
        reopened.save_queue_state(&QueueState::default()).unwrap();
        let empty = reopened.get_queue_state().unwrap();
        assert!(empty.entries.is_empty());
        assert_eq!(empty.current_entry_id, None);
        assert_eq!(empty.repeat_mode, "off");
    }

    #[test]
    fn queue_save_revision_rejects_stale_writes_and_preserves_data() {
        let (_dir, library, ids) = library_with_test_tracks("queue-revision", 2);
        let newer = QueueState {
            entries: vec![QueueEntry {
                entry_id: "new".to_string(),
                track_id: ids[0],
            }],
            current_entry_id: Some("new".to_string()),
            shuffle: true,
            repeat_mode: "all".to_string(),
            play_order: vec!["new".to_string()],
            revision: 5,
        };
        library.save_queue_state(&newer).unwrap();

        let stale = QueueState {
            entries: vec![QueueEntry {
                entry_id: "old".to_string(),
                track_id: ids[1],
            }],
            current_entry_id: Some("old".to_string()),
            shuffle: false,
            repeat_mode: "off".to_string(),
            play_order: Vec::new(),
            revision: 4,
        };
        let err = library.save_queue_state(&stale).unwrap_err();
        assert!(err.contains("stale queue revision"), "{err}");
        let loaded = library.get_queue_state().unwrap();
        assert_eq!(loaded, newer);
        assert_eq!(loaded.revision, 5);

        // Duplicate revision is an idempotent no-op, not a destructive write.
        library.save_queue_state(&newer).unwrap();
        assert_eq!(library.get_queue_state().unwrap(), newer);

        let mut next = stale.clone();
        next.revision = 6;
        library.save_queue_state(&next).unwrap();
        let loaded = library.get_queue_state().unwrap();
        assert_eq!(loaded.entries[0].entry_id, "old");
        assert_eq!(loaded.revision, 6);
    }

    #[test]
    fn persists_volume_validates_and_clamps_saved_values() {
        let dir = TestDir::new("volume");
        let library = open_library(&dir);
        assert_eq!(library.get_saved_volume().unwrap(), None);
        library.save_volume(37).unwrap();
        assert_eq!(library.get_saved_volume().unwrap(), Some(37));

        let reopened = open_library(&dir);
        assert_eq!(reopened.get_saved_volume().unwrap(), Some(37));

        {
            let conn = Connection::open(dir.path().join(DATABASE_FILE_NAME)).unwrap();
            set_setting(&conn, "player_volume", "250").unwrap();
        }
        assert_eq!(library.get_saved_volume().unwrap(), Some(100));
        {
            let conn = Connection::open(dir.path().join(DATABASE_FILE_NAME)).unwrap();
            set_setting(&conn, "player_volume", "-4").unwrap();
        }
        assert_eq!(library.get_saved_volume().unwrap(), Some(0));
        {
            let conn = Connection::open(dir.path().join(DATABASE_FILE_NAME)).unwrap();
            set_setting(&conn, "player_volume", "loud").unwrap();
        }
        assert_eq!(library.get_saved_volume().unwrap(), None);
        library.save_volume(200).unwrap();
        assert_eq!(library.get_saved_volume().unwrap(), Some(100));
    }

    #[test]
    fn persists_playback_session_with_revision_safety() {
        let dir = TestDir::new("session");
        let library = open_library(&dir);
        assert_eq!(
            library.get_playback_session().unwrap(),
            PlaybackSession::default()
        );

        let first = PlaybackSession {
            track_id: Some(12),
            entry_id: Some("entry-a".to_string()),
            position_ms: 45_000,
            revision: 3,
        };
        library.save_playback_session(&first).unwrap();
        let reopened = open_library(&dir);
        assert_eq!(reopened.get_playback_session().unwrap(), first);

        let stale = PlaybackSession {
            track_id: Some(99),
            entry_id: Some("entry-old".to_string()),
            position_ms: 1,
            revision: 2,
        };
        let err = reopened.save_playback_session(&stale).unwrap_err();
        assert!(err.contains("stale playback session revision"), "{err}");
        assert_eq!(reopened.get_playback_session().unwrap(), first);

        let next = PlaybackSession {
            track_id: Some(12),
            entry_id: Some("entry-a".to_string()),
            position_ms: 60_000,
            revision: 4,
        };
        reopened.save_playback_session(&next).unwrap();
        assert_eq!(reopened.get_playback_session().unwrap(), next);
    }

    #[test]
    fn exit_checkpoint_saves_current_track_and_position_without_touching_revision() {
        let (_dir, library, ids) = library_with_test_tracks("exit-session", 2);
        library
            .save_queue_state(&QueueState {
                entries: vec![
                    QueueEntry {
                        entry_id: "e1".to_string(),
                        track_id: ids[0],
                    },
                    QueueEntry {
                        entry_id: "e2".to_string(),
                        track_id: ids[1],
                    },
                ],
                current_entry_id: Some("e2".to_string()),
                shuffle: false,
                repeat_mode: "off".to_string(),
                play_order: Vec::new(),
                revision: 4,
            })
            .unwrap();
        let tracks = library.get_tracks().unwrap();
        let track_one = tracks
            .iter()
            .find(|track| track.id == ids[0])
            .expect("track one");
        let track_two = tracks
            .iter()
            .find(|track| track.id == ids[1])
            .expect("track two");

        // Exit while a non-current queued track (or detached current) plays.
        library
            .save_exit_playback_session(Some(&track_one.path), 54_321)
            .unwrap();
        let session = library.get_playback_session().unwrap();
        assert_eq!(session.track_id, Some(ids[0]));
        assert_eq!(session.entry_id.as_deref(), Some("e1"));
        assert_eq!(session.position_ms, 54_321);
        assert_eq!(session.revision, 0);

        // Current entry is preferred when it matches the playing track.
        library
            .save_exit_playback_session(Some(&track_two.path), 9_000)
            .unwrap();
        let session = library.get_playback_session().unwrap();
        assert_eq!(session.track_id, Some(ids[1]));
        assert_eq!(session.entry_id.as_deref(), Some("e2"));
        assert_eq!(session.position_ms, 9_000);

        // Unknown/no engine path is a safe no-op.
        library.save_exit_playback_session(None, 100).unwrap();
        library
            .save_exit_playback_session(Some("/not/in/library.wav"), 100)
            .unwrap();
        assert_eq!(library.get_playback_session().unwrap().position_ms, 9_000);

        // A newer frontend revision is preserved for subsequent checkpoints.
        let checkpoint = PlaybackSession {
            track_id: Some(ids[0]),
            entry_id: Some("e1".to_string()),
            position_ms: 20_000,
            revision: 5,
        };
        library.save_playback_session(&checkpoint).unwrap();
        library
            .save_exit_playback_session(Some(&track_one.path), 25_000)
            .unwrap();
        let session = library.get_playback_session().unwrap();
        assert_eq!(session.position_ms, 25_000);
        assert_eq!(session.revision, 5);
    }

    #[test]
    fn resolves_track_audio_location_and_availability() {
        let (dir, library, ids) = library_with_test_tracks("availability", 1);
        let tracks = library.get_tracks().unwrap();
        let (path, format) = library
            .get_track_audio_location(ids[0])
            .unwrap()
            .expect("track location");
        assert_eq!(path, tracks[0].path);
        assert_eq!(format, "wav");
        assert!(library.check_track_available(ids[0]).unwrap());
        assert!(library.get_track_audio_location(999_999).unwrap().is_none());
        assert!(!library.check_track_available(999_999).unwrap());

        fs::remove_file(&path).unwrap();
        assert!(!library.check_track_available(ids[0]).unwrap());
        let _ = dir;
    }

    #[test]
    fn queue_save_preserves_large_queue_order_and_entries() {
        let (_dir, library, ids) = library_with_test_tracks("queue-large", 2);
        let mut entries = Vec::with_capacity(1200);
        for index in 0..1200 {
            entries.push(QueueEntry {
                entry_id: format!("entry-{index:04}"),
                track_id: ids[index % ids.len()],
            });
        }
        let play_order = entries
            .iter()
            .rev()
            .map(|entry| entry.entry_id.clone())
            .collect::<Vec<_>>();
        let state = QueueState {
            entries,
            current_entry_id: Some("entry-0600".to_string()),
            shuffle: true,
            repeat_mode: "all".to_string(),
            play_order,
            revision: 1,
        };
        library.save_queue_state(&state).unwrap();
        let loaded = library.get_queue_state().unwrap();
        assert_eq!(loaded, state);
        assert_eq!(loaded.entries.len(), 1200);
        assert_eq!(loaded.play_order.len(), 1200);

        // Saving an unchanged queue with a newer revision succeeds without
        // reordering or dropping duplicate track references.
        let mut unchanged = state.clone();
        unchanged.revision = 2;
        library.save_queue_state(&unchanged).unwrap();
        let loaded = library.get_queue_state().unwrap();
        assert_eq!(loaded.entries, state.entries);
        assert_eq!(loaded.play_order, state.play_order);
        assert_eq!(loaded.revision, 2);

        // Reordering updates positions while preserving every entry.
        let mut reordered = unchanged;
        reordered.entries.swap(0, 1199);
        reordered.revision = 3;
        library.save_queue_state(&reordered).unwrap();
        let loaded = library.get_queue_state().unwrap();
        assert_eq!(loaded.entries[0].entry_id, "entry-1199");
        assert_eq!(loaded.entries[1199].entry_id, "entry-0000");
        assert_eq!(loaded.entries.len(), 1200);
    }

    #[test]
    fn migrates_v2_database_to_v3_without_losing_library_data() {
        let (dir, library, ids) = library_with_test_tracks("migrate-v3", 1);

        // Simulate a version-2 database that predates playlists/queue tables.
        {
            let db_path = dir.path().join(DATABASE_FILE_NAME);
            let conn = Connection::open(db_path).unwrap();
            conn.execute_batch(
                "DROP TABLE playlist_tracks;
                 DROP TABLE playlists;
                 DROP TABLE queue_entries;
                 DROP TABLE player_settings;
                 PRAGMA user_version = 2;",
            )
            .unwrap();
        }

        let db_path = dir.path().join(DATABASE_FILE_NAME);
        let migrated = Library::open(db_path).unwrap();
        {
            let conn = Connection::open(dir.path().join(DATABASE_FILE_NAME)).unwrap();
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version, SCHEMA_VERSION);
        }
        assert_eq!(migrated.get_tracks().unwrap()[0].id, ids[0]);
        assert_eq!(migrated.get_folders().unwrap().len(), 1);

        let playlist = migrated.create_playlist("After Migration").unwrap();
        migrated.add_track_to_playlist(playlist.id, ids[0]).unwrap();
        assert_eq!(
            migrated.get_playlist_track_ids(playlist.id).unwrap(),
            vec![ids[0]]
        );

        // Drop the old handle so only the migrated database remains in scope.
        drop(library);
    }

    #[test]
    fn user_lyrics_crud_offsets_persist_across_offline_and_rescan() {
        let (dir, library, ids) = library_with_test_tracks("user-lyrics", 2);
        assert_eq!(ids.len(), 2);

        library
            .save_user_lyrics(
                ids[0],
                "[00:01.00]One\n[00:02.00]Two",
                true,
                Some("/home/user/lyrics/Song.lrc"),
            )
            .unwrap();
        let saved = library.get_user_lyrics(ids[0]).unwrap().unwrap();
        assert!(saved.synchronized);
        assert_eq!(saved.text, "[00:01.00]One\n[00:02.00]Two");
        assert_eq!(saved.source_file_name.as_deref(), Some("Song.lrc"));
        assert!(saved.updated_at > 0);

        library.save_lyrics_sync_offset(ids[0], -750).unwrap();
        assert_eq!(library.get_lyrics_sync_offset(ids[0]).unwrap(), -750);

        let db_path = dir.path().join(DATABASE_FILE_NAME);
        drop(library);
        let reopened = Library::open(db_path).unwrap();
        let persisted = reopened.get_user_lyrics(ids[0]).unwrap().unwrap();
        assert_eq!(persisted, saved);
        assert_eq!(reopened.get_lyrics_sync_offset(ids[0]).unwrap(), -750);

        // Replacing imported lyrics keeps one consistent association per track.
        reopened
            .save_user_lyrics(ids[0], "Plain user line", false, Some("New.txt"))
            .unwrap();
        let replaced = reopened.get_user_lyrics(ids[0]).unwrap().unwrap();
        assert!(!replaced.synchronized);
        assert_eq!(replaced.text, "Plain user line");
        assert_eq!(replaced.source_file_name.as_deref(), Some("New.txt"));

        assert!(reopened.save_user_lyrics(ids[0], "", false, None).is_err());
        assert!(reopened
            .save_user_lyrics(ids[0], "\0bad", false, None)
            .is_err());

        // Offsets clamp to the supported range; zero clears the row.
        reopened.save_lyrics_sync_offset(ids[0], 9_999_999).unwrap();
        assert_eq!(reopened.get_lyrics_sync_offset(ids[0]).unwrap(), 600_000);
        reopened
            .save_lyrics_sync_offset(ids[0], -9_999_999)
            .unwrap();
        assert_eq!(reopened.get_lyrics_sync_offset(ids[0]).unwrap(), -600_000);
        reopened.save_lyrics_sync_offset(ids[0], 0).unwrap();
        assert_eq!(reopened.get_lyrics_sync_offset(ids[0]).unwrap(), 0);
        reopened.save_lyrics_sync_offset(ids[0], 321).unwrap();

        // A second track keeps independent data.
        reopened
            .save_user_lyrics(ids[1], "Other track", false, None)
            .unwrap();
        reopened.save_lyrics_sync_offset(ids[1], 120).unwrap();

        // Removing the first music file keeps its track row offline and
        // preserves user lyrics and timing adjustment.
        let tracks = reopened.get_tracks().unwrap();
        let first_path = tracks
            .iter()
            .find(|track| track.id == ids[0])
            .unwrap()
            .path
            .clone();
        fs::remove_file(&first_path).unwrap();
        reopened.scan_with_progress(|_| {}).unwrap();
        assert_eq!(reopened.get_tracks().unwrap().len(), 1);
        let offline = reopened.get_offline_tracks().unwrap();
        assert_eq!(offline.len(), 1);
        assert_eq!(offline[0].id, ids[0]);
        assert!(offline[0].offline);
        assert_eq!(
            reopened.get_user_lyrics(ids[0]).unwrap().unwrap().text,
            "Plain user line"
        );
        assert_eq!(reopened.get_lyrics_sync_offset(ids[0]).unwrap(), 321);
        assert!(reopened.get_user_lyrics(ids[1]).unwrap().is_some());
        assert_eq!(reopened.get_lyrics_sync_offset(ids[1]).unwrap(), 120);

        // Restoring the file at the same path restores the same stable track
        // ID with its user lyrics, offset, metadata, and active availability.
        write_test_wav(Path::new(&first_path), 800);
        reopened.scan_with_progress(|_| {}).unwrap();
        let active = reopened.get_tracks().unwrap();
        assert_eq!(active.len(), 2);
        let restored = active.iter().find(|track| track.id == ids[0]).unwrap();
        assert_eq!(restored.path, first_path);
        assert!(!restored.offline);
        assert!(reopened
            .get_offline_tracks()
            .unwrap()
            .iter()
            .all(|track| track.id != ids[0]));
        assert_eq!(
            reopened.get_user_lyrics(ids[0]).unwrap().unwrap().text,
            "Plain user line"
        );
        assert_eq!(reopened.get_lyrics_sync_offset(ids[0]).unwrap(), 321);
        assert_eq!(
            reopened.get_all_track_lyrics_source_data().unwrap().len(),
            2
        );

        reopened.delete_user_lyrics(ids[1]).unwrap();
        assert!(reopened.get_user_lyrics(ids[1]).unwrap().is_none());
        reopened.delete_user_lyrics(ids[1]).unwrap();
    }

    #[test]
    fn app_settings_validate_persist_and_decode_boolean_false() {
        let (dir, library, _ids) = library_with_test_tracks("app-settings", 1);
        let defaults = library.get_app_settings().unwrap();
        assert!(defaults.lyrics_auto_scroll);
        assert!(defaults.lyrics_show_source);
        assert_eq!(defaults.output_device_id, None);
        assert_eq!(defaults.lyrics_sync_step_ms, 100);
        assert_eq!(defaults.lyrics_font_size, "normal");
        assert_eq!(defaults.track_density, "comfortable");
        assert_eq!(defaults.ui_scale, DEFAULT_UI_SCALE_PERCENT);

        // Boolean false must read back false for both stored spellings.
        library
            .save_app_setting("lyrics_auto_scroll", "false")
            .unwrap();
        assert!(!library.get_app_settings().unwrap().lyrics_auto_scroll);
        library.save_app_setting("lyrics_auto_scroll", "0").unwrap();
        assert!(!library.get_app_settings().unwrap().lyrics_auto_scroll);
        library.save_app_setting("lyrics_show_source", "1").unwrap();
        assert!(library.get_app_settings().unwrap().lyrics_show_source);
        assert!(library
            .save_app_setting("lyrics_auto_scroll", "banana")
            .is_err());

        assert!(library
            .save_app_setting("lyrics_sync_step_ms", "250")
            .is_ok());
        assert!(library
            .save_app_setting("lyrics_sync_step_ms", "123")
            .is_err());
        assert!(library
            .save_app_setting("lyrics_font_size", "large")
            .is_ok());
        assert!(library
            .save_app_setting("lyrics_font_size", "huge")
            .is_err());
        assert!(library.save_app_setting("track_density", "compact").is_ok());
        assert!(library.save_app_setting("track_density", "tiny").is_err());
        assert!(library.save_app_setting("ui_scale", "120").is_ok());
        assert_eq!(library.get_app_settings().unwrap().ui_scale, 120);
        for invalid_scale in ["80", "130", "101", "banana"] {
            assert!(
                library.save_app_setting("ui_scale", invalid_scale).is_err(),
                "ui_scale should reject {invalid_scale}"
            );
        }
        assert!(library.save_app_setting("unknown_key", "1").is_err());
        assert!(library
            .save_app_setting("output_device_id", " alsa:hw:1,0 ")
            .is_ok());

        {
            let conn = Connection::open(dir.path().join(DATABASE_FILE_NAME)).unwrap();
            set_setting(&conn, "lyrics_show_source", "false").unwrap();
        }
        assert!(!library.get_app_settings().unwrap().lyrics_show_source);

        let db_path = dir.path().join(DATABASE_FILE_NAME);
        drop(library);
        let reopened = Library::open(db_path).unwrap();
        let saved = reopened.get_app_settings().unwrap();
        assert!(!saved.lyrics_auto_scroll);
        assert!(!saved.lyrics_show_source);
        assert_eq!(saved.lyrics_sync_step_ms, 250);
        assert_eq!(saved.lyrics_font_size, "large");
        assert_eq!(saved.track_density, "compact");
        assert_eq!(saved.output_device_id.as_deref(), Some("alsa:hw:1,0"));
        assert_eq!(saved.ui_scale, 120);

        reopened.save_app_setting("output_device_id", "").unwrap();
        assert_eq!(reopened.get_app_settings().unwrap().output_device_id, None);
        reopened.save_app_setting("ui_scale", "100").unwrap();
        assert_eq!(
            reopened.get_app_settings().unwrap().ui_scale,
            DEFAULT_UI_SCALE_PERCENT
        );
    }

    #[test]
    fn migrates_v3_database_to_v4_without_losing_library_data() {
        let (dir, library, ids) = library_with_test_tracks("migrate-v4", 1);
        let playlist = library.create_playlist("Keep Me").unwrap();
        library.add_track_to_playlist(playlist.id, ids[0]).unwrap();
        library.save_volume(42).unwrap();

        {
            let conn = Connection::open(dir.path().join(DATABASE_FILE_NAME)).unwrap();
            conn.execute_batch(
                "DROP TABLE user_lyrics;
                 DROP TABLE lyrics_sync_offsets;
                 PRAGMA user_version = 3;",
            )
            .unwrap();
        }

        let db_path = dir.path().join(DATABASE_FILE_NAME);
        let migrated = Library::open(db_path).unwrap();
        {
            let conn = Connection::open(dir.path().join(DATABASE_FILE_NAME)).unwrap();
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version, SCHEMA_VERSION);
        }
        assert_eq!(migrated.get_saved_volume().unwrap(), Some(42));
        assert_eq!(migrated.get_playlists().unwrap().len(), 1);
        assert_eq!(
            migrated.get_playlist_track_ids(playlist.id).unwrap(),
            vec![ids[0]]
        );
        assert!(migrated.get_user_lyrics(ids[0]).unwrap().is_none());
        assert_eq!(migrated.get_lyrics_sync_offset(ids[0]).unwrap(), 0);
        migrated
            .save_user_lyrics(ids[0], "[00:01.00]After migration", true, None)
            .unwrap();
        migrated.save_lyrics_sync_offset(ids[0], 250).unwrap();
        assert_eq!(
            migrated.get_user_lyrics(ids[0]).unwrap().unwrap().text,
            "[00:01.00]After migration"
        );
        assert_eq!(migrated.get_lyrics_sync_offset(ids[0]).unwrap(), 250);
    }

    #[test]
    fn combined_lyrics_source_queries_match_individual_records() {
        let (_dir, library, ids) = library_with_test_tracks("lyrics-source-data", 2);
        library
            .save_user_lyrics(ids[0], "[00:01.00]User line", true, Some("Local.lrc"))
            .unwrap();
        library.save_lyrics_sync_offset(ids[0], 120).unwrap();

        let first = library
            .get_track_lyrics_source_data(ids[0])
            .unwrap()
            .expect("track exists");
        assert_eq!(first.track_id, ids[0]);
        assert_eq!(first.context.format, "wav");
        assert!(first.context.file_name.ends_with(".wav"));
        assert_eq!(first.sync_offset_ms, 120);
        let user = first.user_lyrics.as_ref().expect("user lyrics");
        assert!(user.synchronized);
        assert_eq!(user.text, "[00:01.00]User line");
        assert_eq!(user.source_file_name.as_deref(), Some("Local.lrc"));

        let second = library
            .get_track_lyrics_source_data(ids[1])
            .unwrap()
            .expect("track exists");
        assert_eq!(second.track_id, ids[1]);
        assert!(second.user_lyrics.is_none());
        assert_eq!(second.sync_offset_ms, 0);

        let all = library.get_all_track_lyrics_source_data().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], first);
        assert_eq!(all[1], second);
        assert!(library
            .get_track_lyrics_source_data(999_999)
            .unwrap()
            .is_none());
    }

    #[test]
    fn inaccessible_folder_root_is_preserved_and_reported_during_rescan() {
        let (dir, library, ids) = library_with_test_tracks("preserve-missing-root", 2);
        let folder_path = PathBuf::from(&library.get_folders().unwrap()[0].path);
        let moved_path = dir.path().join("disconnected-music");
        fs::rename(&folder_path, &moved_path).unwrap();

        let report = library.scan_with_progress(|_| {}).unwrap();
        assert!(report.skipped_count >= 1);
        assert!(report
            .skipped_files
            .iter()
            .any(|issue| issue.reason.contains("existing entries preserved")));
        assert_eq!(library.get_tracks().unwrap().len(), 2);
        assert_eq!(library.get_playlists().unwrap().len(), 0);
        assert_eq!(library.get_folders().unwrap()[0].track_count, 2);
        assert!(!library.check_track_available(ids[0]).unwrap());
    }

    #[test]
    fn library_file_status_reports_missing_files_without_modifying_records() {
        let (_dir, library, ids) = library_with_test_tracks("file-status", 2);
        let tracks = library.get_tracks().unwrap();
        let status = library.library_file_status().unwrap();
        assert_eq!(status.total, 2);
        assert_eq!(status.available, 2);
        assert_eq!(status.missing, 0);
        assert!(status.missing_files.is_empty());

        let removed = tracks.iter().find(|track| track.id == ids[0]).unwrap();
        fs::remove_file(&removed.path).unwrap();
        let status = library.library_file_status().unwrap();
        assert_eq!(status.total, 2);
        assert_eq!(status.available, 1);
        assert_eq!(status.missing, 1);
        assert_eq!(status.missing_files, vec![removed.file_name.clone()]);
        assert_eq!(library.get_tracks().unwrap().len(), 2);
        assert!(!library.check_track_available(ids[0]).unwrap());
    }

    #[test]
    fn backup_and_restore_round_trip_preserves_database_and_artwork() {
        let (dir, library, ids) = library_with_test_tracks("backup-roundtrip", 2);
        let playlist = library.create_playlist("Backup Playlist").unwrap();
        library.add_track_to_playlist(playlist.id, ids[0]).unwrap();
        library
            .save_user_lyrics(ids[0], "[00:01.00]Saved lyric", true, Some("Song.lrc"))
            .unwrap();
        library.save_lyrics_sync_offset(ids[0], 240).unwrap();
        library.save_volume(31).unwrap();
        let saved_queue = QueueState {
            entries: vec![
                QueueEntry {
                    entry_id: "e1".to_string(),
                    track_id: ids[0],
                },
                QueueEntry {
                    entry_id: "e2".to_string(),
                    track_id: ids[0],
                },
                QueueEntry {
                    entry_id: "e3".to_string(),
                    track_id: ids[1],
                },
            ],
            current_entry_id: Some("e2".to_string()),
            shuffle: true,
            repeat_mode: "all".to_string(),
            play_order: vec!["e2".to_string(), "e3".to_string(), "e1".to_string()],
            revision: 1,
        };
        library.save_queue_state(&saved_queue).unwrap();
        let saved_session = PlaybackSession {
            track_id: Some(ids[1]),
            entry_id: Some("e3".to_string()),
            position_ms: 12345,
            revision: 1,
        };
        library.save_playback_session(&saved_session).unwrap();
        library
            .save_app_setting("output_device_id", "alsa:test-device")
            .unwrap();
        library.save_app_setting("lyrics_auto_scroll", "0").unwrap();
        library
            .save_app_setting("lyrics_sync_step_ms", "250")
            .unwrap();
        library
            .save_app_setting("lyrics_font_size", "large")
            .unwrap();
        library
            .save_app_setting("track_density", "compact")
            .unwrap();
        library.save_app_setting("ui_scale", "115").unwrap();
        let saved_settings = library.get_app_settings().unwrap();

        let artwork_dir = library.artwork_dir().to_path_buf();
        let artwork_file = artwork_dir.join("backup-test.png");
        fs::write(&artwork_file, b"artwork-before-backup").unwrap();

        let backup_path = dir.path().join("roundtrip.mmpbackup");
        let report = crate::backup::create_backup(&library, &backup_path, "test").unwrap();
        assert_eq!(report.artwork_count, 1);
        assert!(backup_path.is_file());
        let info = crate::backup::inspect_backup(&backup_path).unwrap();
        assert_eq!(info.artwork_count, 1);

        library.delete_playlist(playlist.id).unwrap();
        library.delete_user_lyrics(ids[0]).unwrap();
        library.save_lyrics_sync_offset(ids[0], 0).unwrap();
        library.save_volume(77).unwrap();
        library
            .save_queue_state(&QueueState {
                revision: 2,
                ..QueueState::default()
            })
            .unwrap();
        library
            .save_playback_session(&PlaybackSession {
                track_id: Some(ids[0]),
                entry_id: Some("e1".to_string()),
                position_ms: 999,
                revision: 2,
            })
            .unwrap();
        library.save_app_setting("output_device_id", "").unwrap();
        library
            .save_app_setting("track_density", "comfortable")
            .unwrap();
        fs::write(&artwork_file, b"artwork-after-backup").unwrap();
        fs::write(artwork_dir.join("extra.png"), b"extra").unwrap();

        let restore = crate::backup::restore_backup(&library, &backup_path, "test").unwrap();
        assert!(Path::new(&restore.safety_backup_path).is_file());
        assert_eq!(restore.artwork_count, 1);
        assert_eq!(library.get_saved_volume().unwrap(), Some(31));
        assert_eq!(library.get_playlists().unwrap().len(), 1);
        assert_eq!(
            library.get_playlist_track_ids(playlist.id).unwrap(),
            vec![ids[0]]
        );
        assert_eq!(
            library.get_user_lyrics(ids[0]).unwrap().unwrap().text,
            "[00:01.00]Saved lyric"
        );
        assert_eq!(library.get_lyrics_sync_offset(ids[0]).unwrap(), 240);
        assert_eq!(library.get_tracks().unwrap().len(), 2);
        assert_eq!(fs::read(&artwork_file).unwrap(), b"artwork-before-backup");
        assert!(!artwork_dir.join("extra.png").exists());
        assert_eq!(library.get_queue_state().unwrap(), saved_queue);
        assert_eq!(library.get_playback_session().unwrap(), saved_session);
        assert_eq!(library.get_app_settings().unwrap(), saved_settings);

        let safety_info =
            crate::backup::inspect_backup(Path::new(&restore.safety_backup_path)).unwrap();
        assert_eq!(safety_info.artwork_count, 2);
    }

    #[test]
    fn restore_rolls_back_artwork_and_database_on_replacement_failure() {
        let (dir, library, _ids) = library_with_test_tracks("restore-rollback", 2);
        library.save_volume(42).unwrap();
        let artwork_dir = library.artwork_dir().to_path_buf();
        let old_artwork = artwork_dir.join("old.png");
        fs::write(&old_artwork, b"old-artwork").unwrap();
        let live_database = library.database_path().to_path_buf();

        for fail_step in ["before-replace-database", "after-replace-database"] {
            let staged_database = dir.path().join(format!("staged-{fail_step}.sqlite3"));
            fs::copy(&live_database, &staged_database).unwrap();
            let staged_artwork = dir.path().join(format!("staged-artwork-{fail_step}"));
            fs::create_dir_all(&staged_artwork).unwrap();
            fs::write(staged_artwork.join("new.png"), b"new-artwork").unwrap();

            let error = library
                .apply_backup_restore_with_hook(&staged_database, &staged_artwork, |step| {
                    if step == fail_step {
                        Err(format!("injected failure at {step}"))
                    } else {
                        Ok(())
                    }
                })
                .unwrap_err();
            assert!(
                error.contains("injected failure"),
                "unexpected error: {error}"
            );
            assert_eq!(library.get_tracks().unwrap().len(), 2);
            assert_eq!(library.get_saved_volume().unwrap(), Some(42));
            assert_eq!(fs::read(&old_artwork).unwrap(), b"old-artwork");
            assert!(!artwork_dir.join("new.png").exists());

            let leftovers: Vec<_> = fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| {
                    name.starts_with("library.sqlite3.restore-")
                        || name.starts_with("artwork.restore-previous-")
                })
                .collect();
            assert!(
                leftovers.is_empty(),
                "restore rollback left temporary paths: {leftovers:?}"
            );
        }
    }

    #[test]
    fn scanning_blocks_snapshot_restore_and_backup() {
        let (dir, library, _ids) = library_with_test_tracks("scanning-backup-guard", 1);
        library.scanning.store(true, Ordering::Release);
        let snapshot = dir.path().join("snapshot.sqlite3");
        assert!(library
            .create_database_snapshot(&snapshot)
            .unwrap_err()
            .contains("scan is in progress"));
        let archive = dir.path().join("blocked.mmpbackup");
        assert!(crate::backup::create_backup(&library, &archive, "test")
            .unwrap_err()
            .contains("scan is in progress"));
        assert!(crate::backup::restore_backup(&library, &archive, "test")
            .unwrap_err()
            .contains("scan is in progress"));
        let staged_artwork = dir.path().join("staged-artwork-scan");
        fs::create_dir_all(&staged_artwork).unwrap();
        assert!(library
            .apply_backup_restore(&library.database_path(), &staged_artwork)
            .unwrap_err()
            .contains("scan is in progress"));
        library.scanning.store(false, Ordering::Release);
        assert_eq!(library.get_tracks().unwrap().len(), 1);
    }

    #[test]
    fn newer_schema_missing_tables_and_foreign_key_violations_are_rejected() {
        let dir = TestDir::new("schema-validation");
        let newer_db = dir.path().join("newer.sqlite3");
        {
            let conn = Connection::open(&newer_db).unwrap();
            conn.execute_batch("CREATE TABLE future (id INTEGER); PRAGMA user_version = 99;")
                .unwrap();
        }
        let error = Library::open(newer_db.clone())
            .err()
            .expect("must reject newer schema");
        assert!(error.contains("newer than this version supports"));
        {
            let conn = Connection::open(&newer_db).unwrap();
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .unwrap();
            assert_eq!(version, 99);
        }

        let missing_tables = dir.path().join("missing-tables.sqlite3");
        {
            let conn = Connection::open(&missing_tables).unwrap();
            conn.execute_batch(&format!(
                "CREATE TABLE placeholder (id INTEGER); PRAGMA user_version = {SCHEMA_VERSION};"
            ))
            .unwrap();
        }
        assert!(Library::validate_restorable_database(&missing_tables)
            .unwrap_err()
            .contains("missing table"));

        let unsupported_version = dir.path().join("unsupported-version.sqlite3");
        {
            let conn = Connection::open(&unsupported_version).unwrap();
            conn.execute_batch("PRAGMA user_version = 3;").unwrap();
        }
        assert!(Library::validate_restorable_database(&unsupported_version)
            .unwrap_err()
            .contains("not supported"));

        let (_library_dir, library, ids) = library_with_test_tracks("fk-validation", 1);
        let playlist = library.create_playlist("FK Playlist").unwrap();
        let _ = ids;
        let db_path = library.database_path().to_path_buf();
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
            conn.execute(
                "INSERT INTO playlist_tracks (playlist_id, track_id, position)
                 VALUES (99999, 99999, 0)",
                [],
            )
            .unwrap();
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .unwrap();
        }
        assert!(Library::validate_restorable_database(&db_path)
            .unwrap_err()
            .contains("foreign key check"));
        let _ = playlist;
    }

    #[test]
    fn restore_rejects_invalid_database_before_touching_current_data() {
        let (dir, library, _ids) = library_with_test_tracks("reject-bad-restore", 2);
        let bad_database = dir.path().join("bad.sqlite3");
        fs::write(&bad_database, b"this is not a sqlite database").unwrap();
        let staged_artwork = dir.path().join("staged-artwork");
        fs::create_dir_all(&staged_artwork).unwrap();

        assert!(Library::validate_restorable_database(&bad_database).is_err());
        assert!(library
            .apply_backup_restore(&bad_database, &staged_artwork)
            .is_err());
        assert_eq!(library.get_tracks().unwrap().len(), 2);
        assert_eq!(library.get_folders().unwrap()[0].track_count, 2);
    }

    #[test]
    fn folder_removal_readdition_preserves_playlist_lyrics_queue_and_stable_ids() {
        let (dir, library, ids) = library_with_test_tracks("folder-recovery", 2);
        let folder_id = library.get_folders().unwrap()[0].id;
        let folder_path = library.get_folders().unwrap()[0].path.clone();
        let original_tracks = library.get_tracks().unwrap();
        let file_paths: Vec<String> = original_tracks
            .iter()
            .map(|track| track.path.clone())
            .collect();
        let file_bytes: Vec<Vec<u8>> = file_paths
            .iter()
            .map(|path| fs::read(path).unwrap())
            .collect();

        let playlist = library.create_playlist("Road Trip").unwrap();
        library.add_track_to_playlist(playlist.id, ids[0]).unwrap();
        library.add_track_to_playlist(playlist.id, ids[1]).unwrap();
        library
            .save_user_lyrics(ids[0], "[00:01.00]First lyric", true, Some("first.lrc"))
            .unwrap();
        library
            .save_user_lyrics(ids[1], "Second plain lyric", false, Some("second.txt"))
            .unwrap();
        library.save_lyrics_sync_offset(ids[0], 240).unwrap();
        library.save_lyrics_sync_offset(ids[1], -120).unwrap();

        let saved_queue = QueueState {
            entries: vec![
                QueueEntry {
                    entry_id: "q1".to_string(),
                    track_id: ids[0],
                },
                QueueEntry {
                    entry_id: "q2".to_string(),
                    track_id: ids[1],
                },
                QueueEntry {
                    entry_id: "q3".to_string(),
                    track_id: ids[0],
                },
            ],
            current_entry_id: Some("q2".to_string()),
            shuffle: true,
            repeat_mode: "all".to_string(),
            play_order: vec!["q2".to_string(), "q3".to_string(), "q1".to_string()],
            revision: 1,
        };
        library.save_queue_state(&saved_queue).unwrap();
        let saved_session = PlaybackSession {
            track_id: Some(ids[1]),
            entry_id: Some("q2".to_string()),
            position_ms: 4321,
            revision: 1,
        };
        library.save_playback_session(&saved_session).unwrap();
        library.save_volume(55).unwrap();
        library
            .save_app_setting("output_device_id", "alsa:recovery-test")
            .unwrap();
        library
            .save_app_setting("track_density", "compact")
            .unwrap();
        library.save_app_setting("ui_scale", "110").unwrap();
        let saved_settings = library.get_app_settings().unwrap();

        library.remove_folder(folder_id).unwrap();
        assert!(library.get_folders().unwrap().is_empty());
        assert!(library.get_tracks().unwrap().is_empty());
        let offline = library.get_offline_tracks().unwrap();
        assert_eq!(offline.len(), 2);
        let mut offline_ids: Vec<i64> = offline.iter().map(|track| track.id).collect();
        offline_ids.sort_unstable();
        assert_eq!(offline_ids, ids);
        assert!(offline.iter().all(|track| track.offline));
        for (index, path) in file_paths.iter().enumerate() {
            assert!(Path::new(path).is_file());
            assert_eq!(fs::read(path).unwrap(), file_bytes[index]);
        }
        assert_eq!(
            library.get_playlist_track_ids(playlist.id).unwrap(),
            vec![ids[0], ids[1]]
        );
        assert_eq!(library.get_playlists().unwrap()[0].track_count, 2);
        assert_eq!(
            library.get_user_lyrics(ids[0]).unwrap().unwrap().text,
            "[00:01.00]First lyric"
        );
        assert_eq!(
            library.get_user_lyrics(ids[1]).unwrap().unwrap().text,
            "Second plain lyric"
        );
        assert_eq!(library.get_lyrics_sync_offset(ids[0]).unwrap(), 240);
        assert_eq!(library.get_lyrics_sync_offset(ids[1]).unwrap(), -120);
        assert!(library
            .get_track_lyrics_source_data(ids[0])
            .unwrap()
            .is_some());
        assert!(library
            .get_all_track_lyrics_source_data()
            .unwrap()
            .is_empty());
        assert_eq!(library.get_queue_state().unwrap(), saved_queue);
        assert_eq!(library.get_playback_session().unwrap(), saved_session);
        assert_eq!(library.get_saved_volume().unwrap(), Some(55));
        assert_eq!(library.get_app_settings().unwrap(), saved_settings);
        let status = library.library_file_status().unwrap();
        assert_eq!((status.total, status.available, status.missing), (0, 0, 0));

        // Persistence across restart and backup/restore keeps offline records.
        let db_path = dir.path().join(DATABASE_FILE_NAME);
        let backup_path = dir.path().join("offline-recovery.mmpbackup");
        crate::backup::create_backup(&library, &backup_path, "test").unwrap();
        drop(library);
        let reopened = Library::open(db_path.clone()).unwrap();
        assert_eq!(reopened.get_offline_tracks().unwrap().len(), 2);
        assert_eq!(
            reopened.get_playlist_track_ids(playlist.id).unwrap(),
            vec![ids[0], ids[1]]
        );
        assert_eq!(
            reopened.get_user_lyrics(ids[0]).unwrap().unwrap().text,
            "[00:01.00]First lyric"
        );
        assert_eq!(reopened.get_lyrics_sync_offset(ids[0]).unwrap(), 240);
        assert_eq!(reopened.get_queue_state().unwrap(), saved_queue);
        assert_eq!(reopened.get_playback_session().unwrap(), saved_session);
        assert_eq!(reopened.get_app_settings().unwrap(), saved_settings);

        crate::backup::restore_backup(&reopened, &backup_path, "test").unwrap();
        assert_eq!(reopened.get_offline_tracks().unwrap().len(), 2);
        assert_eq!(
            reopened.get_playlist_track_ids(playlist.id).unwrap(),
            vec![ids[0], ids[1]]
        );
        assert_eq!(
            reopened.get_user_lyrics(ids[1]).unwrap().unwrap().text,
            "Second plain lyric"
        );
        assert_eq!(reopened.get_lyrics_sync_offset(ids[1]).unwrap(), -120);
        assert_eq!(reopened.get_queue_state().unwrap(), saved_queue);

        // Re-adding and rescanning the same folder restores the same IDs,
        // playlist order, lyrics, offsets, queue, session, and settings without
        // duplicating tracks or playlist entries.
        reopened.add_folder(&folder_path).unwrap();
        reopened.scan_with_progress(|_| {}).unwrap();
        let active = reopened.get_tracks().unwrap();
        assert_eq!(active.len(), 2);
        let mut active_ids: Vec<i64> = active.iter().map(|track| track.id).collect();
        active_ids.sort_unstable();
        assert_eq!(active_ids, ids);
        assert!(active.iter().all(|track| !track.offline));
        assert!(reopened.get_offline_tracks().unwrap().is_empty());
        assert_eq!(
            reopened.get_playlist_track_ids(playlist.id).unwrap(),
            vec![ids[0], ids[1]]
        );
        assert_eq!(reopened.get_playlists().unwrap()[0].track_count, 2);
        assert_eq!(
            reopened.get_user_lyrics(ids[0]).unwrap().unwrap().text,
            "[00:01.00]First lyric"
        );
        assert_eq!(
            reopened.get_user_lyrics(ids[1]).unwrap().unwrap().text,
            "Second plain lyric"
        );
        assert_eq!(reopened.get_lyrics_sync_offset(ids[0]).unwrap(), 240);
        assert_eq!(reopened.get_lyrics_sync_offset(ids[1]).unwrap(), -120);
        assert_eq!(reopened.get_queue_state().unwrap(), saved_queue);
        assert_eq!(reopened.get_playback_session().unwrap(), saved_session);
        assert_eq!(reopened.get_saved_volume().unwrap(), Some(55));
        assert_eq!(reopened.get_app_settings().unwrap(), saved_settings);
        assert_eq!(
            reopened.get_all_track_lyrics_source_data().unwrap().len(),
            2
        );
        let status = reopened.library_file_status().unwrap();
        assert_eq!((status.total, status.available, status.missing), (2, 2, 0));
        for (index, path) in file_paths.iter().enumerate() {
            assert_eq!(fs::read(path).unwrap(), file_bytes[index]);
        }

        let conn = Connection::open(&db_path).unwrap();
        let track_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))
            .unwrap();
        let playlist_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM playlist_tracks", [], |row| row.get(0))
            .unwrap();
        let folder_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM folder_tracks", [], |row| row.get(0))
            .unwrap();
        assert_eq!(track_rows, 2);
        assert_eq!(playlist_rows, 2);
        assert_eq!(folder_rows, 2);
    }

    fn empty_scan_report() -> ScanReport {
        ScanReport {
            folders_scanned: 0,
            files_seen: 0,
            tracks_indexed: 0,
            skipped_count: 0,
            total_audio_files: 0,
            supported_audio_files: 0,
            new_tracks: 0,
            existing_tracks: 0,
            unsupported_audio_files: 0,
            other_excluded_files: 0,
            access_errors: 0,
            decoding_errors: 0,
            metadata_fallback_tracks: 0,
            database_errors: 0,
            metadata_issues: Vec::new(),
            active_tracks: 0,
            offline_tracks: 0,
            skipped_files: Vec::new(),
        }
    }

    #[test]
    fn scan_report_diagnoses_unsupported_audio_and_supported_file_coverage() {
        let dir = TestDir::new("scan-diagnostics");
        let music = dir.path().join("music");
        fs::create_dir_all(music.join("nested")).unwrap();
        write_test_wav(&music.join("alpha.wav"), 800);
        write_test_wav(&music.join("nested").join("beta.WAV"), 1600);
        fs::write(music.join("song.mp3"), b"not an mp3 decoder in scope").unwrap();
        fs::write(music.join("track.m4a"), b"not an m4a decoder in scope").unwrap();
        fs::write(music.join("readme.txt"), b"notes").unwrap();
        fs::write(music.join("broken.flac"), b"not a flac file").unwrap();

        let library = open_library(&dir);
        library.add_folder(music.to_str().unwrap()).unwrap();
        let report = library.scan_with_progress(|_| {}).unwrap();

        assert_eq!(report.folders_scanned, 1);
        assert_eq!(report.files_seen, 6);
        assert_eq!(report.total_audio_files, 5);
        assert_eq!(report.supported_audio_files, 3);
        assert_eq!(report.tracks_indexed, 2);
        assert_eq!(report.new_tracks, 2);
        assert_eq!(report.existing_tracks, 0);
        assert_eq!(report.active_tracks, 2);
        assert_eq!(report.offline_tracks, 0);
        assert_eq!(report.unsupported_audio_files, 2);
        assert_eq!(report.other_excluded_files, 1);
        assert_eq!(report.decoding_errors, 1);
        assert_eq!(report.access_errors, 0);
        assert_eq!(report.database_errors, 0);
        assert_eq!(report.metadata_fallback_tracks, 0);
        assert_eq!(report.skipped_count, 4);
        assert_eq!(report.skipped_files.len(), 4);
        assert_eq!(
            report
                .skipped_files
                .iter()
                .filter(|issue| issue.category == SCAN_CATEGORY_UNSUPPORTED_AUDIO)
                .count(),
            2
        );
        assert_eq!(
            report
                .skipped_files
                .iter()
                .filter(|issue| issue.category == SCAN_CATEGORY_DECODING)
                .count(),
            1
        );
        assert_eq!(
            report
                .skipped_files
                .iter()
                .filter(|issue| issue.category == SCAN_CATEGORY_OTHER_FILE)
                .count(),
            1
        );
        for issue in &report.skipped_files {
            assert!(!issue.relative_path.starts_with('/'));
            assert!(
                issue.relative_path.contains("broken.flac")
                    || issue.relative_path.contains("song.mp3")
                    || issue.relative_path.contains("track.m4a")
                    || issue.relative_path.contains("readme.txt")
            );
        }
        assert!(report.skipped_files.iter().any(|issue| {
            issue.relative_path.ends_with("track.m4a")
                && issue.reason.contains("supported formats are FLAC and WAV")
        }));
        assert!(report.metadata_issues.is_empty());

        // A repeat scan reports already-existing tracks instead of new ones.
        let second = library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(second.tracks_indexed, 2);
        assert_eq!(second.new_tracks, 0);
        assert_eq!(second.existing_tracks, 2);
        assert_eq!(second.active_tracks, 2);
        assert_eq!(second.unsupported_audio_files, 2);
        assert_eq!(second.other_excluded_files, 1);
        assert_eq!(second.decoding_errors, 1);
        assert_eq!(library.get_tracks().unwrap().len(), 2);
    }

    #[test]
    fn metadata_parse_failure_is_imported_with_fallback_and_reported() {
        let dir = TestDir::new("metadata-fallback");
        let music = dir.path().join("music");
        fs::create_dir_all(&music).unwrap();
        let file = music.join("fallback.wav");
        write_test_wav(&file, 800);
        let library = open_library(&dir);
        let folder = library.add_folder(music.to_str().unwrap()).unwrap();
        let canonical = fs::canonicalize(&file).unwrap();
        let scanned = ScannedTrack {
            path: path_to_string(&canonical).unwrap(),
            file_name: "fallback.wav".to_string(),
            format: "wav",
            duration_ms: Some(100),
            size_bytes: fs::metadata(&file).unwrap().len(),
            file_modified_ms: None,
            title: None,
            artist: None,
            album: None,
            album_artist: None,
            genre: None,
            track_number: None,
            disc_number: None,
            year: None,
            date: None,
            composer: None,
            comment: None,
            sample_rate: Some(8000),
            channels: Some(2),
            bit_depth: Some(16),
            codec: Some("PCM".to_string()),
            artwork_file: None,
            metadata_status: "error".to_string(),
            metadata_error: Some("metadata parsing failed: synthetic bad tag".to_string()),
            was_existing: false,
        };
        let mut report = empty_scan_report();
        let linked = library
            .replace_folder_tracks(folder.id, &folder.path, &[scanned], &mut report)
            .unwrap();
        assert_eq!(linked, 1);
        assert_eq!(report.new_tracks, 1);
        assert_eq!(report.metadata_fallback_tracks, 1);
        assert_eq!(report.metadata_issues.len(), 1);
        assert_eq!(
            report.metadata_issues[0].category,
            SCAN_CATEGORY_METADATA_FALLBACK
        );
        assert_eq!(report.metadata_issues[0].relative_path, "fallback.wav");
        assert!(report.metadata_issues[0]
            .reason
            .contains("metadata parsing failed"));

        let tracks = library.get_tracks().unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].metadata_status.as_deref(), Some("error"));
        assert_eq!(tracks[0].title, None);
        assert_eq!(tracks[0].offline, false);
    }

    #[test]
    fn database_failure_diagnostics_are_recorded_per_file() {
        let conn = Connection::open_in_memory().unwrap();
        let err = conn
            .execute("INSERT INTO missing_table (id) VALUES (1)", [])
            .unwrap_err();
        let track = ScannedTrack {
            path: "/tmp/music/failing.wav".to_string(),
            file_name: "failing.wav".to_string(),
            format: "wav",
            duration_ms: None,
            size_bytes: 0,
            file_modified_ms: None,
            title: None,
            artist: None,
            album: None,
            album_artist: None,
            genre: None,
            track_number: None,
            disc_number: None,
            year: None,
            date: None,
            composer: None,
            comment: None,
            sample_rate: None,
            channels: None,
            bit_depth: None,
            codec: None,
            artwork_file: None,
            metadata_status: "ok".to_string(),
            metadata_error: None,
            was_existing: false,
        };
        let mut report = empty_scan_report();
        progress_database_failure(&mut report, "/tmp/music", &track, err);
        assert_eq!(report.database_errors, 1);
        assert_eq!(report.skipped_count, 1);
        assert_eq!(report.skipped_files.len(), 1);
        assert_eq!(report.skipped_files[0].category, SCAN_CATEGORY_DATABASE);
        assert_eq!(report.skipped_files[0].relative_path, "failing.wav");
        assert!(report.skipped_files[0]
            .reason
            .contains("database insert/update failed"));
    }

    #[test]
    fn bulk_playlist_addition_appends_without_duplicates_and_preserves_order() {
        let (dir, library, ids) = library_with_test_tracks("bulk-playlists", 3);
        let road_trip = library.create_playlist("Road Trip").unwrap();
        let favorites = library.create_playlist("Favorites").unwrap();
        library.add_track_to_playlist(road_trip.id, ids[0]).unwrap();

        let result = library
            .add_tracks_to_playlists(
                &[road_trip.id, favorites.id, road_trip.id],
                &[ids[0], ids[1], ids[2], ids[1]],
            )
            .unwrap();
        assert_eq!(result.selected_tracks, 3);
        assert_eq!(result.added_entries, 5);
        assert_eq!(result.skipped_existing, 1);
        assert_eq!(result.playlists.len(), 2);
        let road_result = result
            .playlists
            .iter()
            .find(|item| item.playlist_id == road_trip.id)
            .unwrap();
        assert_eq!(road_result.added, 2);
        assert_eq!(road_result.skipped_existing, 1);
        assert_eq!(road_result.track_count, 3);
        let favorites_result = result
            .playlists
            .iter()
            .find(|item| item.playlist_id == favorites.id)
            .unwrap();
        assert_eq!(favorites_result.added, 3);
        assert_eq!(favorites_result.skipped_existing, 0);
        assert_eq!(
            library.get_playlist_track_ids(road_trip.id).unwrap(),
            vec![ids[0], ids[1], ids[2]]
        );
        assert_eq!(
            library.get_playlist_track_ids(favorites.id).unwrap(),
            vec![ids[0], ids[1], ids[2]]
        );

        // Repeating the operation skips every existing membership.
        let repeated = library
            .add_tracks_to_playlists(&[road_trip.id, favorites.id], &ids)
            .unwrap();
        assert_eq!(repeated.added_entries, 0);
        assert_eq!(repeated.skipped_existing, 6);
        assert_eq!(
            library.get_playlist_track_ids(road_trip.id).unwrap(),
            vec![ids[0], ids[1], ids[2]]
        );
        assert_eq!(
            library.get_playlist_track_ids(favorites.id).unwrap(),
            vec![ids[0], ids[1], ids[2]]
        );

        // Invalid tracks/playlists fail atomically without partial writes.
        let empty_playlist = library.create_playlist("Atomic Check").unwrap();
        assert!(library
            .add_tracks_to_playlists(&[empty_playlist.id], &[ids[0], 999_999])
            .is_err());
        assert!(library
            .get_playlist_track_ids(empty_playlist.id)
            .unwrap()
            .is_empty());
        assert!(library
            .add_tracks_to_playlists(&[999_999], &[ids[0]])
            .is_err());
        assert!(library.add_tracks_to_playlists(&[], &[ids[0]]).is_err());
        assert!(library
            .add_tracks_to_playlists(&[empty_playlist.id], &[])
            .is_err());

        // Single-track bulk addition works identically and persists.
        let single = library
            .add_tracks_to_playlists(&[empty_playlist.id], &[ids[0]])
            .unwrap();
        assert_eq!(single.added_entries, 1);
        assert_eq!(single.skipped_existing, 0);
        let db_path = dir.path().join(DATABASE_FILE_NAME);
        drop(library);
        let reopened = Library::open(db_path).unwrap();
        assert_eq!(
            reopened.get_playlist_track_ids(empty_playlist.id).unwrap(),
            vec![ids[0]]
        );
        assert_eq!(
            reopened.get_playlist_track_ids(road_trip.id).unwrap(),
            vec![ids[0], ids[1], ids[2]]
        );
    }
}
