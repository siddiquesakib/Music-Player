export default function TopBar({
  title,
  canGoBack = false,
  canGoForward = false,
  onBack = null,
  onForward = null,
  onOpenDiagnostics = null,
}) {
  return (
    <header className="topbar">
      <div className="topbar-leading">
        <div className="history-nav" role="group" aria-label="Navigation history">
          <button
            type="button"
            className="history-nav-button"
            aria-label="Back"
            title="Back"
            onClick={onBack}
            disabled={!canGoBack || !onBack}
          >
            <svg
              viewBox="0 0 24 24"
              width="16"
              height="16"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="m15 18-6-6 6-6" />
            </svg>
          </button>
          <button
            type="button"
            className="history-nav-button"
            aria-label="Forward"
            title="Forward"
            onClick={onForward}
            disabled={!canGoForward || !onForward}
          >
            <svg
              viewBox="0 0 24 24"
              width="16"
              height="16"
              fill="none"
              stroke="currentColor"
              strokeWidth="2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
            >
              <path d="m9 18 6-6-6-6" />
            </svg>
          </button>
        </div>
        <h1 className="page-title">{title}</h1>
      </div>
      {onOpenDiagnostics && (
        <button
          type="button"
          className="topbar-diagnostics-button"
          onClick={onOpenDiagnostics}
          title="Developer diagnostics"
        >
          Diagnostics
        </button>
      )}
    </header>
  );
}
