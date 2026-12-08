import { CheckCircle2, Copy, Plus, Scale, Trash2, AlertTriangle } from 'lucide-react';
import React, { useMemo } from 'react';
import { Combobox } from '@/components/ui/Combobox';
import { formatMoney } from '@/lib/money';
import type { AccountItem, DimensionOption, PartyOption, TaxCodeOption } from '@/types/books';
import { inputClass, labelClass } from './constants';
import {
    buildAccountComboboxOptions,
    buildDimensionOptions,
    buildPartyOptions,
    buildTaxCodeOptions,
    computeJournalBalance,
    hasPositiveMoney,
    sanitizeDecimalInput,
    type JournalDraftLine,
} from './helpers';

interface JournalFormProps {
    lines: JournalDraftLine[];
    accounts: AccountItem[];
    parties?: PartyOption[];
    taxCodes?: TaxCodeOption[];
    dimensions?: DimensionOption[];
    currency: string;
    readOnly?: boolean;
    onUpdateLine: (key: string, field: keyof JournalDraftLine, value: string) => void;
    onAddLine: () => void;
    onCopyLine: (key: string) => void;
    onRemoveLine: (key: string) => void;
    onAutoBalance?: () => void;
}

const EMPTY_PARTIES: PartyOption[] = [];
const EMPTY_TAX_CODES: TaxCodeOption[] = [];
const EMPTY_DIMENSIONS: DimensionOption[] = [];

