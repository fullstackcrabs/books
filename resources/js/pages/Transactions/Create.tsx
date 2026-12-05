import { Head, Link, router, usePage } from '@inertiajs/react';
import { ArrowLeft, Lock, Save, Send } from 'lucide-react';
import { useMemo, useState } from 'react';
import { inputClass, labelClass, TRANSACTION_TABS, TYPE_LABELS } from '@/components/transactions/constants';
import {
    buildPayJournalLines,
    buildTransferJournalLines,
    computeJournalBalance,
    computePaySplitsTotal,
    createDraftKey,
    isInClosedPeriod,
    type JournalDraftLine,
    type PaySplitLine,
} from '@/components/transactions/helpers';
import { JournalForm } from '@/components/transactions/JournalForm';
import { PayForm } from '@/components/transactions/PayForm';
import { TransferForm } from '@/components/transactions/TransferForm';
import { useToast } from '@/components/ui/Toast';
import { AppLayout } from '@/layouts/AppLayout';
import { getCurrencyMeta, minorUnitsToMoney, moneyToMinorUnits } from '@/lib/money';
import {
    canDraftJournals,
    canPostJournals,
    workspacePath,
    type AccountItem,
    type DimensionOption,
    type JournalLineItem,
    type PartyOption,
    type SharedProps,
    type TaxCodeOption,
    type TransactionType,
} from '@/types/books';

interface TransactionsCreateProps {
    accounts?: AccountItem[];
    parties?: PartyOption[];
    taxCodes?: TaxCodeOption[];
    dimensions?: DimensionOption[];
    initialTab?: TransactionType;
    initialLines?: JournalDraftLine[];
}

const EMPTY_ACCOUNTS: AccountItem[] = [];
const EMPTY_PARTIES: PartyOption[] = [];
const EMPTY_TAX_CODES: TaxCodeOption[] = [];
const EMPTY_DIMENSIONS: DimensionOption[] = [];

function todayIso(): string {
    return new Date().toISOString().slice(0, 10);
}

