import type { ComboboxOption } from '@/components/ui/Combobox';
import { ACCOUNT_TYPE_LABELS } from '@/lib/coa';
import { convertWithRate, getCurrencyMeta, minorUnitsToMoney, moneyToMinorUnits } from '@/lib/money';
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
    currency_code?: string;
    exchange_rate?: string;
    foreign_debit?: string;
    foreign_credit?: string;
    original_debit?: string;
    original_credit?: string;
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
    hasIncompleteLine: boolean;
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

export function normalizeDecimalString(value: string | null | undefined): string {
    if (!value) return '0';
    let normalized = value.trim().replace(/,/g, '');
    if (normalized === '' || normalized === '.' || normalized === '-' || normalized === '-.') {
        return '0';
    }
    if (normalized.endsWith('.')) {
        normalized = normalized.slice(0, -1);
    }
    if (normalized.startsWith('.')) {
        normalized = `0${normalized}`;
    } else if (normalized.startsWith('-.')) {
        normalized = `-0${normalized.slice(1)}`;
    }
    return normalized;
}

export function todayInTimezone(timeZone?: string | null): string {
    try {
        return new Intl.DateTimeFormat('en-CA', {
            timeZone: timeZone || undefined,
            year: 'numeric',
            month: '2-digit',
            day: '2-digit',
        }).format(new Date());
    } catch {
        const now = new Date();
        const y = now.getFullYear();
        const m = String(now.getMonth() + 1).padStart(2, '0');
        const d = String(now.getDate()).padStart(2, '0');
        return `${y}-${m}-${d}`;
    }
}

/**
 * Safe BigInt minor-unit parser for live form typing (e.g. "12.", ".5", "").
 * Never uses floating-point arithmetic and never throws during partial typing.
 */
export function safeMoneyToMinorUnits(value: string | null | undefined, minorUnits = 2): bigint {
    const normalized = normalizeDecimalString(value);
    try {
        return moneyToMinorUnits(normalized, minorUnits);
    } catch {
        return 0n;
    }
}

export function hasPositiveMoney(value: string | null | undefined, currency: string): boolean {
    const minor = getCurrencyMeta(currency).minorUnits;
    return safeMoneyToMinorUnits(value, minor) > 0n;
}

