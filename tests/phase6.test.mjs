import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import {
  clampSyncOffset,
  documentToEditableText,
  formatLrcTimestamp,
  formatSyncOffset,
  getActiveLyricIndex,
  lyricsSourceLabel,
  normalizeLyricsDocument,
  parseLrcEditorText,
} from "../src/lyricsUtils.js";
import {
  DEFAULT_APP_SETTINGS,
  LYRICS_PRIORITY,
  LYRICS_SYNC_STEP_OPTIONS,
  normalizeAppSettings,
  settingCommandValue,
  updateSettingsFromKey,
} from "../src/settingsUtils.js";

const appSource = readFileSync(new URL("../src/App.jsx", import.meta.url), "utf8");
const settingsPanel = readFileSync(
  new URL("../src/components/SettingsPanel.jsx", import.meta.url),
  "utf8",
);
const lyricsEditor = readFileSync(
  new URL("../src/components/LyricsEditor.jsx", import.meta.url),
  "utf8",
);
const lyricsView = readFileSync(
  new URL("../src/components/LyricsView.jsx", import.meta.url),
  "utf8",
);
const trackDetails = readFileSync(
  new URL("../src/components/TrackDetails.jsx", import.meta.url),
  "utf8",
);
const diagnostics = readFileSync(
  new URL("../src/components/DiagnosticsPanel.jsx", import.meta.url),
  "utf8",
);
const css = readFileSync(new URL("../src/App.css", import.meta.url), "utf8");

test("editor LRC parser supports metadata, offsets, multiple timestamps, precision, and Unicode", () => {
  const parsed = parseLrcEditorText(
    "\uFEFF[ti:Song]\n[ar:Artist]\n[offset:500]\n[00:01.00][00:02.50]Hello\n[00:03.123]World\n[01:02:03.250]Long\n[00:01,25]Comma\n[00:01]NoFraction\n[00:00.10]আমার গান\n",
  );
  assert.equal(parsed.malformedLines.length, 0);
  assert.equal(parsed.hasTimedLines, true);
  assert.equal(parsed.offsetMs, 500);
  assert.equal(parsed.lineCount, 7);
  assert.deepEqual(
    parsed.lines.map((line) => [line.timeMs, line.text]),
    [
      [600, "আমার গান"],
      [1500, "Hello"],
      [1500, "NoFraction"],
      [1750, "Comma"],
      [3000, "Hello"],
      [3623, "World"],
      [3_723_750, "Long"],
    ],
  );

  const negative = parseLrcEditorText("[offset:-1000]\n[00:00.50]A\n[00:02.00]B");
  assert.deepEqual(
    negative.lines.map((line) => line.timeMs),
    [0, 1000],
  );

  const equal = parseLrcEditorText("[00:01.00][00:01.00]Same");
  assert.equal(equal.lines.length, 2);
  assert.equal(equal.lines[0].text, "Same");
  assert.equal(equal.lines[1].text, "Same");
  assert.equal(getActiveLyricIndex(equal.lines, 1000), 1);
  assert.equal(getActiveLyricIndex(equal.lines, 999), -1);
});

