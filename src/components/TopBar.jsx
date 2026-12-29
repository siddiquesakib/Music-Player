export default function TopBar({ title, onOpenDiagnostics = null }) {
  return (
    <header className="topbar">
      <h1 className="page-title">{title}</h1>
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
