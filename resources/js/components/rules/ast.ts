import type { JsonValue } from '@/types/books';

export type JsonObject = { [key: string]: JsonValue };

export interface PredicateDraft {
    id: string;
    field: string;
    op: string;
    value: string;
    valueEnd: string;
    currency: string;
}

export interface RuleActionDraft {
    assignCategory: boolean;
    categoryAccountId: string;
    assignParty: boolean;
    partyId: string;
    addTag: boolean;
    tagsText: string;
    routeReview: boolean;
    reviewRoute: string;
}

export interface RuleEditorDraft {
    name: string;
    priority: string;
    predicates: PredicateDraft[];
    actions: RuleActionDraft;
}

export interface JsonDiffEntry {
    path: string;
    before: JsonValue | undefined;
    after: JsonValue | undefined;
}

export const FIELD_CONFIGS: Record<
    string,
    {
        label: string;
        type: 'text' | 'amount' | 'date' | 'uuid' | 'enum';
        operators: string[];
        options?: string[];
        nullable?: boolean;
    }
> = {
    direction: { label: 'Direction', type: 'enum', operators: ['eq', 'ne', 'in'], options: ['inflow', 'outflow'] },
    amount: { label: 'Exact amount', type: 'amount', operators: ['eq', 'ne', 'in', 'lt', 'lte', 'gt', 'gte'] },
    currency_code: {
        label: 'Currency',
        type: 'enum',
        operators: ['eq', 'ne', 'in'],
        options: ['PHP', 'USD', 'EUR'],
    },
    transaction_date: {
        label: 'Transaction date',
        type: 'date',
        operators: ['eq', 'ne', 'in', 'lt', 'lte', 'gt', 'gte', 'date_between'],
    },
    description_normalized: {
        label: 'Normalized description',
        type: 'text',
        operators: ['eq', 'ne', 'in', 'contains_token', 'starts_with', 'ends_with'],
    },
    reference_normalized: {
        label: 'Normalized reference',
        type: 'text',
        operators: ['eq', 'ne', 'in', 'contains_token', 'starts_with', 'ends_with', 'is_null', 'is_not_null'],
        nullable: true,
    },
    strong_reference: {
        label: 'Strong reference',
        type: 'text',
        operators: ['eq', 'ne', 'in', 'contains_token', 'starts_with', 'ends_with', 'is_null', 'is_not_null'],
        nullable: true,
    },
    source_channel: {
        label: 'Source channel',
        type: 'enum',
        operators: ['eq', 'ne', 'in'],
        options: ['manual_csv', 'pdf_statement', 'image_statement', 'api', 'email', 'webhook', 'connector'],
    },
    target_kind: {
        label: 'Target kind',
        type: 'enum',
        operators: ['eq', 'ne', 'in'],
        options: ['ledger_transaction_candidate', 'reconciliation_statement_candidate'],
    },
    financial_account_id: {
        label: 'Financial account',
        type: 'uuid',
        operators: ['eq', 'ne', 'in', 'is_null', 'is_not_null'],
        nullable: true,
    },
};

export const OPERATOR_LABELS: Record<string, string> = {
    eq: 'equals',
    ne: 'does not equal',
    in: 'is one of',
    lt: 'is before/less than',
    lte: 'is on/before or at most',
    gt: 'is after/greater than',
    gte: 'is on/after or at least',
    date_between: 'is between',
    contains_token: 'contains token',
    starts_with: 'starts with',
    ends_with: 'ends with',
    is_null: 'is empty',
    is_not_null: 'is not empty',
};

const UUID_RE = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;
const DECIMAL_RE = /^-?\d+(\.\d+)?$/;

export function blankActions(): RuleActionDraft {
    return {
        assignCategory: false,
        categoryAccountId: '',
        assignParty: false,
        partyId: '',
        addTag: false,
        tagsText: '',
        routeReview: false,
        reviewRoute: 'needs_review',
    };
}

export function blankPredicate(currency = 'PHP'): PredicateDraft {
    return { id: crypto.randomUUID(), field: 'direction', op: 'eq', value: 'outflow', valueEnd: '', currency };
}

export function blankRuleDraft(currency = 'PHP'): RuleEditorDraft {
    return {
        name: '',
        priority: '0',
        predicates: [blankPredicate(currency)],
        actions: blankActions(),
    };
}

export function predicateOperators(field: string): string[] {
    return FIELD_CONFIGS[field]?.operators ?? ['eq'];
}

function splitList(raw: string): string[] {
    return raw
        .split(',')
        .map((value) => value.trim())
        .filter(Boolean);
}

