use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::Date;

use crate::accounting::money::{MONEY_SCALE, Money, normalize_currency};
use crate::models::ExchangeRate;

#[derive(Debug, Clone)]
pub struct ConvertedAmount {
    pub functional: Money,
    pub exchange_rate: Decimal,
}

pub struct ExchangeRateService;

impl ExchangeRateService {
    pub async fn upsert_rate(
        workspace_id: Uuid,
        from_currency: &str,
        to_currency: &str,
        rate: Decimal,
        effective_date: Date,
        source: &str,
    ) -> laravel::Result<ExchangeRate> {
        let from = normalize_currency(from_currency)?;
        let to = normalize_currency(to_currency)?;
        if from == to {
            return Err(laravel::Error::msg("Exchange rate currencies must differ"));
        }
        if rate <= Decimal::from(0_i64) {
            return Err(laravel::Error::msg("Exchange rate must be positive"));
        }

        let id = str::uuid();
        let rounded_rate = rate.round(MONEY_SCALE);

        let record: ExchangeRate = db::query!(
            "INSERT INTO exchange_rates (
                 id, workspace_id, from_currency, to_currency, rate, effective_date, source
             )
             VALUES ({id}, {workspace_id}, {from}, {to}, {rounded_rate}, {effective_date}, {source})
             ON CONFLICT (workspace_id, from_currency, to_currency, effective_date)
             DO UPDATE SET rate = EXCLUDED.rate, source = EXCLUDED.source, updated_at = now()
             RETURNING id, workspace_id, from_currency, to_currency, rate, effective_date, source,
                       created_at, updated_at"
        )
        .insert_returning_as::<ExchangeRate>()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to upsert exchange rate"))?;

        Ok(record)
    }

    pub async fn resolve_rate(
        workspace_id: Uuid,
        from_currency: &str,
        to_currency: &str,
        as_of: Date,
    ) -> laravel::Result<Decimal> {
        let from = normalize_currency(from_currency)?;
        let to = normalize_currency(to_currency)?;

        if from == to {
            return Ok(Decimal::from(1_i64));
        }

        let direct: Option<Decimal> = db::query!(
            "SELECT rate
             FROM exchange_rates
             WHERE workspace_id = {workspace_id}
               AND from_currency = {from}
               AND to_currency = {to}
               AND effective_date <= {as_of}
             ORDER BY effective_date DESC
             LIMIT 1"
        )
        .scalar()
        .await?;

        if let Some(rate) = direct {
            return Ok(rate.round(MONEY_SCALE));
        }

        let inverse: Option<Decimal> = db::query!(
            "SELECT rate
             FROM exchange_rates
             WHERE workspace_id = {workspace_id}
               AND from_currency = {to}
               AND to_currency = {from}
               AND effective_date <= {as_of}
             ORDER BY effective_date DESC
             LIMIT 1"
        )
        .scalar()
        .await?;

        if let Some(inv_rate) = inverse {
            if inv_rate <= Decimal::from(0_i64) {
                return Err(laravel::Error::msg("Stored inverse rate is non-positive"));
            }
            return Ok((Decimal::from(1_i64) / inv_rate).round(MONEY_SCALE));
        }

        Err(laravel::Error::msg(format!(
            "No exchange rate found for {from} -> {to} on or before {as_of}"
        )))
    }

    pub async fn convert_to_functional(
        workspace_id: Uuid,
        foreign: &Money,
        functional_currency: &str,
        as_of: Date,
    ) -> laravel::Result<ConvertedAmount> {
        let rate = Self::resolve_rate(workspace_id, foreign.currency(), functional_currency, as_of).await?;
        let functional = foreign.convert(&rate, functional_currency)?;
        Ok(ConvertedAmount {
            functional,
            exchange_rate: rate,
        })
    }
}
