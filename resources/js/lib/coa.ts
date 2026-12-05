import type { AccountType } from '@/types/books';

export const ACCOUNT_TYPES = [
    'asset',
    'liability',
    'equity',
    'revenue',
    'expense',
    'cost_of_revenue',
    'other_income',
    'other_expense',
] as const satisfies readonly AccountType[];

export const SUBTYPES_BY_TYPE = {
    asset: [
        'account_receivable',
        'accrued_revenue',
        'asset_clearing',
        'bank_accounts',
        'fixed_assets',
        'goodwill',
        'intangible_assets',
        'inventory',
        'investments',
        'other_current_assets',
        'other_long_term_assets',
        'prepaid_expenses',
        'shareholder_loans',
        'uncategorized_assets',
    ],
    liability: [
        'accounts_payable',
        'accrued_expenses',
        'convertible_notes',
        'credit_cards',
        'deferred_revenue',
        'liability_clearing',
        'long_term_debt',
        'other_current_liabilities',
        'other_long_term_liabilities',
        'payroll_liabilities',
        'short_term_debt',
    ],
    equity: [
        'additional_paid_in_capital',
        'common_stock',
        'other_comprehensive_income',
        'owners_equity',
        'preferred_stock',
        'retained_earnings',
        'safes',
        'treasury_stock',
        'uncategorized_equity',
    ],
    revenue: [
        'partner_revenue',
        'refunds_discounts',
        'sales_revenue',
        'subscription_revenue',
        'transaction_revenue',
        'uncategorized_income',
    ],
    expense: [
        'bad_debt_expense',
        'bank_fees',
        'business_application_software',
        'facilities',
        'general_operations',
        'insurance',
        'payroll_expenses',
        'professional_fees',
        'sales_marketing',
        'supplies_and_materials',
        'travel_entertainment',
        'uncategorized_expenses',
    ],
    cost_of_revenue: [
        'cost_of_goods',
        'cost_of_labor',
        'hosting_fees',
        'other_cost_of_revenue',
        'payment_processing_fees',
    ],
    other_income: ['credit_card_rewards', 'interests_dividends', 'other_miscellaneous_income'],
    other_expense: ['depreciation_amortization', 'interest_expense', 'other_miscellaneous_expenses', 'taxes'],
} as const satisfies Record<AccountType, readonly string[]>;

export type AccountSubtype = (typeof SUBTYPES_BY_TYPE)[AccountType][number];

export const SUBTYPE_LABELS: Record<AccountSubtype, string> = {
    // Asset
    account_receivable: 'Account Receivable',
    accrued_revenue: 'Accrued Revenue',
    asset_clearing: 'Asset Clearing',
    bank_accounts: 'Bank Accounts',
    fixed_assets: 'Fixed Assets',
    goodwill: 'Goodwill',
    intangible_assets: 'Intangible Assets',
    inventory: 'Inventory',
    investments: 'Investments',
    other_current_assets: 'Other Current Assets',
    other_long_term_assets: 'Other Long-Term Assets',
    prepaid_expenses: 'Prepaid Expenses',
    shareholder_loans: 'Shareholder Loans',
    uncategorized_assets: 'Uncategorized Assets',
    // Liability
    accounts_payable: 'Accounts Payable',
    accrued_expenses: 'Accrued Expenses',
    convertible_notes: 'Convertible Notes',
    credit_cards: 'Credit Cards',
    deferred_revenue: 'Deferred Revenue',
    liability_clearing: 'Liability Clearing',
    long_term_debt: 'Long-Term Debt',
    other_current_liabilities: 'Other Current Liabilities',
    other_long_term_liabilities: 'Other Long-Term Liabilities',
    payroll_liabilities: 'Payroll Liabilities',
    short_term_debt: 'Short-Term Debt',
    // Equity
    additional_paid_in_capital: 'Additional Paid-In Capital',
    common_stock: 'Common Stock',
    other_comprehensive_income: 'Other Comprehensive Income',
    owners_equity: "Owner's Equity",
    preferred_stock: 'Preferred Stock',
    retained_earnings: 'Retained Earnings',
    safes: 'SAFEs',
    treasury_stock: 'Treasury Stock',
    uncategorized_equity: 'Uncategorized Equity',
    // Revenue
    partner_revenue: 'Partner Revenue',
    refunds_discounts: 'Refunds & Discounts',
    sales_revenue: 'Sales Revenue',
    subscription_revenue: 'Subscription Revenue',
    transaction_revenue: 'Transaction Revenue',
    uncategorized_income: 'Uncategorized Income',
    // Operating expenses
    bad_debt_expense: 'Bad Debt Expense',
    bank_fees: 'Bank Fees',
    business_application_software: 'Business Application & Software',
    facilities: 'Facilities',
    general_operations: 'General Operations',
    insurance: 'Insurance',
    payroll_expenses: 'Payroll Expenses',
    professional_fees: 'Professional Fees',
    sales_marketing: 'Sales & Marketing',
    supplies_and_materials: 'Supplies & Materials',
    travel_entertainment: 'Travel & Entertainment',
    uncategorized_expenses: 'Uncategorized Expenses',
    // Cost of revenue
    cost_of_goods: 'Cost of Goods',
    cost_of_labor: 'Cost of Labor',
    hosting_fees: 'Hosting Fees',
    other_cost_of_revenue: 'Other Cost of Revenue',
    payment_processing_fees: 'Payment Processing Fees',
    // Other income
    credit_card_rewards: 'Credit Card Rewards',
    interests_dividends: 'Interests & Dividends',
    other_miscellaneous_income: 'Other Miscellaneous Income',
    // Other expenses
    depreciation_amortization: 'Depreciation & Amortization',
    interest_expense: 'Interest Expense',
    other_miscellaneous_expenses: 'Other Miscellaneous Expenses',
    taxes: 'Taxes',
};

