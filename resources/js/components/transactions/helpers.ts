import type { ComboboxOption } from '@/components/ui/Combobox';
import { ACCOUNT_TYPE_LABELS } from '@/lib/coa';
import { getCurrencyMeta, minorUnitsToMoney, moneyToMinorUnits, sumMoney } from '@/lib/money';
import type {
    AccountItem,
    AccountType,
    DimensionOption,
    JournalLineItem,
    PartyOption,
    TaxCodeOption,
} from '@/types/books';

export interface JournalDraftLine {
    key: string;
    account_id: string;
    description: string;
    debit: string;
    credit: string;
    party_id: string;
    tax_code_id: string;
    dimension_id: string;
}

export interface PaySplitLine {
    key: string;
    account_id: string;
    description: string;
    amount: string;
    tax_code_id: string;
    dimension_id: string;
}

export interface JournalBalanceSummary {
    totalDebit: string;
    totalCredit: string;
    difference: string;
    differenceMinor: bigint;
    hasNegative: boolean;
    validLineCount: number;
    isBalanced: boolean;
}

export function createDraftKey(prefix = 'line'): string {
    return `${prefix}-${Math.random().toString(36).slice(2, 10)}`;
}

export function buildAccountComboboxOptions(accounts: AccountItem[]): ComboboxOption[] {
    return accounts
        .filter((a) => a.is_active !== false && a.status !== 'deactivated' && a.status !== 'archived')
        .map((a) => ({
            value: a.id,
            label: a.account_number ? `${a.account_number} · ${a.name}` : a.name,
            group: ACCOUNT_TYPE_LABELS[a.account_type as AccountType] ?? a.account_type,
        }));
}

export function buildBankCashOptions(accounts: AccountItem[]): ComboboxOption[] {
    const preferred = accounts.filter(
        (a) => a.is_active !== false && (a.account_type === 'asset' || a.account_type === 'liability'),
    );
    const list = preferred.length > 0 ? preferred : accounts;
    return buildAccountComboboxOptions(list);
}

export function buildPartyOptions(parties: PartyOption[]): ComboboxOption[] {
    return parties.map((p) => ({
        value: p.id,
        label: p.name,
        group: p.party_type ? p.party_type.charAt(0).toUpperCase() + p.party_type.slice(1) : undefined,
    }));
}

export function buildTaxCodeOptions(taxCodes: TaxCodeOption[]): ComboboxOption[] {
    return taxCodes.map((t) => ({
        value: t.id,
        label: `${t.code} — ${t.name}${t.atc_code ? ` (${t.atc_code})` : ''}`,
        group: t.tax_type.toUpperCase(),
    }));
}

export function buildDimensionOptions(dimensions: DimensionOption[]): ComboboxOption[] {
    return dimensions.map((d) => ({
        value: d.id,
        label: `${d.code} · ${d.name}`,
        group: d.dimension_type.charAt(0).toUpperCase() + d.dimension_type.slice(1),
    }));
}

export function sanitizeDecimalInput(raw: string): string {
    const cleaned = raw.replace(/[^0-9.]/g, '');
    const dotIndex = cleaned.indexOf('.');
    if (dotIndex === -1) return cleaned;
    return `${cleaned.slice(0, dotIndex + 1)}${cleaned.slice(dotIndex + 1).replace(/\./g, '')}`;
}

export function computeJournalBalance(lines: JournalDraftLine[], currency: string): JournalBalanceSummary {
    const minor = getCurrencyMeta(currency).minorUnits;
    let debitSum = 0n;
    let creditSum = 0n;
    let hasNegative = false;
    let validLineCount = 0;

    for (const line of lines) {
        const dRaw = line.debit.trim();
        const cRaw = line.credit.trim();
        const d = dRaw ? moneyToMinorUnits(dRaw, minor) : 0n;
        const c = cRaw ? moneyToMinorUnits(cRaw, minor) : 0n;
        if (d < 0n || c < 0n) {
            hasNegative = true;
        }
        debitSum += d;
        creditSum += c;
        if (line.account_id && ((d > 0n && c === 0n) || (c > 0n && d === 0n))) {
            validLineCount++;
        }
    }

    const diffMinor = debitSum >= creditSum ? debitSum - creditSum : creditSum - debitSum;

    return {
        totalDebit: minorUnitsToMoney(debitSum, minor),
        totalCredit: minorUnitsToMoney(creditSum, minor),
        difference: minorUnitsToMoney(diffMinor, minor),
        differenceMinor: debitSum - creditSum,
        hasNegative,
        validLineCount,
        isBalanced: !hasNegative && validLineCount >= 2 && debitSum > 0n && debitSum === creditSum,
    };
}

