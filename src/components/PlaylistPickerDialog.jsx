import { memo, useEffect, useMemo, useRef, useState } from "react";
import { trackTitle } from "../trackFormat";

function errorMessage(err) {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

function PlaylistPickerDialog({
  track = null,
  tracks = null,
  playlists = [],
  onAddToPlaylists = null,
  onAddToPlaylist = null,
  onCreateAndAdd,
  onClose,
}) {
  const targetTracks = useMemo(() => {
    if (Array.isArray(tracks) && tracks.length > 0) return tracks;
    return track ? [track] : [];
  }, [track, tracks]);
  const [selectedPlaylistIds, setSelectedPlaylistIds] = useState([]);
  const [newName, setNewName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  const inputRef = useRef(null);

  useEffect(() => {
    function handleKeyDown(event) {
      if (event.key === "Escape" && !busy) {
        event.preventDefault();
        event.stopPropagation();
        onClose?.();
      }
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onClose, busy]);

  const selectedSet = useMemo(
    () => new Set(selectedPlaylistIds),
    [selectedPlaylistIds],
  );
  const allSelected =
    playlists.length > 0 && selectedPlaylistIds.length === playlists.length;

  function togglePlaylist(playlistId) {
    if (busy) return;
    setError(null);
    setSelectedPlaylistIds((previous) =>
      previous.includes(playlistId)
        ? previous.filter((id) => id !== playlistId)
        : [...previous, playlistId],
    );
  }

  function selectAllPlaylists() {
    if (busy) return;
    setError(null);
    setSelectedPlaylistIds(playlists.map((playlist) => playlist.id));
  }

  function clearPlaylistSelection() {
    if (busy) return;
    setError(null);
    setSelectedPlaylistIds([]);
  }

  async function handleSave() {
    if (busy || targetTracks.length === 0) return;
    if (selectedPlaylistIds.length === 0) {
      setError("Select at least one playlist.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      if (onAddToPlaylists) {
        await onAddToPlaylists(selectedPlaylistIds);
      } else if (onAddToPlaylist) {
        for (const playlistId of selectedPlaylistIds) {
          const playlist = playlists.find((item) => item.id === playlistId);
          if (playlist) await onAddToPlaylist(playlist);
        }
      }
      onClose?.();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  }

  async function handleCreate(event) {
    event.preventDefault();
    const trimmed = newName.trim();
    if (!trimmed) {
      setError("Playlist name cannot be empty.");
      return;
    }
    if (busy || targetTracks.length === 0) return;
    setBusy(true);
    setError(null);
    try {
      await onCreateAndAdd?.(trimmed);
      onClose?.();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  }

  if (targetTracks.length === 0) return null;
  const subtitle =
    targetTracks.length === 1
      ? trackTitle(targetTracks[0])
      : `${targetTracks.length} selected tracks`;

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onClick={() => !busy && onClose?.()}
    >
      <section
        className="dialog dialog-playlist-picker"
        role="dialog"
        aria-modal="true"
        aria-label="Add tracks to playlists"
        onClick={(event) => event.stopPropagation()}
      >
        <header className="dialog-header">
          <div>
            <h2 className="dialog-title">Add to Playlists</h2>
            <p className="dialog-subtitle" title={subtitle}>
              {subtitle}
            </p>
          </div>
          <button
            type="button"
            className="dialog-close"
            aria-label="Close dialog"
            onClick={onClose}
            disabled={busy}
          >
            ×
          </button>
        </header>

        {playlists.length === 0 ? (
          <p className="playlist-picker-empty">
            No playlists yet. Create one below to add{" "}
            {targetTracks.length === 1 ? "this track" : "the selected tracks"}.
          </p>
        ) : (
          <>
            <div className="playlist-picker-toolbar">
              <span className="playlist-picker-selected-count">
                {selectedPlaylistIds.length} of {playlists.length} playlists
                selected
              </span>
              <div className="playlist-picker-toolbar-actions">
                <button
                  type="button"
                  className="settings-small-button"
                  onClick={selectAllPlaylists}
                  disabled={busy || allSelected}
                >
                  Select all
                </button>
                <button
                  type="button"
                  className="settings-small-button"
                  onClick={clearPlaylistSelection}
                  disabled={busy || selectedPlaylistIds.length === 0}
                >
                  Clear selection
                </button>
              </div>
            </div>
            <div
              className="playlist-picker-list"
              role="group"
              aria-label="Choose destination playlists"
            >
              {playlists.map((playlist) => {
                const checked = selectedSet.has(playlist.id);
                return (
                  <label
                    key={playlist.id}
                    className={`playlist-picker-option${checked ? " checked" : ""}`}
                  >
                    <input
                      type="checkbox"
                      className="playlist-picker-checkbox"
                      checked={checked}
                      onChange={() => togglePlaylist(playlist.id)}
                      disabled={busy}
                      aria-label={`Select playlist ${playlist.name}`}
                    />
                    <span className="playlist-picker-name">
                      {playlist.name}
                    </span>
                    <span className="playlist-picker-count">
                      {playlist.trackCount}{" "}
                      {playlist.trackCount === 1 ? "track" : "tracks"}
                    </span>
                  </label>
                );
              })}
            </div>
          </>
        )}

        <div className="dialog-actions playlist-picker-actions">
          <button
            type="button"
            className="library-button"
            onClick={onClose}
            disabled={busy}
          >
            Cancel
          </button>
          <button
            type="button"
            className="library-button library-button-primary"
            onClick={handleSave}
            disabled={
              busy ||
              targetTracks.length === 0 ||
              selectedPlaylistIds.length === 0
            }
            title="Add all selected tracks to every checked playlist"
          >
            {busy ? "Adding…" : "Save"}
          </button>
        </div>

        <form className="playlist-picker-create" onSubmit={handleCreate}>
          <label className="dialog-label" htmlFor="playlist-picker-new">
            New playlist
          </label>
          <div className="playlist-picker-form-row">
            <input
              ref={inputRef}
              id="playlist-picker-new"
              type="text"
              className="dialog-input"
              value={newName}
              maxLength={80}
              placeholder="New playlist name"
              onChange={(event) => {
                setNewName(event.target.value);
                if (error) setError(null);
              }}
              disabled={busy}
              autoComplete="off"
            />
            <button
              type="submit"
              className="library-button library-button-primary"
              disabled={busy || !newName.trim()}
            >
              Create &amp; Add
            </button>
          </div>
        </form>

        {error && (
          <p className="dialog-error" role="alert">
            {error}
          </p>
        )}
      </section>
    </div>
  );
}

export default memo(PlaylistPickerDialog);
