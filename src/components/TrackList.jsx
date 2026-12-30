import { memo } from "react";
import TrackRow from "./TrackRow";
import { defaultDirectionForField } from "../libraryUtils";

function SortHeaderButton({ field, label, className, sort, onSortChange }) {
  const isActive = sort?.field === field;
  const arrow = isActive ? (sort.direction === "asc" ? " ↑" : " ↓") : "";

  function handleClick() {
    if (!onSortChange) return;
    if (isActive) {
      onSortChange({
        field,
        direction: sort.direction === "asc" ? "desc" : "asc",
      });
    } else {
      onSortChange({
        field,
        direction: defaultDirectionForField(field),
      });
    }
  }

  return (
    <button
      type="button"
      className={`track-header-sort${className ? ` ${className}` : ""}${isActive ? " active" : ""}`}
      onClick={handleClick}
      aria-label={`Sort by ${label}${isActive ? (sort.direction === "asc" ? " ascending" : " descending") : ""}`}
    >
      {label}
      {arrow}
    </button>
  );
}

function TrackList({
  tracks,
  activeTrackPath,
  isPlaying = false,
  selectedTrackId = null,
  showTrackNumber = false,
  showArtwork = true,
  selectionEnabled = false,
  selectedTrackIdSet = null,
  allSelected = false,
  someSelected = false,
  sort = null,
  onSortChange = null,
  trackActions = null,
  onSelect,
  onPlayTrack = null,
  onToggleSelect,
  onOpenArtist = null,
  onOpenAlbum = null,
  onToggleSelectAll,
  onShowDetails,
}) {
  const sortable = Boolean(sort && onSortChange);
  const headerClass = `track-list-header${selectionEnabled ? " track-list-header-selectable" : ""}${showTrackNumber ? " track-list-header-numbered" : ""}${!showArtwork ? " track-list-header-no-art" : ""}`;

  return (
    <div className="track-list">
      <div className={headerClass}>
        {selectionEnabled && (
          <span className="track-select-header">
            <input
              type="checkbox"
              className="track-select-checkbox"
              checked={allSelected}
              ref={(input) => {
                if (input) {
                  input.indeterminate = Boolean(someSelected && !allSelected);
                }
              }}
              onChange={() => onToggleSelectAll?.()}
              disabled={tracks.length === 0}
              aria-label={
                allSelected
                  ? "Deselect all shown tracks"
                  : "Select all shown tracks"
              }
              title={
                allSelected ? "Deselect all shown tracks" : "Select all shown tracks"
              }
            />
          </span>
        )}
        {showTrackNumber && <span className="track-number">#</span>}
        {showArtwork && <span />}
        {sortable ? (
          <SortHeaderButton
            field="title"
            label="Title"
            className="track-title"
            sort={sort}
            onSortChange={onSortChange}
          />
        ) : (
          <span className="track-title">Title</span>
        )}
        {sortable ? (
          <SortHeaderButton
            field="artist"
            label="Artist"
            className="track-artist"
            sort={sort}
            onSortChange={onSortChange}
          />
        ) : (
          <span className="track-artist">Artist</span>
        )}
        {sortable ? (
          <SortHeaderButton
            field="album"
            label="Album"
            className="track-album"
            sort={sort}
            onSortChange={onSortChange}
          />
        ) : (
          <span className="track-album">Album</span>
        )}
        <span className="track-format">Format</span>
        {sortable ? (
          <SortHeaderButton
            field="duration"
            label="Duration"
            className="track-duration"
            sort={sort}
            onSortChange={onSortChange}
          />
        ) : (
          <span className="track-duration">Duration</span>
        )}
        <span />
      </div>
      {tracks.map((track) => (
        <TrackRow
          key={track.id}
          track={track}
          isActive={track.path === activeTrackPath}
          isPlaying={isPlaying && track.path === activeTrackPath}
          isSelected={selectedTrackId != null && track.id === selectedTrackId}
          showTrackNumber={showTrackNumber}
          showArtwork={showArtwork}
          selectionEnabled={selectionEnabled}
          isChecked={
            selectionEnabled &&
            selectedTrackIdSet != null &&
            selectedTrackIdSet.has(track.id)
          }
          actions={trackActions}
          onSelect={onSelect}
          onPlay={onPlayTrack}
          onToggleSelect={onToggleSelect}
          onOpenArtist={onOpenArtist}
          onOpenAlbum={onOpenAlbum}
          onShowDetails={onShowDetails}
        />
      ))}
    </div>
  );
}

export default memo(TrackList);
