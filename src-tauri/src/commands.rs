//! Tauri commands exposing the playback engine to the frontend.
//!
//! Blocking player, playlist, queue, and library operations run through
//! `tauri::async_runtime::spawn_blocking` so they never tie up async runtime
//! worker threads or the UI thread. `player_get_state`/diagnostics/health only
//! clone cheap cached snapshots and stay synchronous.

use std::time::{SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Manager, State, Window};
use tauri_plugin_dialog::DialogExt;

use crate::audio::{
    AudioEngine, AudioError, EngineHealth, OutputDevicesSnapshot, PlaybackDiagnostics,
    PlaybackState,
};
use crate::backup::{self, BackupInfo, BackupReport, RestoreReport};
use crate::library::{
    AppSettings, Library, LibraryFileStatus, LibraryTrack, MusicFolder, PlaybackSession, Playlist,
    PlaylistBulkAddResult, QueueState, ScanReport, UserLyricsRecord,
};
use crate::lyrics::{self, LyricsDiagnostics, LyricsDocument, PickedLyricsFile};
use crate::lyrics_cache::{LyricsCache, LyricsCoverageReport};

// Commands are registered by their function name, so their parameter names map
// to camelCase keys in JavaScript (`positionMs`, `volume`, `path`). Player
// command errors are rejected as structured `AudioError` objects; library
// command errors remain plain strings.

async fn run_player_command<T, F>(engine: AudioEngine, command: F) -> Result<T, AudioError>
where
    T: Send + 'static,
    F: FnOnce(AudioEngine) -> Result<T, AudioError> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(move || command(engine))
        .await
        .map_err(|err| {
            AudioError::engine_error(
                "The audio engine command task failed.",
                Some(format!("player command task failed: {err}")),
            )
        })?
}

async fn run_library_command<T, F>(library: Library, command: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(Library) -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(move || command(library))
        .await
        .map_err(|err| format!("library task failed: {err}"))?
}

#[tauri::command]
pub async fn player_play_file(
    engine: State<'_, AudioEngine>,
    path: String,
) -> Result<PlaybackState, AudioError> {
    let engine = engine.inner().clone();
    run_player_command(engine, move |engine| engine.play(path)).await
}

/// Start a file at a saved position without audibly playing from zero: the
/// engine seeks the decoder before prefilling and starting the output stream.
#[tauri::command]
pub async fn player_play_file_at(
    engine: State<'_, AudioEngine>,
    path: String,
    position_ms: u64,
) -> Result<PlaybackState, AudioError> {
    let engine = engine.inner().clone();
    run_player_command(engine, move |engine| engine.play_at(path, position_ms)).await
}

#[tauri::command]
pub async fn player_pause(engine: State<'_, AudioEngine>) -> Result<PlaybackState, AudioError> {
    let engine = engine.inner().clone();
    run_player_command(engine, |engine| engine.pause()).await
}

#[tauri::command]
pub async fn player_resume(engine: State<'_, AudioEngine>) -> Result<PlaybackState, AudioError> {
    let engine = engine.inner().clone();
    run_player_command(engine, |engine| engine.resume()).await
}

#[tauri::command]
pub async fn player_toggle_pause(
    engine: State<'_, AudioEngine>,
) -> Result<PlaybackState, AudioError> {
    let engine = engine.inner().clone();
    run_player_command(engine, |engine| engine.toggle_pause()).await
}

#[tauri::command]
pub async fn player_stop(engine: State<'_, AudioEngine>) -> Result<PlaybackState, AudioError> {
    let engine = engine.inner().clone();
    run_player_command(engine, |engine| engine.stop()).await
}

#[tauri::command]
pub async fn player_seek(
    engine: State<'_, AudioEngine>,
    position_ms: u64,
) -> Result<PlaybackState, AudioError> {
    let engine = engine.inner().clone();
    run_player_command(engine, move |engine| engine.seek(position_ms)).await
}

