import { Plus, Trash2 } from 'lucide-react';
import React, { useMemo } from 'react';
import { Combobox } from '@/components/ui/Combobox';
import { formatMoney } from '@/lib/money';
import type { AccountItem, DimensionOption, PartyOption, TaxCodeOption } from '@/types/books';
import { inputClass, labelClass } from './constants';
import {
    buildAccountComboboxOptions,
    buildBankCashOptions,
    buildDimensionOptions,
    buildPartyOptions,
    buildTaxCodeOptions,
    computePaySplitsTotal,
    sanitizeDecimalInput,
    type PaySplitLine,
} from './helpers';

interface PayFormProps {
    mode: 'pay_in' | 'pay_out';
    accounts: AccountItem[];
    parties?: PartyOption[];
    taxCodes?: TaxCodeOption[];
    dimensions?: DimensionOption[];
    currency: string;
    bankAccountId: string;
    partyId: string;
    splits: PaySplitLine[];
    readOnly?: boolean;
    onBankAccountChange: (value: string) => void;
    onPartyChange: (value: string) => void;
    onUpdateSplit: (key: string, field: keyof PaySplitLine, value: string) => void;
    onAddSplit: () => void;
    onRemoveSplit: (key: string) => void;
}

const EMPTY_PARTIES: PartyOption[] = [];
const EMPTY_TAX_CODES: TaxCodeOption[] = [];
const EMPTY_DIMENSIONS: DimensionOption[] = [];

