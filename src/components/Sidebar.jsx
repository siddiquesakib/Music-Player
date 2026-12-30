import { memo } from "react";
import appIcon from "../assets/app-icon.png";

const NAV_ITEMS = [
  { key: "songs", label: "All Songs" },
  { key: "albums", label: "Albums" },
  { key: "artists", label: "Artists" },
];

function Sidebar({
  activeView,
  counts,
  onSelect,
  playlists = [],
  activePlaylistId = null,
  onSelectPlaylist,
  onCreatePlaylist,
  onOpenSettings,
}) {
  return (
    <aside className="sidebar">
      <div className="sidebar-brand">
        <img
          className="sidebar-brand-icon"
          src={appIcon}
          alt=""
          width="22"
          height="22"
          aria-hidden="true"
        />
        <span className="sidebar-brand-name">My Music Player</span>
      </div>
      <nav className="sidebar-nav" aria-label="Library navigation">
        {NAV_ITEMS.map((item) => {
          const count = counts?.[item.key];
          return (
            <button
              key={item.key}
              type="button"
              className={`sidebar-item${activeView === item.key ? " active" : ""}`}
              aria-current={activeView === item.key ? "page" : undefined}
              onClick={() => onSelect(item.key)}
            >
              <span>{item.label}</span>
              {Number.isFinite(count) && count > 0 && (
                <span className="sidebar-count">{count}</span>
              )}
            </button>
          );
        })}
      </nav>

      <section className="sidebar-section" aria-label="Playlists">
        <div className="sidebar-section-header">
          <span className="sidebar-section-title">Playlists</span>
          <button
            type="button"
            className="sidebar-add-button"
            aria-label="Create playlist"
            title="Create playlist (Ctrl+N)"
            onClick={onCreatePlaylist}
          >
            +
          </button>
        </div>
        {playlists.length === 0 ? (
          <p className="sidebar-empty">No playlists yet</p>
        ) : (
          <div className="sidebar-playlists" role="list">
            {playlists.map((playlist) => {
              const isActive =
                activeView === "playlists" &&
                activePlaylistId === playlist.id;
              return (
                <button
                  key={playlist.id}
                  type="button"
                  role="listitem"
                  className={`sidebar-item sidebar-playlist-item${isActive ? " active" : ""}`}
                  aria-current={isActive ? "page" : undefined}
                  title={playlist.name}
                  onClick={() => onSelectPlaylist?.(playlist.id)}
                >
                  <span className="sidebar-playlist-name">
                    {playlist.name}
                  </span>
                  <span className="sidebar-count">{playlist.trackCount}</span>
                </button>
              );
            })}
          </div>
        )}
      </section>

      <div className="sidebar-footer">
        <button
          type="button"
          className="sidebar-item sidebar-settings-button"
          onClick={onOpenSettings}
        >
          Settings
        </button>
      </div>
    </aside>
  );
}

export default memo(Sidebar);
