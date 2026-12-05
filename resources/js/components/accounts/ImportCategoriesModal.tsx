import { router } from '@inertiajs/react';
import React, { useCallback, useState } from 'react';
import { Modal } from '@/components/ui/Modal';
import { ACCOUNT_TYPES } from '@/lib/coa';
import { workspacePath, type AccountType } from '@/types/books';

interface ImportCategoriesModalProps {
    isOpen: boolean;
    onClose: () => void;
    workspaceSlug: string;
}

interface ParsedCsvRow {
    name: string;
    account_number?: string;
    parent_name?: string;
    parent_account_number?: string;
    account_type: AccountType;
    status: string;
    description?: string;
}

interface ValidationRow {
    row: number;
    valid: boolean;
    data?: ParsedCsvRow;
    errors?: string[];
}

interface ValidationResult {
    total: number;
    valid: number;
    invalid: number;
    rows: ValidationRow[];
}

const TYPE_LABEL_MAP: Record<string, AccountType> = {
    asset: 'asset',
    assets: 'asset',
    liability: 'liability',
    liabilities: 'liability',
    equity: 'equity',
    revenue: 'revenue',
    income: 'revenue',
    expense: 'expense',
    expenses: 'expense',
    'operating expenses': 'expense',
    cost_of_revenue: 'cost_of_revenue',
    'cost of revenue': 'cost_of_revenue',
    'cost of goods sold': 'cost_of_revenue',
    other_income: 'other_income',
    'other income': 'other_income',
    other_expense: 'other_expense',
    'other expenses': 'other_expense',
};

function parseCsvRecords(content: string): string[][] {
    const records: string[][] = [];
    let row: string[] = [];
    let field = '';
    let inQuotes = false;

    for (let i = 0; i < content.length; i++) {
        const ch = content[i];
        if (inQuotes) {
            if (ch === '"') {
                if (content[i + 1] === '"') {
                    field += '"';
                    i++;
                } else {
                    inQuotes = false;
                }
            } else {
                field += ch;
            }
        } else if (ch === '"') {
            inQuotes = true;
        } else if (ch === ',') {
            row.push(field.trim());
            field = '';
        } else if (ch === '\r' || ch === '\n') {
            if (ch === '\r' && content[i + 1] === '\n') {
                i++;
            }
            row.push(field.trim());
            if (row.some((cell) => cell.length > 0)) {
                records.push(row);
            }
            row = [];
            field = '';
        } else {
            field += ch;
        }
    }

    row.push(field.trim());
    if (row.some((cell) => cell.length > 0)) {
        records.push(row);
    }

    return records;
}

function validateCsvLocally(content: string): ValidationResult {
    const records = parseCsvRecords(content);

    if (records.length <= 1) {
        return { total: 0, valid: 0, invalid: 0, rows: [] };
    }

    const rows: ValidationRow[] = [];
    let validCount = 0;
    let invalidCount = 0;

    for (let idx = 1; idx < records.length; idx++) {
        const cols = records[idx];
        const [
            name = '',
            accountNumber = '',
            parentName = '',
            parentNumber = '',
            rawType = '',
            rawStatus = 'Active',
            description = '',
        ] = cols;
        const errors: string[] = [];

        if (!name) errors.push('Category Name is required');

        const normalizedType = TYPE_LABEL_MAP[rawType.toLowerCase()];
        const accountType =
            normalizedType ??
            ((ACCOUNT_TYPES as readonly string[]).includes(rawType.toLowerCase())
                ? (rawType.toLowerCase() as AccountType)
                : undefined);

        if (!accountType) {
            errors.push(`Invalid account type "${rawType || '(empty)'}"`);
        }

        if (errors.length === 0 && accountType) {
            validCount++;
            rows.push({
                row: idx + 1,
                valid: true,
                data: {
                    name,
                    account_number: accountNumber || undefined,
                    parent_name: parentName || undefined,
                    parent_account_number: parentNumber || undefined,
                    account_type: accountType,
                    status: rawStatus.toLowerCase() === 'deactivated' ? 'deactivated' : 'active',
                    description: description || undefined,
                },
            });
        } else {
            invalidCount++;
            rows.push({
                row: idx + 1,
                valid: false,
                errors,
            });
        }
    }

    return {
        total: rows.length,
        valid: validCount,
        invalid: invalidCount,
        rows,
    };
}

function getCsrfToken(): string {
    if (typeof document === 'undefined') return '';
    return document.querySelector<HTMLMetaElement>('meta[name="csrf-token"]')?.content ?? '';
}

const secondaryButton =
    'inline-flex h-11 cursor-pointer items-center justify-center gap-2 rounded-lg border border-gray-200 bg-white px-5 text-sm font-semibold text-[var(--color-app-text-navy)] transition-all hover:bg-[#f5f6f9] dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200 dark:hover:bg-slate-600';
