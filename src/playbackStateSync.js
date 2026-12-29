/**
 * Pure playback-state synchronization helpers used by useAudioPlayer.
 *
 * Ordering is driven by the engine's monotonic `stateRevision` (incremented on
 * every published PlaybackState) plus the playback session id (`playbackId`).
 * Local command tokens additionally enforce latest-issued request ordering per
 * command lane (play / control / seek / volume), so out-of-order command
 * responses can never regress newer local intent.
 *
 * Kept dependency-free so it can be unit-tested with Node's test runner.
 */

export const PLAYBACK_VISIBLE_FIELDS = [
  "status",
  "playbackId",
  "path",
  "durationMs",
  "positionMs",
  "sampleRate",
  "bitsPerSample",
  "channels",
  "outputSampleRate",
  "outputSampleFormat",
  "volume",
];

export const INITIAL_PLAYBACK_STATE = {
  status: "stopped",
  stateRevision: 0,
  playbackId: 0,
  path: null,
  durationMs: null,
  positionMs: 0,
  sampleRate: null,
  bitsPerSample: null,
  channels: null,
  outputSampleRate: null,
  outputSampleFormat: null,
  volume: 100,
};

function finiteNumberOrNull(value) {
  if (value == null || value === "") return null;
  const number = Number(value);
  return Number.isFinite(number) ? number : null;
}

function revisionOf(state) {
  return finiteNumberOrNull(state?.stateRevision);
}

function playbackIdOf(state) {
  return finiteNumberOrNull(state?.playbackId) ?? 0;
}

/**
 * Validate and normalize a PlaybackState-shaped payload. Returns null for
 * malformed payloads so they can never replace valid state.
 */
export function normalizePlaybackState(payload) {
  if (
    !payload ||
    typeof payload !== "object" ||
    typeof payload.status !== "string"
  ) {
    return null;
  }
  const normalized = { ...payload };
  normalized.playbackId = playbackIdOf(payload);
  if (payload.stateRevision != null) {
    const revision = finiteNumberOrNull(payload.stateRevision);
    if (revision == null) {
      delete normalized.stateRevision;
    } else {
      normalized.stateRevision = revision;
    }
  } else {
    delete normalized.stateRevision;
  }
  return normalized;
}

export function visibleStateChanged(previous, next) {
  for (const field of PLAYBACK_VISIBLE_FIELDS) {
    if (previous?.[field] !== next?.[field]) return true;
  }
  return false;
}

