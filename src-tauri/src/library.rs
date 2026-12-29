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

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

use crate::artwork::{self, ARTWORK_DIR_NAME};
use crate::audio::decoder::TrackDecoder;
use crate::metadata::{self, ExtractedMetadata};

/// Emitted periodically while a library scan is running with [`ScanProgress`]
/// payloads, and once more when the scan finishes.
pub const EVENT_SCAN_PROGRESS: &str = "library://scan-progress";

/// Name of the SQLite file stored in the app data directory.
pub const DATABASE_FILE_NAME: &str = "library.sqlite3";

/// Current `PRAGMA user_version` of the library database schema.
const SCHEMA_VERSION: i64 = 3;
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

/// One file or directory that was skipped while scanning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanIssue {
    pub path: String,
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
    pub files_seen: u64,
    pub tracks_indexed: u64,
    pub skipped_count: u64,
    /// Unreadable entries and unsupported files (capped at 200 entries; see
    /// `skipped_count` for the exact total).
    pub skipped_files: Vec<ScanIssue>,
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

    fn open(db_path: PathBuf) -> Result<Self, String> {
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
        conn.execute_batch("PRAGMA journal_mode = WAL;")
            .map_err(db_err)?;

        let mut version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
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

        if version < SCHEMA_VERSION {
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

    /// All unique indexed tracks belonging to at least one selected folder.
    pub fn get_tracks(&self) -> Result<Vec<LibraryTrack>, String> {
        let conn = self.connect()?;
        let artwork_dir = &self.artwork_dir;
        let mut stmt = conn
            .prepare(
                "SELECT t.id, t.path, t.file_name, t.format, t.duration_ms, t.size_bytes,
                        t.title, t.artist, t.album, t.album_artist, t.genre,
                        t.track_number, t.disc_number, t.year, t.date,
                        t.composer, t.comment, t.sample_rate, t.channels, t.bit_depth,
                        t.codec, t.artwork_file, t.metadata_status
                 FROM tracks t
                 WHERE EXISTS (
                     SELECT 1 FROM folder_tracks ft WHERE ft.track_id = t.id
                 )
                 ORDER BY t.file_name COLLATE NOCASE, t.path COLLATE NOCASE",
            )
            .map_err(db_err)?;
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
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    /// Remove a selected folder. Tracks that are still referenced by another
    /// selected folder are kept; orphaned tracks are deleted.
    pub fn remove_folder(&self, folder_id: i64) -> Result<(), String> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| "library database lock poisoned".to_string())?;
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(db_err)?;
        tx.execute("DELETE FROM folders WHERE id = ?1", params![folder_id])
            .map_err(db_err)?;
        tx.execute(
            "DELETE FROM tracks
             WHERE NOT EXISTS (
                 SELECT 1 FROM folder_tracks ft WHERE ft.track_id = tracks.id
             )",
            [],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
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
            skipped_files: Vec::new(),
        };
        if folders.is_empty() {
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

            if self.replace_folder_tracks(folder.id, &scanned)? {
                progress.tracks_indexed += scanned.len() as u64;
            }
            progress.folders_scanned += 1;
            emit(&progress, true);
        }

        if let Err(err) = self.cleanup_orphaned_artwork() {
            eprintln!("failed to clean up orphaned artwork: {err}");
        }

        report.folders_scanned = progress.folders_scanned;
        report.files_seen = progress.files_seen;
        report.tracks_indexed = progress.tracks_indexed;
        report.skipped_count = progress.skipped_count;
        Ok(report)
    }

    fn scan_folder<F>(
        &self,
        folder: &MusicFolder,
        progress: &mut ScanProgress,
        report: &mut ScanReport,
        emit: &mut F,
        cache: &HashMap<String, CachedTrack>,
    ) -> Vec<ScannedTrack>
    where
        F: FnMut(&ScanProgress, bool),
    {
        let root = PathBuf::from(&folder.path);
        let mut scanned = Vec::new();
        let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
        let mut stack: Vec<PathBuf> = Vec::new();

        match fs::canonicalize(&root) {
            Ok(canonical) => {
                visited_dirs.insert(canonical);
                stack.push(root);
            }
            Err(err) => {
                progress.skipped_count += 1;
                record_skipped(
                    &mut report.skipped_files,
                    folder.path.clone(),
                    format!("cannot open folder: {err}"),
                );
            }
        }

        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(err) => {
                    progress.skipped_count += 1;
                    record_skipped(
                        &mut report.skipped_files,
                        path_to_display(&dir),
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
                        record_skipped(
                            &mut report.skipped_files,
                            path_to_display(&dir),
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
                        record_skipped(
                            &mut report.skipped_files,
                            path_to_display(&path),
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
                            record_skipped(
                                &mut report.skipped_files,
                                path_to_display(&path),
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
                        record_skipped(
                            &mut report.skipped_files,
                            path_to_display(&path),
                            format!("cannot read file or folder: {err}"),
                        );
                        emit(progress, false);
                        continue;
                    }
                };
                if metadata.is_dir() {
                    // Symlink pointing to a directory: skip without following.
                    continue;
                }
                if !metadata.is_file() {
                    // Sockets, FIFOs, device nodes, etc.
                    continue;
                }

                progress.files_seen += 1;
                match audio_format_from_path(&path) {
                    Some(format) => {
                        match index_track(&path, format, metadata.len(), &self.artwork_dir, cache) {
                            Ok(track) => scanned.push(track),
                            Err(reason) => {
                                progress.skipped_count += 1;
                                record_skipped(
                                    &mut report.skipped_files,
                                    path_to_display(&path),
                                    reason,
                                );
                            }
                        }
                    }
                    None => {
                        progress.skipped_count += 1;
                        let reason = match path.extension().and_then(|ext| ext.to_str()) {
                            Some(ext) if !ext.is_empty() => {
                                format!("unsupported file type (.{ext})")
                            }
                            _ => "unsupported file type".to_string(),
                        };
                        record_skipped(&mut report.skipped_files, path_to_display(&path), reason);
                    }
                }
                emit(progress, false);
            }
        }

        scanned
    }

    /// Replace the tracks linked to `folder_id` inside one transaction, upsert
    /// track rows by unique path, and drop tracks owned by no folder. Returns
    /// `false` when the folder was removed while the scan was running.
    fn replace_folder_tracks(
        &self,
        folder_id: i64,
        tracks: &[ScannedTrack],
    ) -> Result<bool, String> {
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
            return Ok(false);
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
            tx.execute(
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
            )
            .map_err(db_err)?;
            let track_id: i64 = tx
                .query_row(
                    "SELECT id FROM tracks WHERE path = ?1",
                    params![&track.path],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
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
        tx.execute(
            "DELETE FROM tracks
             WHERE NOT EXISTS (
                 SELECT 1 FROM folder_tracks ft WHERE ft.track_id = tracks.id
             )",
            [],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(true)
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

fn index_track(
    path: &Path,
    format: &'static str,
    size_bytes: u64,
    artwork_dir: &Path,
    cache: &HashMap<String, CachedTrack>,
) -> Result<ScannedTrack, String> {
    let canonical =
        fs::canonicalize(path).map_err(|err| format!("cannot resolve audio file: {err}"))?;
    let canonical_str = path_to_string(&canonical)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .or_else(|| canonical.file_name().and_then(|name| name.to_str()))
        .map(str::to_owned)
        .ok_or_else(|| "file name is not valid UTF-8".to_string())?;
    let modified_ms = fs::metadata(&canonical)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(system_time_to_ms);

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
    let decoder =
        TrackDecoder::open(&canonical).map_err(|err| format!("cannot index audio file: {err}"))?;
    let info = decoder.info().clone();
    drop(decoder);

    // Metadata errors are non-fatal: the track is still indexed with its
    // technical properties so one malformed tag block never aborts a scan.
    let (extracted, metadata_status) = match metadata::extract_file_metadata(&canonical, format) {
        Ok(metadata) => {
            let status = if metadata.has_content() {
                "ok"
            } else {
                "empty"
            };
            (metadata, status.to_string())
        }
        Err(_) => (ExtractedMetadata::default(), "error".to_string()),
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

fn record_skipped(skipped_files: &mut Vec<ScanIssue>, path: String, reason: String) {
    if skipped_files.len() < MAX_REPORTED_SKIPPED {
        skipped_files.push(ScanIssue { path, reason });
    }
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

fn db_err(err: rusqlite::Error) -> String {
    format!("library database error: {err}")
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
    fn cleans_up_orphaned_artwork_without_deleting_shared_references() {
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

        // Removing one of two tracks sharing artwork keeps the shared file.
        fs::remove_file(&file_a).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(library.get_tracks().unwrap().len(), 2);
        assert!(Path::new(&art_a).is_file());
        assert!(Path::new(&art_c).is_file());
        assert_eq!(artwork_entry_count(&dir), 2);

        // Removing the last reference deletes only the orphaned file.
        fs::remove_file(&file_b).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        assert!(!Path::new(&art_a).exists());
        assert!(Path::new(&art_c).is_file());
        assert_eq!(artwork_entry_count(&dir), 1);

        // Removing the folder prunes the remaining track and artwork.
        library.remove_folder(folder.id).unwrap();
        assert!(library.get_tracks().unwrap().is_empty());
        assert_eq!(artwork_entry_count(&dir), 0);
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
    fn deleting_library_tracks_cleans_playlist_and_queue_references() {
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
            .save_queue_state(&QueueState {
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
            })
            .unwrap();

        // Removing one file and rescanning cascades through both playlist and
        // queue references for that track.
        fs::remove_file(&file_a).unwrap();
        library.scan_with_progress(|_| {}).unwrap();
        assert_eq!(
            library.get_playlist_track_ids(playlist.id).unwrap(),
            vec![id_b]
        );
        let summaries = library.get_playlists().unwrap();
        assert_eq!(summaries[0].track_count, 1);

        let queue = library.get_queue_state().unwrap();
        assert_eq!(queue.entries.len(), 1);
        assert_eq!(queue.entries[0].entry_id, "qb");
        assert_eq!(queue.entries[0].track_id, id_b);
        assert_eq!(queue.current_entry_id, None);
        assert_eq!(queue.play_order, vec!["qb".to_string()]);

        // Removing the remaining folder prunes the last track reference but
        // preserves the empty playlist itself.
        let folder_id = library.get_folders().unwrap()[0].id;
        library.remove_folder(folder_id).unwrap();
        assert!(library
            .get_playlist_track_ids(playlist.id)
            .unwrap()
            .is_empty());
        assert_eq!(library.get_playlists().unwrap()[0].track_count, 0);
        let queue = library.get_queue_state().unwrap();
        assert!(queue.entries.is_empty());
        assert_eq!(queue.current_entry_id, None);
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
}
