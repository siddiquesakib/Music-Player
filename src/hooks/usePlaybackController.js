import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useAudioPlayer } from "./useAudioPlayer";
import { trackTitle } from "../trackFormat";
import {
  errorDedupKey,
  isDeviceError,
  isStalePlaybackError,
  isTrackError,
  normalizeAudioError,
} from "../playbackErrors";
import {
  buildErrorCandidates,
  createErrorDeduper,
  runCandidateTraversal,
  selectRetryEntry,
} from "../playbackRecovery";
import {
  buildActiveEntries,
  buildCandidates,
  createQueueEntryId,
  getUpcomingCount,
  insertEntryAfter,
  insertIdAfter,
  moveEntryByOffset,
  moveEntryRelative,
  moveIdByOffset,
  moveIdRelative,
  nextRepeatMode,
  normalizePlayOrder,
  normalizeRepeatMode,
  removeEntry,
  shuffleEntries,
  uniqueIds,
} from "../queueUtils";
import {
  buildQueueSnapshot,
  createQueuePersistence,
} from "../queuePersistence";
import {
  applySuccessfulPlay,
  canGoPrevious,
  getNextCandidates,
  selectEffectiveCurrentEntryId,
  shouldApplyPlayResult,
} from "../queueStateMachine";
import {
  DEFAULT_VOLUME,
  POSITION_CHECKPOINT_INTERVAL_MS,
  SESSION_SAVE_DEBOUNCE_MS,
  buildPlaybackSessionPayload,
  clampSessionPosition,
  clampVolume,
  normalizePlaybackSession,
  canRestorePlaybackSession,
  getRestoredResumePosition,
  normalizeSavedVolume,
  resolveRestoredSession,
  shouldPersistVolumeChange,
  shouldSaveCheckpoint,
} from "../playbackSession";

const INITIAL_QUEUE = {
  entries: [],
  currentEntryId: null,
  shuffle: false,
  repeatMode: "off",
  playOrder: [],
};

const RESTART_THRESHOLD_MS = 3000;
const VOLUME_SAVE_DEBOUNCE_MS = 400;

function parseStoredQueue(stored) {
  const rawEntries = Array.isArray(stored?.entries) ? stored.entries : [];
  const entries = [];
  const seen = new Set();
  for (const item of rawEntries) {
    if (!item || typeof item.entryId !== "string" || !item.entryId) {
      continue;
    }
    const trackId = Number(item.trackId);
    if (!Number.isFinite(trackId) || seen.has(item.entryId)) continue;
    seen.add(item.entryId);
    entries.push({ entryId: item.entryId, trackId });
  }
  const repeatMode = normalizeRepeatMode(stored?.repeatMode);
  const shuffle = Boolean(stored?.shuffle);
  const currentEntryId =
    typeof stored?.currentEntryId === "string" &&
    entries.some((entry) => entry.entryId === stored.currentEntryId)
      ? stored.currentEntryId
      : null;
  const playOrder = shuffle
    ? normalizePlayOrder(entries, currentEntryId, stored?.playOrder)
    : [];
  return { entries, currentEntryId, shuffle, repeatMode, playOrder };
}

/**
 * Playback controller: wraps the low-level audio player hook and owns the
 * playback queue, shuffle/repeat modes, automatic next-track transitions and
 * queue persistence. Queue entries reference library track IDs only.
 */
