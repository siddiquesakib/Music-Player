import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import Sidebar from "./components/Sidebar";
import TopBar from "./components/TopBar";
import TrackList from "./components/TrackList";
import TrackSelectionBar from "./components/TrackSelectionBar";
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
import LyricsEditor from "./components/LyricsEditor";
import SettingsPanel from "./components/SettingsPanel";
import Toast from "./components/Toast";
import {
  clampSyncOffset,
  documentToEditableText,
  hasLyrics,
  lyricsSourceIndicator,
  normalizeLyricsDocument,
  selectLyricsViewState,
  shouldApplyLyricsResponse,
} from "./lyricsUtils";
import {
  DEFAULT_APP_SETTINGS,
  normalizeAppSettings,
  settingCommandValue,
  updateSettingsFromKey,
} from "./settingsUtils";
import {
  SEEK_STEP_MS,
  VOLUME_STEP,
  clampSeekStep,
  clampVolumeStep,
  resolveShortcutCommand,
  toggleMuteVolume,
} from "./keyboardShortcuts";
import { normalizePlayerViewMode } from "./playbackUiUtils";
import {
  centeredScrollTop,
  getActiveTrackVisibility,
} from "./activeTrackScroll";
import {
  nextFocusedTrackId,
  playlistTracksForContextAction,
  pruneSelectedIds,
  removeIdsFromSelection,
  selectAllTrackIds,
  toggleAllTrackSelection,
  toggleSelectedId,
} from "./selectionUtils";
import {
  INITIAL_NAVIGATION_ENTRY,
  canGoBack as canNavigateBack,
  canGoForward as canNavigateForward,
  createNavigationState,
  currentNavigationEntry,
  navigationDestinationsEqual,
  navigationReducer,
  normalizeNavigationEntry,
  previousNavigationEntry,
} from "./navigationUtils";
import { usePlaybackController } from "./hooks/usePlaybackController";
import { useMusicLibrary } from "./hooks/useMusicLibrary";
import { usePlaylists } from "./hooks/usePlaylists";
import { useToast } from "./hooks/useToast";
import { trackTitle } from "./trackFormat";
import {
  DEFAULT_SORT,
  EMPTY_FILTERS,
  albumIdForTrack,
  artistKeyForTrack,
  buildAlbums,
  buildArtists,
  deriveFilterOptions,
  filterIndexedTracks,
  hasActiveFilters,
  indexTracks,
  normalizeText,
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
  const [navigationState, dispatchNavigation] = useReducer(
    navigationReducer,
    INITIAL_NAVIGATION_ENTRY,
    createNavigationState,
  );
  const navigationEntry = currentNavigationEntry(navigationState);
  const {
    activeView,
    selectedAlbumId,
    selectedArtistKey,
    selectedPlaylistId,
    albumBackTarget,
    artistBackTarget,
  } = navigationEntry;
  const historyCanGoBack = canNavigateBack(navigationState);
  const historyCanGoForward = canNavigateForward(navigationState);
  const [searchQuery, setSearchQuery] = useState("");
  const [filters, setFilters] = useState(EMPTY_FILTERS);
  const [sort, setSort] = useState(DEFAULT_SORT);
  const [selectedTrackId, setSelectedTrackId] = useState(null);
  const [selectedTrackIds, setSelectedTrackIds] = useState([]);
  const [revealActiveTrackRequest, setRevealActiveTrackRequest] = useState(0);
  const [detailsTrackId, setDetailsTrackId] = useState(null);
  const [queueOpen, setQueueOpen] = useState(false);
  const [playlistDialog, setPlaylistDialog] = useState(null);
  const [deletePlaylistId, setDeletePlaylistId] = useState(null);
  const [playlistPickerTracks, setPlaylistPickerTracks] = useState(null);
  const [nowPlayingMode, setNowPlayingMode] = useState(null);
  const [diagnosticsOpen, setDiagnosticsOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [appSettings, setAppSettings] = useState(DEFAULT_APP_SETTINGS);
  const [lyricsEditor, setLyricsEditor] = useState(null);
  const [lyricsRemoveTrack, setLyricsRemoveTrack] = useState(null);
  const [lyricsSyncBusy, setLyricsSyncBusy] = useState(false);
  const [clearQueueConfirmOpen, setClearQueueConfirmOpen] = useState(false);
  const [removeFolderTarget, setRemoveFolderTarget] = useState(null);
  const [restoreBackupInfo, setRestoreBackupInfo] = useState(null);
  const [restoreComplete, setRestoreComplete] = useState(null);
  const [detailsAvailability, setDetailsAvailability] = useState({
    trackId: null,
    loading: false,
    available: null,
  });
  const [lyricsState, setLyricsState] = useState({
    trackId: null,
    loading: false,
    document: null,
    error: null,
  });
  const [detailsLyrics, setDetailsLyrics] = useState({
    trackId: null,
    loading: false,
    document: null,
    diagnostics: null,
    error: null,
  });

  const searchInputRef = useRef(null);
  const mainScrollRef = useRef(null);
  const pendingSearchFocusRef = useRef(false);
  const lyricsRequestRef = useRef(0);
  const detailsLyricsRequestRef = useRef(0);
  const detailsAvailabilityRequestRef = useRef(0);
  const muteRestoreRef = useRef(100);
  const keyboardRef = useRef({});

  const toast = useToast();
  const showToast = toast.show;
  const dismissToast = toast.dismiss;
  const library = useMusicLibrary();
  // Active tracks drive library browsing; offline tracks (preserved after a
  // folder is removed) remain available to playlists, queue restoration, track
  // details, and lyrics. Both sets share stable SQLite track IDs.
  const allTracks = useMemo(() => {
    const seen = new Set();
    const combined = [];
    for (const track of [...library.tracks, ...library.offlineTracks]) {
      if (track?.id == null || seen.has(track.id)) continue;
      seen.add(track.id);
      combined.push(track);
    }
    return combined;
  }, [library.tracks, library.offlineTracks]);
  const player = usePlaybackController({
    libraryTracks: allTracks,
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
    stop: stopPlayback,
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
    addTracksToPlaylists,
    removeTrackFromPlaylist,
  } = usePlaylists({
    libraryTracks: allTracks,
    libraryReady: library.loaded && !library.isLoading,
    activePlaylistId: selectedPlaylistId,
    notify: showToast,
  });

  const hasFolders = library.folders.length > 0;
  const isScanning = library.action === "scanning";

  const trackById = useMemo(
    () => new Map(allTracks.map((track) => [track.id, track])),
    [allTracks],
  );
  const trackByPath = useMemo(
    () => new Map(allTracks.map((track) => [track.path, track])),
    [allTracks],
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

  const selectableTracks = useMemo(() => {
    if (inPlaylistDetail) return playlistTracks;
    if (inAlbumDetail) return selectedAlbum?.tracks ?? [];
    if (inArtistDetail) return selectedArtist?.tracks ?? [];
    if (activeView === "songs") return sortedTracks;
    return [];
  }, [
    activeView,
    inAlbumDetail,
    inArtistDetail,
    inPlaylistDetail,
    playlistTracks,
    selectedAlbum,
    selectedArtist,
    sortedTracks,
  ]);
  const selectedTrackIdSet = useMemo(
    () => new Set(selectedTrackIds),
    [selectedTrackIds],
  );
  const selectedTracks = useMemo(
    () => selectableTracks.filter((track) => selectedTrackIdSet.has(track.id)),
    [selectableTracks, selectedTrackIdSet],
  );
  const selectionAllSelected =
    selectableTracks.length > 0 &&
    selectedTracks.length === selectableTracks.length;
  const selectionSomeSelected =
    selectedTracks.length > 0 && !selectionAllSelected;

  useEffect(() => {
    setSelectedTrackIds((previous) =>
      pruneSelectedIds(previous, selectableTracks),
    );
  }, [selectableTracks]);

  useEffect(() => {
    if (selectedTrackId == null) return;
    if (!selectableTracks.some((track) => track.id === selectedTrackId)) {
      setSelectedTrackId(null);
    }
  }, [selectableTracks, selectedTrackId]);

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
  const isAllSongsView = activeView === "songs" && !inDetailView;
  const activeTrackVisibility = useMemo(
    () =>
      getActiveTrackVisibility({
        activeTrack,
        activeTrackPath: playerState.path,
        visibleTracks: sortedTracks,
        libraryLoaded: library.loaded,
      }),
    [activeTrack, library.loaded, playerState.path, sortedTracks],
  );

  useLayoutEffect(() => {
    if (!isAllSongsView || activeTrackVisibility !== "visible") return;
    const scroller = mainScrollRef.current;
    const trackId = activeTrack?.id;
    if (!scroller || trackId == null) return;
    const row = scroller.querySelector(
      `.track-row[data-track-id="${String(trackId).replace(/"/g, '\\"')}"]`,
    );
    if (!row) return;
    const rowRect = row.getBoundingClientRect();
    const containerRect = scroller.getBoundingClientRect();
    const target = centeredScrollTop({
      rowTop: rowRect.top,
      rowHeight: rowRect.height,
      containerTop: containerRect.top,
      scrollTop: scroller.scrollTop,
      containerHeight: scroller.clientHeight,
      scrollHeight: scroller.scrollHeight,
    });
    if (Math.abs(scroller.scrollTop - target) > 2) {
      scroller.scrollTop = target;
    }
  }, [
    activeTrack?.id,
    activeTrackVisibility,
    isAllSongsView,
    playerState.path,
    revealActiveTrackRequest,
  ]);
  const detailsTrack =
    detailsTrackId == null
      ? null
      : allTracks.find((track) => track.id === detailsTrackId) ?? null;
  const detailsLyricsForTrack =
    detailsTrack == null
      ? null
      : detailsLyrics.trackId === detailsTrack.id
        ? detailsLyrics
        : {
            trackId: detailsTrack.id,
            loading: true,
            document: null,
            diagnostics: null,
            error: null,
          };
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
    playlistPickerTracks != null ||
    settingsOpen ||
    lyricsEditor != null ||
    lyricsRemoveTrack != null ||
    clearQueueConfirmOpen ||
    removeFolderTarget != null ||
    restoreBackupInfo != null ||
    restoreComplete != null;
  const lyricsEnabled = nowPlayingMode === "lyrics";
  const lyricsRequested = lyricsEnabled || settingsOpen;
  const activeTrackId = activeTrack?.id ?? null;
  const activeTrackIdRef = useRef(null);
  activeTrackIdRef.current = activeTrackId;
  const lyricsViewState = selectLyricsViewState({
    activeTrackId,
    lyricsState,
    enabled: lyricsRequested,
  });
  const activeLyricsDocument = lyricsViewState.document;
  const activeLyricsLoading = lyricsViewState.loading;
  const activeLyricsError = lyricsViewState.error;

  useEffect(() => {
    if (!lyricsRequested) return;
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
  }, [lyricsRequested, activeTrackId]);

  useEffect(() => {
    let cancelled = false;
    invoke("get_app_settings")
      .then(async (raw) => {
        const normalized = normalizeAppSettings(raw);
        if (cancelled) return;
        setAppSettings(normalized);
        if (!normalized.outputDeviceId) return;
        try {
          const snapshot = await invoke("player_list_output_devices");
          if (cancelled || !snapshot) return;
          if (
            snapshot.selectedDeviceAvailable === false ||
            snapshot.fallbackReason
          ) {
            showToast(
              snapshot.fallbackReason ||
                "The selected audio output device is unavailable; the system default will be used.",
              "info",
            );
          }
        } catch {
          // Device enumeration can fail on backends without a host; the
          // Output diagnostics and Settings panel surface that on demand.
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [showToast]);

  useEffect(() => {
    let cancelled = false;
    const scale = (Number(appSettings.uiScale) || 100) / 100;
    invoke("apply_ui_scale", { scale }).catch((err) => {
      if (!cancelled) {
        showToast(`Could not apply interface scale: ${errorMessage(err)}`, "error");
      }
    });
    return () => {
      cancelled = true;
    };
  }, [appSettings.uiScale, showToast]);

  useEffect(() => {
    if (detailsTrackId == null) {
      detailsLyricsRequestRef.current += 1;
      setDetailsLyrics({
        trackId: null,
        loading: false,
        document: null,
        diagnostics: null,
        error: null,
      });
      return;
    }
    let cancelled = false;
    const requestId = detailsLyricsRequestRef.current + 1;
    detailsLyricsRequestRef.current = requestId;
    setDetailsLyrics({
      trackId: detailsTrackId,
      loading: true,
      document: null,
      diagnostics: null,
      error: null,
    });
    Promise.all([
      invoke("get_track_lyrics", { trackId: detailsTrackId }),
      invoke("get_track_lyrics_diagnostics", { trackId: detailsTrackId }),
    ])
      .then(([rawDocument, rawDiagnostics]) => {
        if (cancelled || requestId !== detailsLyricsRequestRef.current) return;
        setDetailsLyrics({
          trackId: detailsTrackId,
          loading: false,
          document: normalizeLyricsDocument(rawDocument),
          diagnostics:
            rawDiagnostics && typeof rawDiagnostics === "object"
              ? rawDiagnostics
              : null,
          error: null,
        });
      })
      .catch((err) => {
        if (cancelled || requestId !== detailsLyricsRequestRef.current) return;
        setDetailsLyrics({
          trackId: detailsTrackId,
          loading: false,
          document: normalizeLyricsDocument(null),
          diagnostics: null,
          error: errorMessage(err),
        });
      });
    return () => {
      cancelled = true;
    };
  }, [detailsTrackId]);

  useEffect(() => {
    if (detailsTrackId == null) {
      detailsAvailabilityRequestRef.current += 1;
      setDetailsAvailability({ trackId: null, loading: false, available: null });
      return;
    }
    let cancelled = false;
    const requestId = detailsAvailabilityRequestRef.current + 1;
    detailsAvailabilityRequestRef.current = requestId;
    setDetailsAvailability({
      trackId: detailsTrackId,
      loading: true,
      available: null,
    });
    invoke("check_track_available", { trackId: detailsTrackId })
      .then((available) => {
        if (cancelled || requestId !== detailsAvailabilityRequestRef.current) return;
        setDetailsAvailability({
          trackId: detailsTrackId,
          loading: false,
          available: Boolean(available),
        });
      })
      .catch(() => {
        if (cancelled || requestId !== detailsAvailabilityRequestRef.current) return;
        setDetailsAvailability({
          trackId: detailsTrackId,
          loading: false,
          available: null,
        });
      });
    return () => {
      cancelled = true;
    };
  }, [detailsTrackId]);

  const loadLyricsForTrack = useCallback(
    async (trackId, { clear = false } = {}) => {
      if (trackId == null || activeTrackIdRef.current !== trackId) return;
      const requestId = lyricsRequestRef.current + 1;
      lyricsRequestRef.current = requestId;
      if (clear) {
        setLyricsState({
          trackId,
          loading: true,
          document: null,
          error: null,
        });
      }
      try {
        const raw = await invoke("get_track_lyrics", { trackId });
        if (
          !shouldApplyLyricsResponse({
            trackId,
            requestId,
            currentRequestId: lyricsRequestRef.current,
            currentTrackId: activeTrackIdRef.current,
          })
        ) {
          return;
        }
        setLyricsState({
          trackId,
          loading: false,
          document: normalizeLyricsDocument(raw),
          error: null,
        });
      } catch (err) {
        if (
          !shouldApplyLyricsResponse({
            trackId,
            requestId,
            currentRequestId: lyricsRequestRef.current,
            currentTrackId: activeTrackIdRef.current,
          })
        ) {
          return;
        }
        setLyricsState({
          trackId,
          loading: false,
          document: normalizeLyricsDocument(null),
          error: errorMessage(err),
        });
      }
    },
    [],
  );

  // Focus search input after exiting a detail view via Ctrl+F / Cmd+F.
  useEffect(() => {
    if (pendingSearchFocusRef.current && !inDetailView) {
      pendingSearchFocusRef.current = false;
      searchInputRef.current?.focus();
      searchInputRef.current?.select();
    }
  }, [inDetailView]);

  const keyboardTrackList = useMemo(() => {
    if (detailsTrackId != null || nowPlayingMode || diagnosticsOpen) return null;
    if (inAlbumDetail) return selectedAlbum?.tracks ?? [];
    if (inArtistDetail) return selectedArtist?.tracks ?? [];
    if (inPlaylistDetail) return playlistTracks;
    if (activeView === "songs") return sortedTracks;
    return null;
  }, [
    activeView,
    detailsTrackId,
    diagnosticsOpen,
    inAlbumDetail,
    inArtistDetail,
    inPlaylistDetail,
    nowPlayingMode,
    playlistTracks,
    selectedAlbum,
    selectedArtist,
    sortedTracks,
  ]);

  const navigateTo = useCallback((entry) => {
    dispatchNavigation({ type: "navigate", entry });
    setSelectedTrackId(null);
  }, []);

  const replaceNavigation = useCallback((entry) => {
    dispatchNavigation({ type: "replace", entry });
    setSelectedTrackId(null);
  }, []);

  const goBackTo = useCallback(
    (entry) => {
      const target = normalizeNavigationEntry(entry);
      const previous = previousNavigationEntry(navigationState);
      if (previous && navigationDestinationsEqual(previous, target)) {
        dispatchNavigation({ type: "back" });
      } else {
        dispatchNavigation({ type: "navigate", entry: target });
      }
      setSelectedTrackId(null);
    },
    [navigationState],
  );

  const handleHistoryBack = useCallback(() => {
    if (!historyCanGoBack) return;
    dispatchNavigation({ type: "back" });
    setSelectedTrackId(null);
  }, [historyCanGoBack]);

  const handleHistoryForward = useCallback(() => {
    if (!historyCanGoForward) return;
    dispatchNavigation({ type: "forward" });
    setSelectedTrackId(null);
  }, [historyCanGoForward]);

  const handleSelectNav = useCallback(
    (view) => {
      navigateTo({ activeView: view });
    },
    [navigateTo],
  );

  const handleSelectPlaylist = useCallback(
    (playlistId) => {
      navigateTo({ activeView: "playlists", selectedPlaylistId: playlistId });
    },
    [navigateTo],
  );

  const handleFocusTrack = useCallback((track) => {
    if (track?.id == null) return;
    setSelectedTrackId(track.id);
  }, []);

  const handlePlaySongTrack = useCallback(
    (track) => {
      if (!track?.path) return;
      setSelectedTrackId(track.id ?? null);
      playContext(sortedTracks, track.id ?? null);
    },
    [playContext, sortedTracks],
  );

  const handlePlayAlbumTrack = useCallback(
    (track) => {
      if (!track?.path || !selectedAlbum) return;
      setSelectedTrackId(track.id ?? null);
      playContext(selectedAlbum.tracks, track.id ?? null);
    },
    [playContext, selectedAlbum],
  );

  const handlePlayArtistTrack = useCallback(
    (track) => {
      if (!track?.path || !selectedArtist) return;
      setSelectedTrackId(track.id ?? null);
      playContext(selectedArtist.tracks, track.id ?? null);
    },
    [playContext, selectedArtist],
  );

  const handlePlayPlaylistTrack = useCallback(
    (track) => {
      if (!track?.path) return;
      setSelectedTrackId(track.id ?? null);
      playContext(playlistTracks, track.id ?? null);
    },
    [playContext, playlistTracks],
  );

  const handlePlayFocusedTrack = useCallback(() => {
    if (selectedTrackId == null || !keyboardTrackList) return false;
    const track = keyboardTrackList.find(
      (candidate) => candidate.id === selectedTrackId,
    );
    if (!track?.path) return false;
    if (inPlaylistDetail) {
      playContext(playlistTracks, track.id ?? null);
    } else if (inAlbumDetail) {
      playContext(selectedAlbum.tracks, track.id ?? null);
    } else if (inArtistDetail) {
      playContext(selectedArtist.tracks, track.id ?? null);
    } else if (activeView === "songs") {
      playContext(sortedTracks, track.id ?? null);
    } else {
      return false;
    }
    return true;
  }, [
    activeView,
    inAlbumDetail,
    inArtistDetail,
    inPlaylistDetail,
    keyboardTrackList,
    playContext,
    playlistTracks,
    selectedAlbum,
    selectedArtist,
    selectedTrackId,
    sortedTracks,
  ]);

  const handleShowDetails = useCallback((track) => {
    if (track?.id != null) {
      setSelectedTrackId(track.id);
      setDetailsTrackId(track.id);
    }
  }, []);

  const handleToggleTrackSelection = useCallback((track) => {
    const id = typeof track === "object" ? track?.id : track;
    if (id == null) return;
    setSelectedTrackIds((previous) => toggleSelectedId(previous, id));
  }, []);

  const handleSelectAllTracks = useCallback(() => {
    setSelectedTrackIds(selectAllTrackIds(selectableTracks));
  }, [selectableTracks]);

  const handleClearTrackSelection = useCallback(() => {
    setSelectedTrackIds([]);
  }, []);

  const handleToggleSelectAllTracks = useCallback(() => {
    setSelectedTrackIds((previous) =>
      toggleAllTrackSelection(previous, selectableTracks),
    );
  }, [selectableTracks]);

  const handleAddSelectedToPlaylist = useCallback(() => {
    if (selectedTracks.length === 0) return;
    setPlaylistPickerTracks(selectedTracks);
  }, [selectedTracks]);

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

  const handleOpenSettings = useCallback(() => {
    setSettingsOpen(true);
  }, []);

  const handleCloseSettings = useCallback(() => {
    setSettingsOpen(false);
  }, []);

  const handleSaveSetting = useCallback(async (key, value) => {
    const commandValue = settingCommandValue(key, value);
    await invoke("save_app_setting", { key, value: commandValue });
    setAppSettings((previous) => updateSettingsFromKey(previous, key, value));
  }, []);

  const handleOutputDeviceChange = useCallback((deviceId) => {
    setAppSettings((previous) => ({
      ...previous,
      outputDeviceId: deviceId || null,
    }));
  }, []);

  const toggleMute = useCallback(() => {
    const next = toggleMuteVolume(playerState.volume, muteRestoreRef.current);
    muteRestoreRef.current = next.restoreVolume;
    void setVolume(next.volume);
  }, [playerState.volume, setVolume]);

  const handleAddAlbumToQueue = useCallback(() => {
    if (!selectedAlbum?.tracks?.length) return;
    addTracksToQueue(selectedAlbum.tracks);
    showToast(
      `Added ${pluralize(
        selectedAlbum.tracks.length,
        "track",
        "tracks",
      )} from “${selectedAlbum.title}” to the queue.`,
      "info",
    );
  }, [addTracksToQueue, selectedAlbum, showToast]);

  const handleAddArtistToQueue = useCallback(() => {
    if (!selectedArtist?.tracks?.length) return;
    addTracksToQueue(selectedArtist.tracks);
    showToast(
      `Added ${pluralize(
        selectedArtist.tracks.length,
        "track",
        "tracks",
      )} by ${selectedArtist.name} to the queue.`,
      "info",
    );
  }, [addTracksToQueue, selectedArtist, showToast]);

  const handleRequestClearQueue = useCallback(() => {
    if (queueCount > 0) setClearQueueConfirmOpen(true);
  }, [queueCount]);

  const handleConfirmClearQueue = useCallback(async () => {
    clearQueue();
    setClearQueueConfirmOpen(false);
    showToast("Play queue cleared.", "info");
  }, [clearQueue, showToast]);

  const handleRequestRemoveFolder = useCallback(
    (folderId) => {
      const folder = library.folders.find((item) => item.id === folderId);
      if (folder) setRemoveFolderTarget(folder);
    },
    [library.folders],
  );

  const handleConfirmRemoveFolder = useCallback(async () => {
    const target = removeFolderTarget;
    if (!target) return;
    const removed = await library.removeFolder(target.id);
    setRemoveFolderTarget(null);
    if (removed !== false) {
      showToast(
        "Folder removed from the library index. Music files were not deleted; playlists, queue entries, and local lyrics were preserved as offline records.",
        "info",
      );
    }
  }, [library, removeFolderTarget, showToast]);

  const handleCreateBackup = useCallback(async () => {
    const result = await invoke("create_app_backup");
    if (!result) return null;
    showToast(`Backup saved: ${result.fileName}`, "info");
    return result;
  }, [showToast]);

  const handleChooseRestoreBackup = useCallback(async () => {
    const info = await invoke("pick_app_backup");
    if (!info) return null;
    setSettingsOpen(false);
    setRestoreBackupInfo(info);
    return info;
  }, []);

  const handleConfirmRestoreBackup = useCallback(async () => {
    const info = restoreBackupInfo;
    if (!info) return;
    try {
      await stopPlayback();
    } catch {
      // Restoring application data can still proceed if stopping playback
      // reports that no track is active.
    }
    const result = await invoke("restore_app_backup", {
      backupPath: info.path,
    });
    setRestoreBackupInfo(null);
    setRestoreComplete(result);
  }, [restoreBackupInfo, stopPlayback]);

  const reloadAfterRestore = useCallback(() => {
    window.location.reload();
  }, []);

  const handleAdjustLyricsSync = useCallback(
    async (delta) => {
      const trackId = activeTrackIdRef.current;
      if (trackId == null) return;
      const currentOffset = Number(activeLyricsDocument?.syncOffsetMs) || 0;
      const nextOffset = clampSyncOffset(currentOffset + delta);
      setLyricsSyncBusy(true);
      try {
        await invoke("save_lyrics_sync_offset", {
          trackId,
          offsetMs: nextOffset,
        });
        await loadLyricsForTrack(trackId, { clear: false });
      } catch (err) {
        showToast(errorMessage(err), "error");
      } finally {
        setLyricsSyncBusy(false);
      }
    },
    [activeLyricsDocument, loadLyricsForTrack, showToast],
  );

  const handleResetLyricsSync = useCallback(async () => {
    const trackId = activeTrackIdRef.current;
    if (trackId == null) return;
    setLyricsSyncBusy(true);
    try {
      await invoke("save_lyrics_sync_offset", { trackId, offsetMs: 0 });
      await loadLyricsForTrack(trackId, { clear: false });
    } catch (err) {
      showToast(errorMessage(err), "error");
    } finally {
      setLyricsSyncBusy(false);
    }
  }, [loadLyricsForTrack, showToast]);

  const handleImportLyrics = useCallback(async () => {
    const trackId = activeTrackIdRef.current;
    if (trackId == null) return;
    try {
      const picked = await invoke("pick_lyrics_file");
      if (!picked) return;
      await invoke("save_user_lyrics", {
        trackId,
        text: picked.text,
        synchronized: Boolean(picked.synchronized),
        sourceFileName: picked.fileName,
      });
      await invoke("save_lyrics_sync_offset", { trackId, offsetMs: 0 });
      await loadLyricsForTrack(trackId, { clear: true });
      showToast(`Imported ${picked.fileName} as local lyrics.`, "info");
    } catch (err) {
      showToast(errorMessage(err), "error");
    }
  }, [loadLyricsForTrack, showToast]);

  const handleOpenLyricsEditor = useCallback(async () => {
    const trackId = activeTrackIdRef.current;
    if (trackId == null || !activeTrack) return;
    try {
      const record = await invoke("get_user_lyrics", { trackId });
      if (activeTrackIdRef.current !== trackId) return;
      if (record && typeof record.text === "string") {
        setLyricsEditor({
          trackId,
          track: activeTrack,
          initialText: record.text,
          initialSynchronized: Boolean(record.synchronized),
          sourceFileName: record.sourceFileName || null,
          sourceLabel: record.sourceFileName
            ? `Imported ${record.sourceFileName}`
            : "Saved local lyrics",
          createsManagedCopy: false,
          resetOffsetOnSave: false,
        });
        return;
      }
      const document = activeLyricsDocument;
      setLyricsEditor({
        trackId,
        track: activeTrack,
        initialText: documentToEditableText(document),
        initialSynchronized: Boolean(document?.synchronized),
        sourceFileName: null,
        sourceLabel:
          document && hasLyrics(document)
            ? lyricsSourceIndicator(document) || "Current local lyrics"
            : "New local lyrics",
        createsManagedCopy: Boolean(document && hasLyrics(document)),
        resetOffsetOnSave: true,
      });
    } catch (err) {
      showToast(errorMessage(err), "error");
    }
  }, [activeTrack, activeLyricsDocument, showToast]);

  const handleCloseLyricsEditor = useCallback(() => {
    setLyricsEditor(null);
  }, []);

  const handleSaveLyricsEditor = useCallback(
    async ({ text, synchronized }) => {
      const pending = lyricsEditor;
      if (!pending) return;
      await invoke("save_user_lyrics", {
        trackId: pending.trackId,
        text,
        synchronized,
        sourceFileName: pending.sourceFileName ?? null,
      });
      if (pending.resetOffsetOnSave) {
        await invoke("save_lyrics_sync_offset", {
          trackId: pending.trackId,
          offsetMs: 0,
        });
      }
      setLyricsEditor(null);
      if (activeTrackIdRef.current === pending.trackId) {
        await loadLyricsForTrack(pending.trackId, { clear: true });
      }
      showToast("Saved local lyrics for this track.", "info");
    },
    [lyricsEditor, loadLyricsForTrack, showToast],
  );

  const handleRequestRemoveLyrics = useCallback(() => {
    const trackId = activeTrackIdRef.current;
    if (trackId == null) return;
    setLyricsRemoveTrack({
      trackId,
      title: activeTrack ? trackTitle(activeTrack) : "this track",
    });
  }, [activeTrack]);

  const handleCloseRemoveLyrics = useCallback(() => {
    setLyricsRemoveTrack(null);
  }, []);

  const handleConfirmRemoveLyrics = useCallback(async () => {
    const pending = lyricsRemoveTrack;
    if (!pending) return;
    try {
      await invoke("delete_user_lyrics", { trackId: pending.trackId });
      await invoke("save_lyrics_sync_offset", {
        trackId: pending.trackId,
        offsetMs: 0,
      });
      setLyricsRemoveTrack(null);
      if (activeTrackIdRef.current === pending.trackId) {
        await loadLyricsForTrack(pending.trackId, { clear: true });
      }
      showToast("Removed imported lyrics.", "info");
    } catch (err) {
      showToast(errorMessage(err), "error");
    }
  }, [lyricsRemoveTrack, loadLyricsForTrack, showToast]);

  const handleClosePlaylistDialog = useCallback(() => {
    setPlaylistDialog(null);
  }, []);

  const handleCloseDeleteDialog = useCallback(() => {
    setDeletePlaylistId(null);
  }, []);

  const handleClosePlaylistPicker = useCallback(() => {
    setPlaylistPickerTracks(null);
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

  const handleRevealActiveTrack = useCallback(() => {
    setSearchQuery("");
    setFilters(EMPTY_FILTERS);
    setRevealActiveTrackRequest((value) => value + 1);
  }, []);

  const setAlbumDetail = useCallback(
    (albumId, backTarget = { view: "albums" }) => {
      navigateTo({
        activeView: "albums",
        selectedAlbumId: albumId,
        albumBackTarget: backTarget,
      });
    },
    [navigateTo],
  );

  const setArtistDetail = useCallback(
    (artistKey, backTarget = { view: "artists" }) => {
      navigateTo({
        activeView: "artists",
        selectedArtistKey: artistKey,
        artistBackTarget: backTarget,
      });
    },
    [navigateTo],
  );

  const handleOpenAlbum = useCallback(
    (albumId, fromArtistKey = null) => {
      setAlbumDetail(
        albumId,
        fromArtistKey
          ? { view: "artists", artistKey: fromArtistKey }
          : { view: "albums" },
      );
    },
    [setAlbumDetail],
  );

  const handleOpenArtist = useCallback(
    (artistKey, fromAlbumId = null) => {
      setArtistDetail(
        artistKey,
        fromAlbumId
          ? { view: "albums", albumId: fromAlbumId }
          : { view: "artists" },
      );
    },
    [setArtistDetail],
  );

  const handleBackFromAlbum = useCallback(() => {
    if (albumBackTarget?.view === "songs") {
      goBackTo({ activeView: "songs" });
      return;
    }
    if (
      albumBackTarget?.view === "playlist" &&
      albumBackTarget.playlistId != null &&
      playlists.some((playlist) => playlist.id === albumBackTarget.playlistId)
    ) {
      goBackTo({
        activeView: "playlists",
        selectedPlaylistId: albumBackTarget.playlistId,
      });
      return;
    }
    if (
      albumBackTarget?.view === "artists" &&
      albumBackTarget.artistKey &&
      allArtistsByKey.has(albumBackTarget.artistKey)
    ) {
      goBackTo({
        activeView: "artists",
        selectedArtistKey: albumBackTarget.artistKey,
      });
      return;
    }
    goBackTo({ activeView: "albums" });
  }, [albumBackTarget, allArtistsByKey, goBackTo, playlists]);

  const handleBackFromArtist = useCallback(() => {
    if (artistBackTarget?.view === "songs") {
      goBackTo({ activeView: "songs" });
      return;
    }
    if (
      artistBackTarget?.view === "playlist" &&
      artistBackTarget.playlistId != null &&
      playlists.some((playlist) => playlist.id === artistBackTarget.playlistId)
    ) {
      goBackTo({
        activeView: "playlists",
        selectedPlaylistId: artistBackTarget.playlistId,
      });
      return;
    }
    if (
      artistBackTarget?.view === "albums" &&
      artistBackTarget.albumId &&
      allAlbumsById.has(artistBackTarget.albumId)
    ) {
      goBackTo({
        activeView: "albums",
        selectedAlbumId: artistBackTarget.albumId,
      });
      return;
    }
    goBackTo({ activeView: "artists" });
  }, [allAlbumsById, artistBackTarget, goBackTo, playlists]);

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

  const handleOpenAlbumFromTrack = useCallback(
    (track) => {
      if (!track || !normalizeText(track.album)) return;
      const albumId = albumIdForTrack(track);
      if (!albumId || !allAlbumsById.has(albumId)) return;
      if (inAlbumDetail && selectedAlbum?.id === albumId) return;
      const backTarget =
        inArtistDetail && selectedArtist
          ? { view: "artists", artistKey: selectedArtist.key }
          : inPlaylistDetail && selectedPlaylist
            ? { view: "playlist", playlistId: selectedPlaylist.id }
            : { view: "songs" };
      setAlbumDetail(albumId, backTarget);
    },
    [
      allAlbumsById,
      inAlbumDetail,
      inArtistDetail,
      inPlaylistDetail,
      selectedAlbum,
      selectedArtist,
      selectedPlaylist,
      setAlbumDetail,
    ],
  );

  const handleOpenArtistFromTrack = useCallback(
    (track) => {
      if (!track || !normalizeText(track.artist)) return;
      const artistKey = artistKeyForTrack(track);
      if (!artistKey || !allArtistsByKey.has(artistKey)) return;
      if (inArtistDetail && selectedArtist?.key === artistKey) return;
      const backTarget =
        inAlbumDetail && selectedAlbum
          ? { view: "albums", albumId: selectedAlbum.id }
          : inPlaylistDetail && selectedPlaylist
            ? { view: "playlist", playlistId: selectedPlaylist.id }
            : { view: "songs" };
      setArtistDetail(artistKey, backTarget);
    },
    [
      allArtistsByKey,
      inAlbumDetail,
      inArtistDetail,
      inPlaylistDetail,
      selectedAlbum,
      selectedArtist,
      selectedPlaylist,
      setArtistDetail,
    ],
  );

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
        const tracks = playlistTracksForContextAction(track, selectedTracks);
        if (tracks.length > 0) setPlaylistPickerTracks(tracks);
      },
    }),
    [addToQueue, playNext, playNow, selectedTracks],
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
      replaceNavigation({ activeView: "songs" });
    }
    showToast(
      `Deleted playlist${target ? ` "${target.name}"` : ""}.`,
      "info",
    );
  }, [
    deletePlaylist,
    deletePlaylistId,
    playlists,
    replaceNavigation,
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

  const clearAddedSelection = useCallback((tracks) => {
    const addedIds = tracks.map((track) => track.id);
    setSelectedTrackIds((previous) =>
      removeIdsFromSelection(previous, addedIds),
    );
  }, []);

  const handlePickerAddToPlaylists = useCallback(
    async (playlistIds) => {
      const tracks = playlistPickerTracks;
      if (!Array.isArray(tracks) || tracks.length === 0) return null;
      if (!Array.isArray(playlistIds) || playlistIds.length === 0) return null;
      const result = await addTracksToPlaylists(
        playlistIds,
        tracks.map((track) => track.id),
      );
      const trackCountLabel = pluralize(
        tracks.length,
        "track",
        "tracks",
      );
      if (result.addedEntries === 0) {
        showToast(
          `No changes: the selected ${trackCountLabel} were already in ${
            result.playlists.length === 1
              ? `"${result.playlists[0].name}"`
              : "the selected playlists"
          }.`,
          "info",
        );
      } else {
        const names = result.playlists
          .map((playlist) => `"${playlist.name}"`)
          .join(", ");
        const addedLabel = pluralize(
          result.addedEntries,
          "playlist entry",
          "playlist entries",
        );
        const skipped =
          result.skippedExisting > 0
            ? ` ${pluralize(
                result.skippedExisting,
                "existing membership",
                "existing memberships",
              )} skipped.`
            : "";
        showToast(
          `Added ${addedLabel} from ${trackCountLabel} to ${names}.${skipped}`,
          "info",
        );
      }
      clearAddedSelection(tracks);
      return result;
    },
    [addTracksToPlaylists, clearAddedSelection, playlistPickerTracks, showToast],
  );

  const handlePickerCreateAndAdd = useCallback(
    async (name) => {
      const tracks = playlistPickerTracks;
      if (!Array.isArray(tracks) || tracks.length === 0) return;
      const created = await createPlaylist(name);
      const result = await addTracksToPlaylists(
        [created.id],
        tracks.map((track) => track.id),
      );
      showToast(
        `Created "${created.name}" and added ${pluralize(
          result.addedEntries,
          "track",
          "tracks",
        )}.`,
        "info",
      );
      clearAddedSelection(tracks);
      return result;
    },
    [addTracksToPlaylists, clearAddedSelection, createPlaylist, playlistPickerTracks, showToast],
  );

  keyboardRef.current = {
    activeTrack,
    activeView,
    canNext,
    canPrevious,
    detailsTrackId,
    diagnosticsOpen,
    dialogOpen,
    handleCreatePlaylistRequest,
    inDetailView,
    isPlayerLoading,
    keyboardTrackList,
    libraryAction: library.action,
    libraryTrackCount: library.tracks.length,
    addFolders: library.addFolders,
    nowPlayingMode,
    playFocusedTrack: handlePlayFocusedTrack,
    playNextTrack,
    playPreviousTrack,
    playerState,
    queueOpen,
    searchQuery,
    seek,
    selectedTrackId,
    setVolume,
    toggleMute,
    togglePlay,
  };

  useEffect(() => {
    function handleKeyDown(event) {
      const ctx = keyboardRef.current;
      if (ctx.dialogOpen) return;
      const command = resolveShortcutCommand(event, {
        blockingDialogOpen: false,
      });

      if (command) {
        switch (command.type) {
          case "focus-search": {
            if (ctx.libraryTrackCount === 0) return;
            event.preventDefault();
            const closingOverlay =
              ctx.detailsTrackId != null ||
              ctx.nowPlayingMode ||
              ctx.diagnosticsOpen;
            if (ctx.detailsTrackId != null) setDetailsTrackId(null);
            if (ctx.nowPlayingMode) setNowPlayingMode(null);
            if (ctx.diagnosticsOpen) setDiagnosticsOpen(false);
            if (ctx.queueOpen) setQueueOpen(false);
            if (ctx.inDetailView) {
              pendingSearchFocusRef.current = true;
              dispatchNavigation({
                type: "navigate",
                entry: { activeView: ctx.activeView },
              });
              setSelectedTrackId(null);
            } else if (closingOverlay) {
              window.requestAnimationFrame(() => {
                searchInputRef.current?.focus();
                searchInputRef.current?.select();
              });
            } else {
              searchInputRef.current?.focus();
              searchInputRef.current?.select();
            }
            return;
          }
          case "add-folder": {
            if (ctx.libraryAction !== null) return;
            event.preventDefault();
            void ctx.addFolders();
            return;
          }
          case "new-playlist": {
            event.preventDefault();
            ctx.handleCreatePlaylistRequest();
            return;
          }
          case "quit": {
            event.preventDefault();
            void invoke("quit_application");
            return;
          }
          case "toggle-mute": {
            event.preventDefault();
            ctx.toggleMute();
            return;
          }
          case "previous-track": {
            if (!ctx.canPrevious) return;
            event.preventDefault();
            void ctx.playPreviousTrack();
            return;
          }
          case "next-track": {
            if (!ctx.canNext) return;
            event.preventDefault();
            void ctx.playNextTrack();
            return;
          }
          case "volume-up": {
            event.preventDefault();
            void ctx.setVolume(
              clampVolumeStep(ctx.playerState.volume, VOLUME_STEP),
            );
            return;
          }
          case "volume-down": {
            event.preventDefault();
            void ctx.setVolume(
              clampVolumeStep(ctx.playerState.volume, -VOLUME_STEP),
            );
            return;
          }
          case "toggle-play": {
            event.preventDefault();
            if (ctx.isPlayerLoading) return;
            void ctx.togglePlay();
            return;
          }
          case "seek-backward":
          case "seek-forward": {
            if (
              ctx.isPlayerLoading ||
              ctx.playerState.status === "stopped" ||
              (!ctx.playerState.path && !ctx.activeTrack)
            ) {
              return;
            }
            event.preventDefault();
            const delta =
              command.type === "seek-backward" ? -SEEK_STEP_MS : SEEK_STEP_MS;
            const target = clampSeekStep(
              ctx.playerState.positionMs,
              delta,
              ctx.playerState.durationMs,
            );
            void ctx.seek(target);
            return;
          }
          case "navigate-up":
          case "navigate-down": {
            const tracks = ctx.keyboardTrackList;
            if (!tracks || tracks.length === 0) return;
            const delta = command.type === "navigate-down" ? 1 : -1;
            const nextId = nextFocusedTrackId(
              tracks,
              ctx.selectedTrackId,
              delta,
            );
            if (nextId == null) return;
            event.preventDefault();
            setSelectedTrackId(nextId);
            window.requestAnimationFrame(() => {
              const row = document.querySelector(
                `[data-track-id="${nextId}"]`,
              );
              row?.scrollIntoView({ block: "nearest" });
              row
                ?.querySelector(".track-row-main")
                ?.focus({ preventScroll: true });
            });
            return;
          }
          case "play-focused": {
            const handled = ctx.playFocusedTrack?.();
            if (!handled) return;
            event.preventDefault();
            return;
          }
          default:
            break;
        }
      }

      if (event.key !== "Escape") return;
      if (ctx.detailsTrackId != null) return;
      if (ctx.nowPlayingMode && ctx.queueOpen) {
        event.preventDefault();
        setQueueOpen(false);
        return;
      }
      if (ctx.nowPlayingMode) {
        event.preventDefault();
        setNowPlayingMode(null);
        return;
      }
      if (ctx.diagnosticsOpen) {
        event.preventDefault();
        setDiagnosticsOpen(false);
        return;
      }
      if (ctx.queueOpen) {
        event.preventDefault();
        setQueueOpen(false);
        return;
      }
      const input = searchInputRef.current;
      const isSearchFocused = input && document.activeElement === input;
      if (isSearchFocused) {
        if (ctx.searchQuery) {
          event.preventDefault();
          setSearchQuery("");
        } else {
          input.blur();
        }
      } else if (ctx.searchQuery) {
        event.preventDefault();
        setSearchQuery("");
      }
    }

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, []);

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

  const selectionBar =
    selectableTracks.length > 0 ? (
      <TrackSelectionBar
        totalCount={selectableTracks.length}
        selectedCount={selectedTracks.length}
        allSelected={selectionAllSelected}
        onSelectAll={handleSelectAllTracks}
        onClearSelection={handleClearTrackSelection}
        onAddToPlaylist={handleAddSelectedToPlaylist}
      />
    ) : null;
  const trackSelectionProps = {
    selectionEnabled: selectableTracks.length > 0,
    selectedTrackIdSet,
    allSelected: selectionAllSelected,
    someSelected: selectionSomeSelected,
    onToggleTrackSelection: handleToggleTrackSelection,
    onToggleSelectAll: handleToggleSelectAllTracks,
  };

  const albumBackPlaylist =
    albumBackTarget?.view === "playlist"
      ? playlists.find(
          (playlist) => playlist.id === albumBackTarget.playlistId,
        ) ?? null
      : null;
  const albumBackLabel =
    albumBackTarget?.view === "songs"
      ? "Back to All Songs"
      : albumBackTarget?.view === "artists" &&
          albumBackTarget.artistKey &&
          allArtistsByKey.has(albumBackTarget.artistKey)
        ? `Back to ${allArtistsByKey.get(albumBackTarget.artistKey).name}`
        : albumBackPlaylist
          ? `Back to ${albumBackPlaylist.name}`
          : "Back to Albums";

  const artistBackPlaylist =
    artistBackTarget?.view === "playlist"
      ? playlists.find(
          (playlist) => playlist.id === artistBackTarget.playlistId,
        ) ?? null
      : null;
  const artistBackLabel =
    artistBackTarget?.view === "songs"
      ? "Back to All Songs"
      : artistBackTarget?.view === "albums" &&
          artistBackTarget.albumId &&
          allAlbumsById.has(artistBackTarget.albumId)
        ? `Back to ${allAlbumsById.get(artistBackTarget.albumId).title}`
        : artistBackPlaylist
          ? `Back to ${artistBackPlaylist.name}`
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
            onSelectTrack={handleFocusTrack}
            onPlayTrack={handlePlayPlaylistTrack}
            onOpenArtistTrack={handleOpenArtistFromTrack}
            onOpenAlbumTrack={handleOpenAlbumFromTrack}
            {...trackSelectionProps}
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
            onSelectTrack={handleFocusTrack}
            onPlayTrack={handlePlayAlbumTrack}
            onOpenArtistTrack={handleOpenArtistFromTrack}
            onOpenAlbumTrack={handleOpenAlbumFromTrack}
            {...trackSelectionProps}
            onAddToQueue={handleAddAlbumToQueue}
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
            onSelectTrack={handleFocusTrack}
            onPlayTrack={handlePlayArtistTrack}
            onOpenArtistTrack={handleOpenArtistFromTrack}
            onOpenAlbumTrack={handleOpenAlbumFromTrack}
            {...trackSelectionProps}
            onAddToQueue={handleAddArtistToQueue}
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
        {activeTrackVisibility === "hidden" && (
          <div className="active-track-notice" role="status">
            <span>Current track is hidden by the current search or filters.</span>
            <button
              type="button"
              className="active-track-notice-action"
              onClick={handleRevealActiveTrack}
            >
              Show current track
            </button>
          </div>
        )}
        {activeTrackVisibility === "offline" && (
          <div className="active-track-notice" role="status">
            <span>Current track is offline and not listed in All Songs.</span>
          </div>
        )}
        {activeTrackVisibility === "unavailable" && (
          <div className="active-track-notice" role="status">
            <span>Current track is not available in the All Songs library.</span>
          </div>
        )}
        {sortedTracks.length === 0 ? (
          renderEmptySearchState("tracks")
        ) : (
          <TrackList
            tracks={sortedTracks}
            activeTrackPath={playerState.path}
            isPlaying={isPlaying}
            selectedTrackId={selectedTrackId}
            {...trackSelectionProps}
            sort={sort}
            onSortChange={setSort}
            trackActions={trackActions}
            onSelect={handleFocusTrack}
            onPlayTrack={handlePlaySongTrack}
            onToggleSelect={handleToggleTrackSelection}
            onOpenArtist={handleOpenArtistFromTrack}
            onOpenAlbum={handleOpenAlbumFromTrack}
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
      onClearQueue={handleRequestClearQueue}
      onReorder={reorderQueue}
      onMove={moveQueueEntry}
    />
  ) : null;

  return (
    <div className={`app density-${appSettings.trackDensity}`}>
      <Sidebar
        activeView={activeView}
        counts={navCounts}
        playlists={playlists}
        activePlaylistId={selectedPlaylistId}
        onSelect={handleSelectNav}
        onSelectPlaylist={handleSelectPlaylist}
        onCreatePlaylist={handleCreatePlaylistRequest}
        onOpenSettings={handleOpenSettings}
      />
      <main className="main">
        <div
          ref={mainScrollRef}
          className={`main-scroll${showLibraryControls ? " with-library-controls" : ""}`}
        >
          <TopBar
            title={pageTitle}
            canGoBack={historyCanGoBack}
            canGoForward={historyCanGoForward}
            onBack={handleHistoryBack}
            onForward={handleHistoryForward}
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
            onRemoveFolder={handleRequestRemoveFolder}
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
              selectionBar={selectionBar}
            />
          )}
          {!showLibraryControls && inDetailView && selectionBar && (
            <div className="selection-bar-standalone">{selectionBar}</div>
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
        muted={playerState.volume === 0}
        onToggleMute={toggleMute}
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
          lyricsAutoScroll={appSettings.lyricsAutoScroll}
          lyricsShowSource={appSettings.lyricsShowSource}
          lyricsFontSize={appSettings.lyricsFontSize}
          lyricsSyncStepMs={appSettings.lyricsSyncStepMs}
          lyricsSyncBusy={lyricsSyncBusy}
          muted={playerState.volume === 0}
          onToggleMute={toggleMute}
          onImportLyrics={handleImportLyrics}
          onEditLyrics={handleOpenLyricsEditor}
          onRemoveLyrics={handleRequestRemoveLyrics}
          onAdjustLyricsSync={handleAdjustLyricsSync}
          onResetLyricsSync={handleResetLyricsSync}
          queuePanel={queuePanel}
        />
      )}
      {detailsTrack && (
        <TrackDetails
          track={detailsTrack}
          lyricsDocument={detailsLyricsForTrack?.document ?? null}
          lyricsDiagnostics={detailsLyricsForTrack?.diagnostics ?? null}
          lyricsLoading={Boolean(detailsLyricsForTrack?.loading)}
          fileAvailable={
            detailsAvailability.trackId === detailsTrackId
              ? detailsAvailability.available
              : null
          }
          fileChecking={
            detailsAvailability.trackId === detailsTrackId &&
            detailsAvailability.loading
          }
          onClose={handleCloseDetails}
        />
      )}
      {settingsOpen && (
        <SettingsPanel
          settings={appSettings}
          onSaveSetting={handleSaveSetting}
          onOutputDeviceChange={handleOutputDeviceChange}
          onNotify={showToast}
          onClose={handleCloseSettings}
          activeTrack={activeTrack}
          lyricsDocument={activeLyricsDocument}
          lyricsSyncStepMs={appSettings.lyricsSyncStepMs}
          onAdjustLyricsSync={handleAdjustLyricsSync}
          onResetLyricsSync={handleResetLyricsSync}
          libraryFolders={library.folders}
          libraryAction={library.action}
          libraryProgress={library.progress}
          libraryError={library.error}
          onRemoveFolder={handleRequestRemoveFolder}
          onAddFolders={library.addFolders}
          onRescan={library.rescan}
          onCreateBackup={handleCreateBackup}
          onChooseRestore={handleChooseRestoreBackup}
          nestedDialogOpen={removeFolderTarget != null}
        />
      )}
      {lyricsEditor && (
        <LyricsEditor
          track={lyricsEditor.track}
          initialText={lyricsEditor.initialText}
          initialSynchronized={lyricsEditor.initialSynchronized}
          sourceLabel={lyricsEditor.sourceLabel}
          createsManagedCopy={lyricsEditor.createsManagedCopy}
          onSave={handleSaveLyricsEditor}
          onClose={handleCloseLyricsEditor}
        />
      )}
      {lyricsRemoveTrack != null && (
        <ConfirmDialog
          title="Remove imported lyrics?"
          message={`This removes the saved local lyrics for "${lyricsRemoveTrack.title}" and resets its lyric timing adjustment. The audio file, embedded tags, and sidecar files are not affected.`}
          confirmLabel="Remove imported lyrics"
          danger
          onConfirm={handleConfirmRemoveLyrics}
          onClose={handleCloseRemoveLyrics}
        />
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
      {playlistPickerTracks && (
        <PlaylistPickerDialog
          tracks={playlistPickerTracks}
          playlists={playlists}
          onAddToPlaylists={handlePickerAddToPlaylists}
          onCreateAndAdd={handlePickerCreateAndAdd}
          onClose={handleClosePlaylistPicker}
        />
      )}
      {clearQueueConfirmOpen && (
        <ConfirmDialog
          title="Clear play queue?"
          message={`This removes all ${pluralize(
            queueCount,
            "entry",
            "entries",
          )} from the play queue. The currently playing track continues until it ends or you stop it. Playlists and music files are not affected.`}
          confirmLabel="Clear queue"
          danger
          onConfirm={handleConfirmClearQueue}
          onClose={() => setClearQueueConfirmOpen(false)}
        />
      )}
      {removeFolderTarget && (
        <ConfirmDialog
          title="Remove music folder?"
          message={`Remove "${removeFolderTarget.path}" from the library index? Music files on disk are not deleted. Tracks shared with another selected folder remain active. Other tracks become offline, but their playlist membership, ordering, queue entries, imported lyrics, and lyric timing adjustments are preserved. Re-add and rescan this folder to restore them automatically.`}
          confirmLabel="Remove folder"
          danger
          onConfirm={handleConfirmRemoveFolder}
          onClose={() => setRemoveFolderTarget(null)}
        />
      )}
      {restoreBackupInfo && (
        <ConfirmDialog
          title="Restore application backup?"
          message={`Restore "${restoreBackupInfo.fileName}"? This will replace the current library database and application-managed artwork. A safety backup of the current data will be created first. Music files are never modified or deleted. The application will reload after restoring.`}
          confirmLabel="Restore backup"
          danger
          onConfirm={handleConfirmRestoreBackup}
          onClose={() => setRestoreBackupInfo(null)}
        />
      )}
      {restoreComplete && (
        <ConfirmDialog
          title="Backup restored"
          message={`Application data was restored from "${restoreComplete.restoredFileName}". A safety backup of your previous data was saved at:\n${restoreComplete.safetyBackupPath}\n\nReload the application to use the restored library.`}
          confirmLabel="Reload application"
          hideCancel
          onConfirm={reloadAfterRestore}
          onClose={reloadAfterRestore}
        />
      )}
      <Toast toast={toast.toast} onDismiss={dismissToast} />
    </div>
  );
}

export default App;
