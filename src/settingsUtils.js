export const DEFAULT_UI_SCALE = 100;
export const UI_SCALE_OPTIONS = [85, 90, 95, 100, 105, 110, 115, 120, 125];

export const DEFAULT_APP_SETTINGS = {
  lyricsAutoScroll: true,
  lyricsShowSource: true,
  outputDeviceId: null,
  lyricsSyncStepMs: 100,
  lyricsFontSize: "normal",
  trackDensity: "comfortable",
  uiScale: DEFAULT_UI_SCALE,
};

export const LYRICS_SYNC_STEP_OPTIONS = [50, 100, 250, 500, 1000];

export const LYRICS_PRIORITY = [
  "Embedded synchronized lyrics",
  "User-imported synchronized lyrics",
  "Local .lrc synchronized lyrics",
  "Embedded plain lyrics",
  "User-imported plain lyrics",
  "Local .lrc plain lyrics",
  "Local .txt plain lyrics",
  "Empty state",
];

export function normalizeAppSettings(raw) {
  if (!raw || typeof raw !== "object") return { ...DEFAULT_APP_SETTINGS };
  const step = Number(raw.lyricsSyncStepMs);
  const uiScale = Number(raw.uiScale);
  return {
    lyricsAutoScroll:
      typeof raw.lyricsAutoScroll === "boolean"
        ? raw.lyricsAutoScroll
        : DEFAULT_APP_SETTINGS.lyricsAutoScroll,
    lyricsShowSource:
      typeof raw.lyricsShowSource === "boolean"
        ? raw.lyricsShowSource
        : DEFAULT_APP_SETTINGS.lyricsShowSource,
    outputDeviceId:
      typeof raw.outputDeviceId === "string" && raw.outputDeviceId.trim()
        ? raw.outputDeviceId.trim()
        : null,
    lyricsSyncStepMs: LYRICS_SYNC_STEP_OPTIONS.includes(step)
      ? step
      : DEFAULT_APP_SETTINGS.lyricsSyncStepMs,
    lyricsFontSize: raw.lyricsFontSize === "large" ? "large" : "normal",
    trackDensity: raw.trackDensity === "compact" ? "compact" : "comfortable",
    uiScale: UI_SCALE_OPTIONS.includes(uiScale) ? uiScale : DEFAULT_UI_SCALE,
  };
}

export function settingCommandValue(key, value) {
  switch (key) {
    case "lyrics_auto_scroll":
    case "lyrics_show_source":
      return value ? "1" : "0";
    case "lyrics_sync_step_ms":
      return String(value);
    case "lyrics_font_size":
      return value === "large" ? "large" : "normal";
    case "track_density":
      return value === "compact" ? "compact" : "comfortable";
    case "ui_scale":
      return String(value);
    default:
      return String(value);
  }
}

export function updateSettingsFromKey(settings, key, value) {
  switch (key) {
    case "lyrics_auto_scroll":
      return { ...settings, lyricsAutoScroll: Boolean(value) };
    case "lyrics_show_source":
      return { ...settings, lyricsShowSource: Boolean(value) };
    case "lyrics_sync_step_ms":
      return {
        ...settings,
        lyricsSyncStepMs: LYRICS_SYNC_STEP_OPTIONS.includes(Number(value))
          ? Number(value)
          : settings.lyricsSyncStepMs,
      };
    case "lyrics_font_size":
      return {
        ...settings,
        lyricsFontSize: value === "large" ? "large" : "normal",
      };
    case "track_density":
      return {
        ...settings,
        trackDensity: value === "compact" ? "compact" : "comfortable",
      };
    case "ui_scale": {
      const scale = Number(value);
      return {
        ...settings,
        uiScale: UI_SCALE_OPTIONS.includes(scale)
          ? scale
          : settings.uiScale ?? DEFAULT_UI_SCALE,
      };
    }
    default:
      return settings;
  }
}
