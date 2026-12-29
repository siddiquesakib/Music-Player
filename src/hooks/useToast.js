import { useCallback, useEffect, useRef, useState } from "react";

const DEFAULT_DURATION_MS = 2600;

export function useToast(durationMs = DEFAULT_DURATION_MS) {
  const [toast, setToast] = useState(null);
  const timerRef = useRef(null);
  const sequenceRef = useRef(0);

  const dismiss = useCallback(() => {
    if (timerRef.current) {
      clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    setToast(null);
  }, []);

  const show = useCallback(
    (message, tone = "info") => {
      if (!message) return;
      const id = sequenceRef.current + 1;
      sequenceRef.current = id;
      setToast({ id, message, tone });
      if (timerRef.current) clearTimeout(timerRef.current);
      timerRef.current = setTimeout(() => {
        timerRef.current = null;
        setToast((current) => (current?.id === id ? null : current));
      }, durationMs);
    },
    [durationMs],
  );

  useEffect(
    () => () => {
      if (timerRef.current) {
        clearTimeout(timerRef.current);
        timerRef.current = null;
      }
    },
    [],
  );

  return { toast, show, dismiss };
}