#[tauri::command]
pub async fn player_set_volume(
    engine: State<'_, AudioEngine>,
    volume: u8,
) -> Result<PlaybackState, AudioError> {
    let engine = engine.inner().clone();
    run_player_command(engine, move |engine| engine.set_volume(volume)).await
}

#[tauri::command]
pub async fn player_shutdown_engine(engine: State<'_, AudioEngine>) -> Result<(), AudioError> {
    let engine = engine.inner().clone();
    run_player_command(engine, |engine| engine.shutdown()).await
}

#[tauri::command]
pub fn player_get_state(engine: State<'_, AudioEngine>) -> PlaybackState {
    engine.state()
}

#[tauri::command]
pub fn player_get_diagnostics(engine: State<'_, AudioEngine>) -> PlaybackDiagnostics {
    engine.diagnostics()
}

#[tauri::command]
pub fn player_get_engine_health(engine: State<'_, AudioEngine>) -> EngineHealth {
    engine.health()
}

#[tauri::command]
pub fn player_list_output_devices(engine: State<'_, AudioEngine>) -> OutputDevicesSnapshot {
    engine.list_output_devices()
}

#[tauri::command]
pub async fn player_set_output_device(
    engine: State<'_, AudioEngine>,
    library: State<'_, Library>,
    device_id: Option<String>,
) -> Result<PlaybackState, AudioError> {
    let engine = engine.inner().clone();
    let library = library.inner().clone();
    let selected = device_id.clone();
    let state =
        run_player_command(engine, move |engine| engine.set_output_device(selected)).await?;
    if let Err(err) = run_library_command(library, move |library| {
        library.save_app_setting("output_device_id", device_id.as_deref().unwrap_or(""))
    })
    .await
    {
        return Err(AudioError::engine_error(
            "The output device changed, but the preference could not be saved.",
            Some(err),
        ));
    }
    Ok(state)
}

// ---------------------------------------------------------------------------
// Music library commands
// ---------------------------------------------------------------------------

/// Open the native folder picker (multi-select). Returns the selected folder
/// paths, or an empty list when the dialog is canceled.
fn pick_music_folder_blocking(window: Window) -> Result<Vec<String>, String> {
    let selected = window
        .dialog()
        .file()
        .set_title("Select music folders")
        .set_parent(&window)
        .blocking_pick_folders()
        .unwrap_or_default();

    let mut paths = Vec::with_capacity(selected.len());
    for file_path in selected {
        let path = file_path
            .into_path()
            .map_err(|err| format!("selected folder is not a local path: {err}"))?;
        paths.push(path.to_str().map(str::to_owned).ok_or_else(|| {
            format!(
                "selected folder path is not valid UTF-8: {}",
                path.display()
            )
        })?);
    }
    Ok(paths)
}

#[tauri::command]
pub async fn pick_music_folder(window: Window) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || pick_music_folder_blocking(window))
        .await
        .map_err(|err| format!("folder picker task failed: {err}"))?
}

/// Persist a music folder selected by the user. The path is canonicalized;
/// adding the same folder again returns the existing entry.
#[tauri::command]
pub async fn add_music_folder(
    library: State<'_, Library>,
    path: String,
) -> Result<MusicFolder, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| library.add_folder(&path)).await
}

#[tauri::command]
pub async fn get_music_folders(library: State<'_, Library>) -> Result<Vec<MusicFolder>, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.get_folders()).await
}

/// Scan all selected folders for FLAC/WAV files on a blocking worker thread.
/// Progress is emitted through `library://scan-progress`; the final summary is
/// returned to the caller.
#[tauri::command]
pub async fn scan_music_library(app: AppHandle) -> Result<ScanReport, String> {
    let library = app.state::<Library>().inner().clone();
    let cache = app.state::<LyricsCache>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = library.scan(&app);
        cache.clear();
        result
    })
    .await
    .map_err(|err| format!("library scan task failed: {err}"))?
}

#[tauri::command]
pub async fn get_library_file_status(
    library: State<'_, Library>,
) -> Result<LibraryFileStatus, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.library_file_status()).await
}