export function createPlaybackStateTracker(
  initialState = INITIAL_PLAYBACK_STATE,
) {
  let current = normalizePlaybackState(initialState) ?? {
    ...INITIAL_PLAYBACK_STATE,
  };
  let nextRequestId = 0;
  const latestRequestByLane = new Map();
  const acceptedRequestByLane = new Map();
  // Highest engine revision observed in any session-valid payload (including
  // position events), used to reject full-state snapshots older than one
  // already observed even when their delivery order is reversed.
  let highestSeenRevision = revisionOf(current);
  // Newest position event accepted for a revision beyond the last applied full
  // state. Keeps same-revision position events monotonic and lets a matching
  // full state avoid regressing progress captured by a newer position event.
  let positionWatermark = null;

  function noteRevision(revision) {
    if (revision == null) return;
    if (highestSeenRevision == null || revision > highestSeenRevision) {
      highestSeenRevision = revision;
    }
  }

  const makeResult = (applied, changed, reason = null) => ({
    applied,
    changed,
    state: current,
    reason,
  });

  /**
   * Allocate a local command token. The newest issued request in a lane owns
   * that lane; older responses are rejected as superseded.
   */
  function beginRequest(lane = "control", options = {}) {
    const latestWins = options.latestWins !== false;
    const requestId = nextRequestId + 1;
    nextRequestId = requestId;
    if (latestWins) latestRequestByLane.set(lane, requestId);
    return {
      requestId,
      lane,
      latestWins,
      startedPlaybackId: playbackIdOf(current),
      startedRevision: revisionOf(current),
    };
  }

  function applyFullState(rawPayload, source, token) {
    const incoming = normalizePlaybackState(rawPayload);
    if (!incoming) return makeResult(false, false, "invalid-state");

    const incomingPlaybackId = playbackIdOf(incoming);
    const currentPlaybackId = playbackIdOf(current);
    const incomingRevision = revisionOf(incoming);
    const currentRevision = revisionOf(current);

    // Stopping/aborting resets the engine state to playbackId 0 with a newer
    // revision. Allow that terminal reset, but never an older stopped snapshot.
    const stoppedReset =
      incomingPlaybackId === 0 &&
      incoming.status === "stopped" &&
      incomingRevision != null &&
      currentRevision != null &&
      incomingRevision > currentRevision;

    // A state snapshot from an older playback session can never overwrite the
    // current track's path, status, or playbackId.
    if (incomingPlaybackId < currentPlaybackId && !stoppedReset) {
      return makeResult(false, false, "stale-session");
    }

    // Only the latest issued request in a command lane may apply a response,
    // regardless of response arrival order.
    if (source === "response" && token?.latestWins) {
      if (latestRequestByLane.get(token.lane) !== token.requestId) {
        return makeResult(false, false, "superseded-request");
      }
    }

    const watermarkRevision =
      currentRevision != null && highestSeenRevision != null
        ? Math.max(currentRevision, highestSeenRevision)
        : (currentRevision ?? highestSeenRevision);

    if (incomingRevision != null && currentRevision != null) {
      if (
        incomingRevision < currentRevision ||
        (watermarkRevision != null && incomingRevision < watermarkRevision)
      ) {
        return makeResult(false, false, "stale-revision");
      }
      if (incomingRevision === currentRevision && source !== "resync") {
        // State events and command responses for the same engine publish share
        // a revision. Apply it once and ignore the duplicate delivery.
        return makeResult(false, false, "duplicate-revision");
      }
    } else if (incomingRevision != null && watermarkRevision != null) {
      if (incomingRevision < watermarkRevision) {
        return makeResult(false, false, "stale-revision");
      }
    } else if (source === "response" && token) {
      const accepted = acceptedRequestByLane.get(token.lane) ?? 0;
      if (token.requestId < accepted) {
        return makeResult(false, false, "stale-request");
      }
    }

    if (source === "response" && token) {
      const accepted = acceptedRequestByLane.get(token.lane) ?? 0;
      if (token.requestId < accepted) {
        return makeResult(false, false, "stale-request");
      }
    }

    const visibleChanged = visibleStateChanged(current, incoming);
    if (!visibleChanged) {
      // Preserve monotonic ordering metadata even when the visible state is
      // unchanged; skip the React update to avoid unnecessary renders.
      if (
        incomingRevision != null &&
        (currentRevision == null || incomingRevision > currentRevision)
      ) {
        current = { ...current, ...incoming };
        noteRevision(incomingRevision);
        positionWatermark = null;
        if (source === "response" && token) {
          acceptedRequestByLane.set(token.lane, token.requestId);
        }
        return makeResult(true, false, "revision-only");
      }
      return makeResult(false, false, "no-change");
    }

    const next = { ...incoming };
    if (revisionOf(next) == null && currentRevision != null) {
      // Legacy payload without a revision must not discard known ordering.
      next.stateRevision = currentRevision;
    } else if (
      incomingRevision != null &&
      currentRevision != null &&
      incomingRevision > currentRevision &&
      positionWatermark?.revision === incomingRevision
    ) {
      // A position event for this exact revision was delivered before this
      // full snapshot; keep the newer progress it reported.
      next.positionMs = current.positionMs;
      next.durationMs = current.durationMs;
    }
    current = next;
    noteRevision(incomingRevision);
    positionWatermark = null;
    if (source === "response" && token) {
      acceptedRequestByLane.set(token.lane, token.requestId);
    }
    return makeResult(true, true, null);
  }

  function applyStateEvent(payload) {
    return applyFullState(payload, "event", null);
  }

  function applyCommandResponse(token, payload) {
    return applyFullState(payload, "response", token);
  }

  /**
   * Apply a player_get_state snapshot. Equal-revision snapshots are allowed
   * here only when a visible field differs (for example, reverting an
   * optimistic volume change after a failed command), while older revisions
   * and older playback sessions remain rejected.
   */
  function applyResync(payload) {
    return applyFullState(payload, "resync", null);
  }

  function applyPositionEvent(payload) {
    if (!payload || typeof payload !== "object") {
      return makeResult(false, false, "invalid-position");
    }
    const positionMs = finiteNumberOrNull(payload.positionMs);
    if (positionMs == null) {
      return makeResult(false, false, "invalid-position");
    }
    const incomingPlaybackId = playbackIdOf(payload);
    if (incomingPlaybackId !== playbackIdOf(current)) {
      return makeResult(false, false, "stale-session");
    }

    const incomingRevision = revisionOf(payload);
    const currentRevision = revisionOf(current);
    const watermarkRevision =
      currentRevision != null && highestSeenRevision != null
        ? Math.max(currentRevision, highestSeenRevision)
        : (currentRevision ?? highestSeenRevision);
    if (
      incomingRevision != null &&
      watermarkRevision != null &&
      incomingRevision < watermarkRevision
    ) {
      return makeResult(false, false, "stale-revision");
    }

    const nextPosition = Math.max(0, positionMs);
    const currentPosition = finiteNumberOrNull(current.positionMs) ?? 0;
    if (
      incomingRevision != null &&
      positionWatermark &&
      incomingRevision === positionWatermark.revision &&
      nextPosition < positionWatermark.positionMs
    ) {
      // Same ahead-of-state revision: playback progress must not regress.
      return makeResult(false, false, "stale-position");
    }
    if (
      incomingRevision != null &&
      currentRevision != null &&
      incomingRevision === currentRevision &&
      nextPosition < currentPosition
    ) {
      // Same published state: playback progress must not move backwards.
      return makeResult(false, false, "stale-position");
    }

    const incomingDuration =
      payload.durationMs != null &&
      Number.isFinite(Number(payload.durationMs))
        ? Number(payload.durationMs)
        : current.durationMs;
    const next = {
      ...current,
      positionMs: nextPosition,
      durationMs: incomingDuration,
    };
    if (!visibleStateChanged(current, next)) {
      if (
        incomingRevision != null &&
        (currentRevision == null || incomingRevision > currentRevision)
      ) {
        noteRevision(incomingRevision);
        positionWatermark = {
          revision: incomingRevision,
          positionMs: nextPosition,
        };
        return makeResult(true, false, "revision-only");
      }
      return makeResult(false, false, "no-change");
    }
    current = next;
    noteRevision(incomingRevision);
    if (
      incomingRevision != null &&
      (currentRevision == null || incomingRevision > currentRevision)
    ) {
      positionWatermark = {
        revision: incomingRevision,
        positionMs: nextPosition,
      };
    }
    return makeResult(true, true, null);
  }

  /**
   * Optimistic local volume update. Does not advance the engine revision;
   * authoritative state with a newer revision (or an equal-revision resync
   * after a failed command) replaces it.
   */
  function applyOptimisticVolume(rawVolume) {
    const volume = Math.max(
      0,
      Math.min(100, Math.round(Number(rawVolume) || 0)),
    );
    if (volume === current.volume) {
      return makeResult(false, false, "no-change");
    }
    current = { ...current, volume };
    return makeResult(true, true, null);
  }

  function getState() {
    return current;
  }

  function isLatestRequest(token) {
    if (!token || !token.latestWins) return true;
    return latestRequestByLane.get(token.lane) === token.requestId;
  }

  return {
    beginRequest,
    applyStateEvent,
    applyCommandResponse,
    applyResync,
    applyPositionEvent,
    applyOptimisticVolume,
    isLatestRequest,
    getState,
  };
}

/**
 * Safely resynchronize after a failed command. A resync failure is swallowed
 * (the caller keeps the original command error); it never starts a retry loop.
 */
export async function resynchronizePlaybackState(tracker, fetchState) {
  try {
    const payload = await fetchState();
    return tracker.applyResync(payload);
  } catch {
    return {
      applied: false,
      changed: false,
      state: tracker.getState(),
      reason: "resync-failed",
    };
  }
}
