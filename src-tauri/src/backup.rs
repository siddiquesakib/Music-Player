use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::library::Library;

const BACKUP_MAGIC: &[u8; 9] = b"MMPBACKUP";
const BACKUP_FORMAT_NAME: &str = "music-player-backup";
// Isolated backward-compatibility constant: backups created by earlier
// releases carry this format name in their manifest. New backups always use
// BACKUP_FORMAT_NAME; older valid backups remain restorable.
const LEGACY_BACKUP_FORMAT_NAME: &str = "my-music-player-backup";
const BACKUP_FORMAT_VERSION: u32 = 1;
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BACKUP_ENTRIES: usize = 100_000;
const DATABASE_ENTRY_PATH: &str = "database/library.sqlite3";
const ARTWORK_PREFIX: &str = "artwork/";
const MAX_ARTWORK_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DATABASE_ENTRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_TOTAL_ENTRY_BYTES: u64 = 8 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupManifest {
    format: String,
    version: u32,
    created_at_ms: u64,
    app_version: String,
    entries: Vec<BackupEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupEntry {
    kind: String,
    path: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupReport {
    pub path: String,
    pub file_name: String,
    pub created_at_ms: u64,
    pub format_version: u32,
    pub database_bytes: u64,
    pub artwork_count: usize,
    pub artwork_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInfo {
    pub path: String,
    pub file_name: String,
    pub created_at_ms: u64,
    pub app_version: String,
    pub format_version: u32,
    pub database_bytes: u64,
    pub artwork_count: usize,
    pub artwork_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreReport {
    pub restored_file_name: String,
    pub safety_backup_file_name: String,
    pub safety_backup_path: String,
    pub database_bytes: u64,
    pub artwork_count: usize,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn is_safe_file_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 200
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return false;
    }
    if let Some(parent) = Path::new(name).parent() {
        if !parent.as_os_str().is_empty() {
            return false;
        }
    }
    true
}

fn sha256_file(path: &Path) -> Result<(u64, String), String> {
    let mut file =
        File::open(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size = size
            .checked_add(read as u64)
            .ok_or_else(|| "file is too large to back up".to_string())?;
    }
    Ok((size, format!("{:x}", hasher.finalize())))
}

fn collect_artwork_entries(
    artwork_dir: &Path,
) -> Result<Vec<(String, PathBuf, u64, String)>, String> {
    let mut entries = Vec::new();
    if !artwork_dir.exists() {
        return Ok(entries);
    }
    if !artwork_dir.is_dir() {
        return Err("managed artwork path is not a directory".to_string());
    }
    let read_dir = fs::read_dir(artwork_dir)
        .map_err(|err| format!("cannot read managed artwork directory: {err}"))?;
    for entry in read_dir {
        let entry = entry.map_err(|err| format!("cannot read artwork entry: {err}"))?;
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !is_safe_file_name(name) {
            return Err(format!("unsafe artwork file name: {name}"));
        }
        let (size, sha256) = sha256_file(&path)?;
        entries.push((name.to_string(), path, size, sha256));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn is_supported_backup_format(format: &str) -> bool {
    format == BACKUP_FORMAT_NAME || format == LEGACY_BACKUP_FORMAT_NAME
}

fn validate_manifest(
    manifest: &BackupManifest,
    file_len: u64,
    entries_offset: u64,
) -> Result<(), String> {
    if !is_supported_backup_format(&manifest.format) {
        return Err("file is not a Music Player backup".to_string());
    }
    if manifest.version != BACKUP_FORMAT_VERSION {
        return Err(format!(
            "unsupported backup format version {} (expected {BACKUP_FORMAT_VERSION})",
            manifest.version
        ));
    }
    if manifest.app_version.chars().count() > 64 {
        return Err("backup manifest app version is invalid".to_string());
    }
    if manifest.entries.is_empty() || manifest.entries.len() > MAX_BACKUP_ENTRIES {
        return Err("backup manifest has an invalid entry count".to_string());
    }
    let mut database_entries = 0usize;
    let mut seen_paths = std::collections::BTreeSet::new();
    let mut total_size = 0u64;
    for entry in &manifest.entries {
        if !seen_paths.insert(entry.path.clone()) {
            return Err("backup manifest contains duplicate entries".to_string());
        }
        if entry.sha256.len() != 64 || !entry.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("backup manifest contains an invalid checksum".to_string());
        }
        match entry.kind.as_str() {
            "database" => {
                database_entries += 1;
                if entry.path != DATABASE_ENTRY_PATH || entry.size == 0 {
                    return Err("backup manifest has an invalid database entry".to_string());
                }
                if entry.size > MAX_DATABASE_ENTRY_BYTES {
                    return Err("backup database entry exceeds the supported size".to_string());
                }
            }
            "artwork" => {
                if entry.size > MAX_ARTWORK_ENTRY_BYTES {
                    return Err("backup artwork entry exceeds the supported size".to_string());
                }
                let Some(name) = entry.path.strip_prefix(ARTWORK_PREFIX) else {
                    return Err("backup manifest has an unsafe artwork path".to_string());
                };
                if !is_safe_file_name(name) {
                    return Err("backup manifest has an unsafe artwork path".to_string());
                }
            }
            _ => return Err("backup manifest contains an unknown entry kind".to_string()),
        }
        total_size = total_size
            .checked_add(entry.size)
            .ok_or_else(|| "backup manifest total size overflowed".to_string())?;
        if total_size > MAX_TOTAL_ENTRY_BYTES {
            return Err("backup manifest total size exceeds the supported limit".to_string());
        }
    }
    if database_entries != 1 {
        return Err("backup must contain exactly one database entry".to_string());
    }
    let expected_file_len = entries_offset
        .checked_add(total_size)
        .ok_or_else(|| "backup file length overflowed".to_string())?;
    if expected_file_len != file_len {
        return Err("backup file is truncated or has unexpected trailing data".to_string());
    }
    Ok(())
}

fn write_backup_archive(
    destination: &Path,
    database_source: &Path,
    artwork_dir: &Path,
    app_version: &str,
) -> Result<BackupReport, String> {
    write_backup_archive_with_format(
        destination,
        database_source,
        artwork_dir,
        app_version,
        BACKUP_FORMAT_NAME,
    )
}

fn write_backup_archive_with_format(
    destination: &Path,
    database_source: &Path,
    artwork_dir: &Path,
    app_version: &str,
    format_name: &str,
) -> Result<BackupReport, String> {
    let (database_size, database_hash) = sha256_file(database_source)?;
    if database_size == 0 {
        return Err("cannot create a backup from an empty database".to_string());
    }
    let mut entries = vec![(
        "database".to_string(),
        DATABASE_ENTRY_PATH.to_string(),
        database_source.to_path_buf(),
        database_size,
        database_hash,
    )];
    let artwork_files = collect_artwork_entries(artwork_dir)?;
    let artwork_count = artwork_files.len();
    let artwork_bytes = artwork_files
        .iter()
        .try_fold(0u64, |sum, item| sum.checked_add(item.2))
        .ok_or_else(|| "managed artwork size overflowed".to_string())?;
    for (name, path, size, sha256) in artwork_files {
        entries.push((
            "artwork".to_string(),
            format!("{ARTWORK_PREFIX}{name}"),
            path,
            size,
            sha256,
        ));
    }

    let created_at_ms = now_ms();
    let manifest = BackupManifest {
        format: format_name.to_string(),
        version: BACKUP_FORMAT_VERSION,
        created_at_ms,
        app_version: app_version.to_string(),
        entries: entries
            .iter()
            .map(|(kind, path, _, size, sha256)| BackupEntry {
                kind: kind.clone(),
                path: path.clone(),
                size: *size,
                sha256: sha256.clone(),
            })
            .collect(),
    };
    let manifest_bytes = serde_json::to_vec(&manifest)
        .map_err(|err| format!("cannot encode backup manifest: {err}"))?;
    if manifest_bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("backup manifest is too large".to_string());
    }

    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create backup destination directory: {err}"))?;
        }
    }
    let partial = destination.with_file_name(format!(
        "{}.partial-{}-{}",
        destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("backup.mmpbackup"),
        std::process::id(),
        now_nanos()
    ));
    let result = (|| -> Result<(), String> {
        let mut output =
            File::create(&partial).map_err(|err| format!("cannot create backup file: {err}"))?;
        output
            .write_all(BACKUP_MAGIC)
            .map_err(|err| format!("cannot write backup header: {err}"))?;
        output
            .write_all(&BACKUP_FORMAT_VERSION.to_le_bytes())
            .map_err(|err| format!("cannot write backup header: {err}"))?;
        output
            .write_all(&(manifest_bytes.len() as u64).to_le_bytes())
            .map_err(|err| format!("cannot write backup header: {err}"))?;
        output
            .write_all(&manifest_bytes)
            .map_err(|err| format!("cannot write backup manifest: {err}"))?;
        let mut buffer = vec![0u8; 64 * 1024];
        for (_, _, path, expected_size, expected_hash) in &entries {
            let mut input = File::open(path)
                .map_err(|err| format!("cannot read backup source {}: {err}", path.display()))?;
            let mut hasher = Sha256::new();
            let mut copied = 0u64;
            loop {
                let read = input
                    .read(&mut buffer)
                    .map_err(|err| format!("cannot copy backup data: {err}"))?;
                if read == 0 {
                    break;
                }
                output
                    .write_all(&buffer[..read])
                    .map_err(|err| format!("cannot copy backup data: {err}"))?;
                hasher.update(&buffer[..read]);
                copied = copied
                    .checked_add(read as u64)
                    .ok_or_else(|| "backup source size overflowed".to_string())?;
                if copied > *expected_size {
                    return Err(
                        "backup source changed while the backup was being written".to_string()
                    );
                }
            }
            let actual_hash = format!("{:x}", hasher.finalize());
            if copied != *expected_size || actual_hash != *expected_hash {
                return Err("backup source changed while the backup was being written".to_string());
            }
        }
        output
            .sync_all()
            .map_err(|err| format!("cannot flush backup file: {err}"))?;
        drop(output);
        fs::rename(&partial, destination)
            .map_err(|err| format!("cannot finalize backup file: {err}"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result?;

    Ok(BackupReport {
        path: destination.to_string_lossy().into_owned(),
        file_name: destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("backup.mmpbackup")
            .to_string(),
        created_at_ms,
        format_version: BACKUP_FORMAT_VERSION,
        database_bytes: database_size,
        artwork_count,
        artwork_bytes,
    })
}

fn read_manifest_from(file: &mut File) -> Result<(BackupManifest, u64, u64), String> {
    let file_len = file
        .metadata()
        .map_err(|err| format!("cannot inspect backup file: {err}"))?
        .len();
    let mut magic = [0u8; 9];
    file.read_exact(&mut magic)
        .map_err(|_| "backup file is too short or incomplete".to_string())?;
    if &magic != BACKUP_MAGIC {
        return Err("file is not a Music Player backup".to_string());
    }
    let mut version_bytes = [0u8; 4];
    file.read_exact(&mut version_bytes)
        .map_err(|_| "backup file header is incomplete".to_string())?;
    let version = u32::from_le_bytes(version_bytes);
    if version != BACKUP_FORMAT_VERSION {
        return Err(format!(
            "unsupported backup file version {version} (expected {BACKUP_FORMAT_VERSION})"
        ));
    }
    let mut manifest_len_bytes = [0u8; 8];
    file.read_exact(&mut manifest_len_bytes)
        .map_err(|_| "backup file header is incomplete".to_string())?;
    let manifest_len = u64::from_le_bytes(manifest_len_bytes);
    if manifest_len == 0 || manifest_len > MAX_MANIFEST_BYTES {
        return Err("backup manifest size is invalid".to_string());
    }
    let mut manifest_bytes = vec![0u8; manifest_len as usize];
    file.read_exact(&mut manifest_bytes)
        .map_err(|_| "backup manifest is truncated".to_string())?;
    let manifest: BackupManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|err| format!("backup manifest is invalid: {err}"))?;
    let entries_offset = 9u64 + 4 + 8 + manifest_len;
    validate_manifest(&manifest, file_len, entries_offset)?;
    Ok((manifest, entries_offset, file_len))
}

fn open_backup(path: &Path) -> Result<(File, BackupManifest, u64), String> {
    let mut file = File::open(path).map_err(|err| format!("cannot open backup file: {err}"))?;
    let (manifest, entries_offset, _) = read_manifest_from(&mut file)?;
    Ok((file, manifest, entries_offset))
}

fn copy_verified_entry<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    expected_size: u64,
    expected_hash: &str,
) -> Result<(), String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut remaining = expected_size;
    while remaining > 0 {
        let to_read = remaining.min(buffer.len() as u64) as usize;
        let read = reader
            .read(&mut buffer[..to_read])
            .map_err(|err| format!("cannot read backup data: {err}"))?;
        if read == 0 {
            return Err("backup entry is truncated".to_string());
        }
        hasher.update(&buffer[..read]);
        writer
            .write_all(&buffer[..read])
            .map_err(|err| format!("cannot write restored data: {err}"))?;
        remaining -= read as u64;
    }
    let actual = format!("{:x}", hasher.finalize());
    if actual != expected_hash.to_lowercase() {
        return Err("backup entry checksum verification failed".to_string());
    }
    Ok(())
}

pub fn inspect_backup(path: &Path) -> Result<BackupInfo, String> {
    let (mut file, manifest, _) = open_backup(path)?;
    let mut database_bytes = 0u64;
    let mut artwork_bytes = 0u64;
    let mut artwork_count = 0usize;
    for entry in &manifest.entries {
        copy_verified_entry(&mut file, &mut io::sink(), entry.size, &entry.sha256)?;
        if entry.kind == "database" {
            database_bytes = entry.size;
        } else {
            artwork_count += 1;
            artwork_bytes = artwork_bytes.saturating_add(entry.size);
        }
    }
    Ok(BackupInfo {
        path: path.to_string_lossy().into_owned(),
        file_name: path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("backup.mmpbackup")
            .to_string(),
        created_at_ms: manifest.created_at_ms,
        app_version: manifest.app_version,
        format_version: manifest.version,
        database_bytes,
        artwork_count,
        artwork_bytes,
    })
}

fn extract_backup(path: &Path, staging_root: &Path) -> Result<(u64, usize), String> {
    let (mut file, manifest, _) = open_backup(path)?;
    let database_path = staging_root.join("library.sqlite3");
    let artwork_dir = staging_root.join("artwork");
    fs::create_dir_all(&artwork_dir)
        .map_err(|err| format!("cannot create restore staging directory: {err}"))?;
    let mut database_bytes = 0u64;
    let mut artwork_count = 0usize;
    for entry in &manifest.entries {
        let destination = if entry.kind == "database" {
            database_bytes = entry.size;
            database_path.clone()
        } else {
            let name = entry
                .path
                .strip_prefix(ARTWORK_PREFIX)
                .ok_or_else(|| "unsafe artwork path in backup".to_string())?;
            if !is_safe_file_name(name) {
                return Err("unsafe artwork path in backup".to_string());
            }
            artwork_count += 1;
            artwork_dir.join(name)
        };
        let mut output = File::create(&destination)
            .map_err(|err| format!("cannot create restored file: {err}"))?;
        copy_verified_entry(&mut file, &mut output, entry.size, &entry.sha256)?;
        output
            .sync_all()
            .map_err(|err| format!("cannot flush restored file: {err}"))?;
    }
    Ok((database_bytes, artwork_count))
}

fn unique_staging_dir(library: &Library) -> Result<PathBuf, String> {
    let base = library.data_dir();
    for attempt in 0..100u32 {
        let dir = base.join(format!(
            "restore-staging-{}-{}-{attempt}",
            std::process::id(),
            now_nanos()
        ));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("cannot create restore staging directory: {err}")),
        }
    }
    Err("cannot allocate a unique restore staging directory".to_string())
}