export const JournalForm: React.FC<JournalFormProps> = ({
    lines,
    accounts,
    parties = EMPTY_PARTIES,
    taxCodes = EMPTY_TAX_CODES,
    dimensions = EMPTY_DIMENSIONS,
    currency,
    readOnly = false,
    onUpdateLine,
    onAddLine,
    onCopyLine,
    onRemoveLine,
    onAutoBalance,
}) => {
    const accountOptions = useMemo(() => buildAccountComboboxOptions(accounts), [accounts]);
    const partyOptions = useMemo(() => buildPartyOptions(parties), [parties]);
    const taxCodeOptions = useMemo(() => buildTaxCodeOptions(taxCodes), [taxCodes]);
    const dimensionOptions = useMemo(() => buildDimensionOptions(dimensions), [dimensions]);

    const accountsById = useMemo(() => new Map(accounts.map((a) => [a.id, a])), [accounts]);
    const partiesById = useMemo(() => new Map(parties.map((p) => [p.id, p])), [parties]);
    const taxCodesById = useMemo(() => new Map(taxCodes.map((t) => [t.id, t])), [taxCodes]);
    const dimensionsById = useMemo(() => new Map(dimensions.map((d) => [d.id, d])), [dimensions]);

    const balance = useMemo(() => computeJournalBalance(lines, currency), [lines, currency]);

    if (readOnly) {
        return (
            <div>
                <div className="mb-2 flex items-center justify-between">
                    <span className={labelClass}>Journal Lines</span>
                    <span className="tabular-figures text-xs text-slate-500 dark:text-slate-400">
                        {lines.length} {lines.length === 1 ? 'line' : 'lines'}
                    </span>
                </div>
                <div className="scroll-x-shadow overflow-x-auto rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
                    <table className="w-full min-w-[600px] border-collapse text-sm">
                        <thead>
                            <tr className="border-b border-slate-200 bg-slate-50 text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-400">
                                <th className="w-10 px-3 py-2.5 text-center">#</th>
                                <th className="px-3 py-2.5 text-left">Account / Description</th>
                                {(parties.length > 0 || taxCodes.length > 0 || dimensions.length > 0) && (
                                    <th className="px-3 py-2.5 text-left">Tags</th>
                                )}
                                <th className="w-36 px-3 py-2.5 text-right">Debit</th>
                                <th className="w-36 px-3 py-2.5 text-right">Credit</th>
                            </tr>
                        </thead>
                        <tbody>
                            {lines.map((line, idx) => {
                                const acc = accountsById.get(line.account_id);
                                const party = line.party_id ? partiesById.get(line.party_id) : null;
                                const tax = line.tax_code_id ? taxCodesById.get(line.tax_code_id) : null;
                                const dim = line.dimension_id ? dimensionsById.get(line.dimension_id) : null;
                                const hasDebit = hasPositiveMoney(line.debit, currency);
                                const hasCredit = hasPositiveMoney(line.credit, currency);

                                return (
                                    <tr
                                        key={line.key}
                                        className="border-b border-slate-100 last:border-b-0 dark:border-slate-700/70"
                                    >
                                        <td className="tabular-figures px-3 py-2.5 text-center text-xs font-medium text-slate-400">
                                            {idx + 1}
                                        </td>
                                        <td className="px-3 py-2.5">
                                            <div className="font-medium text-slate-800 dark:text-slate-100">
                                                {acc ? (
                                                    <>
                                                        {acc.account_number && (
                                                            <span className="tabular-figures mr-1.5 font-mono text-xs text-slate-400">
                                                                {acc.account_number}
                                                            </span>
                                                        )}
                                                        {acc.name}
                                                    </>
                                                ) : (
                                                    '—'
                                                )}
                                            </div>
                                            {line.description && (
                                                <div className="mt-0.5 text-xs text-slate-500 dark:text-slate-400">
                                                    {line.description}
                                                </div>
                                            )}
                                        </td>
                                        {(parties.length > 0 || taxCodes.length > 0 || dimensions.length > 0) && (
                                            <td className="px-3 py-2.5">
                                                <div className="flex flex-wrap gap-1">
                                                    {party && (
                                                        <span className="rounded bg-slate-100 px-1.5 py-0.5 text-[11px] text-slate-600 dark:bg-slate-700 dark:text-slate-300">
                                                            {party.name}
                                                        </span>
                                                    )}
                                                    {tax && (
                                                        <span className="rounded bg-teal-50 px-1.5 py-0.5 font-mono text-[11px] font-medium text-teal-700 dark:bg-teal-950/50 dark:text-teal-300">
                                                            {tax.code}
                                                        </span>
                                                    )}
                                                    {dim && (
                                                        <span className="rounded bg-indigo-50 px-1.5 py-0.5 text-[11px] text-indigo-700 dark:bg-indigo-950/50 dark:text-indigo-300">
                                                            {dim.name}
                                                        </span>
                                                    )}
                                                </div>
                                            </td>
                                        )}
                                        <td className="tabular-figures px-3 py-2.5 text-right font-mono text-sm font-medium text-slate-800 dark:text-slate-100">
                                            {hasDebit ? formatMoney(line.debit, currency) : '—'}
                                        </td>
                                        <td className="tabular-figures px-3 py-2.5 text-right font-mono text-sm font-medium text-slate-800 dark:text-slate-100">
                                            {hasCredit ? formatMoney(line.credit, currency) : '—'}
                                        </td>
                                    </tr>
                                );
                            })}
                        </tbody>
                        <tfoot>
                            <tr className="border-t border-slate-200 bg-slate-50/80 font-semibold dark:border-slate-700 dark:bg-slate-800">
                                <td
                                    colSpan={parties.length > 0 || taxCodes.length > 0 || dimensions.length > 0 ? 3 : 2}
                                    className="px-3 py-2.5 text-right text-xs tracking-wider text-slate-500 uppercase dark:text-slate-400"
                                >
                                    Totals
                                </td>
                                <td className="tabular-figures px-3 py-2.5 text-right font-mono text-sm text-slate-900 dark:text-white">
                                    {formatMoney(balance.totalDebit, currency)}
                                </td>
                                <td className="tabular-figures px-3 py-2.5 text-right font-mono text-sm text-slate-900 dark:text-white">
                                    {formatMoney(balance.totalCredit, currency)}
                                </td>
                            </tr>
                        </tfoot>
                    </table>
                </div>
            </div>
        );
    }

    return (
        <div>
            <div className="mb-2 flex items-center justify-between">
                <span className={labelClass}>Journal Lines ({currency})</span>
                <span className="text-[11px] text-slate-400 dark:text-slate-500">
                    Each line must have either a Debit or a Credit (&gt; 0)
                </span>
            </div>

            <div className="space-y-2.5">
                {lines.map((line, idx) => (
                    <div
                        key={line.key}
                        className="rounded-xl border border-slate-200 bg-slate-50/70 p-3 transition-colors focus-within:border-[var(--color-app-header-teal)] dark:border-slate-700 dark:bg-slate-800/60"
                    >
                        <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-12 lg:items-center">
                            <div className="flex items-center justify-between lg:col-span-4 lg:gap-2">
                                <span className="tabular-figures hidden w-5 shrink-0 text-center text-xs font-semibold text-slate-400 lg:inline-block">
                                    {idx + 1}
                                </span>
                                <div className="min-w-0 flex-1">
                                    <Combobox
                                        options={accountOptions}
                                        value={line.account_id}
                                        onChange={(val) => onUpdateLine(line.key, 'account_id', val)}
                                        placeholder="Select account…"
                                        searchPlaceholder="Search account name or code…"
                                        ariaLabel={`Line ${idx + 1} account`}
                                    />
                                </div>
                            </div>

                            <div className="lg:col-span-3">
                                <input
                                    type="text"
                                    value={line.description}
                                    onChange={(e) => onUpdateLine(line.key, 'description', e.target.value)}
                                    placeholder="Line memo (optional)"
                                    className={inputClass}
                                />
                            </div>

                            <div className="grid grid-cols-2 gap-2 lg:col-span-4">
                                <div>
                                    <label className="mb-1 block text-[10px] font-semibold tracking-wider text-slate-400 uppercase lg:hidden">
                                        Debit
                                    </label>
                                    <input
                                        type="text"
                                        inputMode="decimal"
                                        value={line.debit}
                                        onChange={(e) => {
                                            const val = sanitizeDecimalInput(e.target.value);
                                            onUpdateLine(line.key, 'debit', val);
                                            if (val && line.credit) {
                                                onUpdateLine(line.key, 'credit', '');
                                            }
                                        }}
                                        placeholder="Debit 0.00"
                                        aria-label={`Line ${idx + 1} debit`}
                                        className={`${inputClass} tabular-figures text-right font-mono`}
                                    />
                                </div>
                                <div>
                                    <label className="mb-1 block text-[10px] font-semibold tracking-wider text-slate-400 uppercase lg:hidden">
                                        Credit
                                    </label>
                                    <input
                                        type="text"
                                        inputMode="decimal"
                                        value={line.credit}
                                        onChange={(e) => {
                                            const val = sanitizeDecimalInput(e.target.value);
                                            onUpdateLine(line.key, 'credit', val);
                                            if (val && line.debit) {
                                                onUpdateLine(line.key, 'debit', '');
                                            }
                                        }}
                                        placeholder="Credit 0.00"
                                        aria-label={`Line ${idx + 1} credit`}
                                        className={`${inputClass} tabular-figures text-right font-mono`}
                                    />
                                </div>
                            </div>

                            <div className="flex items-center justify-end gap-1 lg:col-span-1">
                                <button
                                    type="button"
                                    onClick={() => onCopyLine(line.key)}
                                    title="Duplicate line"
                                    aria-label={`Duplicate line ${idx + 1}`}
                                    className="flex h-8 w-8 cursor-pointer items-center justify-center rounded-md text-slate-400 transition-colors hover:bg-slate-200/70 hover:text-slate-700 dark:hover:bg-slate-700 dark:hover:text-slate-200"
                                >
                                    <Copy className="h-3.5 w-3.5" />
                                </button>
                                <button
                                    type="button"
                                    onClick={() => onRemoveLine(line.key)}
                                    disabled={lines.length <= 2}
                                    title="Remove line"
                                    aria-label={`Remove line ${idx + 1}`}
                                    className="flex h-8 w-8 cursor-pointer items-center justify-center rounded-md text-slate-400 transition-colors hover:bg-red-50 hover:text-red-600 disabled:cursor-not-allowed disabled:opacity-30 dark:hover:bg-red-950/40 dark:hover:text-red-400"
                                >
                                    <Trash2 className="h-3.5 w-3.5" />
                                </button>
                            </div>
                        </div>

                        {(partyOptions.length > 0 || taxCodeOptions.length > 0 || dimensionOptions.length > 0) && (
                            <div className="mt-2 grid grid-cols-1 gap-2 border-t border-slate-200/70 pt-2 sm:grid-cols-3 lg:pl-7 dark:border-slate-700/70">
                                {partyOptions.length > 0 && (
                                    <Combobox
                                        options={partyOptions}
                                        value={line.party_id}
                                        onChange={(val) => onUpdateLine(line.key, 'party_id', val)}
                                        placeholder="Party (optional)"
                                        ariaLabel={`Line ${idx + 1} party`}
                                    />
                                )}
                                {taxCodeOptions.length > 0 && (
                                    <Combobox
                                        options={taxCodeOptions}
                                        value={line.tax_code_id}
                                        onChange={(val) => onUpdateLine(line.key, 'tax_code_id', val)}
                                        placeholder="Tax / ATC code (optional)"
                                        ariaLabel={`Line ${idx + 1} tax code`}
                                    />
                                )}
                                {dimensionOptions.length > 0 && (
                                    <Combobox
                                        options={dimensionOptions}
                                        value={line.dimension_id}
                                        onChange={(val) => onUpdateLine(line.key, 'dimension_id', val)}
                                        placeholder="Dimension (optional)"
                                        ariaLabel={`Line ${idx + 1} dimension`}
                                    />
                                )}
                            </div>
                        )}
                    </div>
                ))}
            </div>

            <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
                <button
                    type="button"
                    onClick={onAddLine}
                    className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-dashed border-slate-300 bg-white px-3 py-1.5 text-xs font-semibold text-slate-700 transition-colors hover:border-[var(--color-app-header-teal)] hover:text-[var(--color-app-header-teal)] dark:border-slate-600 dark:bg-slate-800 dark:text-slate-300"
                >
                    <Plus className="h-3.5 w-3.5" />
                    Add Line
                </button>

                {onAutoBalance && !balance.isBalanced && balance.differenceMinor !== 0n && (
                    <button
                        type="button"
                        onClick={onAutoBalance}
                        className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-teal-200 bg-teal-50 px-3 py-1.5 text-xs font-semibold text-teal-700 transition-colors hover:bg-teal-100 dark:border-teal-800 dark:bg-teal-950/50 dark:text-teal-300"
                    >
                        <Scale className="h-3.5 w-3.5" />
                        Auto-Balance ({formatMoney(balance.difference, currency)})
                    </button>
                )}
            </div>

            {/* Live Debit = Credit Balance Bar */}
            <div
                className={`mt-4 flex flex-wrap items-center justify-between gap-3 rounded-xl border px-4 py-3 ${
                    balance.isBalanced
                        ? 'border-emerald-200 bg-emerald-50/70 dark:border-emerald-900/60 dark:bg-emerald-950/25'
                        : 'border-amber-200 bg-amber-50/70 dark:border-amber-900/60 dark:bg-amber-950/25'
                }`}
            >
                <div className="flex items-center gap-2 text-xs font-semibold">
                    {balance.isBalanced ? (
                        <>
                            <CheckCircle2 className="h-4 w-4 text-emerald-600 dark:text-emerald-400" />
                            <span className="text-emerald-800 dark:text-emerald-300">Balanced · Ready to post</span>
                        </>
                    ) : (
                        <>
                            <AlertTriangle className="h-4 w-4 text-amber-600 dark:text-amber-400" />
                            <span className="text-amber-800 dark:text-amber-300">
                                {balance.hasIncompleteLine
                                    ? 'Select an account and non-zero debit or credit for every entered line'
                                    : balance.differenceMinor !== 0n
                                      ? `Out of balance by ${formatMoney(balance.difference, currency)} (${balance.differenceMinor > 0n ? 'needs credit' : 'needs debit'})`
                                      : 'Add at least 2 lines with accounts and amounts'}
                            </span>
                        </>
                    )}
                </div>

                <div className="tabular-figures flex items-center gap-6 font-mono text-sm">
                    <div>
                        <span className="mr-1.5 font-sans text-[11px] font-medium text-slate-500 uppercase dark:text-slate-400">
                            Debit
                        </span>
                        <span className="font-semibold text-slate-900 dark:text-white">
                            {formatMoney(balance.totalDebit, currency)}
                        </span>
                    </div>
                    <div>
                        <span className="mr-1.5 font-sans text-[11px] font-medium text-slate-500 uppercase dark:text-slate-400">
                            Credit
                        </span>
                        <span className="font-semibold text-slate-900 dark:text-white">
                            {formatMoney(balance.totalCredit, currency)}
                        </span>
                    </div>
                </div>
            </div>
        </div>
    );
};

export default JournalForm;
