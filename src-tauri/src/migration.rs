//! One-time migration of existing user data from the legacy application
//! identifier to the current `com.ts.music-player` identifier.
//!
//! The legacy identifier constant below is intentionally isolated in this
//! compatibility module. It exists solely so existing users can keep their
//! library, artwork, playlists, settings and backups after the identity rename;
//! it is not used for active branding, package metadata, executable naming or
//! desktop integration.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::library::{self, DATABASE_FILE_NAME};

const LEGACY_APP_IDENTIFIER: &str = "com.ts.my-music-player";
const STAGING_PREFIX: &str = ".music-player-migration-staging-";
const STAGING_MARKER_NAME: &str = ".migration-staging-marker";
const MIGRATION_MARKER_NAME: &str = ".migrated-from-legacy";
const CONFLICT_REPORT_NAME: &str = "migration-conflict.txt";
const LOCK_FILE_NAME: &str = ".music-player-migration.lock";
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(30);
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(100);
const LOCK_STALE_MAX_AGE: Duration = Duration::from_secs(120);
// WebKit/GTK may create disposable cache entries in the app data directory
// before Tauri's setup hook runs. Those are not user data and must not block
// the one-time migration or trigger a false conflict report.
const RUNTIME_CACHE_ENTRIES: &[&str] = &[
    "WebKitCache",
    "CacheStorage",
    "hsts-storage.sqlite",
    "mediakeys",
    "GPUCache",
    "cache",
    "Cache",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationOutcome {
    NotNeeded,
    Migrated,
    AlreadyMigrated,
    Conflict,
}

#[derive(Debug, Clone)]
pub struct MigrationReport {
    pub outcome: MigrationOutcome,
    pub legacy_dir: PathBuf,
    pub data_dir: PathBuf,
    pub diagnostic: Option<String>,
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    Path::new("/proc").join(pid.to_string()).exists()
}

#[cfg(not(unix))]
fn process_alive(_pid: u32) -> bool {
    true
}

/// Derive the legacy user-data directory next to the current one so XDG data
/// home and any Tauri data-dir override are respected.
pub fn legacy_data_dir(data_dir: &Path) -> Option<PathBuf> {
    let parent = data_dir.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    let legacy = parent.join(LEGACY_APP_IDENTIFIER);
    if legacy == data_dir {
        return None;
    }
    Some(legacy)
}

fn has_any_entries(dir: &Path) -> io::Result<bool> {
    if !dir.exists() {
        return Ok(false);
    }
    Ok(fs::read_dir(dir)?.next().is_some())
}

fn lock_owner_pid(path: &Path) -> Option<u32> {
    let mut file = File::open(path).ok()?;
    let mut content = String::new();
    file.read_to_string(&mut content).ok()?;
    content
        .lines()
        .find_map(|line| line.strip_prefix("pid="))
        .and_then(|value| value.trim().parse::<u32>().ok())
}

fn lock_is_stale(path: &Path) -> bool {
    match lock_owner_pid(path) {
        Some(pid) => !process_alive(pid),
        None => match fs::metadata(path).and_then(|meta| meta.modified()) {
            Ok(modified) => {
                SystemTime::now()
                    .duration_since(modified)
                    .unwrap_or(LOCK_STALE_MAX_AGE)
                    >= LOCK_STALE_MAX_AGE
            }
            Err(_) => false,
        },
    }
}

fn try_remove_stale_lock(path: &Path) -> bool {
    if !lock_is_stale(path) {
        return false;
    }
    fs::remove_file(path).is_ok()
}

#[derive(Debug)]
struct MigrationLock {
    path: PathBuf,
}

impl Drop for MigrationLock {
    fn drop(&mut self) {
        if let Some(pid) = lock_owner_pid(&self.path) {
            if pid != std::process::id() {
                return;
            }
        }
        let _ = fs::remove_file(&self.path);
    }
}

fn acquire_migration_lock(parent: &Path) -> Result<MigrationLock, String> {
    acquire_migration_lock_with_timeout(parent, LOCK_WAIT_TIMEOUT)
}

fn acquire_migration_lock_with_timeout(
    parent: &Path,
    timeout: Duration,
) -> Result<MigrationLock, String> {
    fs::create_dir_all(parent).map_err(|err| {
        format!(
            "cannot create application data parent {}: {err}",
            parent.display()
        )
    })?;
    let lock_path = parent.join(LOCK_FILE_NAME);
    let deadline = SystemTime::now() + timeout;
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut file) => {
                let _ = write!(
                    file,
                    "pid={}\nstarted_at_ns={}\n",
                    std::process::id(),
                    now_nanos()
                );
                return Ok(MigrationLock { path: lock_path });
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                if try_remove_stale_lock(&lock_path) {
                    continue;
                }
                if SystemTime::now() >= deadline {
                    let owner = lock_owner_pid(&lock_path)
                        .map(|pid| format!("pid {pid}"))
                        .unwrap_or_else(|| "an unknown process".to_string());
                    return Err(format!(
                        "timed out waiting for data migration lock held by {owner} at {}; close the other Music Player process and retry",
                        lock_path.display()
                    ));
                }
                thread::sleep(LOCK_POLL_INTERVAL);
            }
            Err(err) => {
                return Err(format!(
                    "cannot create migration lock {}: {err}",
                    lock_path.display()
                ));
            }
        }
    }
}

