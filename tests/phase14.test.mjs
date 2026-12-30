import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import {
  centeredScrollTop,
  getActiveTrackVisibility,
} from "../src/activeTrackScroll.js";
import { normalizeAudioError } from "../src/playbackErrors.js";
import {
  runCandidateTraversal,
  selectRetryEntry,
} from "../src/playbackRecovery.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (relative) => readFileSync(join(root, relative), "utf8");

test("active track visibility distinguishes visible, filtered, offline, and unavailable states", () => {
  const track = { id: 1, path: "/music/a.flac", offline: false };
  const offline = { id: 2, path: "/music/b.flac", offline: true };

  assert.equal(
    getActiveTrackVisibility({
      activeTrack: track,
      activeTrackPath: track.path,
      visibleTracks: [track],
      libraryLoaded: false,
    }),
    "none",
  );
  assert.equal(
    getActiveTrackVisibility({
      activeTrack: null,
      activeTrackPath: null,
      visibleTracks: [],
    }),
    "none",
  );
  assert.equal(
    getActiveTrackVisibility({
      activeTrack: track,
      activeTrackPath: track.path,
      visibleTracks: [track],
      libraryLoaded: true,
    }),
    "visible",
  );
  assert.equal(
    getActiveTrackVisibility({
      activeTrack: track,
      activeTrackPath: track.path,
      visibleTracks: [],
      libraryLoaded: true,
    }),
    "hidden",
  );
  assert.equal(
    getActiveTrackVisibility({
      activeTrack: offline,
      activeTrackPath: offline.path,
      visibleTracks: [],
      libraryLoaded: true,
    }),
    "offline",
  );
  assert.equal(
    getActiveTrackVisibility({
      activeTrack: null,
      activeTrackPath: "/music/missing.flac",
      visibleTracks: [],
      libraryLoaded: true,
    }),
    "unavailable",
  );
});

test("centeredScrollTop centers the row and clamps to scroll boundaries", () => {
  assert.equal(
    centeredScrollTop({
      rowTop: 600,
      rowHeight: 40,
      containerTop: 100,
      scrollTop: 0,
      containerHeight: 400,
      scrollHeight: 2000,
    }),
    320,
  );
  assert.equal(
    centeredScrollTop({
      rowTop: 120,
      rowHeight: 40,
      containerTop: 100,
      scrollTop: 0,
      containerHeight: 400,
      scrollHeight: 2000,
    }),
    0,
  );
  assert.equal(
    centeredScrollTop({
      rowTop: 1950,
      rowHeight: 40,
      containerTop: 100,
      scrollTop: 0,
      containerHeight: 400,
      scrollHeight: 2000,
    }),
    1600,
  );
  assert.equal(
    centeredScrollTop({
      rowTop: 200,
      rowHeight: 40,
      containerTop: 100,
      scrollTop: 300,
      containerHeight: 400,
      scrollHeight: 2000,
    }),
    220,
  );
  assert.equal(
    centeredScrollTop({
      rowTop: 200,
      rowHeight: 40,
      containerTop: 0,
      scrollTop: 0,
      containerHeight: 400,
      scrollHeight: 300,
    }),
    0,
  );
  assert.equal(
    centeredScrollTop({
      rowTop: Number.NaN,
      rowHeight: 0,
      containerTop: 0,
      scrollTop: 0,
      containerHeight: 400,
      scrollHeight: 1000,
    }),
    0,
  );
});