export default function TransactionsCreate({
    accounts = EMPTY_ACCOUNTS,
    parties = EMPTY_PARTIES,
    taxCodes = EMPTY_TAX_CODES,
    dimensions = EMPTY_DIMENSIONS,
    initialTab = 'journal',
    initialLines,
}: TransactionsCreateProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const functionalCurrency = workspace?.functional_currency ?? 'PHP';
    const canDraft = canDraftJournals(workspace?.role);
    const canPost = canPostJournals(workspace?.role);

    const [activeTab, setActiveTab] = useState<TransactionType>(initialTab);
    const [entryDate, setEntryDate] = useState(todayIso);
    const [reference, setReference] = useState('');
    const [description, setDescription] = useState('');
    const [currencyCode, setCurrencyCode] = useState(functionalCurrency);
    const [exchangeRate, setExchangeRate] = useState('1');
    const [isSubmitting, setIsSubmitting] = useState(false);

    // Journal mode state
    const [journalLines, setJournalLines] = useState<JournalDraftLine[]>(() =>
        initialLines && initialLines.length >= 2
            ? initialLines
            : [
                  {
                      key: createDraftKey('jl'),
                      account_id: '',
                      description: '',
                      debit: '',
                      credit: '',
                      party_id: '',
                      tax_code_id: '',
                      dimension_id: '',
                  },
                  {
                      key: createDraftKey('jl'),
                      account_id: '',
                      description: '',
                      debit: '',
                      credit: '',
                      party_id: '',
                      tax_code_id: '',
                      dimension_id: '',
                  },
              ],
    );

    // Pay In / Pay Out mode state
    const [bankAccountId, setBankAccountId] = useState('');
    const [payPartyId, setPayPartyId] = useState('');
    const [paySplits, setPaySplits] = useState<PaySplitLine[]>(() => [
        {
            key: createDraftKey('sp'),
            account_id: '',
            description: '',
            amount: '',
            tax_code_id: '',
            dimension_id: '',
        },
    ]);

    // Transfer mode state
    const [fromAccountId, setFromAccountId] = useState('');
    const [toAccountId, setToAccountId] = useState('');
    const [transferAmount, setTransferAmount] = useState('');

    const periodLocked = isInClosedPeriod(entryDate, workspace?.closed_through);
    const journalBalance = useMemo(
        () => computeJournalBalance(journalLines, currencyCode),
        [journalLines, currencyCode],
    );
    const payTotal = useMemo(() => computePaySplitsTotal(paySplits, currencyCode), [paySplits, currencyCode]);

    const isForeignCurrency = currencyCode !== functionalCurrency;

    const canSubmitBalanced = useMemo(() => {
        if (!description.trim() || !entryDate || periodLocked) return false;
        const minor = getCurrencyMeta(currencyCode).minorUnits;
        if (activeTab === 'journal') {
            return journalBalance.isBalanced;
        }
        if (activeTab === 'pay_in' || activeTab === 'pay_out') {
            const hasValidSplit = paySplits.some(
                (s) => s.account_id && s.amount.trim() && moneyToMinorUnits(s.amount.trim(), minor) > 0n,
            );
            return Boolean(bankAccountId && hasValidSplit && moneyToMinorUnits(payTotal, minor) > 0n);
        }
        return Boolean(
            fromAccountId &&
            toAccountId &&
            fromAccountId !== toAccountId &&
            transferAmount.trim() &&
            moneyToMinorUnits(transferAmount.trim(), minor) > 0n,
        );
    }, [
        activeTab,
        bankAccountId,
        currencyCode,
        description,
        entryDate,
        fromAccountId,
        journalBalance.isBalanced,
        paySplits,
        payTotal,
        periodLocked,
        toAccountId,
        transferAmount,
    ]);

    const handleUpdateJournalLine = (key: string, field: keyof JournalDraftLine, value: string) => {
        setJournalLines((prev) => prev.map((l) => (l.key === key ? { ...l, [field]: value } : l)));
    };

    const handleAddJournalLine = () => {
        setJournalLines((prev) => [
            ...prev,
            {
                key: createDraftKey('jl'),
                account_id: '',
                description: '',
                debit: '',
                credit: '',
                party_id: '',
                tax_code_id: '',
                dimension_id: '',
            },
        ]);
    };

    const handleCopyJournalLine = (key: string) => {
        setJournalLines((prev) => {
            const idx = prev.findIndex((l) => l.key === key);
            if (idx === -1) return prev;
            const clone = { ...prev[idx], key: createDraftKey('jl') };
            return [...prev.slice(0, idx + 1), clone, ...prev.slice(idx + 1)];
        });
    };

    const handleRemoveJournalLine = (key: string) => {
        setJournalLines((prev) => (prev.length <= 2 ? prev : prev.filter((l) => l.key !== key)));
    };

    const handleAutoBalance = () => {
        if (journalBalance.differenceMinor === 0n) return;
        const diff = journalBalance.difference;
        const needsCredit = journalBalance.differenceMinor > 0n;

        setJournalLines((prev) => {
            const emptyIdx = prev.findIndex((l) => !l.debit.trim() && !l.credit.trim());
            if (emptyIdx !== -1) {
                return prev.map((l, i) =>
                    i === emptyIdx
                        ? {
                              ...l,
                              debit: needsCredit ? '' : diff,
                              credit: needsCredit ? diff : '',
                          }
                        : l,
                );
            }
            return [
                ...prev,
                {
                    key: createDraftKey('jl'),
                    account_id: '',
                    description: '',
                    debit: needsCredit ? '' : diff,
                    credit: needsCredit ? diff : '',
                    party_id: '',
                    tax_code_id: '',
                    dimension_id: '',
                },
            ];
        });
    };

    const buildPayloadLines = (): JournalLineItem[] => {
        const minor = getCurrencyMeta(currencyCode).minorUnits;
        const zero = minorUnitsToMoney(0n, minor);
        if (activeTab === 'journal') {
            return journalLines
                .filter((l) => l.account_id && (l.debit.trim() || l.credit.trim()))
                .map((l, idx) => ({
                    line_number: idx + 1,
                    account_id: l.account_id,
                    description: l.description.trim() || null,
                    debit: l.debit.trim() ? minorUnitsToMoney(moneyToMinorUnits(l.debit.trim(), minor), minor) : zero,
                    credit: l.credit.trim()
                        ? minorUnitsToMoney(moneyToMinorUnits(l.credit.trim(), minor), minor)
                        : zero,
                    currency_code: currencyCode,
                    exchange_rate: isForeignCurrency ? exchangeRate || '1' : '1',
                    foreign_debit: zero,
                    foreign_credit: zero,
                    party_id: l.party_id || null,
                    tax_code_id: l.tax_code_id || null,
                    dimension_id: l.dimension_id || null,
                }));
        }
        if (activeTab === 'pay_in' || activeTab === 'pay_out') {
            return buildPayJournalLines({
                mode: activeTab,
                bankAccountId,
                partyId: payPartyId,
                description: description.trim(),
                splits: paySplits,
                currency: currencyCode,
                exchangeRate: isForeignCurrency ? exchangeRate || '1' : '1',
            });
        }
        return buildTransferJournalLines({
            fromAccountId,
            toAccountId,
            amount: transferAmount,
            description: description.trim(),
            currency: currencyCode,
            exchangeRate: isForeignCurrency ? exchangeRate || '1' : '1',
        });
    };

    const handleSubmit = (status: 'draft' | 'posted') => {
        if (!canDraft) return;
        if (status === 'posted' && (!canPost || !canSubmitBalanced)) return;
        if (status === 'draft' && (!description.trim() || !entryDate || periodLocked)) return;

        setIsSubmitting(true);
        router.post(
            workspacePath(slug, '/transactions'),
            {
                entry_date: entryDate,
                transaction_type: activeTab,
                status,
                description: description.trim(),
                reference: reference.trim() || null,
                currency_code: currencyCode,
                party_id: activeTab === 'pay_in' || activeTab === 'pay_out' ? payPartyId || null : null,
                lines: buildPayloadLines().map((l) => ({ ...l })),
            },
            {
                preserveScroll: true,
                onSuccess: () => {
                    showToast(status === 'posted' ? 'Transaction posted to ledger' : 'Draft saved', {
                        icon: 'success',
                    });
                },
                onError: () => {
                    showToast('Could not save transaction', { icon: 'error' });
                },
                onFinish: () => setIsSubmitting(false),
            },
        );
    };

    return (
        <AppLayout>
            <Head title={`New ${TYPE_LABELS[activeTab]}`} />
            <div className="min-h-dvh bg-[linear-gradient(135deg,var(--color-app-bg-start)_0%,var(--color-app-bg-mid)_50%,var(--color-app-bg-end)_100%)] p-4 sm:p-6">
                <div className="mx-auto max-w-6xl">
                    <div className="mb-4 flex items-center justify-between">
                        <Link
                            href={workspacePath(slug, '/transactions')}
                            className="inline-flex items-center gap-1.5 text-sm font-medium text-[var(--color-app-text-navy)] hover:text-[var(--color-app-header-teal)] dark:text-slate-200"
                        >
                            <ArrowLeft className="h-4 w-4" />
                            Back to Ledger
                        </Link>
                    </div>

                    <div className="grid grid-cols-1 gap-5 lg:grid-cols-[220px_1fr]">
                        {/* Left 4-Mode Tab Rail */}
                        <nav aria-label="Transaction mode" className="flex flex-row gap-2 overflow-x-auto lg:flex-col">
                            {TRANSACTION_TABS.map((tab) => {
                                const active = activeTab === tab.id;
                                return (
                                    <button
                                        key={tab.id}
                                        type="button"
                                        onClick={() => setActiveTab(tab.id)}
                                        className={`flex shrink-0 cursor-pointer items-center gap-3 rounded-xl border px-3.5 py-3 text-left transition-all ${
                                            active
                                                ? 'border-[var(--color-app-header-teal)] bg-white text-[var(--color-app-text-navy)] shadow-sm dark:bg-slate-800 dark:text-white'
                                                : 'border-transparent bg-white/60 text-slate-600 hover:bg-white/90 dark:bg-slate-900/50 dark:text-slate-400 dark:hover:bg-slate-800/80'
                                        }`}
                                    >
                                        <span
                                            className={`flex h-9 w-9 shrink-0 items-center justify-center rounded-lg ${
                                                active
                                                    ? 'bg-[var(--color-app-header-teal)] text-white'
                                                    : 'bg-slate-100 text-slate-500 dark:bg-slate-700 dark:text-slate-300'
                                            }`}
                                        >
                                            {tab.icon}
                                        </span>
                                        <div className="min-w-0">
                                            <div className="text-sm font-semibold">{tab.label}</div>
                                            <div className="hidden text-[11px] text-slate-400 lg:block">
                                                {tab.shortDesc}
                                            </div>
                                        </div>
                                    </button>
                                );
                            })}
                        </nav>

                        {/* Main Composer Card */}
                        <div className="overflow-hidden rounded-2xl bg-[var(--color-app-card)] shadow-[0_4px_24px_rgba(0,0,0,0.08)]">
                            <div className="flex items-center justify-between bg-[var(--color-app-header-teal)] px-5 py-4 text-white">
                                <div className="text-base font-semibold">New {TYPE_LABELS[activeTab]}</div>
                                <span className="rounded-full bg-white/15 px-2.5 py-0.5 text-xs font-medium">
                                    {functionalCurrency} Base
                                </span>
                            </div>

                            <div className="space-y-5 p-5">
                                {periodLocked && (
                                    <div className="flex items-center gap-2.5 rounded-xl border border-red-200 bg-red-50 px-4 py-3 text-xs font-medium text-red-700 dark:border-red-900/60 dark:bg-red-950/30 dark:text-red-300">
                                        <Lock className="h-4 w-4 shrink-0" />
                                        <span>
                                            Entry date {entryDate} is on or before the closed period (
                                            {workspace?.closed_through}). Choose a later date or reopen the period.
                                        </span>
                                    </div>
                                )}

                                {/* Header Metadata */}
                                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
                                    <div>
                                        <label htmlFor="tx-date" className={labelClass}>
                                            Entry Date *
                                        </label>
                                        <input
                                            id="tx-date"
                                            type="date"
                                            value={entryDate}
                                            onChange={(e) => setEntryDate(e.target.value)}
                                            className={`${inputClass} tabular-figures font-mono`}
                                            required
                                        />
                                    </div>
                                    <div>
                                        <label htmlFor="tx-reference" className={labelClass}>
                                            Reference # (Optional)
                                        </label>
                                        <input
                                            id="tx-reference"
                                            type="text"
                                            value={reference}
                                            onChange={(e) => setReference(e.target.value)}
                                            placeholder="OR / SI / Check #"
                                            className={`${inputClass} font-mono`}
                                        />
                                    </div>
                                    <div>
                                        <label htmlFor="tx-currency" className={labelClass}>
                                            Currency
                                        </label>
                                        <select
                                            id="tx-currency"
                                            value={currencyCode}
                                            onChange={(e) => setCurrencyCode(e.target.value)}
                                            className={inputClass}
                                        >
                                            <option value="PHP">PHP — Philippine Peso</option>
                                            <option value="USD">USD — US Dollar</option>
                                            <option value="EUR">EUR — Euro</option>
                                            <option value="SGD">SGD — Singapore Dollar</option>
                                            <option value="JPY">JPY — Japanese Yen</option>
                                        </select>
                                    </div>
                                    {isForeignCurrency && (
                                        <div>
                                            <label htmlFor="tx-fx-rate" className={labelClass}>
                                                FX Rate (1 {currencyCode} → {functionalCurrency})
                                            </label>
                                            <input
                                                id="tx-fx-rate"
                                                type="text"
                                                inputMode="decimal"
                                                value={exchangeRate}
                                                onChange={(e) => setExchangeRate(e.target.value)}
                                                placeholder="56.2500"
                                                className={`${inputClass} tabular-figures font-mono`}
                                            />
                                        </div>
                                    )}
                                </div>

                                <div>
                                    <label htmlFor="tx-description" className={labelClass}>
                                        Description / Memo *
                                    </label>
                                    <input
                                        id="tx-description"
                                        type="text"
                                        value={description}
                                        onChange={(e) => setDescription(e.target.value)}
                                        placeholder="e.g. Monthly office rent payment — November 2026"
                                        className={inputClass}
                                        required
                                    />
                                </div>

                                {/* Mode-specific Body */}
                                {activeTab === 'journal' && (
                                    <JournalForm
                                        lines={journalLines}
                                        accounts={accounts}
                                        parties={parties}
                                        taxCodes={taxCodes}
                                        dimensions={dimensions}
                                        currency={currencyCode}
                                        onUpdateLine={handleUpdateJournalLine}
                                        onAddLine={handleAddJournalLine}
                                        onCopyLine={handleCopyJournalLine}
                                        onRemoveLine={handleRemoveJournalLine}
                                        onAutoBalance={handleAutoBalance}
                                    />
                                )}

                                {(activeTab === 'pay_in' || activeTab === 'pay_out') && (
                                    <PayForm
                                        mode={activeTab}
                                        accounts={accounts}
                                        parties={parties}
                                        taxCodes={taxCodes}
                                        dimensions={dimensions}
                                        currency={currencyCode}
                                        bankAccountId={bankAccountId}
                                        partyId={payPartyId}
                                        splits={paySplits}
                                        onBankAccountChange={setBankAccountId}
                                        onPartyChange={setPayPartyId}
                                        onUpdateSplit={(key, field, value) =>
                                            setPaySplits((prev) =>
                                                prev.map((s) => (s.key === key ? { ...s, [field]: value } : s)),
                                            )
                                        }
                                        onAddSplit={() =>
                                            setPaySplits((prev) => [
                                                ...prev,
                                                {
                                                    key: createDraftKey('sp'),
                                                    account_id: '',
                                                    description: '',
                                                    amount: '',
                                                    tax_code_id: '',
                                                    dimension_id: '',
                                                },
                                            ])
                                        }
                                        onRemoveSplit={(key) =>
                                            setPaySplits((prev) =>
                                                prev.length <= 1 ? prev : prev.filter((s) => s.key !== key),
                                            )
                                        }
                                    />
                                )}

                                {activeTab === 'transfer' && (
                                    <TransferForm
                                        accounts={accounts}
                                        fromAccountId={fromAccountId}
                                        toAccountId={toAccountId}
                                        amount={transferAmount}
                                        currency={currencyCode}
                                        onFromAccountChange={setFromAccountId}
                                        onToAccountChange={setToAccountId}
                                        onAmountChange={setTransferAmount}
                                    />
                                )}

                                {/* Footer Actions */}
                                <div className="flex flex-wrap items-center justify-between gap-3 border-t border-slate-200 pt-4 dark:border-slate-700">
                                    <div className="text-xs text-slate-500 dark:text-slate-400">
                                        {!canPost && canDraft
                                            ? 'Your role (bookkeeper) can save drafts. An owner, admin, or accountant must post.'
                                            : 'Posted entries are immutable; corrections use reversing entries.'}
                                    </div>
                                    <div className="flex items-center gap-2.5">
                                        <Link
                                            href={workspacePath(slug, '/transactions')}
                                            className="rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-800 dark:text-slate-200"
                                        >
                                            Cancel
                                        </Link>
                                        {canDraft && (
                                            <button
                                                type="button"
                                                disabled={isSubmitting || !description.trim() || periodLocked}
                                                onClick={() => handleSubmit('draft')}
                                                className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-slate-300 bg-white px-4 py-2 text-sm font-semibold text-slate-800 transition-colors hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-100"
                                            >
                                                <Save className="h-4 w-4" />
                                                Save Draft
                                            </button>
                                        )}
                                        {canPost && (
                                            <button
                                                type="button"
                                                disabled={isSubmitting || !canSubmitBalanced}
                                                onClick={() => handleSubmit('posted')}
                                                className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white transition-colors hover:bg-[#248f82] disabled:cursor-not-allowed disabled:opacity-50"
                                            >
                                                <Send className="h-4 w-4" />
                                                {isSubmitting ? 'Posting…' : 'Save & Post'}
                                            </button>
                                        )}
                                    </div>
                                </div>
                            </div>
                        </div>
                    </div>
                </div>
            </div>
        </AppLayout>
    );
}