#[tauri::command]
pub async fn get_library_tracks(library: State<'_, Library>) -> Result<Vec<LibraryTrack>, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.get_tracks()).await
}

#[tauri::command]
pub async fn get_offline_tracks(library: State<'_, Library>) -> Result<Vec<LibraryTrack>, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.get_offline_tracks()).await
}

#[tauri::command]
pub async fn remove_music_folder(
    library: State<'_, Library>,
    folder_id: i64,
) -> Result<(), String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| library.remove_folder(folder_id)).await
}

// ---------------------------------------------------------------------------
// Playlist commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn get_playlists(library: State<'_, Library>) -> Result<Vec<Playlist>, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.get_playlists()).await
}

#[tauri::command]
pub async fn create_playlist(
    library: State<'_, Library>,
    name: String,
) -> Result<Playlist, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| library.create_playlist(&name)).await
}

#[tauri::command]
pub async fn rename_playlist(
    library: State<'_, Library>,
    playlist_id: i64,
    name: String,
) -> Result<Playlist, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        library.rename_playlist(playlist_id, &name)
    })
    .await
}

#[tauri::command]
pub async fn delete_playlist(library: State<'_, Library>, playlist_id: i64) -> Result<(), String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| library.delete_playlist(playlist_id)).await
}

#[tauri::command]
pub async fn get_playlist_track_ids(
    library: State<'_, Library>,
    playlist_id: i64,
) -> Result<Vec<i64>, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        library.get_playlist_track_ids(playlist_id)
    })
    .await
}

#[tauri::command]
pub async fn add_track_to_playlist(
    library: State<'_, Library>,
    playlist_id: i64,
    track_id: i64,
) -> Result<Playlist, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        library.add_track_to_playlist(playlist_id, track_id)
    })
    .await
}

#[tauri::command]
pub async fn add_tracks_to_playlists(
    library: State<'_, Library>,
    playlist_ids: Vec<i64>,
    track_ids: Vec<i64>,
) -> Result<PlaylistBulkAddResult, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        library.add_tracks_to_playlists(&playlist_ids, &track_ids)
    })
    .await
}

#[tauri::command]
pub async fn remove_track_from_playlist(
    library: State<'_, Library>,
    playlist_id: i64,
    track_id: i64,
) -> Result<Playlist, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        library.remove_track_from_playlist(playlist_id, track_id)
    })
    .await
}

// ---------------------------------------------------------------------------
// Play queue persistence commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn get_queue_state(library: State<'_, Library>) -> Result<QueueState, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.get_queue_state()).await
}

#[tauri::command]
pub async fn save_queue_state(
    library: State<'_, Library>,
    state: QueueState,
) -> Result<(), String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| library.save_queue_state(&state)).await
}

// ---------------------------------------------------------------------------
// Playback session, volume, and local lyrics commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn get_saved_volume(library: State<'_, Library>) -> Result<Option<u8>, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.get_saved_volume()).await
}

#[tauri::command]
pub async fn save_volume(library: State<'_, Library>, volume: u8) -> Result<(), String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| library.save_volume(volume)).await
}

#[tauri::command]
pub async fn get_playback_session(library: State<'_, Library>) -> Result<PlaybackSession, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.get_playback_session()).await
}

#[tauri::command]
pub async fn save_playback_session(
    library: State<'_, Library>,
    session: PlaybackSession,
) -> Result<(), String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        library.save_playback_session(&session)
    })
    .await
}

#[tauri::command]
pub async fn check_track_available(
    library: State<'_, Library>,
    track_id: i64,
) -> Result<bool, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        library.check_track_available(track_id)
    })
    .await
}

#[tauri::command]
pub async fn get_track_lyrics(
    library: State<'_, Library>,
    cache: State<'_, LyricsCache>,
    track_id: i64,
) -> Result<LyricsDocument, String> {
    let library = library.inner().clone();
    let cache = cache.inner().clone();
    run_library_command(library, move |library| {
        Ok(cache.resolve_track(&library, track_id)?.document)
    })
    .await
}

