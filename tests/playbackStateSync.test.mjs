import test from "node:test";
import assert from "node:assert/strict";
import {
  INITIAL_PLAYBACK_STATE,
  createPlaybackStateTracker,
  resynchronizePlaybackState,
} from "../src/playbackStateSync.js";

function makeState(overrides = {}) {
  return { ...INITIAL_PLAYBACK_STATE, ...overrides };
}

function playing(overrides = {}) {
  return makeState({
    status: "playing",
    playbackId: 1,
    stateRevision: 1,
    path: "/music/a.flac",
    durationMs: 200000,
    positionMs: 0,
    sampleRate: 44100,
    bitsPerSample: 16,
    channels: 2,
    outputSampleRate: 44100,
    outputSampleFormat: "i16",
    ...overrides,
  });
}

test("old Pause response arriving after a new track starts is ignored", () => {
  const tracker = createPlaybackStateTracker(INITIAL_PLAYBACK_STATE);

  const trackA = playing({
    playbackId: 1,
    stateRevision: 1,
    path: "/music/a.flac",
  });
  assert.equal(tracker.applyStateEvent(trackA).changed, true);
  const pauseToken = tracker.beginRequest("control");

  // New track starts before the old Pause response arrives.
  const trackB = playing({
    playbackId: 2,
    stateRevision: 3,
    path: "/music/b.flac",
  });
  assert.equal(tracker.applyStateEvent(trackB).changed, true);

  const stalePause = tracker.applyCommandResponse(
    pauseToken,
    makeState({
      status: "paused",
      playbackId: 1,
      stateRevision: 2,
      path: "/music/a.flac",
      durationMs: 200000,
      sampleRate: 44100,
      bitsPerSample: 16,
      channels: 2,
      outputSampleRate: 44100,
      outputSampleFormat: "i16",
    }),
  );
  assert.equal(stalePause.applied, false);
  assert.equal(stalePause.reason, "stale-session");
  assert.equal(tracker.getState().path, "/music/b.flac");
  assert.equal(tracker.getState().status, "playing");
  assert.equal(tracker.getState().playbackId, 2);

  // Even an inconsistent high revision from the old session cannot win.
  const forgedOldSession = tracker.applyCommandResponse(
    pauseToken,
    makeState({
      status: "paused",
      playbackId: 1,
      stateRevision: 99,
      path: "/music/a.flac",
    }),
  );
  assert.equal(forgedOldSession.applied, false);
  assert.equal(forgedOldSession.reason, "stale-session");
  assert.equal(tracker.getState().playbackId, 2);
  assert.equal(tracker.getState().path, "/music/b.flac");
});

test("old Seek response arriving after a track switch is ignored", () => {
  const tracker = createPlaybackStateTracker(INITIAL_PLAYBACK_STATE);
  tracker.applyStateEvent(
    playing({ playbackId: 1, stateRevision: 4, path: "/music/a.flac" }),
  );
  const seekToken = tracker.beginRequest("seek");

  const trackB = playing({
    playbackId: 2,
    stateRevision: 6,
    path: "/music/b.flac",
  });
  assert.equal(tracker.applyStateEvent(trackB).changed, true);

  const staleSeek = tracker.applyCommandResponse(
    seekToken,
    makeState({
      status: "playing",
      playbackId: 1,
      stateRevision: 5,
      path: "/music/a.flac",
      positionMs: 12000,
      durationMs: 200000,
      sampleRate: 44100,
      bitsPerSample: 16,
      channels: 2,
      outputSampleRate: 44100,
      outputSampleFormat: "i16",
    }),
  );
  assert.equal(staleSeek.applied, false);
  assert.equal(staleSeek.reason, "stale-session");
  assert.equal(tracker.getState().path, "/music/b.flac");
  assert.equal(tracker.getState().positionMs, 0);
  assert.equal(tracker.getState().playbackId, 2);
});

