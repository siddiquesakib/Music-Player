import { memo } from "react";

function IconButton({
  label,
  onClick,
  disabled = false,
  children,
  className = "",
  active = false,
  pressed,
}) {
  const classes = ["icon-button", active ? "active" : "", className]
    .filter(Boolean)
    .join(" ");
  return (
    <button
      className={classes}
      type="button"
      aria-label={label}
      title={label}
      aria-pressed={pressed}
      onClick={onClick}
      disabled={disabled}
    >
      {children}
    </button>
  );
}

export default memo(IconButton);