test("App wires active-track locating, filtered/offline notices, and safe reveal action", () => {
  const app = read("src/App.jsx");
  const activeScroll = read("src/activeTrackScroll.js");

  assert.match(activeScroll, /export function getActiveTrackVisibility/);
  assert.match(activeScroll, /export function centeredScrollTop/);
  assert.match(app, /import \{[\s\S]*?centeredScrollTop,[\s\S]*?getActiveTrackVisibility,[\s\S]*?\} from "\.\/activeTrackScroll"/);
  assert.match(app, /useLayoutEffect/);
  assert.match(app, /const mainScrollRef = useRef\(null\)/);
  assert.match(app, /ref=\{mainScrollRef\}/);
  assert.match(app, /getActiveTrackVisibility\(\{[\s\S]*?activeTrack,[\s\S]*?activeTrackPath: playerState\.path,[\s\S]*?visibleTracks: sortedTracks,[\s\S]*?libraryLoaded: library\.loaded/);
  assert.match(app, /\.track-row\[data-track-id="\$\{String\(trackId\)\.replace\(\/\"\/g, '\\\\\"'\)\}"/);
  assert.match(app, /const target = centeredScrollTop\(\{[\s\S]*?rowTop: rowRect\.top,[\s\S]*?rowHeight: rowRect\.height,[\s\S]*?containerTop: containerRect\.top,[\s\S]*?scrollTop: scroller\.scrollTop,[\s\S]*?containerHeight: scroller\.clientHeight,[\s\S]*?scrollHeight: scroller\.scrollHeight/);
  assert.match(app, /if \(Math\.abs\(scroller\.scrollTop - target\) > 2\) \{[\s\S]*?scroller\.scrollTop = target;/);
  assert.match(app, /revealActiveTrackRequest/);
  assert.match(app, /const handleRevealActiveTrack = useCallback\(\(\) => \{[\s\S]*?setSearchQuery\(""\);[\s\S]*?setFilters\(EMPTY_FILTERS\);[\s\S]*?setRevealActiveTrackRequest\(\(value\) => value \+ 1\);/);
  assert.match(app, /Current track is hidden by the current search or filters\./);
  assert.match(app, /Show current track/);
  assert.match(app, /Current track is offline and not listed in All Songs\./);
  assert.match(app, /Current track is not available in the All Songs library\./);

  const locateBlock = app.slice(
    app.indexOf("useLayoutEffect(() => {"),
    app.indexOf("const detailsTrack ="),
  );
  assert.doesNotMatch(
    locateBlock,
    /playContext|playNow|togglePlay|setSelectedTrackIds|addToQueue|save_queue|setVolume/,
    "locating the active track must not touch playback, queue, or selection",
  );
  assert.doesNotMatch(
    locateBlock,
    /searchQuery|filters|sort/,
    "scroll effect dependencies must not react to unrelated state updates",
  );
  assert.match(
    locateBlock,
    /\[[\s\S]*?activeTrack\?\.id,[\s\S]*?activeTrackVisibility,[\s\S]*?isAllSongsView,[\s\S]*?playerState\.path,[\s\S]*?revealActiveTrackRequest,[\s\S]*?\]/,
  );

  const revealBlock = app.slice(
    app.indexOf("const handleRevealActiveTrack = useCallback"),
    app.indexOf("const setAlbumDetail = useCallback"),
  );
  assert.doesNotMatch(
    revealBlock,
    /setSelectedTrackIds|playContext|addToQueue|togglePlay/,
    "revealing the active track must not change selection or playback",
  );
});

test("active track highlight is distinct from keyboard focus and multi-selection", () => {
  const css = read("src/App.css");
  const active = css.match(/\.track-row\.active\s*\{[\s\S]*?\}/g)?.at(-1) || "";
  const selected = css.match(/\.track-row\.selected\s*\{[\s\S]*?\}/g)?.at(-1) || "";
  const combined =
    css.match(/\.track-row\.active\.selected\s*\{[\s\S]*?\}/g)?.at(-1) || "";

  assert.match(active, /inset 2px 0 0/);
  assert.match(selected, /inset 0 0 0 1px/);
  assert.match(combined, /inset 2px 0 0[\s\S]*?inset 0 0 0 1px/);
  assert.match(css, /\.track-row-checked:not\(\.active\):not\(\.selected\)/);
  assert.match(css, /\.active-track-notice\s*\{/);
  assert.match(css, /\.active-track-notice-action\s*\{/);
  assert.match(css, /\.active-track-notice-action:hover\s*\{/);
  assert.match(css, /\.main-scroll::-webkit-scrollbar-thumb\s*\{/);
  assert.match(css, /\.library-button:focus-visible/);
  assert.match(css, /\.sidebar-item:focus-visible/);
  assert.match(css, /\.library-empty\s*\{[\s\S]*?border-radius: 10px/);
  assert.match(css, /\.library-error\s*\{[\s\S]*?border: 1px solid rgba\(242, 139, 130, 0\.22\)/);
});

test("audio engine device switching is non-destructive and reconnects safely", () => {
  const engine = read("src-tauri/src/audio/engine.rs");

  assert.match(engine, /const PREFERRED_DEVICE_RECONNECT_INTERVAL: Duration = Duration::from_millis\(1_500\)/);
  assert.match(engine, /fn preferred_device_reconnect_due\(/);
  assert.match(engine, /fn apply_output_switch_state\(/);
  assert.match(engine, /fn switch_output_device_to\(/);
  assert.match(engine, /fn maybe_reconnect_preferred_output\(/);
  assert.match(engine, /fn state_error\(/);
  assert.match(engine, /last_device_reconnect_check: Option<Instant>/);

  // Reconnect probing runs on both playing and paused engine ticks.
  assert.ok(
    (engine.match(/self\.maybe_reconnect_preferred_output\(\);/g) || []).length >= 2,
  );
  assert.match(engine, /if !fallback_active \|\| preferred == active_device_id \{/);
  assert.match(engine, /now\.saturating_duration_since\(last\) >= interval/);
  assert.match(engine, /if !output_device_exists\(&preferred_id\) \{/);
  assert.match(engine, /let _ = self\.switch_output_device_to\(Some\(preferred_id\), false\);/);

  // The replacement stream is built before the current stream is paused/taken.
  const switchBlock = engine.slice(
    engine.indexOf("fn switch_output_device_to("),
    engine.indexOf("fn maybe_reconnect_preferred_output("),
  );
  const buildIndex = switchBlock.indexOf(
    "let candidate_output = match build_output_from_prepared(prepared, self.volume)",
  );
  const pauseIndex = switchBlock.indexOf("active.output.control.paused.store(true");
  const takeIndex = switchBlock.indexOf("self.active.take()");
  assert.ok(buildIndex >= 0 && pauseIndex >= 0 && takeIndex >= 0);
  assert.ok(buildIndex < pauseIndex && pauseIndex < takeIndex);
  assert.match(switchBlock, /TrackDecoder::open\(Path::new\(&path\)\)/);
  assert.match(switchBlock, /if mode == RecoveryMode::ResumePlaying \{[\s\S]*?paused\.store\(false/);
  assert.match(switchBlock, /set_preferred_output_device_id\(previous\)/);
  assert.match(switchBlock, /apply_output_switch_state\(/);
  assert.doesNotMatch(
    switchBlock,
    /abort_with_error/,
    "failed device switches must keep existing playback instead of aborting it",
  );

  // Resume without an active stream clears stale track metadata.
  assert.match(engine, /No output stream remains: clear stale track metadata/);
  assert.match(engine, /self\.reset_state\(\);/);

  // Controlled Rust tests cover simulated device loss/reconnection and state integrity.
  for (const testName of [
    "preferred_device_reconnect_waits_for_fallback_and_interval",
    "output_switch_state_preserves_playback_identity",
    "resume_without_active_stream_resets_stale_track_state",
    "device_failure_while_playing_selects_resume_and_is_recoverable",
    "device_failure_while_paused_is_detected_and_stays_paused",
    "recovery_attempts_are_bounded_with_backoff",
    "output_device_selection_rejects_missing_devices_before_changing_state",
  ]) {
    assert.ok(engine.includes(testName), `missing Rust audio test: ${testName}`);
  }

  // Real-time callback body remains free of locks, I/O, logging, and allocation.
  const output = read("src-tauri/src/audio/output.rs");
  assert.ok(output.includes("stream_error_classification_is_atomic_and_real_time_safe"));
  const callbackStart = output.indexOf("fn process_output_with_latency<T>");
  const callbackEnd = output.indexOf("pub struct OutputHandle", callbackStart);
  const callbackBody = output.slice(callbackStart, callbackEnd);
  for (const forbidden of [
    "Mutex",
    "RwLock",
    "println!",
    "eprintln!",
    "log::",
    "std::fs",
    "File::",
    "Vec::",
    "format!",
    "String::",
  ]) {
    assert.ok(
      !callbackBody.includes(forbidden),
      `real-time callback contains ${forbidden}`,
    );
  }
});

test("device errors preserve queue order and retry selection without auto-skipping", async () => {
  const entries = [
    { entryId: "a", trackId: 1 },
    { entryId: "b", trackId: 2 },
    { entryId: "c", trackId: 3 },
  ];
  const snapshot = entries.map((entry) => ({ ...entry }));
  const attempted = [];
  const skipped = [];
  const deviceError = normalizeAudioError({
    kind: "output_device_unavailable",
    message: "The audio output device became unavailable.",
    playbackId: 8,
    stateRevision: 14,
  });

  const result = await runCandidateTraversal({
    candidates: ["a", "b", "c"],
    attempt: async (entryId) => {
      attempted.push(entryId);
      return {
        ok: false,
        error: deviceError.message,
        audioError: deviceError,
        entry: entries[0],
        track: { id: 1, title: "A" },
      };
    },
    onTrackFailure: (_failure, entryId) => skipped.push(entryId),
  });

  assert.equal(result.ok, false);
  assert.equal(result.deviceError, true);
  assert.equal(result.preventRestore, undefined);
  assert.deepEqual(attempted, ["a"]);
  assert.deepEqual(skipped, []);
  assert.deepEqual(entries, snapshot, "queue entries/order must be untouched");
  assert.equal(selectRetryEntry(entries, "b", "a"), "a");
  assert.deepEqual(entries, snapshot);

  const controller = read("src/hooks/usePlaybackController.js");
  assert.match(controller, /Device\/engine failures stop automatic queue traversal/);
  assert.match(controller, /Queue contents[\s\S]*?are left untouched/);
  assert.match(controller, /const retryPlayback = useCallback/);
  assert.match(controller, /deviceErrorRef\.current = notice/);
  assert.doesNotMatch(controller, /deviceError[\s\S]{0,200}advanceFromEnd/);
});

test("Phase 14 introduces no new dependencies or schema changes", () => {
  const pkg = JSON.parse(read("package.json"));
  const runtime = Object.keys(pkg.dependencies || {});
  assert.deepEqual(runtime.sort(), [
    "@tauri-apps/api",
    "@tauri-apps/plugin-opener",
    "react",
    "react-dom",
  ]);
  const library = read("src-tauri/src/library.rs");
  assert.match(library, /CURRENT_SCHEMA_VERSION: i64 = 4|SCHEMA_VERSION[^\n]*4/);
});
