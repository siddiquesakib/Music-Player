import { useEffect, useRef, useState } from "react";
import AlbumArtwork from "./AlbumArtwork";
import IconButton from "./IconButton";
import { trackAlbum, trackArtist, trackTitle } from "../trackFormat";
import { isDeviceError } from "../playbackErrors";
import { clampSeekTarget, getTransportState } from "../playbackUiUtils";

function repeatLabel(mode) {
  if (mode === "one") return "Repeat one";
  if (mode === "all") return "Repeat all";
  return "Repeat off";
}

export default function PlayerBar({
  playerState,
  activeTrack,
  error,
  audioError = null,
  onRetry = null,
  isLoading,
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
  onOpenNowPlaying = null,
  onOpenLyrics = null,
  muted = false,
  onToggleMute = null,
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

  // Reset any in-progress drag when the engine switches tracks.
  useEffect(() => {
    seekDraftRef.current = null;
    setSeekDraftMs(null);
  }, [playerState.path]);

  const {
    hasTrack,
    isPlaying,
    durationMs,
    clampedPositionMs,
    seekable,
    canTogglePlay,
  } = getTransportState({
    playerState,
    hasActiveTrack: Boolean(activeTrack),
    isLoading,
    queueCount,
  });
  const displayedMs = seekDraftMs ?? clampedPositionMs;
  const progressPercent =
    durationMs > 0
      ? Math.min(
          100,
          Math.max(0, (Math.min(displayedMs, durationMs) / durationMs) * 100),
        )
      : 0;
  const title = hasTrack
    ? activeTrack
      ? trackTitle(activeTrack)
      : fileNameFromPath(playerState.path)
    : "";

  const queueLabel = `Play queue (${queueCount} ${
    queueCount === 1 ? "item" : "items"
  }, ${upcomingCount} upcoming)`;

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

  return (
    <footer className="player-bar">
      <div className="player-track">
        {hasTrack ? (
          <>
            <AlbumArtwork
              path={activeTrack?.artworkPath}
              size={56}
              alt={activeTrack ? `${trackAlbum(activeTrack)} artwork` : "Album artwork"}
            />
            <div className="player-track-meta">
              <span className="player-track-title" title={playerState.path}>
                {title}
              </span>
              <span className="player-track-artist">
                {activeTrack
                  ? `${trackArtist(activeTrack)}${
                      activeTrack.offline ? " · Offline" : ""
                    } · `
                  : ""}
                {describeTrack(playerState, isLoading)}
              </span>
              <PlayerError
                error={error}
                audioError={audioError}
                onRetry={onRetry}
              />
            </div>
          </>
        ) : (
          <div className="player-track-meta">
            <span className="player-empty">
              {isLoading ? "Loading…" : "No track loaded"}
            </span>
            <PlayerError
              error={error}
              audioError={audioError}
              onRetry={onRetry}
            />
          </div>
        )}
      </div>

      <div className="player-controls">
        <div className="player-controls-buttons">
          <IconButton
            label={`Shuffle ${shuffle ? "on" : "off"}`}
            onClick={onToggleShuffle}
            active={shuffle}
            pressed={shuffle}
          >
            <svg
              viewBox="0 0 24 24"
              width="17"
              height="17"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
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
          >
            <svg viewBox="0 0 24 24" width="18" height="18" fill="currentColor" aria-hidden="true">
              <path d="M6 6h2v12H6zM20 6l-10 6 10 6z" />
            </svg>
          </IconButton>
          <IconButton
            label={isLoading ? "Loading…" : isPlaying ? "Pause" : "Play"}
            shortcut="Space"
            onClick={onTogglePlay}
            disabled={!canTogglePlay}
            className="play-pause-button"
          >
            {isPlaying ? (
              <svg viewBox="0 0 24 24" width="22" height="22" fill="currentColor" aria-hidden="true">
                <path d="M6 5h4v14H6zM14 5h4v14h-4z" />
              </svg>
            ) : (
              <svg viewBox="0 0 24 24" width="22" height="22" fill="currentColor" aria-hidden="true">
                <path d="M8 5v14l11-7z" />
              </svg>
            )}
          </IconButton>
          <IconButton
            label="Next"
            shortcut="Ctrl+→"
            onClick={onNext}
            disabled={!canNext}
          >
            <svg viewBox="0 0 24 24" width="18" height="18" fill="currentColor" aria-hidden="true">
              <path d="M16 6h2v12h-2zM4 6l10 6-10 6z" />
            </svg>
          </IconButton>
          <IconButton
            label={`${repeatLabel(repeatMode)}. Click to change.`}
            onClick={onCycleRepeat}
            active={repeatMode !== "off"}
            pressed={repeatMode !== "off"}
          >
            <svg
              viewBox="0 0 24 24"
              width="17"
              height="17"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.8"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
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
          <IconButton
            label={queueLabel}
            onClick={onToggleQueue}
            active={queueOpen}
            pressed={queueOpen}
            className="queue-toggle-button"
          >
            <svg viewBox="0 0 24 24" width="18" height="18" fill="currentColor" aria-hidden="true">
              <path d="M3 5h18v2H3zM3 10.5h18v2H3zM3 16h11v2H3z" />
            </svg>
            {upcomingCount > 0 && (
              <span className="queue-badge" aria-hidden="true">
                {upcomingCount > 99 ? "99+" : upcomingCount}
              </span>
            )}
          </IconButton>
          <IconButton
            label="Open Lyrics"
            onClick={onOpenLyrics}
            className="player-lyrics-button"
          >
            <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M4 6h16M4 11h11M4 16h14M4 21h8" />
            </svg>
          </IconButton>
          <IconButton
            label="Open Now Playing"
            onClick={onOpenNowPlaying}
            className="player-expand-button"
          >
            <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="m7 14 5-5 5 5" />
              <path d="M12 9v11" />
            </svg>
          </IconButton>
        </div>
        <div className="player-progress">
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
      </div>

      <div className="player-volume">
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
          value={playerState.volume}
          onChange={(e) => onSetVolume(Number(e.target.value))}
          aria-label="Volume"
          aria-valuetext={`${playerState.volume}%`}
          title="Volume (Ctrl+↑ / Ctrl+↓, Ctrl+M to mute)"
          style={{ "--range-progress": `${playerState.volume}%` }}
        />
      </div>
    </footer>
  );
}

function PlayerError({ error, audioError, onRetry }) {
  if (!error) return null;
  const deviceError = audioError ? isDeviceError(audioError) : false;
  const detail = audioError?.detail;
  const tooltip = detail
    ? `${error}\n${detail}\n(${audioError.kind})`
    : audioError?.kind
      ? `${error}\n(${audioError.kind})`
      : error;
  const showRetry = Boolean(audioError?.recoverable && onRetry);
  return (
    <span className="player-error-row">
      <span
        className={`player-track-error${deviceError ? " player-error-device" : ""}`}
        role="alert"
        title={tooltip}
      >
        {error}
      </span>
      {showRetry && (
        <button
          type="button"
          className="player-error-retry"
          onClick={onRetry}
          title={detail ? `Retry playback (${detail})` : "Retry playback"}
        >
          Retry
        </button>
      )}
    </span>
  );
}

function fileNameFromPath(path) {
  if (!path) return "";
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

function formatTime(ms) {
  if (!Number.isFinite(ms)) return "--:--";
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

function formatSampleRate(rate) {
  const khz = rate / 1000;
  return `${khz.toFixed(2).replace(/\.?0+$/, "")} kHz`;
}

function describeTrack(playerState, isLoading) {
  const parts = [];
  if (playerState.sampleRate) parts.push(formatSampleRate(playerState.sampleRate));
  if (playerState.bitsPerSample) parts.push(`${playerState.bitsPerSample}-bit`);
  if (playerState.channels === 1) parts.push("Mono");
  else if (playerState.channels === 2) parts.push("Stereo");
  else if (playerState.channels) parts.push(`${playerState.channels} ch`);

  let statusLabel = "Stopped";
  if (isLoading) statusLabel = "Loading…";
  else if (playerState.status === "playing") statusLabel = "Playing";
  else if (playerState.status === "paused") statusLabel = "Paused";

  const format = parts.join(" · ");
  return format ? `${statusLabel} · ${format}` : statusLabel;
}
