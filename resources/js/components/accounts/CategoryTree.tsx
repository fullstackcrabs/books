import React, { useState } from 'react';
import type { AccountConnection, AccountType } from '@/types/books';
import { CategoryRow } from './CategoryRow';

export interface CategoryNode {
    id: string;
    name: string;
    accountNumber?: string | null;
    description?: string | null;
    accountType: AccountType;
    icon?: string | null;
    parentId?: string | null;
    isDeactivated?: boolean;
    children?: CategoryNode[];
    connections?: AccountConnection[];
}

interface CategoryTreeProps {
    categories: CategoryNode[];
    selectedId?: string | null;
    onSelect?: (id: string) => void;
    onEdit?: (id: string) => void;
    onAddChild?: (id: string) => void;
    onNavigate?: (id: string) => void;
    onUseTemplate?: () => void;
}

interface TreeNodeProps {
    node: CategoryNode;
    level: number;
    expandedIds: Set<string>;
    selectedId?: string | null;
    onToggle: (id: string) => void;
    onSelect?: (id: string) => void;
    onEdit?: (id: string) => void;
    onAddChild?: (id: string) => void;
    onNavigate?: (id: string) => void;
}

const TreeNode: React.FC<TreeNodeProps> = ({
    node,
    level,
    expandedIds,
    selectedId,
    onToggle,
    onSelect,
    onEdit,
    onAddChild,
    onNavigate,
}) => {
    const isExpanded = expandedIds.has(node.id);
    const hasChildren = Boolean(node.children && node.children.length > 0);

    return (
        <>
            <CategoryRow
                id={node.id}
                name={node.name}
                accountNumber={node.accountNumber}
                description={node.description}
                accountType={node.accountType}
                icon={node.icon}
                level={level}
                isSelected={selectedId === node.id}
                isExpanded={isExpanded}
                hasChildren={hasChildren}
                isDeactivated={node.isDeactivated}
                connections={node.connections}
                onClick={onSelect}
                onToggle={onToggle}
                onEdit={onEdit}
                onAddChild={onAddChild}
                onNavigate={onNavigate}
            />
            {isExpanded &&
                hasChildren &&
                node.children?.map((child) => (
                    <TreeNode
                        key={child.id}
                        node={child}
                        level={level + 1}
                        expandedIds={expandedIds}
                        selectedId={selectedId}
                        onToggle={onToggle}
                        onSelect={onSelect}
                        onEdit={onEdit}
                        onAddChild={onAddChild}
                        onNavigate={onNavigate}
                    />
                ))}
        </>
    );
};

export const CategoryTree: React.FC<CategoryTreeProps> = ({
    categories,
    selectedId,
    onSelect,
    onEdit,
    onAddChild,
    onNavigate,
    onUseTemplate,
}) => {
    const [expandedIds, setExpandedIds] = useState<Set<string>>(() => {
        const roots = new Set<string>();
        categories.forEach((cat) => {
            if (cat.children && cat.children.length > 0) {
                roots.add(cat.id);
            }
        });
        return roots;
    });

    const handleToggle = (id: string) => {
        setExpandedIds((prev) => {
            const next = new Set(prev);
            if (next.has(id)) {
                next.delete(id);
            } else {
                next.add(id);
            }
            return next;
        });
    };

    return (
        <div className="bg-white p-0 dark:bg-slate-900">
            <div className="grid shrink-0 grid-cols-12 items-center border-b border-gray-200 px-3 py-2 text-xs font-medium uppercase tracking-wider text-[var(--color-app-text-light)] sm:px-4 dark:border-slate-700">
                <span className="col-span-9 sm:col-span-6">Category</span>
                <span className="hidden text-center sm:col-span-3 sm:block">Connections</span>
                <span className="col-span-3" />
            </div>

            {categories.length > 0 ? (
                categories.map((node) => (
                    <TreeNode
                        key={node.id}
                        node={node}
                        level={0}
                        expandedIds={expandedIds}
                        selectedId={selectedId}
                        onToggle={handleToggle}
                        onSelect={onSelect}
                        onEdit={onEdit}
                        onAddChild={onAddChild}
                        onNavigate={onNavigate}
                    />
                ))
            ) : (
                <div className="flex flex-col items-center justify-center px-6 py-16 text-center">
                    <div className="mb-3 flex h-12 w-12 items-center justify-center rounded-2xl bg-slate-100 text-slate-400 dark:bg-slate-800 dark:text-slate-500">
                        <svg
                            width="22"
                            height="22"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2"
                        >
                            <path d="M22 19a2 2 0 01-2 2H4a2 2 0 01-2-2V5a2 2 0 012-2h5l2 3h9a2 2 0 012 2z" />
                        </svg>
                    </div>
                    <p className="text-sm font-semibold text-[var(--color-app-text-navy)]">
                        No categories match your filters
                    </p>
                    <p className="mt-1 max-w-xs text-xs text-[var(--color-app-text-light)]">
                        Try clearing your search or filters, or start from a standard Chart of Accounts template.
                    </p>
                    {onUseTemplate && (
                        <button
                            type="button"
                            onClick={onUseTemplate}
                            className="mt-4 inline-flex h-10 cursor-pointer items-center gap-2 rounded-lg bg-[var(--color-app-header-teal)] px-4 text-sm font-semibold text-white transition-colors hover:bg-[#248f82]"
                        >
                            Apply a template…
                        </button>
                    )}
                </div>
            )}
        </div>
    );
};

export default CategoryTree;