pub fn create_backup(
    library: &Library,
    destination: &Path,
    app_version: &str,
) -> Result<BackupReport, String> {
    if library.is_scanning() {
        return Err("cannot create a backup while a library scan is in progress".to_string());
    }
    let snapshot = library.data_dir().join(format!(
        ".database-snapshot-{}-{}.tmp",
        std::process::id(),
        now_nanos()
    ));
    let result = (|| {
        library.create_database_snapshot(&snapshot)?;
        write_backup_archive(destination, &snapshot, library.artwork_dir(), app_version)
    })();
    let _ = fs::remove_file(&snapshot);
    result
}

pub fn restore_backup(
    library: &Library,
    backup_path: &Path,
    app_version: &str,
) -> Result<RestoreReport, String> {
    if library.is_scanning() {
        return Err("cannot restore a backup while a library scan is in progress".to_string());
    }
    let staging = unique_staging_dir(library)?;
    let result = (|| -> Result<RestoreReport, String> {
        let (database_bytes, artwork_count) = extract_backup(backup_path, &staging)?;
        let staged_database = staging.join("library.sqlite3");
        let staged_artwork = staging.join("artwork");
        Library::validate_restorable_database(&staged_database)?;

        let backups_dir = library.data_dir().join("backups");
        fs::create_dir_all(&backups_dir)
            .map_err(|err| format!("cannot create safety backup directory: {err}"))?;
        let safety_name = format!("pre-restore-{}.mmpbackup", now_nanos());
        let safety_path = backups_dir.join(&safety_name);
        create_backup(library, &safety_path, app_version)?;

        library.apply_backup_restore(&staged_database, &staged_artwork)?;
        Ok(RestoreReport {
            restored_file_name: backup_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("backup.mmpbackup")
                .to_string(),
            safety_backup_file_name: safety_name,
            safety_backup_path: safety_path.to_string_lossy().into_owned(),
            database_bytes,
            artwork_count,
        })
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "music-player-backup-{}-{name}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_archive_with_entries(
        dest: &Path,
        entries: &[(String, String, Vec<u8>)],
        version: u32,
        format: &str,
        manifest_override: Option<Vec<BackupEntry>>,
    ) -> Result<(), String> {
        let mut manifest_entries = Vec::new();
        for (kind, path, bytes) in entries {
            let mut hasher = Sha256::new();
            hasher.update(bytes);
            manifest_entries.push(BackupEntry {
                kind: kind.clone(),
                path: path.clone(),
                size: bytes.len() as u64,
                sha256: format!("{:x}", hasher.finalize()),
            });
        }
        let manifest = BackupManifest {
            format: format.to_string(),
            version,
            created_at_ms: now_ms(),
            app_version: "test".to_string(),
            entries: manifest_override.unwrap_or(manifest_entries),
        };
        let json = serde_json::to_vec(&manifest).unwrap();
        let mut file = File::create(dest).unwrap();
        file.write_all(BACKUP_MAGIC).unwrap();
        file.write_all(&BACKUP_FORMAT_VERSION.to_le_bytes())
            .unwrap();
        file.write_all(&(json.len() as u64).to_le_bytes()).unwrap();
        file.write_all(&json).unwrap();
        for (_, _, bytes) in entries {
            file.write_all(bytes).unwrap();
        }
        Ok(())
    }

    #[test]
    fn backup_archive_round_trip_and_validation() {
        let dir = temp_dir("archive");
        let database = dir.join("source.sqlite3");
        fs::write(&database, b"synthetic database snapshot").unwrap();
        let artwork = dir.join("artwork");
        fs::create_dir_all(&artwork).unwrap();
        fs::write(artwork.join("a.png"), b"png-a").unwrap();
        fs::write(artwork.join("b.jpg"), b"jpg-bb").unwrap();
        let dest = dir.join("backup.mmpbackup");

        let report = create_backup_for_test(&dest, &database, &artwork);
        assert_eq!(report.format_version, BACKUP_FORMAT_VERSION);
        assert_eq!(report.artwork_count, 2);
        assert_eq!(report.artwork_bytes, 11);
        assert_eq!(report.database_bytes, 27);

        let info = inspect_backup(&dest).unwrap();
        assert_eq!(info.artwork_count, 2);
        assert_eq!(info.database_bytes, 27);
        assert_eq!(info.app_version, "test");

        let staged = dir.join("staged");
        let (db_bytes, artwork_count) = extract_backup(&dest, &staged).unwrap();
        assert_eq!(db_bytes, 27);
        assert_eq!(artwork_count, 2);
        assert_eq!(
            fs::read(staged.join("library.sqlite3")).unwrap(),
            b"synthetic database snapshot"
        );
        assert_eq!(
            fs::read(staged.join("artwork").join("a.png")).unwrap(),
            b"png-a"
        );
        assert_eq!(
            fs::read(staged.join("artwork").join("b.jpg")).unwrap(),
            b"jpg-bb"
        );

        let mut corrupted = fs::read(&dest).unwrap();
        let last = corrupted.len() - 1;
        corrupted[last] ^= 0xff;
        let corrupted_path = dir.join("corrupted.mmpbackup");
        fs::write(&corrupted_path, &corrupted).unwrap();
        assert!(inspect_backup(&corrupted_path)
            .unwrap_err()
            .contains("checksum"));

        let truncated_path = dir.join("truncated.mmpbackup");
        fs::write(&truncated_path, &corrupted[..corrupted.len() - 4]).unwrap();
        assert!(inspect_backup(&truncated_path).is_err());

        let wrong_version = dir.join("wrong-version.mmpbackup");
        write_archive_with_entries(
            &wrong_version,
            &[(
                "database".to_string(),
                DATABASE_PREFIX.to_string(),
                b"db".to_vec(),
            )],
            2,
            BACKUP_FORMAT_NAME,
            None,
        )
        .unwrap();
        assert!(inspect_backup(&wrong_version)
            .unwrap_err()
            .contains("unsupported backup format version"));

        let traversal = dir.join("traversal.mmpbackup");
        write_archive_with_entries(
            &traversal,
            &[(
                "artwork".to_string(),
                ARTWORK_PREFIX.to_string(),
                b"evil".to_vec(),
            )],
            BACKUP_FORMAT_VERSION,
            BACKUP_FORMAT_NAME,
            None,
        )
        .unwrap();
        assert!(inspect_backup(&traversal).is_err());

        let wrong_format = dir.join("wrong-format.mmpbackup");
        fs::copy(&dest, &wrong_format).unwrap();
        assert!(inspect_backup(&wrong_format).is_ok());
        let error = validate_manifest(
            &BackupManifest {
                format: "other".to_string(),
                version: BACKUP_FORMAT_VERSION,
                created_at_ms: 1,
                app_version: "test".to_string(),
                entries: vec![BackupEntry {
                    kind: "database".to_string(),
                    path: DATABASE_PREFIX.to_string(),
                    size: 1,
                    sha256: "0".repeat(64),
                }],
            },
            1,
            0,
        )
        .unwrap_err();
        assert!(error.contains("not a Music Player backup"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_backup_creation_and_legacy_backup_restoration_are_supported() {
        let dir = temp_dir("format-compat");
        let database = dir.join("source.sqlite3");
        fs::write(&database, b"synthetic database snapshot").unwrap();
        let artwork = dir.join("artwork");
        fs::create_dir_all(&artwork).unwrap();
        fs::write(artwork.join("a.png"), b"png-a").unwrap();

        let new_dest = dir.join("new.mmpbackup");
        let report = create_backup_for_test(&new_dest, &database, &artwork);
        assert_eq!(report.format_version, BACKUP_FORMAT_VERSION);
        let new_manifest = read_manifest_from(&mut File::open(&new_dest).unwrap())
            .unwrap()
            .0;
        assert_eq!(new_manifest.format, BACKUP_FORMAT_NAME);
        assert_eq!(inspect_backup(&new_dest).unwrap().artwork_count, 1);

        let legacy_dest = dir.join("legacy.mmpbackup");
        write_archive_with_entries(
            &legacy_dest,
            &[
                (
                    "database".to_string(),
                    DATABASE_ENTRY_PATH.to_string(),
                    b"synthetic database snapshot".to_vec(),
                ),
                (
                    "artwork".to_string(),
                    format!("{ARTWORK_PREFIX}a.png"),
                    b"png-a".to_vec(),
                ),
            ],
            BACKUP_FORMAT_VERSION,
            LEGACY_BACKUP_FORMAT_NAME,
            None,
        )
        .unwrap();
        let legacy_manifest = read_manifest_from(&mut File::open(&legacy_dest).unwrap())
            .unwrap()
            .0;
        assert_eq!(legacy_manifest.format, LEGACY_BACKUP_FORMAT_NAME);
        assert_eq!(inspect_backup(&legacy_dest).unwrap().database_bytes, 27);
        let staged = dir.join("staged-legacy");
        let (db_bytes, artwork_count) = extract_backup(&legacy_dest, &staged).unwrap();
        assert_eq!(db_bytes, 27);
        assert_eq!(artwork_count, 1);
        assert_eq!(
            fs::read(staged.join("library.sqlite3")).unwrap(),
            b"synthetic database snapshot"
        );
        assert_eq!(
            fs::read(staged.join("artwork").join("a.png")).unwrap(),
            b"png-a"
        );

        let unknown = dir.join("unknown.mmpbackup");
        write_archive_with_entries(
            &unknown,
            &[(
                "database".to_string(),
                DATABASE_ENTRY_PATH.to_string(),
                b"db".to_vec(),
            )],
            BACKUP_FORMAT_VERSION,
            "unrelated-app-backup",
            None,
        )
        .unwrap();
        assert!(inspect_backup(&unknown).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    const DATABASE_PREFIX: &str = "database/library.sqlite3";

    fn create_backup_for_test(dest: &Path, database: &Path, artwork_dir: &Path) -> BackupReport {
        write_backup_archive(dest, database, artwork_dir, "test").unwrap()
    }

    fn entry(kind: &str, path: &str, size: u64) -> BackupEntry {
        BackupEntry {
            kind: kind.to_string(),
            path: path.to_string(),
            size,
            sha256: "a".repeat(64),
        }
    }

    fn manifest(entries: Vec<BackupEntry>) -> BackupManifest {
        BackupManifest {
            format: BACKUP_FORMAT_NAME.to_string(),
            version: BACKUP_FORMAT_VERSION,
            created_at_ms: 1,
            app_version: "test".to_string(),
            entries,
        }
    }

    #[test]
    fn manifest_validation_rejects_duplicate_missing_unsafe_and_oversized_entries() {
        let valid_db = entry("database", DATABASE_PREFIX, 10);
        assert!(validate_manifest(&manifest(vec![valid_db.clone()]), 10, 0).is_ok());

        let duplicate = manifest(vec![
            valid_db.clone(),
            entry("artwork", "artwork/a.png", 2),
            entry("artwork", "artwork/a.png", 2),
        ]);
        assert!(validate_manifest(&duplicate, 14, 0)
            .unwrap_err()
            .contains("duplicate"));

        let missing_db = manifest(vec![entry("artwork", "artwork/a.png", 2)]);
        assert!(validate_manifest(&missing_db, 2, 0)
            .unwrap_err()
            .contains("exactly one database"));

        let empty = manifest(Vec::new());
        assert!(validate_manifest(&empty, 0, 0).is_err());

        for unsafe_path in [
            "/etc/passwd",
            "artwork/../evil.png",
            "artwork/sub/file.png",
            "artwork/a\\b.png",
            "artwork/",
            "artwork/..",
            "artwork/.",
        ] {
            let unsafe_manifest =
                manifest(vec![valid_db.clone(), entry("artwork", unsafe_path, 2)]);
            assert!(
                validate_manifest(&unsafe_manifest, 12, 0)
                    .unwrap_err()
                    .contains("unsafe artwork path"),
                "path should be rejected: {unsafe_path}"
            );
        }

        let unsafe_db = manifest(vec![entry("database", "/tmp/library.sqlite3", 10)]);
        assert!(validate_manifest(&unsafe_db, 10, 0)
            .unwrap_err()
            .contains("invalid database entry"));

        let oversized_artwork = manifest(vec![
            valid_db.clone(),
            entry("artwork", "artwork/huge.png", MAX_ARTWORK_ENTRY_BYTES + 1),
        ]);
        assert!(validate_manifest(&oversized_artwork, 1, 0)
            .unwrap_err()
            .contains("artwork entry exceeds"));

        let oversized_database = manifest(vec![entry(
            "database",
            DATABASE_PREFIX,
            MAX_DATABASE_ENTRY_BYTES + 1,
        )]);
        assert!(validate_manifest(&oversized_database, 1, 0)
            .unwrap_err()
            .contains("database entry exceeds"));

        let mut huge_entries = vec![valid_db.clone()];
        for index in 0..130 {
            huge_entries.push(entry(
                "artwork",
                &format!("artwork/image-{index}.png"),
                MAX_ARTWORK_ENTRY_BYTES,
            ));
        }
        assert!(validate_manifest(&manifest(huge_entries), 1, 0)
            .unwrap_err()
            .contains("total size exceeds"));

        let bad_checksum = manifest(vec![BackupEntry {
            kind: "database".to_string(),
            path: DATABASE_PREFIX.to_string(),
            size: 10,
            sha256: "not-a-sha".to_string(),
        }]);
        assert!(validate_manifest(&bad_checksum, 10, 0)
            .unwrap_err()
            .contains("invalid checksum"));

        let unknown_kind = manifest(vec![
            valid_db.clone(),
            entry("thumbnail", "artwork/a.png", 2),
        ]);
        assert!(validate_manifest(&unknown_kind, 12, 0)
            .unwrap_err()
            .contains("unknown entry kind"));

        assert!(validate_manifest(&manifest(vec![valid_db]), 99, 0)
            .unwrap_err()
            .contains("truncated or has unexpected trailing data"));
    }

    #[test]
    fn archive_header_and_manifest_corruption_are_rejected() {
        let dir = temp_dir("corrupt-archive");

        let bad_magic = dir.join("bad-magic.mmpbackup");
        fs::write(&bad_magic, b"BADMAGIC!rest").unwrap();
        assert!(inspect_backup(&bad_magic)
            .unwrap_err()
            .contains("not a Music Player backup"));

        let short_file = dir.join("short.mmpbackup");
        fs::write(&short_file, b"MMP").unwrap();
        assert!(inspect_backup(&short_file)
            .unwrap_err()
            .contains("too short or incomplete"));

        let partial_header = dir.join("partial-header.mmpbackup");
        fs::write(&partial_header, b"MMPBACKUP").unwrap();
        assert!(inspect_backup(&partial_header)
            .unwrap_err()
            .contains("header is incomplete"));

        let bad_header_version = dir.join("bad-header-version.mmpbackup");
        let mut file = File::create(&bad_header_version).unwrap();
        file.write_all(BACKUP_MAGIC).unwrap();
        file.write_all(&99u32.to_le_bytes()).unwrap();
        file.write_all(&0u64.to_le_bytes()).unwrap();
        file.write_all(b"{}").unwrap();
        drop(file);
        assert!(inspect_backup(&bad_header_version)
            .unwrap_err()
            .contains("unsupported backup file version"));

        let invalid_manifest = dir.join("invalid-manifest.mmpbackup");
        let mut file = File::create(&invalid_manifest).unwrap();
        file.write_all(BACKUP_MAGIC).unwrap();
        file.write_all(&BACKUP_FORMAT_VERSION.to_le_bytes())
            .unwrap();
        file.write_all(&5u64.to_le_bytes()).unwrap();
        file.write_all(b"not{}").unwrap();
        drop(file);
        assert!(inspect_backup(&invalid_manifest)
            .unwrap_err()
            .contains("manifest is invalid"));

        let duplicate = dir.join("duplicate.mmpbackup");
        write_archive_with_entries(
            &duplicate,
            &[
                (
                    "database".to_string(),
                    DATABASE_PREFIX.to_string(),
                    b"one".to_vec(),
                ),
                (
                    "database".to_string(),
                    DATABASE_PREFIX.to_string(),
                    b"two".to_vec(),
                ),
            ],
            BACKUP_FORMAT_VERSION,
            BACKUP_FORMAT_NAME,
            None,
        )
        .unwrap();
        assert!(inspect_backup(&duplicate)
            .unwrap_err()
            .contains("duplicate entries"));

        let missing_database = dir.join("missing-database.mmpbackup");
        write_archive_with_entries(
            &missing_database,
            &[(
                "artwork".to_string(),
                "artwork/a.png".to_string(),
                b"png".to_vec(),
            )],
            BACKUP_FORMAT_VERSION,
            BACKUP_FORMAT_NAME,
            None,
        )
        .unwrap();
        assert!(inspect_backup(&missing_database)
            .unwrap_err()
            .contains("exactly one database"));

        let absolute_artwork = dir.join("absolute-artwork.mmpbackup");
        write_archive_with_entries(
            &absolute_artwork,
            &[
                (
                    "database".to_string(),
                    DATABASE_PREFIX.to_string(),
                    b"db".to_vec(),
                ),
                (
                    "artwork".to_string(),
                    "/etc/passwd".to_string(),
                    b"evil".to_vec(),
                ),
            ],
            BACKUP_FORMAT_VERSION,
            BACKUP_FORMAT_NAME,
            None,
        )
        .unwrap();
        assert!(inspect_backup(&absolute_artwork)
            .unwrap_err()
            .contains("unsafe artwork path"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn backup_skips_symlinks_in_managed_artwork_directory() {
        use std::os::unix::fs::symlink;

        let dir = temp_dir("symlink");
        let database = dir.join("source.sqlite3");
        fs::write(&database, b"database-bytes").unwrap();
        let artwork = dir.join("artwork");
        fs::create_dir_all(&artwork).unwrap();
        fs::write(artwork.join("real.png"), b"real").unwrap();
        let outside = dir.join("outside.png");
        fs::write(&outside, b"outside").unwrap();
        symlink(&outside, artwork.join("linked.png")).unwrap();
        let dest = dir.join("backup.mmpbackup");

        let report = create_backup_for_test(&dest, &database, &artwork);
        assert_eq!(report.artwork_count, 1);
        assert_eq!(report.artwork_bytes, 4);
        let info = inspect_backup(&dest).unwrap();
        assert_eq!(info.artwork_count, 1);

        let staged = dir.join("staged");
        let (_, artwork_count) = extract_backup(&dest, &staged).unwrap();
        assert_eq!(artwork_count, 1);
        assert!(staged.join("artwork").join("real.png").is_file());
        assert!(!staged.join("artwork").join("linked.png").exists());
        assert_eq!(fs::read(&outside).unwrap(), b"outside");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_backup_finalize_cleans_partial_file_and_preserves_destination() {
        let dir = temp_dir("partial-cleanup");
        let database = dir.join("source.sqlite3");
        fs::write(&database, b"database-bytes").unwrap();
        let artwork = dir.join("artwork");
        fs::create_dir_all(&artwork).unwrap();
        fs::write(artwork.join("a.png"), b"png").unwrap();

        // An existing directory at the destination path makes the final
        // atomic rename fail after the partial file has been written.
        let destination = dir.join("existing.mmpbackup");
        fs::create_dir_all(&destination).unwrap();
        let error = write_backup_archive(&destination, &database, &artwork, "test").unwrap_err();
        assert!(error.contains("finalize backup file"));
        assert!(destination.is_dir());
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".partial-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "partial backup files left behind: {leftovers:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_rejects_invalid_sqlite_archive_without_touching_live_data() {
        let dir = temp_dir("invalid-db-restore");
        let library = Library::open(dir.join("library.sqlite3")).unwrap();
        let live_artwork = library.artwork_dir().join("live.png");
        fs::write(&live_artwork, b"live-artwork").unwrap();
        let live_database = fs::read(library.database_path()).unwrap();

        let invalid_db = dir.join("invalid.sqlite3");
        fs::write(&invalid_db, b"this is not a sqlite database").unwrap();
        let backup_artwork = dir.join("backup-artwork");
        fs::create_dir_all(&backup_artwork).unwrap();
        fs::write(backup_artwork.join("new.png"), b"new-artwork").unwrap();
        let archive = dir.join("invalid.mmpbackup");
        write_backup_archive(&archive, &invalid_db, &backup_artwork, "test").unwrap();

        let error = restore_backup(&library, &archive, "test").unwrap_err();
        assert!(error.contains("database") || error.contains("not a database"));
        assert_eq!(fs::read(library.database_path()).unwrap(), live_database);
        assert_eq!(fs::read(&live_artwork).unwrap(), b"live-artwork");
        assert!(!library.artwork_dir().join("new.png").exists());
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("restore-staging-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "staging directories left behind: {leftovers:?}"
        );
        let backups = dir.join("backups");
        let safety_created = backups
            .read_dir()
            .map(|entries| {
                entries.flatten().any(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("pre-restore-")
                })
            })
            .unwrap_or(false);
        assert!(
            !safety_created,
            "safety backup should not be created for an invalid archive"
        );

        let mut truncated = fs::read(&archive).unwrap();
        truncated.truncate(truncated.len().saturating_sub(3));
        let truncated_archive = dir.join("truncated.mmpbackup");
        fs::write(&truncated_archive, &truncated).unwrap();
        assert!(restore_backup(&library, &truncated_archive, "test").is_err());
        assert_eq!(fs::read(library.database_path()).unwrap(), live_database);
        assert_eq!(fs::read(&live_artwork).unwrap(), b"live-artwork");
        assert!(!library.artwork_dir().join("new.png").exists());
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("restore-staging-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "staging directories left behind: {leftovers:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_format_backup_restores_with_safety_backup_and_new_backups_use_new_format() {
        let dir = temp_dir("legacy-format-restore");
        let source_dir = dir.join("source-data");
        let source = Library::open(source_dir.join("library.sqlite3")).unwrap();
        let legacy_music = dir.join("legacy-music");
        fs::create_dir_all(&legacy_music).unwrap();
        source.add_folder(legacy_music.to_str().unwrap()).unwrap();
        source.create_playlist("Legacy Playlist").unwrap();
        source.save_volume(70).unwrap();
        fs::create_dir_all(source.artwork_dir()).unwrap();
        fs::write(source.artwork_dir().join("legacy.png"), b"legacy-art").unwrap();

        let snapshot = dir.join("legacy-snapshot.sqlite3");
        source.create_database_snapshot(&snapshot).unwrap();
        let legacy_archive = dir.join("legacy.mmpbackup");
        write_backup_archive_with_format(
            &legacy_archive,
            &snapshot,
            source.artwork_dir(),
            "0.1.0",
            LEGACY_BACKUP_FORMAT_NAME,
        )
        .unwrap();

        let new_archive = dir.join("new.mmpbackup");
        let report = create_backup(&source, &new_archive, "0.1.1").unwrap();
        assert_eq!(report.format_version, BACKUP_FORMAT_VERSION);
        let (new_manifest, _, _) =
            read_manifest_from(&mut File::open(&new_archive).unwrap()).unwrap();
        assert_eq!(new_manifest.format, BACKUP_FORMAT_NAME);

        // Restore the legacy-format archive into a separate, live library.
        let target = Library::open(dir.join("target-data/library.sqlite3")).unwrap();
        let current_music = dir.join("current-music");
        fs::create_dir_all(&current_music).unwrap();
        target.add_folder(current_music.to_str().unwrap()).unwrap();
        target.save_volume(30).unwrap();
        let inspected = inspect_backup(&legacy_archive).unwrap();
        assert_eq!(inspected.artwork_count, 1);

        let restore = restore_backup(&target, &legacy_archive, "0.1.1").unwrap();
        assert_eq!(restore.restored_file_name, "legacy.mmpbackup");
        assert!(restore.safety_backup_file_name.starts_with("pre-restore-"));
        assert!(Path::new(&restore.safety_backup_path).is_file());
        assert_eq!(
            target.get_folders().unwrap()[0].path,
            legacy_music.to_string_lossy()
        );
        assert_eq!(target.get_playlists().unwrap()[0].name, "Legacy Playlist");
        assert_eq!(target.get_saved_volume().unwrap(), Some(70));
        assert_eq!(
            fs::read(target.artwork_dir().join("legacy.png")).unwrap(),
            b"legacy-art"
        );
        let safety_manifest =
            read_manifest_from(&mut File::open(&restore.safety_backup_path).unwrap())
                .unwrap()
                .0;
        assert_eq!(safety_manifest.format, BACKUP_FORMAT_NAME);

        let _ = fs::remove_dir_all(&dir);
    }
}
