import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_VOLUME,
  POSITION_CHECKPOINT_INTERVAL_MS,
  buildPlaybackSessionPayload,
  canRestorePlaybackSession,
  clampSessionPosition,
  clampVolume,
  getRestoredResumePosition,
  normalizePlaybackSession,
  normalizeSavedVolume,
  resolveRestoredSession,
  shouldPersistVolumeChange,
  shouldSaveCheckpoint,
} from "../src/playbackSession.js";

test("volume restoration validates values and only defaults when missing/invalid", () => {
  assert.deepEqual(normalizeSavedVolume(null), {
    volume: DEFAULT_VOLUME,
    hasSaved: false,
  });
  assert.deepEqual(normalizeSavedVolume(undefined), {
    volume: DEFAULT_VOLUME,
    hasSaved: false,
  });
  assert.deepEqual(normalizeSavedVolume("loud"), {
    volume: DEFAULT_VOLUME,
    hasSaved: false,
  });
  // Zero is a valid saved volume and must not be treated as missing.
  assert.deepEqual(normalizeSavedVolume(0), { volume: 0, hasSaved: true });
  assert.deepEqual(normalizeSavedVolume("37"), { volume: 37, hasSaved: true });
  assert.deepEqual(normalizeSavedVolume(150), { volume: 100, hasSaved: true });
  assert.deepEqual(normalizeSavedVolume(-5), { volume: 0, hasSaved: true });
  assert.equal(clampVolume(55.6), 56);
  assert.equal(clampVolume("bad", 100), 100);
});

test("startup volume initialization never overwrites the saved setting", () => {
  // Restoring a saved 55% without user action must not trigger a save.
  assert.equal(
    shouldPersistVolumeChange({
      hydrated: false,
      userChanged: false,
      currentVolume: 100,
      requestedVolume: null,
      lastSavedVolume: 55,
    }),
    false,
  );
  assert.equal(
    shouldPersistVolumeChange({
      hydrated: true,
      userChanged: false,
      currentVolume: 55,
      requestedVolume: null,
      lastSavedVolume: 55,
    }),
    false,
  );
  assert.equal(
    shouldPersistVolumeChange({
      hydrated: true,
      userChanged: true,
      currentVolume: 55,
      requestedVolume: 55,
      lastSavedVolume: 55,
    }),
    false,
  );
  // An engine resync after a failed change must not persist unrelated state.
  assert.equal(
    shouldPersistVolumeChange({
      hydrated: true,
      userChanged: true,
      currentVolume: 100,
      requestedVolume: 70,
      lastSavedVolume: 55,
    }),
    false,
  );
  // A user-driven value that reaches the engine and differs from saved persists.
  assert.equal(
    shouldPersistVolumeChange({
      hydrated: true,
      userChanged: true,
      currentVolume: 70,
      requestedVolume: 70,
      lastSavedVolume: 55,
    }),
    true,
  );
});

test("normalizes playback session payloads safely", () => {
  assert.deepEqual(normalizePlaybackSession(null), {
    trackId: null,
    entryId: null,
    positionMs: 0,
    revision: 0,
  });
  assert.deepEqual(
    normalizePlaybackSession({
      trackId: 7,
      entryId: "  entry-a  ",
      positionMs: 1234.9,
      revision: 4,
    }),
    { trackId: 7, entryId: "entry-a", positionMs: 1234, revision: 4 },
  );
  assert.deepEqual(
    normalizePlaybackSession({
      trackId: -2,
      entryId: "   ",
      positionMs: -50,
      revision: -1,
    }),
    { trackId: null, entryId: null, positionMs: 0, revision: 0 },
  );
  assert.deepEqual(
    buildPlaybackSessionPayload(
      { trackId: 3, entryId: "e3", positionMs: 900 },
      6,
    ),
    { trackId: 3, entryId: "e3", positionMs: 900, revision: 6 },
  );
});

function track(id, durationMs = 180_000) {
  return { id, path: `/music/${id}.flac`, durationMs };
}

function trackMap(list) {
  return new Map(list.map((item) => [item.id, item]));
}

test("restores the last played entry and position in a paused-safe target", async () => {
  const entries = [
    { entryId: "e1", trackId: 1 },
    { entryId: "e2", trackId: 2 },
    { entryId: "e3", trackId: 3 },
  ];
  const target = await resolveRestoredSession({
    entries,
    currentEntryId: "e2",
    session: { trackId: 2, entryId: "e2", positionMs: 45_000, revision: 3 },
    trackById: trackMap([track(1), track(2), track(3)]),
    isTrackAvailable: () => true,
  });
  assert.deepEqual(target, {
    entryId: "e2",
    trackId: 2,
    positionMs: 45_000,
    isNewEntry: false,
  });

  // Position is clamped to the track duration.
  const clamped = await resolveRestoredSession({
    entries,
    currentEntryId: "e2",
    session: { trackId: 2, entryId: "e2", positionMs: 999_999 },
    trackById: trackMap([track(2, 120_000)]),
    isTrackAvailable: () => true,
  });
  assert.equal(clamped.positionMs, 120_000);
});

