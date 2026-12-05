export type WorkspaceRole = 'owner' | 'admin' | 'accountant' | 'bookkeeper' | 'viewer';

export const WORKSPACE_ROLES: readonly WorkspaceRole[] = [
    'owner',
    'admin',
    'accountant',
    'bookkeeper',
    'viewer',
] as const;

export interface AuthUser {
    id: string;
    name: string;
    email: string;
    avatar_url?: string | null;
}

export interface WorkspaceSummary {
    id: string;
    name: string;
    slug: string;
    functional_currency: string;
    timezone: string;
    role: WorkspaceRole;
    closed_through: string | null;
    has_accounts: boolean;
}

export type RealtimeEventName =
    | 'journal.posted'
    | 'journal.voided'
    | 'journal.amended'
    | 'reconciliation.updated'
    | 'reconciliation.finalized'
    | 'period.closed'
    | 'period.reopened'
    | 'account.updated'
    | 'category_mapping.updated'
    | 'member.updated';

export interface RealtimeConfig {
    channel: string;
    transport: 'reverb' | 'sse';
    endpoint?: string | null;
}

export interface FlashMessages {
    success?: string | null;
    error?: string | null;
    status?: string | null;
}

export interface SharedProps {
    [key: string]: unknown;
    auth: {
        user: AuthUser | null;
    };
    workspace: WorkspaceSummary | null;
    workspaces: WorkspaceSummary[];
    flash?: FlashMessages;
    status?: string | null;
    realtime?: RealtimeConfig | null;
}

export interface WorkspaceMember {
    id: string;
    user_id: string;
    name: string;
    email: string;
    role: WorkspaceRole;
    joined_at: string;
}

export interface WorkspaceInvitation {
    id: string;
    email: string;
    role: WorkspaceRole;
    status: 'pending' | 'accepted' | 'revoked' | 'expired';
    token?: string;
    invite_url?: string;
    expires_at: string;
    created_at: string;
    invited_by_name?: string | null;
}

export interface CategoryMappingItem {
    id: string;
    mapping_key: string;
    label: string;
    description: string;
    account_id: string | null;
    account_name?: string | null;
    account_number?: string | null;
    bir_income_category?: string | null;
    vat_classification?: string | null;
    is_vat_exempt?: boolean;
    default_atc_code?: string | null;
}

export interface AccountOptionSummary {
    id: string;
    account_number: string | null;
    name: string;
    account_type: string;
    subtype?: string | null;
}

export type AccountType =
    | 'asset'
    | 'liability'
    | 'equity'
    | 'revenue'
    | 'expense'
    | 'cost_of_revenue'
    | 'other_income'
    | 'other_expense';

export type AccountStatus = 'active' | 'inactive' | 'deactivated' | 'archived';

export type VatClassification = 'vatable' | 'vat_exempt' | 'zero_rated' | 'non_vat';

export interface BirTaxMetadata {
    bir_income_category?: string | null;
    vat_classification?: VatClassification | null;
    is_vat_exempt?: boolean;
    default_atc_code?: string | null;
}

export interface AccountConnection {
    name: string;
    logo_url?: string | null;
}

export interface AccountItem extends BirTaxMetadata {
    id: string;
    name: string;
    account_number?: string | null;
    description?: string | null;
    account_type: AccountType;
    subtype?: string | null;
    icon?: string | null;
    parent_id?: string | null;
    is_system?: boolean;
    is_active?: boolean;
    status?: AccountStatus;
    /** Exact decimal string in workspace functional currency (zero floats). */
    balance?: string | null;
    has_transactions?: boolean;
    transaction_count?: number;
    connections?: AccountConnection[];
    children?: AccountItem[];
}

export interface CoaPresetSummary {
    id: string;
    version: number;
    label: string;
    description: string;
    industries: readonly string[];
    account_count: number;
}

export interface CoaPresetCatalog {
    applied_preset_id: string | null;
    recommended_preset_id: string | null;
    industry?: string | null;
    presets: CoaPresetSummary[];
}

export interface CoaPresetPreview {
    preset_id: string;
    preset_label: string;
    plan_hash: string;
    is_noop: boolean;
    will_create: Array<{
        name: string;
        account_number: string;
        account_type: string;
        subtype: string | null;
        renumbered_from: string | null;
        synthesized_for: string | null;
    }>;
    will_reuse: Array<{ name: string; account_number: string | null; matched_by: string }>;
    will_fill_subtype: Array<{ name: string; subtype: string }>;
    will_map: Array<{ mapping_type: string; source_key: string; source: string }>;
    keeps_existing_mappings: number;
    conflicts: Array<{
        account_number: string;
        existing_account_type: string;
        preset_account_type: string;
    }>;
    warnings: string[];
}

export interface WebhookEndpointItem {
    id: string;
    url: string;
    description?: string | null;
    events: string[];
    is_active: boolean;
    secret_preview?: string | null;
    last_delivered_at?: string | null;
    last_status_code?: number | null;
    created_at: string;
}

export type TransactionType = 'pay_in' | 'pay_out' | 'transfer' | 'journal';

export type JournalStatus = 'draft' | 'posted' | 'void';

export interface PartyOption {
    id: string;
    name: string;
    party_type: string;
    tax_id?: string | null;
    email?: string | null;
}

export interface TaxCodeOption {
    id: string;
    code: string;
    name: string;
    tax_type: string;
    atc_code?: string | null;
    rate: string;
    vat_classification?: VatClassification | null;
    account_id?: string | null;
}

export interface DimensionOption {
    id: string;
    dimension_type: string;
    code: string;
    name: string;
}

export interface FinancialAccountOption {
    id: string;
    account_id: string;
    name: string;
    institution_name?: string | null;
    account_mask?: string | null;
    account_kind: string;
    currency_code: string;
}

export interface JournalLineItem {
    id?: string;
    line_number: number;
    account_id: string;
    account_name?: string | null;
    account_number?: string | null;
    account_type?: AccountType | null;
    description?: string | null;
    debit: string;
    credit: string;
    currency_code: string;
    exchange_rate: string;
    foreign_debit: string;
    foreign_credit: string;
    party_id?: string | null;
    party_name?: string | null;
    tax_code_id?: string | null;
    tax_code_label?: string | null;
    dimension_id?: string | null;
    dimension_name?: string | null;
}

export interface JournalEntrySummary {
    id: string;
    entry_number: string;
    entry_date: string;
    transaction_type: TransactionType;
    status: JournalStatus;
    description: string;
    reference?: string | null;
    currency_code: string;
    party_id?: string | null;
    party_name?: string | null;
    total_debit: string;
    total_credit: string;
    line_count: number;
    reverses_journal_id?: string | null;
    reversed_by_journal_id?: string | null;
    posted_at?: string | null;
    voided_at?: string | null;
    lines?: JournalLineItem[];
}

export interface JournalEntryDetail extends JournalEntrySummary {
    reverses_entry_number?: string | null;
    reversed_by_entry_number?: string | null;
    idempotency_key?: string | null;
    created_at?: string;
    updated_at?: string;
    lines: JournalLineItem[];
}

export function workspacePath(slug: string, path = ''): string {
    const clean = path.startsWith('/') ? path : path ? `/${path}` : '';
    return `/w/${slug}${clean}`;
}

export function canManageWorkspace(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin';
}

export function canClosePeriod(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant';
}

export function canPostJournals(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant';
}

export function canDraftJournals(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant' || role === 'bookkeeper';
}

export function canManageAccounts(role: WorkspaceRole | undefined): boolean {
    return role === 'owner' || role === 'admin' || role === 'accountant';
}
