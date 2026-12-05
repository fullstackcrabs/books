import { createContext, useCallback, useContext, useEffect, useState } from 'react';
import type { ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { Check, Info, Send, UploadCloud, XCircle } from 'lucide-react';

export type ToastIconKind = 'send' | 'success' | 'error' | 'info' | 'upload';

interface ToastMessage {
    id: number;
    text: string;
    icon?: ToastIconKind;
    duration?: number;
}

interface ToastContextValue {
    showToast: (text: string, opts?: { icon?: ToastIconKind; duration?: number }) => void;
}

const ToastContext = createContext<ToastContextValue>({
    showToast: () => {},
});

export function useToast(): ToastContextValue {
    return useContext(ToastContext);
}

let toastId = 0;

export function ToastProvider({ children }: { children: ReactNode }) {
    const [toasts, setToasts] = useState<ToastMessage[]>([]);
    const [mounted, setMounted] = useState(false);

    useEffect(() => {
        setMounted(true);
    }, []);

    const showToast = useCallback((text: string, opts?: { icon?: ToastIconKind; duration?: number }) => {
        const id = ++toastId;
        const duration = opts?.duration ?? 5000;
        setToasts((prev) => [...prev, { id, text, icon: opts?.icon, duration }]);
    }, []);

    const dismiss = useCallback((id: number) => {
        setToasts((prev) => prev.filter((t) => t.id !== id));
    }, []);

    return (
        <ToastContext.Provider value={{ showToast }}>
            {children}
            {mounted && createPortal(<ToastContainer toasts={toasts} onDismiss={dismiss} />, document.body)}
        </ToastContext.Provider>
    );
}

function ToastIcon({ icon }: { icon?: ToastIconKind }) {
    switch (icon) {
        case 'send':
            return <Send className="h-4 w-4 shrink-0 text-blue-400" />;
        case 'success':
            return <Check className="h-4 w-4 shrink-0 text-emerald-400" />;
        case 'error':
            return <XCircle className="h-4 w-4 shrink-0 text-red-400" />;
        case 'upload':
            return <UploadCloud className="h-4 w-4 shrink-0 text-emerald-400" />;
        case 'info':
        default:
            return <Info className="h-4 w-4 shrink-0 text-blue-400" />;
    }
}

function ToastContainer({ toasts, onDismiss }: { toasts: ToastMessage[]; onDismiss: (id: number) => void }) {
    if (toasts.length === 0) return null;

    return (
        <div className="pointer-events-none fixed bottom-6 left-1/2 z-[9999] flex -translate-x-1/2 flex-col items-center gap-2">
            {toasts.map((toast) => (
                <ToastItem key={toast.id} toast={toast} onDismiss={onDismiss} />
            ))}
        </div>
    );
}

function ToastItem({ toast, onDismiss }: { toast: ToastMessage; onDismiss: (id: number) => void }) {
    const [visible, setVisible] = useState(false);

    useEffect(() => {
        const show = requestAnimationFrame(() => setVisible(true));
        const timer = window.setTimeout(() => {
            setVisible(false);
            window.setTimeout(() => onDismiss(toast.id), 300);
        }, toast.duration ?? 3000);
        return () => {
            cancelAnimationFrame(show);
            window.clearTimeout(timer);
        };
    }, [toast.id, toast.duration, onDismiss]);

    return (
        <div
            role="status"
            className={`pointer-events-auto flex items-center gap-2 rounded-full border border-slate-200 bg-white px-5 py-2.5 text-[13px] font-medium text-slate-700 shadow-lg transition-all duration-300 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200 ${
                visible ? 'translate-y-0 opacity-100' : 'translate-y-3 opacity-0'
            }`}
        >
            <ToastIcon icon={toast.icon} />
            <span>{toast.text}</span>
        </div>
    );
}

export default ToastProvider;
