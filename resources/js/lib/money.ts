/**
 * Exact fixed-precision money arithmetic & multi-currency formatting.
 *
 * All monetary amounts from Postgres NUMERIC(20, 8) / Rust laravel::numeric::Decimal
 * arrive as decimal strings. Arithmetic uses BigInt minor units — zero floating-point math.
 */

export interface CurrencyMeta {
    code: string;
    name: string;
    symbol: string;
    minorUnits: number;
    locale: string;
}

export const CURRENCY_MAP: Record<string, CurrencyMeta> = {
    PHP: { code: 'PHP', name: 'Philippine Peso', symbol: '₱', minorUnits: 2, locale: 'en-PH' },
    USD: { code: 'USD', name: 'US Dollar', symbol: '$', minorUnits: 2, locale: 'en-US' },
    EUR: { code: 'EUR', name: 'Euro', symbol: '€', minorUnits: 2, locale: 'en-IE' },
    GBP: { code: 'GBP', name: 'British Pound', symbol: '£', minorUnits: 2, locale: 'en-GB' },
    SGD: { code: 'SGD', name: 'Singapore Dollar', symbol: 'S$', minorUnits: 2, locale: 'en-SG' },
    JPY: { code: 'JPY', name: 'Japanese Yen', symbol: '¥', minorUnits: 0, locale: 'ja-JP' },
    AUD: { code: 'AUD', name: 'Australian Dollar', symbol: 'A$', minorUnits: 2, locale: 'en-AU' },
    CAD: { code: 'CAD', name: 'Canadian Dollar', symbol: 'CA$', minorUnits: 2, locale: 'en-CA' },
    HKD: { code: 'HKD', name: 'Hong Kong Dollar', symbol: 'HK$', minorUnits: 2, locale: 'en-HK' },
    MYR: { code: 'MYR', name: 'Malaysian Ringgit', symbol: 'RM', minorUnits: 2, locale: 'ms-MY' },
};

export function getCurrencyMeta(currencyCode: string): CurrencyMeta {
    const code = currencyCode.toUpperCase();
    return (
        CURRENCY_MAP[code] ?? {
            code,
            name: code,
            symbol: `${code} `,
            minorUnits: 2,
            locale: 'en-US',
        }
    );
}

/**
 * Parse a decimal string into exact BigInt minor units using half-up rounding
 * at `minorUnits` decimal places. Rejects invalid syntax without using floats.
 */
export function moneyToMinorUnits(value: string, minorUnits = 2, field = 'amount'): bigint {
    const normalized = value.trim().replace(/,/g, '');
    if (normalized === '' || normalized === '-') {
        return 0n;
    }
    if (!/^-?\d+(?:\.\d+)?$/.test(normalized)) {
        throw new Error(`${field} must be a valid monetary amount`);
    }

    const negative = normalized.startsWith('-');
    const unsigned = negative ? normalized.slice(1) : normalized;
    const [wholePart, fractionPart = ''] = unsigned.split('.');

    const scale = 10n ** BigInt(minorUnits);
    const whole = BigInt(wholePart);

    let minor: bigint;
    if (minorUnits === 0) {
        minor = whole;
        const nextDigit = fractionPart[0] ?? '0';
        if (nextDigit >= '5') {
            minor += 1n;
        }
    } else {
        const padded = fractionPart.padEnd(minorUnits + 1, '0');
        const kept = BigInt(padded.slice(0, minorUnits));
        const roundDigit = padded[minorUnits];
        minor = whole * scale + kept;
        if (roundDigit >= '5') {
            minor += 1n;
        }
    }

    return negative && minor !== 0n ? -minor : minor;
}

/**
 * Format exact BigInt minor units back into a canonical decimal string (e.g. "1250.50").
 */
export function minorUnitsToMoney(minor: bigint, minorUnits = 2): string {
    const negative = minor < 0n;
    const abs = negative ? -minor : minor;
    const sign = negative ? '-' : '';

    if (minorUnits === 0) {
        return `${sign}${abs.toString()}`;
    }

    const scale = 10n ** BigInt(minorUnits);
    const whole = abs / scale;
    const frac = (abs % scale).toString().padStart(minorUnits, '0');
    return `${sign}${whole.toString()}.${frac}`;
}

export function addMoney(a: string, b: string, minorUnits = 2): string {
    const sum = moneyToMinorUnits(a, minorUnits) + moneyToMinorUnits(b, minorUnits);
    return minorUnitsToMoney(sum, minorUnits);
}

export function subtractMoney(a: string, b: string, minorUnits = 2): string {
    const diff = moneyToMinorUnits(a, minorUnits) - moneyToMinorUnits(b, minorUnits);
    return minorUnitsToMoney(diff, minorUnits);
}

export function sumMoney(values: readonly string[], minorUnits = 2): string {
    let total = 0n;
    for (const v of values) {
        total += moneyToMinorUnits(v, minorUnits);
    }
    return minorUnitsToMoney(total, minorUnits);
}

export function isBalanced(debits: readonly string[], credits: readonly string[], minorUnits = 2): boolean {
    let debitTotal = 0n;
    for (const d of debits) {
        const val = moneyToMinorUnits(d, minorUnits);
        if (val < 0n) return false;
        debitTotal += val;
    }
    let creditTotal = 0n;
    for (const c of credits) {
        const val = moneyToMinorUnits(c, minorUnits);
        if (val < 0n) return false;
        creditTotal += val;
    }
    return debitTotal > 0n && debitTotal === creditTotal;
}

/**
 * Convert an amount in a foreign currency to functional currency using an exact
 * decimal exchange rate string (NUMERIC(20, 8)), zero floating-point math.
 */
export function convertWithRate(amount: string, exchangeRate: string, targetMinorUnits = 2): string {
    const RATE_SCALE = 8;
    const amountScaled = moneyToMinorUnits(amount, RATE_SCALE, 'foreign amount');
    const rateScaled = moneyToMinorUnits(exchangeRate, RATE_SCALE, 'exchange rate');
    const product = amountScaled * rateScaled;
    const shift = 2 * RATE_SCALE - targetMinorUnits;

    let rounded: bigint;
    if (shift >= 0) {
        const divisor = 10n ** BigInt(shift);
        const half = divisor / 2n;
        rounded = product >= 0n ? (product + half) / divisor : (product - half) / divisor;
    } else {
        rounded = product * 10n ** BigInt(-shift);
    }

    return minorUnitsToMoney(rounded, targetMinorUnits);
}

function addThousandsSeparators(integerDigits: string): string {
    return integerDigits.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
}

/**
 * Format a decimal string for display in the specified currency without converting to float.
 */
export function formatMoney(
    amount: string | null | undefined,
    currencyCode = 'PHP',
    options?: { showCode?: boolean; accountingNegative?: boolean },
): string {
    const meta = getCurrencyMeta(currencyCode);
    const minor = moneyToMinorUnits(amount ?? '0', meta.minorUnits);
    const negative = minor < 0n;
    const absStr = minorUnitsToMoney(negative ? -minor : minor, meta.minorUnits);
    const [whole, frac] = absStr.split('.');
    const grouped = addThousandsSeparators(whole);
    const numberPart = frac !== undefined ? `${grouped}.${frac}` : grouped;
    const prefix = options?.showCode ? `${meta.code} ` : meta.symbol;

    if (negative) {
        if (options?.accountingNegative) {
            return `(${prefix}${numberPart})`;
        }
        return `-${prefix}${numberPart}`;
    }
    return `${prefix}${numberPart}`;
}