test("multiple rapid Volume changes resolving out of order keep the latest request", () => {
  const tracker = createPlaybackStateTracker(INITIAL_PLAYBACK_STATE);
  tracker.applyStateEvent(
    playing({ playbackId: 1, stateRevision: 1, volume: 100 }),
  );

  const v1 = tracker.beginRequest("volume");
  assert.equal(tracker.applyOptimisticVolume(30).changed, true);
  const v2 = tracker.beginRequest("volume");
  assert.equal(tracker.applyOptimisticVolume(60).changed, true);
  const v3 = tracker.beginRequest("volume");
  assert.equal(tracker.applyOptimisticVolume(100).changed, true);
  assert.equal(tracker.getState().volume, 100);
  assert.equal(tracker.isLatestRequest(v3), true);
  assert.equal(tracker.isLatestRequest(v1), false);

  // Out-of-order resolution: latest request completes last, older ones arrive
  // after it (or after newer intent was registered).
  const latestResponse = tracker.applyCommandResponse(
    v3,
    playing({ playbackId: 1, stateRevision: 4, volume: 100 }),
  );
  assert.equal(latestResponse.applied, true);
  assert.equal(tracker.getState().volume, 100);

  const middleResponse = tracker.applyCommandResponse(
    v2,
    playing({ playbackId: 1, stateRevision: 3, volume: 60 }),
  );
  assert.equal(middleResponse.applied, false);
  assert.equal(middleResponse.reason, "superseded-request");

  const firstResponse = tracker.applyCommandResponse(
    v1,
    playing({ playbackId: 1, stateRevision: 2, volume: 30 }),
  );
  assert.equal(firstResponse.applied, false);
  assert.equal(tracker.getState().volume, 100);

  // Without revision metadata, latest-issued lane ordering still wins.
  const legacyTracker = createPlaybackStateTracker({
    ...INITIAL_PLAYBACK_STATE,
    status: "playing",
    path: "/music/a.flac",
  });
  delete legacyTracker.getState().stateRevision;
  const l1 = legacyTracker.beginRequest("volume");
  legacyTracker.applyOptimisticVolume(20);
  const l2 = legacyTracker.beginRequest("volume");
  legacyTracker.applyOptimisticVolume(80);
  const newer = legacyTracker.applyCommandResponse(
    l2,
    makeState({ status: "playing", volume: 80 }),
  );
  const older = legacyTracker.applyCommandResponse(
    l1,
    makeState({ status: "playing", volume: 20 }),
  );
  assert.equal(newer.applied, true);
  assert.equal(older.applied, false);
  assert.equal(older.reason, "superseded-request");
  assert.equal(legacyTracker.getState().volume, 80);
});

test("outdated state event after a newer playback session is rejected", () => {
  const tracker = createPlaybackStateTracker(INITIAL_PLAYBACK_STATE);
  const newer = tracker.applyStateEvent(
    playing({ playbackId: 5, stateRevision: 10, path: "/music/new.flac" }),
  );
  assert.equal(newer.changed, true);

  const outdated = tracker.applyStateEvent(
    playing({ playbackId: 4, stateRevision: 9, path: "/music/old.flac" }),
  );
  assert.equal(outdated.applied, false);
  assert.equal(outdated.reason, "stale-session");
  assert.equal(tracker.getState().path, "/music/new.flac");
  assert.equal(tracker.getState().playbackId, 5);

  // Duplicate delivery of the already-applied revision is ignored.
  const duplicate = tracker.applyStateEvent(
    playing({ playbackId: 5, stateRevision: 10, path: "/music/new.flac" }),
  );
  assert.equal(duplicate.applied, false);
  assert.equal(duplicate.changed, false);
  assert.equal(duplicate.reason, "duplicate-revision");

  // Same state as a command response (shared revision) is also applied once.
  const token = tracker.beginRequest("control");
  const eventFirst = tracker.applyStateEvent(
    playing({
      playbackId: 5,
      stateRevision: 11,
      path: "/music/new.flac",
      status: "paused",
    }),
  );
  assert.equal(eventFirst.applied, true);
  const responseDuplicate = tracker.applyCommandResponse(
    token,
    playing({
      playbackId: 5,
      stateRevision: 11,
      path: "/music/new.flac",
      status: "paused",
    }),
  );
  assert.equal(responseDuplicate.applied, false);
  assert.equal(responseDuplicate.reason, "duplicate-revision");
});