function validateScalar(field: string, op: string, value: string): string | null {
    const config = FIELD_CONFIGS[field];
    if (!config) return `Unsupported field ${field}.`;
    if (!value.trim()) return `${config.label} requires a value.`;
    if (config.type === 'amount' && !DECIMAL_RE.test(value.trim())) {
        return 'Amount must be an exact decimal string such as -54.20; no currency symbols or exponent notation.';
    }
    if (config.type === 'date' && !DATE_RE.test(value.trim())) return 'Date must use YYYY-MM-DD.';
    if (config.type === 'uuid' && !UUID_RE.test(value.trim()))
        return 'Financial account must be a UUID selected from the list.';
    if (op === 'contains_token' && /\s/.test(value.trim()))
        return 'Contains token requires exactly one token without whitespace.';
    return null;
}

export function buildAst(draft: RuleEditorDraft): { ast?: JsonObject; error?: string } {
    const predicates: JsonObject[] = [];
    for (const row of draft.predicates) {
        const config = FIELD_CONFIGS[row.field];
        if (!config) return { error: `Unsupported field ${row.field}.` };
        if (!config.operators.includes(row.op))
            return { error: `${OPERATOR_LABELS[row.op] ?? row.op} is not valid for ${config.label}.` };
        if (row.op === 'is_null' || row.op === 'is_not_null') {
            if (!config.nullable) return { error: `${config.label} is never empty in canonical rows.` };
            predicates.push({ field: row.field, op: row.op });
            continue;
        }
        if (row.op === 'date_between') {
            if (!DATE_RE.test(row.value) || !DATE_RE.test(row.valueEnd)) {
                return { error: 'Date between requires start and end dates in YYYY-MM-DD format.' };
            }
            if (row.value > row.valueEnd) return { error: 'Date between start must be on or before the end date.' };
            predicates.push({
                field: row.field,
                op: row.op,
                value: { start: row.value, end: row.valueEnd },
            });
            continue;
        }
        if (row.op === 'in') {
            const values = splitList(row.value);
            if (values.length === 0)
                return { error: `${config.label} in-list requires at least one comma-separated value.` };
            for (const value of values) {
                const error = validateScalar(row.field, row.op, value);
                if (error) return { error };
            }
            const predicate: JsonObject = { field: row.field, op: row.op, value: values };
            if (row.field === 'amount') predicate.currency = row.currency;
            predicates.push(predicate);
            continue;
        }
        const error = validateScalar(row.field, row.op, row.value);
        if (error) return { error };
        const predicate: JsonObject = { field: row.field, op: row.op, value: row.value.trim() };
        if (row.field === 'amount') {
            if (!/^[A-Z]{3}$/.test(row.currency))
                return { error: 'Amount predicates require a three-letter currency code.' };
            predicate.currency = row.currency;
        }
        predicates.push(predicate);
    }
    if (predicates.length === 0) return { error: 'Add at least one structured condition.' };

    const actions: JsonObject[] = [];
    if (draft.actions.assignCategory) {
        if (!UUID_RE.test(draft.actions.categoryAccountId))
            return { error: 'Choose an existing active category account.' };
        actions.push({ family: 'assign_category', target_account_id: draft.actions.categoryAccountId });
    }
    if (draft.actions.assignParty) {
        if (!UUID_RE.test(draft.actions.partyId)) return { error: 'Choose an existing active party.' };
        actions.push({ family: 'assign_party', target_party_id: draft.actions.partyId });
    }
    if (draft.actions.addTag) {
        const tags = splitList(draft.actions.tagsText);
        if (tags.length === 0) return { error: 'Add at least one comma-separated tag or disable the tag action.' };
        actions.push({ family: 'add_tag', tags });
    }
    if (draft.actions.routeReview) {
        actions.push({ family: 'route_review', target_review_state: draft.actions.reviewRoute });
    }
    if (actions.length === 0) return { error: 'Choose at least one supported action.' };

    return {
        ast: {
            schema_version: 1,
            evaluator_version: 1,
            normalizer_version: 1,
            condition: { all: predicates },
            actions,
        },
    };
}

function scalarText(value: JsonValue): string {
    if (typeof value === 'string') return value;
    if (typeof value === 'number' || typeof value === 'boolean') return String(value);
    return JSON.stringify(value);
}

