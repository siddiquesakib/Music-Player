import assert from "node:assert/strict";
import test from "node:test";
import {
  clampSeekTarget,
  getTransportState,
  normalizePlayerViewMode,
} from "../src/playbackUiUtils.js";

test("transport controls enable play, pause, resume, and seeking for restored sessions", () => {
  const restored = getTransportState({
    playerState: {
      status: "paused",
      path: "/music/song.flac",
      durationMs: 180_000,
      positionMs: 45_000,
      volume: 55,
    },
    hasActiveTrack: true,
    isLoading: false,
    queueCount: 2,
  });
  assert.equal(restored.hasTrack, true);
  assert.equal(restored.isPlaying, false);
  assert.equal(restored.seekable, true);
  assert.equal(restored.canTogglePlay, true);
  assert.equal(restored.clampedPositionMs, 45_000);

  const playing = getTransportState({
    playerState: {
      status: "playing",
      path: "/music/song.flac",
      durationMs: 180_000,
      positionMs: 70_000,
    },
    isLoading: false,
    queueCount: 1,
  });
  assert.equal(playing.isPlaying, true);
  assert.equal(playing.seekable, true);
  assert.equal(playing.canTogglePlay, true);

  const pausedAfterPause = getTransportState({
    playerState: {
      status: "paused",
      path: "/music/song.flac",
      durationMs: 180_000,
      positionMs: 70_000,
    },
    isLoading: false,
    queueCount: 1,
  });
  assert.equal(pausedAfterPause.isPlaying, false);
  assert.equal(pausedAfterPause.clampedPositionMs, 70_000);
  assert.equal(pausedAfterPause.canTogglePlay, true);
});

test("stopped, loading, and empty states keep controls safe", () => {
  const queueOnly = getTransportState({
    playerState: { status: "stopped", path: null, positionMs: 0 },
    queueCount: 3,
  });
  assert.equal(queueOnly.hasTrack, false);
  assert.equal(queueOnly.seekable, false);
  assert.equal(queueOnly.canTogglePlay, true);

  const empty = getTransportState({
    playerState: { status: "stopped", path: null, positionMs: 0 },
    queueCount: 0,
  });
  assert.equal(empty.canTogglePlay, false);
  assert.equal(empty.seekable, false);

  const loading = getTransportState({
    playerState: {
      status: "playing",
      path: "/music/song.flac",
      durationMs: 10_000,
      positionMs: 1000,
    },
    isLoading: true,
  });
  assert.equal(loading.canTogglePlay, false);
  assert.equal(loading.seekable, false);

  // A stopped track with a rendered path is not seekable (engine state is stopped).
  const stoppedWithPath = getTransportState({
    playerState: {
      status: "stopped",
      path: "/music/song.flac",
      durationMs: 10_000,
      positionMs: 10_000,
    },
  });
  assert.equal(stoppedWithPath.hasTrack, true);
  assert.equal(stoppedWithPath.seekable, false);
  assert.equal(stoppedWithPath.canTogglePlay, true);
  assert.equal(stoppedWithPath.clampedPositionMs, 10_000);
});

test("seek values are clamped and player view navigation only accepts valid modes", () => {
  assert.equal(clampSeekTarget(12_000, 10_000), 10_000);
  assert.equal(clampSeekTarget(-100, 10_000), 0);
  assert.equal(clampSeekTarget(4000, 0), 4000);
  assert.equal(clampSeekTarget("bad", 10_000), 0);

  // Navigating Now Playing <-> Lyrics preserves whichever mode was requested;
  // unknown values close the overlay rather than creating a broken view.
  assert.equal(normalizePlayerViewMode("nowplaying"), "nowplaying");
  assert.equal(normalizePlayerViewMode("lyrics"), "lyrics");
  assert.equal(normalizePlayerViewMode("unknown"), null);
  assert.equal(normalizePlayerViewMode(null), null);
});
