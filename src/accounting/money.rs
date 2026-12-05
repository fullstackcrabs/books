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
        let trimmed = amount.trim();
        if trimmed.is_empty() {
            return Err(laravel::Error::msg("Money amount cannot be empty"));
        }
        let parsed = Decimal::from_str(trimmed)
            .map_err(|e| laravel::Error::msg(format!("Invalid decimal amount '{amount}': {e}")))?;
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

const VALID_ISO_4217_CURRENCIES: &[&str] = &[
    "AED", "ARS", "AUD", "BDT", "BGN", "BHD", "BND", "BRL", "CAD", "CHF", "CLP", "CNY", "COP",
    "CZK", "DKK", "EGP", "EUR", "GBP", "HKD", "HUF", "IDR", "ILS", "INR", "JPY", "KES", "KRW",
    "KWD", "LKR", "MAD", "MXN", "MYR", "NGN", "NOK", "NZD", "OMR", "PEN", "PHP", "PKR", "PLN",
    "QAR", "RON", "SAR", "SEK", "SGD", "THB", "TRY", "TWD", "UAH", "USD", "UYU", "VND", "ZAR",
];

pub fn normalize_currency(code: &str) -> laravel::Result<String> {
    let normalized = code.trim().to_ascii_uppercase();
    if VALID_ISO_4217_CURRENCIES.binary_search(&normalized.as_str()).is_err() {
        return Err(laravel::Error::msg(format!(
            "Unsupported or invalid ISO-4217 currency code '{code}'"
        )));
    }
    Ok(normalized)
}
