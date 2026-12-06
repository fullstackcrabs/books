import { Head, router, usePage } from '@inertiajs/react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { CategoryDetail, CategoryDetailEmpty } from '@/components/accounts/CategoryDetail';
import { CategoryForm, type CategoryFormData, type ParentCategoryOption } from '@/components/accounts/CategoryForm';
import { CategoryManagerLayout } from '@/components/accounts/CategoryManagerLayout';
import { CategoryTree, type CategoryNode } from '@/components/accounts/CategoryTree';
import { DeleteCategoryModal } from '@/components/accounts/DeleteCategoryModal';
import { emptyFilters, type FilterState } from '@/components/accounts/FilterPanel';
import { ImportCategoriesModal } from '@/components/accounts/ImportCategoriesModal';
import { PresetPickerModal } from '@/components/accounts/PresetPickerModal';
import { RealtimeBanner } from '@/components/shared/RealtimeBanner';
import { useToast } from '@/components/ui/Toast';
import { useWorkspaceRealtime } from '@/hooks/useWorkspaceRealtime';
import { AppLayout } from '@/layouts/AppLayout';
import {
    canManageAccounts,
    workspacePath,
    type AccountItem,
    type AccountType,
    type CoaPresetCatalog,
    type SharedProps,
} from '@/types/books';

interface AccountsIndexProps {
    accounts?: AccountItem[];
    presetCatalog?: CoaPresetCatalog | null;
    initialSelectedId?: string | null;
    initialMode?: 'view' | 'edit' | 'create' | null;
    initialModal?: 'preset' | 'import' | null;
}

const EMPTY_ACCOUNTS: AccountItem[] = [];

const VALID_ACCOUNT_TYPES = new Set<AccountType>([
    'asset',
    'liability',
    'equity',
    'revenue',
    'cost_of_revenue',
    'expense',
    'other_income',
    'other_expense',
]);

const VALID_STATUSES = new Set(['active', 'deactivated']);

type PanelMode = 'empty' | 'view' | 'create' | 'edit';

interface ListUrlState {
    search: string;
    filters: FilterState;
    selectedId: string | null;
    panelMode: PanelMode;
    createParentId: string | undefined;
}

function parseListUrlState(
    searchStr: string,
    fallbackSelectedId: string | null,
    fallbackMode: 'view' | 'edit' | 'create' | null,
    canEdit: boolean,
): ListUrlState {
    const params = new URLSearchParams(searchStr);

    let status: string[];
    if (params.has('status')) {
        const raw = (params.get('status') ?? '').trim();
        if (raw === '' || raw === 'all') {
            status = [];
        } else {
            status = raw
                .split(',')
                .map((s) => s.trim())
                .filter((s) => VALID_STATUSES.has(s));
        }
    } else {
        status = [...emptyFilters.status];
    }

    const typesRaw = params.get('types') ?? '';
    const types = typesRaw
        .split(',')
        .map((t) => t.trim())
        .filter((t): t is AccountType => VALID_ACCOUNT_TYPES.has(t as AccountType));

    const subtypesRaw = params.get('subtypes') ?? '';
    const subtypes = subtypesRaw
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean);

    const search = params.get('q') ?? '';
    const selectedParam = params.get('selected');
    const selectedId = selectedParam !== null ? selectedParam || null : fallbackSelectedId;
    const modeParam = params.get('mode') ?? fallbackMode;
    const parentIdParam = params.get('parentId') ?? params.get('parent') ?? undefined;

    let panelMode: PanelMode = 'empty';
    let createParentId: string | undefined;
    if (modeParam === 'create' && canEdit) {
        panelMode = 'create';
        createParentId = parentIdParam || undefined;
    } else if (modeParam === 'edit' && selectedId && canEdit) {
        panelMode = 'edit';
    } else if (selectedId) {
        panelMode = 'view';
    }

    return {
        search,
        filters: { status, types, subtypes },
        selectedId,
        panelMode,
        createParentId,
    };
}