export const PayForm: React.FC<PayFormProps> = ({
    mode,
    accounts,
    parties = EMPTY_PARTIES,
    taxCodes = EMPTY_TAX_CODES,
    dimensions = EMPTY_DIMENSIONS,
    currency,
    bankAccountId,
    partyId,
    splits,
    readOnly = false,
    onBankAccountChange,
    onPartyChange,
    onUpdateSplit,
    onAddSplit,
    onRemoveSplit,
}) => {
    const bankOptions = useMemo(() => buildBankCashOptions(accounts), [accounts]);
    const categoryOptions = useMemo(() => buildAccountComboboxOptions(accounts), [accounts]);
    const partyOptions = useMemo(() => buildPartyOptions(parties), [parties]);
    const taxCodeOptions = useMemo(() => buildTaxCodeOptions(taxCodes), [taxCodes]);
    const dimensionOptions = useMemo(() => buildDimensionOptions(dimensions), [dimensions]);

    const total = useMemo(() => computePaySplitsTotal(splits, currency), [splits, currency]);

    return (
        <div className="space-y-5">
            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
                <div>
                    <label className={labelClass}>
                        {mode === 'pay_in' ? 'Deposit To (Bank / Cash Account)' : 'Pay From (Bank / Cash Account)'}
                    </label>
                    <Combobox
                        options={bankOptions}
                        value={bankAccountId}
                        onChange={onBankAccountChange}
                        placeholder="Select bank or cash account…"
                        ariaLabel={
                            mode === 'pay_in' ? 'Deposit to bank or cash account' : 'Pay from bank or cash account'
                        }
                        disabled={readOnly}
                    />
                </div>
                <div>
                    <label className={labelClass}>
                        {mode === 'pay_in' ? 'Received From (Customer / Party)' : 'Paid To (Vendor / Party)'}
                    </label>
                    <Combobox
                        options={partyOptions}
                        value={partyId}
                        onChange={onPartyChange}
                        placeholder={partyOptions.length > 0 ? 'Select party (optional)…' : 'No parties yet'}
                        ariaLabel={mode === 'pay_in' ? 'Received from party' : 'Paid to party'}
                        disabled={readOnly}
                    />
                </div>
            </div>

            <div>
                <div className="mb-2 flex items-center justify-between">
                    <span className={labelClass}>
                        {mode === 'pay_in' ? 'Income / Credit Allocation' : 'Expense / Debit Allocation'}
                    </span>
                    <span className="tabular-figures font-mono text-sm font-semibold text-slate-900 dark:text-white">
                        Total: {formatMoney(total, currency)}
                    </span>
                </div>

                <div className="space-y-2.5">
                    {splits.map((split, idx) => (
                        <div
                            key={split.key}
                            className="rounded-xl border border-slate-200 bg-slate-50/70 p-3 dark:border-slate-700 dark:bg-slate-800/60"
                        >
                            <div className="grid grid-cols-1 gap-2.5 md:grid-cols-12 md:items-center">
                                <div className="md:col-span-4">
                                    <Combobox
                                        options={categoryOptions}
                                        value={split.account_id}
                                        onChange={(val) => onUpdateSplit(split.key, 'account_id', val)}
                                        placeholder="Select category…"
                                        ariaLabel={`Split ${idx + 1} allocation category`}
                                        disabled={readOnly}
                                    />
                                </div>
                                <div className="md:col-span-4">
                                    <input
                                        type="text"
                                        value={split.description}
                                        onChange={(e) => onUpdateSplit(split.key, 'description', e.target.value)}
                                        placeholder="Line description (optional)"
                                        disabled={readOnly}
                                        className={inputClass}
                                    />
                                </div>
                                <div className="md:col-span-3">
                                    <input
                                        type="text"
                                        inputMode="decimal"
                                        value={split.amount}
                                        onChange={(e) =>
                                            onUpdateSplit(split.key, 'amount', sanitizeDecimalInput(e.target.value))
                                        }
                                        placeholder="0.00"
                                        aria-label={`Split ${idx + 1} amount`}
                                        disabled={readOnly}
                                        className={`${inputClass} tabular-figures text-right font-mono`}
                                    />
                                </div>
                                {!readOnly && (
                                    <div className="flex justify-end md:col-span-1">
                                        <button
                                            type="button"
                                            onClick={() => onRemoveSplit(split.key)}
                                            disabled={splits.length <= 1}
                                            aria-label={`Remove split ${idx + 1}`}
                                            className="flex h-8 w-8 cursor-pointer items-center justify-center rounded-md text-slate-400 transition-colors hover:bg-red-50 hover:text-red-600 disabled:cursor-not-allowed disabled:opacity-30 dark:hover:bg-red-950/40 dark:hover:text-red-400"
                                        >
                                            <Trash2 className="h-3.5 w-3.5" />
                                        </button>
                                    </div>
                                )}
                            </div>

                            {(taxCodeOptions.length > 0 || dimensionOptions.length > 0) && (
                                <div className="mt-2 grid grid-cols-1 gap-2 border-t border-slate-200/70 pt-2 sm:grid-cols-2 dark:border-slate-700/70">
                                    {taxCodeOptions.length > 0 && (
                                        <Combobox
                                            options={taxCodeOptions}
                                            value={split.tax_code_id}
                                            onChange={(val) => onUpdateSplit(split.key, 'tax_code_id', val)}
                                            placeholder="Tax / ATC code (optional)"
                                            ariaLabel={`Split ${idx + 1} tax code`}
                                            disabled={readOnly}
                                        />
                                    )}
                                    {dimensionOptions.length > 0 && (
                                        <Combobox
                                            options={dimensionOptions}
                                            value={split.dimension_id}
                                            onChange={(val) => onUpdateSplit(split.key, 'dimension_id', val)}
                                            placeholder="Dimension (optional)"
                                            ariaLabel={`Split ${idx + 1} dimension`}
                                            disabled={readOnly}
                                        />
                                    )}
                                </div>
                            )}
                        </div>
                    ))}
                </div>

                {!readOnly && (
                    <button
                        type="button"
                        onClick={onAddSplit}
                        className="mt-3 inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-dashed border-slate-300 bg-white px-3 py-1.5 text-xs font-semibold text-slate-700 transition-colors hover:border-[var(--color-app-header-teal)] hover:text-[var(--color-app-header-teal)] dark:border-slate-600 dark:bg-slate-800 dark:text-slate-300"
                    >
                        <Plus className="h-3.5 w-3.5" />
                        Add Split Line
                    </button>
                )}
            </div>
        </div>
    );
};

export default PayForm;
