import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import Sidebar from "./components/Sidebar";
import TopBar from "./components/TopBar";
import TrackList from "./components/TrackList";
import TrackDetails from "./components/TrackDetails";
import PlayerBar from "./components/PlayerBar";
import LibraryToolbar from "./components/LibraryToolbar";
import LibraryControls from "./components/LibraryControls";
import AlbumsView from "./components/AlbumsView";
import AlbumDetails from "./components/AlbumDetails";
import ArtistsView from "./components/ArtistsView";
import ArtistDetails from "./components/ArtistDetails";
import PlaylistDetails from "./components/PlaylistDetails";
import PlaylistDialog from "./components/PlaylistDialog";
import ConfirmDialog from "./components/ConfirmDialog";
import PlaylistPickerDialog from "./components/PlaylistPickerDialog";
import QueuePanel from "./components/QueuePanel";
import NowPlayingView from "./components/NowPlayingView";
import DiagnosticsPanel from "./components/DiagnosticsPanel";
import Toast from "./components/Toast";
import {
  normalizeLyricsDocument,
  selectLyricsViewState,
  shouldApplyLyricsResponse,
} from "./lyricsUtils";
import { normalizePlayerViewMode } from "./playbackUiUtils";
import { usePlaybackController } from "./hooks/usePlaybackController";
import { useMusicLibrary } from "./hooks/useMusicLibrary";
import { usePlaylists } from "./hooks/usePlaylists";
import { useToast } from "./hooks/useToast";
import { trackTitle } from "./trackFormat";
import {
  DEFAULT_SORT,
  EMPTY_FILTERS,
  buildAlbums,
  buildArtists,
  deriveFilterOptions,
  filterIndexedTracks,
  hasActiveFilters,
  indexTracks,
  sortIndexedTracks,
} from "./libraryUtils";
import "./App.css";

const VIEW_TITLES = {
  songs: "All Songs",
  albums: "Albums",
  artists: "Artists",
  playlists: "Playlists",
};

function pluralize(count, singular, plural) {
  return `${count} ${count === 1 ? singular : plural}`;
}