export function computeJournalBalance(lines: JournalDraftLine[], currency: string): JournalBalanceSummary {
    const minor = getCurrencyMeta(currency).minorUnits;
    let debitSum = 0n;
    let creditSum = 0n;
    let hasNegative = false;
    let hasIncompleteLine = false;
    let validLineCount = 0;

    for (const line of lines) {
        const d = safeMoneyToMinorUnits(line.debit, minor);
        const c = safeMoneyToMinorUnits(line.credit, minor);
        if (d < 0n || c < 0n) {
            hasNegative = true;
        }
        const hasAnyAmount = d > 0n || c > 0n;
        if (d > 0n && c > 0n) {
            hasIncompleteLine = true;
        }
        if (hasAnyAmount && !line.account_id) {
            hasIncompleteLine = true;
        }
        if (line.account_id && !hasAnyAmount && (line.debit.trim() !== '' || line.credit.trim() !== '')) {
            hasIncompleteLine = true;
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
        hasIncompleteLine,
        validLineCount,
        isBalanced:
            !hasNegative && !hasIncompleteLine && validLineCount >= 2 && debitSum > 0n && debitSum === creditSum,
    };
}

export function computePaySplitsTotal(lines: PaySplitLine[], currency: string): string {
    const minor = getCurrencyMeta(currency).minorUnits;
    let totalMinor = 0n;
    for (const line of lines) {
        const amt = safeMoneyToMinorUnits(line.amount, minor);
        if (amt > 0n) totalMinor += amt;
    }
    return minorUnitsToMoney(totalMinor, minor);
}

export function arePaySplitsComplete(lines: PaySplitLine[], currency: string): boolean {
    const minor = getCurrencyMeta(currency).minorUnits;
    let validCount = 0;
    for (const line of lines) {
        const amt = safeMoneyToMinorUnits(line.amount, minor);
        const hasInput = Boolean(line.account_id || line.amount.trim() || line.description.trim());
        if (!hasInput) continue;
        if (!line.account_id || amt <= 0n) {
            return false;
        }
        validCount++;
    }
    return validCount >= 1;
}

function toBaseAndForeignAmounts(params: {
    enteredAmount: string;
    entryCurrency: string;
    functionalCurrency: string;
    exchangeRate: string;
}): { baseAmount: string; foreignAmount: string; rate: string } {
    const { enteredAmount, entryCurrency, functionalCurrency, exchangeRate } = params;
    const entryMinor = getCurrencyMeta(entryCurrency).minorUnits;
    const funcMinor = getCurrencyMeta(functionalCurrency).minorUnits;
    const normalizedEntered = minorUnitsToMoney(safeMoneyToMinorUnits(enteredAmount, entryMinor), entryMinor);
    const zeroFunc = minorUnitsToMoney(0n, funcMinor);

    if (entryCurrency === functionalCurrency) {
        return {
            baseAmount: normalizedEntered,
            foreignAmount: zeroFunc,
            rate: '1',
        };
    }

    const safeRate = normalizeDecimalString(exchangeRate) || '1';
    let baseAmount = normalizedEntered;
    try {
        baseAmount = convertWithRate(normalizedEntered, safeRate, funcMinor);
    } catch {
        baseAmount = normalizedEntered;
    }

    return {
        baseAmount,
        foreignAmount: normalizedEntered,
        rate: safeRate,
    };
}

export function buildJournalPayloadLines(params: {
    lines: JournalDraftLine[];
    entryCurrency: string;
    functionalCurrency: string;
    exchangeRate: string;
}): JournalLineItem[] {
    const { lines, entryCurrency, functionalCurrency, exchangeRate } = params;
    const entryMinor = getCurrencyMeta(entryCurrency).minorUnits;
    const funcMinor = getCurrencyMeta(functionalCurrency).minorUnits;
    const zeroBase = minorUnitsToMoney(0n, funcMinor);
    const zeroForeign = minorUnitsToMoney(0n, entryMinor);

    return lines
        .filter((l) => {
            if (!l.account_id) return false;
            const d = safeMoneyToMinorUnits(l.debit, entryMinor);
            const c = safeMoneyToMinorUnits(l.credit, entryMinor);
            return (d > 0n && c === 0n) || (c > 0n && d === 0n);
        })
        .map((l, idx) => {
            const lineCurrency = l.currency_code || entryCurrency;
            const lineRate = l.exchange_rate || exchangeRate || '1';
            const dMinor = safeMoneyToMinorUnits(l.debit, entryMinor);
            const isDebit = dMinor > 0n;
            const entered = isDebit ? l.debit : l.credit;
            const { baseAmount, foreignAmount, rate } = toBaseAndForeignAmounts({
                enteredAmount: entered,
                entryCurrency: lineCurrency,
                functionalCurrency,
                exchangeRate: lineRate,
            });
            const isForeign = lineCurrency !== functionalCurrency;
            const unchangedForeignDebit =
                isForeign &&
                isDebit &&
                l.original_debit &&
                l.foreign_debit &&
                safeMoneyToMinorUnits(entered, entryMinor) === safeMoneyToMinorUnits(l.foreign_debit, entryMinor);
            const unchangedForeignCredit =
                isForeign &&
                !isDebit &&
                l.original_credit &&
                l.foreign_credit &&
                safeMoneyToMinorUnits(entered, entryMinor) === safeMoneyToMinorUnits(l.foreign_credit, entryMinor);
            const finalBase = unchangedForeignDebit
                ? l.original_debit!
                : unchangedForeignCredit
                  ? l.original_credit!
                  : baseAmount;

            return {
                line_number: idx + 1,
                account_id: l.account_id,
                description: l.description.trim() || null,
                debit: isDebit ? finalBase : zeroBase,
                credit: isDebit ? zeroBase : finalBase,
                currency_code: lineCurrency,
                exchange_rate: isForeign ? rate : '1',
                foreign_debit: isForeign && isDebit ? foreignAmount : zeroForeign,
                foreign_credit: isForeign && !isDebit ? foreignAmount : zeroForeign,
                party_id: l.party_id || null,
                tax_code_id: l.tax_code_id || null,
                dimension_id: l.dimension_id || null,
            };
        });
}

export function buildPayJournalLines(params: {
    mode: 'pay_in' | 'pay_out';
    bankAccountId: string;
    partyId: string;
    description: string;
    splits: PaySplitLine[];
    currency: string;
    functionalCurrency: string;
    exchangeRate: string;
}): JournalLineItem[] {
    const { mode, bankAccountId, partyId, description, splits, currency, functionalCurrency, exchangeRate } = params;
    const entryMinor = getCurrencyMeta(currency).minorUnits;
    const funcMinor = getCurrencyMeta(functionalCurrency).minorUnits;
    const isForeign = currency !== functionalCurrency;
    const zeroBase = minorUnitsToMoney(0n, funcMinor);
    const zeroForeign = minorUnitsToMoney(0n, entryMinor);

    const validSplits = splits.filter((s) => s.account_id && safeMoneyToMinorUnits(s.amount, entryMinor) > 0n);

    let totalBaseMinor = 0n;
    let totalForeignMinor = 0n;

    const splitLines: JournalLineItem[] = validSplits.map((split, idx) => {
        const { baseAmount, foreignAmount, rate } = toBaseAndForeignAmounts({
            enteredAmount: split.amount,
            entryCurrency: currency,
            functionalCurrency,
            exchangeRate,
        });
        totalBaseMinor += safeMoneyToMinorUnits(baseAmount, funcMinor);
        totalForeignMinor += safeMoneyToMinorUnits(foreignAmount, entryMinor);

        return {
            line_number: idx + 2,
            account_id: split.account_id,
            description: split.description.trim() || description || null,
            debit: mode === 'pay_out' ? baseAmount : zeroBase,
            credit: mode === 'pay_in' ? baseAmount : zeroBase,
            currency_code: currency,
            exchange_rate: isForeign ? rate : '1',
            foreign_debit: isForeign && mode === 'pay_out' ? foreignAmount : zeroForeign,
            foreign_credit: isForeign && mode === 'pay_in' ? foreignAmount : zeroForeign,
            party_id: partyId || null,
            tax_code_id: split.tax_code_id || null,
            dimension_id: split.dimension_id || null,
        };
    });

    const totalBase = minorUnitsToMoney(totalBaseMinor, funcMinor);
    const totalForeign = minorUnitsToMoney(totalForeignMinor, entryMinor);

    const bankLine: JournalLineItem = {
        line_number: 1,
        account_id: bankAccountId,
        description: description || null,
        debit: mode === 'pay_in' ? totalBase : zeroBase,
        credit: mode === 'pay_out' ? totalBase : zeroBase,
        currency_code: currency,
        exchange_rate: isForeign ? exchangeRate.trim() || '1' : '1',
        foreign_debit: isForeign && mode === 'pay_in' ? totalForeign : zeroForeign,
        foreign_credit: isForeign && mode === 'pay_out' ? totalForeign : zeroForeign,
        party_id: partyId || null,
        tax_code_id: null,
        dimension_id: null,
    };

    return [bankLine, ...splitLines];
}

export function buildTransferJournalLines(params: {
    fromAccountId: string;
    toAccountId: string;
    amount: string;
    description: string;
    currency: string;
    functionalCurrency: string;
    exchangeRate: string;
}): JournalLineItem[] {
    const { fromAccountId, toAccountId, amount, description, currency, functionalCurrency, exchangeRate } = params;
    const entryMinor = getCurrencyMeta(currency).minorUnits;
    const funcMinor = getCurrencyMeta(functionalCurrency).minorUnits;
    const isForeign = currency !== functionalCurrency;
    const zeroBase = minorUnitsToMoney(0n, funcMinor);
    const zeroForeign = minorUnitsToMoney(0n, entryMinor);

    const { baseAmount, foreignAmount, rate } = toBaseAndForeignAmounts({
        enteredAmount: amount,
        entryCurrency: currency,
        functionalCurrency,
        exchangeRate,
    });

    return [
        {
            line_number: 1,
            account_id: toAccountId,
            description: description || null,
            debit: baseAmount,
            credit: zeroBase,
            currency_code: currency,
            exchange_rate: isForeign ? rate : '1',
            foreign_debit: isForeign ? foreignAmount : zeroForeign,
            foreign_credit: zeroForeign,
            party_id: null,
            tax_code_id: null,
            dimension_id: null,
        },
        {
            line_number: 2,
            account_id: fromAccountId,
            description: description || null,
            debit: zeroBase,
            credit: baseAmount,
            currency_code: currency,
            exchange_rate: isForeign ? rate : '1',
            foreign_debit: zeroForeign,
            foreign_credit: isForeign ? foreignAmount : zeroForeign,
            party_id: null,
            tax_code_id: null,
            dimension_id: null,
        },
    ];
}

export function arePayloadLinesFunctionalBalanced(lines: JournalLineItem[], functionalCurrency: string): boolean {
    if (lines.length < 2) return false;
    const funcMinor = getCurrencyMeta(functionalCurrency).minorUnits;
    let debitSum = 0n;
    let creditSum = 0n;
    for (const line of lines) {
        const d = safeMoneyToMinorUnits(line.debit, funcMinor);
        const c = safeMoneyToMinorUnits(line.credit, funcMinor);
        if ((d > 0n && c > 0n) || (d <= 0n && c <= 0n)) {
            return false;
        }
        debitSum += d;
        creditSum += c;
    }
    return debitSum > 0n && debitSum === creditSum;
}

export function isInClosedPeriod(entryDate: string, closedThrough: string | null | undefined): boolean {
    if (!entryDate || !closedThrough) return false;
    return entryDate <= closedThrough;
}
