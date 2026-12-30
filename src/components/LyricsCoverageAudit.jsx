import { memo, useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { coverageStatusLabel } from "../lyricsUtils";

function errorMessage(err) {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

const ATTENTION_STATUSES = new Set(["identity_mismatch", "parse_failed", "empty"]);
const PAGE_SIZE = 200;

function LyricsCoverageAudit() {
  const [report, setReport] = useState(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState(null);
  const [filter, setFilter] = useState("attention");
  const [visibleLimit, setVisibleLimit] = useState(PAGE_SIZE);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const result = await invoke("get_library_lyrics_coverage");
      setReport(result && typeof result === "object" ? result : null);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const counts = report?.counts ?? {};
  const entries = Array.isArray(report?.entries) ? report.entries : [];
  const filteredEntries = useMemo(() => {
    return entries.filter((entry) => {
      if (filter === "all") return true;
      if (filter === "attention") return ATTENTION_STATUSES.has(entry.status);
      if (filter === "local_lrc") return entry.status.startsWith("local_lrc");
      return entry.status === filter;
    });
  }, [entries, filter]);
  const shownEntries = filteredEntries.slice(0, visibleLimit);

  return (
    <section
      className="diagnostics-section diagnostics-section-wide lyrics-coverage-section"
      aria-label="Library lyrics coverage"
    >
      <div className="lyrics-coverage-heading">
        <h3>Library Lyrics Coverage Audit</h3>
        <button
          type="button"
          className="library-button"
          onClick={load}
          disabled={loading}
        >
          {loading ? "Scanning lyrics…" : "Rescan coverage"}
        </button>
      </div>
      <p className="diagnostics-none">
        Read-only local audit using the same extraction, matching, priority, and
        parser rules as normal playback. No online service is contacted.
      </p>

      {error && (
        <div className="library-error" role="alert">
          {error}
        </div>
      )}

      {report ? (
        <>
          <div className="lyrics-coverage-summary">
            <div>
              <span>Total tracks</span>
              <strong>{report.total}</strong>
            </div>
            <div>
              <span>Embedded synchronized</span>
              <strong>{counts.embeddedSynced ?? 0}</strong>
            </div>
            <div>
              <span>Embedded plain</span>
              <strong>{counts.embeddedPlain ?? 0}</strong>
            </div>
            <div>
              <span>User synchronized</span>
              <strong>{counts.userSynced ?? 0}</strong>
            </div>
            <div>
              <span>User plain</span>
              <strong>{counts.userPlain ?? 0}</strong>
            </div>
            <div>
              <span>Local .lrc</span>
              <strong>{counts.localLrc ?? 0}</strong>
            </div>
            <div>
              <span>Local .txt</span>
              <strong>{counts.localTxt ?? 0}</strong>
            </div>
            <div>
              <span>Identity mismatch</span>
              <strong>{counts.identityMismatch ?? 0}</strong>
            </div>
            <div>
              <span>Parse failed</span>
              <strong>{counts.parseFailed ?? 0}</strong>
            </div>
            <div>
              <span>Empty lyrics</span>
              <strong>{counts.empty ?? 0}</strong>
            </div>
            <div>
              <span>No local lyrics</span>
              <strong>{counts.noLocalLyrics ?? 0}</strong>
            </div>
          </div>
          <p className="diagnostics-none">
            Cache this scan: {report.cacheHits ?? 0} hits,{" "}
            {report.cacheMisses ?? 0} misses.
          </p>

          <div className="lyrics-coverage-controls">
            <label htmlFor="lyrics-coverage-filter">Show tracks</label>
            <select
              id="lyrics-coverage-filter"
              className="settings-select lyrics-coverage-filter"
              value={filter}
              onChange={(event) => {
                setFilter(event.target.value);
                setVisibleLimit(PAGE_SIZE);
              }}
            >
              <option value="attention">
                Needs attention (empty / parse / identity)
              </option>
              <option value="all">All statuses</option>
              <option value="embedded_synced">Embedded synchronized</option>
              <option value="embedded_plain">Embedded plain</option>
              <option value="user_synced">User-imported synchronized</option>
              <option value="user_plain">User-imported plain</option>
              <option value="local_lrc">Local .lrc (sync or plain)</option>
              <option value="local_txt">Local .txt</option>
              <option value="identity_mismatch">Identity mismatch</option>
              <option value="parse_failed">Parse failed</option>
              <option value="empty">Empty lyrics</option>
              <option value="no_local_lyrics">No local lyrics</option>
            </select>
          </div>

          {filteredEntries.length === 0 ? (
            <p className="diagnostics-none">
              No tracks match the selected coverage status.
            </p>
          ) : (
            <>
              <div
                className="lyrics-coverage-table"
                role="table"
                aria-label="Per-track lyrics coverage"
              >
                <div className="lyrics-coverage-row lyrics-coverage-row-header" role="row">
                  <span>Track file</span>
                  <span>Status</span>
                  <span>Selected source / reason</span>
                  <span>Lines</span>
                </div>
                {shownEntries.map((entry) => (
                  <div
                    className="lyrics-coverage-row"
                    role="row"
                    key={entry.trackId}
                    title={entry.selectionReason || undefined}
                  >
                    <span className="lyrics-coverage-file">
                      <strong>{entry.fileName}</strong>
                      <small>
                        {[entry.title, entry.artist].filter(Boolean).join(" · ") ||
                          "—"}
                      </small>
                    </span>
                    <span
                      className={`lyrics-coverage-status status-${entry.status}`}
                    >
                      {coverageStatusLabel(entry.status)}
                    </span>
                    <span className="lyrics-coverage-detail">
                      {entry.selectedDetail || entry.reason || "—"}
                    </span>
                    <span className="lyrics-coverage-lines">
                      {entry.synchronized
                        ? `${entry.lineCount} timed`
                        : entry.lineCount
                          ? `${entry.lineCount} plain`
                          : "—"}
                    </span>
                  </div>
                ))}
              </div>
              <div className="lyrics-coverage-more">
                <span>
                  Showing {shownEntries.length} of {filteredEntries.length}{" "}
                  matching tracks.
                </span>
                {shownEntries.length < filteredEntries.length && (
                  <button
                    type="button"
                    className="settings-small-button"
                    onClick={() => setVisibleLimit((limit) => limit + PAGE_SIZE)}
                  >
                    Show more
                  </button>
                )}
              </div>
            </>
          )}
        </>
      ) : loading ? (
        <p className="diagnostics-none">Running library lyrics coverage audit…</p>
      ) : null}
    </section>
  );
}

export default memo(LyricsCoverageAudit);
