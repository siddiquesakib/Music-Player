import { useEffect, useMemo, useRef } from "react";
import {
  formatSyncOffset,
  getActiveLyricIndex,
  hasLyrics,
  lyricsEmptyState,
  lyricsSourceIndicator,
  splitPlainLyrics,
} from "../lyricsUtils";

function isUserSource(source) {
  return source === "user_synced" || source === "user_plain";
}

export default function LyricsView({
  document,
  loading = false,
  error = null,
  positionMs = 0,
  onSeek = null,
  onImport = null,
  onEdit = null,
  onRemove = null,
  hasUserLyrics = null,
  syncStepMs = 100,
  onAdjustSync = null,
  onResetSync = null,
  syncBusy = false,
  autoScroll = true,
  showSource = true,
  fontSize = "normal",
}) {
  const containerRef = useRef(null);
  const lineRefsRef = useRef([]);
  const synchronized = Boolean(
    document?.synchronized &&
      Array.isArray(document.lines) &&
      document.lines.length > 0,
  );
  const activeIndex = useMemo(
    () =>
      synchronized ? getActiveLyricIndex(document.lines, positionMs) : -1,
    [synchronized, document, positionMs],
  );
  const sourceLabel = showSource ? lyricsSourceIndicator(document) : "";
  const importedAvailable =
    hasUserLyrics == null
      ? Boolean(document?.userLyricsAvailable)
      : Boolean(hasUserLyrics);
  const syncOffsetMs = Number(document?.syncOffsetMs) || 0;
  const hasActions = Boolean(onImport || onEdit || (onRemove && importedAvailable));
  const hasToolbar =
    hasActions ||
    Boolean(sourceLabel) ||
    (synchronized && Boolean(onAdjustSync && onResetSync)) ||
    (importedAvailable && !isUserSource(document?.source) && !loading);

  useEffect(() => {
    if (!synchronized || !autoScroll) return;
    if (containerRef.current) containerRef.current.scrollTop = 0;
  }, [document, synchronized, autoScroll]);

  useEffect(() => {
    if (!synchronized || !autoScroll || activeIndex < 0) return;
    const container = containerRef.current;
    const node = lineRefsRef.current[activeIndex];
    if (!container || !node) return;
    const targetTop =
      node.offsetTop - container.clientHeight / 2 + node.offsetHeight / 2;
    const reduceMotion =
      typeof window !== "undefined" &&
      window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
    container.scrollTo({
      top: Math.max(0, targetTop),
      behavior: reduceMotion ? "auto" : "smooth",
    });
  }, [activeIndex, synchronized, document, autoScroll]);

  function renderToolbar() {
    if (loading) return null;
    return (
      <div className="lyrics-toolbar">
        {hasToolbar && (
          <div className="lyrics-toolbar-head">
            {sourceLabel ? (
              <div className="lyrics-source">{sourceLabel}</div>
            ) : (
              <span />
            )}
            {hasActions && (
              <div className="lyrics-actions">
                {onImport && (
                  <button
                    type="button"
                    className="lyrics-action-button"
                    onClick={onImport}
                  >
                    {importedAvailable ? "Replace imported" : "Import lyrics"}
                  </button>
                )}
                {onEdit && (
                  <button
                    type="button"
                    className="lyrics-action-button"
                    onClick={onEdit}
                  >
                    {hasLyrics(document) ? "Edit lyrics" : "Write lyrics"}
                  </button>
                )}
                {onRemove && importedAvailable && (
                  <button
                    type="button"
                    className="lyrics-action-button danger"
                    onClick={onRemove}
                  >
                    Remove imported
                  </button>
                )}
              </div>
            )}
          </div>
        )}
        {importedAvailable && !isUserSource(document?.source) && (
          <p className="lyrics-imported-note">
            An imported local lyrics copy is saved for this track; the source
            above currently takes priority.
          </p>
        )}
        {synchronized && onAdjustSync && onResetSync && (
          <div className="lyrics-sync-controls">
            <span className="lyrics-sync-value">
              Sync adjustment: {formatSyncOffset(syncOffsetMs)}
            </span>
            <div className="lyrics-sync-buttons">
              <button
                type="button"
                className="lyrics-action-button"
                onClick={() => onAdjustSync(-syncStepMs)}
                disabled={syncBusy || syncOffsetMs <= -600000}
                title={`Move lyric timing ${syncStepMs} ms earlier`}
              >
                Earlier
              </button>
              <button
                type="button"
                className="lyrics-action-button"
                onClick={() => onAdjustSync(syncStepMs)}
                disabled={syncBusy || syncOffsetMs >= 600000}
                title={`Move lyric timing ${syncStepMs} ms later`}
              >
                Later
              </button>
              <button
                type="button"
                className="lyrics-action-button"
                onClick={onResetSync}
                disabled={syncBusy || syncOffsetMs === 0}
              >
                Reset
              </button>
            </div>
          </div>
        )}
      </div>
    );
  }

  const viewClass = `lyrics-view${
    fontSize === "large" ? " lyrics-font-large" : ""
  }`;

  if (loading) {
    return (
      <div className={`${viewClass} lyrics-view-plain`}>
        <div className="lyrics-empty" role="status">
          <p className="lyrics-empty-title">Loading lyrics…</p>
        </div>
      </div>
    );
  }

  if (error) {
    return (
      <div className={`${viewClass} lyrics-view-plain`}>
        {renderToolbar()}
        <div className="lyrics-empty" role="status">
          <p className="lyrics-empty-title">Could not load lyrics</p>
          <p className="lyrics-empty-subtitle">{error}</p>
        </div>
      </div>
    );
  }

  if (!hasLyrics(document)) {
    const emptyCopy = lyricsEmptyState(document);
    const emptyTitle = emptyCopy.title || "No local lyrics found";
    return (
      <div className={viewClass}>
        {renderToolbar()}
        <div className="lyrics-empty" role="status">
          <p className="lyrics-empty-title">{emptyTitle}</p>
          <p className="lyrics-empty-subtitle">{emptyCopy.subtitle}</p>
        </div>
      </div>
    );
  }

  if (!synchronized) {
    return (
      <div className={`${viewClass} lyrics-view-plain`}>
        {renderToolbar()}
        <div className="lyrics-plain">
          <div className="lyrics-plain-notice">
            Plain lyrics · not synchronized (no timestamps present)
          </div>
          <div className="lyrics-plain-body" role="document">
            {splitPlainLyrics(document.text ?? document.plainText).map(
              (line, index) => (
                <p className="lyrics-plain-line" key={index}>
                  {line || "\u00a0"}
                </p>
              ),
            )}
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className={viewClass}>
      {renderToolbar()}
      <div
        className="lyrics-lines"
        ref={containerRef}
        aria-label="Synchronized lyrics"
      >
        {document.lines.map((line, index) => {
          const active = index === activeIndex;
          const passed = activeIndex >= 0 && index < activeIndex;
          const clickable = Boolean(onSeek && line.timeMs != null);
          return (
            <button
              type="button"
              key={`${line.timeMs}-${index}`}
              ref={(node) => {
                lineRefsRef.current[index] = node;
              }}
              className={`lyrics-line${active ? " active" : ""}${passed ? " passed" : ""}`}
              aria-current={active ? "true" : undefined}
              disabled={!clickable}
              onClick={() => {
                if (clickable) onSeek(line.timeMs);
              }}
            >
              {line.text}
            </button>
          );
        })}
      </div>
    </div>
  );
}
