import { Link } from '@inertiajs/react';
import { ChevronLeft, PanelRight } from 'lucide-react';
import { type ReactNode, useState } from 'react';
import { Modal } from '@/components/ui/Modal';

export interface EntityDetailBack {
    label: string;
    href?: string;
    onClick?: () => void;
    hoverClassName?: string;
}

export interface EntityDetailLayoutProps {
    back: EntityDetailBack;
    children: ReactNode;
    side?: ReactNode;
    sideTitle?: string;
    isMaximized?: boolean;
    plain?: boolean;
}

export function EntityDetailLayout({
    back,
    children,
    side,
    sideTitle = 'Details',
    isMaximized = false,
    plain = false,
}: EntityDetailLayoutProps) {
    const [sideOpen, setSideOpen] = useState(false);

    return (
        <div className="app-page-bg flex h-full flex-col overflow-hidden">
            {/* Top bar */}
            <div className="relative shrink-0">
                <div
                    className={`mx-auto flex min-h-[65px] w-full items-center justify-between gap-2 px-3 py-3 sm:px-6 ${
                        isMaximized ? '' : 'max-w-[1119px]'
                    }`}
                >
                    <BackControl {...back} />

                    {side && (
                        <button
                            type="button"
                            aria-label={sideTitle}
                            aria-haspopup="dialog"
                            aria-expanded={sideOpen}
                            onClick={() => setSideOpen(true)}
                            className="inline-flex h-10 w-10 cursor-pointer items-center justify-center rounded-lg text-slate-600 transition-colors hover:bg-slate-200/60 hover:text-slate-900 lg:hidden dark:text-slate-300 dark:hover:bg-slate-800 dark:hover:text-white"
                        >
                            <PanelRight className="h-[18px] w-[18px]" />
                        </button>
                    )}
                </div>
            </div>

            {/* Body: one column below lg, two at and above */}
            <div className="flex min-h-0 w-full flex-1 items-stretch justify-center gap-6 overflow-hidden px-3 pb-4 sm:px-6 sm:pb-6">
                <div
                    className={
                        plain
                            ? 'flex max-h-full min-w-0 flex-1 flex-col'
                            : `relative flex max-h-full min-w-0 flex-1 flex-col overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)] transition-all ${
                                  isMaximized ? '' : 'lg:max-w-[735px]'
                              }`
                    }
                >
                    {children}
                </div>

                {side && <div className="hidden w-[360px] min-w-[360px] max-w-[360px] shrink-0 lg:flex">{side}</div>}
            </div>

            {side && (
                <Modal open={sideOpen} onClose={() => setSideOpen(false)} title={sideTitle} size="sm">
                    <div className="h-[62dvh] min-h-[320px]">{side}</div>
                </Modal>
            )}
        </div>
    );
}

function BackControl({ label, href, onClick, hoverClassName = '' }: EntityDetailBack) {
    const className = `-mx-2 inline-flex min-h-[44px] min-w-0 shrink items-center gap-1.5 rounded-lg border-none bg-transparent px-2 text-sm font-medium text-slate-700 no-underline transition-colors dark:text-slate-300 ${hoverClassName}`;

    const inner = (
        <>
            <ChevronLeft className="h-4 w-4 shrink-0" aria-hidden="true" />
            <span className="truncate">{label}</span>
        </>
    );

    if (href) {
        return (
            <Link href={href} aria-label={label} className={className}>
                {inner}
            </Link>
        );
    }

    return (
        <button type="button" onClick={onClick} aria-label={label} className={`${className} cursor-pointer`}>
            {inner}
        </button>
    );
}

export function EntityDetailStatus({
    back,
    isMaximized,
    children,
}: {
    back: EntityDetailBack;
    isMaximized?: boolean;
    children: ReactNode;
}) {
    return (
        <EntityDetailLayout back={back} isMaximized={isMaximized} plain>
            <div className="flex flex-1 items-center justify-center px-4 text-center">{children}</div>
        </EntityDetailLayout>
    );
}

export function EntityDetailLoading({
    back,
    message = 'Loading…',
    isMaximized,
}: {
    back: EntityDetailBack;
    message?: string;
    isMaximized?: boolean;
}) {
    return (
        <EntityDetailStatus back={back} isMaximized={isMaximized}>
            <div className="space-y-2">
                <div className="mx-auto h-6 w-6 animate-spin rounded-full border-2 border-indigo-500 border-t-transparent" />
                <p className="text-sm text-slate-500 dark:text-slate-400">{message}</p>
            </div>
        </EntityDetailStatus>
    );
}

export function EntityDetailNotFound({
    back,
    title = 'Not found',
    action,
    isMaximized,
}: {
    back: EntityDetailBack;
    title?: string;
    action?: { label: string; href?: string; onClick?: () => void };
    isMaximized?: boolean;
}) {
    return (
        <EntityDetailStatus back={back} isMaximized={isMaximized}>
            <div className="space-y-3">
                <h1 className="text-lg font-semibold text-slate-800 dark:text-slate-100">{title}</h1>
                {action &&
                    (action.href ? (
                        <Link
                            href={action.href}
                            className="inline-flex items-center rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white no-underline hover:bg-indigo-700"
                        >
                            {action.label}
                        </Link>
                    ) : (
                        <button
                            type="button"
                            onClick={action.onClick}
                            className="inline-flex cursor-pointer items-center rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white hover:bg-indigo-700"
                        >
                            {action.label}
                        </button>
                    ))}
            </div>
        </EntityDetailStatus>
    );
}
