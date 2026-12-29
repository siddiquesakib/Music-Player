import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  INITIAL_PLAYBACK_STATE,
  createPlaybackStateTracker,
  resynchronizePlaybackState,
} from "../playbackStateSync";
import {
  errorDedupKey,
  isStalePlaybackError,
  normalizeAudioError,
} from "../playbackErrors";

const EVENT_STATE = "player://state";
const EVENT_POSITION = "player://position";
const EVENT_ERROR = "player://error";
const EVENT_TRACK_ENDED = "player://track-ended";

function errorMessage(err) {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

function releaseListener(unlisten) {
  try {
    const result = unlisten();
    if (result && typeof result.catch === "function") {
      result.catch(() => {});
    }
  } catch {
    // Listener cleanup during teardown must never surface an unhandled error.
  }
}

/**
 * Connects React to the Rust audio engine: subscribes to its state, position,
 * error and completion events and exposes the player commands as async actions.
 *
 * All state updates pass through a playback-state tracker keyed by the
 * engine's monotonic stateRevision and playbackId, plus latest-request ordering
 * per command lane. Errors are structured objects carrying kind, playbackId,
 * recoverable and optional technical detail; stale error events are ignored.
 */
export function useAudioPlayer() {
  const trackerRef = useRef(null);
  if (trackerRef.current == null) {
    trackerRef.current = createPlaybackStateTracker(INITIAL_PLAYBACK_STATE);
  }
  const tracker = trackerRef.current;

  const [state, setState] = useState(() => tracker.getState());
  const [error, setError] = useState(null);
  const [audioError, setAudioError] = useState(null);
  const [isLoading, setIsLoading] = useState(false);
  const [endedEvent, setEndedEvent] = useState(null);

  const mountedRef = useRef(true);
  const playRequestRef = useRef(0);
  const volumeRequestRef = useRef(0);
  const endedSeqRef = useRef(0);
  const loadingRef = useRef(false);
  const lastActivePlaybackIdRef = useRef(0);
  const errorSeqRef = useRef(0);
  const lastEventErrorKeyRef = useRef(null);

  function applyTrackerResult(result) {
    if (result?.state?.playbackId > 0) {
      lastActivePlaybackIdRef.current = result.state.playbackId;
    }
    if (result?.changed && mountedRef.current) {
      setState(result.state);
    }
    return result;
  }

  function clearError() {
    lastEventErrorKeyRef.current = null;
    setError(null);
    setAudioError(null);
  }

  function publishError(
    raw,
    { source = "command", context = null, fallback = {} } = {},
  ) {
    if (!mountedRef.current) return null;
    const current = tracker.getState();
    const normalized = normalizeAudioError(raw, {
      playbackId: current.playbackId,
      stateRevision: current.stateRevision,
      ...fallback,
    });

    if (source === "event") {
      // Do not let an old track's failure overwrite state while a new play
      // request is already in flight.
      if (loadingRef.current) return null;
      if (
        isStalePlaybackError(normalized, {
          currentPlaybackId: current.playbackId,
          currentStateRevision: current.stateRevision,
          lastActivePlaybackId: lastActivePlaybackIdRef.current,
        })
      ) {
        return null;
      }
      const dedupKey = errorDedupKey(normalized);
      if (lastEventErrorKeyRef.current === dedupKey) {
        return null;
      }
      lastEventErrorKeyRef.current = dedupKey;
    }

    const seq = errorSeqRef.current + 1;
    errorSeqRef.current = seq;
    const errorObject = {
      ...normalized,
      seq,
      source,
      context,
    };
    setAudioError(errorObject);
    setError(errorObject.message);
    return errorObject;
  }

  async function resyncFromEngine() {
    const result = await resynchronizePlaybackState(tracker, () =>
      invoke("player_get_state"),
    );
    return applyTrackerResult(result);
  }

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    let disposed = false;
    const unlisteners = [];

    const register = async (eventName, handler) => {
      const unlisten = await listen(eventName, (event) => {
        if (!disposed) handler(event.payload);
      });
      if (disposed) {
        releaseListener(unlisten);
      } else {
        unlisteners.push(unlisten);
      }
    };

    async function setup() {
      try {
        await register(EVENT_STATE, (payload) => {
          if (!payload || typeof payload !== "object") return;
          const result = tracker.applyStateEvent(payload);
          applyTrackerResult(result);
        });
        if (disposed) return;

        await register(EVENT_POSITION, (payload) => {
          if (!payload || !Number.isFinite(payload.positionMs)) return;
          const result = tracker.applyPositionEvent(payload);
          applyTrackerResult(result);
        });
        if (disposed) return;

        await register(EVENT_ERROR, (payload) => {
          if (!payload || typeof payload !== "object") return;
          publishError(payload, { source: "event" });
        });
        if (disposed) return;

        await register(EVENT_TRACK_ENDED, (payload) => {
          if (!payload || typeof payload !== "object") return;
          const playbackId = Number(payload.playbackId);
          const seq = endedSeqRef.current + 1;
          endedSeqRef.current = seq;
          setEndedEvent({
            seq,
            playbackId: Number.isFinite(playbackId) ? playbackId : 0,
            path: typeof payload.path === "string" ? payload.path : null,
            positionMs: Number(payload.positionMs) || 0,
            durationMs: Number.isFinite(payload.durationMs)
              ? payload.durationMs
              : null,
          });
        });
        if (disposed) return;

        // Sync once after listeners exist so no event emitted in between is
        // missed (e.g. when the module remounts during dev reloads).
        const initial = await invoke("player_get_state");
        if (!disposed) {
          const result = tracker.applyResync(initial);
          applyTrackerResult(result);
        }
      } catch (err) {
        if (!disposed) setError(errorMessage(err));
      }
    }

    setup();

    return () => {
      disposed = true;
      unlisteners.forEach(releaseListener);
    };
  }, [tracker]);

  async function playFile(rawPath) {
    const path = typeof rawPath === "string" ? rawPath.trim() : "";
    if (!path) {
      const message = "Enter an absolute path to a .flac or .wav file.";
      const audioError = publishError(
        { kind: "file_not_found", message },
        { source: "command", context: "play" },
      );
      return {
        ok: false,
        error: message,
        audioError: audioError ?? normalizeAudioError({ kind: "file_not_found", message }),
      };
    }

    const requestId = ++playRequestRef.current;
    const token = tracker.beginRequest("play");
    loadingRef.current = true;
    setIsLoading(true);
    clearError();

    try {
      const next = await invoke("player_play_file", { path });
      if (!mountedRef.current || requestId !== playRequestRef.current) {
        return {
          ok: false,
          error: "Playback request was superseded.",
          stale: true,
        };
      }
      applyTrackerResult(tracker.applyCommandResponse(token, next));
      return { ok: true };
    } catch (err) {
      if (!mountedRef.current || requestId !== playRequestRef.current) {
        return {
          ok: false,
          error: "Playback request was superseded.",
          stale: true,
        };
      }
      const current = tracker.getState();
      const audioError = publishError(err, {
        source: "command",
        context: "play",
        fallback: {
          playbackId: current.playbackId,
          stateRevision: current.stateRevision,
        },
      });
      const message = audioError?.message || errorMessage(err);
      await resyncFromEngine();
      return { ok: false, error: message, audioError };
    } finally {
      if (mountedRef.current && requestId === playRequestRef.current) {
        loadingRef.current = false;
        setIsLoading(false);
      }
    }
  }

  async function togglePlay() {
    if (loadingRef.current) return;

    const current = tracker.getState();
    if (current.status === "playing") {
      const token = tracker.beginRequest("control");
      try {
        const next = await invoke("player_pause");
        if (!mountedRef.current) return;
        applyTrackerResult(tracker.applyCommandResponse(token, next));
      } catch (err) {
        if (!mountedRef.current || !tracker.isLatestRequest(token)) return;
        publishError(err, {
          source: "command",
          context: "toggle",
          fallback: {
            playbackId: tracker.getState().playbackId,
            stateRevision: tracker.getState().stateRevision,
          },
        });
        await resyncFromEngine();
      }
    } else if (current.status === "paused") {
      const token = tracker.beginRequest("control");
      try {
        const next = await invoke("player_resume");
        if (!mountedRef.current) return;
        applyTrackerResult(tracker.applyCommandResponse(token, next));
      } catch (err) {
        if (!mountedRef.current || !tracker.isLatestRequest(token)) return;
        publishError(err, {
          source: "command",
          context: "toggle",
          fallback: {
            playbackId: tracker.getState().playbackId,
            stateRevision: tracker.getState().stateRevision,
          },
        });
        await resyncFromEngine();
      }
    } else if (current.status === "stopped" && current.path) {
      // Natural end of track keeps the path; pressing Play restarts it.
      await playFile(current.path);
    }
  }

  async function stop() {
    const token = tracker.beginRequest("control");
    try {
      const next = await invoke("player_stop");
      if (!mountedRef.current) return;
      applyTrackerResult(tracker.applyCommandResponse(token, next));
      clearError();
    } catch (err) {
      if (!mountedRef.current || !tracker.isLatestRequest(token)) return;
      publishError(err, {
        source: "command",
        context: "stop",
        fallback: {
          playbackId: tracker.getState().playbackId,
          stateRevision: tracker.getState().stateRevision,
        },
      });
      await resyncFromEngine();
    }
  }

  async function seek(positionMs) {
    const target = Math.max(0, Math.round(Number(positionMs) || 0));
    const token = tracker.beginRequest("seek");
    try {
      const next = await invoke("player_seek", { positionMs: target });
      if (!mountedRef.current) return;
      applyTrackerResult(tracker.applyCommandResponse(token, next));
    } catch (err) {
      if (!mountedRef.current || !tracker.isLatestRequest(token)) return;
      publishError(err, {
        source: "command",
        context: "seek",
        fallback: {
          playbackId: tracker.getState().playbackId,
          stateRevision: tracker.getState().stateRevision,
        },
      });
      await resyncFromEngine();
    }
  }

  async function setVolume(rawVolume) {
    const volume = Math.max(
      0,
      Math.min(100, Math.round(Number(rawVolume) || 0)),
    );
    // Optimistic update keeps the slider responsive while dragging.
    applyTrackerResult(tracker.applyOptimisticVolume(volume));

    const requestId = ++volumeRequestRef.current;
    const token = tracker.beginRequest("volume");
    try {
      const next = await invoke("player_set_volume", { volume });
      if (!mountedRef.current || requestId !== volumeRequestRef.current) return;
      applyTrackerResult(tracker.applyCommandResponse(token, next));
    } catch (err) {
      if (!mountedRef.current || requestId !== volumeRequestRef.current) return;
      publishError(err, {
        source: "command",
        context: "volume",
        fallback: {
          playbackId: tracker.getState().playbackId,
          stateRevision: tracker.getState().stateRevision,
        },
      });
      await resyncFromEngine();
    }
  }

  return {
    state,
    error,
    audioError,
    isLoading,
    endedEvent,
    playFile,
    togglePlay,
    stop,
    seek,
    setVolume,
    clearError,
  };
}