fn has_application_entries(dir: &Path) -> io::Result<bool> {
    if !dir.exists() {
        return Ok(false);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|name| RUNTIME_CACHE_ENTRIES.contains(&name))
        {
            continue;
        }
        return Ok(true);
    }
    Ok(false)
}

fn database_is_valid(dir: &Path) -> bool {
    let db_path = dir.join(DATABASE_FILE_NAME);
    db_path.is_file() && library::Library::validate_restorable_database(&db_path).is_ok()
}

/// Remove only disposable WebKit/GTK runtime cache entries from an otherwise
/// empty application data directory so a validated migration can be committed
/// atomically. Refuses to touch any unexpected entry.
fn clear_runtime_cache_entries(data_dir: &Path) -> Result<(), String> {
    for entry in fs::read_dir(data_dir)
        .map_err(|err| format!("cannot inspect {}: {err}", data_dir.display()))?
    {
        let entry = entry.map_err(|err| format!("cannot inspect app data directory: {err}"))?;
        let name = entry.file_name();
        let is_cache = name
            .to_str()
            .is_some_and(|name| RUNTIME_CACHE_ENTRIES.contains(&name));
        if !is_cache {
            return Err(format!(
                "application data directory {} contains unexpected entry {}",
                data_dir.display(),
                name.to_string_lossy()
            ));
        }
        let path = entry.path();
        if entry
            .file_type()
            .map_err(|err| format!("cannot inspect {}: {err}", path.display()))?
            .is_dir()
        {
            fs::remove_dir_all(&path)
                .map_err(|err| format!("cannot remove runtime cache {}: {err}", path.display()))?;
        } else {
            fs::remove_file(&path)
                .map_err(|err| format!("cannot remove runtime cache {}: {err}", path.display()))?;
        }
    }
    Ok(())
}

