import { safeMoneyToMinorUnits } from '@/components/transactions/helpers';
import { getCurrencyMeta, minorUnitsToMoney } from '@/lib/money';
import type {
    ReconciliationLedgerLine,
    ReconciliationMatchItem,
    ReconciliationStatus,
    StatementLineItem,
} from '@/types/books';

export const RECON_STATUS_LABELS: Record<ReconciliationStatus, string> = {
    in_progress: 'In Progress',
    completed: 'Finalized',
    cancelled: 'Cancelled',
};

export const RECON_STATUS_STYLES: Record<ReconciliationStatus, string> = {
    in_progress: 'bg-amber-100 text-amber-800 dark:bg-amber-900/40 dark:text-amber-300',
    completed: 'bg-emerald-100 text-emerald-800 dark:bg-emerald-900/40 dark:text-emerald-300',
    cancelled: 'bg-slate-200 text-slate-600 dark:bg-slate-700 dark:text-slate-300',
};

export const EDITABLE_DECIMAL_RE = /^-?\d+(?:\.\d{1,8})?$/;

/**
 * Formats a stored decimal string for balance inputs using pure string math:
 * shows 2 decimal places by default (e.g. "686900.00000000" -> "686900.00")
 * while keeping significant digits beyond 2 decimals up to 8 (e.g. "12.34500000" -> "12.345").
 */
export function formatEditableDecimal(raw: string): string {
    const trimmed = raw.trim();
    if (!trimmed || !EDITABLE_DECIMAL_RE.test(trimmed)) return trimmed;
    const [intPart, fracPart = ''] = trimmed.split('.');
    const stripped = fracPart.replace(/0+$/, '');
    const displayFrac = stripped.length >= 2 ? stripped : stripped.padEnd(2, '0');
    return `${intPart}.${displayFrac}`;
}

export interface ReconComputedSummary {
    bankDeposits: string;
    bankWithdrawals: string;
    ledgerDeposits: string;
    ledgerWithdrawals: string;
    clearedEndingBalance: string;
    statementEndingBalance: string;
    difference: string;
    differenceMinor: bigint;
    isBalanced: boolean;
    matchedStatementCount: number;
    matchedLedgerCount: number;
}

export function computeReconciliationSummary(params: {
    openingBalance: string;
    statementEndingBalance: string;
    statementLines: StatementLineItem[];
    ledgerLines: ReconciliationLedgerLine[];
    matches: ReconciliationMatchItem[];
    currency: string;
}): ReconComputedSummary {
    const { openingBalance, statementEndingBalance, statementLines, ledgerLines, matches, currency } = params;
    const minor = getCurrencyMeta(currency).minorUnits;

    let bankDepMinor = 0n;
    let bankWithMinor = 0n;
    for (const sl of statementLines) {
        if (sl.status === 'ignored') continue;
        const amt = safeMoneyToMinorUnits(sl.amount, minor);
        if (amt > 0n) bankDepMinor += amt;
        else if (amt < 0n) bankWithMinor += -amt;
    }

    const matchedStatementIds = new Set(matches.map((m) => m.statement_line_id));
    const matchedLedgerIds = new Set(matches.map((m) => m.journal_line_id));

    let ledgerDepMinor = 0n;
    let ledgerWithMinor = 0n;
    let clearedNetMinor = 0n;
    for (const ll of ledgerLines) {
        if (!matchedLedgerIds.has(ll.journal_line_id)) continue;
        const amt = safeMoneyToMinorUnits(ll.signed_amount, minor);
        clearedNetMinor += amt;
        if (amt > 0n) ledgerDepMinor += amt;
        else if (amt < 0n) ledgerWithMinor += -amt;
    }

    const openingMinor = safeMoneyToMinorUnits(openingBalance, minor);
    const statementEndMinor = safeMoneyToMinorUnits(statementEndingBalance, minor);
    const clearedEndMinor = openingMinor + clearedNetMinor;
    const diffMinor = statementEndMinor - clearedEndMinor;

    return {
        bankDeposits: minorUnitsToMoney(bankDepMinor, minor),
        bankWithdrawals: minorUnitsToMoney(bankWithMinor, minor),
        ledgerDeposits: minorUnitsToMoney(ledgerDepMinor, minor),
        ledgerWithdrawals: minorUnitsToMoney(ledgerWithMinor, minor),
        clearedEndingBalance: minorUnitsToMoney(clearedEndMinor, minor),
        statementEndingBalance: minorUnitsToMoney(statementEndMinor, minor),
        difference: minorUnitsToMoney(diffMinor, minor),
        differenceMinor: diffMinor,
        isBalanced: diffMinor === 0n,
        matchedStatementCount: matchedStatementIds.size,
        matchedLedgerCount: matchedLedgerIds.size,
    };
}

