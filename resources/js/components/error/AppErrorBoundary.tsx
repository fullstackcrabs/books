import React from 'react';
import { AlertCircle, ChevronRight } from 'lucide-react';

interface AppErrorBoundaryProps {
    children: React.ReactNode;
    contextLabel?: string;
}

interface AppErrorBoundaryState {
    error: Error | null;
}

export class AppErrorBoundary extends React.Component<AppErrorBoundaryProps, AppErrorBoundaryState> {
    override state: AppErrorBoundaryState = {
        error: null,
    };

    static getDerivedStateFromError(error: Error): AppErrorBoundaryState {
        return { error };
    }

    override componentDidCatch(error: Error, errorInfo: React.ErrorInfo): void {
        console.error(`[${this.props.contextLabel ?? 'Application'}] Unhandled UI exception`, error, errorInfo);
    }

    private handleRetry = () => {
        this.setState({ error: null });
    };

    override render(): React.ReactNode {
        if (!this.state.error) {
            return this.props.children;
        }

        return (
            <div className="fixed inset-0 z-[9999] flex items-center justify-center bg-white/60 p-4 backdrop-blur-sm dark:bg-slate-900/60">
                <div className="relative w-[512px] max-w-full rounded-2xl border border-slate-200 bg-white p-6 shadow-2xl dark:border-slate-700 dark:bg-slate-800">
                    <div className="mb-4 flex items-center gap-3">
                        <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-full bg-red-100 dark:bg-red-900/20">
                            <AlertCircle className="h-6 w-6 text-red-500" />
                        </div>
                        <div>
                            <p className="text-xs font-semibold uppercase tracking-[0.24em] text-slate-500 dark:text-slate-400">
                                {this.props.contextLabel ?? 'Application'}
                            </p>
                            <h2 className="mt-0.5 text-lg font-semibold text-slate-900 dark:text-white">
                                Something went wrong
                            </h2>
                        </div>
                    </div>
                    <p className="mt-2 text-sm leading-6 text-slate-600 dark:text-slate-300">
                        The page hit an unexpected runtime error. Retry this section first; reload the app if the
                        problem persists.
                    </p>
                    <div className="mt-6 flex flex-wrap justify-end gap-3">
                        <button
                            type="button"
                            onClick={() => window.location.reload()}
                            className="rounded-xl border border-slate-300 px-4 py-2 text-sm font-medium text-slate-700 transition hover:border-slate-400 hover:bg-slate-50 dark:border-slate-600 dark:text-slate-100 dark:hover:bg-slate-700"
                        >
                            Reload App
                        </button>
                        <button
                            type="button"
                            onClick={this.handleRetry}
                            className="rounded-xl bg-[#ef4444] px-4 py-2 text-sm font-medium text-white transition hover:bg-red-600"
                        >
                            Retry Action
                        </button>
                    </div>
                    <details className="group mt-6">
                        <summary className="flex w-fit cursor-pointer list-none items-center gap-1.5 text-xs font-medium text-slate-500 transition-colors select-none hover:text-slate-700 focus:outline-none dark:text-slate-400 dark:hover:text-slate-200 [&::-webkit-details-marker]:hidden">
                            <ChevronRight className="h-4 w-4 transition-transform group-open:rotate-90" />
                            View Error Details
                        </summary>
                        <div className="mt-3 max-h-[30vh] overflow-y-auto rounded-xl border border-slate-200 bg-slate-50 p-4 font-mono text-[11px] leading-relaxed break-all whitespace-pre-wrap text-slate-600 dark:border-slate-700/50 dark:bg-slate-900/50 dark:text-slate-400">
                            <span className="mb-1 block font-semibold text-slate-800 dark:text-slate-200">
                                Message:
                            </span>
                            {this.state.error.message}
                            {this.state.error.stack && (
                                <>
                                    <span className="mt-3 mb-1 block font-semibold text-slate-800 dark:text-slate-200">
                                        Stack trace:
                                    </span>
                                    <span className="opacity-80">{this.state.error.stack}</span>
                                </>
                            )}
                        </div>
                    </details>
                </div>
            </div>
        );
    }
}
