import { memo, useEffect, useRef, useState } from "react";

function errorMessage(err) {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

function PlaylistDialog({
  title,
  initialName = "",
  submitLabel = "Save",
  placeholder = "Playlist name",
  onSubmit,
  onClose,
}) {
  const [name, setName] = useState(initialName);
  const [error, setError] = useState(null);
  const [submitting, setSubmitting] = useState(false);
  const inputRef = useRef(null);

  useEffect(() => {
    const input = inputRef.current;
    if (!input) return;
    input.focus();
    input.select();
  }, []);

  useEffect(() => {
    function handleKeyDown(event) {
      if (event.key === "Escape" && !submitting) {
        event.preventDefault();
        event.stopPropagation();
        onClose?.();
      }
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onClose, submitting]);

  async function handleSubmit(event) {
    event.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) {
      setError("Playlist name cannot be empty.");
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      await onSubmit?.(trimmed);
      onClose?.();
    } catch (err) {
      setError(errorMessage(err));
      setSubmitting(false);
    }
  }

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onClick={() => !submitting && onClose?.()}
    >
      <section
        className="dialog"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        onClick={(event) => event.stopPropagation()}
      >
        <header className="dialog-header">
          <h2 className="dialog-title">{title}</h2>
          <button
            type="button"
            className="dialog-close"
            aria-label="Close dialog"
            onClick={onClose}
            disabled={submitting}
          >
            ×
          </button>
        </header>
        <form className="dialog-form" onSubmit={handleSubmit}>
          <label className="dialog-label" htmlFor="playlist-name-input">
            Name
          </label>
          <input
            ref={inputRef}
            id="playlist-name-input"
            type="text"
            className="dialog-input"
            value={name}
            maxLength={80}
            placeholder={placeholder}
            onChange={(event) => {
              setName(event.target.value);
              if (error) setError(null);
            }}
            disabled={submitting}
            autoComplete="off"
          />
          {error && (
            <p className="dialog-error" role="alert">
              {error}
            </p>
          )}
          <div className="dialog-actions">
            <button
              type="button"
              className="library-button"
              onClick={onClose}
              disabled={submitting}
            >
              Cancel
            </button>
            <button
              type="submit"
              className="library-button library-button-primary"
              disabled={submitting}
            >
              {submitting ? "Saving…" : submitLabel}
            </button>
          </div>
        </form>
      </section>
    </div>
  );
}

export default memo(PlaylistDialog);
