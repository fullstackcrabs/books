import { useState } from 'react';
import type { ComponentType } from 'react';
import { Link, router, usePage } from '@inertiajs/react';
import {
    BookOpen,
    ClipboardCheck,
    ChevronLeft,
    ChevronRight,
    FileJson,
    FileSpreadsheet,
    FileUp,
    FolderTree,
    Inbox,
    LayoutDashboard,
    ListFilter,
    LogOut,
    Menu,
    Monitor,
    Moon,
    Plus,
    Scale,
    Settings,
    Sun,
    Users,
    X,
} from 'lucide-react';
import { OrganizationSwitcher } from '@/components/OrganizationSwitcher';
import { useSidebar } from '@/components/SidebarContext';
import { useTheme } from '@/components/ThemeContext';
import { useIsCompactNav } from '@/hooks/useBreakpoint';
import { canDraftJournals, workspacePath } from '@/types/books';
import type { SharedProps } from '@/types/books';

interface NavItem {
    key: string;
    label: string;
    href: string;
    icon: ComponentType<{ className?: string }>;
    matchPrefix?: string;
}

export function AppSidebar() {
    const page = usePage<SharedProps>();
    const { auth, workspace, workspaces } = page.props;
    const currentUrl = page.url ?? '';
    const { collapsed, toggle } = useSidebar();
    const { mode, cycle } = useTheme();
    const isCompactNav = useIsCompactNav();
    const [mobileOpen, setMobileOpen] = useState(false);

    const slug = workspace?.slug ?? '';
    const canCreateEntry = workspace ? canDraftJournals(workspace.role) : false;

    const accountingItems: NavItem[] = slug
        ? [
              {
                  key: 'dashboard',
                  label: 'Overview',
                  href: workspacePath(slug, ''),
                  icon: LayoutDashboard,
              },
              {
                  key: 'review-approvals',
                  label: 'Approvals',
                  href: workspacePath(slug, '/review'),
                  icon: ClipboardCheck,
              },
              {
                  key: 'review-transactions',
                  label: 'Review',
                  href: workspacePath(slug, '/review/transactions'),
                  icon: Inbox,
                  matchPrefix: workspacePath(slug, '/review/transactions'),
              },
              {
                  key: 'rules',
                  label: 'Rules',
                  href: workspacePath(slug, '/rules'),
                  icon: ListFilter,
                  matchPrefix: workspacePath(slug, '/rules'),
              },
              {
                  key: 'transactions',
                  label: 'Ledger',
                  href: workspacePath(slug, '/transactions'),
                  icon: BookOpen,
                  matchPrefix: workspacePath(slug, '/transactions'),
              },
              {
                  key: 'reconciliations',
                  label: 'Reconciliations',
                  href: workspacePath(slug, '/reconciliations'),
                  icon: Scale,
                  matchPrefix: workspacePath(slug, '/reconciliations'),
              },
              {
                  key: 'accounts',
                  label: 'Category Manager',
                  href: workspacePath(slug, '/accounts'),
                  icon: FolderTree,
                  matchPrefix: workspacePath(slug, '/accounts'),
              },
              {
                  key: 'financials',
                  label: 'Financials',
                  href: workspacePath(slug, '/financials'),
                  icon: FileSpreadsheet,
                  matchPrefix: workspacePath(slug, '/financials'),
              },
              {
                  key: 'tax-summary',
                  label: 'BIR Tax Export',
                  href: workspacePath(slug, '/reports/tax-summary'),
                  icon: FileJson,
                  matchPrefix: workspacePath(slug, '/reports/tax-summary'),
              },
          ]
        : [];

    const workspaceItems: NavItem[] = slug
        ? [
              {
                  key: 'migration',
                  label: 'QB Migration',
                  href: workspacePath(slug, '/migration'),
                  icon: FileUp,
                  matchPrefix: workspacePath(slug, '/migration'),
              },
              {
                  key: 'reference',
                  label: 'Directory & FX',
                  href: workspacePath(slug, '/reference'),
                  icon: Users,
                  matchPrefix: workspacePath(slug, '/reference'),
              },
              {
                  key: 'settings',
                  label: 'Workspace Settings',
                  href: workspacePath(slug, '/settings'),
                  icon: Settings,
                  matchPrefix: workspacePath(slug, '/settings'),
              },
          ]
        : [];

    const isItemActive = (item: NavItem) => {
        const cleanUrl = currentUrl.split('?')[0];
        if (item.matchPrefix) {
            return cleanUrl === item.matchPrefix || cleanUrl.startsWith(`${item.matchPrefix}/`);
        }
        return cleanUrl === item.href;
    };

    const handleLogout = () => {
        router.post('/logout');
    };

    const ThemeIcon = mode === 'dark' ? Moon : mode === 'system' ? Monitor : Sun;
    const themeLabel = mode === 'dark' ? 'Dark' : mode === 'system' ? 'System' : 'Light';

    const effectiveCollapsed = isCompactNav ? false : collapsed;

    const renderNavContent = () => (
        <div className="flex h-full flex-col bg-white dark:bg-slate-950">
            <div
                className={`flex items-center border-b border-slate-200/80 px-3 py-3 dark:border-slate-800/80 ${
                    effectiveCollapsed ? 'justify-center' : 'justify-between gap-2'
                }`}
            >
                {!effectiveCollapsed && (
                    <div className="flex min-w-0 items-center gap-2">
                        <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-gradient-to-br from-[#2a9d8f] to-[#22c55e] text-white shadow-xs">
                            <BookOpen className="h-4 w-4" />
                        </div>
                        <span className="truncate text-sm font-bold tracking-tight text-slate-900 dark:text-white">
                            Books
                        </span>
                    </div>
                )}
                {isCompactNav ? (
                    <button
                        type="button"
                        onClick={() => setMobileOpen(false)}
                        aria-label="Close navigation"
                        className="flex h-8 w-8 items-center justify-center rounded-lg text-slate-500 hover:bg-slate-100 dark:text-slate-400 dark:hover:bg-slate-800"
                    >
                        <X className="h-4 w-4" />
                    </button>
                ) : (
                    <button
                        type="button"
                        onClick={toggle}
                        title={collapsed ? 'Expand sidebar' : 'Collapse sidebar'}
                        aria-label={collapsed ? 'Expand sidebar' : 'Collapse sidebar'}
                        className={`flex shrink-0 cursor-pointer items-center justify-center rounded-lg text-slate-400 transition-colors hover:bg-slate-100 hover:text-slate-700 dark:hover:bg-slate-800 dark:hover:text-slate-200 ${
                            effectiveCollapsed ? 'h-9 w-9' : 'h-8 w-8'
                        }`}
                    >
                        {collapsed ? <ChevronRight className="h-5 w-5" /> : <ChevronLeft className="h-4 w-4" />}
                    </button>
                )}
            </div>

            <div className="px-3 pt-3">
                <OrganizationSwitcher
                    workspace={workspace}
                    workspaces={workspaces}
                    collapsed={effectiveCollapsed}
                    currentUrl={currentUrl}
                />
            </div>

            {slug && canCreateEntry && (
                <div className="px-3 pt-3">
                    <Link
                        href={workspacePath(slug, '/transactions/new')}
                        onClick={() => setMobileOpen(false)}
                        title="New Transaction"
                        className={`flex h-9 w-full items-center justify-center gap-2 rounded-lg bg-[#2a9d8f] text-xs font-semibold text-white shadow-xs transition-colors hover:bg-[#23867a] ${
                            effectiveCollapsed ? 'px-0' : 'px-3'
                        }`}
                    >
                        <Plus className="h-4 w-4 shrink-0" />
                        {!effectiveCollapsed && <span>New Transaction</span>}
                    </Link>
                </div>
            )}

            <nav className="mt-4 flex-1 space-y-5 overflow-y-auto px-3 pb-4">
                {accountingItems.length > 0 && (
                    <div>
                        {!effectiveCollapsed && (
                            <div className="mb-1.5 px-2.5 text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500">
                                Accounting
                            </div>
                        )}
                        <ul className="space-y-0.5">
                            {accountingItems.map((item) => {
                                const active = isItemActive(item);
                                const Icon = item.icon;
                                return (
                                    <li key={item.key}>
                                        <Link
                                            href={item.href}
                                            onClick={() => setMobileOpen(false)}
                                            title={effectiveCollapsed ? item.label : undefined}
                                            className={`flex items-center gap-2.5 rounded-lg px-2.5 py-2 text-sm font-medium transition-colors ${
                                                active
                                                    ? 'bg-emerald-50 text-[#1f7a6f] dark:bg-emerald-950/60 dark:text-emerald-300'
                                                    : 'text-slate-600 hover:bg-slate-100 hover:text-slate-900 dark:text-slate-300 dark:hover:bg-slate-800/80 dark:hover:text-white'
                                            } ${effectiveCollapsed ? 'justify-center px-2' : ''}`}
                                        >
                                            <Icon
                                                className={`h-4 w-4 shrink-0 ${
                                                    active
                                                        ? 'text-[#2a9d8f] dark:text-emerald-400'
                                                        : 'text-slate-400 dark:text-slate-500'
                                                }`}
                                            />
                                            {!effectiveCollapsed && <span className="truncate">{item.label}</span>}
                                        </Link>
                                    </li>
                                );
                            })}
                        </ul>
                    </div>
                )}

                {workspaceItems.length > 0 && (
                    <div>
                        {!effectiveCollapsed && (
                            <div className="mb-1.5 px-2.5 text-[10px] font-semibold tracking-wider text-slate-400 uppercase dark:text-slate-500">
                                Workspace
                            </div>
                        )}
                        <ul className="space-y-0.5">
                            {workspaceItems.map((item) => {
                                const active = isItemActive(item);
                                const Icon = item.icon;
                                return (
                                    <li key={item.key}>
                                        <Link
                                            href={item.href}
                                            onClick={() => setMobileOpen(false)}
                                            title={effectiveCollapsed ? item.label : undefined}
                                            className={`flex items-center gap-2.5 rounded-lg px-2.5 py-2 text-sm font-medium transition-colors ${
                                                active
                                                    ? 'bg-emerald-50 text-[#1f7a6f] dark:bg-emerald-950/60 dark:text-emerald-300'
                                                    : 'text-slate-600 hover:bg-slate-100 hover:text-slate-900 dark:text-slate-300 dark:hover:bg-slate-800/80 dark:hover:text-white'
                                            } ${effectiveCollapsed ? 'justify-center px-2' : ''}`}
                                        >
                                            <Icon
                                                className={`h-4 w-4 shrink-0 ${
                                                    active
                                                        ? 'text-[#2a9d8f] dark:text-emerald-400'
                                                        : 'text-slate-400 dark:text-slate-500'
                                                }`}
                                            />
                                            {!effectiveCollapsed && <span className="truncate">{item.label}</span>}
                                        </Link>
                                    </li>
                                );
                            })}
                        </ul>
                    </div>
                )}
            </nav>

            <div className="border-t border-slate-200/80 p-3 dark:border-slate-800/80">
                <button
                    type="button"
                    onClick={cycle}
                    title={`Theme: ${themeLabel}`}
                    className={`mb-2 flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-xs font-medium text-slate-600 transition-colors hover:bg-slate-100 hover:text-slate-900 dark:text-slate-300 dark:hover:bg-slate-800 dark:hover:text-white ${
                        effectiveCollapsed ? 'justify-center px-2' : ''
                    }`}
                >
                    <ThemeIcon className="h-4 w-4 shrink-0 text-slate-500 dark:text-slate-400" />
                    {!effectiveCollapsed && <span>Theme: {themeLabel}</span>}
                </button>

                {auth.user && (
                    <div
                        className={`flex items-center gap-2.5 rounded-xl bg-slate-50 p-2 dark:bg-slate-900 ${
                            effectiveCollapsed ? 'justify-center' : ''
                        }`}
                    >
                        <div className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-emerald-100 text-xs font-semibold text-emerald-700 dark:bg-emerald-950 dark:text-emerald-300">
                            {(auth.user.name || auth.user.email).charAt(0).toUpperCase()}
                        </div>
                        {!effectiveCollapsed && (
                            <div className="min-w-0 flex-1">
                                <div className="truncate text-xs font-semibold text-slate-900 dark:text-slate-100">
                                    {auth.user.name}
                                </div>
                                <div className="truncate text-[11px] text-slate-500 dark:text-slate-400">
                                    {auth.user.email}
                                </div>
                            </div>
                        )}
                        {!effectiveCollapsed && (
                            <button
                                type="button"
                                onClick={handleLogout}
                                title="Sign out"
                                aria-label="Sign out"
                                className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-slate-400 transition-colors hover:bg-slate-200/70 hover:text-slate-700 dark:hover:bg-slate-800 dark:hover:text-slate-200"
                            >
                                <LogOut className="h-3.5 w-3.5" />
                            </button>
                        )}
                    </div>
                )}
            </div>
        </div>
    );

    if (isCompactNav) {
        return (
            <>
                <header className="sticky top-0 z-30 flex h-14 items-center justify-between border-b border-slate-200 bg-white px-4 dark:border-slate-800 dark:bg-slate-950">
                    <button
                        type="button"
                        onClick={() => setMobileOpen(true)}
                        aria-label="Open navigation"
                        className="flex h-10 w-10 items-center justify-center rounded-lg text-slate-700 hover:bg-slate-100 dark:text-slate-200 dark:hover:bg-slate-800"
                    >
                        <Menu className="h-5 w-5" />
                    </button>
                    <div className="flex items-center gap-2">
                        <div className="flex h-7 w-7 items-center justify-center rounded-lg bg-[#2a9d8f] text-white">
                            <BookOpen className="h-3.5 w-3.5" />
                        </div>
                        <span className="text-sm font-bold text-slate-900 dark:text-white">
                            {workspace?.name ?? 'Books'}
                        </span>
                    </div>
                    <button
                        type="button"
                        onClick={cycle}
                        aria-label={`Switch theme (${themeLabel})`}
                        className="flex h-10 w-10 items-center justify-center rounded-lg text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800"
                    >
                        <ThemeIcon className="h-4 w-4" />
                    </button>
                </header>

                {mobileOpen && (
                    <div className="fixed inset-0 z-50 flex">
                        <button
                            type="button"
                            aria-label="Close navigation overlay"
                            onClick={() => setMobileOpen(false)}
                            className="fixed inset-0 bg-slate-900/50 backdrop-blur-[2px]"
                        />
                        <aside className="relative z-10 h-full w-72 max-w-[85vw] border-r border-slate-200 shadow-2xl dark:border-slate-800">
                            {renderNavContent()}
                        </aside>
                    </div>
                )}
            </>
        );
    }

    return (
        <aside
            className={`sticky top-0 h-screen shrink-0 border-r border-slate-200/80 transition-[width] duration-200 dark:border-slate-800/80 ${
                collapsed ? 'w-[72px]' : 'w-64'
            }`}
        >
            {renderNavContent()}
        </aside>
    );
}
