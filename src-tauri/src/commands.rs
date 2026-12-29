//! Tauri commands exposing the playback engine to the frontend.
//!
//! Blocking player, playlist, queue, and library operations run through
//! `tauri::async_runtime::spawn_blocking` so they never tie up async runtime
//! worker threads or the UI thread. `player_get_state`/diagnostics/health only
//! clone cheap cached snapshots and stay synchronous.

use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::audio::{AudioEngine, AudioError, EngineHealth, PlaybackDiagnostics, PlaybackState};
use crate::library::{
    Library, LibraryTrack, MusicFolder, PlaybackSession, Playlist, QueueState, ScanReport,
};
use crate::lyrics::{self, LyricsDiagnostics, LyricsDocument, TrackContext};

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

// ---------------------------------------------------------------------------
// Music library commands
// ---------------------------------------------------------------------------

/// Open the native folder picker (multi-select). Returns the selected folder
/// paths, or an empty list when the dialog is canceled.
fn pick_music_folder_blocking(app: AppHandle) -> Result<Vec<String>, String> {
    let selected = app
        .dialog()
        .file()
        .set_title("Select music folders")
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
pub async fn pick_music_folder(app: AppHandle) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || pick_music_folder_blocking(app))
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
    tauri::async_runtime::spawn_blocking(move || library.scan(&app))
        .await
        .map_err(|err| format!("library scan task failed: {err}"))?
}

#[tauri::command]
pub async fn get_library_tracks(library: State<'_, Library>) -> Result<Vec<LibraryTrack>, String> {
    let library = library.inner().clone();
    run_library_command(library, |library| library.get_tracks()).await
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

fn lyrics_context_for_track(
    library: &Library,
    track_id: i64,
) -> Result<Option<(String, String, TrackContext)>, String> {
    let Some(context) = library.get_track_lyrics_context(track_id)? else {
        return Ok(None);
    };
    let track_context = TrackContext {
        title: context.title,
        artist: context.artist,
        album: context.album,
        file_name: Some(context.file_name),
    };
    Ok(Some((context.path, context.format, track_context)))
}

#[tauri::command]
pub async fn get_track_lyrics(
    library: State<'_, Library>,
    track_id: i64,
) -> Result<LyricsDocument, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        let Some((path, format, context)) = lyrics_context_for_track(&library, track_id)? else {
            return Ok(LyricsDocument::not_found(None));
        };
        Ok(lyrics::load_lyrics_for_track(std::path::Path::new(&path), &format, &context).document)
    })
    .await
}

/// Developer-facing lyrics discovery report using the same parser/source
/// selection as normal playback, including rejected candidates and reasons.
#[tauri::command]
pub async fn get_track_lyrics_diagnostics(
    library: State<'_, Library>,
    track_id: i64,
) -> Result<LyricsDiagnostics, String> {
    let library = library.inner().clone();
    run_library_command(library, move |library| {
        let Some((path, format, context)) = lyrics_context_for_track(&library, track_id)? else {
            return Ok(LyricsDiagnostics::default());
        };
        Ok(
            lyrics::load_lyrics_for_track(std::path::Path::new(&path), &format, &context)
                .diagnostics,
        )
    })
    .await
}
