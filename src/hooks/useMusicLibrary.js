import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

const EVENT_SCAN_PROGRESS = "library://scan-progress";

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

function normalizeProgress(payload) {
  return {
    foldersScanned: Number(payload.foldersScanned) || 0,
    foldersTotal: Number(payload.foldersTotal) || 0,
    filesSeen: Number(payload.filesSeen) || 0,
    tracksIndexed: Number(payload.tracksIndexed) || 0,
    skippedCount: Number(payload.skippedCount) || 0,
    currentFolder:
      typeof payload.currentFolder === "string" ? payload.currentFolder : "",
  };
}

function normalizeReport(result) {
  return {
    foldersScanned: Number(result.foldersScanned) || 0,
    filesSeen: Number(result.filesSeen) || 0,
    tracksIndexed: Number(result.tracksIndexed) || 0,
    skippedCount: Number(result.skippedCount) || 0,
    skippedFiles: Array.isArray(result.skippedFiles) ? result.skippedFiles : [],
  };
}

/**
 * Connects React to the persistent Rust music library: selected folders,
 * indexed tracks, folder picker, rescanning/removal and live scan progress.
 */
export function useMusicLibrary() {
  const [folders, setFolders] = useState([]);
  const [tracks, setTracks] = useState([]);
  const [isLoading, setIsLoading] = useState(true);
  const [action, setAction] = useState(null);
  const [progress, setProgress] = useState(null);
  const [report, setReport] = useState(null);
  const [error, setError] = useState(null);

  const mountedRef = useRef(true);
  const busyRef = useRef(false);
  const refreshSeqRef = useRef(0);

  async function refresh() {
    const seq = ++refreshSeqRef.current;
    const [folderList, trackList] = await Promise.all([
      invoke("get_music_folders"),
      invoke("get_library_tracks"),
    ]);
    if (!mountedRef.current || seq !== refreshSeqRef.current) return;
    setFolders(Array.isArray(folderList) ? folderList : []);
    setTracks(Array.isArray(trackList) ? trackList : []);
  }

  useEffect(() => {
    mountedRef.current = true;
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
        await register(EVENT_SCAN_PROGRESS, (payload) => {
          if (payload && typeof payload === "object") {
            setProgress(normalizeProgress(payload));
          }
        });
        if (disposed) return;

        // Load the persisted library after listeners exist, so progress
        // events from any in-flight scan are not missed.
        await refresh();
      } catch (err) {
        if (!disposed) setError(errorMessage(err));
      } finally {
        if (!disposed) setIsLoading(false);
      }
    }

    setup();

    return () => {
      disposed = true;
      mountedRef.current = false;
      unlisteners.forEach(releaseListener);
    };
  }, []);

  function beginAction(name) {
    if (busyRef.current) return false;
    busyRef.current = true;
    setAction(name);
    return true;
  }

  function endAction() {
    busyRef.current = false;
    setAction(null);
  }

  async function runScan() {
    setAction("scanning");
    setProgress(null);
    setReport(null);
    setError(null);
    try {
      const result = await invoke("scan_music_library");
      if (mountedRef.current && result && typeof result === "object") {
        setReport(normalizeReport(result));
      }
      await refresh();
    } catch (err) {
      if (mountedRef.current) setError(errorMessage(err));
    } finally {
      if (mountedRef.current) setProgress(null);
    }
  }

  async function addFolders() {
    if (!beginAction("picking")) return;
    setError(null);

    let picked;
    try {
      picked = await invoke("pick_music_folder");
    } catch (err) {
      if (mountedRef.current) setError(errorMessage(err));
      endAction();
      return;
    }

    if (!mountedRef.current) {
      endAction();
      return;
    }

    if (!Array.isArray(picked) || picked.length === 0) {
      endAction();
      return;
    }

    try {
      if (mountedRef.current) setAction("adding");
      for (const path of picked) {
        await invoke("add_music_folder", { path });
      }
      await refresh();
      if (!mountedRef.current) return;
      await runScan();
    } catch (err) {
      if (mountedRef.current) setError(errorMessage(err));
    } finally {
      endAction();
    }
  }

  async function rescan() {
    if (!beginAction("scanning")) return;
    try {
      await runScan();
    } finally {
      endAction();
    }
  }

  async function removeFolder(folderId) {
    if (!beginAction("removing")) return;
    setError(null);
    try {
      await invoke("remove_music_folder", { folderId });
      await refresh();
      if (mountedRef.current) setReport(null);
    } catch (err) {
      if (mountedRef.current) setError(errorMessage(err));
    } finally {
      endAction();
    }
  }

  return {
    folders,
    tracks,
    isLoading,
    action,
    progress,
    report,
    error,
    addFolders,
    rescan,
    removeFolder,
  };
}
