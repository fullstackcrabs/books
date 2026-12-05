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
