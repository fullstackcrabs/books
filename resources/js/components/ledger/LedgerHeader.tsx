import { Eye, Maximize2, Minimize2, PanelLeft, Pencil } from 'lucide-react';

interface LedgerHeaderProps {
    mode: 'view' | 'edit';
    onModeChange: (mode: 'view' | 'edit') => void;
    canEdit?: boolean;
    onMaximize?: () => void;
    isMaximized?: boolean;
    panelOpen?: boolean;
    onTogglePanel?: () => void;
}

export default function LedgerHeader({
    mode,
    onModeChange,
    canEdit = true,
    onMaximize,
    isMaximized,
    panelOpen,
    onTogglePanel,
}: LedgerHeaderProps) {
    return (
        <div className="flex items-center rounded-t-lg bg-gradient-to-r from-[#1a6b3c] to-[#27ae60] px-4 py-3 sm:px-5 dark:from-[#145a30] dark:to-[#1e8c4c]">
            {/* Left: COA sidebar toggle + title */}
            <div className="flex shrink-0 items-center gap-2.5 sm:gap-3">
                <button
                    type="button"
                    onClick={onTogglePanel}
                    data-testid="toggle-coa-sidebar"
                    className="flex h-8 min-h-11 w-8 min-w-11 cursor-pointer items-center justify-center rounded-lg text-white/75 transition-colors hover:bg-white/10 hover:text-white lg:min-h-0 lg:min-w-0"
                    title={panelOpen ? 'Collapse accounts panel' : 'Expand accounts panel'}
                    aria-label={panelOpen ? 'Collapse accounts panel' : 'Expand accounts panel'}
                >
                    <PanelLeft className="h-4 w-4" />
                </button>
                <h1 className="text-[15px] font-semibold text-white">Ledger</h1>
            </div>

            {/* Center: View / Edit pill toggle */}
            <div className="flex flex-1 justify-center">
                <div className="flex items-center rounded-full bg-white/10 p-1">
                    <button
                        type="button"
                        onClick={() => onModeChange('view')}
                        data-testid="mode-toggle-view"
                        className={`flex cursor-pointer items-center gap-1.5 rounded-full px-3 py-1 text-[13px] font-medium transition-all ${
                            mode === 'view'
                                ? 'bg-white/20 text-white shadow-xs'
                                : 'text-white/60 hover:bg-white/10 hover:text-white'
                        }`}
                    >
                        <Eye className="h-3.5 w-3.5" />
                        View
                    </button>
                    {canEdit && (
                        <button
                            type="button"
                            onClick={() => onModeChange('edit')}
                            data-testid="mode-toggle-edit"
                            className={`flex cursor-pointer items-center gap-1.5 rounded-full px-3 py-1 text-[13px] font-medium transition-all ${
                                mode === 'edit'
                                    ? 'bg-white/20 text-white shadow-xs'
                                    : 'text-white/60 hover:bg-white/10 hover:text-white'
                            }`}
                        >
                            <Pencil className="h-3.5 w-3.5" />
                            Edit
                        </button>
                    )}
                </div>
            </div>

            {/* Right: Maximize/Minimize button */}
            <button
                type="button"
                onClick={onMaximize}
                data-testid="header-maximize"
                className="flex h-8 min-h-11 w-8 min-w-11 shrink-0 cursor-pointer items-center justify-center rounded-full text-white/60 transition-colors hover:bg-white/10 hover:text-white lg:min-h-0 lg:min-w-0"
                title={isMaximized ? 'Restore sidebar' : 'Maximize ledger'}
                aria-label={isMaximized ? 'Restore sidebar' : 'Maximize ledger'}
            >
                {isMaximized ? <Minimize2 className="h-4 w-4" /> : <Maximize2 className="h-4 w-4" />}
            </button>
        </div>
    );
}