fn staging_dirs(data_root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    if !data_root.is_dir() {
        return Ok(dirs);
    }
    for entry in fs::read_dir(data_root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with(STAGING_PREFIX) && entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// Remove staging directories left behind by an interrupted migration, but
/// never touch staging belonging to a live process.
fn cleanup_stale_staging(data_root: &Path) -> io::Result<()> {
    for staging in staging_dirs(data_root)? {
        let marker = staging.join(STAGING_MARKER_NAME);
        let Ok(mut file) = File::open(&marker) else {
            continue;
        };
        let mut content = String::new();
        if file.read_to_string(&mut content).is_err() {
            continue;
        }
        let Some(pid) = content
            .lines()
            .find_map(|line| line.strip_prefix("pid="))
            .and_then(|value| value.trim().parse::<u32>().ok())
        else {
            continue;
        };
        if !process_alive(pid) {
            let _ = fs::remove_dir_all(&staging);
        }
    }
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination).map_err(|err| {
        format!(
            "cannot create migration directory {}: {err}",
            destination.display()
        )
    })?;
    for entry in fs::read_dir(source)
        .map_err(|err| format!("cannot read legacy directory {}: {err}", source.display()))?
    {
        let entry = entry.map_err(|err| format!("cannot read legacy directory entry: {err}"))?;
        let src_path = entry.path();
        let dst_path = destination.join(entry.file_name());
        let file_type = entry
            .file_type()
            .map_err(|err| format!("cannot inspect legacy entry {}: {err}", src_path.display()))?;
        if file_type.is_dir() {
            copy_tree(&src_path, &dst_path)?;
            if let Ok(metadata) = fs::metadata(&src_path) {
                let _ = fs::set_permissions(&dst_path, metadata.permissions());
            }
        } else if file_type.is_symlink() {
            #[cfg(unix)]
            {
                let target = fs::read_link(&src_path).map_err(|err| {
                    format!("cannot read legacy symlink {}: {err}", src_path.display())
                })?;
                std::os::unix::fs::symlink(target, &dst_path).map_err(|err| {
                    format!(
                        "cannot recreate legacy symlink {}: {err}",
                        dst_path.display()
                    )
                })?;
            }
            #[cfg(not(unix))]
            {
                fs::copy(&src_path, &dst_path).map_err(|err| {
                    format!("cannot copy legacy entry {}: {err}", src_path.display())
                })?;
            }
        } else if file_type.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|err| {
                format!(
                    "cannot copy legacy file {} to {}: {err}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
        }
    }
    Ok(())
}

fn allocate_staging_dir(data_root: &Path) -> Result<PathBuf, String> {
    for attempt in 0..100u32 {
        let dir = data_root.join(format!(
            "{}{}-{}",
            STAGING_PREFIX,
            std::process::id(),
            now_nanos() + attempt as u128
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "cannot create migration staging directory in {}: {err}",
                    data_root.display()
                ))
            }
        }
    }
    Err("cannot allocate a unique migration staging directory".to_string())
}

fn write_conflict_report(data_dir: &Path, legacy_dir: &Path) -> Result<String, String> {
    fs::create_dir_all(data_dir).map_err(|err| {
        format!(
            "cannot create application data directory {}: {err}",
            data_dir.display()
        )
    })?;
    let report_path = data_dir.join(CONFLICT_REPORT_NAME);
    if !report_path.exists() {
        let content = format!(
            "Music Player detected existing application data in both directories.\n\
             Current directory (in use): {}\n\
             Legacy directory (untouched): {}\n\n\
             No files were merged, overwritten or deleted automatically.\n\
             To recover legacy data safely:\n\
             1. Make a full backup of the current directory.\n\
             2. Compare library.sqlite3, artwork/, and backups/ in both directories.\n\
             3. Copy only the desired legacy files into the current directory.\n\
             4. Launch Music Player and verify the library before removing this notice.\n",
            data_dir.display(),
            legacy_dir.display()
        );
        fs::write(&report_path, content)
            .map_err(|err| format!("cannot write migration diagnostic report: {err}"))?;
    }
    Ok(format!(
        "existing data found in both {} and {}; no data was merged, overwritten or deleted; see {}",
        data_dir.display(),
        legacy_dir.display(),
        report_path.display()
    ))
}