test("editor LRC parser reports malformed lines and never fakes synchronization", () => {
  const malformed = parseLrcEditorText(
    "[00:99.00]Bad seconds\n[00:01.2345]Too precise\n[00:01.00]\n[unterminated\nHello plain",
  );
  assert.equal(malformed.hasTimedLines, false);
  assert.equal(malformed.malformedLines.length, 3);
  assert.ok(malformed.malformedLines.some((line) => /invalid timestamp/i.test(line.reason)));
  assert.ok(!malformed.malformedLines.some((line) => line.lineNumber === 3));
  assert.equal(malformed.plainText, "Hello plain");

  const bangla = parseLrcEditorText("প্রথম লাইন\nদ্বিতীয় লাইন");
  assert.equal(bangla.hasTimedLines, false);
  assert.equal(bangla.plainText, "প্রথম লাইন\nদ্বিতীয় লাইন");
  assert.equal(documentToEditableText({ synchronized: false, plainText: "abc" }), "abc");

  const editable = documentToEditableText({
    synchronized: true,
    lines: [
      { timeMs: 1234, text: "First" },
      { timeMs: 65_500, text: "Second" },
    ],
  });
  assert.equal(editable, "[00:01.234] First\n[01:05.50] Second");
  assert.equal(formatLrcTimestamp(62_500), "01:02.50");
  assert.equal(formatLrcTimestamp(62_505), "01:02.505");
  assert.equal(formatSyncOffset(0), "0 ms");
  assert.equal(formatSyncOffset(250), "+250 ms");
  assert.equal(formatSyncOffset(-100), "-100 ms");
  assert.equal(clampSyncOffset(999_999_999), 600_000);
  assert.equal(clampSyncOffset(-999_999_999), -600_000);
});

test("normalization recognizes user-managed sources and sync adjustment", () => {
  const synced = normalizeLyricsDocument({
    source: "user_synced",
    synchronized: true,
    lines: [{ timeMs: 1000, text: "One" }],
    sourceDetail: "Imported Song.lrc",
    syncOffsetMs: 999_999_999,
    userLyricsAvailable: true,
  });
  assert.equal(synced.synchronized, true);
  assert.equal(synced.syncOffsetMs, 600_000);
  assert.equal(synced.userLyricsAvailable, true);
  assert.equal(lyricsSourceLabel("user_synced"), "Imported synchronized lyrics");
  assert.equal(lyricsSourceLabel("user_plain"), "Imported plain lyrics");

  const plain = normalizeLyricsDocument({
    source: "user_plain",
    synchronized: false,
    lines: [],
    plainText: "প্রথম\nদ্বিতীয়",
    syncOffsetMs: -200,
  });
  assert.equal(plain.synchronized, false);
  assert.equal(plain.plainText, "প্রথম\nদ্বিতীয়");
  assert.equal(plain.syncOffsetMs, -200);
  assert.equal(normalizeLyricsDocument(null).syncOffsetMs, 0);
});

test("app settings helpers validate values and map to backend keys", () => {
  assert.deepEqual(normalizeAppSettings(null), { ...DEFAULT_APP_SETTINGS });
  assert.deepEqual(
    normalizeAppSettings({
      lyricsAutoScroll: false,
      lyricsShowSource: false,
      outputDeviceId: "alsa:hw:1,0",
      lyricsSyncStepMs: 500,
      lyricsFontSize: "large",
      trackDensity: "compact",
    }),
    {
      lyricsAutoScroll: false,
      lyricsShowSource: false,
      outputDeviceId: "alsa:hw:1,0",
      lyricsSyncStepMs: 500,
      lyricsFontSize: "large",
      trackDensity: "compact",
      uiScale: 100,
    },
  );
  assert.equal(normalizeAppSettings({ lyricsSyncStepMs: 123 }).lyricsSyncStepMs, 100);
  assert.equal(normalizeAppSettings({ lyricsFontSize: "huge" }).lyricsFontSize, "normal");
  assert.equal(normalizeAppSettings({ trackDensity: "tiny" }).trackDensity, "comfortable");
  assert.equal(normalizeAppSettings({ uiScale: 120 }).uiScale, 120);
  assert.equal(normalizeAppSettings({ uiScale: 333 }).uiScale, 100);

  assert.equal(settingCommandValue("lyrics_auto_scroll", false), "0");
  assert.equal(settingCommandValue("lyrics_show_source", true), "1");
  assert.equal(settingCommandValue("lyrics_sync_step_ms", 250), "250");
  assert.equal(settingCommandValue("lyrics_font_size", "large"), "large");
  assert.equal(settingCommandValue("track_density", "compact"), "compact");

  let settings = { ...DEFAULT_APP_SETTINGS };
  settings = updateSettingsFromKey(settings, "lyrics_auto_scroll", false);
  settings = updateSettingsFromKey(settings, "lyrics_show_source", false);
  settings = updateSettingsFromKey(settings, "lyrics_sync_step_ms", "500");
  settings = updateSettingsFromKey(settings, "lyrics_font_size", "large");
  settings = updateSettingsFromKey(settings, "track_density", "compact");
  assert.equal(settings.lyricsAutoScroll, false);
  assert.equal(settings.lyricsShowSource, false);
  assert.equal(settings.lyricsSyncStepMs, 500);
  assert.equal(settings.lyricsFontSize, "large");
  assert.equal(settings.trackDensity, "compact");
  assert.deepEqual(LYRICS_SYNC_STEP_OPTIONS, [50, 100, 250, 500, 1000]);
  assert.equal(LYRICS_PRIORITY[0], "Embedded synchronized lyrics");
  assert.equal(LYRICS_PRIORITY[1], "User-imported synchronized lyrics");
});

