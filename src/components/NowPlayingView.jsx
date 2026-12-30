import { useEffect, useRef, useState } from "react";
import AlbumArtwork from "./AlbumArtwork";
import IconButton from "./IconButton";
import LyricsView from "./LyricsView";
import { trackAlbum, trackArtist, trackTitle } from "../trackFormat";
import { isDeviceError } from "../playbackErrors";
import { clampSeekTarget, getTransportState } from "../playbackUiUtils";

function formatTime(ms) {
  if (!Number.isFinite(ms)) return "--:--";
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

function repeatLabel(mode) {
  if (mode === "one") return "Repeat one";
  if (mode === "all") return "Repeat all";
  return "Repeat off";
}

function formatSampleRate(rate) {
  if (!Number.isFinite(rate) || rate <= 0) return null;
  const khz = rate / 1000;
  return `${khz.toFixed(2).replace(/\.?0+$/, "")} kHz`;
}

export default function NowPlayingView({
  mode = "nowplaying",
  onModeChange,
  onClose,
  playerState,
  activeTrack,
  error = null,
  audioError = null,
  onRetry = null,
  isLoading = false,
  shuffle = false,
  repeatMode = "off",
  queueOpen = false,
  queueCount = 0,
  upcomingCount = 0,
  canNext = false,
  canPrevious = false,
  onTogglePlay,
  onSeek,
  onSetVolume,
  onPrevious,
  onNext,
  onToggleShuffle,
  onCycleRepeat,
  onToggleQueue,
  onShowDetails,
  lyricsDocument = null,
  lyricsLoading = false,
  lyricsError = null,
  lyricsAutoScroll = true,
  lyricsShowSource = true,
  lyricsFontSize = "normal",
  lyricsSyncStepMs = 100,
  lyricsSyncBusy = false,
  muted = false,
  onToggleMute = null,
  onImportLyrics = null,
  onEditLyrics = null,
  onRemoveLyrics = null,
  onAdjustLyricsSync = null,
  onResetLyricsSync = null,
  queuePanel = null,
}) {
  const [seekDraftMs, setSeekDraftMs] = useState(null);
  const seekDraftRef = useRef(null);
  const seekingRef = useRef(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    seekDraftRef.current = null;
    setSeekDraftMs(null);
  }, [playerState.path]);

  const {
    status,
    hasTrack,
    isPlaying,
    durationMs,
    clampedPositionMs,
    seekable,
    canTogglePlay,
  } = getTransportState({
    playerState: {
      ...playerState,
      durationMs: playerState.durationMs ?? activeTrack?.durationMs ?? null,
    },
    hasActiveTrack: Boolean(activeTrack),
    isLoading,
    queueCount,
  });
  const displayedMs = seekDraftMs ?? clampedPositionMs;
  const progressValue =
    durationMs > 0 ? Math.min(displayedMs, durationMs) : 0;
  const progressPercent =
    durationMs > 0
      ? Math.min(100, Math.max(0, (progressValue / durationMs) * 100))
      : 0;
  const title = activeTrack ? trackTitle(activeTrack) : "";
  const artist = activeTrack
    ? `${trackArtist(activeTrack)}${activeTrack.offline ? " · Offline" : ""}`
    : "";
  const album = activeTrack ? trackAlbum(activeTrack) : "";
  const formatParts = [];
  if (activeTrack?.sampleRate) {
    const rate = formatSampleRate(activeTrack.sampleRate);
    if (rate) formatParts.push(rate);
  }
  if (activeTrack?.bitDepth) formatParts.push(`${activeTrack.bitDepth}-bit`);
  if (activeTrack?.channels === 1) formatParts.push("Mono");
  else if (activeTrack?.channels === 2) formatParts.push("Stereo");
  const formatLine = formatParts.join(" · ");

  function handleSeekChange(event) {
    const value = Number(event.target.value);
    if (!Number.isFinite(value)) return;
    const clamped = clampSeekTarget(value, durationMs);
    seekDraftRef.current = clamped;
    setSeekDraftMs(clamped);
  }

  async function commitSeek() {
    const value = seekDraftRef.current;
    if (value == null || seekingRef.current) return;
    seekingRef.current = true;
    try {
      await onSeek(value);
    } finally {
      seekingRef.current = false;
      if (seekDraftRef.current === value) {
        seekDraftRef.current = null;
        if (mountedRef.current) setSeekDraftMs(null);
      }
    }
  }

  const volume = Number.isFinite(Number(playerState.volume))
    ? Number(playerState.volume)
    : 100;
  const deviceError = audioError ? isDeviceError(audioError) : false;
  const errorTooltip = audioError?.detail
    ? `${error}\n${audioError.detail}\n(${audioError.kind})`
    : audioError?.kind
      ? `${error}\n(${audioError.kind})`
      : error;

  function renderArtwork() {
    return (
      <AlbumArtwork
        path={activeTrack?.artworkPath}
        size={null}
        className="now-playing-art"
        alt={activeTrack ? `${album} artwork` : "Album artwork"}
      />
    );
  }

  return (
    <div
      className="now-playing-overlay"
      role="dialog"
      aria-modal="true"
      aria-label={mode === "lyrics" ? "Lyrics" : "Now Playing"}
    >
      <div className="now-playing-shell">
        <header className="now-playing-header">
          <div className="now-playing-header-left">
            <button
              type="button"
              className="now-playing-back"
              onClick={onClose}
              aria-label="Close expanded player"
              title="Back to library"
            >
              <svg
                viewBox="0 0 24 24"
                width="18"
                height="18"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                <path d="m15 18-6-6 6-6" />
              </svg>
            </button>
            <span className="now-playing-heading">
              {mode === "lyrics" ? "Lyrics" : "Now Playing"}
            </span>
          </div>
          <div className="now-playing-tabs" role="tablist" aria-label="Player views">
            <button
              type="button"
              role="tab"
              aria-selected={mode === "nowplaying"}
              className={`now-playing-tab${mode === "nowplaying" ? " active" : ""}`}
              onClick={() => onModeChange?.("nowplaying")}
            >
              Now Playing
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={mode === "lyrics"}
              className={`now-playing-tab${mode === "lyrics" ? " active" : ""}`}
              onClick={() => onModeChange?.("lyrics")}
            >
              Lyrics
            </button>
          </div>
          <button
            type="button"
            className="now-playing-close"
            onClick={onClose}
            aria-label="Close expanded player"
            title="Close"
          >
            ×
          </button>
        </header>

        {mode === "lyrics" ? (
          <div className="now-playing-stage now-playing-lyrics-stage">
            <aside className="now-playing-side">
              {hasTrack ? (
                renderArtwork()
              ) : (
                <div className="now-playing-art-placeholder" aria-hidden="true">
                  &#9835;
                </div>
              )}
              <div className="now-playing-meta">
                <span className="now-playing-eyebrow">Now Playing</span>
                <h2 className="now-playing-title">
                  {hasTrack ? title : "No track loaded"}
                </h2>
                {hasTrack && (
                  <>
                    <p className="now-playing-artist">{artist}</p>
                    <p className="now-playing-album">{album}</p>
                    {(formatLine || activeTrack?.codec) && (
                      <p className="now-playing-format">
                        {[
                          activeTrack?.format?.toUpperCase(),
                          activeTrack?.codec,
                          formatLine,
                        ]
                          .filter(Boolean)
                          .join(" · ")}
                      </p>
                    )}
                  </>
                )}
              </div>
              {hasTrack && (
                <div className="now-playing-side-actions">
                  <button
                    type="button"
                    className="now-playing-action"
                    onClick={() => onShowDetails?.(activeTrack)}
                  >
                    Track details
                  </button>
                  <button
                    type="button"
                    className={`now-playing-action${queueOpen ? " active" : ""}`}
                    onClick={onToggleQueue}
                    aria-pressed={queueOpen}
                  >
                    Queue{queueCount > 0 ? ` (${queueCount})` : ""}
                  </button>
                </div>
              )}
            </aside>
            <section className="now-playing-lyrics-panel" aria-label="Lyrics">
              {hasTrack ? (
                <LyricsView
                  document={lyricsDocument}
                  loading={lyricsLoading}
                  error={lyricsError}
                  positionMs={clampedPositionMs}
                  onSeek={onSeek}
                  onImport={onImportLyrics}
                  onEdit={onEditLyrics}
                  onRemove={onRemoveLyrics}
                  syncStepMs={lyricsSyncStepMs}
                  onAdjustSync={onAdjustLyricsSync}
                  onResetSync={onResetLyricsSync}
                  syncBusy={lyricsSyncBusy}
                  autoScroll={lyricsAutoScroll}
                  showSource={lyricsShowSource}
                  fontSize={lyricsFontSize}
                />
              ) : (
                <div className="lyrics-empty" role="status">
                  <p className="lyrics-empty-title">Nothing playing</p>
                  <p className="lyrics-empty-subtitle">
                    Play a track to view its local lyrics.
                  </p>
                </div>
              )}
            </section>
          </div>
        ) : (
          <div className="now-playing-stage now-playing-main-stage">
            <div className="now-playing-art-column">
              {hasTrack ? (
                renderArtwork()
              ) : (
                <div className="now-playing-art-placeholder" aria-hidden="true">
                  &#9835;
                </div>
              )}
            </div>
            <div className="now-playing-info-column">
              <span className="now-playing-eyebrow">
                {isPlaying
                  ? "Now Playing"
                  : status === "paused"
                    ? "Paused"
                    : "Ready"}
              </span>
              <div className="now-playing-meta">
                <h2 className="now-playing-title">
                  {hasTrack ? title : "No track loaded"}
                </h2>
                {hasTrack ? (
                  <>
                    <p className="now-playing-artist">{artist}</p>
                    <p className="now-playing-album">{album}</p>
                    {(formatLine || activeTrack?.codec) && (
                      <p className="now-playing-format">
                        {[
                          activeTrack?.format?.toUpperCase(),
                          activeTrack?.codec,
                          formatLine,
                        ]
                          .filter(Boolean)
                          .join(" · ")}
                      </p>
                    )}
                  </>
                ) : (
                  <p className="now-playing-album">
                    Choose a track from your library to start listening.
                  </p>
                )}
              </div>
              {hasTrack && (
                <div className="now-playing-actions">
                  <button
                    type="button"
                    className="now-playing-action now-playing-action-primary"
                    onClick={() => onModeChange?.("lyrics")}
                  >
                    View lyrics
                  </button>
                  <button
                    type="button"
                    className={`now-playing-action${queueOpen ? " active" : ""}`}
                    onClick={onToggleQueue}
                    aria-pressed={queueOpen}
                  >
                    Queue{queueCount > 0 ? ` (${queueCount})` : ""}
                  </button>
                  <button
                    type="button"
                    className="now-playing-action"
                    onClick={() => onShowDetails?.(activeTrack)}
                  >
                    Track details
                  </button>
                </div>
              )}
            </div>
          </div>
        )}

        {error && (
          <div className="now-playing-error-row" role="alert">
            <span
              className={`player-track-error${deviceError ? " player-error-device" : ""}`}
              title={errorTooltip}
            >
              {error}
            </span>
            {audioError?.recoverable && onRetry && (
              <button
                type="button"
                className="player-error-retry"
                onClick={onRetry}
                title={audioError.detail ? `Retry playback (${audioError.detail})` : "Retry playback"}
              >
                Retry
              </button>
            )}
          </div>
        )}

        <div className="now-playing-transport">
          <div className="now-playing-progress">
            <span className="player-time">
              {hasTrack ? formatTime(displayedMs) : "--:--"}
            </span>
            <input
              type="range"
              className="progress-bar"
              min="0"
              max={durationMs > 0 ? durationMs : 100}
              step="100"
              value={durationMs > 0 ? Math.min(displayedMs, durationMs) : 0}
              onChange={handleSeekChange}
              onPointerUp={commitSeek}
              onMouseUp={commitSeek}
              onTouchEnd={commitSeek}
              onKeyUp={commitSeek}
              onBlur={commitSeek}
              disabled={!seekable}
              aria-label="Seek"
              aria-valuetext={hasTrack ? formatTime(displayedMs) : undefined}
              style={{ "--range-progress": `${progressPercent}%` }}
            />
            <span className="player-time">
              {durationMs > 0 ? formatTime(durationMs) : "--:--"}
            </span>
          </div>

          <div className="now-playing-controls-row">
            <div className="now-playing-controls">
              <IconButton
                label={`Shuffle ${shuffle ? "on" : "off"}`}
                onClick={onToggleShuffle}
                active={shuffle}
                pressed={shuffle}
              >
                <svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="M16 3h5v5" />
                  <path d="M4 20 21 3" />
                  <path d="M21 16v5h-5" />
                  <path d="m15 15 6 6" />
                  <path d="m4 4 5 5" />
                </svg>
              </IconButton>
              <IconButton
                label="Previous"
                shortcut="Ctrl+←"
                onClick={onPrevious}
                disabled={!canPrevious}
                className="now-playing-skip"
              >
                <svg viewBox="0 0 24 24" width="21" height="21" fill="currentColor" aria-hidden="true">
                  <path d="M6 6h2v12H6zM20 6l-10 6 10 6z" />
                </svg>
              </IconButton>
              <IconButton
                label={isLoading ? "Loading…" : isPlaying ? "Pause" : "Play"}
                shortcut="Space"
                onClick={onTogglePlay}
                disabled={!canTogglePlay}
                className="play-pause-button now-playing-play"
              >
                {isPlaying ? (
                  <svg viewBox="0 0 24 24" width="26" height="26" fill="currentColor" aria-hidden="true">
                    <path d="M6 5h4v14H6zM14 5h4v14h-4z" />
                  </svg>
                ) : (
                  <svg viewBox="0 0 24 24" width="26" height="26" fill="currentColor" aria-hidden="true">
                    <path d="M8 5v14l11-7z" />
                  </svg>
                )}
              </IconButton>
              <IconButton
                label="Next"
                shortcut="Ctrl+→"
                onClick={onNext}
                disabled={!canNext}
                className="now-playing-skip"
              >
                <svg viewBox="0 0 24 24" width="21" height="21" fill="currentColor" aria-hidden="true">
                  <path d="M16 6h2v12h-2zM4 6l10 6-10 6z" />
                </svg>
              </IconButton>
              <IconButton
                label={`${repeatLabel(repeatMode)}. Click to change.`}
                onClick={onCycleRepeat}
                active={repeatMode !== "off"}
                pressed={repeatMode !== "off"}
              >
                <svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                  <path d="m17 2 4 4-4 4" />
                  <path d="M3 11V9a4 4 0 0 1 4-4h14" />
                  <path d="m7 22-4-4 4-4" />
                  <path d="M21 13v2a4 4 0 0 1-4 4H3" />
                </svg>
                {repeatMode === "one" && (
                  <span className="repeat-one-badge" aria-hidden="true">
                    1
                  </span>
                )}
              </IconButton>
            </div>

            <div className="now-playing-volume">
              {onToggleMute ? (
                <button
                  type="button"
                  className={`volume-mute-button${muted ? " muted" : ""}`}
                  aria-label={muted ? "Unmute" : "Mute"}
                  aria-pressed={muted}
                  title={muted ? "Unmute (Ctrl+M)" : "Mute (Ctrl+M)"}
                  onClick={onToggleMute}
                >
                  <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M3 9v6h4l5 4V5L7 9H3z" fill="currentColor" stroke="none" />
                    {muted ? (
                      <path d="M16 9l5 6M21 9l-5 6" />
                    ) : (
                      <>
                        <path d="M16 8a5 5 0 0 1 0 8" />
                        <path d="M18.5 5.5a9 9 0 0 1 0 13" />
                      </>
                    )}
                  </svg>
                </button>
              ) : (
                <svg viewBox="0 0 24 24" width="18" height="18" fill="currentColor" aria-hidden="true">
                  <path d="M3 9v6h4l5 4V5L7 9H3z" />
                  <path d="M16 8a5 5 0 0 1 0 8M18.5 5.5a9 9 0 0 1 0 13" />
                </svg>
              )}
              <input
                type="range"
                className="volume-bar"
                min="0"
                max="100"
                step="1"
                value={volume}
                onChange={(event) => onSetVolume?.(Number(event.target.value))}
                aria-label="Volume"
                aria-valuetext={`${volume}%`}
                title="Volume (Ctrl+↑ / Ctrl+↓, Ctrl+M to mute)"
                style={{ "--range-progress": `${volume}%` }}
              />
            </div>
          </div>
          <div className="now-playing-queue-hint">
            {queueCount} {queueCount === 1 ? "item" : "items"} · {upcomingCount}{" "}
            upcoming
          </div>
        </div>

        {queuePanel}
      </div>
    </div>
  );
}
