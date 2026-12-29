/**
 * Pure transport/view helpers shared by PlayerBar and NowPlayingView.
 */

export function clampSeekTarget(positionMs, durationMs) {
  const value = Number(positionMs);
  if (!Number.isFinite(value)) return 0;
  const duration = Number(durationMs);
  if (Number.isFinite(duration) && duration > 0) {
    return Math.max(0, Math.min(duration, value));
  }
  return Math.max(0, value);
}

export function getTransportState({
  playerState,
  hasActiveTrack = false,
  isLoading = false,
  queueCount = 0,
}) {
  const status = playerState?.status ?? "stopped";
  const hasTrack = Boolean(playerState?.path || hasActiveTrack);
  const isPlaying = status === "playing";
  const durationNumber = Number(playerState?.durationMs);
  const durationMs =
    Number.isFinite(durationNumber) && durationNumber > 0
      ? durationNumber
      : 0;
  const positionNumber = Number(playerState?.positionMs);
  const positionMs =
    Number.isFinite(positionNumber) && positionNumber > 0
      ? positionNumber
      : 0;
  const clampedPositionMs =
    durationMs > 0
      ? Math.min(positionMs, durationMs)
      : Math.max(0, positionMs);
  const seekable = hasTrack && durationMs > 0 && status !== "stopped" && !isLoading;
  const canTogglePlay =
    !isLoading &&
    (isPlaying ||
      status === "paused" ||
      (status === "stopped" && (hasTrack || queueCount > 0)));
  return {
    status,
    hasTrack,
    isPlaying,
    durationMs,
    positionMs,
    clampedPositionMs,
    seekable,
    canTogglePlay,
  };
}

export const PLAYER_VIEW_MODES = ["nowplaying", "lyrics"];

export function normalizePlayerViewMode(mode) {
  return PLAYER_VIEW_MODES.includes(mode) ? mode : null;
}
