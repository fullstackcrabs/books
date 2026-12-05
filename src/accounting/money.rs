use std::fmt;
use std::str::FromStr;

use laravel::numeric::Decimal;
use serde::{Deserialize, Serialize};

pub const MONEY_SCALE: i64 = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Money {
    amount: Decimal,
    currency: String,
}

impl Money {
    pub fn new(amount: Decimal, currency: impl Into<String>) -> laravel::Result<Self> {
        let currency = normalize_currency(&currency.into())?;
        Ok(Self {
            amount: amount.round(MONEY_SCALE),
            currency,
        })
    }

    pub fn zero(currency: impl Into<String>) -> laravel::Result<Self> {
        let zero = Decimal::from_str("0").map_err(|e| laravel::Error::msg(e.to_string()))?;
        Self::new(zero, currency)
    }

    pub fn parse(amount: &str, currency: impl Into<String>) -> laravel::Result<Self> {
        let parsed = parse_strict_decimal(amount)?;
        Self::new(parsed, currency)
    }

    pub fn amount(&self) -> &Decimal {
        &self.amount
    }

    pub fn currency(&self) -> &str {
        &self.currency
    }

    pub fn is_zero(&self) -> bool {
        self.amount == Decimal::from(0_i64)
    }

    pub fn is_positive(&self) -> bool {
        self.amount > Decimal::from(0_i64)
    }

    pub fn is_negative(&self) -> bool {
        self.amount < Decimal::from(0_i64)
    }

    pub fn checked_add(&self, other: &Self) -> laravel::Result<Self> {
        self.ensure_same_currency(other)?;
        Ok(Self {
            amount: (&self.amount + &other.amount).round(MONEY_SCALE),
            currency: self.currency.clone(),
        })
    }

    pub fn checked_sub(&self, other: &Self) -> laravel::Result<Self> {
        self.ensure_same_currency(other)?;
        Ok(Self {
            amount: (&self.amount - &other.amount).round(MONEY_SCALE),
            currency: self.currency.clone(),
        })
    }

    pub fn convert(&self, rate: &Decimal, target_currency: impl Into<String>) -> laravel::Result<Self> {
        if *rate <= Decimal::from(0_i64) {
            return Err(laravel::Error::msg("Exchange rate must be positive"));
        }
        let target = normalize_currency(&target_currency.into())?;
        let converted = (&self.amount * rate).round(MONEY_SCALE);
        Ok(Self {
            amount: converted,
            currency: target,
        })
    }

    fn ensure_same_currency(&self, other: &Self) -> laravel::Result<()> {
        if self.currency != other.currency {
            return Err(laravel::Error::msg(format!(
                "Currency mismatch: {} vs {}",
                self.currency, other.currency
            )));
        }
        Ok(())
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.currency, self.amount)
    }
}

// Complete sorted list of active ISO 4217 currency codes.
const VALID_ISO_4217_CURRENCIES: &[&str] = &[
    "AED", "AFN", "ALL", "AMD", "AOA", "ARS", "AUD", "AWG", "AZN", "BAM", "BBD", "BDT", "BGN", "BHD", "BIF", "BMD",
    "BND", "BOB", "BRL", "BSD", "BTN", "BWP", "BYN", "BZD", "CAD", "CDF", "CHF", "CLP", "CNY", "COP", "CRC", "CUP",
    "CVE", "CZK", "DJF", "DKK", "DOP", "DZD", "EGP", "ERN", "ETB", "EUR", "FJD", "FKP", "GBP", "GEL", "GHS", "GIP",
    "GMD", "GNF", "GTQ", "GYD", "HKD", "HNL", "HTG", "HUF", "IDR", "ILS", "INR", "IQD", "IRR", "ISK", "JMD", "JOD",
    "JPY", "KES", "KGS", "KHR", "KMF", "KPW", "KRW", "KWD", "KYD", "KZT", "LAK", "LBP", "LKR", "LRD", "LSL", "LYD",
    "MAD", "MDL", "MGA", "MKD", "MMK", "MNT", "MOP", "MRU", "MUR", "MVR", "MWK", "MXN", "MYR", "MZN", "NAD", "NGN",
    "NIO", "NOK", "NPR", "NZD", "OMR", "PAB", "PEN", "PGK", "PHP", "PKR", "PLN", "PYG", "QAR", "RON", "RSD", "RUB",
    "RWF", "SAR", "SBD", "SCR", "SDG", "SEK", "SGD", "SHP", "SLE", "SOS", "SRD", "SSP", "STN", "SYP", "SZL", "THB",
    "TJS", "TMT", "TND", "TOP", "TRY", "TTD", "TWD", "TZS", "UAH", "UGX", "USD", "UYU", "UZS", "VED", "VES", "VND",
    "VUV", "WST", "XAF", "XCD", "XCG", "XOF", "XPF", "YER", "ZAR", "ZMW", "ZWG",
];

pub fn parse_strict_decimal(raw: &str) -> laravel::Result<Decimal> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(laravel::Error::msg("Decimal amount cannot be empty"));
    }
    if trimmed.contains(['e', 'E']) {
        return Err(laravel::Error::msg(format!(
            "Scientific notation is not allowed for monetary amounts: '{raw}'"
        )));
    }
    let body = trimmed
        .strip_prefix('-')
        .or_else(|| trimmed.strip_prefix('+'))
        .unwrap_or(trimmed);
    if body.is_empty() || !body.chars().all(|c| c.is_ascii_digit() || c == '.') || body.matches('.').count() > 1 {
        return Err(laravel::Error::msg(format!("Invalid decimal amount '{raw}'")));
    }
    let parsed =
        Decimal::from_str(trimmed).map_err(|e| laravel::Error::msg(format!("Invalid decimal amount '{raw}': {e}")))?;
    Ok(parsed.round(MONEY_SCALE))
}

pub fn normalize_currency(code: &str) -> laravel::Result<String> {
    let normalized = code.trim().to_ascii_uppercase();
    if VALID_ISO_4217_CURRENCIES.binary_search(&normalized.as_str()).is_err() {
        return Err(laravel::Error::msg(format!(
            "Unsupported or invalid ISO-4217 currency code '{code}'"
        )));
    }
    Ok(normalized)
}
