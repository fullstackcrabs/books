import { ArrowDown, ArrowRight } from 'lucide-react';
import React, { useMemo } from 'react';
import { Combobox } from '@/components/ui/Combobox';
import { formatMoney } from '@/lib/money';
import type { AccountItem } from '@/types/books';
import { inputClass, labelClass } from './constants';
import { buildBankCashOptions, sanitizeDecimalInput } from './helpers';

interface TransferFormProps {
    accounts: AccountItem[];
    fromAccountId: string;
    toAccountId: string;
    amount: string;
    currency: string;
    readOnly?: boolean;
    onFromAccountChange: (value: string) => void;
    onToAccountChange: (value: string) => void;
    onAmountChange: (value: string) => void;
}

export const TransferForm: React.FC<TransferFormProps> = ({
    accounts,
    fromAccountId,
    toAccountId,
    amount,
    currency,
    readOnly = false,
    onFromAccountChange,
    onToAccountChange,
    onAmountChange,
}) => {
    const accountOptions = useMemo(() => buildBankCashOptions(accounts), [accounts]);
    const sameAccount = Boolean(fromAccountId && toAccountId && fromAccountId === toAccountId);

    return (
        <div className="space-y-4">
            <div className="flex flex-col gap-3 md:grid md:grid-cols-[1fr_auto_1fr] md:items-end">
                <div>
                    <label className={labelClass}>Transfer From (Credit)</label>
                    <Combobox
                        options={accountOptions}
                        value={fromAccountId}
                        onChange={onFromAccountChange}
                        placeholder="Select source account…"
                        ariaLabel="Transfer from account"
                        disabled={readOnly}
                    />
                </div>

                <div className="flex items-center justify-center py-1 md:pb-2.5">
                    <ArrowDown className="h-5 w-5 text-slate-400 md:hidden" />
                    <ArrowRight className="hidden h-5 w-5 text-slate-400 md:block" />
                </div>

                <div>
                    <label className={labelClass}>Transfer To (Debit)</label>
                    <Combobox
                        options={accountOptions}
                        value={toAccountId}
                        onChange={onToAccountChange}
                        placeholder="Select destination account…"
                        ariaLabel="Transfer to account"
                        disabled={readOnly}
                    />
                </div>
            </div>

            {sameAccount && (
                <div className="rounded-lg border border-amber-300 bg-amber-50 px-3 py-2 text-xs text-amber-800 dark:border-amber-900/60 dark:bg-amber-950/30 dark:text-amber-300">
                    Source and destination accounts must be different.
                </div>
            )}

            <div className="max-w-xs">
                <label htmlFor="transfer-amount" className={labelClass}>
                    Transfer Amount ({currency})
                </label>
                {readOnly ? (
                    <div className="tabular-figures rounded-md border border-slate-200 bg-slate-50 px-3 py-2 font-mono text-sm font-semibold text-slate-900 dark:border-slate-700 dark:bg-slate-800 dark:text-white">
                        {formatMoney(amount || '0', currency)}
                    </div>
                ) : (
                    <input
                        id="transfer-amount"
                        type="text"
                        inputMode="decimal"
                        value={amount}
                        onChange={(e) => onAmountChange(sanitizeDecimalInput(e.target.value))}
                        placeholder="0.00"
                        className={`${inputClass} tabular-figures text-right font-mono text-base font-semibold`}
                    />
                )}
            </div>
        </div>
    );
};

export default TransferForm;
