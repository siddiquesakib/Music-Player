import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

function errorMessage(err) {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

/**
 * Persistent playlist state backed by the SQLite library. Playlist summaries
 * are refreshed whenever the library changes so cascaded track deletions are
 * reflected immediately.
 */
export function usePlaylists({
  libraryTracks,
  libraryReady,
  activePlaylistId,
  notify,
}) {
  const [playlists, setPlaylists] = useState([]);
  const [activeTrackIds, setActiveTrackIds] = useState([]);
  const [isLoading, setIsLoading] = useState(true);

  const mountedRef = useRef(true);
  const refreshSeqRef = useRef(0);
  const activeTrackSeqRef = useRef(0);
  const activeIdRef = useRef(activePlaylistId);
  const notifyRef = useRef(notify);

  activeIdRef.current = activePlaylistId;
  notifyRef.current = notify;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const refreshPlaylists = useCallback(async () => {
    const seq = refreshSeqRef.current + 1;
    refreshSeqRef.current = seq;
    try {
      const list = await invoke("get_playlists");
      if (!mountedRef.current || seq !== refreshSeqRef.current) return null;
      const normalized = Array.isArray(list) ? list : [];
      setPlaylists(normalized);
      return normalized;
    } catch (err) {
      if (mountedRef.current && seq === refreshSeqRef.current) {
        notifyRef.current?.(
          `Could not load playlists: ${errorMessage(err)}`,
          "error",
        );
      }
      return null;
    } finally {
      if (mountedRef.current && seq === refreshSeqRef.current) {
        setIsLoading(false);
      }
    }
  }, []);

  const loadActiveTracks = useCallback(async (playlistId) => {
    const seq = activeTrackSeqRef.current + 1;
    activeTrackSeqRef.current = seq;
    if (playlistId == null) {
      setActiveTrackIds([]);
      return [];
    }
    try {
      const ids = await invoke("get_playlist_track_ids", { playlistId });
      if (!mountedRef.current || seq !== activeTrackSeqRef.current) return [];
      const normalized = Array.isArray(ids)
        ? ids.map((id) => Number(id)).filter(Number.isFinite)
        : [];
      setActiveTrackIds(normalized);
      return normalized;
    } catch (err) {
      if (!mountedRef.current || seq !== activeTrackSeqRef.current) return [];
      setActiveTrackIds([]);
      if (!errorMessage(err).includes("playlist not found")) {
        notifyRef.current?.("Could not load playlist tracks.", "error");
      }
      return [];
    }
  }, []);

  useEffect(() => {
    if (!libraryReady) return;
    refreshPlaylists();
  }, [libraryReady, libraryTracks, refreshPlaylists]);

  useEffect(() => {
    if (!libraryReady) return;
    loadActiveTracks(activePlaylistId);
  }, [activePlaylistId, libraryReady, libraryTracks, loadActiveTracks]);

  const createPlaylist = useCallback(
    async (name) => {
      const playlist = await invoke("create_playlist", { name });
      await refreshPlaylists();
      return playlist;
    },
    [refreshPlaylists],
  );

  const renamePlaylist = useCallback(
    async (playlistId, name) => {
      const playlist = await invoke("rename_playlist", { playlistId, name });
      await refreshPlaylists();
      return playlist;
    },
    [refreshPlaylists],
  );

  const deletePlaylist = useCallback(
    async (playlistId) => {
      await invoke("delete_playlist", { playlistId });
      if (activeIdRef.current === playlistId) {
        activeTrackSeqRef.current += 1;
        setActiveTrackIds([]);
      }
      await refreshPlaylists();
    },
    [refreshPlaylists],
  );

  const addTrackToPlaylist = useCallback(
    async (playlistId, trackId) => {
      const playlist = await invoke("add_track_to_playlist", {
        playlistId,
        trackId,
      });
      await refreshPlaylists();
      if (activeIdRef.current === playlistId) {
        await loadActiveTracks(playlistId);
      }
      return playlist;
    },
    [loadActiveTracks, refreshPlaylists],
  );

  const addTracksToPlaylists = useCallback(
    async (playlistIds, trackIds) => {
      const result = await invoke("add_tracks_to_playlists", {
        playlistIds,
        trackIds,
      });
      await refreshPlaylists();
      if (
        activeIdRef.current != null &&
        playlistIds.includes(activeIdRef.current)
      ) {
        await loadActiveTracks(activeIdRef.current);
      }
      return result;
    },
    [loadActiveTracks, refreshPlaylists],
  );

  const removeTrackFromPlaylist = useCallback(
    async (playlistId, trackId) => {
      const playlist = await invoke("remove_track_from_playlist", {
        playlistId,
        trackId,
      });
      await refreshPlaylists();
      if (activeIdRef.current === playlistId) {
        await loadActiveTracks(playlistId);
      }
      return playlist;
    },
    [loadActiveTracks, refreshPlaylists],
  );

  const getPlaylistTrackIds = useCallback(async (playlistId) => {
    const ids = await invoke("get_playlist_track_ids", { playlistId });
    return Array.isArray(ids)
      ? ids.map((id) => Number(id)).filter(Number.isFinite)
      : [];
  }, []);

  return {
    playlists,
    activePlaylistTrackIds: activeTrackIds,
    isLoading,
    refresh: refreshPlaylists,
    loadActiveTracks,
    createPlaylist,
    renamePlaylist,
    deletePlaylist,
    addTrackToPlaylist,
    addTracksToPlaylists,
    removeTrackFromPlaylist,
    getPlaylistTrackIds,
  };
}
