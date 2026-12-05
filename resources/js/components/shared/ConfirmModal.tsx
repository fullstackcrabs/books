import type { ReactNode } from 'react';
import { CheckCircle2, Trash2 } from 'lucide-react';
import { Modal } from '@/components/ui/Modal';

export interface ConfirmModalProps {
    open?: boolean;
    title: string;
    subtitle?: string;
    message: ReactNode;
    confirmLabel?: string;
    cancelLabel?: string;
    onConfirm: () => void;
    onCancel: () => void;
    isLoading?: boolean;
    confirmDisabled?: boolean;
    destructive?: boolean;
    icon?: ReactNode;
}

export function ConfirmModal({
    open = true,
    title,
    subtitle = 'This action cannot be undone',
    message,
    confirmLabel = 'Confirm',
    cancelLabel = 'Cancel',
    onConfirm,
    onCancel,
    isLoading = false,
    confirmDisabled = false,
    destructive = true,
    icon,
}: ConfirmModalProps) {
    const accentColor = destructive ? '#dc2626' : '#2a9d8f';
    const accentBg = destructive ? '#fee2e2' : '#d1fae5';
    const confirmBlocked = isLoading || confirmDisabled;

    return (
        <Modal
            open={open}
            onClose={onCancel}
            title={title}
            mobile="center"
            size="sm"
            hideHeader
            footer={
                <>
                    <button
                        type="button"
                        onClick={onCancel}
                        className="h-11 rounded-lg border border-slate-300 px-4 text-sm font-medium text-slate-700 transition-colors hover:bg-slate-50 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
                    >
                        {cancelLabel}
                    </button>
                    <button
                        type="button"
                        onClick={onConfirm}
                        disabled={confirmBlocked}
                        style={{ background: confirmBlocked ? '#94a3b8' : accentColor }}
                        className="h-11 rounded-lg px-4 text-sm font-medium text-white transition-opacity disabled:cursor-not-allowed"
                    >
                        {isLoading ? 'Processing...' : confirmLabel}
                    </button>
                </>
            }
        >
            <div className="flex items-center gap-3">
                <div
                    style={{ background: accentBg }}
                    className="flex h-12 w-12 shrink-0 items-center justify-center rounded-full"
                >
                    {icon ? (
                        icon
                    ) : destructive ? (
                        <Trash2 className="h-6 w-6" style={{ color: accentColor }} />
                    ) : (
                        <CheckCircle2 className="h-6 w-6" style={{ color: accentColor }} />
                    )}
                </div>
                <div className="min-w-0">
                    <h2 className="text-lg font-semibold text-slate-900 dark:text-slate-100">{title}</h2>
                    {subtitle && <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">{subtitle}</p>}
                </div>
            </div>

            <div className="mt-4 text-sm text-slate-700 dark:text-slate-300">{message}</div>
        </Modal>
    );
}

export default ConfirmModal;
