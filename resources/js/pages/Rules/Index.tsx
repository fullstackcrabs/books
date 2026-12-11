import { Head, usePage } from '@inertiajs/react';
import {
    AlertTriangle,
    CheckCircle2,
    Clock3,
    FileDiff,
    FlaskConical,
    Fingerprint,
    History,
    Info,
    ListFilter,
    Loader2,
    Plus,
    RefreshCw,
    ShieldAlert,
    Trash2,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { fetchWorkspaceJson, postWorkspaceJson } from '@/components/review/api';
import { ErrorPanel, Field, JsonDetails, shortHash, stateLabel } from '@/components/review/ingestionUi';
import {
    FIELD_CONFIGS,
    OPERATOR_LABELS,
    blankRuleDraft,
    buildAst,
    diffJson,
    formatDiffValue,
    parseAstDraft,
    predicateOperators,
} from '@/components/rules/ast';
import type { JsonObject, PredicateDraft, RuleEditorDraft } from '@/components/rules/ast';
import { RuleFeedbackProvenancePanel } from '@/components/rules/RuleFeedbackProvenancePanel';
import type {
    BusinessRule,
    BusinessRuleVersion,
    RuleDetailResponse,
    RuleEvaluationDetail,
    RuleIndexResponse,
    RuleMutationOutcome,
    RuleSimulation,
    RuleSimulationDetailResponse,
    RuleSimulationOutcome,
} from '@/components/rules/types';
import { AppLayout } from '@/layouts/AppLayout';
import { formatMoney } from '@/lib/money';
import type { IngestionItem, JsonValue, SharedProps } from '@/types/books';

interface RulesPageProps {
    can_draft?: boolean;
    can_post?: boolean;
    [key: string]: unknown;
}

interface IngestionItemsResponse {
    items: IngestionItem[];
}

const forbiddenMessage = 'Your current workspace role cannot draft, approve, enable, or simulate business rules.';

function errorMessage(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
}

function objectValue(value: JsonValue | undefined): JsonObject | null {
    return value && typeof value === 'object' && !Array.isArray(value) ? (value as JsonObject) : null;
}

function arrayValue(value: JsonValue | undefined): JsonValue[] {
    return Array.isArray(value) ? value : [];
}

function scalarText(value: JsonValue): string {
    if (typeof value === 'string') return value;
    if (typeof value === 'number' || typeof value === 'boolean') return String(value);
    return JSON.stringify(value);
}

function stringValue(value: JsonValue | undefined): string | null {
    return typeof value === 'string' ? value : null;
}

function ruleName(rule: BusinessRule | null | undefined): string {
    const provenance = objectValue(rule?.provenance_summary);
    return stringValue(provenance?.name) ?? `Rule ${rule?.id.slice(0, 8) ?? ''}`;
}

function parseCanonicalAst(version: BusinessRuleVersion | null | undefined): JsonValue | null {
    if (!version) return null;
    try {
        return JSON.parse(version.canonical_ast_json) as JsonValue;
    } catch {
        return null;
    }
}

function statusClasses(status: string): string {
    if (status === 'enabled' || status === 'approved') {
        return 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200';
    }
    if (status === 'rejected' || status === 'superseded') {
        return 'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200';
    }
    if (status === 'pending_approval' || status === 'disabled' || status === 'suggested' || status === 'learned') {
        return 'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200';
    }
    return 'border-sky-200 bg-sky-50 text-sky-800 dark:border-sky-900/70 dark:bg-sky-950/40 dark:text-sky-200';
}

function StatusBadge({ status }: { status: string }) {
    return (
        <span
            className={`inline-flex max-w-full rounded-md border px-2 py-0.5 text-[11px] font-semibold whitespace-nowrap ${statusClasses(status)}`}
        >
            {stateLabel(status)}
        </span>
    );
}

function InertBadge({ status }: { status: string }) {
    if (status === 'enabled') return null;
    const triage = status === 'learned' || status === 'suggested';
    return (
        <span
            className={`inline-flex max-w-full rounded-md border px-1.5 py-0.5 text-[10px] font-bold whitespace-nowrap ${
                triage
                    ? 'border-violet-200 bg-violet-50 text-violet-800 dark:border-violet-900/70 dark:bg-violet-950/35 dark:text-violet-200'
                    : 'border-slate-200 bg-slate-50 text-slate-600 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300'
            }`}
            title="This rule does not evaluate in production while it is not enabled."
        >
            {triage ? 'inert · untriaged' : 'not evaluating'}
        </span>
    );
}

function outcomeClasses(outcome: string): string {
    if (outcome === 'conflict') {
        return 'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200';
    }
    if (outcome === 'match') {
        return 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200';
    }
    return 'border-slate-200 bg-slate-50 text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300';
}

function freshnessClasses(freshness: string): string {
    if (freshness === 'fresh') {
        return 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/70 dark:bg-emerald-950/40 dark:text-emerald-200';
    }
    if (freshness === 'stale') {
        return 'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/40 dark:text-amber-200';
    }
    return 'border-rose-200 bg-rose-50 text-rose-800 dark:border-rose-900/70 dark:bg-rose-950/40 dark:text-rose-200';
}

function formatDateTime(value: string | null | undefined): string {
    if (!value) return 'Unavailable';
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return value;
    return date.toLocaleString();
}

function actionSummary(
    version: BusinessRuleVersion | undefined,
    accounts: RuleIndexResponse['accounts'],
    parties: RuleIndexResponse['parties'],
): string {
    const ast = objectValue(parseCanonicalAst(version));
    const actions = arrayValue(ast?.actions);
    if (actions.length === 0) return 'No actions disclosed';
    return actions
        .map((raw) => {
            const action = objectValue(raw);
            const family = stringValue(action?.family) ?? 'unknown';
            if (family === 'assign_category') {
                const id = stringValue(action?.target_account_id);
                const account = accounts.find((candidate) => candidate.id === id);
                return `category ${account ? `${account.account_number} ${account.name}` : shortHash(id, 8)}`;
            }
            if (family === 'assign_party') {
                const id = stringValue(action?.target_party_id);
                const party = parties.find((candidate) => candidate.id === id);
                return `party ${party?.name ?? shortHash(id, 8)}`;
            }
            if (family === 'add_tag')
                return `tags ${arrayValue(action?.tags)
                    .map((tag) => scalarText(tag))
                    .join(', ')}`;
            if (family === 'route_review') return `route ${stateLabel(stringValue(action?.target_review_state))}`;
            return stateLabel(family);
        })
        .join(' · ');
}

function effectSummary(
    effectValue: JsonValue,
    accounts: RuleIndexResponse['accounts'],
    parties: RuleIndexResponse['parties'],
): string {
    const effect = objectValue(effectValue);
    const family = stringValue(effect?.action_family) ?? 'unknown effect';
    if (family === 'assign_category') {
        const id = stringValue(effect?.target_account_id);
        const account = accounts.find((candidate) => candidate.id === id);
        return `Would assign category ${account ? `${account.account_number} ${account.name}` : (id ?? 'unknown account')}`;
    }
    if (family === 'assign_party') {
        const id = stringValue(effect?.target_party_id);
        const party = parties.find((candidate) => candidate.id === id);
        return `Would assign party ${party?.name ?? id ?? 'unknown party'}`;
    }
    if (family === 'add_tag') {
        return `Would add tags ${arrayValue(effect?.tags)
            .map((tag) => scalarText(tag))
            .join(', ')}`;
    }
    if (family === 'route_review') {
        return `Would route review to ${stateLabel(stringValue(effect?.target_review_state))}`;
    }
    return stateLabel(family);
}

function conflictTargetLabel(
    family: string | null,
    target: JsonValue,
    accounts: RuleIndexResponse['accounts'],
    parties: RuleIndexResponse['parties'],
): string {
    const raw = scalarText(target);
    if (family === 'assign_category') {
        const account = accounts.find((candidate) => candidate.id === raw);
        if (account) return `${account.account_number} ${account.name}`;
    }
    if (family === 'assign_party') {
        const party = parties.find((candidate) => candidate.id === raw);
        if (party) return party.name;
    }
    return raw;
}

function versionStatus(version: BusinessRuleVersion, rule: BusinessRule): string {
    if (rule.current_enabled_version_id === version.id) return 'enabled version';
    if (rule.approved_version_id === version.id) return 'approved version';
    if (rule.revision_version_id === version.id) return `${stateLabel(rule.revision_status ?? 'draft')} revision`;
    return 'immutable version';
}

function isCurrentEnabledVersion(rule: BusinessRule | null | undefined, version: BusinessRuleVersion): boolean {
    return rule?.status === 'enabled' && rule.current_enabled_version_id === version.id;
}

function targetVersion(rule: BusinessRule | null, versions: BusinessRuleVersion[]): BusinessRuleVersion | undefined {
    if (!rule) return undefined;
    return (
        versions.find((version) => version.id === rule.revision_version_id) ??
        versions.find((version) => version.id === rule.approved_version_id) ??
        versions.find((version) => version.id === rule.current_enabled_version_id) ??
        versions[0]
    );
}

function primaryButton(): string {
    return `inline-flex min-h-10 cursor-pointer items-center justify-center gap-2 rounded-md bg-[#2a9d8f] px-3 py-2 text-sm font-bold text-white hover:bg-[#23867a] focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none disabled:cursor-not-allowed disabled:opacity-55`;
}

function secondaryButton(): string {
    return 'inline-flex min-h-10 cursor-pointer items-center justify-center gap-2 rounded-md border border-slate-300 bg-white px-3 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none disabled:cursor-not-allowed disabled:opacity-55 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800';
}

function inputClass(): string {
    return 'min-h-10 w-full min-w-0 rounded-md border border-slate-300 bg-white px-3 py-2 text-sm text-slate-900 focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/30 focus:outline-none disabled:cursor-not-allowed disabled:opacity-60 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100';
}

function EditorPanel({
    draft,
    setDraft,
    mode,
    error,
    saving,
    idempotencyKey,
    onRegenerateKey,
    onCancel,
    onSave,
    accounts,
    parties,
    financialAccounts,
}: {
    draft: RuleEditorDraft;
    setDraft: (updater: (current: RuleEditorDraft) => RuleEditorDraft) => void;
    mode: 'create' | 'edit';
    error: string | null;
    saving: boolean;
    idempotencyKey: string;
    onRegenerateKey: () => void;
    onCancel: () => void;
    onSave: () => void;
    accounts: RuleIndexResponse['accounts'];
    parties: RuleIndexResponse['parties'];
    financialAccounts: RuleIndexResponse['financial_accounts'];
}) {
    const updatePredicate = (id: string, patch: Partial<PredicateDraft>) => {
        setDraft((current) => ({
            ...current,
            predicates: current.predicates.map((predicate) => {
                if (predicate.id !== id) return predicate;
                const next = { ...predicate, ...patch };
                if (patch.field && patch.field !== predicate.field) {
                    const operators = predicateOperators(patch.field);
                    next.op = operators[0];
                    next.value = FIELD_CONFIGS[patch.field].options?.[0] ?? '';
                    next.valueEnd = '';
                }
                return next;
            }),
        }));
    };

    return (
        <section
            className="rounded-xl border border-[#2a9d8f]/35 bg-white p-4 dark:border-[#2a9d8f]/40 dark:bg-slate-900"
            aria-labelledby="rule-editor-heading"
        >
            <div className="flex flex-wrap items-start justify-between gap-3">
                <div>
                    <h2 id="rule-editor-heading" className="text-base font-bold text-slate-950 dark:text-white">
                        {mode === 'create' ? 'Create structured rule draft' : 'Create immutable revision'}
                    </h2>
                    <p className="mt-1 max-w-3xl text-sm text-slate-600 dark:text-slate-300">
                        Conditions are structured all-of predicates. Actions are limited to existing category/party
                        assignment, tags, and review routing. Rules never execute SQL, regex, JavaScript, proposals,
                        journals, or automatic application.
                    </p>
                </div>
                <button type="button" onClick={onCancel} className={secondaryButton()}>
                    Cancel
                </button>
            </div>

            {error && (
                <div className="mt-3">
                    <ErrorPanel title="Rule draft needs attention" message={error} />
                </div>
            )}

            <div className="mt-4 grid gap-3 sm:grid-cols-[minmax(0,1fr)_140px]">
                <label className="block min-w-0 text-sm font-semibold text-slate-700 dark:text-slate-200">
                    Rule name
                    <input
                        value={draft.name}
                        onChange={(event) => setDraft((current) => ({ ...current, name: event.target.value }))}
                        className={`${inputClass()} mt-1`}
                        maxLength={160}
                        placeholder="Fuel purchases to vehicle expense"
                    />
                </label>
                <label className="block text-sm font-semibold text-slate-700 dark:text-slate-200">
                    Priority
                    <input
                        value={draft.priority}
                        onChange={(event) => setDraft((current) => ({ ...current, priority: event.target.value }))}
                        className={`${inputClass()} mt-1`}
                        inputMode="numeric"
                        type="number"
                        min={-1000000}
                        max={1000000}
                    />
                </label>
            </div>

            <div className="mt-5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                    <h3 className="text-sm font-bold text-slate-900 dark:text-slate-100">
                        Match when all conditions are true
                    </h3>
                    <button
                        type="button"
                        onClick={() =>
                            setDraft((current) => ({
                                ...current,
                                predicates: [
                                    ...current.predicates,
                                    { ...blankRuleDraft().predicates[0], id: crypto.randomUUID() },
                                ],
                            }))
                        }
                        className={secondaryButton()}
                    >
                        <Plus className="h-4 w-4" /> Add condition
                    </button>
                </div>
                <div className="mt-3 space-y-3">
                    {draft.predicates.map((predicate, index) => {
                        const config = FIELD_CONFIGS[predicate.field];
                        const operators = predicateOperators(predicate.field);
                        const needsValue = predicate.op !== 'is_null' && predicate.op !== 'is_not_null';
                        return (
                            <div
                                key={predicate.id}
                                className="rounded-lg border border-slate-200 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-950/50"
                            >
                                <div className="grid min-w-0 gap-2 lg:grid-cols-[minmax(150px,0.9fr)_minmax(150px,0.9fr)_minmax(180px,1.2fr)_auto] lg:items-end">
                                    <label className="block text-xs font-semibold text-slate-600 dark:text-slate-300">
                                        Field
                                        <select
                                            aria-label={`Condition ${index + 1} field`}
                                            value={predicate.field}
                                            onChange={(event) =>
                                                updatePredicate(predicate.id, { field: event.target.value })
                                            }
                                            className={`${inputClass()} mt-1`}
                                        >
                                            {Object.entries(FIELD_CONFIGS).map(([field, fieldConfig]) => (
                                                <option key={field} value={field}>
                                                    {fieldConfig.label}
                                                </option>
                                            ))}
                                        </select>
                                    </label>
                                    <label className="block text-xs font-semibold text-slate-600 dark:text-slate-300">
                                        Operator
                                        <select
                                            aria-label={`Condition ${index + 1} operator`}
                                            value={predicate.op}
                                            onChange={(event) =>
                                                updatePredicate(predicate.id, { op: event.target.value })
                                            }
                                            className={`${inputClass()} mt-1`}
                                        >
                                            {operators.map((operator) => (
                                                <option key={operator} value={operator}>
                                                    {OPERATOR_LABELS[operator] ?? operator}
                                                </option>
                                            ))}
                                        </select>
                                    </label>
                                    {needsValue ? (
                                        <div className="min-w-0">
                                            {predicate.op === 'date_between' ? (
                                                <div className="grid grid-cols-2 gap-2">
                                                    <label className="block text-xs font-semibold text-slate-600 dark:text-slate-300">
                                                        Start
                                                        <input
                                                            aria-label={`Condition ${index + 1} start date`}
                                                            type="date"
                                                            value={predicate.value}
                                                            onChange={(event) =>
                                                                updatePredicate(predicate.id, {
                                                                    value: event.target.value,
                                                                })
                                                            }
                                                            className={`${inputClass()} mt-1`}
                                                        />
                                                    </label>
                                                    <label className="block text-xs font-semibold text-slate-600 dark:text-slate-300">
                                                        End
                                                        <input
                                                            aria-label={`Condition ${index + 1} end date`}
                                                            type="date"
                                                            value={predicate.valueEnd}
                                                            onChange={(event) =>
                                                                updatePredicate(predicate.id, {
                                                                    valueEnd: event.target.value,
                                                                })
                                                            }
                                                            className={`${inputClass()} mt-1`}
                                                        />
                                                    </label>
                                                </div>
                                            ) : config?.type === 'enum' && predicate.op !== 'in' ? (
                                                <label className="block text-xs font-semibold text-slate-600 dark:text-slate-300">
                                                    Value
                                                    <select
                                                        aria-label={`Condition ${index + 1} value`}
                                                        value={predicate.value}
                                                        onChange={(event) =>
                                                            updatePredicate(predicate.id, { value: event.target.value })
                                                        }
                                                        className={`${inputClass()} mt-1`}
                                                    >
                                                        {(config.options ?? []).map((option) => (
                                                            <option key={option} value={option}>
                                                                {stateLabel(option)}
                                                            </option>
                                                        ))}
                                                    </select>
                                                </label>
                                            ) : predicate.field === 'financial_account_id' && predicate.op !== 'in' ? (
                                                <label className="block text-xs font-semibold text-slate-600 dark:text-slate-300">
                                                    Financial account
                                                    <select
                                                        aria-label={`Condition ${index + 1} financial account`}
                                                        value={predicate.value}
                                                        onChange={(event) =>
                                                            updatePredicate(predicate.id, { value: event.target.value })
                                                        }
                                                        className={`${inputClass()} mt-1`}
                                                    >
                                                        <option value="">Choose account</option>
                                                        {financialAccounts
                                                            .filter((account) => account.is_active)
                                                            .map((account) => (
                                                                <option key={account.id} value={account.id}>
                                                                    {account.name} · {account.currency_code}
                                                                </option>
                                                            ))}
                                                    </select>
                                                </label>
                                            ) : (
                                                <label className="block text-xs font-semibold text-slate-600 dark:text-slate-300">
                                                    {predicate.op === 'in' ? 'Comma-separated values' : 'Value'}
                                                    <input
                                                        aria-label={`Condition ${index + 1} value`}
                                                        value={predicate.value}
                                                        onChange={(event) =>
                                                            updatePredicate(predicate.id, { value: event.target.value })
                                                        }
                                                        className={`${inputClass()} mt-1`}
                                                        type={config?.type === 'date' ? 'date' : 'text'}
                                                        inputMode={config?.type === 'amount' ? 'decimal' : undefined}
                                                        placeholder={
                                                            predicate.op === 'in' ? 'value one, value two' : undefined
                                                        }
                                                    />
                                                </label>
                                            )}
                                            {predicate.field === 'amount' && needsValue && (
                                                <label className="mt-2 block text-xs font-semibold text-slate-600 dark:text-slate-300">
                                                    Currency
                                                    <input
                                                        aria-label={`Condition ${index + 1} amount currency`}
                                                        value={predicate.currency}
                                                        onChange={(event) =>
                                                            updatePredicate(predicate.id, {
                                                                currency: event.target.value.toUpperCase(),
                                                            })
                                                        }
                                                        className={`${inputClass()} mt-1 uppercase`}
                                                        maxLength={3}
                                                    />
                                                </label>
                                            )}
                                        </div>
                                    ) : (
                                        <p className="rounded-md border border-slate-200 bg-white px-3 py-2 text-sm text-slate-600 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300">
                                            No value is used for this null check.
                                        </p>
                                    )}
                                    <button
                                        type="button"
                                        aria-label={`Remove condition ${index + 1}`}
                                        onClick={() =>
                                            setDraft((current) => ({
                                                ...current,
                                                predicates:
                                                    current.predicates.length === 1
                                                        ? current.predicates
                                                        : current.predicates.filter(
                                                              (candidate) => candidate.id !== predicate.id,
                                                          ),
                                            }))
                                        }
                                        disabled={draft.predicates.length === 1}
                                        className={secondaryButton()}
                                    >
                                        <Trash2 className="h-4 w-4" />
                                    </button>
                                </div>
                            </div>
                        );
                    })}
                </div>
            </div>

            <div className="mt-5 rounded-lg border border-slate-200 p-3 dark:border-slate-800">
                <h3 className="text-sm font-bold text-slate-900 dark:text-slate-100">
                    When matched, produce only these explanatory actions
                </h3>
                <div className="mt-3 grid gap-3 lg:grid-cols-2">
                    <label className="flex min-w-0 items-start gap-2 rounded-lg bg-slate-50 p-3 text-sm dark:bg-slate-950/50">
                        <input
                            type="checkbox"
                            checked={draft.actions.assignCategory}
                            onChange={(event) =>
                                setDraft((current) => ({
                                    ...current,
                                    actions: { ...current.actions, assignCategory: event.target.checked },
                                }))
                            }
                            className="mt-1 h-4 w-4 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f]"
                        />
                        <span className="min-w-0 flex-1">
                            <span className="font-semibold text-slate-800 dark:text-slate-100">
                                Assign existing category
                            </span>
                            <select
                                aria-label="Category target"
                                value={draft.actions.categoryAccountId}
                                onChange={(event) =>
                                    setDraft((current) => ({
                                        ...current,
                                        actions: { ...current.actions, categoryAccountId: event.target.value },
                                    }))
                                }
                                disabled={!draft.actions.assignCategory}
                                className={`${inputClass()} mt-2`}
                            >
                                <option value="">Choose active category</option>
                                {accounts
                                    .filter((account) => account.is_active)
                                    .map((account) => (
                                        <option key={account.id} value={account.id}>
                                            {account.account_number} · {account.name} ·{' '}
                                            {stateLabel(account.account_type)}
                                        </option>
                                    ))}
                            </select>
                        </span>
                    </label>
                    <label className="flex min-w-0 items-start gap-2 rounded-lg bg-slate-50 p-3 text-sm dark:bg-slate-950/50">
                        <input
                            type="checkbox"
                            checked={draft.actions.assignParty}
                            onChange={(event) =>
                                setDraft((current) => ({
                                    ...current,
                                    actions: { ...current.actions, assignParty: event.target.checked },
                                }))
                            }
                            className="mt-1 h-4 w-4 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f]"
                        />
                        <span className="min-w-0 flex-1">
                            <span className="font-semibold text-slate-800 dark:text-slate-100">
                                Assign existing party
                            </span>
                            <select
                                aria-label="Party target"
                                value={draft.actions.partyId}
                                onChange={(event) =>
                                    setDraft((current) => ({
                                        ...current,
                                        actions: { ...current.actions, partyId: event.target.value },
                                    }))
                                }
                                disabled={!draft.actions.assignParty}
                                className={`${inputClass()} mt-2`}
                            >
                                <option value="">Choose active party</option>
                                {parties
                                    .filter((party) => party.is_active)
                                    .map((party) => (
                                        <option key={party.id} value={party.id}>
                                            {party.name} · {stateLabel(party.party_type)}
                                        </option>
                                    ))}
                            </select>
                        </span>
                    </label>
                    <label className="flex min-w-0 items-start gap-2 rounded-lg bg-slate-50 p-3 text-sm dark:bg-slate-950/50">
                        <input
                            type="checkbox"
                            checked={draft.actions.addTag}
                            onChange={(event) =>
                                setDraft((current) => ({
                                    ...current,
                                    actions: { ...current.actions, addTag: event.target.checked },
                                }))
                            }
                            className="mt-1 h-4 w-4 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f]"
                        />
                        <span className="min-w-0 flex-1">
                            <span className="font-semibold text-slate-800 dark:text-slate-100">Add tags</span>
                            <input
                                aria-label="Tags"
                                value={draft.actions.tagsText}
                                onChange={(event) =>
                                    setDraft((current) => ({
                                        ...current,
                                        actions: { ...current.actions, tagsText: event.target.value },
                                    }))
                                }
                                disabled={!draft.actions.addTag}
                                className={`${inputClass()} mt-2`}
                                placeholder="fuel, vehicle"
                            />
                        </span>
                    </label>
                    <label className="flex min-w-0 items-start gap-2 rounded-lg bg-slate-50 p-3 text-sm dark:bg-slate-950/50">
                        <input
                            type="checkbox"
                            checked={draft.actions.routeReview}
                            onChange={(event) =>
                                setDraft((current) => ({
                                    ...current,
                                    actions: { ...current.actions, routeReview: event.target.checked },
                                }))
                            }
                            className="mt-1 h-4 w-4 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f]"
                        />
                        <span className="min-w-0 flex-1">
                            <span className="font-semibold text-slate-800 dark:text-slate-100">Route review state</span>
                            <select
                                aria-label="Review route"
                                value={draft.actions.reviewRoute}
                                onChange={(event) =>
                                    setDraft((current) => ({
                                        ...current,
                                        actions: { ...current.actions, reviewRoute: event.target.value },
                                    }))
                                }
                                disabled={!draft.actions.routeReview}
                                className={`${inputClass()} mt-2`}
                            >
                                <option value="unreviewed">Unreviewed</option>
                                <option value="needs_review">Needs review</option>
                                <option value="ready">Ready</option>
                            </select>
                        </span>
                    </label>
                </div>
            </div>

            <div className="mt-4 flex flex-col gap-3 rounded-lg border border-slate-200 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-950/50 sm:flex-row sm:items-center sm:justify-between">
                <div className="min-w-0 text-xs text-slate-600 dark:text-slate-300">
                    <span className="font-semibold">Idempotency key</span>{' '}
                    <span className="font-mono wrap-anywhere">{idempotencyKey}</span>
                    <button
                        type="button"
                        onClick={onRegenerateKey}
                        className="ml-2 font-semibold text-[#2a9d8f] underline underline-offset-2"
                    >
                        regenerate
                    </button>
                </div>
                <button type="button" onClick={onSave} disabled={saving} className={primaryButton()}>
                    {saving && <Loader2 className="h-4 w-4 animate-spin" />}
                    {mode === 'create' ? 'Create draft rule' : 'Save immutable revision'}
                </button>
            </div>
        </section>
    );
}

function EvaluationCard({
    evaluation,
    simulation,
    accounts,
    parties,
}: {
    evaluation: RuleEvaluationDetail;
    simulation: RuleSimulation;
    accounts: RuleIndexResponse['accounts'];
    parties: RuleIndexResponse['parties'];
}) {
    const output = objectValue(evaluation.output_json);
    const effects = arrayValue(output?.effects);
    const conflicts = arrayValue(output?.conflicts);
    const inputRows = arrayValue(simulation.input_rows_json);
    const snapshotEnvelope = inputRows
        .map((row) => objectValue(row))
        .find((row) => stringValue(row?.ingestion_item_id) === evaluation.ingestion_item_id);
    const snapshot = objectValue(snapshotEnvelope?.row);

    return (
        <article className="min-w-0 rounded-xl border border-slate-200 bg-white p-3 dark:border-slate-800 dark:bg-slate-900">
            <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0">
                    <p className="text-sm font-bold wrap-anywhere text-slate-950 dark:text-white">
                        Row {evaluation.row_index + 1}: {evaluation.description}
                    </p>
                    <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                        {evaluation.transaction_date} · {formatMoney(evaluation.amount, evaluation.currency_code)} ·{' '}
                        {stateLabel(evaluation.direction)} · rule v{evaluation.version_number}
                    </p>
                </div>
                <span
                    className={`rounded-md border px-2 py-0.5 text-[11px] font-semibold ${outcomeClasses(evaluation.outcome)}`}
                >
                    {stateLabel(evaluation.outcome)}
                </span>
            </div>
            <div className="mt-3 grid gap-2 md:grid-cols-2">
                <div className="rounded-lg bg-slate-50 p-2.5 dark:bg-slate-950/60">
                    <p className="text-[10px] font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                        Immutable input snapshot
                    </p>
                    {snapshot ? (
                        <>
                            <p className="mt-1 text-sm wrap-anywhere text-slate-800 dark:text-slate-100">
                                {stringValue(snapshot.description_normalized) ?? 'Description unavailable in snapshot'}
                            </p>
                            <p className="mt-1 font-mono text-xs text-slate-500 dark:text-slate-400">
                                {stringValue(snapshot.transaction_date) ?? 'date unavailable'} ·{' '}
                                {stringValue(snapshot.amount) ?? 'amount unavailable'}{' '}
                                {stringValue(snapshot.currency_code) ?? ''}
                            </p>
                        </>
                    ) : (
                        <p className="mt-1 text-sm text-amber-800 dark:text-amber-100">
                            Immutable snapshot row unavailable for this ingestion item; live row values are not
                            substituted here.
                        </p>
                    )}
                </div>
                <div className="rounded-lg bg-slate-50 p-2.5 dark:bg-slate-950/60">
                    <p className="text-[10px] font-semibold tracking-wide text-slate-500 uppercase dark:text-slate-400">
                        Rule version
                    </p>
                    <p className="mt-1 font-mono text-xs wrap-anywhere text-slate-700 dark:text-slate-200">
                        {evaluation.canonical_sha256}
                    </p>
                    <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                        matched: {output?.matched === true ? 'true' : 'false'} · outcome is explanatory only
                    </p>
                </div>
            </div>
            {effects.length > 0 && (
                <div className="mt-3 space-y-1.5">
                    {effects.map((effect, index) => (
                        <p
                            key={index}
                            className="rounded-md border border-emerald-200 bg-emerald-50 px-2.5 py-2 text-sm text-emerald-900 dark:border-emerald-900/70 dark:bg-emerald-950/35 dark:text-emerald-100"
                        >
                            {conflicts.length > 0 && stringValue(objectValue(effect)?.action_family) === 'route_review'
                                ? `Conflict resolution would route this row to ${stateLabel(stringValue(objectValue(effect)?.target_review_state))}; no category or party assignment is produced.`
                                : effectSummary(effect, accounts, parties)}
                        </p>
                    ))}
                </div>
            )}
            {conflicts.length > 0 && (
                <div className="mt-3 space-y-2">
                    {conflicts.map((conflictValue, index) => {
                        const conflict = objectValue(conflictValue);
                        return (
                            <div
                                key={index}
                                className="rounded-md border border-rose-200 bg-rose-50 px-2.5 py-2 text-sm text-rose-900 dark:border-rose-900/70 dark:bg-rose-950/35 dark:text-rose-100"
                            >
                                <p className="font-semibold">
                                    Conflict in {stateLabel(stringValue(conflict?.action_family))}
                                </p>
                                <p className="mt-1 text-xs">
                                    Competing targets:{' '}
                                    {arrayValue(conflict?.competing_targets)
                                        .map((target) =>
                                            conflictTargetLabel(
                                                stringValue(conflict?.action_family),
                                                target,
                                                accounts,
                                                parties,
                                            ),
                                        )
                                        .join(' · ')}
                                </p>
                                <p className="mt-1 font-mono text-[11px] wrap-anywhere">
                                    Rule hashes:{' '}
                                    {arrayValue(conflict?.competing_rule_version_hashes)
                                        .map((hash) => shortHash(scalarText(hash), 8))
                                        .join(', ')}
                                </p>
                            </div>
                        );
                    })}
                </div>
            )}
            {evaluation.outcome === 'no_match' && (
                <p className="mt-3 rounded-md bg-slate-50 px-2.5 py-2 text-sm text-slate-600 dark:bg-slate-950/60 dark:text-slate-300">
                    No match: this rule version’s structured conditions did not match the immutable row snapshot.
                </p>
            )}
        </article>
    );
}

export default function RulesIndex() {
    const page = usePage<SharedProps & RulesPageProps>();
    const workspace = page.props.workspace;
    const slug = workspace?.slug ?? '';
    const canDraft = Boolean(page.props.can_draft);
    const canPost = Boolean(page.props.can_post);

    const [indexData, setIndexData] = useState<RuleIndexResponse | null>(null);
    const [indexError, setIndexError] = useState<string | null>(null);
    const [loadingIndex, setLoadingIndex] = useState(true);
    const [selectedRuleId, setSelectedRuleId] = useState<string | null>(null);
    const [detail, setDetail] = useState<RuleDetailResponse | null>(null);
    const [detailError, setDetailError] = useState<string | null>(null);
    const [loadingDetail, setLoadingDetail] = useState(false);
    const [editorMode, setEditorMode] = useState<'create' | 'edit' | null>(null);
    const [draft, setDraftState] = useState<RuleEditorDraft>(() =>
        blankRuleDraft(workspace?.functional_currency ?? 'PHP'),
    );
    const [editorError, setEditorError] = useState<string | null>(null);
    const [mutationMessage, setMutationMessage] = useState<string | null>(null);
    const [saving, setSaving] = useState(false);
    const [transitioning, setTransitioning] = useState<string | null>(null);
    const [editorKey, setEditorKey] = useState(() => `rule-editor-${crypto.randomUUID()}`);
    const [items, setItems] = useState<IngestionItem[]>([]);
    const [itemsError, setItemsError] = useState<string | null>(null);
    const [selectedItemIds, setSelectedItemIds] = useState<string[]>([]);
    const [selectedSimulationVersionIds, setSelectedSimulationVersionIds] = useState<string[]>([]);
    const [simulationKey, setSimulationKey] = useState(() => `rule-simulation-${crypto.randomUUID()}`);
    const [runningSimulation, setRunningSimulation] = useState(false);
    const [simulationError, setSimulationError] = useState<string | null>(null);
    const [simulationDetail, setSimulationDetail] = useState<RuleSimulationDetailResponse | null>(null);

    const setDraft = useCallback((updater: (current: RuleEditorDraft) => RuleEditorDraft) => {
        setDraftState((current) => updater(current));
    }, []);

    const loadIndex = useCallback(async () => {
        if (!slug) return;
        setLoadingIndex(true);
        setIndexError(null);
        try {
            const response = await fetchWorkspaceJson<RuleIndexResponse>(slug, '/rules');
            setIndexData(response);
            setSelectedRuleId((current) => current ?? response.rules[0]?.id ?? null);
        } catch (error) {
            setIndexError(errorMessage(error));
        } finally {
            setLoadingIndex(false);
        }
    }, [slug]);

    const detailRequestRef = useRef(0);
    const simulationRequestRef = useRef(0);

    const loadDetail = useCallback(
        async (ruleId: string) => {
            if (!slug) return;
            const requestId = (detailRequestRef.current += 1);
            setLoadingDetail(true);
            setDetail(null);
            setDetailError(null);
            setSimulationDetail(null);
            try {
                const response = await fetchWorkspaceJson<RuleDetailResponse>(
                    slug,
                    `/rules/${encodeURIComponent(ruleId)}`,
                );
                if (detailRequestRef.current === requestId) setDetail(response);
            } catch (error) {
                if (detailRequestRef.current === requestId) {
                    const queryIndex = page.url.indexOf('?');
                    const deepLinkedRuleId =
                        queryIndex >= 0 ? new URLSearchParams(page.url.slice(queryIndex + 1)).get('rule') : null;
                    const message = errorMessage(error);
                    setDetail(null);
                    setDetailError(
                        deepLinkedRuleId === ruleId ? `Deep-linked rule is unavailable: ${message}` : message,
                    );
                }
            } finally {
                if (detailRequestRef.current === requestId) setLoadingDetail(false);
            }
        },
        [page.url, slug],
    );

    const loadSimulation = useCallback(
        async (simulationId: string) => {
            if (!slug) return;
            const requestId = (simulationRequestRef.current += 1);
            try {
                const response = await fetchWorkspaceJson<RuleSimulationDetailResponse>(
                    slug,
                    `/rules/simulations/${encodeURIComponent(simulationId)}`,
                );
                if (simulationRequestRef.current === requestId) setSimulationDetail(response);
            } catch (error) {
                if (simulationRequestRef.current === requestId) setSimulationError(errorMessage(error));
            }
        },
        [slug],
    );

    const requestedRuleId = useMemo(() => {
        const queryIndex = page.url.indexOf('?');
        if (queryIndex < 0) return null;
        return new URLSearchParams(page.url.slice(queryIndex + 1)).get('rule');
    }, [page.url]);
    const appliedRuleQueryRef = useRef<string | null>(null);

    useEffect(() => {
        void loadIndex();
    }, [loadIndex]);

    useEffect(() => {
        if (!requestedRuleId || appliedRuleQueryRef.current === `${page.url}:${requestedRuleId}`) return;
        if (!indexData) return;
        appliedRuleQueryRef.current = `${page.url}:${requestedRuleId}`;
        setSelectedRuleId(requestedRuleId);
    }, [indexData, page.url, requestedRuleId]);

    useEffect(() => {
        if (!slug) return;
        fetchWorkspaceJson<IngestionItemsResponse>(slug, '/ingestion/items?limit=20')
            .then((response) => {
                const normalized = response.items.filter((item) => item.ingestion_state === 'normalized');
                setItems(normalized);
                setSelectedItemIds(normalized.slice(0, 5).map((item) => item.id));
            })
            .catch((error) => setItemsError(errorMessage(error)));
    }, [slug]);

    useEffect(() => {
        if (selectedRuleId) void loadDetail(selectedRuleId);
    }, [loadDetail, selectedRuleId]);

    const selectedRule = detail?.rule ?? indexData?.rules.find((rule) => rule.id === selectedRuleId) ?? null;
    const selectedVersions = detail?.versions ?? [];
    const subjectVersion = targetVersion(selectedRule, selectedVersions);

    const lastDefaultSimulationVersionId = useRef<string | null>(null);
    useEffect(() => {
        if (!subjectVersion || lastDefaultSimulationVersionId.current === subjectVersion.id) return;
        lastDefaultSimulationVersionId.current = subjectVersion.id;
        setSelectedSimulationVersionIds([subjectVersion.id]);
    }, [subjectVersion]);

    useEffect(() => {
        const latest = detail?.simulations[0];
        if (latest) void loadSimulation(latest.id);
        else setSimulationDetail(null);
    }, [detail?.simulations, loadSimulation]);

    useEffect(() => {
        setSimulationKey(`rule-simulation-${crypto.randomUUID()}`);
    }, [selectedItemIds, selectedSimulationVersionIds]);

    const versionsByRule = useMemo(() => {
        const map = new Map<string, BusinessRuleVersion[]>();
        for (const version of indexData?.versions ?? []) {
            map.set(version.rule_id, [...(map.get(version.rule_id) ?? []), version]);
        }
        return map;
    }, [indexData]);

    const latestVersionByRule = useMemo(() => {
        const map = new Map<string, BusinessRuleVersion>();
        for (const [ruleId, versions] of versionsByRule) {
            const sorted = [...versions].sort((a, b) => b.version_number - a.version_number);
            if (sorted[0]) map.set(ruleId, sorted[0]);
        }
        return map;
    }, [versionsByRule]);

    const simulationSummaries = useMemo(() => {
        const map = new Map<string, RuleIndexResponse['simulation_summaries'][number]>();
        for (const summary of indexData?.simulation_summaries ?? []) map.set(summary.rule_id, summary);
        return map;
    }, [indexData]);

    const simulationRulesById = useMemo(() => {
        const map = new Map((indexData?.rules ?? []).map((rule) => [rule.id, rule]));
        if (selectedRule) map.set(selectedRule.id, selectedRule);
        return map;
    }, [indexData?.rules, selectedRule]);

    const simulationVersionsById = useMemo(() => {
        const map = new Map<string, BusinessRuleVersion>();
        for (const version of indexData?.versions ?? []) map.set(version.id, version);
        for (const version of selectedVersions) map.set(version.id, version);
        return map;
    }, [indexData?.versions, selectedVersions]);

    const versionIsInert = useCallback(
        (version: BusinessRuleVersion) => !isCurrentEnabledVersion(simulationRulesById.get(version.rule_id), version),
        [simulationRulesById],
    );

    const otherSimulationVersions = useMemo(() => {
        if (!indexData || !selectedRuleId) return { currentEnabled: [], inert: [] };
        const latestVersions = indexData.versions
            .filter(
                (version) =>
                    version.rule_id !== selectedRuleId && latestVersionByRule.get(version.rule_id)?.id === version.id,
            )
            .sort((a, b) => a.rule_id.localeCompare(b.rule_id));
        return {
            currentEnabled: indexData.versions
                .filter((version) => version.rule_id !== selectedRuleId && !versionIsInert(version))
                .sort((a, b) => a.rule_id.localeCompare(b.rule_id)),
            inert: latestVersions.filter(versionIsInert),
        };
    }, [indexData, latestVersionByRule, selectedRuleId, versionIsInert]);

    const selectedInertVersionIds = useMemo(
        () =>
            selectedSimulationVersionIds.filter((versionId) => {
                const version = simulationVersionsById.get(versionId);
                return !version || versionIsInert(version);
            }),
        [selectedSimulationVersionIds, simulationVersionsById, versionIsInert],
    );
    const hasIsolatedInertSelection = selectedInertVersionIds.length > 0;
    const subjectIsCurrentEnabled = subjectVersion ? isCurrentEnabledVersion(selectedRule, subjectVersion) : false;

    const toggleCurrentSimulationVersion = useCallback((version: BusinessRuleVersion, checked: boolean) => {
        setSelectedSimulationVersionIds((current) =>
            checked ? [...new Set([...current, version.id])] : current.filter((id) => id !== version.id),
        );
    }, []);

    const toggleInertSimulationVersion = useCallback((version: BusinessRuleVersion, checked: boolean) => {
        setSelectedSimulationVersionIds((current) =>
            checked ? [version.id] : current.filter((id) => id !== version.id),
        );
    }, []);

    const approvalEvidence = useMemo(() => {
        if (!subjectVersion || !simulationDetail)
            return { usable: false, reason: 'No fresh simulation is loaded for this exact rule version.' };
        const includesVersion = simulationDetail.evaluations.some(
            (evaluation) => evaluation.rule_version_id === subjectVersion.id,
        );
        if (!includesVersion) {
            return { usable: false, reason: 'The loaded simulation does not include this exact pending rule version.' };
        }
        if (simulationDetail.freshness === 'expired') {
            return { usable: false, reason: 'Simulation snapshot is expired; rerun before approval.' };
        }
        if (simulationDetail.freshness === 'stale') {
            return {
                usable: false,
                reason: 'Simulation snapshot is stale because live row or target state changed; rerun before approval.',
            };
        }
        if (simulationDetail.freshness !== 'fresh') {
            return { usable: false, reason: 'Simulation freshness is unavailable; rerun before approval.' };
        }
        return {
            usable: true,
            reason: `Fresh snapshot ${shortHash(simulationDetail.simulation.snapshot_sha256, 12)} covers this exact version.`,
        };
    }, [simulationDetail, subjectVersion]);

    const astForSubject = parseCanonicalAst(subjectVersion);
    const editableAst = astForSubject ? parseAstDraft(astForSubject, workspace?.functional_currency ?? 'PHP') : null;
    const previousVersion = useMemo(() => {
        if (!subjectVersion) return undefined;
        return selectedVersions.find((version) => version.version_number === subjectVersion.version_number - 1);
    }, [selectedVersions, subjectVersion]);
    const versionDiff = useMemo(() => {
        const beforeAst = parseCanonicalAst(previousVersion);
        const afterAst = parseCanonicalAst(subjectVersion);
        if (!beforeAst || !afterAst || !previousVersion || !subjectVersion) return [];
        const before: JsonObject = {
            canonical_ast: beforeAst,
            priority: previousVersion.priority,
            rule_origin: previousVersion.rule_origin,
        };
        const after: JsonObject = {
            canonical_ast: afterAst,
            priority: subjectVersion.priority,
            rule_origin: subjectVersion.rule_origin,
        };
        return diffJson(before, after).slice(0, 80);
    }, [previousVersion, subjectVersion]);

    const startCreate = () => {
        setEditorMode('create');
        setDraftState(blankRuleDraft(workspace?.functional_currency ?? 'PHP'));
        setEditorError(null);
        setMutationMessage(null);
        setEditorKey(`rule-editor-${crypto.randomUUID()}`);
    };

    const startEdit = () => {
        if (!subjectVersion || !editableAst || !selectedRule) return;
        setEditorMode('edit');
        setDraftState({
            ...editableAst,
            name: ruleName(selectedRule),
            priority: String(subjectVersion.priority),
        });
        setEditorError(null);
        setMutationMessage(null);
        setEditorKey(`rule-editor-${crypto.randomUUID()}`);
    };

    const saveRule = async () => {
        if (!slug || !editorMode) return;
        const name = draft.name.trim();
        if (!name) {
            setEditorError('Rule name is required.');
            return;
        }
        const priority = Number.parseInt(draft.priority, 10);
        if (!Number.isFinite(priority) || priority < -1_000_000 || priority > 1_000_000) {
            setEditorError('Priority must be a whole number between -1000000 and 1000000.');
            return;
        }
        const built = buildAst(draft);
        if (!built.ast) {
            setEditorError(built.error ?? 'Rule AST is invalid.');
            return;
        }
        setSaving(true);
        setEditorError(null);
        setMutationMessage(null);
        try {
            const payload = { name, priority, ast: built.ast, idempotency_key: editorKey };
            const outcome =
                editorMode === 'create'
                    ? await postWorkspaceJson<RuleMutationOutcome>(slug, '/rules', payload, forbiddenMessage)
                    : await postWorkspaceJson<RuleMutationOutcome>(
                          slug,
                          `/rules/${encodeURIComponent(selectedRuleId ?? '')}/revisions`,
                          payload,
                          forbiddenMessage,
                      );
            setMutationMessage(
                `${outcome.idempotent_replay ? 'Replayed stored result' : editorMode === 'create' ? 'Created draft rule' : 'Created immutable revision'} v${outcome.version_number} with hash ${shortHash(outcome.canonical_sha256, 12)}.`,
            );
            setEditorMode(null);
            await loadIndex();
            setSelectedRuleId(outcome.rule_id);
            await loadDetail(outcome.rule_id);
        } catch (error) {
            setEditorError(errorMessage(error));
        } finally {
            setSaving(false);
        }
    };

    const transition = async (targetStatus: string) => {
        if (!slug || !selectedRule) return;
        setTransitioning(targetStatus);
        setDetailError(null);
        setMutationMessage(null);
        try {
            const outcome = await postWorkspaceJson<RuleMutationOutcome>(
                slug,
                `/rules/${encodeURIComponent(selectedRule.id)}/transitions`,
                {
                    target_status: targetStatus,
                    reason: null,
                    idempotency_key: `rule-transition-${targetStatus}-${crypto.randomUUID()}`,
                },
                forbiddenMessage,
            );
            setMutationMessage(
                `${stateLabel(outcome.status)} transition recorded for rule version ${outcome.version_number}.`,
            );
            await loadIndex();
            await loadDetail(selectedRule.id);
        } catch (error) {
            setDetailError(errorMessage(error));
        } finally {
            setTransitioning(null);
        }
    };

    const runSimulation = async () => {
        if (!slug || selectedSimulationVersionIds.length === 0 || selectedItemIds.length === 0) return;
        setRunningSimulation(true);
        setSimulationError(null);
        setMutationMessage(null);
        try {
            const outcome = await postWorkspaceJson<RuleSimulationOutcome>(
                slug,
                '/rules/simulations',
                {
                    rule_version_ids: selectedSimulationVersionIds,
                    ingestion_item_ids: selectedItemIds,
                    expires_in_seconds: 3600,
                    idempotency_key: simulationKey,
                },
                forbiddenMessage,
            );
            setMutationMessage(
                `${outcome.idempotent_replay ? 'Replayed stored simulation' : 'Created simulation'} with ${outcome.evaluation_count} exact evaluations; no effects were applied.`,
            );
            setSimulationKey(`rule-simulation-${crypto.randomUUID()}`);
            await loadSimulation(outcome.simulation_id);
            await loadIndex();
            if (selectedRuleId) await loadDetail(selectedRuleId);
        } catch (error) {
            setSimulationError(errorMessage(error));
        } finally {
            setRunningSimulation(false);
        }
    };

    const canEditCurrent =
        Boolean(selectedRule && subjectVersion && editableAst) &&
        ['draft', 'suggested', 'rejected', 'approved', 'enabled', 'disabled'].includes(selectedRule?.status ?? '') &&
        !['pending_approval', 'approved', 'enabled'].includes(selectedRule?.revision_status ?? '');
    const effectiveLifecycleStatus = selectedRule?.revision_status ?? selectedRule?.status ?? '';
    const approvalBlocked = !approvalEvidence.usable;

    return (
        <AppLayout>
            <Head title="Rules" />
            <div className="mx-auto w-full max-w-[1500px] px-3 py-4 sm:px-5 lg:px-6">
                <header className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0">
                        <div className="flex items-center gap-2">
                            <ListFilter className="h-5 w-5 text-[#2a9d8f]" />
                            <h1 className="text-xl font-bold tracking-tight text-slate-950 dark:text-white">Rules</h1>
                        </div>
                        <p className="mt-1 max-w-4xl text-sm text-slate-600 dark:text-slate-300">
                            Structured matching rules are immutable, approval-gated, and explanatory. Simulation shows
                            what would match; it never applies effects, posts journals, mutates
                            statements/reconciliation, or generates proposals.
                        </p>
                    </div>
                    <div className="flex flex-wrap gap-2">
                        <button
                            type="button"
                            onClick={() => {
                                void (async () => {
                                    await loadIndex();
                                    if (selectedRuleId) await loadDetail(selectedRuleId);
                                })();
                            }}
                            className={secondaryButton()}
                        >
                            <RefreshCw className="h-4 w-4" /> Refresh
                        </button>
                        {canDraft && (
                            <button type="button" onClick={startCreate} className={primaryButton()}>
                                <Plus className="h-4 w-4" /> New rule
                            </button>
                        )}
                    </div>
                </header>

                <div className="mt-4 rounded-xl border border-sky-200 bg-sky-50 px-3 py-3 text-sm text-sky-900 dark:border-sky-900/70 dark:bg-sky-950/35 dark:text-sky-100">
                    <div className="flex items-start gap-2">
                        <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" />
                        <p>
                            Rules stay inert until explicitly approved and enabled. Agent or learned provenance, when
                            present, does not make a rule authoritative; conflicts produce no assignment and route the
                            row to review rather than guessing.
                        </p>
                    </div>
                </div>

                {mutationMessage && (
                    <div className="mt-4 rounded-xl border border-emerald-200 bg-emerald-50 px-3 py-3 text-sm text-emerald-900 dark:border-emerald-900/70 dark:bg-emerald-950/35 dark:text-emerald-100">
                        <div className="flex items-start gap-2">
                            <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0" />
                            <p>{mutationMessage}</p>
                        </div>
                    </div>
                )}
                {indexError && (
                    <div className="mt-4">
                        <ErrorPanel title="Rules could not be loaded" message={indexError} />
                    </div>
                )}

                <div className="mt-4 grid min-w-0 gap-4 xl:grid-cols-[minmax(280px,0.72fr)_minmax(0,1.8fr)]">
                    <aside className="min-w-0 rounded-xl border border-slate-200 bg-white dark:border-slate-800 dark:bg-slate-900">
                        <div className="border-b border-slate-200 px-3 py-3 dark:border-slate-800">
                            <h2 className="text-sm font-bold text-slate-950 dark:text-white">Workspace rules</h2>
                            <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                Newest 100 rules; versions remain immutable.
                            </p>
                        </div>
                        <div className="max-h-[760px] overflow-y-auto p-2">
                            {loadingIndex ? (
                                <div className="space-y-2 p-2" aria-label="Loading rules">
                                    {Array.from({ length: 4 }, (_, index) => (
                                        <div
                                            key={index}
                                            className="h-24 animate-pulse rounded-lg bg-slate-100 dark:bg-slate-800"
                                        />
                                    ))}
                                </div>
                            ) : (indexData?.rules.length ?? 0) === 0 ? (
                                <div className="px-3 py-8 text-center">
                                    <ListFilter className="mx-auto h-8 w-8 text-slate-300 dark:text-slate-600" />
                                    <p className="mt-2 text-sm font-semibold text-slate-800 dark:text-slate-100">
                                        No rules yet
                                    </p>
                                    <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                                        Create a structured draft, simulate it, then submit it for explicit approval.
                                    </p>
                                </div>
                            ) : (
                                <div className="space-y-2">
                                    {(indexData?.rules ?? []).map((rule) => {
                                        const version = latestVersionByRule.get(rule.id);
                                        const summary = simulationSummaries.get(rule.id);
                                        const selected = rule.id === selectedRuleId;
                                        return (
                                            <button
                                                type="button"
                                                key={rule.id}
                                                onClick={() => setSelectedRuleId(rule.id)}
                                                aria-pressed={selected}
                                                className={`block w-full min-w-0 rounded-lg border p-3 text-left focus:ring-2 focus:ring-[#2a9d8f] focus:outline-none ${
                                                    selected
                                                        ? 'border-[#2a9d8f] bg-[#2a9d8f]/5 dark:bg-[#2a9d8f]/10'
                                                        : 'border-slate-200 bg-white hover:bg-slate-50 dark:border-slate-800 dark:bg-slate-900 dark:hover:bg-slate-800/70'
                                                }`}
                                            >
                                                <div className="flex min-w-0 items-start justify-between gap-2">
                                                    <p className="min-w-0 text-sm font-bold wrap-anywhere text-slate-950 dark:text-white">
                                                        {ruleName(rule)}
                                                    </p>
                                                    <div className="flex shrink-0 flex-col items-end gap-1">
                                                        <StatusBadge status={rule.status} />
                                                        <InertBadge status={rule.status} />
                                                    </div>
                                                </div>
                                                <p className="mt-1 truncate text-xs text-slate-500 dark:text-slate-400">
                                                    {actionSummary(
                                                        version,
                                                        indexData?.accounts ?? [],
                                                        indexData?.parties ?? [],
                                                    )}
                                                </p>
                                                <div className="mt-2 flex flex-wrap gap-1.5 text-[10px] text-slate-500 dark:text-slate-400">
                                                    <span className="rounded bg-slate-100 px-1.5 py-0.5 dark:bg-slate-800">
                                                        {stateLabel(rule.rule_origin)} origin
                                                    </span>
                                                    <span className="rounded bg-slate-100 px-1.5 py-0.5 dark:bg-slate-800">
                                                        priority {rule.priority}
                                                    </span>
                                                    {version && (
                                                        <span className="rounded bg-slate-100 px-1.5 py-0.5 font-mono dark:bg-slate-800">
                                                            v{version.version_number}{' '}
                                                            {shortHash(version.canonical_sha256, 7)}
                                                        </span>
                                                    )}
                                                </div>
                                                <p className="mt-2 text-xs text-slate-500 dark:text-slate-400">
                                                    {summary
                                                        ? `Last simulation ${formatDateTime(summary.created_at)} · ${summary.match_count} match · ${summary.conflict_count} conflict`
                                                        : 'No simulation recorded'}
                                                </p>
                                            </button>
                                        );
                                    })}
                                </div>
                            )}
                        </div>
                    </aside>

                    <main className="min-w-0 space-y-4">
                        {editorMode && indexData && (
                            <EditorPanel
                                draft={draft}
                                setDraft={setDraft}
                                mode={editorMode}
                                error={editorError}
                                saving={saving}
                                idempotencyKey={editorKey}
                                onRegenerateKey={() => setEditorKey(`rule-editor-${crypto.randomUUID()}`)}
                                onCancel={() => setEditorMode(null)}
                                onSave={() => void saveRule()}
                                accounts={indexData.accounts}
                                parties={indexData.parties}
                                financialAccounts={indexData.financial_accounts}
                            />
                        )}

                        {detailError && <ErrorPanel title="Rule action or detail failed" message={detailError} />}
                        {loadingDetail ? (
                            <div className="rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-800 dark:bg-slate-900">
                                <Loader2 className="h-5 w-5 animate-spin text-[#2a9d8f]" />
                            </div>
                        ) : !selectedRule || !detail ? (
                            <div className="rounded-xl border border-slate-200 bg-white px-4 py-10 text-center dark:border-slate-800 dark:bg-slate-900">
                                <p className="text-sm font-semibold text-slate-800 dark:text-slate-100">
                                    Select or create a rule
                                </p>
                                <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                                    Lifecycle, immutable versions, and simulations appear here.
                                </p>
                            </div>
                        ) : (
                            <>
                                <section className="min-w-0 rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-800 dark:bg-slate-900">
                                    <div className="flex flex-wrap items-start justify-between gap-3">
                                        <div className="min-w-0">
                                            <div className="flex flex-wrap items-center gap-2">
                                                <h2 className="text-lg font-bold wrap-anywhere text-slate-950 dark:text-white">
                                                    {ruleName(selectedRule)}
                                                </h2>
                                                <StatusBadge status={selectedRule.status} />
                                                <InertBadge status={selectedRule.status} />
                                                {selectedRule.revision_status && (
                                                    <StatusBadge status={`${selectedRule.revision_status}_revision`} />
                                                )}
                                            </div>
                                            <p className="mt-1 text-sm text-slate-600 dark:text-slate-300">
                                                {subjectVersion
                                                    ? actionSummary(
                                                          subjectVersion,
                                                          indexData?.accounts ?? [],
                                                          indexData?.parties ?? [],
                                                      )
                                                    : 'No version disclosed'}
                                            </p>
                                        </div>
                                        <div className="flex flex-wrap gap-2">
                                            {canDraft && effectiveLifecycleStatus === 'learned' && (
                                                <button
                                                    type="button"
                                                    disabled={transitioning !== null}
                                                    onClick={() => void transition('suggested')}
                                                    className={primaryButton()}
                                                >
                                                    {transitioning === 'suggested' && (
                                                        <Loader2 className="h-4 w-4 animate-spin" />
                                                    )}
                                                    Mark suggested
                                                </button>
                                            )}
                                            {canDraft && effectiveLifecycleStatus === 'suggested' && (
                                                <button
                                                    type="button"
                                                    disabled={transitioning !== null}
                                                    onClick={() => void transition('draft')}
                                                    className={primaryButton()}
                                                >
                                                    {transitioning === 'draft' && (
                                                        <Loader2 className="h-4 w-4 animate-spin" />
                                                    )}
                                                    Move to draft
                                                </button>
                                            )}
                                            {canDraft && effectiveLifecycleStatus === 'rejected' && (
                                                <button
                                                    type="button"
                                                    disabled={transitioning !== null}
                                                    onClick={() => void transition('draft')}
                                                    className={secondaryButton()}
                                                >
                                                    Return to draft
                                                </button>
                                            )}
                                            {canPost &&
                                                ['learned', 'suggested', 'draft'].includes(
                                                    effectiveLifecycleStatus,
                                                ) && (
                                                    <button
                                                        type="button"
                                                        disabled={transitioning !== null}
                                                        onClick={() => void transition('rejected')}
                                                        className={secondaryButton()}
                                                        title="Rejection requires approval/post capability even for untriaged learned candidates."
                                                    >
                                                        Reject candidate
                                                    </button>
                                                )}
                                            {canDraft && canEditCurrent && (
                                                <button type="button" onClick={startEdit} className={secondaryButton()}>
                                                    <FileDiff className="h-4 w-4" /> Edit as immutable revision
                                                </button>
                                            )}
                                            {canPost && effectiveLifecycleStatus === 'draft' && (
                                                <button
                                                    type="button"
                                                    disabled={transitioning !== null}
                                                    onClick={() => void transition('pending_approval')}
                                                    className={primaryButton()}
                                                >
                                                    {transitioning === 'pending_approval' && (
                                                        <Loader2 className="h-4 w-4 animate-spin" />
                                                    )}{' '}
                                                    Submit for approval
                                                </button>
                                            )}
                                            {canPost && effectiveLifecycleStatus === 'pending_approval' && (
                                                <>
                                                    <button
                                                        type="button"
                                                        disabled={transitioning !== null || approvalBlocked}
                                                        onClick={() => void transition('approved')}
                                                        className={primaryButton()}
                                                        title={approvalEvidence.reason}
                                                    >
                                                        {transitioning === 'approved' && (
                                                            <Loader2 className="h-4 w-4 animate-spin" />
                                                        )}{' '}
                                                        Approve rule
                                                    </button>
                                                    <button
                                                        type="button"
                                                        disabled={transitioning !== null}
                                                        onClick={() => void transition('rejected')}
                                                        className={secondaryButton()}
                                                    >
                                                        Reject
                                                    </button>
                                                </>
                                            )}
                                            {canPost && effectiveLifecycleStatus === 'approved' && (
                                                <button
                                                    type="button"
                                                    disabled={transitioning !== null}
                                                    onClick={() => void transition('enabled')}
                                                    className={primaryButton()}
                                                >
                                                    {transitioning === 'enabled' && (
                                                        <Loader2 className="h-4 w-4 animate-spin" />
                                                    )}{' '}
                                                    Enable rule
                                                </button>
                                            )}
                                            {canPost && effectiveLifecycleStatus === 'enabled' && (
                                                <button
                                                    type="button"
                                                    disabled={transitioning !== null}
                                                    onClick={() => void transition('disabled')}
                                                    className={secondaryButton()}
                                                >
                                                    Disable rule
                                                </button>
                                            )}
                                            {canPost && effectiveLifecycleStatus === 'disabled' && (
                                                <button
                                                    type="button"
                                                    disabled={transitioning !== null}
                                                    onClick={() => void transition('enabled')}
                                                    className={primaryButton()}
                                                >
                                                    Enable rule
                                                </button>
                                            )}
                                        </div>
                                    </div>

                                    <div className="mt-4 grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
                                        <Field label="Origin / provenance">
                                            {stateLabel(selectedRule.rule_origin)} · {selectedRule.creation_actor_type}
                                            {selectedRule.agent_provenance
                                                ? ' · agent-generated'
                                                : ' · manual workspace rule'}
                                        </Field>
                                        <Field label="Lifecycle version">{selectedRule.lifecycle_version}</Field>
                                        <Field label="Priority">{selectedRule.priority}</Field>
                                        <Field label="Updated">{formatDateTime(selectedRule.updated_at)}</Field>
                                    </div>
                                    <div className="mt-3 rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-900 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100">
                                        <div className="flex items-start gap-2">
                                            <Info className="mt-0.5 h-4 w-4 shrink-0" />
                                            <p>
                                                Approval action: {approvalEvidence.reason} Approval enables lifecycle
                                                progression only; it does not apply effects or write accounting records.
                                            </p>
                                        </div>
                                    </div>
                                </section>

                                <section className="min-w-0 rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-800 dark:bg-slate-900">
                                    <div className="flex flex-wrap items-start justify-between gap-3">
                                        <div>
                                            <h3 className="text-base font-bold text-slate-950 dark:text-white">
                                                Immutable version and exact diff
                                            </h3>
                                            <p className="mt-1 text-sm text-slate-600 dark:text-slate-300">
                                                Edits create new immutable versions. Canonical hashes identify the exact
                                                evaluated AST; priority and origin are version metadata included in the
                                                diff below.
                                            </p>
                                        </div>
                                        {subjectVersion && (
                                            <StatusBadge status={versionStatus(subjectVersion, selectedRule)} />
                                        )}
                                    </div>
                                    {subjectVersion && (
                                        <div className="mt-4 grid gap-3 lg:grid-cols-2">
                                            <div className="min-w-0 rounded-lg bg-slate-50 p-3 dark:bg-slate-950/50">
                                                <Field
                                                    label={`Current subject version v${subjectVersion.version_number}`}
                                                    mono
                                                >
                                                    {subjectVersion.canonical_sha256}
                                                </Field>
                                                <div className="mt-2 grid gap-2 sm:grid-cols-3">
                                                    <Field label="Schema">{subjectVersion.schema_version}</Field>
                                                    <Field label="Evaluator">{subjectVersion.evaluator_version}</Field>
                                                    <Field label="Normalizer">
                                                        {subjectVersion.normalizer_version}
                                                    </Field>
                                                </div>
                                            </div>
                                            <div className="min-w-0 rounded-lg bg-slate-50 p-3 dark:bg-slate-950/50">
                                                <Field label="Previous immutable version" mono>
                                                    {previousVersion
                                                        ? `v${previousVersion.version_number} · ${shortHash(previousVersion.canonical_sha256, 18)}`
                                                        : 'No previous version'}
                                                </Field>
                                                <p className="mt-2 text-sm text-slate-600 dark:text-slate-300">
                                                    {versionDiff.length > 0
                                                        ? `${versionDiff.length} exact JSON differences from previous version.`
                                                        : 'No AST or version-metadata differences, or no previous version to compare.'}
                                                </p>
                                            </div>
                                        </div>
                                    )}
                                    {versionDiff.length > 0 && (
                                        <div className="mt-3 overflow-hidden rounded-lg border border-slate-200 dark:border-slate-800">
                                            <div className="max-h-72 overflow-auto">
                                                <table className="w-full min-w-[620px] border-collapse text-left text-xs">
                                                    <thead className="bg-slate-50 text-slate-600 dark:bg-slate-950 dark:text-slate-300">
                                                        <tr>
                                                            <th className="px-2 py-2 font-semibold">JSON path</th>
                                                            <th className="px-2 py-2 font-semibold">Before</th>
                                                            <th className="px-2 py-2 font-semibold">After</th>
                                                        </tr>
                                                    </thead>
                                                    <tbody className="divide-y divide-slate-200 dark:divide-slate-800">
                                                        {versionDiff.map((entry) => (
                                                            <tr key={entry.path}>
                                                                <td className="px-2 py-2 font-mono wrap-anywhere text-slate-700 dark:text-slate-200">
                                                                    {entry.path}
                                                                </td>
                                                                <td className="px-2 py-2 font-mono wrap-anywhere text-rose-700 dark:text-rose-300">
                                                                    {formatDiffValue(entry.before)}
                                                                </td>
                                                                <td className="px-2 py-2 font-mono wrap-anywhere text-emerald-700 dark:text-emerald-300">
                                                                    {formatDiffValue(entry.after)}
                                                                </td>
                                                            </tr>
                                                        ))}
                                                    </tbody>
                                                </table>
                                            </div>
                                        </div>
                                    )}
                                    {astForSubject && (
                                        <div className="mt-3">
                                            <JsonDetails
                                                label="Canonical AST (read-only audit view)"
                                                value={astForSubject}
                                            />
                                        </div>
                                    )}
                                    {!editableAst && subjectVersion && (
                                        <p className="mt-3 rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-900 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100">
                                            This immutable AST uses nested logic outside the flat structured editor. It
                                            remains readable here, but this UI will not silently rewrite it.
                                        </p>
                                    )}
                                </section>

                                <section className="min-w-0 rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-800 dark:bg-slate-900">
                                    <div className="flex flex-wrap items-start justify-between gap-3">
                                        <div>
                                            <h3 className="flex items-center gap-2 text-base font-bold text-slate-950 dark:text-white">
                                                <FlaskConical className="h-4 w-4 text-[#2a9d8f]" /> Draft simulation
                                                before approval
                                            </h3>
                                            <p className="mt-1 max-w-3xl text-sm text-slate-600 dark:text-slate-300">
                                                Choose exact immutable row snapshots and rule versions. Output explains
                                                match, no-match, effects, and conflicts in an isolated preview; it never
                                                applies them, writes production state, or generates proposals.
                                            </p>
                                        </div>
                                        <button
                                            type="button"
                                            onClick={() => void runSimulation()}
                                            disabled={
                                                !canDraft ||
                                                runningSimulation ||
                                                selectedItemIds.length === 0 ||
                                                selectedSimulationVersionIds.length === 0
                                            }
                                            className={primaryButton()}
                                        >
                                            {runningSimulation && <Loader2 className="h-4 w-4 animate-spin" />} Run
                                            exact simulation
                                        </button>
                                    </div>
                                    {simulationError && (
                                        <div className="mt-3">
                                            <ErrorPanel title="Simulation failed" message={simulationError} />
                                        </div>
                                    )}
                                    {itemsError && (
                                        <div className="mt-3">
                                            <ErrorPanel title="Review rows could not be loaded" message={itemsError} />
                                        </div>
                                    )}

                                    <div className="mt-4 grid gap-4 xl:grid-cols-2">
                                        <div className="min-w-0 rounded-lg border border-slate-200 p-3 dark:border-slate-800">
                                            <h4 className="text-sm font-bold text-slate-900 dark:text-slate-100">
                                                Rule versions to evaluate
                                            </h4>
                                            <div className="mt-2 max-h-56 space-y-2 overflow-y-auto pr-1">
                                                {subjectVersion && (
                                                    <label className="flex items-start gap-2 rounded-md bg-slate-50 p-2 text-sm dark:bg-slate-950/50">
                                                        <input
                                                            type="checkbox"
                                                            checked={selectedSimulationVersionIds.includes(
                                                                subjectVersion.id,
                                                            )}
                                                            onChange={(event) =>
                                                                subjectIsCurrentEnabled
                                                                    ? toggleCurrentSimulationVersion(
                                                                          subjectVersion,
                                                                          event.target.checked,
                                                                      )
                                                                    : toggleInertSimulationVersion(
                                                                          subjectVersion,
                                                                          event.target.checked,
                                                                      )
                                                            }
                                                            disabled={
                                                                subjectIsCurrentEnabled && hasIsolatedInertSelection
                                                            }
                                                            className="mt-1 h-4 w-4 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f] disabled:cursor-not-allowed disabled:opacity-50"
                                                        />
                                                        <span className="min-w-0">
                                                            <span className="font-semibold">
                                                                This rule v{subjectVersion.version_number}
                                                            </span>
                                                            <span
                                                                className={`mt-1 inline-flex rounded-md border px-1.5 py-0.5 text-[10px] font-bold ${
                                                                    subjectIsCurrentEnabled
                                                                        ? 'border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-900/70 dark:bg-emerald-950/35 dark:text-emerald-300'
                                                                        : 'border-amber-200 bg-amber-50 text-amber-800 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-200'
                                                                }`}
                                                            >
                                                                {subjectIsCurrentEnabled
                                                                    ? 'current enabled production version'
                                                                    : 'isolated inert preview · not active in production'}
                                                            </span>
                                                            <span className="mt-1 block font-mono text-[11px] wrap-anywhere text-slate-500 dark:text-slate-400">
                                                                {subjectVersion.canonical_sha256}
                                                            </span>
                                                        </span>
                                                    </label>
                                                )}
                                                <div className="space-y-2 border-t border-slate-200 pt-3 dark:border-slate-800">
                                                    <div>
                                                        <p className="text-xs font-bold tracking-wide text-slate-600 uppercase dark:text-slate-300">
                                                            Current enabled production versions
                                                        </p>
                                                        <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                                            These versions may be combined in one production-rule
                                                            simulation cohort.
                                                        </p>
                                                    </div>
                                                    {otherSimulationVersions.currentEnabled.length === 0 ? (
                                                        <p className="rounded-md bg-slate-50 px-2 py-2 text-xs text-slate-500 dark:bg-slate-950/50 dark:text-slate-400">
                                                            No other current enabled versions are available in the
                                                            newest-100 index window.
                                                        </p>
                                                    ) : (
                                                        otherSimulationVersions.currentEnabled.map((version) => {
                                                            const rule = simulationRulesById.get(version.rule_id);
                                                            return (
                                                                <label
                                                                    key={version.id}
                                                                    className="flex items-start gap-2 rounded-md bg-slate-50 p-2 text-sm dark:bg-slate-950/50"
                                                                >
                                                                    <input
                                                                        type="checkbox"
                                                                        checked={selectedSimulationVersionIds.includes(
                                                                            version.id,
                                                                        )}
                                                                        onChange={(event) =>
                                                                            toggleCurrentSimulationVersion(
                                                                                version,
                                                                                event.target.checked,
                                                                            )
                                                                        }
                                                                        disabled={hasIsolatedInertSelection}
                                                                        className="mt-1 h-4 w-4 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f] disabled:cursor-not-allowed disabled:opacity-50"
                                                                    />
                                                                    <span className="min-w-0">
                                                                        <span className="font-semibold">
                                                                            {ruleName(rule)} v{version.version_number}
                                                                        </span>
                                                                        <span className="ml-1 rounded-md border border-emerald-200 bg-emerald-50 px-1.5 py-0.5 text-[10px] font-bold text-emerald-700 dark:border-emerald-900/70 dark:bg-emerald-950/35 dark:text-emerald-300">
                                                                            current enabled
                                                                        </span>
                                                                        <span className="block text-[11px] text-slate-500 dark:text-slate-400">
                                                                            priority {version.priority} · hash{' '}
                                                                            {shortHash(version.canonical_sha256, 10)}
                                                                        </span>
                                                                    </span>
                                                                </label>
                                                            );
                                                        })
                                                    )}
                                                </div>

                                                <div className="space-y-2 border-t border-slate-200 pt-3 dark:border-slate-800">
                                                    <div>
                                                        <p className="text-xs font-bold tracking-wide text-amber-700 uppercase dark:text-amber-300">
                                                            Isolated inert previews
                                                        </p>
                                                        <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                                            Candidate or non-current versions are never presented as
                                                            active production rules. Selecting one replaces every other
                                                            version and runs as a single-version isolated preview.
                                                        </p>
                                                    </div>
                                                    {otherSimulationVersions.inert.length === 0 ? (
                                                        <p className="rounded-md bg-amber-50 px-2 py-2 text-xs text-amber-800 dark:bg-amber-950/30 dark:text-amber-200">
                                                            No candidate or non-current latest versions are available in
                                                            the newest-100 index window.
                                                        </p>
                                                    ) : (
                                                        otherSimulationVersions.inert.map((version) => {
                                                            const rule = simulationRulesById.get(version.rule_id);
                                                            const nonCurrentEnabledRule = rule?.status === 'enabled';
                                                            return (
                                                                <label
                                                                    key={version.id}
                                                                    className="flex items-start gap-2 rounded-md border border-amber-200 bg-amber-50 p-2 text-sm dark:border-amber-900/60 dark:bg-amber-950/20"
                                                                >
                                                                    <input
                                                                        type="checkbox"
                                                                        checked={selectedSimulationVersionIds.includes(
                                                                            version.id,
                                                                        )}
                                                                        onChange={(event) =>
                                                                            toggleInertSimulationVersion(
                                                                                version,
                                                                                event.target.checked,
                                                                            )
                                                                        }
                                                                        className="mt-1 h-4 w-4 rounded border-amber-300 text-amber-600 focus:ring-amber-500"
                                                                    />
                                                                    <span className="min-w-0">
                                                                        <span className="font-semibold">
                                                                            {ruleName(rule)} v{version.version_number}
                                                                        </span>
                                                                        <span className="ml-1 rounded-md border border-amber-300 bg-white px-1.5 py-0.5 text-[10px] font-bold text-amber-800 dark:border-amber-800 dark:bg-amber-950/50 dark:text-amber-200">
                                                                            isolated inert preview
                                                                        </span>
                                                                        <span className="block text-[11px] text-amber-800 dark:text-amber-200">
                                                                            {nonCurrentEnabledRule
                                                                                ? 'non-current immutable version · not active in production'
                                                                                : `${stateLabel(rule?.status ?? 'unknown')} lifecycle · not active in production`}
                                                                        </span>
                                                                        <span className="block text-[11px] text-slate-500 dark:text-slate-400">
                                                                            priority {version.priority} · hash{' '}
                                                                            {shortHash(version.canonical_sha256, 10)}
                                                                        </span>
                                                                    </span>
                                                                </label>
                                                            );
                                                        })
                                                    )}
                                                    {hasIsolatedInertSelection && (
                                                        <p className="rounded-md border border-amber-300 bg-amber-100 px-2 py-2 text-xs font-semibold text-amber-900 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-100">
                                                            An isolated inert preview is selected. Current production
                                                            versions are disabled until that selection is cleared.
                                                        </p>
                                                    )}
                                                </div>
                                            </div>
                                        </div>
                                        <div className="min-w-0 rounded-lg border border-slate-200 p-3 dark:border-slate-800">
                                            <h4 className="text-sm font-bold text-slate-900 dark:text-slate-100">
                                                Canonical review rows
                                            </h4>
                                            <div className="mt-2 max-h-56 space-y-2 overflow-y-auto pr-1">
                                                {items.length === 0 ? (
                                                    <p className="rounded-md bg-slate-50 px-2 py-3 text-sm text-slate-500 dark:bg-slate-950/50 dark:text-slate-400">
                                                        No normalized review rows are available. Upload a manual CSV in
                                                        Review first.
                                                    </p>
                                                ) : (
                                                    items.map((item) => (
                                                        <label
                                                            key={item.id}
                                                            className="flex items-start gap-2 rounded-md bg-slate-50 p-2 text-sm dark:bg-slate-950/50"
                                                        >
                                                            <input
                                                                type="checkbox"
                                                                checked={selectedItemIds.includes(item.id)}
                                                                onChange={(event) =>
                                                                    setSelectedItemIds((current) =>
                                                                        event.target.checked
                                                                            ? [...new Set([...current, item.id])]
                                                                            : current.filter((id) => id !== item.id),
                                                                    )
                                                                }
                                                                className="mt-1 h-4 w-4 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f]"
                                                            />
                                                            <span className="min-w-0 flex-1">
                                                                <span className="block truncate font-semibold text-slate-800 dark:text-slate-100">
                                                                    {item.description}
                                                                </span>
                                                                <span className="block text-[11px] text-slate-500 dark:text-slate-400">
                                                                    {item.transaction_date} ·{' '}
                                                                    {formatMoney(item.amount, item.currency_code)} · row
                                                                    v{item.version}
                                                                </span>
                                                            </span>
                                                        </label>
                                                    ))
                                                )}
                                            </div>
                                            <p className="mt-2 text-xs text-slate-500 dark:text-slate-400">
                                                Latest normalized rows, capped at 20 for this operational picker.
                                                Idempotency key{' '}
                                                <span className="font-mono wrap-anywhere">
                                                    {shortHash(simulationKey, 18)}
                                                </span>
                                            </p>
                                        </div>
                                    </div>

                                    {simulationDetail ? (
                                        <div className="mt-4 space-y-3">
                                            <div
                                                className={`rounded-xl border px-3 py-3 ${freshnessClasses(simulationDetail.freshness)}`}
                                            >
                                                <div className="flex flex-wrap items-center justify-between gap-2">
                                                    <div className="flex flex-wrap items-center gap-2 font-semibold">
                                                        <Fingerprint className="h-4 w-4" /> Snapshot{' '}
                                                        {shortHash(simulationDetail.simulation.snapshot_sha256, 16)} ·{' '}
                                                        {stateLabel(simulationDetail.freshness)}
                                                        {simulationDetail.simulation.inert_preview && (
                                                            <span className="rounded-md border border-amber-300 bg-amber-100 px-2 py-0.5 text-[11px] font-bold text-amber-900 dark:border-amber-800 dark:bg-amber-950/50 dark:text-amber-100">
                                                                inert_preview
                                                            </span>
                                                        )}
                                                    </div>
                                                    <div className="text-xs">
                                                        expires {formatDateTime(simulationDetail.simulation.expires_at)}{' '}
                                                        · created{' '}
                                                        {formatDateTime(simulationDetail.simulation.created_at)}
                                                    </div>
                                                </div>
                                                {simulationDetail.simulation.inert_preview && (
                                                    <p className="mt-2 rounded-md border border-amber-300 bg-amber-100 px-2.5 py-2 text-sm font-semibold text-amber-950 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-100">
                                                        Isolated inert preview: this snapshot evaluated a candidate or
                                                        non-current immutable version by itself. It is non-production
                                                        evidence and does not represent enabled-rule behavior.
                                                    </p>
                                                )}
                                                <p className="mt-1 text-sm">
                                                    {simulationDetail.freshness === 'fresh'
                                                        ? 'The immutable item, target, rule, evaluator, timezone, and currency snapshots still match live state.'
                                                        : simulationDetail.freshness === 'stale'
                                                          ? 'Live row or target state diverged from this immutable snapshot. Rerun before relying on or approving from it.'
                                                          : 'This snapshot expired. Rerun before relying on or approving from it.'}
                                                </p>
                                            </div>
                                            <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-5">
                                                <Field label="Snapshot hash" mono>
                                                    {simulationDetail.simulation.snapshot_sha256}
                                                </Field>
                                                <Field label="Schema / evaluator / normalizer">
                                                    {simulationDetail.simulation.schema_version} /{' '}
                                                    {simulationDetail.simulation.evaluator_version} /{' '}
                                                    {simulationDetail.simulation.normalizer_version}
                                                </Field>
                                                <Field label="Timezone">
                                                    {simulationDetail.simulation.workspace_timezone}
                                                </Field>
                                                <Field label="Currency">
                                                    {simulationDetail.simulation.workspace_currency}
                                                </Field>
                                                <Field label="Evaluations">{simulationDetail.evaluations.length}</Field>
                                            </div>
                                            <div className="rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-sm text-slate-700 dark:border-slate-800 dark:bg-slate-950/50 dark:text-slate-200">
                                                Conflict resolution: workspace-origin rules outrank imported/template
                                                origins; more specific account/source/direction/reference and narrower
                                                amount/date ranges win. Equal specificity uses higher numeric priority.
                                                If no strict winner exists, assignment is suppressed as a conflict
                                                instead of guessing.
                                            </div>
                                            <div className="grid gap-3">
                                                {simulationDetail.evaluations.map((evaluation) => (
                                                    <EvaluationCard
                                                        key={evaluation.id}
                                                        evaluation={evaluation}
                                                        simulation={simulationDetail.simulation}
                                                        accounts={indexData?.accounts ?? []}
                                                        parties={indexData?.parties ?? []}
                                                    />
                                                ))}
                                            </div>
                                        </div>
                                    ) : (
                                        <div className="mt-4 rounded-xl border border-dashed border-slate-300 px-4 py-8 text-center dark:border-slate-700">
                                            <Clock3 className="mx-auto h-7 w-7 text-slate-300 dark:text-slate-600" />
                                            <p className="mt-2 text-sm font-semibold text-slate-800 dark:text-slate-100">
                                                No simulation selected
                                            </p>
                                            <p className="mt-1 text-sm text-slate-500 dark:text-slate-400">
                                                Run an exact simulation before submitting or approving this rule.
                                            </p>
                                        </div>
                                    )}
                                </section>

                                <section className="min-w-0 rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-800 dark:bg-slate-900">
                                    <h3 className="flex items-center gap-2 text-base font-bold text-slate-950 dark:text-white">
                                        <Fingerprint className="h-4 w-4 text-[#2a9d8f]" /> Correction-feedback
                                        provenance
                                    </h3>
                                    <p className="mt-1 text-sm text-slate-600 dark:text-slate-300">
                                        Positive correction evidence is immutable audit provenance. It does not make
                                        this candidate authoritative.
                                    </p>
                                    <div className="mt-4">
                                        <RuleFeedbackProvenancePanel
                                            slug={slug}
                                            rows={detail.feedback_provenance}
                                            provenanceSummary={detail.rule.provenance_summary}
                                            accounts={indexData?.accounts ?? []}
                                            parties={indexData?.parties ?? []}
                                            financialAccounts={indexData?.financial_accounts ?? []}
                                        />
                                    </div>
                                </section>

                                <section className="grid min-w-0 gap-4 xl:grid-cols-2">
                                    <div className="min-w-0 rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-800 dark:bg-slate-900">
                                        <h3 className="flex items-center gap-2 text-base font-bold text-slate-950 dark:text-white">
                                            <History className="h-4 w-4 text-[#2a9d8f]" /> Version history
                                        </h3>
                                        <div className="mt-3 space-y-2">
                                            {detail.versions.map((version) => (
                                                <div
                                                    key={version.id}
                                                    className="rounded-lg border border-slate-200 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-950/50"
                                                >
                                                    <div className="flex flex-wrap items-center justify-between gap-2">
                                                        <p className="text-sm font-bold text-slate-900 dark:text-slate-100">
                                                            Version {version.version_number}
                                                        </p>
                                                        <StatusBadge status={versionStatus(version, detail.rule)} />
                                                    </div>
                                                    <p className="mt-1 font-mono text-[11px] wrap-anywhere text-slate-500 dark:text-slate-400">
                                                        {version.canonical_sha256}
                                                    </p>
                                                    <p className="mt-1 text-xs text-slate-500 dark:text-slate-400">
                                                        {formatDateTime(version.created_at)} · actor{' '}
                                                        {version.actor_type} · priority {version.priority}
                                                    </p>
                                                </div>
                                            ))}
                                        </div>
                                    </div>
                                    <div className="min-w-0 rounded-xl border border-slate-200 bg-white p-4 dark:border-slate-800 dark:bg-slate-900">
                                        <h3 className="text-base font-bold text-slate-950 dark:text-white">
                                            Audit and provenance
                                        </h3>
                                        <div className="mt-3 max-h-96 space-y-2 overflow-y-auto pr-1">
                                            {detail.events.map((event) => (
                                                <div
                                                    key={event.id}
                                                    className="rounded-lg bg-slate-50 p-2.5 text-sm dark:bg-slate-950/50"
                                                >
                                                    <p className="font-semibold text-slate-800 dark:text-slate-100">
                                                        {stateLabel(event.event_type)}
                                                    </p>
                                                    <p className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                                        {formatDateTime(event.created_at)} · actor {event.actor_type}
                                                        {event.previous_status || event.next_status
                                                            ? ` · ${stateLabel(event.previous_status)} → ${stateLabel(event.next_status)}`
                                                            : ''}
                                                    </p>
                                                </div>
                                            ))}
                                        </div>
                                        <div className="mt-3">
                                            <JsonDetails
                                                label="Rule provenance metadata"
                                                value={detail.rule.provenance_summary}
                                            />
                                        </div>
                                        {detail.rule.agent_provenance && (
                                            <div className="mt-3 rounded-md border border-amber-200 bg-amber-50 px-3 py-2 text-sm text-amber-900 dark:border-amber-900/70 dark:bg-amber-950/35 dark:text-amber-100">
                                                <div className="flex items-start gap-2">
                                                    <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                                                    Agent provenance is present. This rule remains non-authoritative
                                                    until explicit human approval and enablement.
                                                </div>
                                            </div>
                                        )}
                                    </div>
                                </section>
                            </>
                        )}
                    </main>
                </div>
            </div>
        </AppLayout>
    );
}
