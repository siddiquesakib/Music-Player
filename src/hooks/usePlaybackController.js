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

const INITIAL_QUEUE = {
  entries: [],
  currentEntryId: null,
  shuffle: false,
  repeatMode: "off",
  playOrder: [],
};

const RESTART_THRESHOLD_MS = 3000;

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
  if (player.state.playbackId > 0) {
    lastActivePlaybackIdRef.current = player.state.playbackId;
  }
  if (player.state.path) {
    lastKnownPathRef.current = player.state.path;
  }

  const commitQueue = useCallback((updater) => {
    const current = queueRef.current;
    const next =
      typeof updater === "function" ? updater(current) : updater;
    if (!next || next === current) return current;
    queueTouchedRef.current = true;
    queueRef.current = next;
    setQueue(next);
    return next;
  }, []);

  const clearDeviceError = useCallback(() => {
    if (!deviceErrorRef.current) return;
    deviceErrorRef.current = null;
    setDeviceError(null);
  }, []);

  const handleDeviceError = useCallback(
    (rawError, options = {}) => {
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

  // Restore persisted queue state once on mount. No audio is started here.
  useEffect(() => {
    let cancelled = false;
    async function restore() {
      try {
        const stored = await invoke("get_queue_state");
        if (cancelled) return;
        if (
          stored &&
          typeof stored === "object" &&
          !queueTouchedRef.current
        ) {
          const rawEntries = Array.isArray(stored.entries)
            ? stored.entries
            : [];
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
          const repeatMode = normalizeRepeatMode(stored.repeatMode);
          const shuffle = Boolean(stored.shuffle);
          const currentEntryId =
            typeof stored.currentEntryId === "string" &&
            entries.some((entry) => entry.entryId === stored.currentEntryId)
              ? stored.currentEntryId
              : null;
          const playOrder = shuffle
            ? normalizePlayOrder(entries, currentEntryId, stored.playOrder)
            : [];
          const restored = {
            entries,
            currentEntryId,
            shuffle,
            repeatMode,
            playOrder,
          };
          queueRef.current = restored;
          setQueue(restored);
        }
      } catch {
        if (!cancelled) {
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

  // Persist queue state whenever it changes after hydration.
  useEffect(() => {
    if (!hydrated) return undefined;
    let cancelled = false;
    invoke("save_queue_state", {
      state: {
        entries: queue.entries,
        currentEntryId: queue.currentEntryId,
        shuffle: queue.shuffle,
        repeatMode: queue.repeatMode,
        playOrder: queue.playOrder,
      },
    }).catch(() => {
      if (!cancelled) {
        notifyRef.current?.("Could not save the play queue.", "error");
      }
    });
    return () => {
      cancelled = true;
    };
  }, [queue, hydrated]);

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

  const attemptEntry = useCallback(
    async (entryId, token) => {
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

      // Reflect the target entry immediately so rapid Next/Previous clicks and
      // auto transitions advance from the intended entry while loading.
      commitQueue((latest) => {
        if (!latest.entries.some((item) => item.entryId === entryId)) {
          return latest;
        }
        return latest.currentEntryId === entryId
          ? latest
          : { ...latest, currentEntryId: entryId };
      });

      pendingPlayRequestsRef.current += 1;
      let result;
      try {
        result = await playerRef.current.playFile(track.path);
      } finally {
        pendingPlayRequestsRef.current = Math.max(
          0,
          pendingPlayRequestsRef.current - 1,
        );
      }
      if (token !== requestSeqRef.current) {
        return {
          ok: false,
          error: "Playback request was superseded.",
          stale: true,
        };
      }
      if (result?.ok) {
        detachedRef.current = null;
        clearDeviceError();
        errorDeduperRef.current.reset();
        commitQueue((latest) => {
          if (
            !latest.entries.some((item) => item.entryId === entryId)
          ) {
            return latest;
          }
          return latest.currentEntryId === entryId
            ? latest
            : { ...latest, currentEntryId: entryId };
        });
        return { ok: true, entry, track };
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
    [clearDeviceError, commitQueue],
  );

  const tryPlayCandidates = useCallback(
    async (candidates, token, options = {}) => {
      notifiedSkipsRef.current = new Set();
      clearDeviceError();
      playerRef.current.clearError?.();
      const failedEntryIds = Array.isArray(options.failedEntryIds)
        ? options.failedEntryIds
        : [];
      const result = await runCandidateTraversal({
        candidates,
        failedEntryIds,
        isCurrent: () => token === requestSeqRef.current,
        attempt: (entryId) => attemptEntry(entryId, token),
        onTrackFailure: (failure, entryId) => {
          const audioError = normalizeAudioError(failure.audioError);
          notifySkipOnce(entryId, failure.track ?? null, audioError);
        },
      });
      if (result?.stale) return result;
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
    [attemptEntry, clearDeviceError, handleDeviceError, notifySkipOnce],
  );

  const handleTrackErrorAndAdvance = useCallback(
    (rawError) => {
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
    pendingPlayRequestsRef.current += 1;
    void (async () => {
      let result;
      try {
        result = await playerRef.current.playFile(path);
      } finally {
        pendingPlayRequestsRef.current = Math.max(
          0,
          pendingPlayRequestsRef.current - 1,
        );
      }
      if (token !== requestSeqRef.current) return;
      if (!result?.ok && !result?.stale) {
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
  }, [clearDeviceError, handleDeviceError, playQueueEntry]);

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
        currentEntryId: startEntry.entryId,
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
      if (current.currentEntryId === entryId) {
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
        (currentEntryId &&
          !entries.some((entry) => entry.entryId === currentEntryId))
      ) {
        currentEntryId = null;
      }
      commitQueue({ ...current, entries, playOrder, currentEntryId });
      return true;
    },
    [commitQueue],
  );

  const clearQueue = useCallback(() => {
    detachedRef.current = null;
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
  }, [commitQueue]);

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
    const sequence = buildActiveEntries(
      current.entries,
      current.shuffle,
      current.playOrder,
    );
    const sequenceIds = sequence.map((entry) => entry.entryId);
    if (sequenceIds.length === 0) return false;
    const wrap = current.repeatMode === "all";
    let candidates = [];
    if (
      current.currentEntryId &&
      sequenceIds.includes(current.currentEntryId)
    ) {
      candidates = buildCandidates(
        sequenceIds,
        current.currentEntryId,
        1,
        wrap,
      );
    } else {
      const detachedNext = detachedRef.current?.nextEntryId;
      const startId =
        detachedNext && sequenceIds.includes(detachedNext)
          ? detachedNext
          : sequenceIds[0];
      candidates = uniqueIds([
        startId,
        ...buildCandidates(sequenceIds, startId, 1, wrap),
      ]);
    }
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
    const positionMs = state.positionMs ?? 0;
    if (state.path && positionMs > RESTART_THRESHOLD_MS) {
      if (state.status !== "stopped") {
        requestSeqRef.current += 1;
        await playerRef.current.seek(0);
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
      if (token !== requestSeqRef.current) return false;
      if (!result?.ok) {
        handleDirectPlayError(result, null);
        return false;
      }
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
        if (token !== requestSeqRef.current) return false;
        if (!result?.ok) {
          handleDirectPlayError(result, null);
          return false;
        }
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
  }, [handleDirectPlayError, restoreCurrentEntry, tryPlayCandidates]);

  const advanceFromEnd = useCallback(
    (current) => {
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
        candidates = buildCandidates(
          sequenceIds,
          current.currentEntryId,
          1,
          wrap,
        );
      } else {
        const detached = detachedRef.current;
        const detachedNext = detached?.nextEntryId;
        if (detachedNext && sequenceIds.includes(detachedNext)) {
          candidates = uniqueIds([
            detachedNext,
            ...buildCandidates(sequenceIds, detachedNext, 1, wrap),
          ]);
        } else if (detached && !wrap) {
          // The current entry was removed from the queue and there is no
          // upcoming entry left; Repeat Off / One should stop here.
          candidates = [];
        } else if (sequenceIds.length > 0) {
          const startId = sequenceIds[0];
          candidates = uniqueIds([
            startId,
            ...buildCandidates(sequenceIds, startId, 1, wrap),
          ]);
        }
      }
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
      const startId =
        current.currentEntryId && sequenceIds.includes(current.currentEntryId)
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
      const token = ++requestSeqRef.current;
      void tryPlayCandidates(candidates, token).then((result) => {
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
    if (pendingPlayRequestsRef.current > 0) {
      // A track change is already in flight; ignore completion of the old one.
      lastEndedSeqRef.current = endedEvent.seq;
      return;
    }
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
    lastHandledEndedPlaybackIdRef.current = endedEvent.playbackId;
    handleTrackEnded();
  }, [endedEvent, playbackId, handleTrackEnded]);

  const activeQueueEntries = useMemo(
    () =>
      buildActiveEntries(queue.entries, queue.shuffle, queue.playOrder),
    [queue.entries, queue.shuffle, queue.playOrder],
  );
  const currentIndex = useMemo(
    () =>
      activeQueueEntries.findIndex(
        (entry) => entry.entryId === queue.currentEntryId,
      ),
    [activeQueueEntries, queue.currentEntryId],
  );
  const upcomingCount = useMemo(
    () => getUpcomingCount(activeQueueEntries, queue.currentEntryId),
    [activeQueueEntries, queue.currentEntryId],
  );
  const canNext =
    activeQueueEntries.length > 0 &&
    (currentIndex < 0 ||
      currentIndex < activeQueueEntries.length - 1 ||
      queue.repeatMode === "all");
  const canPrevious = Boolean(queue.currentEntryId || player.state.path);
  const currentAudioError = deviceError?.error ?? player.audioError ?? null;
  const currentErrorMessage = currentAudioError?.message ?? player.error ?? null;

  return {
    ...player,
    error: currentErrorMessage,
    audioError: currentAudioError,
    retryPlayback,
    togglePlay: togglePlayback,
    queueEntries: queue.entries,
    activeQueueEntries,
    currentEntryId: queue.currentEntryId,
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