/// Perform the one-time migration, returning a report describing the outcome.
///
/// Never deletes or modifies the legacy directory, never overwrites existing
/// data in the new directory, and validates the SQLite database before and
/// after moving data into place.
fn evaluate_migration(data_dir: &Path, side_effects: bool) -> Result<MigrationReport, String> {
    let Some(parent) = data_dir.parent() else {
        return Ok(MigrationReport {
            outcome: MigrationOutcome::NotNeeded,
            legacy_dir: PathBuf::new(),
            data_dir: data_dir.to_path_buf(),
            diagnostic: None,
        });
    };
    if parent.as_os_str().is_empty() {
        return Ok(MigrationReport {
            outcome: MigrationOutcome::NotNeeded,
            legacy_dir: PathBuf::new(),
            data_dir: data_dir.to_path_buf(),
            diagnostic: None,
        });
    }
    if side_effects {
        let _ = cleanup_stale_staging(parent);
    }

    let Some(legacy_dir) = legacy_data_dir(data_dir) else {
        return Ok(MigrationReport {
            outcome: MigrationOutcome::NotNeeded,
            legacy_dir: PathBuf::new(),
            data_dir: data_dir.to_path_buf(),
            diagnostic: None,
        });
    };
    if !legacy_dir.is_dir() || !has_any_entries(&legacy_dir).unwrap_or(false) {
        return Ok(MigrationReport {
            outcome: MigrationOutcome::NotNeeded,
            legacy_dir,
            data_dir: data_dir.to_path_buf(),
            diagnostic: None,
        });
    }

    let migrated_before = data_dir.join(MIGRATION_MARKER_NAME).is_file();
    let new_dir_has_data = has_application_entries(data_dir)
        .map_err(|err| format!("cannot inspect {}: {err}", data_dir.display()))?;

    if migrated_before && database_is_valid(data_dir) {
        return Ok(MigrationReport {
            outcome: MigrationOutcome::AlreadyMigrated,
            legacy_dir,
            data_dir: data_dir.to_path_buf(),
            diagnostic: None,
        });
    }

    if new_dir_has_data {
        let diagnostic = if side_effects {
            write_conflict_report(data_dir, &legacy_dir)?
        } else {
            format!(
                "existing data found in both {} and {}; no data was merged, overwritten or deleted",
                data_dir.display(),
                legacy_dir.display()
            )
        };
        return Ok(MigrationReport {
            outcome: MigrationOutcome::Conflict,
            legacy_dir,
            data_dir: data_dir.to_path_buf(),
            diagnostic: Some(diagnostic),
        });
    }

    Ok(MigrationReport {
        outcome: MigrationOutcome::NotNeeded,
        legacy_dir,
        data_dir: data_dir.to_path_buf(),
        diagnostic: Some("migration-needed".to_string()),
    })
}

