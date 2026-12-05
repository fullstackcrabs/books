import { Head, usePage } from '@inertiajs/react';
import { ArrowRightLeft, Building2, Plus, Tag, Users } from 'lucide-react';
import { useEffect, useState } from 'react';
import { inputClass, labelClass } from '@/components/transactions/constants';
import { todayInTimezone } from '@/components/transactions/helpers';
import { Modal } from '@/components/ui/Modal';
import { useToast } from '@/components/ui/Toast';
import { AppLayout } from '@/layouts/AppLayout';
import { CURRENCY_MAP } from '@/lib/money';
import {
    canDraftJournals,
    canManageAccounts,
    workspacePath,
    type DimensionItem,
    type DimensionType,
    type ExchangeRateItem,
    type PartyItem,
    type PartyType,
    type SharedProps,
} from '@/types/books';

interface ReferencePageProps extends SharedProps {
    initialTab?: 'parties' | 'dimensions' | 'exchange-rates';
    parties?: PartyItem[];
    dimensions?: DimensionItem[];
    exchangeRates?: ExchangeRateItem[];
}

const EMPTY_PARTIES: PartyItem[] = [];
const EMPTY_DIMENSIONS: DimensionItem[] = [];
const EMPTY_RATES: ExchangeRateItem[] = [];

const PARTY_TYPES: Array<{ value: PartyType; label: string }> = [
    { value: 'customer', label: 'Customer' },
    { value: 'vendor', label: 'Vendor' },
    { value: 'employee', label: 'Employee' },
    { value: 'other', label: 'Other' },
];

const DIMENSION_TYPES: Array<{ value: DimensionType; label: string }> = [
    { value: 'department', label: 'Department' },
    { value: 'location', label: 'Location' },
    { value: 'class', label: 'Class' },
    { value: 'project', label: 'Project' },
];

const CURRENCY_OPTIONS = Object.values(CURRENCY_MAP);

function getCsrfHeaders(): Record<string, string> {
    if (typeof document === 'undefined') return {};
    const meta = document.querySelector<HTMLMetaElement>('meta[name="csrf-token"]')?.content;
    if (meta) return { 'X-CSRF-TOKEN': meta };
    const match = document.cookie.match(/(?:^|;\s*)XSRF-TOKEN=([^;]+)/);
    if (match?.[1]) return { 'X-XSRF-TOKEN': decodeURIComponent(match[1]) };
    return {};
}

/** Strict positive decimal validator for FX rates: rejects commas (e.g. "58,25") instead of stripping them. */
function parseStrictRateInput(raw: string): string | null {
    const trimmed = raw.trim();
    if (!trimmed || trimmed.includes(',')) return null;
    const normalized = trimmed.startsWith('.') ? `0${trimmed}` : trimmed;
    if (!/^\d+(\.\d{1,8})?$/.test(normalized)) return null;
    if (/^0+(\.0+)?$/.test(normalized)) return null;
    return normalized;
}