function errorMessage(err) {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

function App() {
  const [activeView, setActiveView] = useState("songs");
  const [selectedAlbumId, setSelectedAlbumId] = useState(null);
  const [selectedArtistKey, setSelectedArtistKey] = useState(null);
  const [selectedPlaylistId, setSelectedPlaylistId] = useState(null);
  const [albumBackTarget, setAlbumBackTarget] = useState(null);
  const [artistBackTarget, setArtistBackTarget] = useState(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [filters, setFilters] = useState(EMPTY_FILTERS);
  const [sort, setSort] = useState(DEFAULT_SORT);
  const [selectedTrackId, setSelectedTrackId] = useState(null);
  const [detailsTrackId, setDetailsTrackId] = useState(null);
  const [queueOpen, setQueueOpen] = useState(false);
  const [playlistDialog, setPlaylistDialog] = useState(null);
  const [deletePlaylistId, setDeletePlaylistId] = useState(null);
  const [playlistPickerTrack, setPlaylistPickerTrack] = useState(null);
  const [nowPlayingMode, setNowPlayingMode] = useState(null);
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(false);
  const [lyricsState, setLyricsState] = useState({
    trackId: null,
    loading: false,
    document: null,
    error: null,
  });

  const searchInputRef = useRef(null);
  const pendingSearchFocusRef = useRef(false);
  const lyricsRequestRef = useRef(0);

  const toast = useToast();
  const showToast = toast.show;
  const dismissToast = toast.dismiss;
  const library = useMusicLibrary();
  const player = usePlaybackController({
    libraryTracks: library.tracks,
    libraryReady: library.loaded && !library.isLoading,
    notify: showToast,
  });
  const {
    state: playerState,
    error: playerError,
    audioError: playerAudioError,
    retryPlayback,
    isLoading: isPlayerLoading,
    playContext,
    playNow,
    playNext,
    addToQueue,
    addTracksToQueue,
    togglePlay,
    seek,
    setVolume,
    toggleShuffle,
    cycleRepeat,
    next: playNextTrack,
    previous: playPreviousTrack,
    playQueueEntry,
    removeFromQueue,
    clearQueue,
    reorderQueue,
    moveQueueEntry,
    currentEntryId,
    shuffle,
    repeatMode,
    queueCount,
    upcomingCount,
    canNext,
    canPrevious,
    activeQueueEntries,
  } = player;
  const isPlaying = playerState.status === "playing";

  const {
    playlists,
    activePlaylistTrackIds,
    isLoading: playlistsLoading,
    createPlaylist,
    renamePlaylist,
    deletePlaylist,
    addTrackToPlaylist,
    removeTrackFromPlaylist,
  } = usePlaylists({
    libraryTracks: library.tracks,
    libraryReady: library.loaded && !library.isLoading,
    activePlaylistId: selectedPlaylistId,
    notify: showToast,
  });

  const hasFolders = library.folders.length > 0;
  const isScanning = library.action === "scanning";

  const trackById = useMemo(
    () => new Map(library.tracks.map((track) => [track.id, track])),
    [library.tracks],
  );
  const trackByPath = useMemo(
    () => new Map(library.tracks.map((track) => [track.path, track])),
    [library.tracks],
  );
  const indexedTracks = useMemo(
    () => indexTracks(library.tracks),
    [library.tracks],
  );
  const filterOptions = useMemo(
    () => deriveFilterOptions(indexedTracks),
    [indexedTracks],
  );
  const allAlbums = useMemo(() => buildAlbums(indexedTracks), [indexedTracks]);
  const allArtists = useMemo(
    () => buildArtists(indexedTracks, allAlbums),
    [indexedTracks, allAlbums],
  );
  const allAlbumsById = useMemo(
    () => new Map(allAlbums.map((album) => [album.id, album])),
    [allAlbums],
  );
  const allArtistsByKey = useMemo(
    () => new Map(allArtists.map((artist) => [artist.key, artist])),
    [allArtists],
  );

  const filtersActive = hasActiveFilters(filters);
  const isQueryOrFilterActive = Boolean(searchQuery.trim()) || filtersActive;

  const filteredIndexed = useMemo(
    () => filterIndexedTracks(indexedTracks, searchQuery, filters),
    [indexedTracks, searchQuery, filters],
  );
  const sortedTracks = useMemo(
    () => sortIndexedTracks(filteredIndexed, sort).map((entry) => entry.track),
    [filteredIndexed, sort],
  );
  const visibleAlbums = useMemo(
    () => (isQueryOrFilterActive ? buildAlbums(filteredIndexed) : allAlbums),
    [isQueryOrFilterActive, filteredIndexed, allAlbums],
  );
  const visibleArtists = useMemo(
    () =>
      isQueryOrFilterActive
        ? buildArtists(filteredIndexed, visibleAlbums)
        : allArtists,
    [isQueryOrFilterActive, filteredIndexed, visibleAlbums, allArtists],
  );

  const selectedAlbum =
    selectedAlbumId != null ? allAlbumsById.get(selectedAlbumId) ?? null : null;
  const selectedArtist =
    selectedArtistKey != null
      ? allArtistsByKey.get(selectedArtistKey) ?? null
      : null;
  const selectedPlaylist =
    selectedPlaylistId != null
      ? playlists.find((playlist) => playlist.id === selectedPlaylistId) ?? null
      : null;

  const inAlbumDetail = activeView === "albums" && selectedAlbum != null;
  const inArtistDetail = activeView === "artists" && selectedArtist != null;
  const inPlaylistDetail =
    activeView === "playlists" && selectedPlaylist != null;
  const inDetailView = inAlbumDetail || inArtistDetail || inPlaylistDetail;

  const playlistTracks = useMemo(
    () =>
      activePlaylistTrackIds
        .map((trackId) => trackById.get(trackId))
        .filter(Boolean),
    [activePlaylistTrackIds, trackById],
  );

  const queueItems = useMemo(
    () =>
      activeQueueEntries.map((entry) => ({
        ...entry,
        track: trackById.get(entry.trackId) ?? null,
      })),
    [activeQueueEntries, trackById],
  );

  const currentQueueTrack = useMemo(() => {
    const entry = queueItems.find((item) => item.entryId === currentEntryId);
    return entry?.track ?? null;
  }, [queueItems, currentEntryId]);
  const activeTrack = useMemo(() => {
    if (!playerState.path) return null;
    return trackByPath.get(playerState.path) ?? currentQueueTrack ?? null;
  }, [playerState.path, trackByPath, currentQueueTrack]);
  const detailsTrack =
    detailsTrackId == null
      ? null
      : library.tracks.find((track) => track.id === detailsTrackId) ?? null;
  const deletePlaylistTarget =
    deletePlaylistId != null
      ? playlists.find((playlist) => playlist.id === deletePlaylistId) ?? null
      : null;

  const navCounts = useMemo(
    () => ({
      songs: library.tracks.length,
      albums: allAlbums.length,
      artists: allArtists.length,
    }),
    [library.tracks.length, allAlbums.length, allArtists.length],
  );

  const dialogOpen =
    playlistDialog != null ||
    deletePlaylistId != null ||
    playlistPickerTrack != null;
  const lyricsEnabled = nowPlayingMode === "lyrics";
  const activeTrackId = activeTrack?.id ?? null;
  const activeTrackIdRef = useRef(null);
  activeTrackIdRef.current = activeTrackId;
  const lyricsViewState = selectLyricsViewState({
    activeTrackId,
    lyricsState,
    enabled: lyricsEnabled,
  });
  const activeLyricsDocument = lyricsViewState.document;
  const activeLyricsLoading = lyricsViewState.loading;
  const activeLyricsError = lyricsViewState.error;

  useEffect(() => {
    if (!lyricsEnabled) return;
    if (activeTrackId == null) {
      lyricsRequestRef.current += 1;
      setLyricsState({
        trackId: null,
        loading: false,
        document: null,
        error: null,
      });
      return;
    }
    let cancelled = false;
    const requestId = lyricsRequestRef.current + 1;
    lyricsRequestRef.current = requestId;
    setLyricsState({
      trackId: activeTrackId,
      loading: true,
      document: null,
      error: null,
    });
    invoke("get_track_lyrics", { trackId: activeTrackId })
      .then((raw) => {
        if (
          !shouldApplyLyricsResponse({
            trackId: activeTrackId,
            requestId,
            currentRequestId: lyricsRequestRef.current,
            currentTrackId: activeTrackIdRef.current,
            cancelled,
          })
        ) {
          return;
        }
        setLyricsState({
          trackId: activeTrackId,
          loading: false,
          document: normalizeLyricsDocument(raw),
          error: null,
        });
      })
      .catch((err) => {
        if (
          !shouldApplyLyricsResponse({
            trackId: activeTrackId,
            requestId,
            currentRequestId: lyricsRequestRef.current,
            currentTrackId: activeTrackIdRef.current,
            cancelled,
          })
        ) {
          return;
        }
        setLyricsState({
          trackId: activeTrackId,
          loading: false,
          document: normalizeLyricsDocument(null),
          error: errorMessage(err),
        });
      });
    return () => {
      cancelled = true;
    };
  }, [lyricsEnabled, activeTrackId]);

  // Focus search input after exiting a detail view via Ctrl+F / Cmd+F.
  useEffect(() => {
    if (pendingSearchFocusRef.current && !inDetailView) {
      pendingSearchFocusRef.current = false;
      searchInputRef.current?.focus();
      searchInputRef.current?.select();
    }
  }, [inDetailView]);

  // Global keyboard shortcuts: Ctrl+F / Cmd+F focuses search; Escape closes
  // the queue / clears search when no modal dialog is open.
  useEffect(() => {
    function handleKeyDown(event) {
      if (dialogOpen) return;
      if (nowPlayingMode || diagnosticsOpen) {
        if (event.key === "Escape" && detailsTrackId == null) {
          event.preventDefault();
          if (nowPlayingMode && queueOpen) {
            setQueueOpen(false);
            return;
          }
          if (nowPlayingMode) setNowPlayingMode(null);
          else setDiagnosticsOpen(false);
        }
        return;
      }
      const isFind =
        (event.ctrlKey || event.metaKey) &&
        !event.altKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "f";

      if (isFind) {
        if (detailsTrackId != null) return;
        if (library.tracks.length === 0) return;
        event.preventDefault();
        if (inDetailView) {
          pendingSearchFocusRef.current = true;
          setSelectedAlbumId(null);
          setSelectedArtistKey(null);
          setSelectedPlaylistId(null);
          setAlbumBackTarget(null);
          setArtistBackTarget(null);
        } else {
          searchInputRef.current?.focus();
          searchInputRef.current?.select();
        }
        return;
      }

      if (event.key === "Escape") {
        if (detailsTrackId != null) return;
        if (queueOpen) {
          event.preventDefault();
          setQueueOpen(false);
          return;
        }
        const input = searchInputRef.current;
        const isSearchFocused = input && document.activeElement === input;
        if (isSearchFocused) {
          if (searchQuery) {
            event.preventDefault();
            setSearchQuery("");
          } else {
            input.blur();
          }
        } else if (searchQuery) {
          event.preventDefault();
          setSearchQuery("");
        }
      }
    }

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [
    detailsTrackId,
    diagnosticsOpen,
    dialogOpen,
    inDetailView,
    library.tracks.length,
    nowPlayingMode,
    queueOpen,
    searchQuery,
  ]);

  const handleSelectNav = useCallback((view) => {
    setActiveView(view);
    setSelectedAlbumId(null);
    setSelectedArtistKey(null);
    setSelectedPlaylistId(null);
    setAlbumBackTarget(null);
    setArtistBackTarget(null);
  }, []);

  const handleSelectPlaylist = useCallback((playlistId) => {
    setActiveView("playlists");
    setSelectedPlaylistId(playlistId);
    setSelectedAlbumId(null);
    setSelectedArtistKey(null);
    setAlbumBackTarget(null);
    setArtistBackTarget(null);
  }, []);

  const handleSelectSongTrack = useCallback(
    (track) => {
      if (!track?.path) return;
      setSelectedTrackId(track.id ?? null);
      playContext(sortedTracks, track.id ?? null);
    },
    [playContext, sortedTracks],
  );

  const handleSelectAlbumTrack = useCallback(
    (track) => {
      if (!track?.path || !selectedAlbum) return;
      setSelectedTrackId(track.id ?? null);
      playContext(selectedAlbum.tracks, track.id ?? null);
    },
    [playContext, selectedAlbum],
  );

  const handleSelectArtistTrack = useCallback(
    (track) => {
      if (!track?.path || !selectedArtist) return;
      setSelectedTrackId(track.id ?? null);
      playContext(selectedArtist.tracks, track.id ?? null);
    },
    [playContext, selectedArtist],
  );

  const handleSelectPlaylistTrack = useCallback(
    (track) => {
      if (!track?.path) return;
      setSelectedTrackId(track.id ?? null);
      playContext(playlistTracks, track.id ?? null);
    },
    [playContext, playlistTracks],
  );

  const handleShowDetails = useCallback((track) => {
    if (track?.id != null) {
      setSelectedTrackId(track.id);
      setDetailsTrackId(track.id);
    }
  }, []);

  const handleCloseDetails = useCallback(() => {
    setDetailsTrackId(null);
  }, []);

  const handleCloseQueue = useCallback(() => {
    setQueueOpen(false);
  }, []);

  const handleToggleQueue = useCallback(() => {
    setQueueOpen((open) => !open);
  }, []);

  const handleOpenNowPlaying = useCallback(() => {
    setNowPlayingMode(normalizePlayerViewMode("nowplaying"));
  }, []);

  const handleOpenLyrics = useCallback(() => {
    setNowPlayingMode(normalizePlayerViewMode("lyrics"));
  }, []);

  const handleChangeNowPlayingMode = useCallback((mode) => {
    setNowPlayingMode(normalizePlayerViewMode(mode));
  }, []);

  const handleCloseNowPlaying = useCallback(() => {
    setNowPlayingMode(null);
  }, []);

  const handleOpenDiagnostics = useCallback(() => {
    setDiagnosticsOpen(true);
  }, []);

  const handleCloseDiagnostics = useCallback(() => {
    setDiagnosticsOpen(false);
  }, []);

  const handleClosePlaylistDialog = useCallback(() => {
    setPlaylistDialog(null);
  }, []);

  const handleCloseDeleteDialog = useCallback(() => {
    setDeletePlaylistId(null);
  }, []);

  const handleClosePlaylistPicker = useCallback(() => {
    setPlaylistPickerTrack(null);
  }, []);

  const handleFilterChange = useCallback((key, value) => {
    setFilters((prev) => ({ ...prev, [key]: value }));
  }, []);

  const handleClearFilters = useCallback(() => {
    setFilters(EMPTY_FILTERS);
  }, []);

  const handleClearAllSearchAndFilters = useCallback(() => {
    setSearchQuery("");
    setFilters(EMPTY_FILTERS);
  }, []);

  const handleOpenAlbum = useCallback((albumId, fromArtistKey = null) => {
    setActiveView("albums");
    setSelectedAlbumId(albumId);
    setSelectedArtistKey(null);
    setSelectedPlaylistId(null);
    setAlbumBackTarget(
      fromArtistKey
        ? { view: "artists", artistKey: fromArtistKey }
        : { view: "albums" },
    );
  }, []);

  const handleOpenArtist = useCallback((artistKey, fromAlbumId = null) => {
    setActiveView("artists");
    setSelectedArtistKey(artistKey);
    setSelectedAlbumId(null);
    setSelectedPlaylistId(null);
    setArtistBackTarget(
      fromAlbumId
        ? { view: "albums", albumId: fromAlbumId }
        : { view: "artists" },
    );
  }, []);

  const handleBackFromAlbum = useCallback(() => {
    if (
      albumBackTarget?.view === "artists" &&
      albumBackTarget.artistKey &&
      allArtistsByKey.has(albumBackTarget.artistKey)
    ) {
      setActiveView("artists");
      setSelectedArtistKey(albumBackTarget.artistKey);
      setSelectedAlbumId(null);
      setAlbumBackTarget(null);
    } else {
      setSelectedAlbumId(null);
      setAlbumBackTarget(null);
    }
  }, [albumBackTarget, allArtistsByKey]);

  const handleBackFromArtist = useCallback(() => {
    if (
      artistBackTarget?.view === "albums" &&
      artistBackTarget.albumId &&
      allAlbumsById.has(artistBackTarget.albumId)
    ) {
      setActiveView("albums");
      setSelectedAlbumId(artistBackTarget.albumId);
      setSelectedArtistKey(null);
      setArtistBackTarget(null);
    } else {
      setSelectedArtistKey(null);
      setArtistBackTarget(null);
    }
  }, [artistBackTarget, allAlbumsById]);

  const albumArtistOpenHandler = useMemo(() => {
    if (!selectedAlbum || !allArtistsByKey.has(selectedAlbum.artistKey)) {
      return null;
    }
    return (artistKey) => handleOpenArtist(artistKey, selectedAlbum.id);
  }, [selectedAlbum, allArtistsByKey, handleOpenArtist]);

  const artistAlbumOpenHandler = useMemo(() => {
    if (!selectedArtist) return null;
    return (albumId) => handleOpenAlbum(albumId, selectedArtist.key);
  }, [selectedArtist, handleOpenAlbum]);

  const trackActions = useMemo(
    () => ({
      onPlayNow: (track) => {
        if (!track) return;
        setSelectedTrackId(track.id ?? null);
        playNow(track);
      },
      onPlayNext: (track) => {
        if (track) playNext(track);
      },
      onAddToQueue: (track) => {
        if (track) addToQueue(track);
      },
      onAddToPlaylist: (track) => {
        if (track) setPlaylistPickerTrack(track);
      },
    }),
    [addToQueue, playNext, playNow],
  );

  const handleCreatePlaylistRequest = useCallback(() => {
    setPlaylistDialog({ mode: "create" });
  }, []);

  const handlePlaylistDialogSubmit = useCallback(
    async (name) => {
      if (
        playlistDialog?.mode === "rename" &&
        playlistDialog.playlistId != null
      ) {
        const updated = await renamePlaylist(playlistDialog.playlistId, name);
        showToast(`Renamed playlist to "${updated.name}".`, "info");
      } else {
        const created = await createPlaylist(name);
        showToast(`Created playlist "${created.name}".`, "info");
        handleSelectPlaylist(created.id);
      }
    },
    [
      createPlaylist,
      handleSelectPlaylist,
      playlistDialog,
      renamePlaylist,
      showToast,
    ],
  );

  const handleRenamePlaylist = useCallback(() => {
    if (!selectedPlaylist) return;
    setPlaylistDialog({
      mode: "rename",
      playlistId: selectedPlaylist.id,
      initialName: selectedPlaylist.name,
    });
  }, [selectedPlaylist]);

  const handleDeletePlaylistRequest = useCallback(() => {
    if (selectedPlaylist) setDeletePlaylistId(selectedPlaylist.id);
  }, [selectedPlaylist]);

  const handleConfirmDeletePlaylist = useCallback(async () => {
    if (deletePlaylistId == null) return;
    const target = playlists.find(
      (playlist) => playlist.id === deletePlaylistId,
    );
    await deletePlaylist(deletePlaylistId);
    if (selectedPlaylistId === deletePlaylistId) {
      setSelectedPlaylistId(null);
      setActiveView("songs");
    }
    showToast(
      `Deleted playlist${target ? ` "${target.name}"` : ""}.`,
      "info",
    );
  }, [
    deletePlaylist,
    deletePlaylistId,
    playlists,
    selectedPlaylistId,
    showToast,
  ]);

  const handlePlayPlaylist = useCallback(() => {
    if (playlistTracks.length === 0) return;
    const first = playlistTracks[0];
    setSelectedTrackId(first.id ?? null);
    playContext(playlistTracks, first.id ?? null);
  }, [playContext, playlistTracks]);

  const handlePlaylistAddToQueue = useCallback(() => {
    if (playlistTracks.length === 0) return;
    addTracksToQueue(playlistTracks);
  }, [addTracksToQueue, playlistTracks]);

  const handleRemoveFromPlaylist = useCallback(
    async (track) => {
      if (!selectedPlaylist || !track) return;
      try {
        await removeTrackFromPlaylist(selectedPlaylist.id, track.id);
        showToast(
          `Removed "${trackTitle(track)}" from "${selectedPlaylist.name}".`,
          "info",
        );
      } catch (err) {
        showToast(errorMessage(err), "error");
      }
    },
    [removeTrackFromPlaylist, selectedPlaylist, showToast],
  );

  const playlistTrackActions = useMemo(
    () => ({
      ...trackActions,
      onRemoveFromPlaylist: handleRemoveFromPlaylist,
    }),
    [handleRemoveFromPlaylist, trackActions],
  );

  const handlePickerAddToPlaylist = useCallback(
    async (playlist) => {
      const track = playlistPickerTrack;
      if (!track || !playlist) return;
      await addTrackToPlaylist(playlist.id, track.id);
      showToast(
        `Added "${trackTitle(track)}" to "${playlist.name}".`,
        "info",
      );
    },
    [addTrackToPlaylist, playlistPickerTrack, showToast],
  );

  const handlePickerCreateAndAdd = useCallback(
    async (name) => {
      const track = playlistPickerTrack;
      if (!track) return;
      const created = await createPlaylist(name);
      await addTrackToPlaylist(created.id, track.id);
      showToast(
        `Created "${created.name}" and added "${trackTitle(track)}".`,
        "info",
      );
    },
    [addTrackToPlaylist, createPlaylist, playlistPickerTrack, showToast],
  );

  let resultSummary = "";
  if (activeView === "songs") {
    resultSummary = isQueryOrFilterActive
      ? `${sortedTracks.length} of ${pluralize(library.tracks.length, "track", "tracks")}`
      : pluralize(library.tracks.length, "track", "tracks");
  } else if (activeView === "albums") {
    resultSummary = isQueryOrFilterActive
      ? `${visibleAlbums.length} of ${pluralize(allAlbums.length, "album", "albums")}`
      : pluralize(allAlbums.length, "album", "albums");
  } else if (activeView === "artists") {
    resultSummary = isQueryOrFilterActive
      ? `${visibleArtists.length} of ${pluralize(allArtists.length, "artist", "artists")}`
      : pluralize(allArtists.length, "artist", "artists");
  }

  const pageTitle = inAlbumDetail
    ? selectedAlbum.title
    : inArtistDetail
      ? selectedArtist.name
      : inPlaylistDetail
        ? selectedPlaylist.name
        : VIEW_TITLES[activeView];

  const albumBackLabel =
    albumBackTarget?.view === "artists" &&
    albumBackTarget.artistKey &&
    allArtistsByKey.has(albumBackTarget.artistKey)
      ? `Back to ${allArtistsByKey.get(albumBackTarget.artistKey).name}`
      : "Back to Albums";

  const artistBackLabel =
    artistBackTarget?.view === "albums" &&
    artistBackTarget.albumId &&
    allAlbumsById.has(artistBackTarget.albumId)
      ? `Back to ${allAlbumsById.get(artistBackTarget.albumId).title}`
      : "Back to Artists";

  function renderEmptySearchState(kindLabel) {
    const trimmedQuery = searchQuery.trim();
    return (
      <div className="library-empty-state" role="status">
        <p className="library-empty-title">
          {trimmedQuery
            ? `No ${kindLabel} matching “${trimmedQuery}”`
            : `No ${kindLabel} match the active filters`}
        </p>
        <p className="library-empty-subtitle">
          Try a different search term or adjust your format, artist, album, or
          genre filters.
        </p>
        <div className="library-empty-actions">
          {searchQuery && (
            <button
              type="button"
              className="library-button"
              onClick={() => setSearchQuery("")}
            >
              Clear search
            </button>
          )}
          {filtersActive && (
            <button
              type="button"
              className="library-button"
              onClick={handleClearFilters}
            >
              Clear filters
            </button>
          )}
          {searchQuery && filtersActive && (
            <button
              type="button"
              className="library-button library-button-primary"
              onClick={handleClearAllSearchAndFilters}
            >
              Reset all
            </button>
          )}
        </div>
      </div>
    );
  }

  function renderContent() {
    if (library.isLoading) {
      return <div className="library-empty">Loading library…</div>;
    }

    if (inPlaylistDetail) {
      return (
        <div className="view-content" key={`playlist:${selectedPlaylist.id}`}>
          <PlaylistDetails
            playlist={selectedPlaylist}
            tracks={playlistTracks}
            activeTrackPath={playerState.path}
            isPlaying={isPlaying}
            selectedTrackId={selectedTrackId}
            trackActions={playlistTrackActions}
            onPlay={handlePlayPlaylist}
            onAddToQueue={handlePlaylistAddToQueue}
            onRename={handleRenamePlaylist}
            onDelete={handleDeletePlaylistRequest}
            onSelectTrack={handleSelectPlaylistTrack}
            onShowDetails={handleShowDetails}
          />
        </div>
      );
    }

    if (inAlbumDetail) {
      return (
        <div className="view-content" key={`album:${selectedAlbum.id}`}>
          <AlbumDetails
            album={selectedAlbum}
            activeTrackPath={playerState.path}
            isPlaying={isPlaying}
            selectedTrackId={selectedTrackId}
            backLabel={albumBackLabel}
            onBack={handleBackFromAlbum}
            onOpenArtist={albumArtistOpenHandler}
            trackActions={trackActions}
            onSelectTrack={handleSelectAlbumTrack}
            onShowDetails={handleShowDetails}
          />
        </div>
      );
    }

    if (inArtistDetail) {
      return (
        <div className="view-content" key={`artist:${selectedArtist.key}`}>
          <ArtistDetails
            artist={selectedArtist}
            activeTrackPath={playerState.path}
            isPlaying={isPlaying}
            selectedTrackId={selectedTrackId}
            backLabel={artistBackLabel}
            onBack={handleBackFromArtist}
            onOpenAlbum={artistAlbumOpenHandler}
            trackActions={trackActions}
            onSelectTrack={handleSelectArtistTrack}
            onShowDetails={handleShowDetails}
          />
        </div>
      );
    }

    if (activeView === "playlists") {
      return (
        <div className="view-content" key="playlists">
          <div className="library-empty-state">
            <p className="library-empty-title">
              {selectedPlaylistId != null && playlistsLoading
                ? "Loading playlist…"
                : "No playlist selected"}
            </p>
            <p className="library-empty-subtitle">
              Choose a playlist from the sidebar or create a new one.
            </p>
            <div className="library-empty-actions">
              <button
                type="button"
                className="library-button library-button-primary"
                onClick={handleCreatePlaylistRequest}
              >
                New playlist
              </button>
            </div>
          </div>
        </div>
      );
    }

    if (library.tracks.length === 0) {
      return (
        <div className="library-empty">
          {isScanning
            ? "Scanning for FLAC and WAV files…"
            : hasFolders
              ? "No FLAC or WAV tracks indexed yet. Use Rescan after adding files, or remove this folder."
              : "Add a music folder to build your library. FLAC and WAV files are found automatically."}
        </div>
      );
    }

    if (activeView === "albums") {
      return (
        <div className="view-content" key="albums">
          {visibleAlbums.length === 0 ? (
            renderEmptySearchState("albums")
          ) : (
            <AlbumsView
              albums={visibleAlbums}
              activeTrackPath={playerState.path}
              onOpenAlbum={handleOpenAlbum}
            />
          )}
        </div>
      );
    }

    if (activeView === "artists") {
      return (
        <div className="view-content" key="artists">
          {visibleArtists.length === 0 ? (
            renderEmptySearchState("artists")
          ) : (
            <ArtistsView
              artists={visibleArtists}
              activeTrackPath={playerState.path}
              onOpenArtist={handleOpenArtist}
            />
          )}
        </div>
      );
    }

    return (
      <div className="view-content" key="songs">
        {sortedTracks.length === 0 ? (
          renderEmptySearchState("tracks")
        ) : (
          <TrackList
            tracks={sortedTracks}
            activeTrackPath={playerState.path}
            isPlaying={isPlaying}
            selectedTrackId={selectedTrackId}
            sort={sort}
            onSortChange={setSort}
            trackActions={trackActions}
            onSelect={handleSelectSongTrack}
            onShowDetails={handleShowDetails}
          />
        )}
      </div>
    );
  }

  const showLibraryControls =
    !library.isLoading &&
    library.tracks.length > 0 &&
    !inDetailView &&
    activeView !== "playlists";

  const queuePanel = queueOpen ? (
    <QueuePanel
      entries={queueItems}
      currentEntryId={currentEntryId}
      isPlaying={isPlaying}
      upcomingCount={upcomingCount}
      onClose={handleCloseQueue}
      onPlayEntry={playQueueEntry}
      onRemoveEntry={removeFromQueue}
      onClearQueue={clearQueue}
      onReorder={reorderQueue}
      onMove={moveQueueEntry}
    />
  ) : null;

  return (
    <div className="app">
      <Sidebar
        activeView={activeView}
        counts={navCounts}
        playlists={playlists}
        activePlaylistId={selectedPlaylistId}
        onSelect={handleSelectNav}
        onSelectPlaylist={handleSelectPlaylist}
        onCreatePlaylist={handleCreatePlaylistRequest}
      />
      <main className="main">
        <div className="main-scroll">
          <TopBar
            title={pageTitle}
            onOpenDiagnostics={handleOpenDiagnostics}
          />
          <LibraryToolbar
            folders={library.folders}
            action={library.action}
            progress={library.progress}
            report={library.report}
            error={library.error}
            onAddFolder={library.addFolders}
            onRescan={library.rescan}
            onRemoveFolder={library.removeFolder}
          />
          {showLibraryControls && (
            <LibraryControls
              searchInputRef={searchInputRef}
              query={searchQuery}
              onQueryChange={setSearchQuery}
              filters={filters}
              onFilterChange={handleFilterChange}
              onClearFilters={handleClearFilters}
              filterOptions={filterOptions}
              sort={sort}
              onSortChange={setSort}
              showSort={activeView === "songs"}
              resultSummary={resultSummary}
            />
          )}
          {renderContent()}
        </div>
        {queueOpen && !nowPlayingMode && queuePanel}
      </main>
      <PlayerBar
        playerState={playerState}
        activeTrack={activeTrack}
        error={playerError}
        audioError={playerAudioError}
        onRetry={retryPlayback}
        isLoading={isPlayerLoading}
        shuffle={shuffle}
        repeatMode={repeatMode}
        queueOpen={queueOpen}
        queueCount={queueCount}
        upcomingCount={upcomingCount}
        canNext={canNext}
        canPrevious={canPrevious}
        onTogglePlay={togglePlay}
        onSeek={seek}
        onSetVolume={setVolume}
        onPrevious={playPreviousTrack}
        onNext={playNextTrack}
        onToggleShuffle={toggleShuffle}
        onCycleRepeat={cycleRepeat}
        onToggleQueue={handleToggleQueue}
        onOpenNowPlaying={handleOpenNowPlaying}
        onOpenLyrics={handleOpenLyrics}
      />
      {nowPlayingMode && (
        <NowPlayingView
          mode={nowPlayingMode}
          onModeChange={handleChangeNowPlayingMode}
          onClose={handleCloseNowPlaying}
          playerState={playerState}
          activeTrack={activeTrack}
          error={playerError}
          audioError={playerAudioError}
          onRetry={retryPlayback}
          isLoading={isPlayerLoading}
          shuffle={shuffle}
          repeatMode={repeatMode}
          queueOpen={queueOpen}
          queueCount={queueCount}
          upcomingCount={upcomingCount}
          canNext={canNext}
          canPrevious={canPrevious}
          onTogglePlay={togglePlay}
          onSeek={seek}
          onSetVolume={setVolume}
          onPrevious={playPreviousTrack}
          onNext={playNextTrack}
          onToggleShuffle={toggleShuffle}
          onCycleRepeat={cycleRepeat}
          onToggleQueue={handleToggleQueue}
          onShowDetails={handleShowDetails}
          lyricsDocument={activeLyricsDocument}
          lyricsLoading={activeLyricsLoading}
          lyricsError={activeLyricsError}
          queuePanel={queuePanel}
        />
      )}
      {detailsTrack && (
        <TrackDetails track={detailsTrack} onClose={handleCloseDetails} />
      )}
      {diagnosticsOpen && (
        <DiagnosticsPanel
          onClose={handleCloseDiagnostics}
          audioError={playerAudioError}
          playerState={playerState}
          activeTrack={activeTrack}
          currentEntryId={currentEntryId}
          queueCount={queueCount}
          shuffle={shuffle}
          repeatMode={repeatMode}
        />
      )}
      {playlistDialog && (
        <PlaylistDialog
          title={
            playlistDialog.mode === "rename"
              ? "Rename Playlist"
              : "New Playlist"
          }
          initialName={playlistDialog.initialName || ""}
          submitLabel={playlistDialog.mode === "rename" ? "Rename" : "Create"}
          onSubmit={handlePlaylistDialogSubmit}
          onClose={handleClosePlaylistDialog}
        />
      )}
      {deletePlaylistId != null && (
        <ConfirmDialog
          title="Delete playlist?"
          message={`This removes the playlist${
            deletePlaylistTarget ? ` "${deletePlaylistTarget.name}"` : ""
          }. Your music files and library tracks are not affected.`}
          confirmLabel="Delete playlist"
          danger
          onConfirm={handleConfirmDeletePlaylist}
          onClose={handleCloseDeleteDialog}
        />
      )}
      {playlistPickerTrack && (
        <PlaylistPickerDialog
          track={playlistPickerTrack}
          playlists={playlists}
          onAddToPlaylist={handlePickerAddToPlaylist}
          onCreateAndAdd={handlePickerCreateAndAdd}
          onClose={handleClosePlaylistPicker}
        />
      )}
      <Toast toast={toast.toast} onDismiss={dismissToast} />
    </div>
  );
}

export default App;
