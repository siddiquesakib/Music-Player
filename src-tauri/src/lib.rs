mod artwork;
mod audio;
mod backup;
mod commands;
mod library;
mod lyrics;
mod lyrics_cache;
mod metadata;
mod migration;

use tauri::Manager;

use audio::AudioEngine;
use library::Library;
use lyrics_cache::LyricsCache;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol("artwork", |ctx, request| {
            artwork::serve_artwork(ctx.app_handle(), &request)
        })
        .setup(|app| {
            // One-time migration of existing user data from the legacy
            // identifier before opening the library or serving artwork.
            let data_dir = app.path().app_data_dir().map_err(|err| {
                std::io::Error::other(format!("cannot resolve app data directory: {err}"))
            })?;
            let migration = migration::prepare_app_data(&data_dir).map_err(|err| {
                std::io::Error::other(format!("Music Player data migration failed: {err}"))
            })?;
            if let Some(diagnostic) = &migration.diagnostic {
                eprintln!(
                    "Music Player data migration ({:?}, legacy={}, data={}): {diagnostic}",
                    migration.outcome,
                    migration.legacy_dir.display(),
                    migration.data_dir.display()
                );
            }

            // Start the dedicated audio engine thread and manage its handle so
            // the `player_*` commands can reach it through `State`. Spawn
            // failures propagate instead of leaving a silent zombie engine.
            let engine = AudioEngine::new(app.handle().clone()).map_err(|err| {
                std::io::Error::other(format!(
                    "Music Player could not start the audio engine: {}",
                    err.message
                ))
            })?;
            app.manage(engine);

            // Open the persistent SQLite music library in the app data dir.
            let library = Library::new(app.handle()).map_err(|err| {
                std::io::Error::other(format!(
                    "Music Player could not open the music library: {err}"
                ))
            })?;
            app.manage(library);
            app.manage(LyricsCache::new());

            // Apply the persisted output device preference before playback starts.
            if let (Some(engine), Some(library)) =
                (app.try_state::<AudioEngine>(), app.try_state::<Library>())
            {
                if let Ok(settings) = library.get_app_settings() {
                    if let Some(device_id) = settings.output_device_id {
                        engine.restore_output_device_preference(Some(device_id));
                    }
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::player_play_file,
            commands::player_play_file_at,
            commands::player_pause,
            commands::player_resume,
            commands::player_toggle_pause,
            commands::player_stop,
            commands::player_seek,
            commands::player_set_volume,
            commands::player_shutdown_engine,
            commands::player_get_state,
            commands::player_get_diagnostics,
            commands::player_get_engine_health,
            commands::player_list_output_devices,
            commands::player_set_output_device,
            commands::pick_music_folder,
            commands::add_music_folder,
            commands::get_music_folders,
            commands::scan_music_library,
            commands::get_library_file_status,
            commands::get_library_tracks,
            commands::get_offline_tracks,
            commands::remove_music_folder,
            commands::get_playlists,
            commands::create_playlist,
            commands::rename_playlist,
            commands::delete_playlist,
            commands::get_playlist_track_ids,
            commands::add_track_to_playlist,
            commands::add_tracks_to_playlists,
            commands::remove_track_from_playlist,
            commands::get_queue_state,
            commands::save_queue_state,
            commands::get_saved_volume,
            commands::save_volume,
            commands::get_playback_session,
            commands::save_playback_session,
            commands::check_track_available,
            commands::get_track_lyrics,
            commands::get_track_lyrics_diagnostics,
            commands::get_library_lyrics_coverage,
            commands::get_user_lyrics,
            commands::save_user_lyrics,
            commands::delete_user_lyrics,
            commands::save_lyrics_sync_offset,
            commands::pick_lyrics_file,
            commands::get_app_settings,
            commands::save_app_setting,
            commands::create_app_backup,
            commands::pick_app_backup,
            commands::restore_app_backup,
            commands::apply_ui_scale,
            commands::quit_application,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                if let Some(engine) = app_handle.try_state::<AudioEngine>() {
                    if let Some(library) = app_handle.try_state::<Library>() {
                        let state = engine.state();
                        let _ = library
                            .save_exit_playback_session(state.path.as_deref(), state.position_ms);
                    }
                    let _ = engine.shutdown_with_timeout(std::time::Duration::from_millis(900));
                }
            }
        });
}
