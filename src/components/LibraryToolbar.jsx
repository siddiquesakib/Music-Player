import { memo } from "react";
import {
  scanCategoryLabel,
  scanIssueDisplayPath,
  summarizeScanReport,
} from "../scanDiagnostics";

function LibraryToolbar({
  folders,
  action,
  progress,
  report,
  error,
  onAddFolder,
  onRescan,
  onRemoveFolder,
}) {
  const busy = action !== null;
  const isScanning = action === "scanning";
  const hasFolders = folders.length > 0;
  const scanSummary = summarizeScanReport(report);
  const excludedIssues = scanSummary
    ? [...scanSummary.skippedFiles, ...scanSummary.metadataIssues]
    : [];
  const diagnosticRows = scanSummary
    ? [
        ["Total files seen", scanSummary.filesSeen],
        ["Total audio files discovered", scanSummary.totalAudioFiles],
        ["Supported FLAC/WAV discovered", scanSummary.supportedAudioFiles],
        ["Active library tracks", scanSummary.activeTracks],
        ["Offline preserved tracks", scanSummary.offlineTracks],
        ["New tracks imported", scanSummary.newTracks],
        ["Already-known tracks", scanSummary.existingTracks],
        ["Unsupported audio files", scanSummary.unsupportedAudioFiles],
        ["Other excluded files/entries", scanSummary.otherExcludedFiles],
        ["Access errors", scanSummary.accessErrors],
        ["Decoding errors", scanSummary.decodingErrors],
        ["Metadata fallback imports", scanSummary.metadataFallbackTracks],
        ["Database errors", scanSummary.databaseErrors],
      ]
    : [];
  const addLabel =
    action === "picking" || action === "adding" ? "Adding…" : "Add Folder";

  return (
    <section className="library-panel" aria-label="Music library">
      <div className="library-actions">
        <button
          type="button"
          className="library-button library-button-primary"
          onClick={onAddFolder}
          disabled={busy}
          title="Add music folder (Ctrl+O)"
        >
          {addLabel}
        </button>
        <button
          type="button"
          className="library-button"
          onClick={onRescan}
          disabled={busy || !hasFolders}
        >
          {isScanning ? "Scanning…" : "Rescan"}
        </button>
        <div className="library-folders">
          {folders.length === 0 ? (
            <span className="library-hint">No music folders selected.</span>
          ) : (
            folders.map((folder) => (
              <span className="folder-chip" key={folder.id} title={folder.path}>
                <span className="folder-chip-path">{folder.path}</span>
                <span
                  className="folder-chip-count"
                  title={`${folder.trackCount} indexed ${
                    folder.trackCount === 1 ? "track" : "tracks"
                  }`}
                >
                  {folder.trackCount}
                </span>
                <button
                  type="button"
                  className="folder-chip-remove"
                  aria-label={`Remove folder ${folder.path}`}
                  title="Remove folder"
                  onClick={() => onRemoveFolder(folder.id)}
                  disabled={busy}
                >
                  ×
                </button>
              </span>
            ))
          )}
        </div>
      </div>

      {isScanning && progress && (
        <div className="library-status" role="status">
          <span>
            Scanning folder{" "}
            {Math.min(progress.foldersScanned + 1, progress.foldersTotal)} of{" "}
            {progress.foldersTotal} · {progress.filesSeen} files seen ·{" "}
            {progress.tracksIndexed} tracks indexed · {progress.skippedCount}{" "}
            skipped
          </span>
          {progress.currentFolder && (
            <span className="library-current" title={progress.currentFolder}>
              {progress.currentFolder}
            </span>
          )}
        </div>
      )}
      {isScanning && !progress && (
        <div className="library-status" role="status">
          Preparing scan…
        </div>
      )}
      {action === "adding" && (
        <div className="library-status" role="status">
          Adding folder…
        </div>
      )}
      {action === "removing" && (
        <div className="library-status" role="status">
          Removing folder…
        </div>
      )}

      {error && (
        <div className="library-error" role="alert">
          {error}
        </div>
      )}

      {!isScanning && scanSummary && (
        <div className="library-report" role="status">
          <div className="library-report-headline">
            Last scan: {scanSummary.activeTracks}{" "}
            {scanSummary.activeTracks === 1 ? "active track" : "active tracks"}{" "}
            · {scanSummary.totalAudioFiles} audio discovered ·{" "}
            {scanSummary.supportedAudioFiles} supported FLAC/WAV ·{" "}
            {scanSummary.unsupportedAudioFiles} unsupported audio ·{" "}
            {scanSummary.otherExcludedFiles} other excluded
          </div>
          <div
            className={`scan-match-status${scanSummary.activeMatchesSupported ? " matches" : " differs"}`}
          >
            {scanSummary.activeMatchesSupported
              ? "Active library tracks match the supported FLAC/WAV files discovered."
              : `Active tracks (${scanSummary.activeTracks}) vs supported files discovered (${scanSummary.supportedAudioFiles}) — difference ${scanSummary.difference}${
                  scanSummary.differenceExplanation
                    ? `: ${scanSummary.differenceExplanation}`
                    : ""
                }.`}
          </div>
          <details className="library-skipped library-diagnostics-details">
            <summary>
              Show scan diagnostics
              {excludedIssues.length > 0
                ? ` and ${excludedIssues.length} excluded/issue ${
                    excludedIssues.length === 1 ? "entry" : "entries"
                  }`
                : ""}
            </summary>
            <dl className="scan-diagnostics-grid" aria-label="Scan diagnostics">
              {diagnosticRows.map(([label, value]) => (
                <div key={label} className="scan-diagnostic-item">
                  <dt>{label}</dt>
                  <dd>{value}</dd>
                </div>
              ))}
            </dl>
            {excludedIssues.length > 0 && (
              <ul className="scan-issue-list">
                {excludedIssues.map((issue, index) => (
                  <li key={`${issue.category}-${issue.relativePath}-${index}`}>
                    <span className="skipped-path" title={issue.relativePath}>
                      {scanIssueDisplayPath(issue)}
                    </span>
                    <span className="skipped-category">
                      [{scanCategoryLabel(issue.category)}]
                    </span>
                    <span className="skipped-reason"> — {issue.reason}</span>
                  </li>
                ))}
              </ul>
            )}
          </details>
        </div>
      )}
    </section>
  );
}

export default memo(LibraryToolbar);
