import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { countActiveFilters, defaultDirectionForField } from "../libraryUtils";

const SORT_OPTIONS = [
  { value: "title", label: "Title" },
  { value: "artist", label: "Artist" },
  { value: "album", label: "Album" },
  { value: "duration", label: "Duration" },
  { value: "added", label: "Recently Added" },
  { value: "trackNumber", label: "Track Number" },
];

const DROPDOWN_ROW_HEIGHT = 30;
const DROPDOWN_MAX_HEIGHT = 252;
const DROPDOWN_MENU_PADDING = 4;
const DROPDOWN_OVERSCAN = 4;
const DROPDOWN_MENU_WIDTH = 240;

function directionLabel(field, direction) {
  if (field === "duration") return direction === "asc" ? "Shortest" : "Longest";
  if (field === "added") return direction === "desc" ? "Newest" : "Oldest";
  if (field === "trackNumber") return direction === "asc" ? "1–9" : "9–1";
  return direction === "asc" ? "A–Z" : "Z–A";
}

function ChevronIcon() {
  return (
    <svg
      className="dropdown-chevron"
      viewBox="0 0 24 24"
      width="12"
      height="12"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M6 9l6 6 6-6" />
    </svg>
  );
}

function CheckIcon() {
  return (
    <svg
      className="dropdown-check"
      viewBox="0 0 24 24"
      width="13"
      height="13"
      fill="none"
      stroke="currentColor"
      strokeWidth="2.2"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M5 12.5l4.5 4.5L19 7.5" />
    </svg>
  );
}