export function usePlaybackController({
  libraryTracks,
  libraryReady,
  notify,
}) {
  const player = useAudioPlayer();
  const [queue, setQueue] = useState(INITIAL_QUEUE);
  const [hydrated, setHydrated] = useState(false);
  const [deviceError, setDeviceError] = useState(null);
  const [pendingEntryId, setPendingEntryId] = useState(null);
  const [playbackSettledSeq, setPlaybackSettledSeq] = useState(0);
  const [restoredSession, setRestoredSession] = useState(null);
  const [sessionLoaded, setSessionLoaded] = useState(false);
  const [volumeReady, setVolumeReady] = useState(false);

  const queueRef = useRef(queue);
  const hydratedRef = useRef(false);
  const queueTouchedRef = useRef(false);
  const playerRef = useRef(player);
  const notifyRef = useRef(notify);
  const requestSeqRef = useRef(0);
  const pendingPlayRequestsRef = useRef(0);
  const detachedRef = useRef(null);
  const lastEndedSeqRef = useRef(0);
  const lastHandledEndedPlaybackIdRef = useRef(null);
  const deviceErrorRef = useRef(null);
  const errorDeduperRef = useRef(null);
  if (errorDeduperRef.current == null) {
    errorDeduperRef.current = createErrorDeduper();
  }
  const notifiedSkipsRef = useRef(new Set());
  const lastHandledErrorSeqRef = useRef(0);
  const lastActivePlaybackIdRef = useRef(0);
  const lastKnownPathRef = useRef(null);
  const pendingEntryIdRef = useRef(null);
  const mountedRef = useRef(true);
  const persistenceRef = useRef(null);
  const persistenceReadyRef = useRef(false);
  const pendingEndedEventRef = useRef(null);

  const restoredSessionRef = useRef(null);
  const sessionLoadedRef = useRef(false);
  const sessionStorageEnabledRef = useRef(false);
  const sessionRestoreAppliedRef = useRef(false);
  const playbackIntentRef = useRef(false);
  const storedSessionRef = useRef(null);
  const sessionRevisionRef = useRef(0);
  const latestSessionRef = useRef(null);
  const sessionSaveRef = useRef({
    timer: null,
    inFlight: false,
    dirty: false,
    immediate: false,
    errorNotified: false,
  });
  const lastSavedCheckpointRef = useRef({
    time: 0,
    trackId: null,
    entryId: null,
    positionMs: 0,
  });
  const lastObservedStatusRef = useRef(null);
  const volumeHydratedRef = useRef(false);
  const volumeReadyRef = useRef(null);
  const lastSavedVolumeRef = useRef(DEFAULT_VOLUME);
  const volumeRequestedRef = useRef(null);
  const volumeUserChangeRef = useRef(false);
  const volumeSaveTimerRef = useRef(null);
  const volumeSaveSeqRef = useRef(0);
  const volumeSaveFailureNotifiedRef = useRef(false);
  if (persistenceRef.current == null) {
    persistenceRef.current = createQueuePersistence({
      save: (state) => invoke("save_queue_state", { state }),
      onError: () => {
        if (mountedRef.current) {
          notifyRef.current?.("Could not save the play queue.", "error");
        }
      },
    });
  }

  const trackById = useMemo(
    () => new Map((libraryTracks || []).map((track) => [track.id, track])),
    [libraryTracks],
  );
  const trackByIdRef = useRef(trackById);

  queueRef.current = queue;
  playerRef.current = player;
  notifyRef.current = notify;
  trackByIdRef.current = trackById;
  hydratedRef.current = hydrated;
  deviceErrorRef.current = deviceError;
  pendingEntryIdRef.current = pendingEntryId;
  if (player.state.playbackId > 0) {
    lastActivePlaybackIdRef.current = player.state.playbackId;
  }
  if (player.state.path) {
    lastKnownPathRef.current = player.state.path;
  }

  const commitQueue = useCallback((updater) => {
    if (!mountedRef.current) return queueRef.current;
    const current = queueRef.current;
    const next =
      typeof updater === "function" ? updater(current) : updater;
    if (!next || next === current) return current;
    queueTouchedRef.current = true;
    queueRef.current = next;
    setQueue(next);
    return next;
  }, []);

  const setPendingEntry = useCallback((entryId) => {
    pendingEntryIdRef.current = entryId;
    if (mountedRef.current) setPendingEntryId(entryId);
  }, []);

  const clearPendingEntry = useCallback(() => {
    if (pendingEntryIdRef.current == null) return;
    pendingEntryIdRef.current = null;
    if (mountedRef.current) setPendingEntryId(null);
  }, []);

  const clearRestoredSession = useCallback(() => {
    if (restoredSessionRef.current == null) return;
    restoredSessionRef.current = null;
    if (mountedRef.current) setRestoredSession(null);
  }, []);

  const waitForVolumeReady = useCallback(async () => {
    try {
      await volumeReadyRef.current;
    } catch {
      // A failed volume restore leaves the engine at its current volume.
    }
  }, []);

  const resolveCurrentSessionIdentity = useCallback((rawState = playerRef.current.state) => {
    const currentQueue = queueRef.current;
    const entry = currentQueue.currentEntryId
      ? currentQueue.entries.find(
          (item) => item.entryId === currentQueue.currentEntryId,
        ) ?? null
      : null;
    let trackId = entry?.trackId ?? null;
    if (trackId == null && rawState?.path) {
      for (const track of trackByIdRef.current.values()) {
        if (track.path === rawState.path) {
          trackId = track.id;
          break;
        }
      }
    }
    const track = trackId != null ? trackByIdRef.current.get(trackId) : null;
    return {
      trackId,
      entryId: entry ? entry.entryId : null,
      durationMs: rawState?.durationMs ?? track?.durationMs ?? null,
    };
  }, []);

  const flushSessionSave = useCallback(async function flush() {
    const saveState = sessionSaveRef.current;
    if (saveState.timer != null) {
      clearTimeout(saveState.timer);
      saveState.timer = null;
    }
    if (
      saveState.inFlight ||
      !saveState.dirty ||
      !sessionLoadedRef.current ||
      !sessionStorageEnabledRef.current ||
      !mountedRef.current
    ) {
      return;
    }
    const desired = latestSessionRef.current;
    if (!desired || (desired.trackId == null && !desired.entryId)) {
      saveState.dirty = false;
      return;
    }
    saveState.inFlight = true;
    saveState.dirty = false;
    saveState.immediate = false;
    const revision = sessionRevisionRef.current + 1;
    sessionRevisionRef.current = revision;
    const payload = buildPlaybackSessionPayload(desired, revision);
    try {
      await invoke("save_playback_session", { session: payload });
      saveState.errorNotified = false;
    } catch {
      if (mountedRef.current && !saveState.errorNotified) {
        saveState.errorNotified = true;
        notifyRef.current?.("Could not save the playback session.", "error");
      }
    } finally {
      saveState.inFlight = false;
      if (
        mountedRef.current &&
        sessionLoadedRef.current &&
        sessionStorageEnabledRef.current &&
        saveState.dirty
      ) {
        if (saveState.immediate) {
          saveState.immediate = false;
          void flush();
        } else if (saveState.timer == null) {
          saveState.timer = setTimeout(() => {
            saveState.timer = null;
            void flush();
          }, SESSION_SAVE_DEBOUNCE_MS);
        }
      }
    }
  }, []);

  const queueSessionCheckpoint = useCallback(
    (checkpoint, options = {}) => {
      const normalized = normalizePlaybackSession(checkpoint);
      latestSessionRef.current = {
        trackId: normalized.trackId,
        entryId: normalized.entryId,
        positionMs: normalized.positionMs,
      };
      const saveState = sessionSaveRef.current;
      saveState.dirty = true;
      saveState.errorNotified = false;
      if (options.immediate) {
        saveState.immediate = true;
        if (saveState.timer != null) {
          clearTimeout(saveState.timer);
          saveState.timer = null;
        }
        if (!saveState.inFlight) void flushSessionSave();
      } else if (!saveState.inFlight) {
        if (saveState.timer != null) clearTimeout(saveState.timer);
        saveState.timer = setTimeout(() => {
          saveState.timer = null;
          void flushSessionSave();
        }, SESSION_SAVE_DEBOUNCE_MS);
      }
    },
    [flushSessionSave],
  );

  const saveSessionCheckpoint = useCallback(
    (checkpoint, options = {}) => {
      const normalized = normalizePlaybackSession(checkpoint);
      if (normalized.trackId == null) return;
      lastSavedCheckpointRef.current = {
        time: Date.now(),
        trackId: normalized.trackId,
        entryId: normalized.entryId,
        positionMs: normalized.positionMs,
      };
      queueSessionCheckpoint(normalized, options);
    },
    [queueSessionCheckpoint],
  );

  const flushVolumeSave = useCallback(() => {
    const current = clampVolume(playerRef.current.state.volume);
    if (
      !shouldPersistVolumeChange({
        hydrated: volumeHydratedRef.current,
        userChanged: volumeUserChangeRef.current,
        currentVolume: current,
        requestedVolume: volumeRequestedRef.current,
        lastSavedVolume: lastSavedVolumeRef.current,
      })
    ) {
      return;
    }
    if (current !== volumeRequestedRef.current) return;
    if (current === lastSavedVolumeRef.current) return;
    lastSavedVolumeRef.current = current;
    if (volumeSaveTimerRef.current != null) {
      clearTimeout(volumeSaveTimerRef.current);
      volumeSaveTimerRef.current = null;
    }
    void invoke("save_volume", { volume: current })
      .then(() => {
        volumeSaveFailureNotifiedRef.current = false;
      })
      .catch(() => {
        if (!volumeSaveFailureNotifiedRef.current && mountedRef.current) {
          volumeSaveFailureNotifiedRef.current = true;
          notifyRef.current?.("Could not save the volume setting.", "error");
        }
      });
  }, []);

  const flushPlaybackSessionOnExit = useCallback(() => {
    if (!sessionLoadedRef.current || !sessionStorageEnabledRef.current) return;
    const raw = playerRef.current.state;
    if (!raw.path) return;
    const identity = resolveCurrentSessionIdentity(raw);
    if (identity.trackId == null) return;
    const positionMs = clampSessionPosition(
      raw.positionMs ?? 0,
      identity.durationMs,
    );
    const saveState = sessionSaveRef.current;
    if (saveState.timer != null) {
      clearTimeout(saveState.timer);
      saveState.timer = null;
    }
    saveState.dirty = false;
    saveState.immediate = false;
    const revision = sessionRevisionRef.current + 1;
    sessionRevisionRef.current = revision;
    const payload = buildPlaybackSessionPayload(
      {
        trackId: identity.trackId,
        entryId: identity.entryId,
        positionMs,
      },
      revision,
    );
    void invoke("save_playback_session", { session: payload }).catch(() => {});
  }, [resolveCurrentSessionIdentity]);

  const recordPlaybackStarted = useCallback(
    ({ trackId = null, entryId = null, positionMs = 0 } = {}) => {
      clearRestoredSession();
      const raw = playerRef.current.state;
      const identity =
        trackId != null
          ? {
              trackId,
              entryId,
              durationMs: trackByIdRef.current.get(trackId)?.durationMs ?? null,
            }
          : resolveCurrentSessionIdentity(raw);
      if (identity.trackId == null) return;
      lastObservedStatusRef.current = raw.status;
      saveSessionCheckpoint(
        {
          trackId: identity.trackId,
          entryId: identity.entryId ?? entryId,
          positionMs: clampSessionPosition(positionMs, identity.durationMs),
        },
        { immediate: true },
      );
    },
    [
      clearRestoredSession,
      resolveCurrentSessionIdentity,
      saveSessionCheckpoint,
    ],
  );

  const bumpPlaybackSettled = useCallback(() => {
    if (mountedRef.current) {
      setPlaybackSettledSeq((value) => value + 1);
    }
  }, []);

  const clearDeviceError = useCallback(() => {
    if (!deviceErrorRef.current) return;
    deviceErrorRef.current = null;
    setDeviceError(null);
  }, []);

  const handleDeviceError = useCallback(
    (rawError, options = {}) => {
      if (!mountedRef.current) return false;
      const {
        retryEntryId = null,
        notifyUser = true,
        source = "event",
      } = options;
      const normalized = normalizeAudioError(rawError);
      const dedupeKey =
        source === "event"
          ? `event:${errorDedupKey(normalized)}`
          : `command:${normalized.seq ?? errorDedupKey(normalized)}`;
      if (
        !errorDeduperRef.current.shouldHandle(normalized, { dedupeKey })
      ) {
        return false;
      }

      // Device/engine failures stop automatic queue traversal. Queue contents
      // are left untouched so the user can retry the failed entry.
      requestSeqRef.current += 1;
      const current = queueRef.current;
      const retryId =
        retryEntryId &&
        current.entries.some((entry) => entry.entryId === retryEntryId)
          ? retryEntryId
          : selectRetryEntry(
              current.entries,
              current.currentEntryId,
              retryEntryId,
            );
      const notice = {
        error: normalized,
        retryEntryId: retryId ?? null,
      };
      deviceErrorRef.current = notice;
      setDeviceError(notice);
      if (notifyUser) {
        notifyRef.current?.(normalized.message, "error");
      }
      return true;
    },
    [],
  );

  const notifySkipOnce = useCallback((entryId, track, audioError) => {
    if (!mountedRef.current) return;
    const normalized = normalizeAudioError(audioError);
    const key = `${entryId}|${normalized.kind}|${normalized.message}`;
    if (notifiedSkipsRef.current.has(key)) return;
    notifiedSkipsRef.current.add(key);
    const title = track ? `"${trackTitle(track)}"` : "Track";
    notifyRef.current?.(
      `Skipped ${title} — ${normalized.message}`,
      "error",
    );
  }, []);

  const handleDirectPlayError = useCallback(
    (result, retryEntryId = null) => {
      if (!result || result.ok || result.stale) return;
      const audioError =
        result.audioError ??
        normalizeAudioError({ message: result.error || "playback failed" });
      if (isDeviceError(audioError)) {
        handleDeviceError(audioError, {
          retryEntryId,
          notifyUser: true,
          source: "command",
        });
        return;
      }
      if (isTrackError(audioError) && retryEntryId) {
        const current = queueRef.current;
        const entry = current.entries.find(
          (item) => item.entryId === retryEntryId,
        );
        const track = entry
          ? trackByIdRef.current.get(entry.trackId) ?? null
          : null;
        notifySkipOnce(retryEntryId, track, audioError);
        return;
      }
      notifyRef.current?.(
        `Could not restart playback: ${audioError.message}`,
        "error",
      );
    },
    [handleDeviceError, notifySkipOnce],
  );

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      requestSeqRef.current += 1;
      pendingEndedEventRef.current = null;
      clearPendingEntry();
      if (volumeSaveTimerRef.current != null) {
        clearTimeout(volumeSaveTimerRef.current);
        volumeSaveTimerRef.current = null;
      }
      if (sessionSaveRef.current.timer != null) {
        clearTimeout(sessionSaveRef.current.timer);
        sessionSaveRef.current.timer = null;
      }
      persistenceRef.current?.dispose();
      persistenceReadyRef.current = false;
    };
  }, [clearPendingEntry]);

  // Restore persisted queue state once on mount. No audio is started here.
  // If restoration fails, persistence stays disabled so the saved queue is
  // never overwritten by an empty/incomplete local state.
  useEffect(() => {
    let cancelled = false;
    async function restore() {
      try {
        const stored = await invoke("get_queue_state");
        if (cancelled) return;
        if (!stored || typeof stored !== "object") {
          throw new Error("invalid queue state payload");
        }
        const restored = parseStoredQueue(stored);
        if (!queueTouchedRef.current) {
          queueRef.current = restored;
          setQueue(restored);
        }
        persistenceRef.current.markRestored({
          revision: Number.isFinite(Number(stored.revision))
            ? Math.max(0, Number(stored.revision))
            : 0,
          snapshot: buildQueueSnapshot(restored),
        });
        persistenceReadyRef.current = true;
      } catch {
        if (!cancelled) {
          persistenceRef.current.disable();
          persistenceReadyRef.current = false;
          notifyRef.current?.("Could not restore the play queue.", "error");
        }
      } finally {
        if (!cancelled) {
          hydratedRef.current = true;
          setHydrated(true);
        }
      }
    }
    restore();
    return () => {
      cancelled = true;
    };
  }, []);

  // Persist queue state whenever the committed queue changes after successful
  // restoration. Debouncing/serialization/revisions live in queuePersistence.
  useEffect(() => {
    if (!hydrated || !persistenceReadyRef.current) return;
    persistenceRef.current?.markDirty(buildQueueSnapshot(queue));
  }, [queue, hydrated]);

  // Best-effort flush when the webview is hidden/closing.
  useEffect(() => {
    const flush = () => {
      void persistenceRef.current?.flush();
      flushVolumeSave();
      flushPlaybackSessionOnExit();
    };
    const handleVisibility = () => {
      if (document.visibilityState === "hidden") flush();
    };
    window.addEventListener("pagehide", flush);
    document.addEventListener("visibilitychange", handleVisibility);
    return () => {
      window.removeEventListener("pagehide", flush);
      document.removeEventListener("visibilitychange", handleVisibility);
    };
  }, [flushPlaybackSessionOnExit, flushVolumeSave]);

  // Drop queue entries whose library tracks no longer exist (for example after
  // removing a music folder or pruning deleted files on rescan).
  useEffect(() => {
    if (!libraryReady || !hydrated) return;
    const validTrackIds = new Set(
      (libraryTracks || []).map((track) => track.id),
    );
    const current = queueRef.current;
    const entries = current.entries.filter((entry) =>
      validTrackIds.has(entry.trackId),
    );
    if (entries.length === current.entries.length) return;
    const validEntryIds = new Set(entries.map((entry) => entry.entryId));
    const currentEntryId =
      current.currentEntryId && validEntryIds.has(current.currentEntryId)
        ? current.currentEntryId
        : null;
    if (current.currentEntryId && !currentEntryId) {
      detachedRef.current = null;
    }
    const playOrder = current.shuffle
      ? buildActiveEntries(entries, true, current.playOrder).map(
          (entry) => entry.entryId,
        )
      : [];
    commitQueue({ ...current, entries, currentEntryId, playOrder });
  }, [libraryReady, libraryTracks, hydrated, commitQueue]);

  // Restore persisted volume before normal playback starts. The default only
  // applies when no valid saved value exists; restoration never writes it back.
  useEffect(() => {
    let cancelled = false;
    const ready = (async () => {
      try {
        const raw = await invoke("get_saved_volume");
        if (cancelled || !mountedRef.current) return;
        const { volume, hasSaved } = normalizeSavedVolume(raw);
        lastSavedVolumeRef.current = hasSaved ? volume : DEFAULT_VOLUME;
        if (volumeUserChangeRef.current) return;
        await playerRef.current.setVolume(volume);
      } catch {
        if (!cancelled) lastSavedVolumeRef.current = DEFAULT_VOLUME;
      } finally {
        if (!cancelled) {
          volumeHydratedRef.current = true;
          setVolumeReady(true);
        }
      }
    })();
    volumeReadyRef.current = ready;
    return () => {
      cancelled = true;
    };
  }, []);

  // Persist user volume changes with debouncing. Engine defaults/resyncs during
  // startup are intentionally ignored so a saved volume is never overwritten.
  useEffect(() => {
    if (!volumeReady) return;
    if (
      !shouldPersistVolumeChange({
        hydrated: volumeHydratedRef.current,
        userChanged: volumeUserChangeRef.current,
        currentVolume: player.state.volume,
        requestedVolume: volumeRequestedRef.current,
        lastSavedVolume: lastSavedVolumeRef.current,
      })
    ) {
      return;
    }
    const volume = clampVolume(player.state.volume);
    if (volumeSaveTimerRef.current != null) {
      clearTimeout(volumeSaveTimerRef.current);
    }
    volumeSaveTimerRef.current = setTimeout(async () => {
      volumeSaveTimerRef.current = null;
      if (!mountedRef.current || !volumeHydratedRef.current) return;
      const latest = clampVolume(playerRef.current.state.volume);
      if (
        !shouldPersistVolumeChange({
          hydrated: volumeHydratedRef.current,
          userChanged: volumeUserChangeRef.current,
          currentVolume: latest,
          requestedVolume: volumeRequestedRef.current,
          lastSavedVolume: lastSavedVolumeRef.current,
        })
      ) {
        return;
      }
      const seq = volumeSaveSeqRef.current + 1;
      volumeSaveSeqRef.current = seq;
      try {
        await invoke("save_volume", { volume: latest });
        volumeSaveFailureNotifiedRef.current = false;
        if (mountedRef.current && seq === volumeSaveSeqRef.current) {
          lastSavedVolumeRef.current = latest;
        }
      } catch {
        // Keep the previous baseline; a later change can try again. Notify
        // once until a save succeeds so repeated failures do not spam toasts.
        if (!volumeSaveFailureNotifiedRef.current && mountedRef.current) {
          volumeSaveFailureNotifiedRef.current = true;
          notifyRef.current?.("Could not save the volume setting.", "error");
        }
      }
    }, VOLUME_SAVE_DEBOUNCE_MS);
    return () => {
      if (volumeSaveTimerRef.current != null) {
        clearTimeout(volumeSaveTimerRef.current);
        volumeSaveTimerRef.current = null;
      }
    };
  }, [player.state.volume, volumeReady]);

  // Load the saved playback session once. If loading fails, session writes are
  // disabled so a valid saved session is never overwritten.
  useEffect(() => {
    let cancelled = false;
    async function loadSession() {
      try {
        const raw = await invoke("get_playback_session");
        if (cancelled) return;
        const session = normalizePlaybackSession(raw);
        storedSessionRef.current = session;
        sessionRevisionRef.current = session.revision;
        sessionStorageEnabledRef.current = true;
      } catch {
        if (!cancelled) {
          storedSessionRef.current = null;
          sessionStorageEnabledRef.current = false;
        }
      } finally {
        if (!cancelled) {
          sessionLoadedRef.current = true;
          setSessionLoaded(true);
        }
      }
    }
    loadSession();
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!sessionLoaded || !sessionStorageEnabledRef.current) return;
    if (sessionSaveRef.current.dirty) void flushSessionSave();
  }, [sessionLoaded, flushSessionSave]);

  // Resolve the saved session into a paused, non-autoplaying UI state once the
  // queue and library are available. Missing tracks fall back to a valid queue
  // entry (or a new entry for a valid saved track when the queue is empty).
  useEffect(() => {
    if (
      !hydrated ||
      !libraryReady ||
      !sessionLoaded ||
      sessionRestoreAppliedRef.current
    ) {
      return;
    }
    sessionRestoreAppliedRef.current = true;
    const saved = storedSessionRef.current;
    if (
      !canRestorePlaybackSession({
        hydrated: true,
        libraryReady: true,
        sessionLoaded: true,
        alreadyApplied: false,
        queuePersistenceReady: persistenceReadyRef.current,
        hasSavedSession: Boolean(
          saved && (saved.trackId != null || saved.entryId != null),
        ),
        engineHasPath: Boolean(playerRef.current.state.path),
        playbackIntent: playbackIntentRef.current,
        pendingPlayRequests: pendingPlayRequestsRef.current,
      })
    ) {
      return;
    }

    let cancelled = false;
    async function restorePausedSession() {
      const availability = new Map();
      const isTrackAvailable = (trackId) => {
        if (!availability.has(trackId)) {
          availability.set(
            trackId,
            Promise.resolve(invoke("check_track_available", { trackId }))
              .then(Boolean)
              .catch(() => Boolean(trackByIdRef.current.get(trackId)?.path)),
          );
        }
        return availability.get(trackId);
      };
      let target = null;
      try {
        target = await resolveRestoredSession({
          entries: queueRef.current.entries,
          currentEntryId: queueRef.current.currentEntryId,
          session: saved,
          trackById: trackByIdRef.current,
          isTrackAvailable,
        });
      } catch {
        target = null;
      }
      if (cancelled || !mountedRef.current) return;
      if (
        playerRef.current.state.path ||
        playbackIntentRef.current ||
        pendingPlayRequestsRef.current > 0
      ) {
        return;
      }
      if (!target) return;

      let entryId = target.entryId;
      if (target.isNewEntry) {
        const newEntry = {
          entryId: createQueueEntryId(),
          trackId: target.trackId,
        };
        let added = false;
        commitQueue((latest) => {
          if (latest.entries.length > 0) return latest;
          added = true;
          return {
            ...latest,
            entries: [newEntry],
            currentEntryId: newEntry.entryId,
            playOrder: latest.shuffle ? [newEntry.entryId] : [],
          };
        });
        if (!added) return;
        entryId = newEntry.entryId;
      } else {
        if (
          !queueRef.current.entries.some(
            (entry) => entry.entryId === entryId,
          )
        ) {
          return;
        }
        if (queueRef.current.currentEntryId !== entryId) {
          commitQueue((latest) =>
            latest.currentEntryId === entryId
              ? latest
              : { ...latest, currentEntryId: entryId },
          );
        }
        detachedRef.current = null;
      }
      const track = trackByIdRef.current.get(target.trackId);
      if (!track?.path) return;
      const nextRestored = {
        entryId,
        trackId: target.trackId,
        positionMs: clampSessionPosition(target.positionMs, track.durationMs),
      };
      restoredSessionRef.current = nextRestored;
      setRestoredSession(nextRestored);
      lastSavedCheckpointRef.current = {
        time: Date.now(),
        trackId: nextRestored.trackId,
        entryId: nextRestored.entryId,
        positionMs: nextRestored.positionMs,
      };
      lastObservedStatusRef.current = "paused";
    }
    void restorePausedSession();
    return () => {
      cancelled = true;
    };
  }, [hydrated, libraryReady, sessionLoaded, commitQueue]);

  // A real engine track always wins over a restored paused placeholder.
  useEffect(() => {
    if (player.state.path && restoredSessionRef.current) {
      clearRestoredSession();
    }
  }, [player.state.path, clearRestoredSession]);

  useEffect(() => {
    const restored = restoredSessionRef.current;
    if (!restored) return;
    if (!queue.entries.some((entry) => entry.entryId === restored.entryId)) {
      clearRestoredSession();
    }
  }, [queue.entries, clearRestoredSession]);

  // Checkpoint playback position using transitions and a bounded interval, not
  // every tiny position event. Restored paused placeholders are not written
  // until playback actually starts successfully.
  useEffect(() => {
    if (!sessionLoaded || !sessionStorageEnabledRef.current) return;
    const raw = player.state;
    const now = Date.now();
    const previousStatus = lastObservedStatusRef.current;
    lastObservedStatusRef.current = raw.status;
    if (!raw.path && restoredSessionRef.current) return;
    const identity = resolveCurrentSessionIdentity(raw);
    if (identity.trackId == null) return;
    const positionMs = clampSessionPosition(
      raw.positionMs ?? 0,
      identity.durationMs,
    );
    const saved = lastSavedCheckpointRef.current;
    const trackChanged =
      saved.trackId !== identity.trackId ||
      saved.entryId !== identity.entryId;
    const saveNow = (options) =>
      saveSessionCheckpoint(
        {
          trackId: identity.trackId,
          entryId: identity.entryId,
          positionMs,
        },
        options,
      );
    if (raw.status === "playing" && trackChanged) {
      saveNow({ immediate: true });
      return;
    }
    if (
      previousStatus != null &&
      previousStatus !== raw.status &&
      (raw.status === "paused" || raw.status === "stopped")
    ) {
      saveNow({ immediate: true });
      return;
    }
    if (
      shouldSaveCheckpoint({
        now,
        lastSavedAt: saved.time,
        status: raw.status,
        previousStatus: raw.status,
        positionMs,
        lastSavedPositionMs: saved.positionMs,
        intervalMs: POSITION_CHECKPOINT_INTERVAL_MS,
      })
    ) {
      saveNow({ immediate: false });
    }
  }, [
    player.state.positionMs,
    player.state.status,
    player.state.path,
    player.state.playbackId,
    sessionLoaded,
    resolveCurrentSessionIdentity,
    saveSessionCheckpoint,
  ]);

  const attemptEntry = useCallback(
    async (entryId, token, options = {}) => {
      const currentQueue = queueRef.current;
      const entry = currentQueue.entries.find(
        (item) => item.entryId === entryId,
      );
      if (!entry) {
        return {
          ok: false,
          error: "queue entry is no longer available",
          missing: true,
          audioError: normalizeAudioError({
            kind: "file_not_found",
            message: "The track is no longer in the queue.",
            playbackId: playerRef.current.state.playbackId,
            stateRevision: playerRef.current.state.stateRevision,
          }),
        };
      }
      const track = trackByIdRef.current.get(entry.trackId);
      if (!track?.path) {
        return {
          ok: false,
          error: "track is no longer in the library",
          missing: true,
          audioError: normalizeAudioError({
            kind: "file_not_found",
            message: "The track is no longer in the library.",
            playbackId: playerRef.current.state.playbackId,
            stateRevision: playerRef.current.state.stateRevision,
          }),
        };
      }

      // User playback intent starts here: an in-flight startup session restore
      // must not overwrite this action.
      playbackIntentRef.current = true;
      // Optimistic UI selection only; committed currentEntryId changes after
      // playback successfully starts.
      setPendingEntry(entryId);

      const restoredBefore = restoredSessionRef.current;
      if (restoredBefore && restoredBefore.entryId !== entryId) {
        clearRestoredSession();
      }
      const resumePositionMs =
        options.resumeEntryId === entryId &&
        Number.isFinite(Number(options.resumePositionMs))
          ? clampSessionPosition(options.resumePositionMs, track.durationMs)
          : 0;

      await waitForVolumeReady();
      pendingPlayRequestsRef.current += 1;
      let result;
      try {
        result = await playerRef.current.playFile(track.path, {
          positionMs: resumePositionMs,
        });
      } finally {
        pendingPlayRequestsRef.current = Math.max(
          0,
          pendingPlayRequestsRef.current - 1,
        );
      }
      if (
        !shouldApplyPlayResult({
          mounted: mountedRef.current,
          token,
          currentToken: requestSeqRef.current,
        })
      ) {
        return {
          ok: false,
          error: "Playback request was superseded.",
          stale: true,
        };
      }
      if (result?.ok) {
        if (pendingEntryIdRef.current === entryId) {
          clearPendingEntry();
        }
        const stillQueued = queueRef.current.entries.some(
          (item) => item.entryId === entryId,
        );
        if (stillQueued) {
          detachedRef.current = null;
        }
        clearDeviceError();
        errorDeduperRef.current.reset();
        // Commit currentEntryId only after playback has actually started.
        commitQueue((latest) => applySuccessfulPlay(latest, entryId));
        clearRestoredSession();
        const startedPositionMs = clampSessionPosition(
          result?.state?.positionMs ?? resumePositionMs,
          track.durationMs,
        );
        lastObservedStatusRef.current = playerRef.current.state.status;
        saveSessionCheckpoint(
          {
            trackId: entry.trackId,
            entryId: stillQueued ? entryId : null,
            positionMs: startedPositionMs,
          },
          { immediate: true },
        );
        return {
          ok: true,
          entry,
          track,
          resumedPositionMs: startedPositionMs,
        };
      }
      const audioError =
        result?.audioError ??
        normalizeAudioError({
          kind: result?.missing ? "file_not_found" : "engine_error",
          message: result?.error || "playback failed",
          playbackId: playerRef.current.state.playbackId,
          stateRevision: playerRef.current.state.stateRevision,
        });
      return {
        ok: false,
        error: audioError.message || result?.error || "playback failed",
        audioError,
        entry,
        track,
      };
    },
    [
      clearDeviceError,
      clearPendingEntry,
      clearRestoredSession,
      commitQueue,
      saveSessionCheckpoint,
      setPendingEntry,
      waitForVolumeReady,
    ],
  );

  const tryPlayCandidates = useCallback(
    async (candidates, token, options = {}) => {
      playbackIntentRef.current = true;
      clearDeviceError();
      playerRef.current.clearError?.();
      const failedEntryIds = Array.isArray(options.failedEntryIds)
        ? options.failedEntryIds
        : [];
      const result = await runCandidateTraversal({
        candidates,
        failedEntryIds,
        isCurrent: () =>
          mountedRef.current && token === requestSeqRef.current,
        attempt: (entryId) => attemptEntry(entryId, token, options),
        onTrackFailure: (failure, entryId) => {
          const audioError = normalizeAudioError(failure.audioError);
          notifySkipOnce(entryId, failure.track ?? null, audioError);
        },
      });
      bumpPlaybackSettled();
      if (!mountedRef.current || result?.stale) {
        return result?.stale ? result : { ok: false, stale: true };
      }
      if (!result?.ok && token === requestSeqRef.current) {
        clearPendingEntry();
      }
      if (result?.deviceError) {
        const handled = handleDeviceError(result.audioError, {
          retryEntryId: result.entryId,
          notifyUser: true,
          source: "command",
        });
        return {
          ...result,
          preventRestore: true,
          handledDeviceError: handled,
        };
      }
      return result;
    },
    [
      attemptEntry,
      bumpPlaybackSettled,
      clearDeviceError,
      clearPendingEntry,
      handleDeviceError,
      notifySkipOnce,
    ],
  );

  const handleTrackErrorAndAdvance = useCallback(
    (rawError) => {
      if (!mountedRef.current) return false;
      const error = normalizeAudioError(rawError);
      const current = queueRef.current;
      const currentEntryId = current.currentEntryId;
      const currentEntry = currentEntryId
        ? current.entries.find((entry) => entry.entryId === currentEntryId)
        : null;
      if (!currentEntry) {
        return false;
      }
      const track = trackByIdRef.current.get(currentEntry.trackId) ?? null;
      const candidates = buildErrorCandidates({
        entries: current.entries,
        shuffle: current.shuffle,
        playOrder: current.playOrder,
        currentEntryId,
        repeatMode: current.repeatMode,
        direction: 1,
        excludeEntryIds: [currentEntryId],
      });
      if (candidates.length === 0) {
        notifySkipOnce(currentEntryId, track, error);
        return false;
      }

      const token = ++requestSeqRef.current;
      playerRef.current.clearError?.();
      void tryPlayCandidates(candidates, token, {
        failedEntryIds: [currentEntryId],
      });
      notifySkipOnce(currentEntryId, track, error);
      return true;
    },
    [notifySkipOnce, tryPlayCandidates],
  );

  const restoreCurrentEntry = useCallback(
    (token, previousCurrentId) => {
      if (token !== requestSeqRef.current) return;
      commitQueue((latest) => {
        if (
          previousCurrentId &&
          latest.entries.some((entry) => entry.entryId === previousCurrentId)
        ) {
          return latest.currentEntryId === previousCurrentId
            ? latest
            : { ...latest, currentEntryId: previousCurrentId };
        }
        return latest.currentEntryId == null
          ? latest
          : { ...latest, currentEntryId: null };
      });
    },
    [commitQueue],
  );

  const playQueueEntry = useCallback(
    (entryId) => {
      const current = queueRef.current;
      const previousCurrentId = current.currentEntryId;
      const sequence = buildActiveEntries(
        current.entries,
        current.shuffle,
        current.playOrder,
      );
      const sequenceIds = sequence.map((entry) => entry.entryId);
      if (!sequenceIds.includes(entryId)) return false;
      const wrap = current.repeatMode === "all";
      const candidates = uniqueIds([
        entryId,
        ...buildCandidates(sequenceIds, entryId, 1, wrap),
      ]);
      const token = ++requestSeqRef.current;
      void tryPlayCandidates(candidates, token).then((result) => {
        if (!result?.ok && !result?.stale && !result?.preventRestore) {
          restoreCurrentEntry(token, previousCurrentId);
        }
      });
      return true;
    },
    [restoreCurrentEntry, tryPlayCandidates],
  );

  /**
   * Retry the failed entry/device after a device or engine error while
   * preserving all queue entries and order.
   */
  const retryPlayback = useCallback(() => {
    const failure = deviceErrorRef.current;
    const current = queueRef.current;
    const retryEntryId = selectRetryEntry(
      current.entries,
      current.currentEntryId,
      failure?.retryEntryId ?? null,
    );
    clearDeviceError();
    errorDeduperRef.current.reset();
    playerRef.current.clearError?.();

    if (retryEntryId) {
      return playQueueEntry(retryEntryId);
    }

    const path =
      playerRef.current.state.path || lastKnownPathRef.current || null;
    if (!path) return false;
    const token = ++requestSeqRef.current;
    playbackIntentRef.current = true;
    void (async () => {
      await waitForVolumeReady();
      pendingPlayRequestsRef.current += 1;
      let result;
      try {
        result = await playerRef.current.playFile(path);
      } finally {
        pendingPlayRequestsRef.current = Math.max(
          0,
          pendingPlayRequestsRef.current - 1,
        );
      }
      bumpPlaybackSettled();
      if (!mountedRef.current || token !== requestSeqRef.current) return;
      if (result?.ok) {
        recordPlaybackStarted({ positionMs: 0 });
        return;
      }
      if (!result?.stale) {
        if (result?.audioError && isDeviceError(result.audioError)) {
          handleDeviceError(result.audioError, {
            retryEntryId: null,
            notifyUser: true,
            source: "command",
          });
        } else {
          notifyRef.current?.(
            `Could not restart playback: ${result?.error || "playback failed"}`,
            "error",
          );
        }
      }
    })();
    return true;
  }, [
    bumpPlaybackSettled,
    clearDeviceError,
    handleDeviceError,
    playQueueEntry,
    recordPlaybackStarted,
    waitForVolumeReady,
  ]);

  /**
   * Start a new playback context from an ordered list of tracks (All Songs,
   * album, artist or playlist view). The list becomes the queue in display
   * order with the selected track as the current entry.
   */
  const playContext = useCallback(
    (tracks, startTrackId = null) => {
      const validTracks = (Array.isArray(tracks) ? tracks : []).filter(
        (track) => track && track.id != null,
      );
      if (validTracks.length === 0) return false;
      const entries = validTracks.map((track) => ({
        entryId: createQueueEntryId(),
        trackId: track.id,
      }));
      let startIndex = 0;
      if (startTrackId != null) {
        const found = validTracks.findIndex(
          (track) => track.id === startTrackId,
        );
        if (found >= 0) startIndex = found;
      }
      const startEntry = entries[startIndex];
      const current = queueRef.current;
      const previousCurrentId = current.currentEntryId;
      const shuffle = current.shuffle;
      const repeatMode = current.repeatMode;
      const playOrder = shuffle
        ? shuffleEntries(entries, startEntry.entryId)
        : [];
      const nextQueue = {
        entries,
        // currentEntryId is committed only after playback starts successfully.
        currentEntryId: null,
        shuffle,
        repeatMode,
        playOrder,
      };
      commitQueue(nextQueue);
      detachedRef.current = null;
      const sequenceIds = buildActiveEntries(
        nextQueue.entries,
        nextQueue.shuffle,
        nextQueue.playOrder,
      ).map((entry) => entry.entryId);
      const candidates = uniqueIds([
        startEntry.entryId,
        ...buildCandidates(
          sequenceIds,
          startEntry.entryId,
          1,
          repeatMode === "all",
        ),
      ]);
      const token = ++requestSeqRef.current;
      void tryPlayCandidates(candidates, token).then((result) => {
        if (!result?.ok && !result?.stale && !result?.preventRestore) {
          restoreCurrentEntry(token, previousCurrentId);
        }
      });
      return true;
    },
    [commitQueue, restoreCurrentEntry, tryPlayCandidates],
  );

  /**
   * Play a track immediately without discarding the existing queue. If the
   * track is already queued, jump to that entry. Otherwise insert a new entry
   * right after the current entry (or at the front when nothing is current)
   * and keep the remaining queue order intact.
   */
  const playNow = useCallback(
    (track) => {
      if (!track || track.id == null) return false;
      const current = queueRef.current;
      const currentEntry = current.entries.find(
        (entry) => entry.entryId === current.currentEntryId,
      );
      const existingEntry =
        (currentEntry && currentEntry.trackId === track.id
          ? currentEntry
          : null) ||
        current.entries.find((entry) => entry.trackId === track.id);
      if (existingEntry) {
        return playQueueEntry(existingEntry.entryId);
      }
      const previousCurrentId = current.currentEntryId;
      const newEntry = {
        entryId: createQueueEntryId(),
        trackId: track.id,
      };
      const entries = insertEntryAfter(
        current.entries,
        newEntry,
        current.currentEntryId,
      );
      let playOrder = [];
      if (current.shuffle) {
        const activeIds = buildActiveEntries(
          current.entries,
          true,
          current.playOrder,
        ).map((entry) => entry.entryId);
        const afterId =
          current.currentEntryId && activeIds.includes(current.currentEntryId)
            ? current.currentEntryId
            : null;
        playOrder = insertIdAfter(activeIds, newEntry.entryId, afterId);
      }
      commitQueue({ ...current, entries, playOrder });
      detachedRef.current = null;
      const sequenceIds = buildActiveEntries(
        entries,
        current.shuffle,
        playOrder,
      ).map((entry) => entry.entryId);
      const candidates = uniqueIds([
        newEntry.entryId,
        ...buildCandidates(
          sequenceIds,
          newEntry.entryId,
          1,
          current.repeatMode === "all",
        ),
      ]);
      const token = ++requestSeqRef.current;
      void tryPlayCandidates(candidates, token).then((result) => {
        if (!result?.ok && !result?.stale && !result?.preventRestore) {
          restoreCurrentEntry(token, previousCurrentId);
        }
      });
      return true;
    },
    [commitQueue, playQueueEntry, restoreCurrentEntry, tryPlayCandidates],
  );

  const addTracksToQueue = useCallback(
    (tracks) => {
      const list = (Array.isArray(tracks) ? tracks : []).filter(
        (track) => track && track.id != null,
      );
      if (list.length === 0) return;
      const current = queueRef.current;
      const newEntries = list.map((track) => ({
        entryId: createQueueEntryId(),
        trackId: track.id,
      }));
      const entries = [...current.entries, ...newEntries];
      let playOrder = [];
      if (current.shuffle) {
        const activeIds = buildActiveEntries(
          current.entries,
          true,
          current.playOrder,
        ).map((entry) => entry.entryId);
        playOrder = [...activeIds, ...newEntries.map((entry) => entry.entryId)];
      }
      commitQueue({ ...current, entries, playOrder });
      if (list.length === 1) {
        notifyRef.current?.(
          `Added "${trackTitle(list[0])}" to queue.`,
          "info",
        );
      } else {
        notifyRef.current?.(`Added ${list.length} tracks to queue.`, "info");
      }
    },
    [commitQueue],
  );

  const addToQueue = useCallback(
    (track) => {
      if (!track) return;
      addTracksToQueue([track]);
    },
    [addTracksToQueue],
  );

  /**
   * Insert a track immediately after the current entry. If nothing is loaded
   * and no entry is current, the track becomes the current item and playback
   * starts immediately.
   */
  const playNext = useCallback(
    (track) => {
      if (!track || track.id == null) return false;
      const current = queueRef.current;
      const newEntry = {
        entryId: createQueueEntryId(),
        trackId: track.id,
      };
      const entries = insertEntryAfter(
        current.entries,
        newEntry,
        current.currentEntryId,
      );
      let playOrder = [];
      if (current.shuffle) {
        const activeIds = buildActiveEntries(
          current.entries,
          true,
          current.playOrder,
        ).map((entry) => entry.entryId);
        const afterId =
          current.currentEntryId && activeIds.includes(current.currentEntryId)
            ? current.currentEntryId
            : null;
        playOrder = insertIdAfter(activeIds, newEntry.entryId, afterId);
      }
      commitQueue({ ...current, entries, playOrder });
      const hasCurrentEntry = current.entries.some(
        (entry) => entry.entryId === current.currentEntryId,
      );
      const nothingLoaded = !playerRef.current.state.path;
      if (!hasCurrentEntry && nothingLoaded) {
        const previousCurrentId = current.currentEntryId;
        const nextQueue = queueRef.current;
        const sequenceIds = buildActiveEntries(
          nextQueue.entries,
          nextQueue.shuffle,
          nextQueue.playOrder,
        ).map((entry) => entry.entryId);
        const candidates = uniqueIds([
          newEntry.entryId,
          ...buildCandidates(
            sequenceIds,
            newEntry.entryId,
            1,
            current.repeatMode === "all",
          ),
        ]);
        const token = ++requestSeqRef.current;
        notifyRef.current?.(`Playing "${trackTitle(track)}".`, "info");
        void tryPlayCandidates(candidates, token).then((result) => {
          if (!result?.ok && !result?.stale && !result?.preventRestore) {
            restoreCurrentEntry(token, previousCurrentId);
          }
        });
      } else {
        notifyRef.current?.(
          `Playing next: "${trackTitle(track)}".`,
          "info",
        );
      }
      return true;
    },
    [commitQueue, restoreCurrentEntry, tryPlayCandidates],
  );

  const removeFromQueue = useCallback(
    (entryId) => {
      const current = queueRef.current;
      if (!current.entries.some((entry) => entry.entryId === entryId)) {
        return false;
      }
      const sequence = buildActiveEntries(
        current.entries,
        current.shuffle,
        current.playOrder,
      );
      const sequenceIds = sequence.map((entry) => entry.entryId);
      const index = sequenceIds.indexOf(entryId);
      const isPending = pendingEntryIdRef.current === entryId;
      if (isPending) clearPendingEntry();
      if (restoredSessionRef.current?.entryId === entryId) {
        clearRestoredSession();
      }
      if (current.currentEntryId === entryId || isPending) {
        // Playback continues until the track ends; remember its neighbours so
        // Next / Previous / auto-advance still behave sensibly afterward.
        detachedRef.current = {
          nextEntryId:
            index >= 0 && index < sequenceIds.length - 1
              ? sequenceIds[index + 1]
              : null,
          prevEntryId: index > 0 ? sequenceIds[index - 1] : null,
        };
      }
      const entries = removeEntry(current.entries, entryId);
      const playOrder = current.shuffle
        ? sequenceIds.filter((id) => id !== entryId)
        : [];
      let currentEntryId = current.currentEntryId;
      if (
        currentEntryId === entryId ||
        isPending ||
        (currentEntryId &&
          !entries.some((entry) => entry.entryId === currentEntryId))
      ) {
        currentEntryId = null;
      }
      commitQueue({ ...current, entries, playOrder, currentEntryId });
      return true;
    },
    [clearPendingEntry, clearRestoredSession, commitQueue],
  );

  const clearQueue = useCallback(() => {
    detachedRef.current = null;
    clearPendingEntry();
    clearRestoredSession();
    commitQueue((current) => {
      if (
        current.entries.length === 0 &&
        current.currentEntryId == null &&
        current.playOrder.length === 0
      ) {
        return current;
      }
      return {
        ...current,
        entries: [],
        currentEntryId: null,
        playOrder: [],
      };
    });
  }, [clearPendingEntry, clearRestoredSession, commitQueue]);

  const reorderQueue = useCallback(
    (fromEntryId, targetEntryId, placeAfter = false) => {
      commitQueue((current) => {
        if (current.shuffle) {
          const activeIds = buildActiveEntries(
            current.entries,
            true,
            current.playOrder,
          ).map((entry) => entry.entryId);
          const nextOrder = moveIdRelative(
            activeIds,
            fromEntryId,
            targetEntryId,
            placeAfter,
          );
          if (nextOrder === activeIds) return current;
          return { ...current, playOrder: nextOrder };
        }
        const nextEntries = moveEntryRelative(
          current.entries,
          fromEntryId,
          targetEntryId,
          placeAfter,
        );
        if (nextEntries === current.entries) return current;
        return { ...current, entries: nextEntries };
      });
    },
    [commitQueue],
  );

  const moveQueueEntry = useCallback(
    (entryId, offset) => {
      if (!offset) return false;
      let changed = false;
      commitQueue((current) => {
        if (current.shuffle) {
          const activeIds = buildActiveEntries(
            current.entries,
            true,
            current.playOrder,
          ).map((entry) => entry.entryId);
          const nextOrder = moveIdByOffset(activeIds, entryId, offset);
          if (nextOrder === activeIds) return current;
          changed = true;
          return { ...current, playOrder: nextOrder };
        }
        const nextEntries = moveEntryByOffset(
          current.entries,
          entryId,
          offset,
        );
        if (nextEntries === current.entries) return current;
        changed = true;
        return { ...current, entries: nextEntries };
      });
      return changed;
    },
    [commitQueue],
  );

  const toggleShuffle = useCallback(() => {
    commitQueue((current) => {
      if (current.shuffle) {
        return { ...current, shuffle: false, playOrder: [] };
      }
      return {
        ...current,
        shuffle: true,
        playOrder: shuffleEntries(current.entries, current.currentEntryId),
      };
    });
  }, [commitQueue]);

  const cycleRepeat = useCallback(() => {
    commitQueue((current) => ({
      ...current,
      repeatMode: nextRepeatMode(current.repeatMode),
    }));
  }, [commitQueue]);

  const next = useCallback(() => {
    const current = queueRef.current;
    const previousCurrentId = current.currentEntryId;
    const effectiveCurrentId = selectEffectiveCurrentEntryId(
      pendingEntryIdRef.current,
      current.currentEntryId,
      current.entries,
    );
    const candidates = getNextCandidates({
      queue: current,
      effectiveCurrentId,
      detached: detachedRef.current,
    });
    if (candidates.length === 0) return false;
    const token = ++requestSeqRef.current;
    void tryPlayCandidates(candidates, token).then((result) => {
      if (!result?.ok && !result?.stale && !result?.preventRestore) {
        restoreCurrentEntry(token, previousCurrentId);
      }
    });
    return true;
  }, [restoreCurrentEntry, tryPlayCandidates]);

  const previous = useCallback(async () => {
    const state = playerRef.current.state;
    const restored = restoredSessionRef.current;
    if (
      !state.path &&
      restored &&
      restored.positionMs > RESTART_THRESHOLD_MS
    ) {
      const currentQueue = queueRef.current;
      const currentEntry = currentQueue.entries.find(
        (entry) => entry.entryId === currentQueue.currentEntryId,
      );
      if (currentEntry) {
        const previousCurrentId = currentQueue.currentEntryId;
        const token = ++requestSeqRef.current;
        const result = await tryPlayCandidates(
          [currentEntry.entryId],
          token,
        );
        if (!result?.ok && !result?.stale && !result?.preventRestore) {
          restoreCurrentEntry(token, previousCurrentId);
        }
        return Boolean(result?.ok);
      }
    }
    const positionMs = state.positionMs ?? 0;
    if (state.path && positionMs > RESTART_THRESHOLD_MS) {
      if (state.status !== "stopped") {
        requestSeqRef.current += 1;
        await playerRef.current.seek(0);
        const identity = resolveCurrentSessionIdentity(playerRef.current.state);
        if (mountedRef.current && identity.trackId != null) {
          lastObservedStatusRef.current = playerRef.current.state.status;
          saveSessionCheckpoint(
            {
              trackId: identity.trackId,
              entryId: identity.entryId,
              positionMs: 0,
            },
            { immediate: true },
          );
        }
        return true;
      }
      // Stopped at the end of the current track: restart it from the start.
      const currentQueue = queueRef.current;
      const currentEntry = currentQueue.entries.find(
        (entry) => entry.entryId === currentQueue.currentEntryId,
      );
      if (currentEntry) {
        const previousCurrentId = currentQueue.currentEntryId;
        const token = ++requestSeqRef.current;
        const result = await tryPlayCandidates(
          [currentEntry.entryId],
          token,
        );
        if (!result?.ok && !result?.stale && !result?.preventRestore) {
          restoreCurrentEntry(token, previousCurrentId);
        }
        return Boolean(result?.ok);
      }
      const token = ++requestSeqRef.current;
      playbackIntentRef.current = true;
      await waitForVolumeReady();
      pendingPlayRequestsRef.current += 1;
      let result;
      try {
        result = await playerRef.current.playFile(state.path);
      } finally {
        pendingPlayRequestsRef.current = Math.max(
          0,
          pendingPlayRequestsRef.current - 1,
        );
      }
      bumpPlaybackSettled();
      if (!mountedRef.current || token !== requestSeqRef.current) return false;
      if (!result?.ok) {
        handleDirectPlayError(result, null);
        return false;
      }
      recordPlaybackStarted({ positionMs: 0 });
      return true;
    }

    const current = queueRef.current;
    const sequence = buildActiveEntries(
      current.entries,
      current.shuffle,
      current.playOrder,
    );
    const sequenceIds = sequence.map((entry) => entry.entryId);
    const wrap = current.repeatMode === "all";
    let candidates = [];
    if (
      current.currentEntryId &&
      sequenceIds.includes(current.currentEntryId)
    ) {
      const previousIds = buildCandidates(
        sequenceIds,
        current.currentEntryId,
        -1,
        wrap,
      );
      if (previousIds.length > 0) {
        const previousId = previousIds[0];
        candidates = uniqueIds([
          previousId,
          ...buildCandidates(sequenceIds, previousId, -1, wrap),
        ]);
      } else {
        // At the start of the sequence with no previous entry: restart current.
        candidates = [current.currentEntryId];
      }
    } else {
      const detachedPrevious = detachedRef.current?.prevEntryId;
      if (detachedPrevious && sequenceIds.includes(detachedPrevious)) {
        candidates = uniqueIds([
          detachedPrevious,
          ...buildCandidates(sequenceIds, detachedPrevious, -1, wrap),
        ]);
      } else if (state.path) {
        // Current playback was detached from the queue: restart it.
        const token = ++requestSeqRef.current;
        playbackIntentRef.current = true;
        await waitForVolumeReady();
        pendingPlayRequestsRef.current += 1;
        let result;
        try {
          result = await playerRef.current.playFile(state.path);
        } finally {
          pendingPlayRequestsRef.current = Math.max(
            0,
            pendingPlayRequestsRef.current - 1,
          );
        }
        bumpPlaybackSettled();
        if (!mountedRef.current || token !== requestSeqRef.current) {
          return false;
        }
        if (!result?.ok) {
          handleDirectPlayError(result, null);
          return false;
        }
        recordPlaybackStarted({ positionMs: 0 });
        return true;
      } else {
        return false;
      }
    }
    if (candidates.length === 0) return false;
    const previousCurrentId = current.currentEntryId;
    const token = ++requestSeqRef.current;
    const result = await tryPlayCandidates(candidates, token);
    if (!result?.ok && !result?.stale && !result?.preventRestore) {
      restoreCurrentEntry(token, previousCurrentId);
    }
    return Boolean(result?.ok);
  }, [
    bumpPlaybackSettled,
    handleDirectPlayError,
    recordPlaybackStarted,
    resolveCurrentSessionIdentity,
    restoreCurrentEntry,
    saveSessionCheckpoint,
    tryPlayCandidates,
    waitForVolumeReady,
  ]);

  const advanceFromEnd = useCallback(
    (current) => {
      const effectiveCurrentId = selectEffectiveCurrentEntryId(
        null,
        current.currentEntryId,
        current.entries,
      );
      const candidates = getNextCandidates({
        queue: current,
        effectiveCurrentId,
        detached: detachedRef.current,
      });
      if (candidates.length === 0) return;
      const previousCurrentId = current.currentEntryId;
      const token = ++requestSeqRef.current;
      void tryPlayCandidates(candidates, token).then((result) => {
        if (!result?.ok && !result?.stale && !result?.preventRestore) {
          restoreCurrentEntry(token, previousCurrentId);
        }
      });
    },
    [restoreCurrentEntry, tryPlayCandidates],
  );

  const togglePlayback = useCallback(() => {
    const state = playerRef.current.state;
    if (!state.path && queueRef.current.entries.length > 0) {
      const current = queueRef.current;
      const sequence = buildActiveEntries(
        current.entries,
        current.shuffle,
        current.playOrder,
      );
      const sequenceIds = sequence.map((entry) => entry.entryId);
      const restored = restoredSessionRef.current;
      const startId =
        restored && sequenceIds.includes(restored.entryId)
          ? restored.entryId
          : current.currentEntryId &&
              sequenceIds.includes(current.currentEntryId)
            ? current.currentEntryId
            : sequenceIds[0];
      if (!startId) return false;
      const previousCurrentId = current.currentEntryId;
      const candidates = uniqueIds([
        startId,
        ...buildCandidates(
          sequenceIds,
          startId,
          1,
          current.repeatMode === "all",
        ),
      ]);
      const restoredTrack = restored
        ? trackByIdRef.current.get(restored.trackId) ?? null
        : null;
      const resumePositionMs = getRestoredResumePosition({
        restored,
        entryId: startId,
        durationMs: restoredTrack?.durationMs ?? null,
      });
      const token = ++requestSeqRef.current;
      void tryPlayCandidates(candidates, token, {
        resumeEntryId: startId,
        resumePositionMs,
      }).then((result) => {
        if (!result?.ok && !result?.stale && !result?.preventRestore) {
          restoreCurrentEntry(token, previousCurrentId);
        }
      });
      return true;
    }
    return playerRef.current.togglePlay();
  }, [restoreCurrentEntry, tryPlayCandidates]);

  const handleTrackEnded = useCallback(() => {
    const current = queueRef.current;
    if (current.repeatMode === "one") {
      const sequence = buildActiveEntries(
        current.entries,
        current.shuffle,
        current.playOrder,
      );
      const sequenceIds = sequence.map((entry) => entry.entryId);
      if (
        current.currentEntryId &&
        sequenceIds.includes(current.currentEntryId)
      ) {
        const token = ++requestSeqRef.current;
        void tryPlayCandidates([current.currentEntryId], token).then(
          (result) => {
            if (
              result?.ok ||
              result?.stale ||
              result?.deviceError ||
              result?.preventRestore
            ) {
              return;
            }
            if (token !== requestSeqRef.current) return;
            // A missing file should not trap Repeat One in a retry loop.
            advanceFromEnd(queueRef.current);
          },
        );
        return;
      }
    }
    advanceFromEnd(current);
  }, [advanceFromEnd, tryPlayCandidates]);

  const audioError = player.audioError;
  const handlePlayerAudioError = useCallback(
    (error) => {
      if (!error || error.context === "play") return;
      const state = playerRef.current.state;
      if (
        isStalePlaybackError(error, {
          currentPlaybackId: state.playbackId,
          currentStateRevision: state.stateRevision,
          lastActivePlaybackId: lastActivePlaybackIdRef.current,
        })
      ) {
        return;
      }
      if (isDeviceError(error)) {
        handleDeviceError(error, {
          retryEntryId: queueRef.current.currentEntryId,
          notifyUser: true,
          source: error.source === "event" ? "event" : "command",
        });
        return;
      }
      if (isTrackError(error)) {
        if (pendingPlayRequestsRef.current > 0) return;
        handleTrackErrorAndAdvance(error);
      }
    },
    [handleDeviceError, handleTrackErrorAndAdvance],
  );

  useEffect(() => {
    if (!audioError) return;
    if (audioError.context === "play") return;
    const seq = audioError.seq ?? 0;
    if (seq && seq <= lastHandledErrorSeqRef.current) return;
    if (seq) lastHandledErrorSeqRef.current = seq;
    handlePlayerAudioError(audioError);
  }, [audioError, handlePlayerAudioError]);

  const endedEvent = player.endedEvent;
  const playbackId = player.state.playbackId;
  useEffect(() => {
    if (!endedEvent || endedEvent.seq === lastEndedSeqRef.current) return;
    lastEndedSeqRef.current = endedEvent.seq;
    if (!hydratedRef.current) return;
    if (
      endedEvent.playbackId != null &&
      playbackId != null &&
      endedEvent.playbackId !== playbackId
    ) {
      return; // stale completion event from a superseded playback session
    }
    if (lastHandledEndedPlaybackIdRef.current === endedEvent.playbackId) {
      return; // duplicate completion event
    }
    if (pendingPlayRequestsRef.current > 0) {
      // Defer natural-end handling until the in-flight transition settles. If
      // the transition succeeds, the new playbackId discards this event; if it
      // fails while still on the ended session, the deferred effect handles it.
      pendingEndedEventRef.current = endedEvent;
      return;
    }
    lastHandledEndedPlaybackIdRef.current = endedEvent.playbackId;
    handleTrackEnded();
  }, [endedEvent, playbackId, handleTrackEnded]);

  useEffect(() => {
    const deferred = pendingEndedEventRef.current;
    if (!deferred || pendingPlayRequestsRef.current > 0) return;
    pendingEndedEventRef.current = null;
    const state = playerRef.current.state;
    if (state.playbackId !== deferred.playbackId) return;
    if (state.status !== "stopped") return;
    if (lastHandledEndedPlaybackIdRef.current === deferred.playbackId) return;
    lastHandledEndedPlaybackIdRef.current = deferred.playbackId;
    handleTrackEnded();
  }, [playbackSettledSeq, handleTrackEnded]);

  const effectiveCurrentEntryId = selectEffectiveCurrentEntryId(
    pendingEntryId,
    restoredSession?.entryId ?? queue.currentEntryId,
    queue.entries,
  );
  const restoredTrack = restoredSession
    ? trackById.get(restoredSession.trackId) ?? null
    : null;
  const displayState = useMemo(() => {
    if (player.state.path || !restoredSession || !restoredTrack) {
      return player.state;
    }
    const durationMs = restoredTrack.durationMs ?? null;
    return {
      ...player.state,
      status: "paused",
      path: restoredTrack.path,
      durationMs,
      positionMs: clampSessionPosition(restoredSession.positionMs, durationMs),
      sampleRate: restoredTrack.sampleRate ?? null,
      bitsPerSample: restoredTrack.bitDepth ?? null,
      channels: restoredTrack.channels ?? null,
    };
  }, [player.state, restoredSession, restoredTrack]);
  const activeQueueEntries = useMemo(
    () =>
      buildActiveEntries(queue.entries, queue.shuffle, queue.playOrder),
    [queue.entries, queue.shuffle, queue.playOrder],
  );
  const nextCandidates = useMemo(
    () =>
      getNextCandidates({
        queue,
        effectiveCurrentId: effectiveCurrentEntryId,
        detached: detachedRef.current,
      }),
    [queue, effectiveCurrentEntryId],
  );
  const currentIndex = useMemo(
    () =>
      activeQueueEntries.findIndex(
        (entry) => entry.entryId === effectiveCurrentEntryId,
      ),
    [activeQueueEntries, effectiveCurrentEntryId],
  );
  const upcomingCount = useMemo(
    () => getUpcomingCount(activeQueueEntries, effectiveCurrentEntryId),
    [activeQueueEntries, effectiveCurrentEntryId],
  );
  const canNext = nextCandidates.length > 0;
  const canPrevious = canGoPrevious({
    effectiveCurrentId: effectiveCurrentEntryId,
    committedCurrentId: queue.currentEntryId,
    statePath: player.state.path,
  });
  const currentAudioError = deviceError?.error ?? player.audioError ?? null;
  const currentErrorMessage = currentAudioError?.message ?? player.error ?? null;

  const setVolume = useCallback((rawVolume) => {
    const volume = clampVolume(rawVolume);
    volumeUserChangeRef.current = true;
    volumeRequestedRef.current = volume;
    return playerRef.current.setVolume(volume);
  }, []);

  const seek = useCallback(
    async (positionMs) => {
      const target = Math.max(0, Math.round(Number(positionMs) || 0));
      const raw = playerRef.current.state;
      const restored = restoredSessionRef.current;
      if (!raw.path && restored) {
        const track = trackByIdRef.current.get(restored.trackId);
        const next = {
          ...restored,
          positionMs: clampSessionPosition(target, track?.durationMs),
        };
        restoredSessionRef.current = next;
        if (mountedRef.current) setRestoredSession(next);
        const stored = storedSessionRef.current;
        if (stored && stored.trackId === next.trackId) {
          saveSessionCheckpoint(
            {
              trackId: next.trackId,
              entryId: next.entryId,
              positionMs: next.positionMs,
            },
            { immediate: true },
          );
        }
        return true;
      }
      const result = await playerRef.current.seek(target);
      if (mountedRef.current) {
        const currentRaw = playerRef.current.state;
        const identity = resolveCurrentSessionIdentity(currentRaw);
        if (identity.trackId != null) {
          lastObservedStatusRef.current = currentRaw.status;
          saveSessionCheckpoint(
            {
              trackId: identity.trackId,
              entryId: identity.entryId,
              positionMs: clampSessionPosition(
                target,
                identity.durationMs,
              ),
            },
            { immediate: true },
          );
        }
      }
      return result;
    },
    [resolveCurrentSessionIdentity, saveSessionCheckpoint],
  );

  const stop = useCallback(async () => {
    const rawBefore = playerRef.current.state;
    const identity = rawBefore.path
      ? resolveCurrentSessionIdentity(rawBefore)
      : { trackId: null, entryId: null, durationMs: null };
    clearRestoredSession();
    const result = await playerRef.current.stop();
    if (mountedRef.current && identity.trackId != null) {
      lastObservedStatusRef.current = "stopped";
      saveSessionCheckpoint(
        {
          trackId: identity.trackId,
          entryId: identity.entryId,
          positionMs: 0,
        },
        { immediate: true },
      );
    }
    return result;
  }, [
    clearRestoredSession,
    resolveCurrentSessionIdentity,
    saveSessionCheckpoint,
  ]);

  return {
    ...player,
    state: displayState,
    error: currentErrorMessage,
    audioError: currentAudioError,
    retryPlayback,
    seek,
    setVolume,
    stop,
    togglePlay: togglePlayback,
    queueEntries: queue.entries,
    activeQueueEntries,
    currentEntryId: effectiveCurrentEntryId,
    shuffle: queue.shuffle,
    repeatMode: queue.repeatMode,
    queueCount: queue.entries.length,
    upcomingCount,
    canNext,
    canPrevious,
    playContext,
    playQueueEntry,
    playNow,
    addToQueue,
    addTracksToQueue,
    playNext,
    removeFromQueue,
    clearQueue,
    reorderQueue,
    moveQueueEntry,
    toggleShuffle,
    cycleRepeat,
    next,
    previous,
  };
}
