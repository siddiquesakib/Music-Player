import { memo, useEffect, useRef, useState } from "react";
import { trackTitle } from "../trackFormat";

function errorMessage(err) {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

function PlaylistPickerDialog({
  track,
  playlists,
  onAddToPlaylist,
  onCreateAndAdd,
  onClose,
}) {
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

  async function choosePlaylist(playlist) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await onAddToPlaylist?.(playlist);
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
    if (busy) return;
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

  if (!track) return null;

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onClick={() => !busy && onClose?.()}
    >
      <section
        className="dialog"
        role="dialog"
        aria-modal="true"
        aria-label="Add track to playlist"
        onClick={(event) => event.stopPropagation()}
      >
        <header className="dialog-header">
          <div>
            <h2 className="dialog-title">Add to Playlist</h2>
            <p className="dialog-subtitle" title={trackTitle(track)}>
              {trackTitle(track)}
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

        <div className="playlist-picker-list">
          {playlists.length === 0 ? (
            <p className="playlist-picker-empty">
              No playlists yet. Create one below to add this track.
            </p>
          ) : (
            playlists.map((playlist) => (
              <button
                key={playlist.id}
                type="button"
                className="playlist-picker-item"
                onClick={() => choosePlaylist(playlist)}
                disabled={busy}
              >
                <span className="playlist-picker-name">{playlist.name}</span>
                <span className="playlist-picker-count">
                  {playlist.trackCount}{" "}
                  {playlist.trackCount === 1 ? "track" : "tracks"}
                </span>
              </button>
            ))
          )}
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
