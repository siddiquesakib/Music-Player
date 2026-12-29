import { memo } from "react";

function Toast({ toast, onDismiss }) {
  if (!toast) return null;
  const isError = toast.tone === "error";
  return (
    <div
      className={`toast${isError ? " toast-error" : ""}`}
      role={isError ? "alert" : "status"}
      aria-live={isError ? "assertive" : "polite"}
    >
      <span className="toast-message">{toast.message}</span>
      <button
        type="button"
        className="toast-dismiss"
        aria-label="Dismiss notification"
        onClick={onDismiss}
      >
        ×
      </button>
    </div>
  );
}

export default memo(Toast);
