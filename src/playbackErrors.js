/**
 * Structured audio error helpers shared by useAudioPlayer and the playback
 * controller. Pure ES module so it can run under Node's built-in test runner.
 */

export const TRACK_ERROR_KINDS = new Set([
  "file_not_found",
  "permission_denied",
  "unsupported_format",
  "corrupt_file",
  "decoder_error",
]);

export const DEVICE_ERROR_KINDS = new Set([
  "output_device_unavailable",
  "output_stream_failed",
  "output_format_unsupported",
  "audio_stalled",
  "engine_error",
]);

export const RECOVERABLE_DEVICE_KINDS = new Set([
  "output_device_unavailable",
  "output_stream_failed",
  "audio_stalled",
  "engine_error",
]);

export const AUDIO_ERROR_KINDS = new Set([
  ...TRACK_ERROR_KINDS,
  ...DEVICE_ERROR_KINDS,
]);

const DEFAULT_MESSAGES = {
  file_not_found: "The audio file could not be found.",
  permission_denied: "Permission was denied while reading the audio file.",
  unsupported_format: "This audio file format is not supported.",
  corrupt_file: "The audio file appears to be corrupted.",
  decoder_error: "The audio file could not be decoded.",
  output_device_unavailable: "No audio output device is available.",
  output_stream_failed: "The audio output stream failed.",
  output_format_unsupported:
    "The audio output device does not support this audio format.",
  audio_stalled: "Audio playback stopped responding.",
  engine_error: "The audio engine encountered an error.",
};

function finiteNumberOrNull(value) {
  if (value == null || value === "") return null;
  const number = Number(value);
  return Number.isFinite(number) ? number : null;
}

export function normalizeAudioError(raw, fallback = {}) {
  let source = raw;
  if (typeof raw === "string") {
    source = { message: raw };
  } else if (!raw || typeof raw !== "object") {
    source = {};
  }

  const fallbackKind = AUDIO_ERROR_KINDS.has(fallback.kind)
    ? fallback.kind
    : "engine_error";
  const kind = AUDIO_ERROR_KINDS.has(source.kind)
    ? source.kind
    : fallbackKind;

  const sourceMessage =
    typeof source.message === "string" ? source.message.trim() : "";
  const fallbackMessage =
    typeof fallback.message === "string" ? fallback.message.trim() : "";
  const message =
    sourceMessage || fallbackMessage || DEFAULT_MESSAGES[kind];

  const playbackId =
    finiteNumberOrNull(source.playbackId ?? source.playback_id) ??
    finiteNumberOrNull(fallback.playbackId) ??
    0;
  const stateRevision =
    finiteNumberOrNull(source.stateRevision ?? source.state_revision) ??
    finiteNumberOrNull(fallback.stateRevision);

  const recoverable =
    typeof source.recoverable === "boolean"
      ? source.recoverable
      : typeof fallback.recoverable === "boolean"
        ? fallback.recoverable
        : RECOVERABLE_DEVICE_KINDS.has(kind);

  const sourceDetail =
    typeof source.detail === "string" && source.detail.trim()
      ? source.detail
      : typeof source.details === "string" && source.details.trim()
        ? source.details
        : typeof fallback.detail === "string" && fallback.detail.trim()
          ? fallback.detail
          : null;

  const normalized = {
    kind,
    message,
    playbackId,
    recoverable,
    detail: sourceDetail,
    stateRevision,
  };
  for (const key of ["seq", "source", "context"]) {
    if (source[key] !== undefined) normalized[key] = source[key];
    else if (fallback[key] !== undefined) normalized[key] = fallback[key];
  }
  return normalized;
}

export function isTrackError(error) {
  const normalized = normalizeAudioError(error);
  return TRACK_ERROR_KINDS.has(normalized.kind);
}

export function isDeviceError(error) {
  const normalized = normalizeAudioError(error);
  return DEVICE_ERROR_KINDS.has(normalized.kind);
}

export function isRecoverableDeviceError(error) {
  const normalized = normalizeAudioError(error);
  return (
    DEVICE_ERROR_KINDS.has(normalized.kind) && Boolean(normalized.recoverable)
  );
}

export function errorDedupKey(error) {
  const normalized = normalizeAudioError(error);
  return [
    normalized.kind,
    normalized.playbackId,
    normalized.stateRevision ?? "none",
    normalized.message,
  ].join("|");
}

export function formatAudioErrorDetail(error) {
  const normalized = normalizeAudioError(error);
  return normalized.detail
    ? `${normalized.message}\n${normalized.detail}\n(${normalized.kind})`
    : `${normalized.message}\n(${normalized.kind})`;
}

/**
 * Decide whether an error belongs to an older playback session or state.
 * After an abort/stop the engine resets playbackId to 0, so an error matching
 * the last active session at the same/newer state revision is still current.
 */
export function isStalePlaybackError(error, context = {}) {
  const normalized = normalizeAudioError(error);
  const currentPlaybackId = finiteNumberOrNull(context.currentPlaybackId) ?? 0;
  const currentStateRevision = finiteNumberOrNull(context.currentStateRevision);
  const lastActivePlaybackId =
    finiteNumberOrNull(context.lastActivePlaybackId) ?? 0;
  const errorPlaybackId = normalized.playbackId ?? 0;
  const errorRevision = normalized.stateRevision;

  if (
    errorRevision != null &&
    currentStateRevision != null &&
    errorRevision < currentStateRevision
  ) {
    return true;
  }

  if (errorPlaybackId > 0) {
    if (currentPlaybackId > 0 && errorPlaybackId !== currentPlaybackId) {
      return true;
    }
    if (
      currentPlaybackId === 0 &&
      lastActivePlaybackId > 0 &&
      errorPlaybackId !== lastActivePlaybackId
    ) {
      return true;
    }
  }

  return false;
}