export interface SubtypeOption {
    value: AccountSubtype;
    label: string;
}

export function subtypeOptionsForType(type: AccountType): SubtypeOption[] {
    return SUBTYPES_BY_TYPE[type].map((value) => ({ value, label: SUBTYPE_LABELS[value] }));
}

export function subtypeLabel(subtype: string | null | undefined): string {
    if (!subtype) return '';
    return SUBTYPE_LABELS[subtype as AccountSubtype] ?? subtype;
}

export const SUBTYPE_OPTIONS_BY_TYPE: Record<AccountType, SubtypeOption[]> = Object.fromEntries(
    ACCOUNT_TYPES.map((type) => [type, subtypeOptionsForType(type)]),
) as Record<AccountType, SubtypeOption[]>;

export const ACCOUNT_TYPE_LABELS: Record<AccountType, string> = {
    asset: 'Asset',
    liability: 'Liability',
    equity: 'Equity',
    revenue: 'Revenue',
    expense: 'Operating Expenses',
    cost_of_revenue: 'Cost of Revenue',
    other_income: 'Other Income',
    other_expense: 'Other Expenses',
};

export const BIR_INCOME_CATEGORY_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
    { value: 'gross_sales_goods', label: 'Gross Sales — Goods' },
    { value: 'gross_receipts_services', label: 'Gross Receipts — Services' },
    { value: 'other_taxable_income', label: 'Other Taxable Income' },
    { value: 'exempt_income', label: 'Tax-Exempt Income' },
    { value: 'cost_of_sales', label: 'Cost of Sales / Services' },
    { value: 'operating_expense_deductible', label: 'Allowable Itemized Deduction' },
    { value: 'non_deductible_expense', label: 'Non-Deductible Expense' },
    { value: 'capital_asset', label: 'Capital / Depreciable Asset' },
];

export const VAT_CLASSIFICATION_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
    { value: 'vatable_sales', label: 'VATable Sales (12%)' },
    { value: 'zero_rated_sales', label: 'Zero-Rated Sales (0%)' },
    { value: 'vat_exempt_sales', label: 'VAT-Exempt Sales' },
    { value: 'sales_to_government', label: 'Sales to Government (5%)' },
    { value: 'input_vat_goods', label: 'Input VAT — Domestic Goods' },
    { value: 'input_vat_services', label: 'Input VAT — Domestic Services' },
    { value: 'input_vat_capital_goods', label: 'Input VAT — Capital Goods' },
    { value: 'non_vat', label: 'Non-VAT / Out of Scope' },
];

export function birIncomeCategoryLabel(value: string | null | undefined): string {
    if (!value) return '';
    return BIR_INCOME_CATEGORY_OPTIONS.find((o) => o.value === value)?.label ?? value;
}

export function vatClassificationLabel(value: string | null | undefined): string {
    if (!value) return '';
    return VAT_CLASSIFICATION_OPTIONS.find((o) => o.value === value)?.label ?? value;
}
