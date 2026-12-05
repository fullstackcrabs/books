import React, { useState } from 'react';
import type { AccountType } from '@/types/books';

export interface CategoryPrefill {
    name?: string;
    parentId?: string;
    accountNumber?: string;
    description?: string;
    accountType?: AccountType;
    subtype?: string;
}

export interface NewCategoryData {
    name: string;
    parentId?: string;
    accountNumber?: string;
    description?: string;
    accountType: AccountType;
}

interface NewCategoryFormProps {
    parentCategories?: Array<{ id: string; name: string; accountNumber?: string }>;
    onSubmit: (data: NewCategoryData) => void;
    onCancel: () => void;
    prefill?: CategoryPrefill;
}

const accountTypeOptions: { value: AccountType; label: string }[] = [
    { value: 'asset', label: 'Assets' },
    { value: 'liability', label: 'Liabilities' },
    { value: 'equity', label: 'Equity' },
    { value: 'revenue', label: 'Revenue' },
    { value: 'expense', label: 'Expenses' },
    { value: 'cost_of_revenue', label: 'Cost of Goods Sold' },
    { value: 'other_income', label: 'Other Income' },
    { value: 'other_expense', label: 'Other Expenses' },
];

const formInput =
    'w-full rounded-lg border border-gray-200 bg-white px-3 py-2.5 text-base text-[var(--color-app-text-navy)] transition-colors focus:border-[var(--color-app-header-teal)] focus:outline-none sm:text-sm dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200';

const formLabel = 'mb-1.5 block text-xs font-medium text-[var(--color-app-text-light)]';

const EMPTY_PARENTS: Array<{ id: string; name: string; accountNumber?: string }> = [];

export const NewCategoryForm: React.FC<NewCategoryFormProps> = ({
    parentCategories = EMPTY_PARENTS,
    onSubmit,
    onCancel,
    prefill,
}) => {
    const [name, setName] = useState(prefill?.name ?? '');
    const [parentId, setParentId] = useState(prefill?.parentId ?? '');
    const [accountNumber, setAccountNumber] = useState(prefill?.accountNumber ?? '');
    const [description, setDescription] = useState(prefill?.description ?? '');
    const [accountType, setAccountType] = useState<AccountType>(prefill?.accountType ?? 'asset');

    const handleSubmit = (e: React.FormEvent) => {
        e.preventDefault();
        if (!name.trim()) return;
        onSubmit({
            name: name.trim(),
            parentId: parentId || undefined,
            accountNumber: accountNumber.trim() || undefined,
            description: description.trim() || undefined,
            accountType,
        });
    };

    return (
        <div className="w-[360px] shrink-0 overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)]">
            <div className="flex items-center gap-3 bg-[var(--color-app-header-teal)] px-5 py-4 text-base font-semibold text-white">
                <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                    <line x1="12" y1="5" x2="12" y2="19" />
                    <line x1="5" y1="12" x2="19" y2="12" />
                </svg>
                <span>New Category</span>
            </div>

            <form onSubmit={handleSubmit} className="bg-white p-4 dark:bg-slate-800">
                <div className="mb-4">
                    <label htmlFor="quick-cat-name" className={formLabel}>
                        Category Name
                    </label>
                    <input
                        id="quick-cat-name"
                        type="text"
                        className={formInput}
                        placeholder="Activate or create new..."
                        value={name}
                        onChange={(e) => setName(e.target.value)}
                        required
                    />
                </div>

                <div className="mb-4">
                    <label htmlFor="quick-cat-parent" className={formLabel}>
                        Parent Category
                    </label>
                    <select
                        id="quick-cat-parent"
                        className={formInput}
                        value={parentId}
                        onChange={(e) => setParentId(e.target.value)}
                    >
                        <option value="">Select parent...</option>
                        {parentCategories.map((cat) => (
                            <option key={cat.id} value={cat.id}>
                                {cat.name} {cat.accountNumber ? `(${cat.accountNumber})` : ''}
                            </option>
                        ))}
                    </select>
                </div>

                <div className="mb-4">
                    <label htmlFor="quick-cat-type" className={formLabel}>
                        Account Type
                    </label>
                    <select
                        id="quick-cat-type"
                        className={formInput}
                        value={accountType}
                        onChange={(e) => setAccountType(e.target.value as AccountType)}
                    >
                        {accountTypeOptions.map((opt) => (
                            <option key={opt.value} value={opt.value}>
                                {opt.label}
                            </option>
                        ))}
                    </select>
                </div>

                <div className="mb-4">
                    <label htmlFor="quick-cat-number" className={formLabel}>
                        Category Number (Optional)
                    </label>
                    <input
                        id="quick-cat-number"
                        type="text"
                        className={`${formInput} tabular-figures font-mono`}
                        placeholder="00000"
                        value={accountNumber}
                        onChange={(e) => setAccountNumber(e.target.value)}
                    />
                </div>

                <div className="mb-4">
                    <label htmlFor="quick-cat-desc" className={formLabel}>
                        Description (Optional)
                    </label>
                    <textarea
                        id="quick-cat-desc"
                        className={`${formInput} min-h-[80px] resize-y`}
                        placeholder="Enter a description..."
                        value={description}
                        onChange={(e) => setDescription(e.target.value)}
                    />
                </div>

                <div className="-mx-4 -mb-4 flex justify-end gap-3 border-t border-gray-200 px-4 pt-4 pb-4 dark:border-slate-700">
                    <button
                        type="button"
                        className="inline-flex cursor-pointer items-center justify-center gap-2 rounded-lg border border-gray-200 bg-white px-5 py-2.5 text-sm font-semibold text-[var(--color-app-text-navy)] transition-all hover:bg-[#f5f6f9] dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200 dark:hover:bg-slate-600"
                        onClick={onCancel}
                    >
                        Cancel
                    </button>
                    <button
                        type="submit"
                        className="inline-flex cursor-pointer items-center justify-center gap-2 rounded-lg border-none bg-[var(--color-app-header-teal)] px-5 py-2.5 text-sm font-semibold text-white transition-all hover:bg-[#248f82]"
                    >
                        Create
                    </button>
                </div>
            </form>
        </div>
    );
};

export default NewCategoryForm;
