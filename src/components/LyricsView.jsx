import { useEffect, useMemo, useRef } from "react";
import {
  getActiveLyricIndex,
  hasLyrics,
  lyricsSourceIndicator,
  splitPlainLyrics,
} from "../lyricsUtils";

export default function LyricsView({
  document,
  loading = false,
  error = null,
  positionMs = 0,
  onSeek = null,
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
      synchronized
        ? getActiveLyricIndex(document.lines, positionMs)
        : -1,
    [synchronized, document, positionMs],
  );

  useEffect(() => {
    if (!synchronized) return;
    if (containerRef.current) containerRef.current.scrollTop = 0;
  }, [document, synchronized]);

  useEffect(() => {
    if (!synchronized || activeIndex < 0) return;
    const container = containerRef.current;
    const node = lineRefsRef.current[activeIndex];
    if (!container || !node) return;
    const targetTop =
      node.offsetTop - container.clientHeight / 2 + node.offsetHeight / 2;
    const reduceMotion =
      typeof window !== "undefined" &&
      window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
    container.scrollTo({
      top: Math.max(0, targetTop),
      behavior: reduceMotion ? "auto" : "smooth",
    });
  }, [activeIndex, synchronized, document]);

  if (loading) {
    return (
      <div className="lyrics-empty" role="status">
        <p className="lyrics-empty-title">Loading lyrics…</p>
      </div>
    );
  }

  if (error) {
    return (
      <div className="lyrics-empty" role="status">
        <p className="lyrics-empty-title">Could not load lyrics</p>
        <p className="lyrics-empty-subtitle">{error}</p>
      </div>
    );
  }

  if (!hasLyrics(document)) {
    const rejected = document?.source === "invalid";
    return (
      <div className="lyrics-empty" role="status">
        <p className="lyrics-empty-title">
          {rejected
            ? "No usable local lyrics found"
            : "No local lyrics found"}
        </p>
        <p className="lyrics-empty-subtitle">
          {rejected
            ? "A local lyric source was found but was rejected or could not be parsed. Open Diagnostics for the exact source and reason."
            : "Add embedded lyrics to the audio file or place a matching .lrc or .txt file beside it in the same folder. Lyrics are never fetched from the internet."}
        </p>
      </div>
    );
  }

  const sourceLabel = lyricsSourceIndicator(document);

  if (!synchronized) {
    return (
      <div className="lyrics-view lyrics-view-plain">
        {sourceLabel && (
          <div className="lyrics-source">
            {sourceLabel} · not synchronized
          </div>
        )}
        <div className="lyrics-plain" role="document">
          {splitPlainLyrics(document.plainText).map((line, index) => (
            <p className="lyrics-plain-line" key={index}>
              {line || "\u00a0"}
            </p>
          ))}
        </div>
      </div>
    );
  }

  return (
    <div className="lyrics-view">
      {sourceLabel && <div className="lyrics-source">{sourceLabel}</div>}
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
