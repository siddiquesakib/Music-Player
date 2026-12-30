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
  syncOffsetMs: 0,
  userLyricsAvailable: false,
  coverageStatus: "no_local_lyrics",
  statusReason: null,
};

export const MAX_SYNC_OFFSET_MS = 600_000;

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
    source === "user_plain" ||
    source === "embedded_plain" ||
    source === "lrc_plain" ||
    source === "txt_plain" ||
    emptySource;
  const synchronized =
    !emptySource &&
    Boolean(raw.synchronized) &&
    hasTimedLines &&
    !plainSource;
  const coverageStatus =
    typeof raw.coverageStatus === "string" && raw.coverageStatus
      ? raw.coverageStatus
      : inferCoverageStatus(source);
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
    syncOffsetMs: Math.max(
      -MAX_SYNC_OFFSET_MS,
      Math.min(
        MAX_SYNC_OFFSET_MS,
        Math.trunc(Number(raw.syncOffsetMs) || 0),
      ),
    ),
    userLyricsAvailable: Boolean(raw.userLyricsAvailable),
    coverageStatus,
    statusReason:
      typeof raw.statusReason === "string" && raw.statusReason.trim()
        ? raw.statusReason.trim()
        : null,
  };
}

function inferCoverageStatus(source) {
  switch (source) {
    case "embedded_synced":
      return "embedded_synced";
    case "embedded_plain":
      return "embedded_plain";
    case "user_synced":
      return "user_synced";
    case "user_plain":
      return "user_plain";
    case "lrc_synced":
      return "local_lrc_synced";
    case "lrc_plain":
      return "local_lrc_plain";
    case "txt_plain":
      return "local_txt";
    case "invalid":
      return "parse_failed";
    default:
      return "no_local_lyrics";
  }
}

export function coverageStatusLabel(status) {
  switch (status) {
    case "embedded_synced":
      return "Embedded synchronized lyrics";
    case "embedded_plain":
      return "Embedded plain lyrics";
    case "user_synced":
      return "Imported synchronized lyrics";
    case "user_plain":
      return "Imported plain lyrics";
    case "local_lrc_synced":
      return "Local .lrc synchronized lyrics";
    case "local_lrc_plain":
      return "Local .lrc plain lyrics";
    case "local_txt":
      return "Local .txt plain lyrics";
    case "identity_mismatch":
      return "Lyrics exist but do not match this track";
    case "parse_failed":
      return "Lyrics found but could not be parsed";
    case "empty":
      return "Lyrics are empty";
    case "no_local_lyrics":
      return "No local lyrics";
    default:
      return "Unknown lyrics status";
  }
}