/// Developer-facing lyrics discovery report using the same parser/source
/// selection as normal playback, including rejected candidates and reasons.
#[tauri::command]
pub async fn get_track_lyrics_diagnostics(
    library: State<'_, Library>,
    cache: State<'_, LyricsCache>,
    track_id: i64,
) -> Result<LyricsDiagnostics, String> {
    let library = library.inner().clone();
    let cache = cache.inner().clone();
    run_library_command(library, move |library| {
        Ok(cache.resolve_track(&library, track_id)?.diagnostics)
    })
    .await
}

#[tauri::command]
pub async fn get_library_lyrics_coverage(
    library: State<'_, Library>,
    cache: State<'_, LyricsCache>,
) -> Result<LyricsCoverageReport, String> {
    let library = library.inner().clone();
    let cache = cache.inner().clone();
    run_library_command(library, move |library| cache.coverage_report(&library)).await
}

#[tauri::command]
pub async fn get_user_lyrics(
    library: State<'_, Library>,
    track_id: i64,
) -> Result<Option<UserLyricsRecord>, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| library.get_user_lyrics(track_id)).await
}

#[tauri::command]
pub async fn save_user_lyrics(
    library: State<'_, Library>,
    cache: State<'_, LyricsCache>,
    track_id: i64,
    text: String,
    synchronized: bool,
    source_file_name: Option<String>,
) -> Result<(), String> {
    let library = library.inner().clone();
    let cache = cache.inner().clone();
    run_library_command(library, move |library| {
        if text.trim().is_empty() {
            return Err("lyrics text must not be empty".to_string());
        }
        let parsed = lyrics::parse_lrc(&text);
        if synchronized {
            if parsed.lines.is_empty() {
                return Err(
                    "Synchronized lyrics must contain at least one valid timestamped line."
                        .to_string(),
                );
            }
            if let Some(error) = parsed.parse_errors.first() {
                return Err(format!("Lyrics contain malformed LRC: {error}"));
            }
        }
        library.save_user_lyrics(
            track_id,
            &text,
            synchronized && !parsed.lines.is_empty(),
            source_file_name.as_deref(),
        )?;
        cache.invalidate_track(track_id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn delete_user_lyrics(
    library: State<'_, Library>,
    cache: State<'_, LyricsCache>,
    track_id: i64,
) -> Result<(), String> {
    let library = library.inner().clone();
    let cache = cache.inner().clone();
    run_library_command(library, move |library| {
        library.delete_user_lyrics(track_id)?;
        cache.invalidate_track(track_id);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn save_lyrics_sync_offset(
    library: State<'_, Library>,
    cache: State<'_, LyricsCache>,
    track_id: i64,
    offset_ms: i64,
) -> Result<(), String> {
    let library = library.inner().clone();
    let cache = cache.inner().clone();
    run_library_command(library, move |library| {
        library.save_lyrics_sync_offset(track_id, offset_ms)?;
        cache.invalidate_track(track_id);
        Ok(())
    })
    .await
}

/// Read a user-selected local `.lrc`/`.txt` file (max 2 MiB). Only the text is
/// returned; the original file is never modified or copied into the audio folder.
#[tauri::command]
pub async fn pick_lyrics_file(window: Window) -> Result<Option<PickedLyricsFile>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let path = window
            .dialog()
            .file()
            .set_title("Choose local lyrics file (.lrc or .txt)")
            .add_filter("Lyrics", &["lrc", "txt"])
            .set_parent(&window)
            .blocking_pick_file()
            .and_then(|file| file.into_path().ok());
        let Some(path) = path else {
            return Ok(None);
        };
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .unwrap_or_default();
        if extension != "lrc" && extension != "txt" {
            return Err("select a .lrc or .txt lyrics file".to_string());
        }
        let meta = std::fs::metadata(&path).map_err(|err| format!("cannot read file: {err}"))?;
        if !meta.is_file() || meta.len() > 2 * 1024 * 1024 {
            return Err("select a regular .lrc or .txt file under 2 MiB".to_string());
        }
        let bytes = std::fs::read(&path).map_err(|err| format!("cannot read file: {err}"))?;
        let text = String::from_utf8_lossy(&bytes)
            .trim_start_matches('\u{feff}')
            .to_string();
        let parsed = lyrics::parse_lrc(&text);
        if extension == "lrc" && parsed.lines.is_empty() && !parsed.parse_errors.is_empty() {
            return Err(format!(
                "LRC file contains malformed timestamp lines: {}",
                parsed.parse_errors[0]
            ));
        }
        let synchronized = !parsed.lines.is_empty();
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("lyrics.txt")
            .to_string();
        Ok(Some(PickedLyricsFile {
            file_name,
            text,
            synchronized,
        }))
    })
    .await
    .map_err(|err| format!("lyrics file picker task failed: {err}"))?
}

#[tauri::command]
pub async fn get_app_settings(library: State<'_, Library>) -> Result<AppSettings, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.get_app_settings()).await
}

#[tauri::command]
pub async fn save_app_setting(
    library: State<'_, Library>,
    key: String,
    value: String,
) -> Result<(), String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        library.save_app_setting(&key, &value)
    })
    .await
}

fn default_backup_file_name() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format!("music-player-backup-{seconds}.mmpbackup")
}