function parsePredicateValue(predicate: JsonObject, op: string): Pick<PredicateDraft, 'value' | 'valueEnd'> {
    const value = predicate.value;
    if (op === 'date_between' && value && typeof value === 'object' && !Array.isArray(value)) {
        return {
            value: typeof value.start === 'string' ? value.start : '',
            valueEnd: typeof value.end === 'string' ? value.end : '',
        };
    }
    if (Array.isArray(value)) return { value: value.map((item) => scalarText(item)).join(', '), valueEnd: '' };
    return { value: value === null || value === undefined ? '' : scalarText(value), valueEnd: '' };
}

export function parseAstDraft(astValue: JsonValue, fallbackCurrency = 'PHP'): RuleEditorDraft | null {
    if (!astValue || typeof astValue !== 'object' || Array.isArray(astValue)) return null;
    const ast = astValue as JsonObject;
    const condition = ast.condition;
    if (!condition || typeof condition !== 'object' || Array.isArray(condition)) return null;
    const conditionObject = condition as JsonObject;
    const rawPredicates = Array.isArray(conditionObject.all)
        ? conditionObject.all
        : typeof conditionObject.field === 'string'
          ? [conditionObject]
          : null;
    if (!rawPredicates || rawPredicates.length === 0) return null;
    const predicates: PredicateDraft[] = [];
    for (const raw of rawPredicates) {
        if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
        const predicate = raw as JsonObject;
        if (typeof predicate.field !== 'string' || typeof predicate.op !== 'string') return null;
        const config = FIELD_CONFIGS[predicate.field];
        if (!config?.operators.includes(predicate.op)) return null;
        const parsed = parsePredicateValue(predicate, predicate.op);
        predicates.push({
            id: crypto.randomUUID(),
            field: predicate.field,
            op: predicate.op,
            value: parsed.value,
            valueEnd: parsed.valueEnd,
            currency: typeof predicate.currency === 'string' ? predicate.currency : fallbackCurrency,
        });
    }

    const rawActions = ast.actions;
    if (!Array.isArray(rawActions)) return null;
    const actions = blankActions();
    for (const raw of rawActions) {
        if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
        const action = raw as JsonObject;
        if (action.family === 'assign_category' && typeof action.target_account_id === 'string') {
            actions.assignCategory = true;
            actions.categoryAccountId = action.target_account_id;
        } else if (action.family === 'assign_party' && typeof action.target_party_id === 'string') {
            actions.assignParty = true;
            actions.partyId = action.target_party_id;
        } else if (action.family === 'add_tag' && Array.isArray(action.tags)) {
            actions.addTag = true;
            actions.tagsText = action.tags.map((tag) => scalarText(tag)).join(', ');
        } else if (action.family === 'route_review' && typeof action.target_review_state === 'string') {
            actions.routeReview = true;
            actions.reviewRoute = action.target_review_state;
        } else {
            return null;
        }
    }

    return {
        name: '',
        priority: '0',
        predicates,
        actions,
    };
}

function displayJson(value: JsonValue | undefined): string {
    return value === undefined ? '∅' : JSON.stringify(value);
}

function stableStringify(value: JsonValue | undefined): string {
    if (Array.isArray(value)) return `[${value.map((item) => stableStringify(item)).join(',')}]`;
    if (value && typeof value === 'object') {
        const object = value as JsonObject;
        return `{${Object.keys(object)
            .sort()
            .map((key) => `${JSON.stringify(key)}:${stableStringify(object[key])}`)
            .join(',')}}`;
    }
    return JSON.stringify(value);
}

export function diffJson(
    before: JsonValue,
    after: JsonValue,
    path = '$',
    output: JsonDiffEntry[] = [],
): JsonDiffEntry[] {
    if (stableStringify(before) === stableStringify(after)) return output;
    const beforeObject = before && typeof before === 'object' && !Array.isArray(before) ? (before as JsonObject) : null;
    const afterObject = after && typeof after === 'object' && !Array.isArray(after) ? (after as JsonObject) : null;
    if (beforeObject && afterObject) {
        const keys = [...new Set([...Object.keys(beforeObject), ...Object.keys(afterObject)])].sort();
        for (const key of keys) diffJson(beforeObject[key], afterObject[key], `${path}.${key}`, output);
        return output;
    }
    if (Array.isArray(before) && Array.isArray(after)) {
        const length = Math.max(before.length, after.length);
        for (let index = 0; index < length; index += 1)
            diffJson(before[index], after[index], `${path}[${index}]`, output);
        return output;
    }
    output.push({ path, before, after });
    return output;
}

export function formatDiffValue(value: JsonValue | undefined): string {
    const rendered = displayJson(value);
    return rendered.length > 180 ? `${rendered.slice(0, 177)}…` : rendered;
}
