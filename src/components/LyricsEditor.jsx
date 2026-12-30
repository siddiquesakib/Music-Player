import { useEffect, useMemo, useState } from "react";
import { formatLrcTimestamp, parseLrcEditorText } from "../lyricsUtils";
import { trackTitle } from "../trackFormat";

export default function LyricsEditor({
  track,
  initialText = "",
  initialSynchronized = false,
  sourceLabel = null,
  createsManagedCopy = false,
  onSave,
  onClose,
}) {
  const [text, setText] = useState(initialText);
  const [synchronized, setSynchronized] = useState(Boolean(initialSynchronized));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState(null);
  const parsed = useMemo(() => parseLrcEditorText(text), [text]);
  const trimmed = text.trim();
  const malformed = parsed.malformedLines;
  const validationErrors = [];
  if (!trimmed) {
    validationErrors.push("Enter lyrics text before saving.");
  }
  if (synchronized) {
    if (!parsed.hasTimedLines) {
      validationErrors.push(
        "Synchronized lyrics require at least one valid timestamped line.",
      );
    }
    if (malformed.length > 0) {
      validationErrors.push(
        `Fix ${malformed.length} malformed LRC line(s) before saving.`,
      );
    }
  }
  const canSave = trimmed.length > 0 && validationErrors.length === 0 && !saving;

  useEffect(() => {
    function handleKeyDown(event) {
      if (event.key === "Escape" && !saving) onClose?.();
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onClose, saving]);

  async function handleSave() {
    if (!canSave) return;
    setSaving(true);
    setError(null);
    try {
      await onSave({
        text,
        synchronized: Boolean(synchronized && parsed.hasTimedLines),
      });
    } catch (saveError) {
      setSaving(false);
      setError(
        typeof saveError === "string"
          ? saveError
          : saveError?.message || "Could not save lyrics.",
      );
    }
  }

  return (
    <div
      className="modal-backdrop"
      role="presentation"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && !saving) onClose?.();
      }}
    >
      <section
        className="lyrics-editor"
        role="dialog"
        aria-modal="true"
        aria-label={`Edit lyrics for ${track ? trackTitle(track) : "track"}`}
      >
        <header className="lyrics-editor-header">
          <div>
            <h2 className="lyrics-editor-title">Edit lyrics</h2>
            <p className="lyrics-editor-subtitle">
              {track ? trackTitle(track) : "Track"}
              {sourceLabel ? ` · ${sourceLabel}` : " · New local lyrics"}
            </p>
          </div>
          <button
            type="button"
            className="lyrics-editor-close"
            aria-label="Close lyrics editor"
            onClick={onClose}
            disabled={saving}
          >
            ×
          </button>
        </header>

        <p className="lyrics-editor-note">
          Saves an application-managed local copy in the library database. The
          original audio file, embedded lyric tags, and sidecar files are never
          modified.
        </p>
        {createsManagedCopy ? (
          <p className="lyrics-editor-note">
            Starting from the currently selected lyrics creates a separate
            imported copy for this track.
          </p>
        ) : null}

        <div className="lyrics-editor-options">
          <label className="lyrics-editor-checkbox">
            <input
              type="checkbox"
              checked={synchronized}
              onChange={(event) => setSynchronized(event.target.checked)}
              disabled={saving}
            />
            <span>Synchronized LRC</span>
          </label>
          <span className="lyrics-editor-stats">
            {parsed.timestampedLineCount} timed line
            {parsed.timestampedLineCount === 1 ? "" : "s"}
            {parsed.hasTimedLines ? ` · ${parsed.lineCount} displayed` : ""}
          </span>
        </div>

        <textarea
          className="lyrics-editor-text"
          aria-label="Lyrics text"
          value={text}
          onChange={(event) => setText(event.target.value)}
          disabled={saving}
          spellCheck={false}
          rows={12}
          placeholder={
            synchronized
              ? "[00:12.50] First lyric line\n[00:18.20] Second lyric line"
              : "Write or paste plain-text lyrics here."
          }
        />

        {validationErrors.length > 0 ? (
          <div className="lyrics-editor-errors" role="alert">
            {validationErrors.map((message, index) => (
              <p key={index}>{message}</p>
            ))}
          </div>
        ) : null}

        {malformed.length > 0 ? (
          <ul className="lyrics-editor-malformed" aria-label="Malformed LRC lines">
            {malformed.slice(0, 12).map((item, index) => (
              <li key={`${item.lineNumber}-${index}`}>
                Line {item.lineNumber}: {item.reason}
              </li>
            ))}
          </ul>
        ) : null}

        {!synchronized && parsed.hasTimedLines ? (
          <p className="lyrics-editor-warning" role="status">
            Timestamps are present but synchronization is off. Saving will treat
            this text as unsynchronized plain lyrics.
          </p>
        ) : null}

        <section
          className="lyrics-editor-preview"
          aria-label="Lyrics preview"
        >
          <h3>Preview</h3>
          {synchronized && parsed.hasTimedLines ? (
            <ol className="lyrics-editor-preview-lines">
              {parsed.lines.slice(0, 60).map((line, index) => (
                <li key={`${line.timeMs}-${index}`}>
                  <span className="lyrics-editor-preview-time">
                    {formatLrcTimestamp(line.timeMs)}
                  </span>
                  <span>{line.text}</span>
                </li>
              ))}
            </ol>
          ) : parsed.plainText ? (
            <pre className="lyrics-editor-preview-plain">
              {parsed.plainText}
            </pre>
          ) : (
            <p className="lyrics-editor-preview-empty">
              Nothing to preview yet.
            </p>
          )}
        </section>

        {error ? (
          <p className="lyrics-editor-save-error" role="alert">
            {error}
          </p>
        ) : null}

        <footer className="lyrics-editor-footer">
          <button
            type="button"
            className="dialog-button"
            onClick={onClose}
            disabled={saving}
          >
            Cancel
          </button>
          <button
            type="button"
            className="dialog-button primary"
            onClick={handleSave}
            disabled={!canSave}
          >
            {saving ? "Saving…" : "Save lyrics"}
          </button>
        </footer>
      </section>
    </div>
  );
}