#[tauri::command]
pub async fn create_app_backup(window: Window) -> Result<Option<BackupReport>, String> {
    let library = window.state::<Library>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let Some(mut path) = window
            .dialog()
            .file()
            .set_title("Save application backup")
            .add_filter("Music Player backup", &["mmpbackup"])
            .set_file_name(&default_backup_file_name())
            .set_parent(&window)
            .blocking_save_file()
            .and_then(|file| file.into_path().ok())
        else {
            return Ok(None);
        };
        if path.extension().is_none() {
            path.set_extension("mmpbackup");
        }
        let report = backup::create_backup(&library, &path, env!("CARGO_PKG_VERSION"))?;
        Ok(Some(report))
    })
    .await
    .map_err(|err| format!("backup task failed: {err}"))?
}

#[tauri::command]
pub async fn pick_app_backup(window: Window) -> Result<Option<BackupInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(path) = window
            .dialog()
            .file()
            .set_title("Choose application backup to restore")
            .add_filter("Music Player backup", &["mmpbackup"])
            .set_parent(&window)
            .blocking_pick_file()
            .and_then(|file| file.into_path().ok())
        else {
            return Ok(None);
        };
        let info = backup::inspect_backup(&path)?;
        Ok(Some(info))
    })
    .await
    .map_err(|err| format!("backup inspection task failed: {err}"))?
}

#[tauri::command]
pub async fn restore_app_backup(
    library: State<'_, Library>,
    cache: State<'_, LyricsCache>,
    backup_path: String,
) -> Result<RestoreReport, String> {
    if backup_path.trim().is_empty() {
        return Err("no backup file was selected".to_string());
    }
    let library = library.inner().clone();
    let cache = cache.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let report = backup::restore_backup(
            &library,
            std::path::Path::new(&backup_path),
            env!("CARGO_PKG_VERSION"),
        )?;
        cache.clear();
        Ok(report)
    })
    .await
    .map_err(|err| format!("restore task failed: {err}"))?
}

#[tauri::command]
pub fn apply_ui_scale(app: AppHandle, scale: f64) -> Result<(), String> {
    if !scale.is_finite() || !(0.75..=1.5).contains(&scale) {
        return Err("interface scale is outside the supported range".to_string());
    }
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "main window is unavailable".to_string())?;
    window
        .set_zoom(scale)
        .map_err(|err| format!("cannot apply interface scale: {err}"))
}

#[tauri::command]
pub async fn quit_application(app: AppHandle) {
    app.exit(0);
}
