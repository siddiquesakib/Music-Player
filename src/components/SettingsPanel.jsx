import { useCallback, useEffect, useState } from "react";
import { getName, getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import appIcon from "../assets/app-icon.png";
import { formatSyncOffset, lyricsSourceIndicator } from "../lyricsUtils";
import { KEYBOARD_SHORTCUT_GROUPS } from "../keyboardShortcuts";
import {
  DEFAULT_UI_SCALE,
  LYRICS_PRIORITY,
  LYRICS_SYNC_STEP_OPTIONS,
  UI_SCALE_OPTIONS,
} from "../settingsUtils";
import { trackTitle } from "../trackFormat";

const TABS = [
  { key: "playback", label: "Playback" },
  { key: "lyrics", label: "Lyrics" },
  { key: "library", label: "Library" },
  { key: "data", label: "Backup & Data" },
  { key: "appearance", label: "Appearance" },
  { key: "shortcuts", label: "Shortcuts" },
  { key: "about", label: "About" },
];

const FALLBACK_APP_NAME = "My Music Player";
const FALLBACK_APP_VERSION = "0.1.0";
const APP_IDENTIFIER = "com.ts.my-music-player";

function errorMessage(err) {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

function formatBytes(value) {
  const bytes = Number(value);
  if (!Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export default function SettingsPanel({
  settings,
  onSaveSetting,
  onOutputDeviceChange,
  onNotify,
  activeTrack = null,
  lyricsDocument = null,
  lyricsSyncStepMs = 100,
  onAdjustLyricsSync,
  onResetLyricsSync,
  libraryFolders = [],
  libraryAction = null,
  libraryProgress = null,
  libraryError = null,
  onAddFolders,
  onRescan,
  onRemoveFolder,
  onCreateBackup = null,
  onChooseRestore = null,
  nestedDialogOpen = false,
  onClose,
}) {
  const [tab, setTab] = useState("playback");
  const [fileStatus, setFileStatus] = useState(null);
  const [fileStatusLoading, setFileStatusLoading] = useState(false);
  const [fileStatusError, setFileStatusError] = useState(null);
  const [backupBusy, setBackupBusy] = useState(null);
  const [backupMessage, setBackupMessage] = useState(null);
  const [backupError, setBackupError] = useState(null);
  const [devicesSnapshot, setDevicesSnapshot] = useState(null);
  const [devicesLoading, setDevicesLoading] = useState(false);
  const [devicesError, setDevicesError] = useState(null);
  const [deviceError, setDeviceError] = useState(null);
  const [selectingDevice, setSelectingDevice] = useState(false);
  const [savedVolume, setSavedVolume] = useState(null);
  const [savingKey, setSavingKey] = useState(null);
  const [settingError, setSettingError] = useState(null);
  const [syncBusy, setSyncBusy] = useState(false);
  const [appInfo, setAppInfo] = useState({
    name: FALLBACK_APP_NAME,
    version: FALLBACK_APP_VERSION,
  });

  useEffect(() => {
    let active = true;
    Promise.all([getName(), getVersion()])
      .then(([name, version]) => {
        if (!active) return;
        setAppInfo({
          name: name || FALLBACK_APP_NAME,
          version: version || FALLBACK_APP_VERSION,
        });
      })
      .catch(() => {
        // Fallback metadata remains displayed outside the Tauri runtime.
      });
    return () => {
      active = false;
    };
  }, []);

  const refreshDevices = useCallback(async () => {
    setDevicesLoading(true);
    setDevicesError(null);
    try {
      const snapshot = await invoke("player_list_output_devices");
      setDevicesSnapshot(snapshot ?? null);
    } catch (err) {
      setDevicesError(errorMessage(err));
    } finally {
      setDevicesLoading(false);
    }
  }, []);

  useEffect(() => {
    refreshDevices();
    invoke("get_saved_volume")
      .then((value) => setSavedVolume(Number.isFinite(Number(value)) ? Number(value) : null))
      .catch(() => setSavedVolume(null));
  }, [refreshDevices]);

  useEffect(() => {
    function handleKeyDown(event) {
      if (event.key === "Escape" && !nestedDialogOpen) onClose?.();
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [nestedDialogOpen, onClose]);

  async function handleSelectDevice(rawValue) {
    const deviceId = rawValue ? rawValue : null;
    setSelectingDevice(true);
    setDeviceError(null);
    try {
      await invoke("player_set_output_device", { deviceId });
      onOutputDeviceChange?.(deviceId);
      await refreshDevices();
      onNotify?.(
        deviceId
          ? "Audio output device updated."
          : "Audio output set to system default.",
      );
    } catch (err) {
      setDeviceError(errorMessage(err));
      await refreshDevices();
    } finally {
      setSelectingDevice(false);
    }
  }

  async function handleSave(key, value) {
    setSavingKey(key);
    setSettingError(null);
    try {
      await onSaveSetting(key, value);
    } catch (err) {
      setSettingError(errorMessage(err));
    } finally {
      setSavingKey(null);
    }
  }

  async function handleSyncAdjust(delta) {
    if (!onAdjustLyricsSync || syncBusy) return;
    setSyncBusy(true);
    setSettingError(null);
    try {
      await onAdjustLyricsSync(delta);
    } catch (err) {
      setSettingError(errorMessage(err));
    } finally {
      setSyncBusy(false);
    }
  }

  async function handleSyncReset() {
    if (!onResetLyricsSync || syncBusy) return;
    setSyncBusy(true);
    setSettingError(null);
    try {
      await onResetLyricsSync();
    } catch (err) {
      setSettingError(errorMessage(err));
    } finally {
      setSyncBusy(false);
    }
  }

  async function handleCheckFiles() {
    setFileStatusLoading(true);
    setFileStatusError(null);
    try {
      const result = await invoke("get_library_file_status");
      setFileStatus(result && typeof result === "object" ? result : null);
    } catch (err) {
      setFileStatusError(errorMessage(err));
    } finally {
      setFileStatusLoading(false);
    }
  }

  async function handleCreateBackup() {
    if (!onCreateBackup || backupBusy) return;
    setBackupBusy("create");
    setBackupError(null);
    setBackupMessage(null);
    try {
      const result = await onCreateBackup();
      if (result) {
        setBackupMessage(
          `Backup saved: ${result.fileName} · ${formatBytes(
            result.databaseBytes,
          )} library data · ${result.artworkCount} artwork ${
            result.artworkCount === 1 ? "file" : "files"
          }`,
        );
      }
    } catch (err) {
      setBackupError(errorMessage(err));
    } finally {
      setBackupBusy(null);
    }
  }

  async function handleChooseRestore() {
    if (!onChooseRestore || backupBusy) return;
    setBackupBusy("restore");
    setBackupError(null);
    setBackupMessage(null);
    try {
      const info = await onChooseRestore();
      if (info) {
        setBackupMessage(`Selected backup: ${info.fileName}`);
      }
    } catch (err) {
      setBackupError(errorMessage(err));
    } finally {
      setBackupBusy(null);
    }
  }

  const devices = Array.isArray(devicesSnapshot?.devices)
    ? devicesSnapshot.devices
    : [];
  const selectedDeviceId = settings.outputDeviceId || "";
  const selectedDeviceMissing =
    Boolean(selectedDeviceId) &&
    devicesSnapshot &&
    !devicesSnapshot.selectedDeviceAvailable &&
    !devices.some((device) => device.id === selectedDeviceId);
  const selectedDevice =
    devices.find((device) => device.id === selectedDeviceId) ?? null;
  const fallbackReason = devicesSnapshot?.fallbackReason || null;
  const lyricsSynchronized = Boolean(lyricsDocument?.synchronized);
  const syncOffsetMs = Number(lyricsDocument?.syncOffsetMs) || 0;
  const libraryBusy = Boolean(libraryAction);

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose?.();
      }}
    >
      <section
        className="settings-panel"
        role="dialog"
        aria-modal="true"
        aria-label="Application settings"
      >
        <header className="settings-header">
          <div>
            <h2 className="settings-title">Settings</h2>
            <p className="settings-subtitle">
              Local playback, lyrics, library, and appearance preferences
            </p>
          </div>
          <button
            type="button"
            className="settings-close"
            aria-label="Close settings"
            onClick={onClose}
          >
            ×
          </button>
        </header>

        <div className="settings-tabs" role="tablist" aria-label="Settings sections">
          {TABS.map((item) => (
            <button
              key={item.key}
              type="button"
              role="tab"
              aria-selected={tab === item.key}
              className={`settings-tab${tab === item.key ? " active" : ""}`}
              onClick={() => setTab(item.key)}
            >
              {item.label}
            </button>
          ))}
        </div>

        <div className="settings-body">
          {tab === "playback" && (
            <section className="settings-section" aria-label="Playback settings">
              <div className="settings-field">
                <div className="settings-field-heading">
                  <label htmlFor="settings-output-device">Audio output device</label>
                  <button
                    type="button"
                    className="settings-small-button"
                    onClick={refreshDevices}
                    disabled={devicesLoading || selectingDevice}
                  >
                    {devicesLoading ? "Refreshing…" : "Refresh devices"}
                  </button>
                </div>
                <select
                  id="settings-output-device"
                  className="settings-select"
                  value={selectedDeviceId}
                  onChange={(event) => handleSelectDevice(event.target.value)}
                  disabled={devicesLoading || selectingDevice}
                >
                  <option value="">System default</option>
                  {selectedDeviceMissing ? (
                    <option value={selectedDeviceId}>
                      Unavailable device ({selectedDeviceId})
                    </option>
                  ) : null}
                  {devices.map((device) => (
                    <option key={device.id} value={device.id}>
                      {device.name}
                      {device.isDefault ? " (system default)" : ""}
                      {device.isSelected ? " · selected" : ""}
                    </option>
                  ))}
                </select>
                <p className="settings-hint">
                  Selection is saved and restored on the next launch. If the
                  saved device disappears, playback falls back to the system
                  default and reports that here.
                </p>
                {devicesError ? (
                  <p className="settings-error" role="alert">
                    Could not query output devices: {devicesError}
                  </p>
                ) : null}
                {deviceError ? (
                  <p className="settings-error" role="alert">
                    {deviceError}
                  </p>
                ) : null}
                {fallbackReason ? (
                  <p className="settings-warning" role="status">
                    {fallbackReason}
                  </p>
                ) : null}
                {devicesSnapshot?.activeDeviceName ? (
                  <p className="settings-readout">
                    Active output: {devicesSnapshot.activeDeviceName}
                  </p>
                ) : null}
                {selectedDevice ? (
                  <p className="settings-readout">
                    Reported capabilities:{" "}
                    {selectedDevice.sampleRates?.length
                      ? `${selectedDevice.sampleRates.join(", ")} Hz`
                      : "sample rates unavailable"}
                    {" · "}
                    {selectedDevice.channels?.length
                      ? `${selectedDevice.channels.join("/")} ch`
                      : "channels unavailable"}
                    {" · "}
                    {selectedDevice.sampleFormats?.length
                      ? selectedDevice.sampleFormats.join(", ")
                      : "formats unavailable"}
                  </p>
                ) : null}
              </div>

              <div className="settings-info-block">
                <h3>Volume behavior</h3>
                <p>
                  Volume is persisted with a short debounce and restored before
                  playback on restart. The current saved volume is{" "}
                  {savedVolume == null ? "not set" : `${savedVolume}%`}.
                </p>
              </div>

              <div className="settings-info-block">
                <h3>Playback options</h3>
                <p>
                  Audio is decoded by the existing Rust engine and sent to the
                  selected CPAL output device at the source sample rate. No
                  resampler is applied; unsupported native formats are reported
                  instead of silently converted.
                </p>
              </div>
            </section>
          )}

          {tab === "lyrics" && (
            <section className="settings-section" aria-label="Lyrics settings">
              <div className="settings-field">
                <h3>Local lyrics source priority</h3>
                <ol className="settings-priority-list">
                  {LYRICS_PRIORITY.map((label) => (
                    <li key={label}>{label}</li>
                  ))}
                </ol>
                <p className="settings-hint">
                  Only local embedded tags, matching same-folder files, and
                  user-imported or user-edited lyrics are used. No online lyrics
                  service is contacted.
                </p>
              </div>

              <div className="settings-toggle-row">
                <label className="settings-toggle">
                  <input
                    type="checkbox"
                    checked={Boolean(settings.lyricsAutoScroll)}
                    onChange={(event) =>
                      handleToggleSetting("lyrics_auto_scroll", event.target.checked)
                    }
                    disabled={savingKey === "lyrics_auto_scroll"}
                  />
                  <span>Automatically center the active lyric line</span>
                </label>
                <p className="settings-hint">
                  When off, synchronized lyrics still highlight the active line
                  but the view does not scroll automatically.
                </p>
              </div>

              <div className="settings-toggle-row">
                <label className="settings-toggle">
                  <input
                    type="checkbox"
                    checked={Boolean(settings.lyricsShowSource)}
                    onChange={(event) =>
                      handleToggleSetting("lyrics_show_source", event.target.checked)
                    }
                    disabled={savingKey === "lyrics_show_source"}
                  />
                  <span>Show selected lyrics source in the Lyrics view</span>
                </label>
              </div>

              <div className="settings-field">
                <label htmlFor="settings-sync-step">Synchronization adjustment step</label>
                <select
                  id="settings-sync-step"
                  className="settings-select"
                  value={Number(settings.lyricsSyncStepMs) || 100}
                  onChange={(event) =>
                    handleToggleSetting("lyrics_sync_step_ms", event.target.value)
                  }
                  disabled={savingKey === "lyrics_sync_step_ms"}
                >
                  {LYRICS_SYNC_STEP_OPTIONS.map((step) => (
                    <option key={step} value={step}>
                      {step} ms
                    </option>
                  ))}
                </select>
                <p className="settings-hint">
                  Earlier/Later buttons shift only the displayed lyric timing.
                  Audio playback position and lyric files are never changed.
                </p>
              </div>

              <div className="settings-info-block">
                <h3>Current track adjustment</h3>
                {!activeTrack ? (
                  <p className="settings-readout">
                    Play a track to adjust its lyric synchronization.
                  </p>
                ) : (
                  <>
                    <p className="settings-readout">
                      {trackTitle(activeTrack)}
                      {lyricsDocument
                        ? ` · ${lyricsSourceIndicator(lyricsDocument) || "No local lyrics"}`
                        : ""}
                    </p>
                    {lyricsSynchronized ? (
                      <>
                        <p className="settings-readout">
                          Current adjustment: {formatSyncOffset(syncOffsetMs)}
                        </p>
                        <div className="settings-sync-buttons">
                          <button
                            type="button"
                            className="settings-small-button"
                            onClick={() => handleSyncAdjust(-lyricsSyncStepMs)}
                            disabled={syncBusy || syncOffsetMs <= -600000}
                          >
                            Earlier −{lyricsSyncStepMs} ms
                          </button>
                          <button
                            type="button"
                            className="settings-small-button"
                            onClick={() => handleSyncAdjust(lyricsSyncStepMs)}
                            disabled={syncBusy || syncOffsetMs >= 600000}
                          >
                            Later +{lyricsSyncStepMs} ms
                          </button>
                          <button
                            type="button"
                            className="settings-small-button"
                            onClick={() => handleSyncReset()}
                            disabled={syncBusy || syncOffsetMs === 0}
                          >
                            Reset
                          </button>
                        </div>
                      </>
                    ) : (
                      <p className="settings-readout">
                        Unsynchronized lyrics do not use timing adjustment.
                      </p>
                    )}
                  </>
                )}
              </div>
            </section>
          )}

          {tab === "library" && (
            <section className="settings-section" aria-label="Library settings">
              <div className="settings-field">
                <div className="settings-field-heading">
                  <h3>Music folders</h3>
                  <div className="settings-inline-actions">
                    <button
                      type="button"
                      className="settings-small-button"
                      onClick={onAddFolders}
                      disabled={libraryBusy}
                    >
                      Add folder
                    </button>
                    <button
                      type="button"
                      className="settings-small-button"
                      onClick={onRescan}
                      disabled={libraryBusy}
                    >
                      {libraryAction === "scanning" ? "Scanning…" : "Rescan library"}
                    </button>
                  </div>
                </div>
                {libraryProgress ? (
                  <p className="settings-readout" role="status">
                    Scanning {libraryProgress.foldersScanned}/
                    {libraryProgress.foldersTotal} folders ·{" "}
                    {libraryProgress.tracksIndexed} indexed ·{" "}
                    {libraryProgress.skippedCount} skipped
                  </p>
                ) : null}
                {libraryError ? (
                  <p className="settings-error" role="status">
                    {libraryError}
                  </p>
                ) : null}
                {libraryFolders.length === 0 ? (
                  <p className="settings-readout">
                    No music folders selected yet. Add a folder containing FLAC
                    or WAV files.
                  </p>
                ) : (
                  <ul className="settings-folder-list">
                    {libraryFolders.map((folder) => (
                      <li key={folder.id}>
                        <span className="settings-folder-path" title={folder.path}>
                          {folder.path}
                        </span>
                        <span className="settings-folder-count">
                          {folder.trackCount} tracks
                        </span>
                        <button
                          type="button"
                          className="settings-small-button"
                          onClick={() => onRemoveFolder?.(folder.id)}
                          disabled={libraryBusy}
                        >
                          Remove
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
              <p className="settings-hint">
                Music files are opened read-only during scans. Removing a folder
                only removes the library index entries; files on disk are not
                deleted.
              </p>
              <div className="settings-info-block">
                <div className="settings-field-heading">
                  <h3>Library file health</h3>
                  <button
                    type="button"
                    className="settings-small-button"
                    onClick={handleCheckFiles}
                    disabled={fileStatusLoading}
                  >
                    {fileStatusLoading ? "Checking…" : "Check music files"}
                  </button>
                </div>
                <p className="settings-hint">
                  Read-only check of active-library audio files. It never
                  changes the library or deletes tracks. Tracks from removed
                  folders remain preserved as offline playlist records and are
                  not included in this active check. If files are missing,
                  reconnect or restore the folder path and rescan. Rescanning
                  preserves entries when a folder is temporarily unavailable.
                </p>
                {fileStatusError ? (
                  <p className="settings-error" role="alert">
                    {fileStatusError}
                  </p>
                ) : null}
                {fileStatus ? (
                  <>
                    <p className="settings-readout">
                      {fileStatus.available} of {fileStatus.total} indexed tracks
                      are readable.
                      {fileStatus.missing > 0
                        ? ` ${fileStatus.missing} missing or unreadable.`
                        : " No missing files detected."}
                    </p>
                    {fileStatus.missingFiles?.length > 0 ? (
                      <ul className="settings-missing-list">
                        {fileStatus.missingFiles.map((name) => (
                          <li key={name}>{name}</li>
                        ))}
                      </ul>
                    ) : null}
                  </>
                ) : null}
              </div>
            </section>
          )}

          {tab === "data" && (
            <section className="settings-section" aria-label="Backup and restore">
              <div className="settings-field">
                <h3>Application data backup</h3>
                <p className="settings-hint">
                  Creates a versioned .mmpbackup file containing the SQLite
                  library database (tracks, playlists, queue, playback session,
                  settings, imported lyrics, and lyrics sync offsets) plus
                  application-managed artwork. Original music files are never
                  included or modified.
                </p>
                <button
                  type="button"
                  className="settings-small-button"
                  onClick={handleCreateBackup}
                  disabled={backupBusy !== null}
                >
                  {backupBusy === "create"
                    ? "Creating backup…"
                    : "Create backup…"}
                </button>
              </div>

              <div className="settings-field">
                <h3>Restore from backup</h3>
                <p className="settings-hint">
                  Choose a local .mmpbackup file. You will review and confirm
                  before any current data is replaced. A safety backup of the
                  current state is created first. Music files are never
                  overwritten.
                </p>
                <button
                  type="button"
                  className="settings-small-button"
                  onClick={handleChooseRestore}
                  disabled={backupBusy !== null}
                >
                  {backupBusy === "restore"
                    ? "Opening backup…"
                    : "Choose backup to restore…"}
                </button>
              </div>

              {backupMessage ? (
                <p className="settings-readout" role="status">
                  {backupMessage}
                </p>
              ) : null}
              {backupError ? (
                <p className="settings-error" role="alert">
                  {backupError}
                </p>
              ) : null}
            </section>
          )}

          {tab === "appearance" && (
            <section className="settings-section" aria-label="Appearance settings">
              <div className="settings-field">
                <label htmlFor="settings-ui-scale">Interface scale</label>
                <div className="settings-scale-row">
                  <select
                    id="settings-ui-scale"
                    className="settings-select"
                    value={String(settings.uiScale ?? DEFAULT_UI_SCALE)}
                    onChange={(event) =>
                      handleToggleSetting("ui_scale", Number(event.target.value))
                    }
                    disabled={savingKey === "ui_scale"}
                  >
                    {UI_SCALE_OPTIONS.map((scale) => (
                      <option key={scale} value={scale}>
                        {scale}%{scale === DEFAULT_UI_SCALE ? " (Default)" : ""}
                      </option>
                    ))}
                  </select>
                  <button
                    type="button"
                    className="settings-small-button"
                    onClick={() =>
                      handleToggleSetting("ui_scale", DEFAULT_UI_SCALE)
                    }
                    disabled={
                      savingKey === "ui_scale" ||
                      Number(settings.uiScale ?? DEFAULT_UI_SCALE) ===
                        DEFAULT_UI_SCALE
                    }
                  >
                    Reset to 100%
                  </button>
                </div>
                <p className="settings-hint">
                  Scales the entire interface — text, icons, controls, dialogs,
                  spacing, and layout — using the Tauri webview zoom. Supported
                  range is 85%–125%; default is 100%.
                </p>
              </div>

              <div className="settings-field">
                <label htmlFor="settings-track-density">Library track density</label>
                <select
                  id="settings-track-density"
                  className="settings-select"
                  value={settings.trackDensity || "comfortable"}
                  onChange={(event) =>
                    handleToggleSetting("track_density", event.target.value)
                  }
                  disabled={savingKey === "track_density"}
                >
                  <option value="comfortable">Comfortable</option>
                  <option value="compact">Compact</option>
                </select>
                <p className="settings-hint">
                  Compact rows show more tracks at the default window size.
                </p>
              </div>

              <div className="settings-field">
                <label htmlFor="settings-lyrics-font">Lyrics text size</label>
                <select
                  id="settings-lyrics-font"
                  className="settings-select"
                  value={settings.lyricsFontSize || "normal"}
                  onChange={(event) =>
                    handleToggleSetting("lyrics_font_size", event.target.value)
                  }
                  disabled={savingKey === "lyrics_font_size"}
                >
                  <option value="normal">Normal</option>
                  <option value="large">Large</option>
                </select>
              </div>

              <div className="settings-info-block">
                <h3>Theme</h3>
                <p className="settings-hint">
                  This build uses the existing dark translucent theme. Theme
                  switching is not part of the current styling architecture.
                </p>
              </div>
            </section>
          )}

          {tab === "shortcuts" && (
            <section className="settings-section" aria-label="Keyboard shortcuts">
              {KEYBOARD_SHORTCUT_GROUPS.map((group) => (
                <div className="settings-info-block" key={group.title}>
                  <h3>{group.title}</h3>
                  <ul className="settings-shortcuts-list">
                    {group.items.map((item) => (
                      <li key={item.action}>
                        <kbd>{item.keys}</kbd>
                        <span>{item.action}</span>
                      </li>
                    ))}
                  </ul>
                </div>
              ))}
              <p className="settings-hint">
                Shortcuts are inactive inside text fields, sliders, open menus,
                and modal dialogs so normal typing and control interaction are
                not interrupted.
              </p>
            </section>
          )}

          {tab === "about" && (
            <section className="settings-section" aria-label="About My Music Player">
              <div className="settings-about-header">
                <img
                  className="settings-about-icon"
                  src={appIcon}
                  alt={`${appInfo.name} icon`}
                  width="52"
                  height="52"
                />
                <div className="settings-about-heading">
                  <h3 className="settings-about-title">{appInfo.name}</h3>
                  <p className="settings-about-version">
                    Version {appInfo.version}
                  </p>
                  <p className="settings-hint">
                    Local lossless FLAC and WAV music player
                  </p>
                </div>
              </div>

              <div className="settings-info-block">
                <h3>Application details</h3>
                <dl className="settings-about-meta">
                  <div>
                    <dt>Identifier</dt>
                    <dd>{APP_IDENTIFIER}</dd>
                  </div>
                  <div>
                    <dt>Supported formats</dt>
                    <dd>FLAC, WAV</dd>
                  </div>
                  <div>
                    <dt>Storage &amp; privacy</dt>
                    <dd>Local-first and offline; no online services</dd>
                  </div>
                  <div>
                    <dt>Copyright</dt>
                    <dd>Copyright © 2026</dd>
                  </div>
                </dl>
              </div>
            </section>
          )}

          {settingError ? (
            <p className="settings-error" role="alert">
              {settingError}
            </p>
          ) : null}
        </div>

        <footer className="settings-footer">
          <button type="button" className="dialog-button primary" onClick={onClose}>
            Done
          </button>
        </footer>
      </section>
    </div>
  );

  function handleToggleSetting(key, value) {
    return handleSave(key, value);
  }
}