export function computePaySplitsTotal(lines: PaySplitLine[], currency: string): string {
    const amounts = lines.map((l) => l.amount.trim()).filter((a) => a.length > 0);
    if (amounts.length === 0) {
        return minorUnitsToMoney(0n, getCurrencyMeta(currency).minorUnits);
    }
    return sumMoney(amounts, getCurrencyMeta(currency).minorUnits);
}

export function buildPayJournalLines(params: {
    mode: 'pay_in' | 'pay_out';
    bankAccountId: string;
    partyId: string;
    description: string;
    splits: PaySplitLine[];
    currency: string;
    exchangeRate: string;
}): JournalLineItem[] {
    const { mode, bankAccountId, partyId, description, splits, currency, exchangeRate } = params;
    const minor = getCurrencyMeta(currency).minorUnits;
    const validSplits = splits.filter(
        (s) => s.account_id && s.amount.trim() && moneyToMinorUnits(s.amount.trim(), minor) > 0n,
    );
    const total = sumMoney(
        validSplits.map((s) => s.amount.trim()),
        minor,
    );
    const zero = minorUnitsToMoney(0n, minor);
    const lines: JournalLineItem[] = [];

    // Bank/cash control line (line 1)
    lines.push({
        line_number: 1,
        account_id: bankAccountId,
        description: description || null,
        debit: mode === 'pay_in' ? total : zero,
        credit: mode === 'pay_out' ? total : zero,
        currency_code: currency,
        exchange_rate: exchangeRate || '1',
        foreign_debit: zero,
        foreign_credit: zero,
        party_id: partyId || null,
        tax_code_id: null,
        dimension_id: null,
    });

    validSplits.forEach((split, idx) => {
        const amt = minorUnitsToMoney(moneyToMinorUnits(split.amount.trim(), minor), minor);
        lines.push({
            line_number: idx + 2,
            account_id: split.account_id,
            description: split.description.trim() || description || null,
            debit: mode === 'pay_out' ? amt : zero,
            credit: mode === 'pay_in' ? amt : zero,
            currency_code: currency,
            exchange_rate: exchangeRate || '1',
            foreign_debit: zero,
            foreign_credit: zero,
            party_id: partyId || null,
            tax_code_id: split.tax_code_id || null,
            dimension_id: split.dimension_id || null,
        });
    });

    return lines;
}

export function buildTransferJournalLines(params: {
    fromAccountId: string;
    toAccountId: string;
    amount: string;
    description: string;
    currency: string;
    exchangeRate: string;
}): JournalLineItem[] {
    const { fromAccountId, toAccountId, amount, description, currency, exchangeRate } = params;
    const minor = getCurrencyMeta(currency).minorUnits;
    const normalized = minorUnitsToMoney(moneyToMinorUnits(amount.trim() || '0', minor), minor);
    const zero = minorUnitsToMoney(0n, minor);
    return [
        {
            line_number: 1,
            account_id: toAccountId,
            description: description || null,
            debit: normalized,
            credit: zero,
            currency_code: currency,
            exchange_rate: exchangeRate || '1',
            foreign_debit: zero,
            foreign_credit: zero,
            party_id: null,
            tax_code_id: null,
            dimension_id: null,
        },
        {
            line_number: 2,
            account_id: fromAccountId,
            description: description || null,
            debit: zero,
            credit: normalized,
            currency_code: currency,
            exchange_rate: exchangeRate || '1',
            foreign_debit: zero,
            foreign_credit: zero,
            party_id: null,
            tax_code_id: null,
            dimension_id: null,
        },
    ];
}

export function isInClosedPeriod(entryDate: string, closedThrough: string | null | undefined): boolean {
    if (!entryDate || !closedThrough) return false;
    return entryDate <= closedThrough;
}