export function lyricsEmptyState(document) {
  const status = document?.coverageStatus;
  const reason =
    typeof document?.statusReason === "string" ? document.statusReason.trim() : "";
  switch (status) {
    case "identity_mismatch":
      return {
        title: "Lyrics do not match this track",
        subtitle:
          "A local lyric file was found but rejected because its title or artist metadata does not match this track. Import or write local lyrics if needed.",
      };
    case "parse_failed":
      return {
        title: "Local lyrics could not be parsed",
        subtitle: `${reason ? `${reason} ` : ""}Import or write local lyrics, or open Diagnostics for source details.`,
      };
    case "empty":
      return {
        title: "Local lyrics are empty",
        subtitle:
          "A local lyric source exists but contains no usable text. Import or write local lyrics for this track.",
      };
    case "invalid":
      return {
        title: "No usable local lyrics found",
        subtitle:
          "A local lyric source was found but could not be used. Import or write local lyrics, or open Diagnostics for source details.",
      };
    default:
      return {
        title: "No local lyrics found",
        subtitle:
          "Add embedded lyrics or a matching .lrc or .txt file beside the audio file, or import/write local lyrics. Lyrics are never fetched from the internet.",
      };
  }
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
    case "user_synced":
      return "Imported synchronized lyrics";
    case "user_plain":
      return "Imported plain lyrics";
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

const EDITOR_METADATA_KEYS = new Set([
  "ar",
  "ti",
  "al",
  "by",
  "offset",
  "length",
  "re",
  "ve",
  "tool",
]);

function parseLrcTimeTag(content) {
  const parts = content.trim().split(":");
  if (parts.length !== 2 && parts.length !== 3) {
    return null;
  }
  const digits = (value, min, max) => {
    const trimmed = value.trim();
    return trimmed.length >= min &&
      trimmed.length <= max &&
      /^\d+$/.test(trimmed)
      ? Number(trimmed)
      : null;
  };
  let hours = 0;
  let minutes;
  let secondsRaw;
  let fractionRaw = null;
  if (parts.length === 2) {
    minutes = digits(parts[0], 1, 3);
    const [sec, frac] = parts[1].split(/[.,]/);
    secondsRaw = sec;
    fractionRaw = frac ?? null;
  } else {
    hours = digits(parts[0], 1, 2);
    minutes = digits(parts[1], 1, 2);
    const [sec, frac] = parts[2].split(/[.,]/);
    secondsRaw = sec;
    fractionRaw = frac ?? null;
  }
  const seconds = digits(secondsRaw ?? "", 1, 2);
  if (
    hours == null ||
    minutes == null ||
    seconds == null ||
    seconds >= 60 ||
    (parts.length === 3 && minutes >= 60)
  ) {
    return null;
  }
  let millis = 0;
  if (fractionRaw != null) {
    const frac = fractionRaw.trim();
    if (!frac || frac.length > 3 || !/^\d+$/.test(frac)) return null;
    millis = Number(frac.padEnd(3, "0"));
  }
  return hours * 3_600_000 + minutes * 60_000 + seconds * 1_000 + millis;
}

function stripEnhancedTags(value) {
  let output = "";
  let rest = value;
  while (rest.includes("<")) {
    const open = rest.indexOf("<");
    output += rest.slice(0, open);
    const after = rest.slice(open + 1);
    const close = after.indexOf(">");
    if (close >= 0 && parseLrcTimeTag(after.slice(0, close)) != null) {
      rest = after.slice(close + 1);
      continue;
    }
    output += "<";
    rest = after;
  }
  return output + rest;
}

/**
 * Editor-side LRC parser/validator. Mirrors the backend's supported timestamp
 * grammar and reports malformed lines without mutating the source text.
 */
export function parseLrcEditorText(raw) {
  const text = String(raw ?? "").replace(/^\uFEFF/, "");
  const baseLines = [];
  const plainLines = [];
  const malformedLines = [];
  let offsetMs = 0;
  let hasOffset = false;
  for (const [index, rawLine] of text
    .replace(/\r\n?/g, "\n")
    .split("\n")
    .entries()) {
    const lineNo = index + 1;
    if (!rawLine.trim()) continue;
    let rest = rawLine.trimStart();
    const times = [];
    let consumedTag = false;
    while (rest.startsWith("[")) {
      const end = rest.indexOf("]");
      if (end < 0) {
        malformedLines.push({
          lineNumber: lineNo,
          text: rawLine,
          reason: "Unterminated bracket tag",
        });
        consumedTag = true;
        break;
      }
      const content = rest.slice(1, end);
      const key = content.split(":", 1)[0].trim().toLowerCase();
      if (EDITOR_METADATA_KEYS.has(key) && content.includes(":")) {
        if (key === "offset") {
          const value = content.slice(content.indexOf(":") + 1).trim();
          const parsed = Number(value.replace("+", ""));
          if (Number.isFinite(parsed) && /^[-+]?\d+$/.test(value.replace("+", ""))) {
            offsetMs = parsed;
            hasOffset = true;
          } else {
            malformedLines.push({
              lineNumber: lineNo,
              text: rawLine,
              reason: `Invalid offset value "${value}"`,
            });
          }
        }
        consumedTag = true;
        rest = rest.slice(end + 1).trimStart();
        continue;
      }
      const time = parseLrcTimeTag(content);
      if (time != null) {
        times.push(time);
        consumedTag = true;
        rest = rest.slice(end + 1).trimStart();
        continue;
      }
      if (/^\d/.test(content.trim()) && content.includes(":")) {
        malformedLines.push({
          lineNumber: lineNo,
          text: rawLine,
          reason: `Invalid timestamp [${content}]`,
        });
        consumedTag = true;
        rest = rest.slice(end + 1).trimStart();
        continue;
      }
      break;
    }
    if (times.length > 0) {
      const lyricText = stripEnhancedTags(rest.trimEnd()).trim();
      if (lyricText) {
        for (const time of times) baseLines.push({ timeMs: time, text: lyricText });
      }
      continue;
    }
    if (consumedTag) continue;
    plainLines.push(rawLine.trimEnd());
  }

  const lines = baseLines
    .map((line) => ({
      timeMs: Math.max(0, line.timeMs + (hasOffset ? offsetMs : 0)),
      text: line.text,
    }))
    .sort((a, b) => a.timeMs - b.timeMs);
  const plain = plainLines.join("\n").trim();
  return {
    lines,
    plainText: lines.length === 0 && plain ? plain : null,
    offsetMs: hasOffset ? offsetMs : 0,
    hasTimedLines: lines.length > 0,
    timestampedLineCount: lines.length,
    lineCount: lines.length > 0 ? lines.length : plain ? plain.split("\n").filter((l) => l.trim()).length : 0,
    malformedLines,
  };
}

export function formatLrcTimestamp(ms) {
  const total = Math.max(0, Math.round(Number(ms) || 0));
  const minutes = Math.floor(total / 60_000);
  const seconds = Math.floor((total % 60_000) / 1000);
  const millis = total % 1000;
  const fraction = millis % 10 === 0
    ? String(millis / 10).padStart(2, "0")
    : String(millis).padStart(3, "0");
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}.${fraction}`;
}

export function documentToEditableText(document) {
  if (!document) return "";
  if (document.synchronized && Array.isArray(document.lines) && document.lines.length > 0) {
    return document.lines
      .filter((line) => line.timeMs != null)
      .map((line) => `[${formatLrcTimestamp(line.timeMs)}] ${line.text}`)
      .join("\n");
  }
  return typeof document.plainText === "string" ? document.plainText : "";
}

export function formatSyncOffset(ms) {
  const value = Math.trunc(Number(ms) || 0);
  if (value === 0) return "0 ms";
  return `${value > 0 ? "+" : ""}${value} ms`;
}

export function clampSyncOffset(ms) {
  const value = Math.trunc(Number(ms) || 0);
  return Math.max(-MAX_SYNC_OFFSET_MS, Math.min(MAX_SYNC_OFFSET_MS, value));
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
