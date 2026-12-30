import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { coverageStatusLabel } from "../lyricsUtils";
import { trackTitle } from "../trackFormat";
import LyricsCoverageAudit from "./LyricsCoverageAudit";

function errorMessage(err) {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && typeof err.message === "string") {
    return err.message;
  }
  return String(err);
}

function displayValue(value) {
  if (value == null || value === "") return "—";
  if (typeof value === "boolean") return value ? "Yes" : "No";
  return String(value);
}

function baseName(path) {
  if (!path) return "—";
  const parts = String(path).split(/[\\/]/);
  return parts[parts.length - 1] || "—";
}

function formatTime(ms) {
  if (!Number.isFinite(Number(ms)) || Number(ms) < 0) return "—";
  const totalSeconds = Math.floor(Number(ms) / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

export default function DiagnosticsPanel({
  onClose,
  audioError = null,
  playerState,
  activeTrack = null,
  currentEntryId = null,
  queueCount = 0,
  shuffle = false,
  repeatMode = "off",
}) {
  const [health, setHealth] = useState(null);
  const [diagnostics, setDiagnostics] = useState(null);
  const [engineState, setEngineState] = useState(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState(null);
  const [lastUpdated, setLastUpdated] = useState(null);
  const [lyricsDiagnostics, setLyricsDiagnostics] = useState(null);
  const [lyricsDiagnosticTrackId, setLyricsDiagnosticTrackId] = useState(null);
  const [lyricsLoading, setLyricsLoading] = useState(false);
  const [lyricsError, setLyricsError] = useState(null);
  const lyricsRequestRef = useRef(0);
  const lyricsTrackId = activeTrack?.id ?? null;

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const [nextHealth, nextDiagnostics, nextState] = await Promise.all([
        invoke("player_get_engine_health"),
        invoke("player_get_diagnostics"),
        invoke("player_get_state"),
      ]);
      setHealth(nextHealth && typeof nextHealth === "object" ? nextHealth : null);
      setDiagnostics(
        nextDiagnostics && typeof nextDiagnostics === "object"
          ? nextDiagnostics
          : null,
      );
      setEngineState(nextState && typeof nextState === "object" ? nextState : null);
      setError(null);
      setLastUpdated(new Date());
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setLoading(false);
    }
  }, []);

  const refreshLyrics = useCallback(async () => {
    const requestId = lyricsRequestRef.current + 1;
    lyricsRequestRef.current = requestId;
    if (lyricsTrackId == null) {
      setLyricsDiagnostics(null);
      setLyricsDiagnosticTrackId(null);
      setLyricsError(null);
      setLyricsLoading(false);
      return;
    }
    setLyricsLoading(true);
    setLyricsDiagnostics(null);
    setLyricsDiagnosticTrackId(null);
    setLyricsError(null);
    try {
      const result = await invoke("get_track_lyrics_diagnostics", {
        trackId: lyricsTrackId,
      });
      if (requestId !== lyricsRequestRef.current) return;
      setLyricsDiagnostics(result && typeof result === "object" ? result : null);
      setLyricsDiagnosticTrackId(lyricsTrackId);
      setLyricsError(null);
    } catch (err) {
      if (requestId === lyricsRequestRef.current) {
        setLyricsError(errorMessage(err));
      }
    } finally {
      if (requestId === lyricsRequestRef.current) {
        setLyricsLoading(false);
      }
    }
  }, [lyricsTrackId]);

  useEffect(() => {
    refresh();
    const interval = setInterval(refresh, 2000);
    return () => clearInterval(interval);
  }, [refresh]);

  useEffect(() => {
    refreshLyrics();
    return () => {
      lyricsRequestRef.current += 1;
    };
  }, [refreshLyrics]);

  function handleRefresh() {
    refresh();
    refreshLyrics();
  }

  useEffect(() => {
    function handleKeyDown(event) {
      if (event.key === "Escape") onClose?.();
    }
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onClose]);

  const healthClass =
    health?.healthy === true
      ? "diagnostics-badge healthy"
      : health?.healthy === false
        ? "diagnostics-badge unhealthy"
        : "diagnostics-badge";

  return (
    <div className="modal-backdrop" role="presentation" onClick={onClose}>
      <section
        className="diagnostics-panel"
        role="dialog"
        aria-modal="true"
        aria-label="Developer diagnostics"
        onClick={(event) => event.stopPropagation()}
      >
        <header className="diagnostics-header">
          <div>
            <h2 className="diagnostics-title">Developer Diagnostics</h2>
            <p className="diagnostics-subtitle">
              Live values from the audio engine and persistence layer
            </p>
          </div>
          <div className="diagnostics-header-actions">
            <button
              type="button"
              className="library-button"
              onClick={handleRefresh}
              disabled={loading || lyricsLoading}
            >
              {loading || lyricsLoading ? "Refreshing…" : "Refresh"}
            </button>
            <button
              type="button"
              className="track-details-close"
              aria-label="Close diagnostics"
              onClick={onClose}
            >
              ×
            </button>
          </div>
        </header>

        {error && (
          <div className="library-error" role="alert">
            {error}
          </div>
        )}

        <div className="diagnostics-grid">
          <section className="diagnostics-section" aria-label="Engine health">
            <h3>Engine Health</h3>
            <dl className="diagnostics-list">
              <div>
                <dt>Status</dt>
                <dd>
                  <span className={healthClass}>
                    {displayValue(health?.status)}
                  </span>
                </dd>
              </div>
              <div>
                <dt>Healthy</dt>
                <dd>{displayValue(health?.healthy)}</dd>
              </div>
              <div>
                <dt>Thread alive</dt>
                <dd>{displayValue(health?.threadAlive)}</dd>
              </div>
              <div>
                <dt>Last refreshed</dt>
                <dd>
                  {lastUpdated
                    ? lastUpdated.toLocaleTimeString()
                    : "—"}
                </dd>
              </div>
            </dl>
          </section>

          <section className="diagnostics-section" aria-label="Output metrics">
            <h3>Output / Callback Metrics</h3>
            <dl className="diagnostics-list">
              <div>
                <dt>Callbacks</dt>
                <dd>{displayValue(diagnostics?.callbackCount)}</dd>
              </div>
              <div>
                <dt>Underruns</dt>
                <dd>{displayValue(diagnostics?.underruns)}</dd>
              </div>
              <div>
                <dt>Delivered frames</dt>
                <dd>{displayValue(diagnostics?.deliveredFrames)}</dd>
              </div>
              <div>
                <dt>Output latency</dt>
                <dd>
                  {Number.isFinite(Number(diagnostics?.outputLatencyMs))
                    ? `${diagnostics.outputLatencyMs} ms`
                    : "—"}
                </dd>
              </div>
            </dl>
          </section>

          <section className="diagnostics-section" aria-label="Stall and recovery">
            <h3>Stall &amp; Recovery</h3>
            <dl className="diagnostics-list">
              <div>
                <dt>Stall count</dt>
                <dd>{displayValue(diagnostics?.stallCount)}</dd>
              </div>
              <div>
                <dt>Recovery attempts</dt>
                <dd>{displayValue(diagnostics?.recoveryAttempts)}</dd>
              </div>
              <div>
                <dt>Last diagnostics error</dt>
                <dd>{displayValue(diagnostics?.lastErrorKind)}</dd>
              </div>
            </dl>
          </section>

          <section className="diagnostics-section" aria-label="Playback state">
            <h3>Playback State</h3>
            <dl className="diagnostics-list">
              <div>
                <dt>Status</dt>
                <dd>{displayValue(engineState?.status ?? playerState?.status)}</dd>
              </div>
              <div>
                <dt>Playback ID</dt>
                <dd>{displayValue(engineState?.playbackId ?? playerState?.playbackId)}</dd>
              </div>
              <div>
                <dt>State revision</dt>
                <dd>
                  {displayValue(
                    engineState?.stateRevision ?? playerState?.stateRevision,
                  )}
                </dd>
              </div>
              <div>
                <dt>Position / duration</dt>
                <dd>
                  {formatTime(engineState?.positionMs ?? playerState?.positionMs)}{" "}
                  / {formatTime(engineState?.durationMs ?? playerState?.durationMs)}
                </dd>
              </div>
              <div>
                <dt>Volume</dt>
                <dd>
                  {Number.isFinite(
                    Number(engineState?.volume ?? playerState?.volume),
                  )
                    ? `${engineState?.volume ?? playerState?.volume}%`
                    : "—"}
                </dd>
              </div>
              <div>
                <dt>Track file</dt>
                <dd title={baseName(engineState?.path ?? playerState?.path)}>
                  {baseName(engineState?.path ?? playerState?.path)}
                </dd>
              </div>
            </dl>
          </section>

          <section className="diagnostics-section" aria-label="Audio format">
            <h3>Audio &amp; Output Format</h3>
            <dl className="diagnostics-list">
              <div>
                <dt>Source rate</dt>
                <dd>
                  {engineState?.sampleRate
                    ? `${engineState.sampleRate} Hz`
                    : "—"}
                </dd>
              </div>
              <div>
                <dt>Bits per sample</dt>
                <dd>{displayValue(engineState?.bitsPerSample)}</dd>
              </div>
              <div>
                <dt>Channels</dt>
                <dd>{displayValue(engineState?.channels)}</dd>
              </div>
              <div>
                <dt>Output rate</dt>
                <dd>
                  {engineState?.outputSampleRate
                    ? `${engineState.outputSampleRate} Hz`
                    : "—"}
                </dd>
              </div>
              <div>
                <dt>Output sample format</dt>
                <dd>{displayValue(engineState?.outputSampleFormat)}</dd>
              </div>
              <div>
                <dt>Output channels</dt>
                <dd>{displayValue(diagnostics?.outputChannels)}</dd>
              </div>
              <div>
                <dt>Channel mapping</dt>
                <dd>{displayValue(diagnostics?.outputChannelMapping)}</dd>
              </div>
              <div>
                <dt>Active output device</dt>
                <dd>{displayValue(diagnostics?.outputDevice)}</dd>
              </div>
              <div>
                <dt>Device fallback</dt>
                <dd>{displayValue(diagnostics?.outputDeviceFallback)}</dd>
              </div>
            </dl>
          </section>

          <section className="diagnostics-section" aria-label="Session information">
            <h3>Session &amp; Queue</h3>
            <dl className="diagnostics-list">
              <div>
                <dt>Active track</dt>
                <dd>{activeTrack ? trackTitle(activeTrack) : "—"}</dd>
              </div>
              <div>
                <dt>Queue entries</dt>
                <dd>{queueCount}</dd>
              </div>
              <div>
                <dt>Current entry</dt>
                <dd>{currentEntryId ? "Active" : "None"}</dd>
              </div>
              <div>
                <dt>Shuffle / repeat</dt>
                <dd>
                  {shuffle ? "On" : "Off"} / {repeatMode}
                </dd>
              </div>
            </dl>
          </section>

          <section className="diagnostics-section diagnostics-section-wide" aria-label="Lyrics diagnostics">
            <h3>Lyrics Source Diagnostics</h3>
            {lyricsError && (
              <div className="library-error" role="alert">
                {lyricsError}
              </div>
            )}
            {lyricsLoading && !lyricsDiagnostics ? (
              <p className="diagnostics-none">Loading lyrics diagnostics…</p>
            ) : lyricsTrackId == null ? (
              <p className="diagnostics-none">No active track selected.</p>
            ) : lyricsDiagnostics &&
              lyricsDiagnosticTrackId === lyricsTrackId ? (
              <>
                <dl className="diagnostics-list diagnostics-list-wide">
                  <div>
                    <dt>Audio file</dt>
                    <dd>{displayValue(lyricsDiagnostics.audioFileName)}</dd>
                  </div>
                  <div>
                    <dt>Track identity</dt>
                    <dd>
                      {displayValue(lyricsDiagnostics.trackTitle)} —{" "}
                      {displayValue(lyricsDiagnostics.trackArtist)}
                    </dd>
                  </div>
                  <div>
                    <dt>Embedded detected</dt>
                    <dd>{displayValue(lyricsDiagnostics.embeddedDetected)}</dd>
                  </div>
                  <div>
                    <dt>Embedded types</dt>
                    <dd>
                      {Array.isArray(lyricsDiagnostics.embeddedTypes) &&
                      lyricsDiagnostics.embeddedTypes.length > 0
                        ? lyricsDiagnostics.embeddedTypes.join(", ")
                        : "—"}
                    </dd>
                  </div>
                  <div>
                    <dt>Embedded tags</dt>
                    <dd>
                      {Array.isArray(lyricsDiagnostics.embeddedTags) &&
                      lyricsDiagnostics.embeddedTags.length > 0
                        ? lyricsDiagnostics.embeddedTags.join(", ")
                        : "—"}
                    </dd>
                  </div>
                  <div>
                    <dt>Language</dt>
                    <dd>{displayValue(lyricsDiagnostics.embeddedLanguage)}</dd>
                  </div>
                  <div>
                    <dt>Selected source</dt>
                    <dd>{displayValue(lyricsDiagnostics.selectedSource)}</dd>
                  </div>
                  <div>
                    <dt>Selected detail</dt>
                    <dd>{displayValue(lyricsDiagnostics.selectedDetail)}</dd>
                  </div>
                  <div>
                    <dt>Coverage status</dt>
                    <dd>
                      {coverageStatusLabel(lyricsDiagnostics.coverageStatus)}
                    </dd>
                  </div>
                  <div>
                    <dt>Coverage reason</dt>
                    <dd>{displayValue(lyricsDiagnostics.coverageReason)}</dd>
                  </div>
                  <div>
                    <dt>Selection reason</dt>
                    <dd>{displayValue(lyricsDiagnostics.selectionReason)}</dd>
                  </div>
                  <div>
                    <dt>Parsed lines</dt>
                    <dd>
                      {displayValue(lyricsDiagnostics.lineCount)} total ·{" "}
                      {displayValue(lyricsDiagnostics.timestampedLineCount)}{" "}
                      timestamped ·{" "}
                      {displayValue(lyricsDiagnostics.malformedLineCount)}{" "}
                      malformed ·{" "}
                      {lyricsDiagnostics.synchronized ? "synchronized" : "plain"}
                    </dd>
                  </div>
                  <div>
                    <dt>Plain text</dt>
                    <dd>
                      {displayValue(lyricsDiagnostics.plainTextLines)} lines ·{" "}
                      {displayValue(lyricsDiagnostics.plainTextLength)} chars
                    </dd>
                  </div>
                  <div>
                    <dt>Sync adjustment</dt>
                    <dd>
                      {Number.isFinite(Number(lyricsDiagnostics.syncOffsetMs))
                        ? `${lyricsDiagnostics.syncOffsetMs} ms`
                        : "—"}
                    </dd>
                  </div>
                  <div>
                    <dt>User lyrics saved</dt>
                    <dd>{displayValue(lyricsDiagnostics.userLyricsPresent)}</dd>
                  </div>
                  <div>
                    <dt>User lyrics file</dt>
                    <dd>
                      {displayValue(
                        lyricsDiagnostics.userLyricsSourceFileName,
                      )}
                    </dd>
                  </div>
                  <div>
                    <dt>User lyrics synchronized</dt>
                    <dd>
                      {displayValue(lyricsDiagnostics.userLyricsSynchronized)}
                    </dd>
                  </div>
                </dl>

                {Array.isArray(lyricsDiagnostics.embeddedErrors) &&
                  lyricsDiagnostics.embeddedErrors.length > 0 && (
                    <div className="diagnostics-message-block">
                      <span className="diagnostics-message-label">
                        Embedded extraction errors
                      </span>
                      <ul>
                        {lyricsDiagnostics.embeddedErrors.map((message, index) => (
                          <li key={index}>{message}</li>
                        ))}
                      </ul>
                    </div>
                  )}

                {Array.isArray(lyricsDiagnostics.sidecarCandidates) &&
                  lyricsDiagnostics.sidecarCandidates.length > 0 && (
                    <div className="diagnostics-message-block">
                      <span className="diagnostics-message-label">
                        Sidecar candidates
                      </span>
                      <ul className="diagnostics-candidate-list">
                        {lyricsDiagnostics.sidecarCandidates.map(
                          (candidate, index) => (
                            <li key={`${candidate.fileName}-${index}`}>
                              <strong>{candidate.fileName}</strong>{" "}
                              ({displayValue(candidate.format)})
                              {candidate.selected ? " · selected" : ""}
                              {candidate.accepted
                                ? " · accepted"
                                : ` · rejected: ${displayValue(candidate.reason)}`}
                              {candidate.accepted
                                ? ` · ${candidate.lineCount} lines, ${candidate.timestampedLineCount} timestamped, ${
                                    candidate.synchronized
                                      ? "synchronized"
                                      : "plain"
                                  }`
                                : ""}
                              {candidate.matchReason
                                ? ` · matched by: ${candidate.matchReason}`
                                : ""}
                            </li>
                          ),
                        )}
                      </ul>
                    </div>
                  )}

                {Array.isArray(lyricsDiagnostics.parseErrors) &&
                  lyricsDiagnostics.parseErrors.length > 0 && (
                    <div className="diagnostics-message-block">
                      <span className="diagnostics-message-label">
                        Parse errors
                      </span>
                      <ul>
                        {lyricsDiagnostics.parseErrors.map((message, index) => (
                          <li key={index}>{message}</li>
                        ))}
                      </ul>
                    </div>
                  )}

                {Array.isArray(lyricsDiagnostics.rejectedReasons) &&
                  lyricsDiagnostics.rejectedReasons.length > 0 && (
                    <div className="diagnostics-message-block">
                      <span className="diagnostics-message-label">
                        Rejected candidate reasons
                      </span>
                      <ul>
                        {lyricsDiagnostics.rejectedReasons.map(
                          (message, index) => (
                            <li key={index}>{message}</li>
                          ),
                        )}
                      </ul>
                    </div>
                  )}
              </>
            ) : (
              <p className="diagnostics-none">
                No lyrics diagnostics available.
              </p>
            )}
          </section>

          <LyricsCoverageAudit />

          <section className="diagnostics-section diagnostics-section-wide" aria-label="Last structured error">
            <h3>Last Structured Audio Error</h3>
            {audioError ? (
              <dl className="diagnostics-list diagnostics-list-wide">
                <div>
                  <dt>Kind</dt>
                  <dd>{displayValue(audioError.kind)}</dd>
                </div>
                <div>
                  <dt>Message</dt>
                  <dd>{displayValue(audioError.message)}</dd>
                </div>
                <div>
                  <dt>Recoverable</dt>
                  <dd>{displayValue(audioError.recoverable)}</dd>
                </div>
                <div>
                  <dt>Playback ID</dt>
                  <dd>{displayValue(audioError.playbackId)}</dd>
                </div>
                <div>
                  <dt>State revision</dt>
                  <dd>{displayValue(audioError.stateRevision)}</dd>
                </div>
                <div>
                  <dt>Source</dt>
                  <dd>{displayValue(audioError.source)}</dd>
                </div>
              </dl>
            ) : (
              <p className="diagnostics-none">No structured audio error recorded.</p>
            )}
          </section>
        </div>
      </section>
    </div>
  );
}