fn perform_migration_locked(data_dir: &Path, legacy_dir: &Path) -> Result<MigrationReport, String> {
    let Some(parent) = data_dir.parent() else {
        return Err("cannot determine application data parent directory".to_string());
    };
    let legacy_db = legacy_dir.join(DATABASE_FILE_NAME);
    library::Library::validate_restorable_database(&legacy_db).map_err(|err| {
        format!(
            "legacy application database failed validation ({err}); migration aborted without changing either directory"
        )
    })?;

    fs::create_dir_all(parent).map_err(|err| {
        format!(
            "cannot create application data parent {}: {err}",
            parent.display()
        )
    })?;
    let staging = allocate_staging_dir(parent)?;
    let result = (|| -> Result<(), String> {
        let marker = staging.join(STAGING_MARKER_NAME);
        File::create(&marker)
            .and_then(|mut file| write!(file, "pid={}\n", std::process::id()))
            .map_err(|err| format!("cannot write migration staging marker: {err}"))?;
        copy_tree(legacy_dir, &staging)?;
        library::Library::validate_restorable_database(&staging.join(DATABASE_FILE_NAME))
            .map_err(|err| format!("staged legacy database failed integrity check: {err}"))?;
        File::create(staging.join(MIGRATION_MARKER_NAME))
            .and_then(|mut file| write!(file, "migrated\n{}\n", now_nanos()))
            .map_err(|err| format!("cannot write migration marker: {err}"))?;
        if data_dir.exists() {
            clear_runtime_cache_entries(data_dir)?;
            fs::remove_dir(data_dir).map_err(|err| {
                format!(
                    "cannot clear application data directory {}: {err}",
                    data_dir.display()
                )
            })?;
        }
        fs::rename(&staging, data_dir).map_err(|err| {
            format!(
                "cannot move migrated data into {}: {err}",
                data_dir.display()
            )
        })?;
        library::Library::validate_restorable_database(&data_dir.join(DATABASE_FILE_NAME))
            .map_err(|err| format!("migrated database failed integrity check: {err}"))?;
        let _ = fs::remove_file(data_dir.join(STAGING_MARKER_NAME));
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result?;

    Ok(MigrationReport {
        outcome: MigrationOutcome::Migrated,
        legacy_dir: legacy_dir.to_path_buf(),
        data_dir: data_dir.to_path_buf(),
        diagnostic: Some(format!(
            "migrated existing user data from {} to {}",
            legacy_dir.display(),
            data_dir.display()
        )),
    })
}

pub fn prepare_app_data(data_dir: &Path) -> Result<MigrationReport, String> {
    let initial = evaluate_migration(data_dir, false)?;
    let needs_lock = initial.diagnostic.as_deref() == Some("migration-needed")
        || initial.outcome == MigrationOutcome::Conflict;
    if !needs_lock {
        return Ok(initial);
    }

    let Some(parent) = data_dir.parent() else {
        return Ok(initial);
    };
    let _lock = acquire_migration_lock(parent)?;

    // Re-check after lock acquisition to avoid TOCTOU races between processes.
    let locked = evaluate_migration(data_dir, true)?;
    let needs_migration = locked.diagnostic.as_deref() == Some("migration-needed");
    if !needs_migration {
        return Ok(locked);
    }

    perform_migration_locked(data_dir, &locked.legacy_dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn fixture_root(name: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "music-player-migration-{}-{}-{id}",
            std::process::id(),
            name
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn create_valid_database(path: &Path, folder: &str, playlist: &str, setting: &str) {
        use rusqlite::Connection;
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE folders (id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL UNIQUE, added_at INTEGER NOT NULL);
             CREATE TABLE tracks (id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL UNIQUE, file_name TEXT NOT NULL, format TEXT NOT NULL, duration_ms INTEGER, size_bytes INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE folder_tracks (folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE, track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE, PRIMARY KEY (folder_id, track_id));
             CREATE TABLE playlists (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE playlist_tracks (playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE, track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE, position INTEGER NOT NULL, PRIMARY KEY (playlist_id, track_id));
             CREATE TABLE queue_entries (id INTEGER PRIMARY KEY AUTOINCREMENT, track_id INTEGER NOT NULL, position INTEGER NOT NULL);
             CREATE TABLE player_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE user_lyrics (track_id INTEGER PRIMARY KEY, text TEXT NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE lyrics_sync_offsets (track_id INTEGER PRIMARY KEY, offset_ms INTEGER NOT NULL);
             PRAGMA user_version = 4;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO folders (path, added_at) VALUES (?1, 1)",
            [folder],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO playlists (name, created_at, updated_at) VALUES (?1, 1, 1)",
            [playlist],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO player_settings (key, value) VALUES ('volume', ?1)",
            [setting],
        )
        .unwrap();
        conn.close().unwrap();
    }

    fn populate_legacy(legacy: &Path) -> Vec<(String, Vec<u8>)> {
        fs::create_dir_all(legacy.join("artwork")).unwrap();
        fs::create_dir_all(legacy.join("backups")).unwrap();
        create_valid_database(
            &legacy.join(DATABASE_FILE_NAME),
            "/music/legacy",
            "Legacy Favorites",
            "0.72",
        );
        let artwork = b"legacy-artwork-bytes";
        fs::write(legacy.join("artwork/album.png"), artwork).unwrap();
        let backup = b"MMPBACKUP-legacy-fixture";
        fs::write(legacy.join("backups/old.mmpbackup"), backup).unwrap();
        fs::write(legacy.join(".hidden-state"), b"hidden\n").unwrap();
        vec![
            ("artwork/album.png".into(), artwork.to_vec()),
            ("backups/old.mmpbackup".into(), backup.to_vec()),
            (".hidden-state".into(), b"hidden\n".to_vec()),
        ]
    }

    fn assert_database_contents(db: &Path, folder: &str, playlist: &str, setting: &str) {
        use rusqlite::Connection;
        library::Library::validate_restorable_database(db).unwrap();
        let conn = Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .unwrap();
        let actual_folder: String = conn
            .query_row("SELECT path FROM folders", [], |row| row.get(0))
            .unwrap();
        let actual_playlist: String = conn
            .query_row("SELECT name FROM playlists", [], |row| row.get(0))
            .unwrap();
        let actual_setting: String = conn
            .query_row(
                "SELECT value FROM player_settings WHERE key = 'volume'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(actual_folder, folder);
        assert_eq!(actual_playlist, playlist);
        assert_eq!(actual_setting, setting);
    }

    #[test]
    fn migrates_legacy_data_without_touching_legacy_directory() {
        let root = fixture_root("migrate");
        let legacy = root.join(LEGACY_APP_IDENTIFIER);
        let new_dir = root.join("com.ts.music-player");
        let files = populate_legacy(&legacy);
        let legacy_db_bytes = fs::read(legacy.join(DATABASE_FILE_NAME)).unwrap();

        let report = prepare_app_data(&new_dir).unwrap();
        assert_eq!(report.outcome, MigrationOutcome::Migrated);
        assert!(legacy.is_dir());
        assert_eq!(
            fs::read(legacy.join(DATABASE_FILE_NAME)).unwrap(),
            legacy_db_bytes
        );
        assert!(new_dir.join(MIGRATION_MARKER_NAME).is_file());
        assert_eq!(
            fs::read(new_dir.join(".hidden-state")).unwrap(),
            b"hidden\n"
        );
        for (name, bytes) in files {
            assert_eq!(fs::read(new_dir.join(&name)).unwrap(), bytes, "{name}");
        }
        assert_database_contents(
            &new_dir.join(DATABASE_FILE_NAME),
            "/music/legacy",
            "Legacy Favorites",
            "0.72",
        );

        // Restart: idempotent, no duplication and legacy stays intact.
        let second = prepare_app_data(&new_dir).unwrap();
        assert_eq!(second.outcome, MigrationOutcome::AlreadyMigrated);
        assert_eq!(
            fs::read(new_dir.join(DATABASE_FILE_NAME)).unwrap(),
            legacy_db_bytes
        );
        assert_eq!(
            fs::read(legacy.join(DATABASE_FILE_NAME)).unwrap(),
            legacy_db_bytes
        );
        assert_database_contents(
            &new_dir.join(DATABASE_FILE_NAME),
            "/music/legacy",
            "Legacy Favorites",
            "0.72",
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn protects_existing_new_directory_and_writes_diagnostic() {
        let root = fixture_root("conflict");
        let legacy = root.join(LEGACY_APP_IDENTIFIER);
        let new_dir = root.join("com.ts.music-player");
        populate_legacy(&legacy);
        fs::create_dir_all(new_dir.join("artwork")).unwrap();
        create_valid_database(
            &new_dir.join(DATABASE_FILE_NAME),
            "/music/current",
            "Current Playlist",
            "0.44",
        );
        fs::write(new_dir.join("artwork/current.png"), b"current-art").unwrap();
        let current_db = fs::read(new_dir.join(DATABASE_FILE_NAME)).unwrap();
        let legacy_db = fs::read(legacy.join(DATABASE_FILE_NAME)).unwrap();

        let report = prepare_app_data(&new_dir).unwrap();
        assert_eq!(report.outcome, MigrationOutcome::Conflict);
        assert!(report.diagnostic.unwrap().contains("no data was merged"));
        assert!(new_dir.join(CONFLICT_REPORT_NAME).is_file());
        assert_eq!(
            fs::read(new_dir.join(DATABASE_FILE_NAME)).unwrap(),
            current_db
        );
        assert_eq!(
            fs::read(new_dir.join("artwork/current.png")).unwrap(),
            b"current-art"
        );
        assert_eq!(
            fs::read(legacy.join(DATABASE_FILE_NAME)).unwrap(),
            legacy_db
        );
        assert_database_contents(
            &new_dir.join(DATABASE_FILE_NAME),
            "/music/current",
            "Current Playlist",
            "0.44",
        );
        assert!(!new_dir.join("artwork/album.png").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn cleans_interrupted_staging_and_completes_migration() {
        let root = fixture_root("interrupted");
        let legacy = root.join(LEGACY_APP_IDENTIFIER);
        let new_dir = root.join("com.ts.music-player");
        populate_legacy(&legacy);

        let stale = root.join(format!("{STAGING_PREFIX}4242-999"));
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join(STAGING_MARKER_NAME), "pid=999999\n").unwrap();
        fs::write(stale.join("partial.txt"), b"interrupted").unwrap();

        // Empty new directory left by an interrupted migration.
        fs::create_dir_all(&new_dir).unwrap();
        let report = prepare_app_data(&new_dir).unwrap();
        assert_eq!(report.outcome, MigrationOutcome::Migrated);
        assert!(!stale.exists());
        assert_eq!(staging_dirs(&root).unwrap().len(), 0); // staging was committed atomically
        assert_eq!(
            fs::read(new_dir.join(".hidden-state")).unwrap(),
            b"hidden\n"
        );
        assert_database_contents(
            &new_dir.join(DATABASE_FILE_NAME),
            "/music/legacy",
            "Legacy Favorites",
            "0.72",
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn runtime_cache_entries_do_not_block_migration() {
        let root = fixture_root("runtime-cache");
        let legacy = root.join(LEGACY_APP_IDENTIFIER);
        let new_dir = root.join("com.ts.music-player");
        populate_legacy(&legacy);
        for name in RUNTIME_CACHE_ENTRIES {
            if *name == "hsts-storage.sqlite" {
                fs::write(new_dir.join(name), b"cache").unwrap();
            } else {
                fs::create_dir_all(new_dir.join(name)).unwrap();
            }
        }

        let report = prepare_app_data(&new_dir).unwrap();
        assert_eq!(report.outcome, MigrationOutcome::Migrated);
        assert!(!new_dir.join(CONFLICT_REPORT_NAME).exists());
        assert!(legacy.is_dir());
        assert_database_contents(
            &new_dir.join(DATABASE_FILE_NAME),
            "/music/legacy",
            "Legacy Favorites",
            "0.72",
        );
        assert_eq!(
            fs::read(new_dir.join("artwork/album.png")).unwrap(),
            b"legacy-artwork-bytes"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn aborts_safely_on_corrupt_legacy_database() {
        let root = fixture_root("corrupt");
        let legacy = root.join(LEGACY_APP_IDENTIFIER);
        let new_dir = root.join("com.ts.music-player");
        fs::create_dir_all(legacy.join("artwork")).unwrap();
        fs::write(legacy.join(DATABASE_FILE_NAME), b"not a sqlite database").unwrap();
        fs::write(legacy.join("artwork/keep.txt"), b"keep").unwrap();

        let error = prepare_app_data(&new_dir).unwrap_err();
        assert!(error.contains("failed validation"));
        assert!(!new_dir.exists());
        assert_eq!(fs::read(legacy.join("artwork/keep.txt")).unwrap(), b"keep");
        assert_eq!(staging_dirs(&root).unwrap().len(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn aborts_safely_when_legacy_database_is_missing() {
        let root = fixture_root("missing-db");
        let legacy = root.join(LEGACY_APP_IDENTIFIER);
        let new_dir = root.join("com.ts.music-player");
        fs::create_dir_all(&legacy.join("artwork")).unwrap();
        fs::write(legacy.join("artwork/keep.txt"), b"keep").unwrap();

        let error = prepare_app_data(&new_dir).unwrap_err();
        assert!(error.contains("failed validation"));
        assert!(!new_dir.exists());
        assert_eq!(fs::read(legacy.join("artwork/keep.txt")).unwrap(), b"keep");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn lock_acquire_release_and_stale_lock_recovery() {
        let root = fixture_root("lock");
        {
            let lock = acquire_migration_lock(&root).unwrap();
            assert!(root.join(LOCK_FILE_NAME).is_file());
            let owner = lock_owner_pid(&lock.path).unwrap();
            assert_eq!(owner, std::process::id());
        }
        assert!(!root.join(LOCK_FILE_NAME).exists(), "lock released on drop");

        // Simulate dead holder.
        let stale = root.join(LOCK_FILE_NAME);
        fs::write(&stale, "pid=999999\nstarted_at_ns=1\n").unwrap();
        let lock = acquire_migration_lock(&root).unwrap();
        assert_eq!(lock_owner_pid(&lock.path), Some(std::process::id()));
        drop(lock);
        assert!(!root.join(LOCK_FILE_NAME).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn live_lock_holder_returns_clear_timeout_error() {
        let root = fixture_root("lock-timeout");
        let _lock = acquire_migration_lock(&root).unwrap();
        let error =
            acquire_migration_lock_with_timeout(&root, Duration::from_millis(250)).unwrap_err();
        assert!(
            error.contains("timed out waiting for data migration lock"),
            "{error}"
        );
        assert!(
            error.contains("close the other Music Player process"),
            "{error}"
        );
        assert!(root.join(LOCK_FILE_NAME).exists());
        drop(_lock);
        assert!(!root.join(LOCK_FILE_NAME).exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_migration_attempts_are_safe_and_idempotent() {
        use std::sync::Arc;
        use std::sync::Barrier;
        use std::thread;

        let root = fixture_root("concurrent");
        let legacy = root.join(LEGACY_APP_IDENTIFIER);
        let new_dir = root.join("com.ts.music-player");
        let files = populate_legacy(&legacy);
        let legacy_db_bytes = fs::read(legacy.join(DATABASE_FILE_NAME)).unwrap();
        let barrier = Arc::new(Barrier::new(5));
        let mut handles = Vec::new();
        for _ in 0..5 {
            let b = barrier.clone();
            let dir = new_dir.clone();
            handles.push(thread::spawn(move || {
                b.wait();
                prepare_app_data(&dir)
            }));
        }
        let mut migrated = 0;
        for handle in handles {
            let report = handle.join().unwrap().unwrap();
            match report.outcome {
                MigrationOutcome::Migrated | MigrationOutcome::AlreadyMigrated => migrated += 1,
                other => panic!("unexpected outcome: {other:?}"),
            }
        }
        assert_eq!(migrated, 5);
        for (name, bytes) in files {
            assert_eq!(fs::read(new_dir.join(&name)).unwrap(), bytes, "{name}");
        }
        assert_database_contents(
            &new_dir.join(DATABASE_FILE_NAME),
            "/music/legacy",
            "Legacy Favorites",
            "0.72",
        );
        assert_eq!(
            fs::read(legacy.join(DATABASE_FILE_NAME)).unwrap(),
            legacy_db_bytes
        );
        assert!(!root.join(LOCK_FILE_NAME).exists());
        assert_eq!(staging_dirs(&root).unwrap().len(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn migration_succeeds_after_previous_lock_holder_exits() {
        let root = fixture_root("after-exit");
        let legacy = root.join(LEGACY_APP_IDENTIFIER);
        let new_dir = root.join("com.ts.music-player");
        populate_legacy(&legacy);

        // Simulate a terminated process that left a lock file behind.
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let lock_path = root.join(LOCK_FILE_NAME);
        fs::write(&lock_path, format!("pid={}\nstarted_at_ns=1\n", child.id())).unwrap();
        let _ = child.kill();
        let _ = child.wait();

        let report = prepare_app_data(&new_dir).unwrap();
        assert_eq!(report.outcome, MigrationOutcome::Migrated);
        assert_database_contents(
            &new_dir.join(DATABASE_FILE_NAME),
            "/music/legacy",
            "Legacy Favorites",
            "0.72",
        );
        assert!(!lock_path.exists());
        let _ = fs::remove_dir_all(root);
    }
}