test("failed command triggers safe state resynchronization and no loop", async () => {
  const tracker = createPlaybackStateTracker(INITIAL_PLAYBACK_STATE);
  tracker.applyStateEvent(
    playing({ playbackId: 3, stateRevision: 7, path: "/music/a.flac" }),
  );

  // Simulated failed command: engine state is one revision newer (paused).
  const resyncResult = await resynchronizePlaybackState(tracker, async () =>
    playing({
      playbackId: 3,
      stateRevision: 8,
      path: "/music/a.flac",
      status: "paused",
      positionMs: 4200,
    }),
  );
  assert.equal(resyncResult.applied, true);
  assert.equal(resyncResult.changed, true);
  assert.equal(tracker.getState().status, "paused");
  assert.equal(tracker.getState().stateRevision, 8);
  assert.equal(tracker.getState().positionMs, 4200);

  // A stale resync snapshot cannot regress the current session.
  const staleResync = await resynchronizePlaybackState(tracker, async () =>
    playing({ playbackId: 2, stateRevision: 99, path: "/music/old.flac" }),
  );
  assert.equal(staleResync.applied, false);
  assert.equal(staleResync.reason, "stale-session");
  assert.equal(tracker.getState().path, "/music/a.flac");

  // Failed volume command: optimistic volume is reverted by an equal-revision
  // resync even when the engine state never changed.
  tracker.applyOptimisticVolume(25);
  assert.equal(tracker.getState().volume, 25);
  const correction = await resynchronizePlaybackState(tracker, async () =>
    playing({
      playbackId: 3,
      stateRevision: 8,
      path: "/music/a.flac",
      status: "paused",
      positionMs: 4200,
      volume: 100,
    }),
  );
  assert.equal(correction.applied, true);
  assert.equal(correction.changed, true);
  assert.equal(tracker.getState().volume, 100);
  assert.equal(tracker.getState().stateRevision, 8);

  // A failing resync itself is swallowed and leaves state intact.
  const failedResync = await resynchronizePlaybackState(tracker, async () => {
    throw new Error("ipc unavailable");
  });
  assert.equal(failedResync.applied, false);
  assert.equal(failedResync.reason, "resync-failed");
  assert.equal(tracker.getState().status, "paused");
});

test("current-session position events are accepted and stale ones are rejected", () => {
  const tracker = createPlaybackStateTracker(INITIAL_PLAYBACK_STATE);
  tracker.applyStateEvent(
    playing({
      playbackId: 2,
      stateRevision: 5,
      path: "/music/b.flac",
      positionMs: 1000,
    }),
  );

  const currentPosition = tracker.applyPositionEvent({
    playbackId: 2,
    stateRevision: 5,
    positionMs: 1500,
    durationMs: 200000,
    positionFrames: 66150,
  });
  assert.equal(currentPosition.applied, true);
  assert.equal(currentPosition.changed, true);
  assert.equal(tracker.getState().positionMs, 1500);
  assert.equal(tracker.getState().durationMs, 200000);

  // Older playback session.
  const oldSession = tracker.applyPositionEvent({
    playbackId: 1,
    stateRevision: 5,
    positionMs: 1600,
    durationMs: 200000,
  });
  assert.equal(oldSession.applied, false);
  assert.equal(oldSession.reason, "stale-session");

  // Older state revision (e.g., position emitted before a newer command state).
  const oldRevision = tracker.applyPositionEvent({
    playbackId: 2,
    stateRevision: 4,
    positionMs: 1700,
    durationMs: 200000,
  });
  assert.equal(oldRevision.applied, false);
  assert.equal(oldRevision.reason, "stale-revision");

  // Same revision cannot move progress backwards.
  const regressed = tracker.applyPositionEvent({
    playbackId: 2,
    stateRevision: 5,
    positionMs: 1200,
    durationMs: 200000,
  });
  assert.equal(regressed.applied, false);
  assert.equal(regressed.reason, "stale-position");
  assert.equal(tracker.getState().positionMs, 1500);

  // Duplicate position does not cause an unnecessary state update.
  const duplicate = tracker.applyPositionEvent({
    playbackId: 2,
    stateRevision: 5,
    positionMs: 1500,
    durationMs: 200000,
  });
  assert.equal(duplicate.applied, false);
  assert.equal(duplicate.changed, false);
  assert.equal(duplicate.reason, "no-change");
});

