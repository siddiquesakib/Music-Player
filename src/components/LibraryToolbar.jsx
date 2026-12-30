import { memo } from "react";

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

      {!isScanning && report && (
        <div className="library-report" role="status">
          Last scan: {report.tracksIndexed}{" "}
          {report.tracksIndexed === 1 ? "track" : "tracks"} from{" "}
          {report.filesSeen} {report.filesSeen === 1 ? "file" : "files"} in{" "}
          {report.foldersScanned}{" "}
          {report.foldersScanned === 1 ? "folder" : "folders"}
          {report.skippedCount > 0 && ` · ${report.skippedCount} skipped`}
          {report.skippedFiles.length > 0 && (
            <details className="library-skipped">
              <summary>
                Show skipped files ({report.skippedFiles.length}
                {report.skippedCount > report.skippedFiles.length
                  ? ` of ${report.skippedCount}`
                  : ""}
                )
              </summary>
              <ul>
                {report.skippedFiles.map((issue, index) => (
                  <li key={`${issue.path}-${index}`}>
                    <span className="skipped-path" title={issue.path}>
                      {issue.path}
                    </span>
                    <span className="skipped-reason"> — {issue.reason}</span>
                  </li>
                ))}
              </ul>
            </details>
          )}
        </div>
      )}
    </section>
  );
}

export default memo(LibraryToolbar);