export function canPairLines(
    statementLine: StatementLineItem,
    ledgerLine: ReconciliationLedgerLine,
    currency: string,
): { ok: boolean; reason?: string; matchedAmount?: string } {
    if (statementLine.status === 'ignored') {
        return { ok: false, reason: 'Cannot match an ignored statement line.' };
    }
    const minor = getCurrencyMeta(currency).minorUnits;
    const slMinor = safeMoneyToMinorUnits(statementLine.amount, minor);
    const llMinor = safeMoneyToMinorUnits(ledgerLine.signed_amount, minor);

    if (slMinor === 0n || llMinor === 0n) {
        return { ok: false, reason: 'Cannot match zero-amount lines.' };
    }
    if ((slMinor > 0n && llMinor < 0n) || (slMinor < 0n && llMinor > 0n)) {
        return { ok: false, reason: 'Cannot match opposite signs (deposit vs withdrawal).' };
    }
    const absSl = slMinor < 0n ? -slMinor : slMinor;
    const absLl = llMinor < 0n ? -llMinor : llMinor;
    const matched = absSl <= absLl ? absSl : absLl;
    return {
        ok: true,
        matchedAmount: minorUnitsToMoney(matched, minor),
    };
}

export interface ParsedStatementCsvRow {
    transaction_date: string;
    description: string;
    reference: string | null;
    amount: string;
}

/**
 * Quote-aware RFC-4180 CSV parser for bank statement uploads.
 * Expected headers (case-insensitive): date / transaction_date, description / memo, reference (optional), amount.
 */
export function parseStatementCsv(csvText: string): ParsedStatementCsvRow[] {
    const records: string[][] = [];
    let currentRecord: string[] = [];
    let currentField = '';
    let inQuotes = false;

    for (let i = 0; i < csvText.length; i++) {
        const ch = csvText[i];
        if (inQuotes) {
            if (ch === '"') {
                if (csvText[i + 1] === '"') {
                    currentField += '"';
                    i++;
                } else {
                    inQuotes = false;
                }
            } else {
                currentField += ch;
            }
        } else if (ch === '"') {
            inQuotes = true;
        } else if (ch === ',') {
            currentRecord.push(currentField.trim());
            currentField = '';
        } else if (ch === '\r') {
            if (csvText[i + 1] === '\n') i++;
            currentRecord.push(currentField.trim());
            if (currentRecord.some((c) => c !== '')) records.push(currentRecord);
            currentRecord = [];
            currentField = '';
        } else if (ch === '\n') {
            currentRecord.push(currentField.trim());
            if (currentRecord.some((c) => c !== '')) records.push(currentRecord);
            currentRecord = [];
            currentField = '';
        } else {
            currentField += ch;
        }
    }
    if (currentField !== '' || currentRecord.length > 0) {
        currentRecord.push(currentField.trim());
        if (currentRecord.some((c) => c !== '')) records.push(currentRecord);
    }

    if (records.length < 2) return [];
    const headers = records[0].map((h) => h.toLowerCase().replace(/[^a-z0-9_]/g, ''));
    const dateIdx = headers.findIndex((h) => h === 'date' || h === 'transaction_date' || h === 'txndate');
    const descIdx = headers.findIndex((h) => h === 'description' || h === 'memo' || h === 'details');
    const refIdx = headers.findIndex((h) => h === 'reference' || h === 'ref' || h === 'checkno');
    const amtIdx = headers.findIndex((h) => h === 'amount' || h === 'netamount');

    if (dateIdx === -1 || descIdx === -1 || amtIdx === -1) return [];

    const rows: ParsedStatementCsvRow[] = [];
    for (let i = 1; i < records.length; i++) {
        const cols = records[i];
        const date = cols[dateIdx] ?? '';
        const desc = cols[descIdx] ?? '';
        const amt = (cols[amtIdx] ?? '').replace(/,/g, '');
        if (!date || !desc || !amt) continue;
        rows.push({
            transaction_date: date,
            description: desc,
            reference: refIdx !== -1 && cols[refIdx] ? cols[refIdx] : null,
            amount: amt,
        });
    }
    return rows;
}