function buildListUrl(basePath: string, state: ListUrlState): string {
    const params = new URLSearchParams();

    if (state.selectedId) {
        params.set('selected', state.selectedId);
    }

    if (state.panelMode === 'create') {
        params.set('mode', 'create');
        if (state.createParentId) {
            params.set('parentId', state.createParentId);
        }
    } else if (state.panelMode === 'edit' && state.selectedId) {
        params.set('mode', 'edit');
    }

    const trimmedSearch = state.search.trim();
    if (trimmedSearch) {
        params.set('q', trimmedSearch);
    }

    const isDefaultStatus = state.filters.status.length === 1 && state.filters.status[0] === 'active';
    if (!isDefaultStatus) {
        params.set('status', state.filters.status.length === 0 ? 'all' : state.filters.status.join(','));
    }

    if (state.filters.types.length > 0) {
        params.set('types', state.filters.types.join(','));
    }

    if (state.filters.subtypes.length > 0) {
        params.set('subtypes', state.filters.subtypes.join(','));
    }

    const qs = params.toString();
    return qs ? `${basePath}?${qs}` : basePath;
}

function flattenAccounts(items: AccountItem[]): AccountItem[] {
    const map = new Map<string, AccountItem>();
    const visit = (list: AccountItem[]) => {
        for (const item of list) {
            if (!map.has(item.id)) {
                map.set(item.id, item);
            }
            if (item.children && item.children.length > 0) {
                visit(item.children);
            }
        }
    };
    visit(items);
    return Array.from(map.values());
}

function isAccountDeactivated(item: AccountItem): boolean {
    if (item.is_active === false) return true;
    return item.status === 'deactivated' || item.status === 'inactive' || item.status === 'archived';
}

function buildFilteredTree(flat: AccountItem[], search: string, filters: FilterState): CategoryNode[] {
    const query = search.trim().toLowerCase();

    const matchesLeaf = (item: AccountItem): boolean => {
        const deactivated = isAccountDeactivated(item);
        if (filters.status.length > 0) {
            const wantActive = filters.status.includes('active');
            const wantDeactivated = filters.status.includes('deactivated');
            if (deactivated && !wantDeactivated) return false;
            if (!deactivated && !wantActive) return false;
        }
        if (filters.types.length > 0 && !filters.types.includes(item.account_type)) {
            return false;
        }
        if (filters.subtypes.length > 0 && (!item.subtype || !filters.subtypes.includes(item.subtype))) {
            return false;
        }
        if (query) {
            const haystack =
                `${item.name} ${item.account_number ?? ''} ${item.description ?? ''} ${item.default_atc_code ?? ''}`.toLowerCase();
            if (!haystack.includes(query)) return false;
        }
        return true;
    };

    const byId = new Map<string, AccountItem>(flat.map((a) => [a.id, a]));
    const childrenByParent = new Map<string | null, AccountItem[]>();
    for (const item of flat) {
        const key = item.parent_id && byId.has(item.parent_id) ? item.parent_id : null;
        const bucket = childrenByParent.get(key) ?? [];
        bucket.push(item);
        childrenByParent.set(key, bucket);
    }

    const toNode = (item: AccountItem): CategoryNode | null => {
        const rawChildren = childrenByParent.get(item.id) ?? [];
        const filteredChildren = rawChildren.map(toNode).filter((n): n is CategoryNode => n !== null);
        const selfMatches = matchesLeaf(item);

        if (!selfMatches && filteredChildren.length === 0) {
            return null;
        }

        return {
            id: item.id,
            name: item.name,
            accountNumber: item.account_number,
            description: item.description,
            accountType: item.account_type,
            icon: item.icon,
            parentId: item.parent_id,
            isDeactivated: isAccountDeactivated(item),
            connections: item.connections,
            children: filteredChildren.length > 0 ? filteredChildren : undefined,
        };
    };

    const roots = childrenByParent.get(null) ?? [];
    return roots.map(toNode).filter((n): n is CategoryNode => n !== null);
}

