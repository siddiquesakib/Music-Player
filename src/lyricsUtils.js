/**
 * Pure local-lyrics helpers. The backend resolves embedded/LRC priority and
 * returns a normalized document; these helpers only validate it and compute
 * the active synchronized line from engine playback position.
 */

export const EMPTY_LYRICS = {
  source: "not_found",
  synchronized: false,
  lines: [],
  plainText: null,
  metadata: {},
  language: null,
  sourceDetail: null,
};

function finiteOrNull(value) {
  if (value == null || value === "") return null;
  const number = Number(value);
  return Number.isFinite(number) ? number : null;
}

export function normalizeLyricsDocument(raw) {
  if (!raw || typeof raw !== "object") return { ...EMPTY_LYRICS };
  const lines = (Array.isArray(raw.lines) ? raw.lines : [])
    .map((line) => {
      if (!line || typeof line !== "object") return null;
      const text = typeof line.text === "string" ? line.text : "";
      const timeMs = finiteOrNull(line.timeMs);
      return { timeMs, text };
    })
    .filter(Boolean);
  const plainText =
    typeof raw.plainText === "string" && raw.plainText.length > 0
      ? raw.plainText
      : null;
  const hasTimedLines = lines.some((line) => line.timeMs != null);
  const source = typeof raw.source === "string" ? raw.source : "not_found";
  const emptySource =
    source === "not_found" || source === "invalid" || source === "none";
  const plainSource =
    source === "embedded_plain" ||
    source === "lrc_plain" ||
    source === "txt_plain" ||
    emptySource;
  const synchronized =
    !emptySource &&
    Boolean(raw.synchronized) &&
    hasTimedLines &&
    !plainSource;
  return {
    source,
    synchronized,
    lines:
      !emptySource && synchronized
        ? lines
            .filter((line) => line.timeMs != null)
            .slice()
            .sort((a, b) => a.timeMs - b.timeMs)
        : [],
    plainText:
      !emptySource && !synchronized ? plainText : null,
    metadata:
      raw.metadata && typeof raw.metadata === "object" ? raw.metadata : {},
    language: typeof raw.language === "string" ? raw.language : null,
    sourceDetail:
      typeof raw.sourceDetail === "string" && raw.sourceDetail.trim()
        ? raw.sourceDetail.trim()
        : null,
  };
}

/**
 * Index of the lyric line active at `positionMs`: the last timed line whose
 * timestamp is <= position. Returns -1 before the first timestamp or when
 * lines are not synchronized. Equal timestamps resolve to the last line.
 */
export function getActiveLyricIndex(lines, positionMs) {
  if (!Array.isArray(lines) || lines.length === 0) return -1;
  const position = Number.isFinite(Number(positionMs))
    ? Math.max(0, Number(positionMs))
    : 0;
  let low = 0;
  let high = lines.length - 1;
  let result = -1;
  while (low <= high) {
    const mid = (low + high) >> 1;
    const timeMs = finiteOrNull(lines[mid]?.timeMs);
    if (timeMs != null && timeMs <= position) {
      result = mid;
      low = mid + 1;
    } else {
      high = mid - 1;
    }
  }
  return result;
}

export function hasLyrics(document) {
  if (!document) return false;
  if (document.synchronized && Array.isArray(document.lines) && document.lines.length > 0) {
    return true;
  }
  return (
    typeof document.plainText === "string" &&
    document.plainText.trim().length > 0
  );
}

export function lyricsSourceLabel(source) {
  switch (source) {
    case "embedded_synced":
      return "Embedded synchronized lyrics";
    case "embedded_plain":
      return "Embedded lyrics";
    case "lrc_synced":
      return "Local .lrc · synchronized";
    case "lrc_plain":
      return "Local .lrc · plain text";
    case "txt_plain":
      return "Local .txt · plain text";
    case "invalid":
      return "Local lyrics rejected";
    default:
      return "";
  }
}

export function lyricsSourceIndicator(document) {
  if (!document) return "";
  const label = lyricsSourceLabel(document.source);
  const detail =
    typeof document.sourceDetail === "string" ? document.sourceDetail : "";
  if (label && detail) return `${label} · ${detail}`;
  return detail || label;
}

export function splitPlainLyrics(text) {
  if (typeof text !== "string" || !text) return [];
  return text.replace(/\r\n?/g, "\n").split("\n");
}

/**
 * Derive what the Lyrics view may render for the current active track. When
 * the active track changes, the previous track's lyrics are hidden immediately
 * (before the async fetch effect runs), preventing mismatched lyrics.
 */
export function selectLyricsViewState({
  activeTrackId = null,
  lyricsState = null,
  enabled = false,
} = {}) {
  if (!enabled || activeTrackId == null) {
    return { document: null, loading: false, error: null };
  }
  const matches = lyricsState?.trackId === activeTrackId;
  if (!matches) {
    return { document: null, loading: true, error: null };
  }
  return {
    document: lyricsState.document ?? null,
    loading: Boolean(lyricsState.loading),
    error: lyricsState.error ?? null,
  };
}

/** Reject lyric responses from an older track or superseded request. */
export function shouldApplyLyricsResponse({
  trackId,
  requestId,
  currentRequestId,
  currentTrackId,
  cancelled = false,
}) {
  if (cancelled) return false;
  if (trackId == null || currentTrackId == null) return false;
  if (trackId !== currentTrackId) return false;
  return requestId === currentRequestId;
}
