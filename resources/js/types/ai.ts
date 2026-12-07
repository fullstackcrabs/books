export type AiProviderKind = 'openai' | 'openai_compatible' | 'anthropic' | 'gemini' | 'subq' | 'systemone_compatible';
export type AiCapability = 'text' | 'vision' | 'image_generation' | 'decision' | 'embeddings';
export type AiConnectionStatus = 'untested' | 'ok' | 'invalid' | 'unreachable';

export interface AiConnectionItem {
    id: string;
    kind: AiProviderKind;
    label: string;
    base_url: string | null;
    key_mask: string;
    supports_json_schema: boolean;
    status: AiConnectionStatus;
    last_tested_at: string | null;
    created_at: string;
}

export interface AiModelItem {
    id: string;
    connection_id: string;
    model_id: string;
    display_name: string | null;
    capabilities: AiCapability[];
    verified_capabilities: AiCapability[];
    input_price_per_mtok: string | null;
    output_price_per_mtok: string | null;
    image_price: string | null;
    enabled: boolean;
}

export interface AiProviderKindOption {
    kind: AiProviderKind;
    requires_base_url: boolean;
    default_base_url: string | null;
}

export interface AiSettingsPayload {
    connections: AiConnectionItem[];
    models: AiModelItem[];
    defaults: Record<AiCapability, string[]>;
    budget: { monthly_budget_usd: string | null; monthly_request_cap: number | null };
    provider_kinds: AiProviderKindOption[];
    capabilities: AiCapability[];
    verification?: { model_id: string; capability: AiCapability; passed: boolean; error: string | null };
}

export interface AiDiscoveredModel {
    id: string;
    display_name: string | null;
    capability_hints: AiCapability[];
}

export interface AiConnectionTestResult {
    ok: boolean;
    status: AiConnectionStatus;
    error?: string;
    models: AiDiscoveredModel[];
}

export const AI_PROVIDER_LABELS: Record<AiProviderKind, string> = {
    openai: 'OpenAI',
    openai_compatible: 'OpenAI-compatible',
    anthropic: 'Anthropic',
    gemini: 'Google Gemini',
    subq: 'SubQ',
    systemone_compatible: 'System One-compatible',
};

export const AI_CAPABILITY_META: Record<AiCapability, { label: string; hint: string; verifiable: boolean }> = {
    text: { label: 'Text', hint: 'Writing and structured answers', verifiable: true },
    vision: { label: 'Vision / OCR', hint: 'Reads statement images and scans', verifiable: true },
    decision: { label: 'Decision', hint: 'Cheap classification, e.g. transaction categories', verifiable: true },
    image_generation: { label: 'Image generation', hint: 'Creates images', verifiable: false },
    embeddings: { label: 'Embeddings', hint: 'Similarity search', verifiable: false },
};

export const AI_ERROR_MESSAGES: Record<string, string> = {
    auth: 'The provider rejected the API key.',
    unreachable: 'The provider could not be reached.',
    timeout: 'The provider took too long to answer.',
    blocked_url: 'That base URL is not allowed.',
    rate_limited: 'The provider is rate limiting this key.',
    unsupported: 'This provider does not list its models. Add model IDs by hand.',
    schema_invalid: 'The provider answered in an unexpected format.',
    budget: 'The workspace monthly AI limit has been reached.',
    provider: 'The provider returned an error.',
    wrong_answer: 'The model answered, but got the check wrong.',
};