export default function AccountsIndex({
    accounts = EMPTY_ACCOUNTS,
    presetCatalog = null,
    initialSelectedId = null,
    initialMode = null,
    initialModal = null,
}: AccountsIndexProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const currency = workspace?.functional_currency ?? 'PHP';
    const canEdit = canManageAccounts(workspace?.role);

    const accountsBasePath = workspacePath(slug, '/accounts');
    const initialUrlState = useMemo(
        () =>
            parseListUrlState(
                typeof window !== 'undefined' ? window.location.search : '',
                initialSelectedId,
                initialMode,
                canEdit,
            ),
        // Only compute once on mount from initial URL + props
        // eslint-disable-next-line react-hooks/exhaustive-deps
        [],
    );

    const [search, setSearchState] = useState(initialUrlState.search);
    const [filters, setFiltersState] = useState<FilterState>(initialUrlState.filters);
    const [selectedId, setSelectedIdState] = useState<string | null>(initialUrlState.selectedId);
    const [panelMode, setPanelModeState] = useState<PanelMode>(initialUrlState.panelMode);
    const [createParentId, setCreateParentIdState] = useState<string | undefined>(initialUrlState.createParentId);

    const syncUrl = useCallback(
        (next: ListUrlState, replace = false) => {
            if (typeof window === 'undefined') return;
            const nextUrl = buildListUrl(accountsBasePath, next);
            const currentUrl = `${window.location.pathname}${window.location.search}`;
            if (nextUrl === currentUrl) return;
            if (replace) {
                window.history.replaceState(window.history.state, '', nextUrl);
            } else {
                window.history.pushState(window.history.state, '', nextUrl);
            }
        },
        [accountsBasePath],
    );

    const updateListState = useCallback(
        (patch: Partial<ListUrlState>, replace = false) => {
            const next: ListUrlState = {
                search: patch.search !== undefined ? patch.search : search,
                filters: patch.filters !== undefined ? patch.filters : filters,
                selectedId: patch.selectedId !== undefined ? patch.selectedId : selectedId,
                panelMode: patch.panelMode !== undefined ? patch.panelMode : panelMode,
                createParentId: 'createParentId' in patch ? patch.createParentId : createParentId,
            };
            if (patch.search !== undefined) setSearchState(next.search);
            if (patch.filters !== undefined) setFiltersState(next.filters);
            if (patch.selectedId !== undefined) setSelectedIdState(next.selectedId);
            if (patch.panelMode !== undefined) setPanelModeState(next.panelMode);
            if ('createParentId' in patch) setCreateParentIdState(next.createParentId);
            const isEditingForm = panelMode === 'edit' || panelMode === 'create';
            const staysInSameForm =
                isEditingForm &&
                next.panelMode === panelMode &&
                next.selectedId === selectedId &&
                next.createParentId === createParentId;
            syncUrl(next, replace || staysInSameForm);
        },
        [search, filters, selectedId, panelMode, createParentId, syncUrl],
    );

    useEffect(() => {
        const handlePopState = () => {
            const parsed = parseListUrlState(window.location.search, null, null, canEdit);
            setSearchState(parsed.search);
            setFiltersState(parsed.filters);
            setSelectedIdState(parsed.selectedId);
            setPanelModeState(parsed.panelMode);
            setCreateParentIdState(parsed.createParentId);
        };
        window.addEventListener('popstate', handlePopState);
        return () => window.removeEventListener('popstate', handlePopState);
    }, [canEdit]);

    const { hasPendingUpdate, lastEvent, refreshNow, dismissUpdate } = useWorkspaceRealtime({
        events: ['account.updated', 'category_mapping.updated'],
        isDirty: panelMode === 'edit' || panelMode === 'create',
    });
    const [deleteTarget, setDeleteTarget] = useState<AccountItem | null>(null);
    const [importOpen, setImportOpen] = useState(initialModal === 'import' && canEdit);
    const [presetOpen, setPresetOpen] = useState(initialModal === 'preset' && canEdit);
    const [isSubmitting, setIsSubmitting] = useState(false);

    const flatAccounts = useMemo(() => flattenAccounts(accounts), [accounts]);
    const accountsById = useMemo(
        () => new Map<string, AccountItem>(flatAccounts.map((a) => [a.id, a])),
        [flatAccounts],
    );

    const availableSubtypes = useMemo(() => {
        const set = new Set<string>();
        for (const acc of flatAccounts) {
            if (acc.subtype) set.add(acc.subtype);
        }
        return Array.from(set).sort();
    }, [flatAccounts]);

    const treeNodes = useMemo(() => buildFilteredTree(flatAccounts, search, filters), [flatAccounts, search, filters]);

    const parentOptions: ParentCategoryOption[] = useMemo(
        () =>
            flatAccounts.map((a) => ({
                id: a.id,
                name: a.name,
                accountNumber: a.account_number ?? undefined,
                accountType: a.account_type,
                subtype: a.subtype ?? undefined,
            })),
        [flatAccounts],
    );

    const selectedAccount = selectedId ? (accountsById.get(selectedId) ?? null) : null;
    const selectedParent = selectedAccount?.parent_id ? (accountsById.get(selectedAccount.parent_id) ?? null) : null;

    const handleSelect = (id: string) => {
        if (selectedId === id && panelMode === 'view') {
            updateListState({ selectedId: null, panelMode: 'empty', createParentId: undefined });
            return;
        }
        updateListState({ selectedId: id, panelMode: 'view', createParentId: undefined });
    };

    const handleStartCreate = (parentId?: string) => {
        if (!canEdit) return;
        updateListState({ panelMode: 'create', createParentId: parentId });
    };

    const handleStartEdit = (id: string) => {
        if (!canEdit) return;
        updateListState({ selectedId: id, panelMode: 'edit', createParentId: undefined });
    };

    const handleToggleTypeFilter = (type: AccountType) => {
        const exists = filters.types.includes(type);
        const nextFilters: FilterState = {
            ...filters,
            types: exists ? filters.types.filter((t) => t !== type) : [...filters.types, type],
        };
        updateListState({ filters: nextFilters });
    };

    const handleClearAll = () => {
        updateListState({
            search: '',
            filters: { status: [...emptyFilters.status], types: [], subtypes: [] },
        });
    };

    const handleCreateSubmit = (data: CategoryFormData) => {
        if (!canEdit) return;
        setIsSubmitting(true);
        router.post(
            workspacePath(slug, '/accounts'),
            {
                name: data.name,
                account_number: data.accountNumber ?? null,
                description: data.description ?? null,
                account_type: data.accountType,
                subtype: data.subtype ?? null,
                parent_id: data.parentId ?? null,
                icon: data.icon ?? null,
                bir_income_category: data.bir_income_category ?? null,
                vat_classification: data.vat_classification ?? null,
                is_vat_exempt: Boolean(data.is_vat_exempt),
                default_atc_code: data.default_atc_code ?? null,
            },
            {
                preserveScroll: true,
                replace: true,
                onSuccess: () => {
                    showToast('Category created', { icon: 'success' });
                    updateListState(
                        {
                            panelMode: selectedId ? 'view' : 'empty',
                            createParentId: undefined,
                        },
                        true,
                    );
                },
                onError: () => {
                    showToast('Could not create category', { icon: 'error' });
                },
                onFinish: () => setIsSubmitting(false),
            },
        );
    };

    const handleUpdateSubmit = (data: CategoryFormData) => {
        if (!canEdit || !selectedAccount) return;
        setIsSubmitting(true);
        router.put(
            workspacePath(slug, `/accounts/${selectedAccount.id}`),
            {
                name: data.name,
                account_number: data.accountNumber ?? null,
                description: data.description ?? null,
                account_type: data.accountType,
                subtype: data.subtype ?? null,
                parent_id: data.parentId ?? null,
                icon: data.icon ?? null,
                bir_income_category: data.bir_income_category ?? null,
                vat_classification: data.vat_classification ?? null,
                is_vat_exempt: Boolean(data.is_vat_exempt),
                default_atc_code: data.default_atc_code ?? null,
            },
            {
                preserveScroll: true,
                replace: true,
                onSuccess: () => {
                    showToast('Category updated', { icon: 'success' });
                    updateListState({ panelMode: 'view' }, true);
                },
                onError: () => {
                    showToast('Could not update category', { icon: 'error' });
                },
                onFinish: () => setIsSubmitting(false),
            },
        );
    };

    const handleToggleActive = () => {
        if (!canEdit || !selectedAccount) return;
        const currentlyActive = !isAccountDeactivated(selectedAccount);
        setIsSubmitting(true);
        router.put(
            workspacePath(slug, `/accounts/${selectedAccount.id}`),
            {
                is_active: !currentlyActive,
                status: currentlyActive ? 'deactivated' : 'active',
            },
            {
                preserveScroll: true,
                replace: true,
                onSuccess: () => {
                    showToast(currentlyActive ? 'Category deactivated' : 'Category activated', {
                        icon: 'success',
                    });
                    updateListState({ panelMode: 'view' }, true);
                },
                onError: () => {
                    showToast('Could not update category status', { icon: 'error' });
                },
                onFinish: () => setIsSubmitting(false),
            },
        );
    };

    const handleDeleteConfirm = () => {
        if (!canEdit || !deleteTarget) return;
        setIsSubmitting(true);
        router.delete(workspacePath(slug, `/accounts/${deleteTarget.id}`), {
            preserveScroll: true,
            replace: true,
            onSuccess: () => {
                showToast('Category deleted', { icon: 'success' });
                if (selectedId === deleteTarget.id) {
                    updateListState({ selectedId: null, panelMode: 'empty', createParentId: undefined }, true);
                }
                setDeleteTarget(null);
            },
            onError: () => {
                showToast('Could not delete category', { icon: 'error' });
            },
            onFinish: () => setIsSubmitting(false),
        });
    };

    const createParent = createParentId ? accountsById.get(createParentId) : undefined;

    let sidePanel: React.ReactNode;
    if (panelMode === 'create' && canEdit) {
        sidePanel = (
            <CategoryForm
                key={createParentId ? `create-${createParentId}` : 'create-root'}
                parentCategories={parentOptions}
                initialData={
                    createParent
                        ? {
                              name: '',
                              parentId: createParent.id,
                              accountType: createParent.account_type,
                              subtype: createParent.subtype ?? undefined,
                              icon: createParent.icon ?? undefined,
                          }
                        : undefined
                }
                onSubmit={handleCreateSubmit}
                onCancel={() => {
                    updateListState({
                        createParentId: undefined,
                        panelMode: selectedAccount ? 'view' : 'empty',
                    });
                }}
                isLoading={isSubmitting}
            />
        );
    } else if (panelMode === 'edit' && selectedAccount && canEdit) {
        sidePanel = (
            <CategoryForm
                key={`edit-${selectedAccount.id}`}
                parentCategories={parentOptions}
                initialData={{
                    id: selectedAccount.id,
                    name: selectedAccount.name,
                    accountNumber: selectedAccount.account_number ?? undefined,
                    description: selectedAccount.description ?? undefined,
                    accountType: selectedAccount.account_type,
                    subtype: selectedAccount.subtype ?? undefined,
                    parentId: selectedAccount.parent_id ?? undefined,
                    icon: selectedAccount.icon ?? undefined,
                    bir_income_category: selectedAccount.bir_income_category ?? null,
                    vat_classification: selectedAccount.vat_classification ?? null,
                    is_vat_exempt: selectedAccount.is_vat_exempt ?? false,
                    default_atc_code: selectedAccount.default_atc_code ?? null,
                }}
                onSubmit={handleUpdateSubmit}
                onCancel={() => updateListState({ panelMode: 'view' })}
                onDeactivate={handleToggleActive}
                isActive={!isAccountDeactivated(selectedAccount)}
                isLoading={isSubmitting}
            />
        );
    } else if (panelMode === 'view' && selectedAccount) {
        sidePanel = (
            <CategoryDetail
                id={selectedAccount.id}
                name={selectedAccount.name}
                accountNumber={selectedAccount.account_number}
                description={selectedAccount.description}
                accountType={selectedAccount.account_type}
                subtype={selectedAccount.subtype}
                parentName={selectedParent?.name ?? null}
                balance={selectedAccount.balance}
                currency={currency}
                connections={selectedAccount.connections}
                isSystem={selectedAccount.is_system}
                isRootCategory={!selectedAccount.parent_id}
                hasTransactions={selectedAccount.has_transactions}
                transactionCount={selectedAccount.transaction_count}
                bir_income_category={selectedAccount.bir_income_category}
                vat_classification={selectedAccount.vat_classification}
                is_vat_exempt={selectedAccount.is_vat_exempt}
                default_atc_code={selectedAccount.default_atc_code}
                onEdit={canEdit ? () => updateListState({ panelMode: 'edit' }) : undefined}
                onAddChild={canEdit ? () => handleStartCreate(selectedAccount.id) : undefined}
                onDelete={canEdit ? () => setDeleteTarget(selectedAccount) : undefined}
                detailHref={workspacePath(slug, `/accounts/category/${selectedAccount.id}`)}
                onClose={() => {
                    updateListState({ selectedId: null, panelMode: 'empty', createParentId: undefined });
                }}
            />
        );
    } else {
        sidePanel = <CategoryDetailEmpty activeTypes={filters.types} onTypeClick={handleToggleTypeFilter} />;
    }

    const layoutSideMode =
        panelMode === 'create' || panelMode === 'edit'
            ? 'form'
            : panelMode === 'view' && selectedAccount
              ? 'view'
              : 'empty';

    return (
        <AppLayout>
            <Head title="Chart of Accounts" />
            <div className="h-[calc(100dvh-0px)]">
                <CategoryManagerLayout
                    backHref={workspacePath(slug, '/dashboard')}
                    sidePanel={sidePanel}
                    sidePanelMode={layoutSideMode}
                    onMobilePanelClose={() => {
                        updateListState({ selectedId: null, panelMode: 'empty', createParentId: undefined });
                    }}
                    searchValue={search}
                    onSearchChange={(val) => updateListState({ search: val }, true)}
                    showNewButton={canEdit}
                    readOnlyLabel={!canEdit && workspace?.role ? `Read-only (${workspace.role})` : null}
                    onNewClick={() => handleStartCreate(undefined)}
                    onImportClick={() => setImportOpen(true)}
                    onUseTemplateClick={() => setPresetOpen(true)}
                    filters={filters}
                    onFiltersChange={(nextFilters) => updateListState({ filters: nextFilters })}
                    onClearAll={handleClearAll}
                    availableSubtypes={availableSubtypes}
                >
                    <RealtimeBanner
                        visible={hasPendingUpdate}
                        lastEvent={lastEvent}
                        onRefresh={refreshNow}
                        onDismiss={dismissUpdate}
                    />
                    <CategoryTree
                        categories={treeNodes}
                        selectedId={selectedId}
                        onSelect={handleSelect}
                        onEdit={canEdit ? handleStartEdit : undefined}
                        onAddChild={canEdit ? (id) => handleStartCreate(id) : undefined}
                        onNavigate={(id) => {
                            if (selectedId === id) {
                                router.visit(workspacePath(slug, `/accounts/category/${id}`));
                            } else {
                                handleSelect(id);
                            }
                        }}
                        onUseTemplate={canEdit ? () => setPresetOpen(true) : undefined}
                    />
                </CategoryManagerLayout>
            </div>

            {deleteTarget && canEdit && (
                <DeleteCategoryModal
                    categoryName={deleteTarget.name}
                    hasTransactions={deleteTarget.has_transactions}
                    transactionCount={deleteTarget.transaction_count}
                    isSystem={deleteTarget.is_system}
                    onConfirm={handleDeleteConfirm}
                    onCancel={() => setDeleteTarget(null)}
                    isLoading={isSubmitting}
                />
            )}

            {canEdit && (
                <>
                    <ImportCategoriesModal
                        isOpen={importOpen}
                        onClose={() => setImportOpen(false)}
                        workspaceSlug={slug}
                    />
                    <PresetPickerModal
                        isOpen={presetOpen}
                        onClose={() => setPresetOpen(false)}
                        workspaceSlug={slug}
                        initialCatalog={presetCatalog}
                    />
                </>
            )}
        </AppLayout>
    );
}
