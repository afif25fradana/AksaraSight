import React, {
  createContext,
  useContext,
  useState,
  useCallback,
  useMemo,
  useRef,
  useEffect,
} from 'react';
import type { ToastItem, ToastType } from '../types';

export interface ToastActionsValue {
  addToast: (type: ToastType, message: string, duration?: number) => void;
  removeToast: (id: string) => void;
  dismissToast: (id: string) => void;
  toast: {
    info: (message: string, duration?: number) => void;
    success: (message: string, duration?: number) => void;
    warning: (message: string, duration?: number) => void;
    error: (message: string, duration?: number) => void;
  };
}

const ToastStateContext = createContext<ToastItem[] | null>(null);
const ToastActionsContext = createContext<ToastActionsValue | null>(null);

let toastCounter = 0;

export const ToastProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const timersRef = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());

  useEffect(() => {
    const timers = timersRef.current;
    return () => {
      timers.forEach((timer) => clearTimeout(timer));
      timers.clear();
    };
  }, []);

  const removeToast = useCallback((id: string) => {
    const timer = timersRef.current.get(id);
    if (timer !== undefined) {
      clearTimeout(timer);
      timersRef.current.delete(id);
    }
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const addToast = useCallback(
    (type: ToastType, message: string, duration = 4500) => {
      const id = `toast-${++toastCounter}-${Date.now()}`;
      setToasts((prev) => {
        if (prev.length >= 5) {
          const evicted = prev.slice(0, prev.length - 4);
          for (const item of evicted) {
            const evictedTimer = timersRef.current.get(item.id);
            if (evictedTimer !== undefined) {
              clearTimeout(evictedTimer);
              timersRef.current.delete(item.id);
            }
          }
        }
        return [...prev.slice(-4), { id, type, message }];
      });

      if (duration > 0) {
        const timer = setTimeout(() => {
          timersRef.current.delete(id);
          removeToast(id);
        }, duration);
        timersRef.current.set(id, timer);
      }
    },
    [removeToast]
  );

  const toast = useMemo(
    () => ({
      info: (msg: string, duration?: number) => addToast('info', msg, duration),
      success: (msg: string, duration?: number) => addToast('success', msg, duration),
      warning: (msg: string, duration?: number) => addToast('warning', msg, duration),
      error: (msg: string, duration?: number) => addToast('error', msg, duration),
    }),
    [addToast]
  );

  const actionsValue = useMemo<ToastActionsValue>(
    () => ({ addToast, removeToast, dismissToast: removeToast, toast }),
    [addToast, removeToast, toast]
  );

  return (
    <ToastActionsContext value={actionsValue}>
      <ToastStateContext value={toasts}>{children}</ToastStateContext>
    </ToastActionsContext>
  );
};

export function useToastContext(): ToastActionsValue {
  const ctx = useContext(ToastActionsContext);
  if (!ctx) {
    throw new Error('useToastContext must be used inside ToastProvider');
  }
  return ctx;
}

export function useOptionalToast(): ToastActionsValue | null {
  return useContext(ToastActionsContext);
}

export function useToastState(): ToastItem[] {
  const toasts = useContext(ToastStateContext);
  if (toasts === null) {
    throw new Error('useToastState must be used inside ToastProvider');
  }
  return toasts;
}