export default function ReferenceIndex({
    initialTab = 'parties',
    parties = EMPTY_PARTIES,
    dimensions = EMPTY_DIMENSIONS,
    exchangeRates = EMPTY_RATES,
}: ReferencePageProps) {
    const { workspace } = usePage<SharedProps>().props;
    const { showToast } = useToast();

    const slug = workspace?.slug ?? 'default';
    const functionalCurrency = workspace?.functional_currency ?? 'PHP';
    const allowCreateParty = canDraftJournals(workspace?.role);
    const allowManageRef = canManageAccounts(workspace?.role);

    const [activeTab, setActiveTab] = useState<'parties' | 'dimensions' | 'exchange-rates'>(initialTab);
    const [partyList, setPartyList] = useState<PartyItem[]>(parties);
    const [dimensionList, setDimensionList] = useState<DimensionItem[]>(dimensions);
    const [rateList, setRateList] = useState<ExchangeRateItem[]>(exchangeRates);
    const [partyModalOpen, setPartyModalOpen] = useState(false);
    const [dimModalOpen, setDimModalOpen] = useState(false);
    const [rateModalOpen, setRateModalOpen] = useState(false);
    const [isBusy, setIsBusy] = useState(false);

    useEffect(() => setPartyList(parties), [parties]);
    useEffect(() => setDimensionList(dimensions), [dimensions]);
    useEffect(() => setRateList(exchangeRates), [exchangeRates]);

    // Party form state
    const [partyName, setPartyName] = useState('');
    const [partyType, setPartyType] = useState<PartyType>('vendor');
    const [partyTaxId, setPartyTaxId] = useState('');
    const [partyEmail, setPartyEmail] = useState('');
    const [partyPhone, setPartyPhone] = useState('');
    const [partyAddress, setPartyAddress] = useState('');

    // Dimension form state
    const [dimType, setDimType] = useState<DimensionType>('department');
    const [dimCode, setDimCode] = useState('');
    const [dimName, setDimName] = useState('');

    // Exchange rate form state
    const [fromCurrency, setFromCurrency] = useState(functionalCurrency === 'USD' ? 'PHP' : 'USD');
    const [toCurrency, setToCurrency] = useState(functionalCurrency);
    const [rateValue, setRateValue] = useState('');
    const [effectiveDate, setEffectiveDate] = useState(() => todayInTimezone(workspace?.timezone));
    const [rateSource, setRateSource] = useState<'manual' | 'api'>('manual');

    const handleCreateParty = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!allowCreateParty || !partyName.trim()) return;
        setIsBusy(true);
        try {
            const res = await fetch(workspacePath(slug, '/parties'), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify({
                    name: partyName.trim(),
                    party_type: partyType,
                    tax_id: partyTaxId.trim() || null,
                    email: partyEmail.trim() || null,
                    phone: partyPhone.trim() || null,
                    address: partyAddress.trim() || null,
                }),
            });
            if (!res.ok) throw new Error(`HTTP ${res.status}`);
            const data = (await res.json()) as { party?: PartyItem };
            if (data.party) {
                setPartyList((prev) => [...prev, data.party as PartyItem].sort((a, b) => a.name.localeCompare(b.name)));
            }
            showToast('Party added to workspace directory', { icon: 'success' });
            setPartyName('');
            setPartyTaxId('');
            setPartyEmail('');
            setPartyPhone('');
            setPartyAddress('');
            setPartyModalOpen(false);
        } catch {
            showToast('Could not create party', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleCreateDimension = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!allowManageRef || !dimCode.trim() || !dimName.trim()) return;
        setIsBusy(true);
        try {
            const res = await fetch(workspacePath(slug, '/dimensions'), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify({
                    dimension_type: dimType,
                    code: dimCode.trim(),
                    name: dimName.trim(),
                }),
            });
            if (!res.ok) throw new Error(`HTTP ${res.status}`);
            const data = (await res.json()) as { dimension?: DimensionItem };
            if (data.dimension) {
                setDimensionList((prev) => [...prev, data.dimension as DimensionItem]);
            }
            showToast('Dimension created', { icon: 'success' });
            setDimCode('');
            setDimName('');
            setDimModalOpen(false);
        } catch {
            showToast('Could not create dimension (check unique code)', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    const handleUpsertRate = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!allowManageRef || !effectiveDate) return;
        const normalized = parseStrictRateInput(rateValue);
        if (!normalized) {
            showToast('Enter a positive rate using a period decimal separator (e.g. 58.25)', { icon: 'error' });
            return;
        }
        setIsBusy(true);
        try {
            const res = await fetch(workspacePath(slug, '/exchange-rates'), {
                method: 'POST',
                credentials: 'same-origin',
                headers: {
                    'Content-Type': 'application/json',
                    Accept: 'application/json',
                    ...getCsrfHeaders(),
                },
                body: JSON.stringify({
                    from_currency: fromCurrency,
                    to_currency: toCurrency,
                    rate: normalized,
                    effective_date: effectiveDate,
                    source: rateSource,
                }),
            });
            if (!res.ok) throw new Error(`HTTP ${res.status}`);
            const data = (await res.json()) as { exchange_rate?: ExchangeRateItem };
            if (data.exchange_rate) {
                const saved = data.exchange_rate;
                setRateList((prev) => [saved, ...prev.filter((r) => r.id !== saved.id)]);
            }
            showToast(`Saved ${fromCurrency} → ${toCurrency} rate (${normalized})`, { icon: 'success' });
            setRateValue('');
            setRateModalOpen(false);
        } catch {
            showToast('Could not save exchange rate', { icon: 'error' });
        } finally {
            setIsBusy(false);
        }
    };

    return (
        <AppLayout>
            <Head title="Directory & FX Rates" />

            <div className="mx-auto max-w-6xl px-4 py-6 sm:px-6 lg:px-8">
                <div className="mb-5 flex flex-wrap items-center justify-between gap-4">
                    <div>
                        <h1 className="text-xl font-bold text-[#1e3a5f] dark:text-white">
                            Directory, Dimensions &amp; FX Rates
                        </h1>
                        <p className="text-xs text-slate-600 dark:text-slate-400">
                            {workspace?.name} · Functional currency {functionalCurrency}
                        </p>
                    </div>
                    <div className="flex items-center gap-2">
                        {activeTab === 'parties' && allowCreateParty && (
                            <button
                                type="button"
                                onClick={() => setPartyModalOpen(true)}
                                className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-xs font-semibold text-white shadow-sm hover:bg-[#248f82]"
                            >
                                <Plus className="h-3.5 w-3.5" />
                                Add Party
                            </button>
                        )}
                        {activeTab === 'dimensions' && allowManageRef && (
                            <button
                                type="button"
                                onClick={() => setDimModalOpen(true)}
                                className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-xs font-semibold text-white shadow-sm hover:bg-[#248f82]"
                            >
                                <Plus className="h-3.5 w-3.5" />
                                Add Dimension
                            </button>
                        )}
                        {activeTab === 'exchange-rates' && allowManageRef && (
                            <button
                                type="button"
                                onClick={() => setRateModalOpen(true)}
                                className="inline-flex cursor-pointer items-center gap-1.5 rounded-xl bg-[var(--color-app-header-teal)] px-4 py-2 text-xs font-semibold text-white shadow-sm hover:bg-[#248f82]"
                            >
                                <Plus className="h-3.5 w-3.5" />
                                Add FX Rate
                            </button>
                        )}
                    </div>
                </div>

                {/* 3 Tabs */}
                <div className="mb-5 flex gap-1 overflow-x-auto rounded-xl border border-slate-200 bg-white/90 p-1 shadow-xs dark:border-slate-700 dark:bg-slate-800/80">
                    <button
                        type="button"
                        onClick={() => setActiveTab('parties')}
                        className={`inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-4 py-2 text-xs font-semibold transition-colors ${
                            activeTab === 'parties'
                                ? 'bg-[var(--color-app-header-teal)] text-white shadow-xs'
                                : 'text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-700/60'
                        }`}
                    >
                        <Users className="h-3.5 w-3.5" />
                        Parties ({partyList.length})
                    </button>
                    <button
                        type="button"
                        onClick={() => setActiveTab('dimensions')}
                        className={`inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-4 py-2 text-xs font-semibold transition-colors ${
                            activeTab === 'dimensions'
                                ? 'bg-[var(--color-app-header-teal)] text-white shadow-xs'
                                : 'text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-700/60'
                        }`}
                    >
                        <Tag className="h-3.5 w-3.5" />
                        Dimensions ({dimensionList.length})
                    </button>
                    <button
                        type="button"
                        onClick={() => setActiveTab('exchange-rates')}
                        className={`inline-flex cursor-pointer items-center gap-1.5 rounded-lg px-4 py-2 text-xs font-semibold transition-colors ${
                            activeTab === 'exchange-rates'
                                ? 'bg-[var(--color-app-header-teal)] text-white shadow-xs'
                                : 'text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-700/60'
                        }`}
                    >
                        <ArrowRightLeft className="h-3.5 w-3.5" />
                        Exchange Rates ({rateList.length})
                    </button>
                </div>

                {/* Parties Table */}
                {activeTab === 'parties' && (
                    <div className="scroll-x-shadow overflow-x-auto rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
                        <table className="w-full min-w-[640px] text-left text-sm">
                            <thead className="border-b border-slate-200 bg-slate-50/80 text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-400">
                                <tr>
                                    <th className="px-5 py-3">Name</th>
                                    <th className="px-4 py-3">Type</th>
                                    <th className="px-4 py-3">TIN / Tax ID</th>
                                    <th className="px-4 py-3">Contact</th>
                                    <th className="px-5 py-3">Status</th>
                                </tr>
                            </thead>
                            <tbody className="divide-y divide-slate-100 dark:divide-slate-700/60">
                                {partyList.length === 0 ? (
                                    <tr>
                                        <td colSpan={5} className="px-5 py-10 text-center text-xs text-slate-400">
                                            No customers, vendors, or counterparties added yet.
                                        </td>
                                    </tr>
                                ) : (
                                    partyList.map((p) => (
                                        <tr key={p.id} className="hover:bg-slate-50/60 dark:hover:bg-slate-700/30">
                                            <td className="px-5 py-3 font-semibold text-slate-900 dark:text-white">
                                                {p.name}
                                            </td>
                                            <td className="px-4 py-3 text-xs text-slate-600 capitalize dark:text-slate-300">
                                                {p.party_type}
                                            </td>
                                            <td className="tabular-figures px-4 py-3 font-mono text-xs text-slate-600 dark:text-slate-300">
                                                {p.tax_id || '—'}
                                            </td>
                                            <td className="px-4 py-3 text-xs text-slate-500 dark:text-slate-400">
                                                {[p.email, p.phone].filter(Boolean).join(' · ') || '—'}
                                            </td>
                                            <td className="px-5 py-3">
                                                <span
                                                    className={`inline-flex rounded-full px-2 py-0.5 text-[10px] font-semibold ${
                                                        p.is_active
                                                            ? 'bg-emerald-50 text-emerald-700 dark:bg-emerald-900/40 dark:text-emerald-300'
                                                            : 'bg-slate-100 text-slate-500 dark:bg-slate-700 dark:text-slate-400'
                                                    }`}
                                                >
                                                    {p.is_active ? 'Active' : 'Inactive'}
                                                </span>
                                            </td>
                                        </tr>
                                    ))
                                )}
                            </tbody>
                        </table>
                    </div>
                )}

                {/* Dimensions Table */}
                {activeTab === 'dimensions' && (
                    <div className="scroll-x-shadow overflow-x-auto rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
                        <table className="w-full min-w-[540px] text-left text-sm">
                            <thead className="border-b border-slate-200 bg-slate-50/80 text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-400">
                                <tr>
                                    <th className="px-5 py-3">Type</th>
                                    <th className="px-4 py-3">Code</th>
                                    <th className="px-4 py-3">Name</th>
                                    <th className="px-5 py-3">Status</th>
                                </tr>
                            </thead>
                            <tbody className="divide-y divide-slate-100 dark:divide-slate-700/60">
                                {dimensionList.length === 0 ? (
                                    <tr>
                                        <td colSpan={4} className="px-5 py-10 text-center text-xs text-slate-400">
                                            No departments, locations, classes, or projects configured yet.
                                        </td>
                                    </tr>
                                ) : (
                                    dimensionList.map((d) => (
                                        <tr key={d.id} className="hover:bg-slate-50/60 dark:hover:bg-slate-700/30">
                                            <td className="px-5 py-3">
                                                <span className="inline-flex items-center gap-1 rounded-full bg-slate-100 px-2.5 py-0.5 text-[11px] font-semibold text-slate-700 capitalize dark:bg-slate-700 dark:text-slate-200">
                                                    <Building2 className="h-3 w-3" />
                                                    {d.dimension_type}
                                                </span>
                                            </td>
                                            <td className="px-4 py-3 font-mono text-xs font-semibold text-slate-700 dark:text-slate-200">
                                                {d.code}
                                            </td>
                                            <td className="px-4 py-3 font-medium text-slate-900 dark:text-white">
                                                {d.name}
                                            </td>
                                            <td className="px-5 py-3 text-xs text-emerald-700 dark:text-emerald-400">
                                                {d.is_active ? 'Active' : 'Inactive'}
                                            </td>
                                        </tr>
                                    ))
                                )}
                            </tbody>
                        </table>
                    </div>
                )}

                {/* Exchange Rates Table */}
                {activeTab === 'exchange-rates' && (
                    <div className="scroll-x-shadow overflow-x-auto rounded-xl border border-slate-200 bg-white dark:border-slate-700 dark:bg-slate-800/80">
                        <table className="w-full min-w-[560px] text-left text-sm">
                            <thead className="border-b border-slate-200 bg-slate-50/80 text-[11px] font-semibold tracking-wider text-slate-500 uppercase dark:border-slate-700 dark:bg-slate-800 dark:text-slate-400">
                                <tr>
                                    <th className="px-5 py-3">Effective Date</th>
                                    <th className="px-4 py-3">Pair</th>
                                    <th className="px-4 py-3 text-right">Rate (NUMERIC 20,8)</th>
                                    <th className="px-5 py-3">Source</th>
                                </tr>
                            </thead>
                            <tbody className="divide-y divide-slate-100 dark:divide-slate-700/60">
                                {rateList.length === 0 ? (
                                    <tr>
                                        <td colSpan={4} className="px-5 py-10 text-center text-xs text-slate-400">
                                            No FX rates recorded yet. Add a manual rate to enable foreign-currency
                                            journal conversion.
                                        </td>
                                    </tr>
                                ) : (
                                    rateList.map((r) => (
                                        <tr key={r.id} className="hover:bg-slate-50/60 dark:hover:bg-slate-700/30">
                                            <td className="tabular-figures px-5 py-3 font-mono text-xs text-slate-600 dark:text-slate-300">
                                                {r.effective_date}
                                            </td>
                                            <td className="px-4 py-3 font-mono text-xs font-bold text-slate-900 dark:text-white">
                                                1 {r.from_currency} → {r.to_currency}
                                            </td>
                                            <td className="tabular-figures px-4 py-3 text-right font-mono text-sm font-semibold text-slate-900 dark:text-white">
                                                {r.rate}
                                            </td>
                                            <td className="px-5 py-3">
                                                <span className="rounded-full bg-slate-100 px-2.5 py-0.5 text-[10px] font-semibold text-slate-600 uppercase dark:bg-slate-700 dark:text-slate-300">
                                                    {r.source}
                                                </span>
                                            </td>
                                        </tr>
                                    ))
                                )}
                            </tbody>
                        </table>
                    </div>
                )}
            </div>

            {/* Add Party Modal */}
            <Modal open={partyModalOpen} onClose={() => setPartyModalOpen(false)} title="Add Party" size="md">
                <form onSubmit={(e) => void handleCreateParty(e)} className="space-y-4">
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                        <div>
                            <label htmlFor="party-name" className={labelClass}>
                                Name *
                            </label>
                            <input
                                id="party-name"
                                type="text"
                                value={partyName}
                                onChange={(e) => setPartyName(e.target.value)}
                                maxLength={160}
                                required
                                placeholder="e.g. Acme Retail Corp."
                                className={inputClass}
                            />
                        </div>
                        <div>
                            <label htmlFor="party-type" className={labelClass}>
                                Party Type *
                            </label>
                            <select
                                id="party-type"
                                value={partyType}
                                onChange={(e) => setPartyType(e.target.value as PartyType)}
                                className={inputClass}
                            >
                                {PARTY_TYPES.map((t) => (
                                    <option key={t.value} value={t.value}>
                                        {t.label}
                                    </option>
                                ))}
                            </select>
                        </div>
                    </div>
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                        <div>
                            <label htmlFor="party-tin" className={labelClass}>
                                TIN / Tax ID (BIR)
                            </label>
                            <input
                                id="party-tin"
                                type="text"
                                value={partyTaxId}
                                onChange={(e) => setPartyTaxId(e.target.value)}
                                placeholder="000-123-456-000"
                                className={`${inputClass} font-mono`}
                            />
                        </div>
                        <div>
                            <label htmlFor="party-email" className={labelClass}>
                                Email
                            </label>
                            <input
                                id="party-email"
                                type="email"
                                value={partyEmail}
                                onChange={(e) => setPartyEmail(e.target.value)}
                                className={inputClass}
                            />
                        </div>
                    </div>
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                        <div>
                            <label htmlFor="party-phone" className={labelClass}>
                                Phone
                            </label>
                            <input
                                id="party-phone"
                                type="text"
                                value={partyPhone}
                                onChange={(e) => setPartyPhone(e.target.value)}
                                className={inputClass}
                            />
                        </div>
                        <div>
                            <label htmlFor="party-address" className={labelClass}>
                                Registered Address
                            </label>
                            <input
                                id="party-address"
                                type="text"
                                value={partyAddress}
                                onChange={(e) => setPartyAddress(e.target.value)}
                                className={inputClass}
                            />
                        </div>
                    </div>
                    <div className="flex justify-end gap-2 pt-2">
                        <button
                            type="button"
                            onClick={() => setPartyModalOpen(false)}
                            className="cursor-pointer rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
                        >
                            Cancel
                        </button>
                        <button
                            type="submit"
                            disabled={isBusy || !partyName.trim()}
                            className="cursor-pointer rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:opacity-50"
                        >
                            {isBusy ? 'Saving…' : 'Save Party'}
                        </button>
                    </div>
                </form>
            </Modal>

            {/* Add Dimension Modal */}
            <Modal open={dimModalOpen} onClose={() => setDimModalOpen(false)} title="Add Dimension" size="sm">
                <form onSubmit={(e) => void handleCreateDimension(e)} className="space-y-4">
                    <div>
                        <label htmlFor="dim-type" className={labelClass}>
                            Dimension Type *
                        </label>
                        <select
                            id="dim-type"
                            value={dimType}
                            onChange={(e) => setDimType(e.target.value as DimensionType)}
                            className={inputClass}
                        >
                            {DIMENSION_TYPES.map((t) => (
                                <option key={t.value} value={t.value}>
                                    {t.label}
                                </option>
                            ))}
                        </select>
                    </div>
                    <div>
                        <label htmlFor="dim-code" className={labelClass}>
                            Code *
                        </label>
                        <input
                            id="dim-code"
                            type="text"
                            value={dimCode}
                            onChange={(e) => setDimCode(e.target.value)}
                            maxLength={32}
                            required
                            placeholder="e.g. MKT-HQ"
                            className={`${inputClass} font-mono`}
                        />
                    </div>
                    <div>
                        <label htmlFor="dim-name" className={labelClass}>
                            Name *
                        </label>
                        <input
                            id="dim-name"
                            type="text"
                            value={dimName}
                            onChange={(e) => setDimName(e.target.value)}
                            maxLength={160}
                            required
                            placeholder="e.g. Makati Headquarters"
                            className={inputClass}
                        />
                    </div>
                    <div className="flex justify-end gap-2 pt-2">
                        <button
                            type="button"
                            onClick={() => setDimModalOpen(false)}
                            className="cursor-pointer rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
                        >
                            Cancel
                        </button>
                        <button
                            type="submit"
                            disabled={isBusy || !dimCode.trim() || !dimName.trim()}
                            className="cursor-pointer rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:opacity-50"
                        >
                            {isBusy ? 'Saving…' : 'Save Dimension'}
                        </button>
                    </div>
                </form>
            </Modal>

            {/* Add Exchange Rate Modal */}
            <Modal open={rateModalOpen} onClose={() => setRateModalOpen(false)} title="Save Exchange Rate" size="sm">
                <form onSubmit={(e) => void handleUpsertRate(e)} className="space-y-4">
                    <div className="grid grid-cols-2 gap-3">
                        <div>
                            <label htmlFor="fx-from" className={labelClass}>
                                From Currency *
                            </label>
                            <select
                                id="fx-from"
                                value={fromCurrency}
                                onChange={(e) => setFromCurrency(e.target.value)}
                                className={inputClass}
                            >
                                {CURRENCY_OPTIONS.map((c) => (
                                    <option key={c.code} value={c.code}>
                                        {c.code}
                                    </option>
                                ))}
                            </select>
                        </div>
                        <div>
                            <label htmlFor="fx-to" className={labelClass}>
                                To Currency *
                            </label>
                            <select
                                id="fx-to"
                                value={toCurrency}
                                onChange={(e) => setToCurrency(e.target.value)}
                                className={inputClass}
                            >
                                {CURRENCY_OPTIONS.map((c) => (
                                    <option key={c.code} value={c.code}>
                                        {c.code}
                                    </option>
                                ))}
                            </select>
                        </div>
                    </div>
                    <div>
                        <label htmlFor="fx-rate" className={labelClass}>
                            Exact Rate (1 {fromCurrency} = ? {toCurrency}) *
                        </label>
                        <input
                            id="fx-rate"
                            type="text"
                            inputMode="decimal"
                            value={rateValue}
                            onChange={(e) => setRateValue(e.target.value)}
                            placeholder="58.25000000"
                            required
                            className={`${inputClass} tabular-figures font-mono`}
                        />
                    </div>
                    <div className="grid grid-cols-2 gap-3">
                        <div>
                            <label htmlFor="fx-date" className={labelClass}>
                                Effective Date *
                            </label>
                            <input
                                id="fx-date"
                                type="date"
                                value={effectiveDate}
                                onChange={(e) => setEffectiveDate(e.target.value)}
                                required
                                className={`${inputClass} tabular-figures font-mono`}
                            />
                        </div>
                        <div>
                            <label htmlFor="fx-source" className={labelClass}>
                                Source
                            </label>
                            <select
                                id="fx-source"
                                value={rateSource}
                                onChange={(e) => setRateSource(e.target.value as 'manual' | 'api')}
                                className={inputClass}
                            >
                                <option value="manual">Manual</option>
                                <option value="api">API</option>
                            </select>
                        </div>
                    </div>
                    <div className="flex justify-end gap-2 pt-2">
                        <button
                            type="button"
                            onClick={() => setRateModalOpen(false)}
                            className="cursor-pointer rounded-lg border border-slate-200 bg-white px-4 py-2 text-sm font-semibold text-slate-700 hover:bg-slate-50 dark:border-slate-600 dark:bg-slate-700 dark:text-slate-200"
                        >
                            Cancel
                        </button>
                        <button
                            type="submit"
                            disabled={isBusy || !parseStrictRateInput(rateValue) || fromCurrency === toCurrency}
                            className="cursor-pointer rounded-lg bg-[var(--color-app-header-teal)] px-4 py-2 text-sm font-semibold text-white hover:bg-[#248f82] disabled:opacity-50"
                        >
                            {isBusy ? 'Saving…' : 'Save Rate'}
                        </button>
                    </div>
                </form>
            </Modal>
        </AppLayout>
    );
}
