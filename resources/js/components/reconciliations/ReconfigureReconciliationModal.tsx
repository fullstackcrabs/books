import { useEffect, useState } from 'react';
import { inputClass, labelClass } from '@/components/transactions/constants';
import { Modal } from '@/components/ui/Modal';
import { EDITABLE_DECIMAL_RE, formatEditableDecimal } from './helpers';

export interface ReconfigureReconciliationPayload {
    statement_start_date: string;
    statement_end_date: string;
    beginning_balance: string | null;
    statement_ending_balance: string;
}

interface ReconfigureReconciliationModalProps {
    open: boolean;
    onClose: () => void;
    onSave: (payload: ReconfigureReconciliationPayload) => Promise<void> | void;
    initialStartDate: string;
    initialEndDate: string;
    initialBeginningBalance: string;
    initialEndingBalance: string;
    currency: string;
    isBusy: boolean;
}

export function ReconfigureReconciliationModal({
    open,
    onClose,
    onSave,
    initialStartDate,
    initialEndDate,
    initialBeginningBalance,
    initialEndingBalance,
    currency,
    isBusy,
}: ReconfigureReconciliationModalProps) {
    const formattedInitialBeginning = formatEditableDecimal(initialBeginningBalance);
    const formattedInitialEnding = formatEditableDecimal(initialEndingBalance);

    const [startDate, setStartDate] = useState(initialStartDate);
    const [endDate, setEndDate] = useState(initialEndDate);
    const [beginningBalance, setBeginningBalance] = useState(formattedInitialBeginning);
    const [endingBalance, setEndingBalance] = useState(formattedInitialEnding);
    const [error, setError] = useState<string | null>(null);

    useEffect(() => {
        if (!open) return;
        setStartDate(initialStartDate);
        setEndDate(initialEndDate);
        setBeginningBalance(formatEditableDecimal(initialBeginningBalance));
        setEndingBalance(formatEditableDecimal(initialEndingBalance));
        setError(null);
    }, [open, initialStartDate, initialEndDate, initialBeginningBalance, initialEndingBalance]);

    const handleSubmit = (e: React.FormEvent) => {
        e.preventDefault();
        if (!startDate || !endDate) {
            setError('Statement start and end dates are required.');
            return;
        }
        if (startDate > endDate) {
            setError('Statement start date cannot be after end date.');
            return;
        }
        const trimmedEnding = endingBalance.trim();
        const endingDirty = trimmedEnding !== formattedInitialEnding;
        if (endingDirty && (!trimmedEnding || !EDITABLE_DECIMAL_RE.test(trimmedEnding))) {
            setError('Enter a valid decimal ending balance (up to 8 decimals).');
            return;
        }
        const trimmedBeginning = beginningBalance.trim();
        const beginningDirty = trimmedBeginning !== formattedInitialBeginning;
        if (beginningDirty && trimmedBeginning && !EDITABLE_DECIMAL_RE.test(trimmedBeginning)) {
            setError('Enter a valid decimal beginning balance (up to 8 decimals) or leave blank.');
            return;
        }
        setError(null);
        void onSave({
            statement_start_date: startDate,
            statement_end_date: endDate,
            beginning_balance: beginningDirty ? trimmedBeginning || null : initialBeginningBalance || null,
            statement_ending_balance: endingDirty ? trimmedEnding : initialEndingBalance,
        });
    };

    return (
        <Modal open={open} onClose={onClose} title="Reconfigure Reconciliation">
            <form onSubmit={handleSubmit} className="space-y-4">
                <p className="text-xs text-slate-600 dark:text-slate-400">
                    Update the statement date window or balances for this in-progress reconciliation ({currency}).
                    Changes are rejected if the dates fall within a closed accounting period.
                </p>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <div>
                        <label htmlFor="recon-start-date" className={labelClass}>
                            Statement Start Date
                        </label>
                        <input
                            id="recon-start-date"
                            type="date"
                            required
                            value={startDate}
                            onChange={(e) => setStartDate(e.target.value)}
                            className={inputClass}
                        />
                    </div>
                    <div>
                        <label htmlFor="recon-end-date" className={labelClass}>
                            Statement End Date
                        </label>
                        <input
                            id="recon-end-date"
                            type="date"
                            required
                            value={endDate}
                            onChange={(e) => setEndDate(e.target.value)}
                            className={inputClass}
                        />
                    </div>
                </div>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <div>
                        <label htmlFor="recon-beginning-balance" className={labelClass}>
                            Beginning Balance ({currency})
                        </label>
                        <input
                            id="recon-beginning-balance"
                            type="text"
                            inputMode="decimal"
                            value={beginningBalance}
                            onChange={(e) => setBeginningBalance(e.target.value)}
                            placeholder="0.00"
                            className={`${inputClass} font-mono`}
                        />
                    </div>
                    <div>
                        <label htmlFor="recon-ending-balance" className={labelClass}>
                            Statement Ending Balance ({currency})
                        </label>
                        <input
                            id="recon-ending-balance"
                            type="text"
                            inputMode="decimal"
                            required
                            value={endingBalance}
                            onChange={(e) => setEndingBalance(e.target.value)}
                            placeholder="0.00"
                            className={`${inputClass} font-mono`}
                        />
                    </div>
                </div>

                {error && (
                    <p className="rounded-lg border border-red-200 bg-red-50 px-3 py-2 text-xs font-medium text-red-700 dark:border-red-900/60 dark:bg-red-950/40 dark:text-red-300">
                        {error}
                    </p>
                )}

                <div className="flex justify-end gap-2 pt-2">
                    <button
                        type="button"
                        onClick={onClose}
                        disabled={isBusy}
                        className="cursor-pointer rounded-lg border border-slate-200 px-3.5 py-2 text-xs font-semibold text-slate-600 hover:bg-slate-50 disabled:opacity-50 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                    >
                        Cancel
                    </button>
                    <button
                        type="submit"
                        disabled={isBusy}
                        className="cursor-pointer rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-xs font-semibold text-white hover:bg-[#248f82] disabled:opacity-50"
                    >
                        {isBusy ? 'Saving…' : 'Save Configuration'}
                    </button>
                </div>
            </form>
        </Modal>
    );
}