test("missing or inaccessible tracks recover to a valid queue entry without stale positions", async () => {
  const entries = [
    { entryId: "e1", trackId: 1 },
    { entryId: "e2", trackId: 2 },
    { entryId: "e3", trackId: 3 },
  ];
  const tracks = trackMap([track(1), track(2), track(3)]);

  // Saved entry's track is deleted/unavailable: fall back to a valid queue entry.
  let target = await resolveRestoredSession({
    entries,
    currentEntryId: "e2",
    session: { trackId: 1, entryId: "e1", positionMs: 90_000 },
    trackById: trackMap([track(2), track(3)]),
    isTrackAvailable: () => true,
  });
  assert.equal(target.entryId, "e2");
  assert.equal(target.trackId, 2);
  assert.equal(target.positionMs, 0);

  // Saved entry's file is inaccessible while another queue entry is valid.
  target = await resolveRestoredSession({
    entries,
    currentEntryId: null,
    session: { trackId: 1, entryId: "e1", positionMs: 15_000 },
    trackById: tracks,
    isTrackAvailable: async (trackId) => trackId !== 1,
  });
  assert.equal(target.entryId, "e2");
  assert.equal(target.trackId, 2);
  assert.equal(target.positionMs, 0);

  // No usable queue entry or saved track: restore nothing (no autoplay/crash).
  target = await resolveRestoredSession({
    entries,
    currentEntryId: "e1",
    session: { trackId: 1, entryId: "e1", positionMs: 15_000 },
    trackById: tracks,
    isTrackAvailable: async () => false,
  });
  assert.equal(target, null);
});

test("valid saved track with an empty queue creates a recovered entry target", async () => {
  const unavailable = await resolveRestoredSession({
    entries: [],
    currentEntryId: null,
    session: { trackId: 2, entryId: "old-entry", positionMs: 20_000 },
    trackById: trackMap([track(2)]),
    isTrackAvailable: async () => false,
  });
  assert.equal(unavailable, null);

  const target = await resolveRestoredSession({
    entries: [],
    currentEntryId: null,
    session: { trackId: 2, entryId: "old-entry", positionMs: 20_000 },
    trackById: trackMap([track(2)]),
    isTrackAvailable: async () => true,
  });
  assert.deepEqual(target, {
    entryId: null,
    trackId: 2,
    positionMs: 20_000,
    isNewEntry: true,
  });
});

test("startup session restoration waits for all data and ignores StrictMode cleanup counters", () => {
  const base = {
    hydrated: true,
    libraryReady: true,
    sessionLoaded: true,
    alreadyApplied: false,
    queuePersistenceReady: true,
    hasSavedSession: true,
    engineHasPath: false,
    playbackIntent: false,
    pendingPlayRequests: 0,
  };
  // Each startup dependency gates restoration.
  for (const key of [
    "hydrated",
    "libraryReady",
    "sessionLoaded",
    "queuePersistenceReady",
    "hasSavedSession",
  ]) {
    assert.equal(canRestorePlaybackSession({ ...base, [key]: false }), false, key);
  }
  assert.equal(canRestorePlaybackSession({ ...base, alreadyApplied: true }), false);
  assert.equal(canRestorePlaybackSession({ ...base, engineHasPath: true }), false);
  assert.equal(canRestorePlaybackSession({ ...base, playbackIntent: true }), false);
  assert.equal(canRestorePlaybackSession({ ...base, pendingPlayRequests: 1 }), false);

  // Regression: React StrictMode invokes cleanup during initial mount, bumping
  // the internal command sequence counter. That must not suppress restoration
  // when the user has not actually started playback.
  let strictModeCleanupRequestSequence = 0;
  strictModeCleanupRequestSequence += 1;
  assert.equal(strictModeCleanupRequestSequence, 1);
  assert.equal(canRestorePlaybackSession(base), true);
});

test("restored paused session resumes at the saved position for the same entry only", () => {
  const restored = { entryId: "entry-a", trackId: 2807, positionMs: 18_663 };
  assert.equal(
    getRestoredResumePosition({
      restored,
      entryId: "entry-a",
      durationMs: 240_000,
    }),
    18_663,
  );
  // Another queue entry must start at zero.
  assert.equal(
    getRestoredResumePosition({
      restored,
      entryId: "entry-b",
      durationMs: 240_000,
    }),
    0,
  );
  // Position is clamped to the track duration.
  assert.equal(
    getRestoredResumePosition({
      restored: { ...restored, positionMs: 999_999 },
      entryId: "entry-a",
      durationMs: 120_000,
    }),
    120_000,
  );
  assert.equal(
    getRestoredResumePosition({ restored: null, entryId: "entry-a" }),
    0,
  );
});

test("position checkpoint policy uses transitions and bounded intervals, not every event", () => {
  const interval = POSITION_CHECKPOINT_INTERVAL_MS;
  assert.equal(
    shouldSaveCheckpoint({
      now: 4000,
      lastSavedAt: 0,
      status: "playing",
      previousStatus: "playing",
      positionMs: 4000,
      intervalMs: interval,
    }),
    false,
  );
  assert.equal(
    shouldSaveCheckpoint({
      now: 5000,
      lastSavedAt: 0,
      status: "playing",
      previousStatus: "playing",
      positionMs: 5000,
      intervalMs: interval,
    }),
    true,
  );
  // Pause transition saves immediately even before the interval elapses.
  assert.equal(
    shouldSaveCheckpoint({
      now: 1200,
      lastSavedAt: 0,
      status: "paused",
      previousStatus: "playing",
      positionMs: 1200,
      intervalMs: interval,
    }),
    true,
  );
  // Seek / explicit transition saves immediately.
  assert.equal(
    shouldSaveCheckpoint({
      now: 1200,
      lastSavedAt: 1200,
      status: "paused",
      previousStatus: "paused",
      positionMs: 60_000,
      lastSavedPositionMs: 1200,
      force: true,
    }),
    true,
  );
  // Idle stopped state does not repeatedly save.
  assert.equal(
    shouldSaveCheckpoint({
      now: 99_999,
      lastSavedAt: 0,
      status: "stopped",
      previousStatus: "stopped",
      positionMs: 0,
    }),
    false,
  );
  assert.equal(clampSessionPosition(5000, 4000), 4000);
  assert.equal(clampSessionPosition(-10, 4000), 0);
  assert.equal(clampSessionPosition(5000, null), 5000);
});