test("a position event ahead of a state response advances the revision watermark", () => {
  const tracker = createPlaybackStateTracker(INITIAL_PLAYBACK_STATE);
  tracker.applyStateEvent(
    playing({
      playbackId: 2,
      stateRevision: 5,
      path: "/music/b.flac",
      positionMs: 1000,
    }),
  );
  const seekToken = tracker.beginRequest("seek");

  // Newer position event (revision 7) arrives before the older state response
  // (revision 6) and before the matching full state (revision 7).
  const ahead = tracker.applyPositionEvent({
    playbackId: 2,
    stateRevision: 7,
    positionMs: 5000,
    durationMs: 200000,
  });
  assert.equal(ahead.applied, true);
  assert.equal(tracker.getState().positionMs, 5000);
  assert.equal(tracker.getState().stateRevision, 5);

  const olderState = tracker.applyCommandResponse(
    seekToken,
    playing({
      playbackId: 2,
      stateRevision: 6,
      path: "/music/b.flac",
      positionMs: 2000,
    }),
  );
  assert.equal(olderState.applied, false);
  assert.equal(olderState.reason, "stale-revision");
  assert.equal(tracker.getState().positionMs, 5000);
  assert.equal(tracker.getState().stateRevision, 5);

  // Same ahead-of-state revision also cannot move progress backwards.
  const regressedAhead = tracker.applyPositionEvent({
    playbackId: 2,
    stateRevision: 7,
    positionMs: 4500,
    durationMs: 200000,
  });
  assert.equal(regressedAhead.applied, false);
  assert.equal(regressedAhead.reason, "stale-position");
  assert.equal(tracker.getState().positionMs, 5000);

  // The matching full state for revision 7 applies while preserving the newer
  // progress already reported by the revision-7 position event.
  const matching = tracker.applyStateEvent(
    playing({
      playbackId: 2,
      stateRevision: 7,
      path: "/music/b.flac",
      positionMs: 3000,
    }),
  );
  assert.equal(matching.applied, true);
  assert.equal(matching.changed, true);
  assert.equal(tracker.getState().stateRevision, 7);
  assert.equal(tracker.getState().positionMs, 5000);
});

test("a newer stopped reset replaces playbackId 0 but an older reset is ignored", () => {
  const tracker = createPlaybackStateTracker(INITIAL_PLAYBACK_STATE);
  tracker.applyStateEvent(
    playing({ playbackId: 5, stateRevision: 10, path: "/music/a.flac" }),
  );

  // Stale stopped snapshot with an older revision cannot clear the session.
  const staleStop = tracker.applyStateEvent(
    makeState({ status: "stopped", playbackId: 0, stateRevision: 9 }),
  );
  assert.equal(staleStop.applied, false);
  assert.equal(staleStop.reason, "stale-session");
  assert.equal(tracker.getState().playbackId, 5);

  // Newer stopped reset is accepted (explicit stop / error abort).
  const reset = tracker.applyStateEvent(
    makeState({
      status: "stopped",
      playbackId: 0,
      stateRevision: 11,
      path: null,
      volume: 100,
    }),
  );
  assert.equal(reset.applied, true);
  assert.equal(reset.changed, true);
  assert.equal(tracker.getState().status, "stopped");
  assert.equal(tracker.getState().playbackId, 0);
  assert.equal(tracker.getState().path, null);
});