const primaryButton =
    'inline-flex h-11 cursor-pointer items-center justify-center gap-2 rounded-lg border-none bg-[var(--color-app-header-teal)] px-5 text-sm font-semibold text-white transition-all hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50';

export const ImportCategoriesModal: React.FC<ImportCategoriesModalProps> = ({ isOpen, onClose, workspaceSlug }) => {
    const [step, setStep] = useState<'upload' | 'preview' | 'importing' | 'complete'>('upload');
    const [csvContent, setCsvContent] = useState('');
    const [validation, setValidation] = useState<ValidationResult | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [importResult, setImportResult] = useState<{
        imported: number;
        skipped: number;
        failed: number;
    } | null>(null);

    const readFile = (file: File) => {
        const reader = new FileReader();
        reader.onload = (event) => {
            setCsvContent((event.target?.result as string) ?? '');
            setError(null);
        };
        reader.readAsText(file);
    };

    const handleFileDrop = useCallback((e: React.DragEvent) => {
        e.preventDefault();
        const file = e.dataTransfer.files[0];
        if (file && file.name.endsWith('.csv')) {
            readFile(file);
        }
    }, []);

    const handleFileSelect = useCallback((e: React.ChangeEvent<HTMLInputElement>) => {
        const file = e.target.files?.[0];
        if (file) readFile(file);
    }, []);

    const handleValidate = () => {
        if (!csvContent.trim()) return;
        const result = validateCsvLocally(csvContent);
        setValidation(result);
        setStep('preview');
    };

    const handleImport = async () => {
        if (!validation) return;
        const validRows = validation.rows.filter((r) => r.valid && r.data).map((r) => r.data!);
        setStep('importing');
        setError(null);
        try {
            const res = await fetch(workspacePath(workspaceSlug, '/accounts/import'), {
                method: 'POST',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    'X-CSRF-TOKEN': getCsrfToken(),
                },
                body: JSON.stringify({ rows: validRows }),
            });
            if (!res.ok) {
                const payload = (await res.json().catch(() => null)) as { message?: string } | null;
                throw new Error(payload?.message ?? 'Import failed.');
            }
            const data = (await res.json()) as {
                imported: number;
                skipped: number;
                failed: number;
            };
            setImportResult(data);
            setStep('complete');
            router.reload({ only: ['accounts'] });
        } catch (err) {
            setError(err instanceof Error ? err.message : 'Import failed.');
            setStep('preview');
        }
    };

    const handleClose = () => {
        setStep('upload');
        setCsvContent('');
        setValidation(null);
        setImportResult(null);
        setError(null);
        onClose();
    };

    const downloadTemplate = useCallback(() => {
        const header = 'Category Name,Category Number,Parent Name,Parent Category Number,Type,Status,Description';
        const exampleRow =
            'Office Supplies,61100,Operating Expenses,,Operating Expenses,Active,General office supply purchases';
        const csv = `${header}\n${exampleRow}\n`;
        const blob = new Blob([csv], { type: 'text/csv;charset=utf-8;' });
        const url = URL.createObjectURL(blob);
        const a = document.createElement('a');
        a.href = url;
        a.download = 'Category_Import_Template.csv';
        a.click();
        URL.revokeObjectURL(url);
    }, []);

    let footer: React.ReactNode = null;
    if (step === 'upload') {
        footer = (
            <>
                <button type="button" className={secondaryButton} onClick={handleClose}>
                    Cancel
                </button>
                <button type="button" className={primaryButton} onClick={handleValidate} disabled={!csvContent.trim()}>
                    Validate
                </button>
            </>
        );
    } else if (step === 'preview' && validation) {
        footer = (
            <>
                <button type="button" className={secondaryButton} onClick={() => setStep('upload')}>
                    Back
                </button>
                <button
                    type="button"
                    className={primaryButton}
                    onClick={handleImport}
                    disabled={validation.valid === 0}
                >
                    Import {validation.valid} Categories
                </button>
            </>
        );
    } else if (step === 'complete' && importResult) {
        footer = (
            <button type="button" className={primaryButton} onClick={handleClose}>
                Done
            </button>
        );
    }

    return (
        <Modal
            open={isOpen}
            onClose={handleClose}
            title="Import Categories"
            mobile="fullscreen"
            size="md"
            footer={footer}
        >
            {error && (
                <div className="mb-3 rounded-lg border border-red-300 bg-red-50 px-3 py-2 text-sm text-red-700 dark:border-red-900/60 dark:bg-red-950/30 dark:text-red-300">
                    {error}
                </div>
            )}

            {step === 'upload' && (
                <>
                    <div
                        className="cursor-pointer rounded-xl border-2 border-dashed border-gray-300 p-6 text-center sm:p-8 dark:border-slate-600"
                        onDrop={handleFileDrop}
                        onDragOver={(e) => e.preventDefault()}
                    >
                        <div className="mx-auto mb-3 flex h-11 w-11 items-center justify-center rounded-xl bg-teal-50 text-teal-600 dark:bg-teal-950/40 dark:text-teal-400">
                            <svg
                                width="22"
                                height="22"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                            >
                                <path d="M21 15v4a2 2 0 01-2 2H5a2 2 0 01-2-2v-4" />
                                <polyline points="17 8 12 3 7 8" />
                                <line x1="12" y1="3" x2="12" y2="15" />
                            </svg>
                        </div>
                        <p className="mb-3 text-sm text-[#6b7c93] dark:text-slate-400">
                            Drag and drop your CSV file here, or click to browse
                        </p>
                        <input
                            type="file"
                            accept=".csv"
                            onChange={handleFileSelect}
                            className="hidden"
                            id="coa-csv-upload"
                        />
                        <label htmlFor="coa-csv-upload" className={secondaryButton}>
                            Browse Files
                        </label>
                    </div>
                    <p className="mt-2 text-center text-xs text-[#6b7c93] dark:text-slate-400">
                        CSV format template found{' '}
                        <button
                            type="button"
                            className="touch-target cursor-pointer border-none bg-transparent p-0 text-xs font-medium text-[var(--color-app-header-teal)] underline"
                            onClick={downloadTemplate}
                        >
                            here
                        </button>
                    </p>

                    {csvContent && (
                        <div className="mt-4">
                            <p className="tabular-figures text-sm font-medium text-[#2a9d8f]">
                                File loaded ({Math.max(0, parseCsvRecords(csvContent).length - 1)} rows)
                            </p>
                        </div>
                    )}
                </>
            )}

            {step === 'preview' && validation && (
                <>
                    <div className="mb-4 flex gap-4">
                        <div className="flex-1 rounded-lg bg-emerald-100 px-4 py-3 text-center dark:bg-emerald-950/40">
                            <div className="tabular-figures text-2xl font-semibold text-emerald-900 dark:text-emerald-300">
                                {validation.valid}
                            </div>
                            <div className="text-xs text-emerald-700 dark:text-emerald-400">Valid</div>
                        </div>
                        <div className="flex-1 rounded-lg bg-red-100 px-4 py-3 text-center dark:bg-red-950/40">
                            <div className="tabular-figures text-2xl font-semibold text-red-900 dark:text-red-300">
                                {validation.invalid}
                            </div>
                            <div className="text-xs text-red-600 dark:text-red-400">Invalid</div>
                        </div>
                    </div>

                    <div className="scroll-x-shadow max-h-[300px] overflow-auto text-sm">
                        <table className="w-full min-w-[544px] border-collapse">
                            <thead>
                                <tr className="border-b border-gray-200 dark:border-slate-700">
                                    <th className="p-2 text-left">Row</th>
                                    <th className="p-2 text-left">Name</th>
                                    <th className="p-2 text-left">Type</th>
                                    <th className="p-2 text-left">Status</th>
                                </tr>
                            </thead>
                            <tbody>
                                {validation.rows.map((r) => (
                                    <tr key={r.row} className="border-b border-gray-100 dark:border-slate-800">
                                        <td className="tabular-figures p-2 font-mono text-xs">{r.row}</td>
                                        <td className="p-2">{r.data?.name ?? '—'}</td>
                                        <td className="p-2 text-xs">{r.data?.account_type ?? '—'}</td>
                                        <td className="p-2 text-xs">
                                            {r.valid ? (
                                                <span className="font-medium text-emerald-600 dark:text-emerald-400">
                                                    Ready
                                                </span>
                                            ) : (
                                                <span className="text-red-600 dark:text-red-400">
                                                    {r.errors?.join('; ')}
                                                </span>
                                            )}
                                        </td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    </div>
                </>
            )}

            {step === 'importing' && (
                <div className="py-10 text-center text-sm text-[#6b7c93] dark:text-slate-400">
                    Importing categories…
                </div>
            )}

            {step === 'complete' && importResult && (
                <div className="py-6 text-center">
                    <div className="mb-2 text-lg font-semibold text-[var(--color-app-text-navy)]">Import Complete</div>
                    <p className="tabular-figures text-sm text-[#6b7c93] dark:text-slate-400">
                        {importResult.imported} imported, {importResult.skipped} skipped, {importResult.failed} failed.
                    </p>
                </div>
            )}
        </Modal>
    );
};

export default ImportCategoriesModal;