test("settings, lyrics management, track details, and diagnostics UI are wired", () => {
  assert.match(settingsPanel, /player_list_output_devices/);
  assert.match(settingsPanel, /player_set_output_device/);
  assert.match(settingsPanel, /settings-output-device/);
  assert.match(settingsPanel, /role="tab"/);
  assert.match(settingsPanel, /lyrics_auto_scroll/);
  assert.match(settingsPanel, /lyrics_sync_step_ms/);
  assert.match(settingsPanel, /track_density/);
  assert.match(settingsPanel, /lyrics_font_size/);
  assert.match(settingsPanel, /Local lyrics source priority/);
  assert.match(settingsPanel, /Add folders|Add folder/);
  assert.match(settingsPanel, /Rescan/);

  assert.match(lyricsEditor, /parseLrcEditorText/);
  assert.match(lyricsEditor, /malformed/i);
  assert.match(lyricsEditor, /Save lyrics/);
  assert.match(lyricsEditor, /Preview/);
  assert.match(lyricsEditor, /Synchronized LRC/);
  assert.match(lyricsEditor, /never/);

  assert.match(lyricsView, /onImport/);
  assert.match(lyricsView, /onEdit/);
  assert.match(lyricsView, /onRemove/);
  assert.match(lyricsView, /Earlier/);
  assert.match(lyricsView, /Later/);
  assert.match(lyricsView, /Reset/);
  assert.match(lyricsView, /Sync adjustment/);
  assert.match(lyricsView, /autoScroll/);
  assert.match(lyricsView, /fontSize/);

  assert.match(trackDetails, /Embedded Lyrics/);
  assert.match(trackDetails, /Selected Lyrics Source/);
  assert.match(trackDetails, /Lyrics Synchronization/);
  assert.match(trackDetails, /Artwork/);

  assert.match(diagnostics, /outputChannels/);
  assert.match(diagnostics, /outputChannelMapping/);
  assert.match(diagnostics, /outputDeviceFallback/);
  assert.match(diagnostics, /syncOffsetMs/);
  assert.match(diagnostics, /userLyricsState|userLyricsPresent|userLyricsSynchronized/);

  assert.match(appSource, /SettingsPanel/);
  assert.match(appSource, /LyricsEditor/);
  assert.match(appSource, /get_user_lyrics/);
  assert.match(appSource, /save_user_lyrics/);
  assert.match(appSource, /delete_user_lyrics/);
  assert.match(appSource, /pick_lyrics_file/);
  assert.match(appSource, /save_lyrics_sync_offset/);
  assert.match(appSource, /get_track_lyrics_diagnostics/);
  assert.match(appSource, /normalizeAppSettings/);
  assert.match(appSource, /density-\$\{appSettings\.trackDensity\}/);

  assert.match(css, /\.settings-panel,/);
  assert.match(css, /\.lyrics-editor/);
  assert.match(css, /\.lyrics-toolbar/);
  assert.match(css, /\.lyrics-font-large \.lyrics-line/);
  assert.match(css, /\.density-compact \.track-row/);
});
