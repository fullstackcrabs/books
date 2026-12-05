import { Upload } from 'lucide-react';
import { useState } from 'react';
import { Modal } from '@/components/ui/Modal';
import { parseStatementCsv, type ParsedStatementCsvRow } from './helpers';

interface ImportStatementCsvModalProps {
    open: boolean;
    onClose: () => void;
    onImport: (rows: ParsedStatementCsvRow[]) => void;
    isBusy?: boolean;
}

export function ImportStatementCsvModal({ open, onClose, onImport, isBusy = false }: ImportStatementCsvModalProps) {
    const [rawCsv, setRawCsv] = useState('');
    const parsedRows = parseStatementCsv(rawCsv);

    const handleFileUpload = (e: React.ChangeEvent<HTMLInputElement>) => {
        const file = e.target.files?.[0];
        if (!file) return;
        const reader = new FileReader();
        reader.onload = () => setRawCsv(typeof reader.result === 'string' ? reader.result : '');
        reader.readAsText(file);
    };

    const handleSubmit = (e: React.FormEvent) => {
        e.preventDefault();
        if (parsedRows.length === 0) return;
        onImport(parsedRows);
    };

    return (
        <Modal open={open} onClose={onClose} title="Import Bank Statement CSV" size="md">
            <form onSubmit={handleSubmit} className="space-y-4">
                <p className="text-xs text-slate-600 dark:text-slate-400">
                    Upload or paste a CSV with columns{' '}
                    <code className="font-mono">date,description,reference,amount</code>. Positive amounts represent
                    deposits; negative amounts represent withdrawals.
                </p>

                <label className="flex cursor-pointer items-center justify-center gap-2 rounded-xl border border-dashed border-slate-300 bg-slate-50 px-4 py-4 text-xs font-semibold text-slate-600 hover:border-[var(--color-app-header-teal)] dark:border-slate-600 dark:bg-slate-800 dark:text-slate-300">
                    <Upload className="h-4 w-4 text-[var(--color-app-header-teal)]" />
                    Choose CSV file
                    <input type="file" accept=".csv,text/csv" onChange={handleFileUpload} className="hidden" />
                </label>

                <textarea
                    value={rawCsv}
                    onChange={(e) => setRawCsv(e.target.value)}
                    rows={6}
                    placeholder={
                        'date,description,reference,amount\n2026-12-04,"PESONet Deposit — Acme Retail",OR-8841,112000.00\n2026-12-05,"Office Rent",CHK-412,-68500.00'
                    }
                    className="w-full rounded-lg border border-slate-200 bg-white p-3 font-mono text-xs text-slate-800 outline-none focus:border-[var(--color-app-header-teal)] dark:border-slate-600 dark:bg-slate-800 dark:text-slate-100"
                />

                <div className="flex items-center justify-between text-xs text-slate-600 dark:text-slate-400">
                    <span>
                        {parsedRows.length > 0
                            ? `${parsedRows.length} statement ${parsedRows.length === 1 ? 'line' : 'lines'} ready to import`
                            : 'Waiting for valid CSV header + rows'}
                    </span>
                </div>

                <div className="flex justify-end gap-2 pt-2">
                    <button
                        type="button"
                        onClick={onClose}
                        className="cursor-pointer rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
                    >
                        Cancel
                    </button>
                    <button
                        type="submit"
                        disabled={isBusy || parsedRows.length === 0}
                        className="cursor-pointer rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                    >
                        {isBusy ? 'Importing…' : `Import ${parsedRows.length} Lines`}
                    </button>
                </div>
            </form>
        </Modal>
    );
}
