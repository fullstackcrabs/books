import { useEffect, useMemo, useRef, useState } from 'react';
import { Link, router } from '@inertiajs/react';
import { Building2, Check, ChevronDown, Plus, Search, Settings } from 'lucide-react';
import { WORKSPACE_ROLE_META } from '@/lib/constants';
import { canManageWorkspace, workspacePath } from '@/types/books';
import type { WorkspaceSummary } from '@/types/books';

export interface OrganizationSwitcherProps {
    workspace: WorkspaceSummary | null;
    workspaces: WorkspaceSummary[];
    collapsed?: boolean;
    currentUrl?: string;
}

function getWorkspaceSubpath(currentUrl: string, currentSlug: string): string {
    const prefix = `/w/${currentSlug}`;
    if (!currentUrl.startsWith(prefix)) return '/transactions';
    const rest = currentUrl.slice(prefix.length).split('?')[0];
    return rest && rest.startsWith('/') ? rest : '/transactions';
}

export function OrganizationSwitcher({
    workspace,
    workspaces,
    collapsed = false,
    currentUrl = '',
}: OrganizationSwitcherProps) {
    const [open, setOpen] = useState(false);
    const [search, setSearch] = useState('');
    const containerRef = useRef<HTMLDivElement>(null);
    const searchInputRef = useRef<HTMLInputElement>(null);

    useEffect(() => {
        if (!open) {
            setSearch('');
            return;
        }
        const raf = requestAnimationFrame(() => searchInputRef.current?.focus());
        const onPointerDown = (e: MouseEvent) => {
            if (!containerRef.current?.contains(e.target as Node)) {
                setOpen(false);
            }
        };
        const onKeyDown = (e: KeyboardEvent) => {
            if (e.key === 'Escape') setOpen(false);
        };
        document.addEventListener('mousedown', onPointerDown);
        document.addEventListener('keydown', onKeyDown);
        return () => {
            cancelAnimationFrame(raf);
            document.removeEventListener('mousedown', onPointerDown);
            document.removeEventListener('keydown', onKeyDown);
        };
    }, [open]);

    const filtered = useMemo(() => {
        const q = search.trim().toLowerCase();
        if (!q) return workspaces;
        return workspaces.filter(
            (w) =>
                w.name.toLowerCase().includes(q) ||
                w.slug.toLowerCase().includes(q) ||
                w.functional_currency.toLowerCase().includes(q),
        );
    }, [workspaces, search]);

    const handleSwitch = (target: WorkspaceSummary) => {
        setOpen(false);
        if (workspace && target.slug === workspace.slug) return;
        const subpath = workspace ? getWorkspaceSubpath(currentUrl, workspace.slug) : '/transactions';
        router.visit(workspacePath(target.slug, subpath));
    };

    const initial = (workspace?.name ?? 'B').trim().charAt(0).toUpperCase();
    const roleMeta = workspace ? WORKSPACE_ROLE_META[workspace.role] : null;

    return (
        <div ref={containerRef} className="relative">
            <button
                type="button"
                onClick={() => setOpen((prev) => !prev)}
                aria-expanded={open}
                aria-haspopup="listbox"
                title={workspace ? `${workspace.name} (${workspace.functional_currency})` : 'Select workspace'}
                className={`flex w-full items-center gap-2.5 rounded-xl border border-slate-200/80 bg-white px-2.5 py-2 text-left transition-colors hover:border-slate-300 hover:bg-slate-50 dark:border-slate-800 dark:bg-slate-900 dark:hover:border-slate-700 dark:hover:bg-slate-800/80 ${
                    collapsed ? 'justify-center px-1.5' : ''
                }`}
            >
                <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-gradient-to-br from-[#2a9d8f] to-[#1f7a6f] text-sm font-bold text-white shadow-xs">
                    {initial}
                </div>
                {!collapsed && (
                    <>
                        <div className="min-w-0 flex-1">
                            <div className="truncate text-sm font-semibold text-slate-900 dark:text-slate-100">
                                {workspace?.name ?? 'Select Workspace'}
                            </div>
                            <div className="flex items-center gap-1.5 text-[11px] text-slate-500 dark:text-slate-400">
                                <span className="font-mono font-medium">{workspace?.functional_currency ?? 'PHP'}</span>
                                {roleMeta && (
                                    <>
                                        <span>·</span>
                                        <span className="truncate">{roleMeta.label}</span>
                                    </>
                                )}
                            </div>
                        </div>
                        <ChevronDown
                            className={`h-4 w-4 shrink-0 text-slate-400 transition-transform ${
                                open ? 'rotate-180' : ''
                            }`}
                        />
                    </>
                )}
            </button>

            {open && (
                <div
                    role="listbox"
                    className={`absolute top-full z-50 mt-2 w-72 overflow-hidden rounded-xl border border-slate-200 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900 ${
                        collapsed ? 'left-0' : 'left-0'
                    }`}
                >
                    <div className="border-b border-slate-100 p-2.5 dark:border-slate-800">
                        <div className="flex items-center gap-2 rounded-lg border border-slate-200 bg-slate-50 px-2.5 py-1.5 dark:border-slate-700 dark:bg-slate-800/70">
                            <Search className="h-3.5 w-3.5 shrink-0 text-slate-400" />
                            <input
                                ref={searchInputRef}
                                type="text"
                                value={search}
                                onChange={(e) => setSearch(e.target.value)}
                                placeholder="Find workspace..."
                                className="w-full bg-transparent text-xs text-slate-900 placeholder:text-slate-400 focus:outline-none dark:text-slate-100"
                            />
                        </div>
                    </div>

                    <div className="max-h-64 overflow-y-auto p-1.5">
                        <div className="px-2 py-1 text-[10px] font-semibold tracking-wider text-slate-400 uppercase">
                            Workspaces ({workspaces.length})
                        </div>
                        {filtered.length === 0 ? (
                            <div className="px-2 py-5 text-center text-xs text-slate-400">No matching workspaces</div>
                        ) : (
                            filtered.map((item) => {
                                const isActive = workspace?.id === item.id;
                                const itemRole = WORKSPACE_ROLE_META[item.role];
                                return (
                                    <button
                                        key={item.id}
                                        type="button"
                                        role="option"
                                        aria-selected={isActive}
                                        onClick={() => handleSwitch(item)}
                                        className={`flex w-full items-center gap-2.5 rounded-lg px-2 py-2 text-left transition-colors ${
                                            isActive
                                                ? 'bg-emerald-50 text-emerald-900 dark:bg-emerald-950/50 dark:text-emerald-100'
                                                : 'text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800'
                                        }`}
                                    >
                                        <div className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md bg-slate-100 text-xs font-semibold text-slate-700 dark:bg-slate-800 dark:text-slate-200">
                                            <Building2 className="h-3.5 w-3.5 text-[#2a9d8f]" />
                                        </div>
                                        <div className="min-w-0 flex-1">
                                            <div className="truncate text-xs font-semibold">{item.name}</div>
                                            <div className="flex items-center gap-1.5 text-[11px] text-slate-500 dark:text-slate-400">
                                                <span className="font-mono">{item.functional_currency}</span>
                                                <span>·</span>
                                                <span>{itemRole.label}</span>
                                            </div>
                                        </div>
                                        {isActive && <Check className="h-4 w-4 shrink-0 text-[#2a9d8f]" />}
                                    </button>
                                );
                            })
                        )}
                    </div>

                    <div className="border-t border-slate-100 bg-slate-50/70 p-1.5 dark:border-slate-800 dark:bg-slate-900/80">
                        {workspace && canManageWorkspace(workspace.role) && (
                            <Link
                                href={workspacePath(workspace.slug, '/settings')}
                                onClick={() => setOpen(false)}
                                className="flex items-center gap-2 rounded-lg px-2.5 py-2 text-xs font-medium text-slate-700 transition-colors hover:bg-slate-200/60 dark:text-slate-200 dark:hover:bg-slate-800"
                            >
                                <Settings className="h-3.5 w-3.5 text-slate-500" />
                                Workspace Settings
                            </Link>
                        )}
                        <Link
                            href="/workspaces/create"
                            onClick={() => setOpen(false)}
                            className="flex items-center gap-2 rounded-lg px-2.5 py-2 text-xs font-semibold text-[#2a9d8f] transition-colors hover:bg-emerald-50 dark:hover:bg-emerald-950/40"
                        >
                            <Plus className="h-3.5 w-3.5" />
                            New Workspace
                        </Link>
                    </div>
                </div>
            )}
        </div>
    );
}
