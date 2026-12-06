import { Head, router, usePage } from '@inertiajs/react';
import { useMemo, useState } from 'react';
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

    const [search, setSearch] = useState('');
    const [filters, setFilters] = useState<FilterState>(emptyFilters);
    const [selectedId, setSelectedId] = useState<string | null>(initialSelectedId);
    const [panelMode, setPanelMode] = useState<'empty' | 'view' | 'create' | 'edit'>(() => {
        if (initialMode === 'edit' && initialSelectedId && canEdit) return 'edit';
        if (initialMode === 'create' && canEdit) return 'create';
        if (initialSelectedId) return 'view';
        return 'empty';
    });

    const { hasPendingUpdate, lastEvent, refreshNow, dismissUpdate } = useWorkspaceRealtime({
        events: ['account.updated', 'category_mapping.updated'],
        isDirty: panelMode === 'edit' || panelMode === 'create',
    });
    const [createParentId, setCreateParentId] = useState<string | undefined>(undefined);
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
        setSelectedId(id);
        setPanelMode('view');
    };

    const handleStartCreate = (parentId?: string) => {
        if (!canEdit) return;
        setCreateParentId(parentId);
        setPanelMode('create');
    };

    const handleStartEdit = (id: string) => {
        if (!canEdit) return;
        setSelectedId(id);
        setPanelMode('edit');
    };

    const handleToggleTypeFilter = (type: AccountType) => {
        setFilters((prev) => {
            const exists = prev.types.includes(type);
            return {
                ...prev,
                types: exists ? prev.types.filter((t) => t !== type) : [...prev.types, type],
            };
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
                onSuccess: () => {
                    showToast('Category created', { icon: 'success' });
                    setPanelMode(selectedId ? 'view' : 'empty');
                    setCreateParentId(undefined);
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
                onSuccess: () => {
                    showToast('Category updated', { icon: 'success' });
                    setPanelMode('view');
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
                onSuccess: () => {
                    showToast(currentlyActive ? 'Category deactivated' : 'Category activated', {
                        icon: 'success',
                    });
                    setPanelMode('view');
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
            onSuccess: () => {
                showToast('Category deleted', { icon: 'success' });
                if (selectedId === deleteTarget.id) {
                    setSelectedId(null);
                    setPanelMode('empty');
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
                    setCreateParentId(undefined);
                    setPanelMode(selectedAccount ? 'view' : 'empty');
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
                onCancel={() => setPanelMode('view')}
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
                onEdit={canEdit ? () => setPanelMode('edit') : undefined}
                onAddChild={canEdit ? () => handleStartCreate(selectedAccount.id) : undefined}
                onDelete={canEdit ? () => setDeleteTarget(selectedAccount) : undefined}
                detailHref={workspacePath(slug, `/accounts/category/${selectedAccount.id}`)}
                onClose={() => {
                    setSelectedId(null);
                    setPanelMode('empty');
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
                        setPanelMode('empty');
                        setSelectedId(null);
                    }}
                    searchValue={search}
                    onSearchChange={setSearch}
                    showNewButton={canEdit}
                    readOnlyLabel={!canEdit && workspace?.role ? `Read-only (${workspace.role})` : null}
                    onNewClick={() => handleStartCreate(undefined)}
                    onImportClick={() => setImportOpen(true)}
                    onUseTemplateClick={() => setPresetOpen(true)}
                    filters={filters}
                    onFiltersChange={setFilters}
                    onClearAll={() => setSearch('')}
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