function DropdownControl({
  value,
  options,
  onChange,
  ariaLabel,
  className = "",
  active = false,
}) {
  const [open, setOpen] = useState(false);
  const [highlighted, setHighlighted] = useState(-1);
  const [openUp, setOpenUp] = useState(false);
  const [alignRight, setAlignRight] = useState(false);
  const [menuHeight, setMenuHeight] = useState(DROPDOWN_MAX_HEIGHT);
  const [scrollTop, setScrollTop] = useState(0);

  const rootRef = useRef(null);
  const triggerRef = useRef(null);
  const menuRef = useRef(null);

  const selectedIndex = useMemo(
    () => options.findIndex((option) => option.value === value),
    [options, value],
  );
  const selectedOption =
    selectedIndex >= 0 ? options[selectedIndex] : options[0];

  const closeMenu = useCallback(() => {
    setOpen(false);
  }, []);

  const openMenu = useCallback(() => {
    const trigger = triggerRef.current;
    let nextMenuHeight = DROPDOWN_MAX_HEIGHT;
    if (trigger) {
      const rect = trigger.getBoundingClientRect();
      const bounds = rootRef.current
        ?.closest(".main")
        ?.getBoundingClientRect();
      const upper = bounds ? Math.max(bounds.top, 0) : 0;
      const lower = bounds
        ? Math.min(bounds.bottom, window.innerHeight)
        : window.innerHeight;
      const spaceBelow = Math.max(0, lower - rect.bottom - 6);
      const spaceAbove = Math.max(0, rect.top - upper - 6);
      const shouldOpenUp = spaceBelow < 280 && spaceAbove > spaceBelow;
      setOpenUp(shouldOpenUp);
      const available = shouldOpenUp ? spaceAbove : spaceBelow;
      nextMenuHeight = Math.max(
        120,
        Math.min(DROPDOWN_MAX_HEIGHT, Math.floor(available)),
      );
      setMenuHeight(nextMenuHeight);

      const leftEdge = bounds ? bounds.left : 0;
      const rightEdge = bounds ? bounds.right : window.innerWidth;
      const menuWidth = Math.min(DROPDOWN_MENU_WIDTH, window.innerWidth - 32);
      const spaceRight = rightEdge - rect.left;
      const spaceLeft = rect.right - leftEdge;
      setAlignRight(spaceRight < menuWidth && spaceLeft > spaceRight);
    }

    const startIndex = selectedIndex >= 0 ? selectedIndex : 0;
    const maxScroll = Math.max(
      0,
      options.length * DROPDOWN_ROW_HEIGHT +
        DROPDOWN_MENU_PADDING * 2 -
        nextMenuHeight,
    );
    const initialScroll = Math.min(
      maxScroll,
      Math.max(
        0,
        DROPDOWN_MENU_PADDING + startIndex * DROPDOWN_ROW_HEIGHT - 60,
      ),
    );
    setHighlighted(startIndex);
    setScrollTop(initialScroll);
    setOpen(true);
  }, [selectedIndex, options.length]);

  useEffect(() => {
    if (!open) return undefined;
    const root = rootRef.current;
    const container = root?.closest(".main");

    function handlePointerDown(event) {
      if (root && !root.contains(event.target)) closeMenu();
    }
    function handleResize() {
      closeMenu();
    }
    function handleBlur() {
      closeMenu();
    }

    window.addEventListener("mousedown", handlePointerDown);
    window.addEventListener("resize", handleResize);
    window.addEventListener("blur", handleBlur);
    container?.addEventListener("scroll", closeMenu, { passive: true });
    return () => {
      window.removeEventListener("mousedown", handlePointerDown);
      window.removeEventListener("resize", handleResize);
      window.removeEventListener("blur", handleBlur);
      container?.removeEventListener("scroll", closeMenu);
    };
  }, [open, closeMenu]);

  useLayoutEffect(() => {
    if (!open) return;
    const menu = menuRef.current;
    if (!menu) return;
    menu.scrollTop = scrollTop;
    // Only position the menu when it opens; scrolling is tracked separately.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  useLayoutEffect(() => {
    if (!open) return;
    const menu = menuRef.current;
    if (!menu) return;
    const top = DROPDOWN_MENU_PADDING + highlighted * DROPDOWN_ROW_HEIGHT;
    const bottom = top + DROPDOWN_ROW_HEIGHT;
    if (top < menu.scrollTop) {
      menu.scrollTop = top;
      setScrollTop(top);
    } else if (bottom > menu.scrollTop + menu.clientHeight) {
      const next = bottom - menu.clientHeight;
      menu.scrollTop = next;
      setScrollTop(next);
    }
  }, [highlighted, open]);

  function commitSelection(index) {
    const option = options[index];
    if (!option) return;
    if (option.value !== value) onChange(option.value);
    closeMenu();
    triggerRef.current?.focus();
  }

  function handleTriggerKeyDown(event) {
    if (!open) {
      if (
        event.key === "ArrowDown" ||
        event.key === "ArrowUp" ||
        event.key === "Enter" ||
        event.key === " "
      ) {
        event.preventDefault();
        openMenu();
      }
      return;
    }

    if (options.length === 0) {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeMenu();
      }
      return;
    }

    const lastIndex = options.length - 1;
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        setHighlighted((index) => (index >= lastIndex ? 0 : index + 1));
        break;
      case "ArrowUp":
        event.preventDefault();
        setHighlighted((index) => (index <= 0 ? lastIndex : index - 1));
        break;
      case "Home":
        event.preventDefault();
        setHighlighted(0);
        break;
      case "End":
        event.preventDefault();
        setHighlighted(lastIndex);
        break;
      case "Enter":
      case " ":
        event.preventDefault();
        commitSelection(highlighted);
        break;
      case "Escape":
        event.preventDefault();
        event.stopPropagation();
        closeMenu();
        break;
      case "Tab":
        closeMenu();
        break;
      default:
        break;
    }
  }

  const totalHeight = options.length * DROPDOWN_ROW_HEIGHT;
  const viewportHeight = Math.min(totalHeight, menuHeight);
  let start = 0;
  let end = 0;
  if (open) {
    const offset = Math.max(0, scrollTop - DROPDOWN_MENU_PADDING);
    start = Math.max(
      0,
      Math.floor(offset / DROPDOWN_ROW_HEIGHT) - DROPDOWN_OVERSCAN,
    );
    end = Math.min(
      options.length,
      Math.ceil((offset + viewportHeight) / DROPDOWN_ROW_HEIGHT) +
        DROPDOWN_OVERSCAN,
    );
  }
  const visibleOptions = open ? options.slice(start, end) : [];

  const triggerLabel = `${ariaLabel}: ${selectedOption?.label ?? ""}`;
  const triggerClassName = [
    "dropdown-trigger",
    active ? "active" : "",
    open ? "open" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div
      ref={rootRef}
      className={`dropdown ${className}`.trim()}
      onKeyDown={handleTriggerKeyDown}
    >
      <button
        ref={triggerRef}
        type="button"
        className={triggerClassName}
        onClick={() => (open ? closeMenu() : openMenu())}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={triggerLabel}
        title={selectedOption?.label}
      >
        {active && <span className="dropdown-active-dot" aria-hidden="true" />}
        <span className="dropdown-value">{selectedOption?.label ?? ""}</span>
        <ChevronIcon />
      </button>
      {open && (
        <div
          ref={menuRef}
          className={`dropdown-menu${alignRight ? " align-right" : ""}${openUp ? " open-up" : ""}`}
          role="listbox"
          aria-label={ariaLabel}
          tabIndex={-1}
          style={{ maxHeight: menuHeight }}
          onScroll={(event) => setScrollTop(event.currentTarget.scrollTop)}
        >
          <div
            className="dropdown-menu-spacer"
            style={{ height: totalHeight }}
          >
            {visibleOptions.map((option, offset) => {
              const index = start + offset;
              const isSelected = option.value === value;
              const isHighlighted = index === highlighted;
              const optionClassName = [
                "dropdown-option",
                isSelected ? "selected" : "",
                isHighlighted ? "highlighted" : "",
              ]
                .filter(Boolean)
                .join(" ");
              return (
                <button
                  key={option.value === "" ? "__all__" : option.value}
                  type="button"
                  role="option"
                  tabIndex={-1}
                  aria-selected={isSelected}
                  className={optionClassName}
                  style={{ top: index * DROPDOWN_ROW_HEIGHT }}
                  onMouseEnter={() => setHighlighted(index)}
                  onClick={() => commitSelection(index)}
                >
                  <span className="dropdown-option-label">{option.label}</span>
                  {isSelected && <CheckIcon />}
                </button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}

function LibraryControls({
  searchInputRef,
  query,
  onQueryChange,
  filters,
  onFilterChange,
  onClearFilters,
  filterOptions,
  sort,
  onSortChange,
  showSort = true,
  resultSummary,
  selectionBar = null,
}) {
  const activeFilterCount = countActiveFilters(filters);
  const sectionRef = useRef(null);

  const artistOptions = useMemo(
    () => [{ value: "", label: "All artists" }, ...filterOptions.artists],
    [filterOptions.artists],
  );
  const albumOptions = useMemo(
    () => [{ value: "", label: "All albums" }, ...filterOptions.albums],
    [filterOptions.albums],
  );
  const genreOptions = useMemo(
    () => [{ value: "", label: "All genres" }, ...filterOptions.genres],
    [filterOptions.genres],
  );

  function handleToggleDirection() {
    onSortChange({
      field: sort.field,
      direction: sort.direction === "asc" ? "desc" : "asc",
    });
  }

  useLayoutEffect(() => {
    const node = sectionRef.current;
    const scroller = node?.closest(".main-scroll");
    if (!node || !scroller) return undefined;
    function updateStickyOffset() {
      const height = Math.ceil(node.getBoundingClientRect().height);
      scroller.style.setProperty(
        "--library-controls-sticky-height",
        `${height}px`,
      );
    }
    updateStickyOffset();
    const observer =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(updateStickyOffset)
        : null;
    if (observer) {
      observer.observe(node);
    } else {
      window.addEventListener("resize", updateStickyOffset);
    }
    return () => {
      if (observer) observer.disconnect();
      else window.removeEventListener("resize", updateStickyOffset);
      scroller.style.removeProperty("--library-controls-sticky-height");
    };
  }, []);

  return (
    <section
      ref={sectionRef}
      className="library-controls"
      aria-label="Search, filter, and sort"
    >
      <div className="library-controls-top">
        <div className={`search-field${query ? " has-query" : ""}`}>
          <svg
            className="search-icon"
            viewBox="0 0 24 24"
            width="15"
            height="15"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <circle cx="11" cy="11" r="7" />
            <line x1="20" y1="20" x2="16.2" y2="16.2" />
          </svg>
          <input
            ref={searchInputRef}
            type="search"
            className="search-input"
            value={query}
            onChange={(event) => onQueryChange(event.target.value)}
            placeholder="Search library…"
            aria-label="Search music library"
            title="Search library (Ctrl+F)"
            spellCheck={false}
          />
          {query ? (
            <button
              type="button"
              className="search-clear"
              aria-label="Clear search"
              title="Clear search (Esc)"
              onClick={() => {
                onQueryChange("");
                searchInputRef?.current?.focus();
              }}
            >
              <svg
                viewBox="0 0 24 24"
                width="13"
                height="13"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                aria-hidden="true"
              >
                <path d="M6 6l12 12M18 6L6 18" />
              </svg>
            </button>
          ) : (
            <kbd className="search-shortcut" aria-hidden="true">
              Ctrl+F
            </kbd>
          )}
        </div>

        {showSort && (
          <div className="sort-control">
            <span className="control-label" aria-hidden="true">
              Sort
            </span>
            <DropdownControl
              className="sort-dropdown"
              ariaLabel="Sort tracks by"
              value={sort.field}
              options={SORT_OPTIONS}
              onChange={(field) =>
                onSortChange({
                  field,
                  direction: defaultDirectionForField(field),
                })
              }
            />
            <button
              type="button"
              className="sort-direction-button"
              onClick={handleToggleDirection}
              aria-label={`Sort direction: ${directionLabel(sort.field, sort.direction)}. Click to reverse.`}
              title="Reverse sort order"
            >
              <svg
                viewBox="0 0 24 24"
                width="13"
                height="13"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden="true"
              >
                {sort.direction === "asc" ? (
                  <path d="M12 19V5M5 12l7-7 7 7" />
                ) : (
                  <path d="M12 5v14M5 12l7 7 7-7" />
                )}
              </svg>
              <span>{directionLabel(sort.field, sort.direction)}</span>
            </button>
          </div>
        )}
      </div>

      <div className="library-controls-bottom">
        <div className="filter-group" role="group" aria-label="Filters">
          <div
            className="format-segmented"
            role="group"
            aria-label="Audio format"
          >
            <button
              type="button"
              className={`segment-button${filters.format === "" ? " active" : ""}`}
              onClick={() => onFilterChange("format", "")}
              aria-pressed={filters.format === ""}
            >
              All
            </button>
            {filterOptions.formats.map((fmt) => (
              <button
                key={fmt.value}
                type="button"
                className={`segment-button${filters.format === fmt.value ? " active" : ""}`}
                onClick={() =>
                  onFilterChange(
                    "format",
                    filters.format === fmt.value ? "" : fmt.value,
                  )
                }
                aria-pressed={filters.format === fmt.value}
              >
                {fmt.label}
              </button>
            ))}
          </div>

          <div className="filter-dropdowns">
            <DropdownControl
              className="filter-dropdown"
              ariaLabel="Filter by artist"
              value={filters.artist}
              options={artistOptions}
              onChange={(value) => onFilterChange("artist", value)}
              active={Boolean(filters.artist)}
            />
            <DropdownControl
              className="filter-dropdown"
              ariaLabel="Filter by album"
              value={filters.album}
              options={albumOptions}
              onChange={(value) => onFilterChange("album", value)}
              active={Boolean(filters.album)}
            />
            <DropdownControl
              className="filter-dropdown"
              ariaLabel="Filter by genre"
              value={filters.genre}
              options={genreOptions}
              onChange={(value) => onFilterChange("genre", value)}
              active={Boolean(filters.genre)}
            />
          </div>

          {activeFilterCount > 0 && (
            <button
              type="button"
              className="filter-clear-button"
              onClick={onClearFilters}
              aria-label={`Clear ${activeFilterCount} active ${
                activeFilterCount === 1 ? "filter" : "filters"
              }`}
              title="Clear all active filters"
            >
              <svg
                viewBox="0 0 24 24"
                width="12"
                height="12"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                aria-hidden="true"
              >
                <path d="M6 6l12 12M18 6L6 18" />
              </svg>
              <span>Clear filters</span>
              <span className="filter-count-badge" aria-hidden="true">
                {activeFilterCount}
              </span>
            </button>
          )}
        </div>

        {resultSummary && (
          <span className="library-result-count" aria-live="polite">
            {resultSummary}
          </span>
        )}
      </div>
      {selectionBar}
    </section>
  );
}

export default memo(LibraryControls);
