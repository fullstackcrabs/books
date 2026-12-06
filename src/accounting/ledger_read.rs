use std::collections::{HashMap, HashSet};

use laravel::db::{self, FromRow};
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use serde::Serialize;

use crate::accounting::{is_debit_normal_type, mtd_range_in_timezone, parse_strict_decimal};
use crate::models::{Account, Dimension, Party};

pub const DEFAULT_GROUP_LIMIT: usize = 25;
pub const MAX_GROUP_LIMIT: usize = 200;

#[derive(Debug, Clone, Default)]
pub struct LedgerQueryFilter {
    pub account_id: Option<Uuid>,
    pub date_from: Option<Date>,
    pub date_to: Option<Date>,
    pub q: Option<String>,
    pub types: Vec<String>,
    pub statuses: Vec<String>,
    pub sources: Vec<String>,
    pub matched: Vec<String>,
    pub amount_min: Option<Decimal>,
    pub amount_max: Option<Decimal>,
    pub party_ids: Vec<Uuid>,
    pub department_ids: Vec<Uuid>,
    pub location_ids: Vec<Uuid>,
    pub account_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgerDateRange {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountBalanceSummary {
    pub balance: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgerRowItem {
    pub id: Uuid,
    pub line_id: Option<Uuid>,
    pub entry_number: String,
    pub reference: Option<String>,
    pub entry_date: String,
    pub transaction_type: String,
    pub description: String,
    pub status: String,
    pub source: String,
    pub is_matched: bool,
    pub line_count: usize,
    pub party_id: Option<Uuid>,
    pub party_name: Option<String>,
    pub category_account_id: Option<Uuid>,
    pub category_name: Option<String>,
    pub department_id: Option<Uuid>,
    pub department_name: Option<String>,
    pub location_id: Option<Uuid>,
    pub location_name: Option<String>,
    pub created_by_name: Option<String>,
    pub created_by_initials: Option<String>,
    pub debit: String,
    pub credit: String,
    pub foreign_debit: Option<String>,
    pub foreign_credit: Option<String>,
    pub running_balance: Option<String>,
    pub currency_code: String,
    pub functional_total_debit: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountGroupItem {
    pub account_id: Uuid,
    pub account_name: String,
    pub account_number: Option<String>,
    pub account_type: String,
    pub account_subtype: Option<String>,
    pub parent_path: Vec<String>,
    pub balance: String,
    pub transaction_count: usize,
    pub transactions: Vec<LedgerRowItem>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgerReadResult {
    pub date_range: LedgerDateRange,
    pub account_balances: HashMap<Uuid, AccountBalanceSummary>,
    pub rows: Vec<LedgerRowItem>,
    pub opening_balance: Option<String>,
    pub groups: Vec<AccountGroupItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupedPageResult {
    pub transactions: Vec<LedgerRowItem>,
    pub has_more: bool,
}

#[derive(Debug, Clone, FromRow)]
struct LedgerHeaderRow {
    id: Uuid,
    entry_number: String,
    entry_date: Date,
    transaction_type: String,
    status: String,
    source: String,
    description: String,
    reference: Option<String>,
    currency_code: String,
    party_id: Option<Uuid>,
    reverses_journal_id: Option<Uuid>,
    created_by_name: Option<String>,
    created_at: Timestamp,
}

#[derive(Debug, Clone, FromRow)]
struct LedgerLineRow {
    id: Uuid,
    journal_header_id: Uuid,
    account_id: Uuid,
    description: Option<String>,
    debit: Decimal,
    credit: Decimal,
    foreign_debit: Decimal,
    foreign_credit: Decimal,
    party_id: Option<Uuid>,
    dimension_id: Option<Uuid>,
    location_dimension_id: Option<Uuid>,
    is_matched: bool,
}

#[derive(Debug, Clone, FromRow)]
struct AccountBalanceRow {
    account_id: Uuid,
    total_debit: Decimal,
    total_credit: Decimal,
}

pub fn default_workspace_month_range(timezone: &str) -> (Date, Date) {
    let (month_start, _) = mtd_range_in_timezone(Timestamp::now(), timezone);
    let days_in_month = month_start.days_in_month();
    let month_end = Date::new(month_start.year(), month_start.month(), days_in_month).unwrap_or(month_start);
    (month_start, month_end)
}

pub fn parse_csv_strings(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn parse_csv_uuids(raw: Option<&str>) -> laravel::Result<Vec<Uuid>> {
    let mut out = Vec::new();
    for part in raw.unwrap_or_default().split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let id = Uuid::parse_str(trimmed)
            .map_err(|_| laravel::Error::msg(format!("Invalid UUID filter value: {trimmed}")))?;
        out.push(id);
    }
    Ok(out)
}

pub fn parse_optional_date(raw: Option<&str>, field: &str) -> laravel::Result<Option<Date>> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let parsed: Date = val
        .parse()
        .map_err(|_| laravel::Error::msg(format!("Invalid {field} date '{val}'; expected YYYY-MM-DD")))?;
    Ok(Some(parsed))
}

pub fn parse_optional_decimal(raw: Option<&str>, field: &str) -> laravel::Result<Option<Decimal>> {
    let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let dec = parse_strict_decimal(val).map_err(|_| laravel::Error::msg(format!("Invalid {field} decimal '{val}'")))?;
    Ok(Some(dec))
}

fn initials_for_name(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().filter(|p| !p.is_empty()).collect();
    match parts.len() {
        0 => String::new(),
        1 => parts[0].chars().take(2).collect::<String>().to_ascii_uppercase(),
        _ => {
            let first = parts[0].chars().next().unwrap_or_default();
            let last = parts[parts.len() - 1].chars().next().unwrap_or_default();
            format!("{first}{last}").to_ascii_uppercase()
        }
    }
}

fn format_money(d: &Decimal) -> String {
    let norm = d.normalized();
    let s = norm.to_string();
    match s.split_once('.') {
        None => format!("{s}.00"),
        Some((_, frac)) if frac.len() == 1 => format!("{s}0"),
        Some(_) => s,
    }
}

fn signed_balance(account_type: &str, debit: &Decimal, credit: &Decimal) -> Decimal {
    if is_debit_normal_type(account_type) {
        debit.clone() - credit.clone()
    } else {
        credit.clone() - debit.clone()
    }
}

fn resolve_effective_source(header: &LedgerHeaderRow, any_line_matched: bool) -> String {
    if header.source != "manual" {
        return header.source.clone();
    }
    if header.reverses_journal_id.is_some() {
        return "system".to_string();
    }
    if any_line_matched {
        return "reconciliation".to_string();
    }
    "manual".to_string()
}

fn resolve_line_dimensions<'a>(
    line: &LedgerLineRow,
    dimensions_by_id: &'a HashMap<Uuid, &'a Dimension>,
) -> (Option<Uuid>, Option<String>, Option<Uuid>, Option<String>) {
    let mut dept_id = None;
    let mut dept_name = None;
    let mut loc_id = None;
    let mut loc_name = None;

    if let Some(dim_id) = line.dimension_id
        && let Some(dim) = dimensions_by_id.get(&dim_id)
    {
        if dim.dimension_type == "location" {
            loc_id = Some(dim.id);
            loc_name = Some(dim.name.clone());
        } else if dim.dimension_type == "department" {
            dept_id = Some(dim.id);
            dept_name = Some(dim.name.clone());
        }
    }
    if let Some(loc_dim_id) = line.location_dimension_id
        && let Some(dim) = dimensions_by_id.get(&loc_dim_id)
    {
        loc_id = Some(dim.id);
        loc_name = Some(dim.name.clone());
    }

    (dept_id, dept_name, loc_id, loc_name)
}

fn build_parent_path(account: &Account, accounts_by_id: &HashMap<Uuid, &Account>) -> Vec<String> {
    let mut path = Vec::new();
    let mut cursor = account.parent_id;
    let mut seen = HashSet::new();
    while let Some(pid) = cursor {
        if !seen.insert(pid) {
            break;
        }
        let Some(parent) = accounts_by_id.get(&pid) else {
            break;
        };
        path.push(parent.name.clone());
        cursor = parent.parent_id;
    }
    path.reverse();
    path
}

fn counter_account_for_line<'a>(
    line: &LedgerLineRow,
    all_journal_lines: &[LedgerLineRow],
    accounts_by_id: &'a HashMap<Uuid, &'a Account>,
) -> (Option<Uuid>, Option<String>) {
    let other_accounts: Vec<Uuid> = all_journal_lines
        .iter()
        .filter(|l| l.id != line.id && l.account_id != line.account_id)
        .map(|l| l.account_id)
        .collect();
    let unique: HashSet<Uuid> = other_accounts.iter().copied().collect();
    if unique.len() == 1
        && let Some(&other_id) = other_accounts.first()
        && let Some(acct) = accounts_by_id.get(&other_id)
    {
        return (Some(acct.id), Some(acct.name.clone()));
    }
    if unique.len() > 1 {
        return (None, Some(format!("Split ({} accounts)", unique.len())));
    }
    if let Some(acct) = accounts_by_id.get(&line.account_id) {
        return (Some(acct.id), Some(acct.name.clone()));
    }
    (None, None)
}

pub struct LedgerReadContext<'a> {
    pub workspace_id: Uuid,
    pub timezone: &'a str,
    pub functional_currency: &'a str,
    pub accounts: &'a [Account],
    pub parties: &'a [Party],
    pub dimensions: &'a [Dimension],
}

pub struct LedgerReadService;

impl LedgerReadService {
    pub async fn query(ctx: &LedgerReadContext<'_>, filter: &LedgerQueryFilter) -> laravel::Result<LedgerReadResult> {
        Self::query_with_limit(ctx, filter, Some(DEFAULT_GROUP_LIMIT)).await
    }

    pub async fn query_with_limit(
        ctx: &LedgerReadContext<'_>,
        filter: &LedgerQueryFilter,
        group_limit: Option<usize>,
    ) -> laravel::Result<LedgerReadResult> {
        let ws_id = ctx.workspace_id;
        let timezone = ctx.timezone;
        let functional_currency = ctx.functional_currency;
        let accounts = ctx.accounts;
        let parties = ctx.parties;
        let dimensions = ctx.dimensions;
        let (default_from, default_to) = default_workspace_month_range(timezone);
        let (date_from, date_to) = match (filter.date_from, filter.date_to) {
            (Some(f), Some(t)) => (f, t),
            (Some(f), None) => (f, default_to.max(f)),
            (None, Some(t)) => (default_from.min(t), t),
            (None, None) => (default_from, default_to),
        };
        if date_from > date_to {
            return Err(laravel::Error::msg("date_from must be on or before date_to"));
        }

        let accounts_by_id: HashMap<Uuid, &Account> = accounts.iter().map(|a| (a.id, a)).collect();
        let parties_by_id: HashMap<Uuid, &Party> = parties.iter().map(|p| (p.id, p)).collect();
        let dimensions_by_id: HashMap<Uuid, &Dimension> = dimensions.iter().map(|d| (d.id, d)).collect();

        // 1. Per-account ending balances as of date_to (all posted entries <= date_to)
        let balance_rows: Vec<AccountBalanceRow> = db::query!(
            "SELECT jl.account_id,
                    COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM journal_lines jl
             JOIN journal_headers jh ON jh.id = jl.journal_header_id
             WHERE jl.workspace_id = {ws_id}
               AND jh.workspace_id = {ws_id}
               AND jh.status = 'posted'
               AND jh.entry_date <= {date_to}
             GROUP BY jl.account_id"
        )
        .select_as()
        .await?;

        let mut ending_balance_by_account: HashMap<Uuid, Decimal> = HashMap::new();
        for row in balance_rows {
            if let Some(acct) = accounts_by_id.get(&row.account_id) {
                ending_balance_by_account.insert(
                    row.account_id,
                    signed_balance(&acct.account_type, &row.total_debit, &row.total_credit),
                );
            }
        }

        // 2. Load journal headers & lines in [date_from, date_to]
        let headers: Vec<LedgerHeaderRow> = db::query!(
            "SELECT jh.id, jh.entry_number, jh.entry_date, jh.transaction_type, jh.status,
                    jh.source, jh.description, jh.reference, jh.currency_code, jh.party_id,
                    jh.reverses_journal_id, u.name AS created_by_name, jh.created_at
             FROM journal_headers jh
             LEFT JOIN users u ON u.id = jh.created_by
             WHERE jh.workspace_id = {ws_id}
               AND jh.entry_date >= {date_from}
               AND jh.entry_date <= {date_to}
             ORDER BY jh.entry_date DESC, jh.created_at DESC, jh.id DESC"
        )
        .select_as()
        .await?;

        let all_lines: Vec<LedgerLineRow> = db::query!(
            "SELECT jl.id, jl.journal_header_id, jl.account_id, jl.description,
                    jl.debit, jl.credit, jl.foreign_debit, jl.foreign_credit,
                    jl.party_id, jl.dimension_id, jl.location_dimension_id,
                    EXISTS (
                        SELECT 1 FROM reconciliation_matches rm
                        WHERE rm.workspace_id = {ws_id}
                          AND rm.journal_line_id = jl.id
                    ) AS is_matched
             FROM journal_lines jl
             JOIN journal_headers jh ON jh.id = jl.journal_header_id
             WHERE jl.workspace_id = {ws_id}
               AND jh.workspace_id = {ws_id}
               AND jh.entry_date >= {date_from}
               AND jh.entry_date <= {date_to}
             ORDER BY jl.line_number ASC"
        )
        .select_as()
        .await?;

        let mut lines_by_header: HashMap<Uuid, Vec<LedgerLineRow>> = HashMap::new();
        for line in all_lines {
            lines_by_header.entry(line.journal_header_id).or_default().push(line);
        }

        // 3. Build filtered account-scoped rows
        let q_lower = filter
            .q
            .as_deref()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        let account_filter_set: HashSet<Uuid> = filter.account_ids.iter().copied().collect();
        let party_filter_set: HashSet<Uuid> = filter.party_ids.iter().copied().collect();
        let dept_filter_set: HashSet<Uuid> = filter.department_ids.iter().copied().collect();
        let loc_filter_set: HashSet<Uuid> = filter.location_ids.iter().copied().collect();

        let mut rows_by_account: HashMap<Uuid, Vec<(Date, Timestamp, LedgerRowItem)>> = HashMap::new();
        let mut count_by_account: HashMap<Uuid, usize> = HashMap::new();

        for header in &headers {
            if !filter.types.is_empty() && !filter.types.iter().any(|t| t == &header.transaction_type) {
                continue;
            }
            if !filter.statuses.is_empty() && !filter.statuses.iter().any(|s| s == &header.status) {
                continue;
            }

            let Some(jlines) = lines_by_header.get(&header.id) else {
                continue;
            };
            let any_line_matched = jlines.iter().any(|l| l.is_matched);
            let effective_source = resolve_effective_source(header, any_line_matched);

            if !filter.sources.is_empty() && !filter.sources.iter().any(|s| s == &effective_source) {
                continue;
            }

            let func_total_debit = jlines.iter().fold(Decimal::from(0), |acc, l| acc + l.debit.clone());
            let created_by_initials = header.created_by_name.as_deref().map(initials_for_name);

            for line in jlines {
                if !account_filter_set.is_empty() && !account_filter_set.contains(&line.account_id) {
                    continue;
                }

                // Matched filter
                if !filter.matched.is_empty() {
                    let want_matched = filter.matched.iter().any(|m| m == "matched");
                    let want_unmatched = filter.matched.iter().any(|m| m == "unmatched");
                    let line_matched = line.is_matched || any_line_matched;
                    if want_matched && !want_unmatched && !line_matched {
                        continue;
                    }
                    if want_unmatched && !want_matched && line_matched {
                        continue;
                    }
                }

                // Party resolution & filter
                let eff_party_id = line.party_id.or(header.party_id);
                let eff_party_name = eff_party_id
                    .and_then(|pid| parties_by_id.get(&pid))
                    .map(|p| p.name.clone());
                if !party_filter_set.is_empty() && !eff_party_id.is_some_and(|pid| party_filter_set.contains(&pid)) {
                    continue;
                }

                // Department / Location resolution & filter
                let (dept_id, dept_name, loc_id, loc_name) = resolve_line_dimensions(line, &dimensions_by_id);
                if !dept_filter_set.is_empty() && !dept_id.is_some_and(|id| dept_filter_set.contains(&id)) {
                    continue;
                }
                if !loc_filter_set.is_empty() && !loc_id.is_some_and(|id| loc_filter_set.contains(&id)) {
                    continue;
                }

                // Amount filter (exact Decimal on functional line magnitude = max(line.debit, line.credit))
                let is_foreign_entry = !header.currency_code.eq_ignore_ascii_case(functional_currency);
                let line_amount = if line.debit >= line.credit {
                    line.debit.clone()
                } else {
                    line.credit.clone()
                };
                if let Some(min_a) = &filter.amount_min
                    && &line_amount < min_a
                {
                    continue;
                }
                if let Some(max_a) = &filter.amount_max
                    && &line_amount > max_a
                {
                    continue;
                }

                let (cat_id, cat_name) = counter_account_for_line(line, jlines, &accounts_by_id);
                let line_acct = accounts_by_id.get(&line.account_id);
                let cat_acct = cat_id.and_then(|id| accounts_by_id.get(&id));

                // Search query q across entry_number, description, reference, party_name, line description, account & category name/number
                if let Some(ref needle) = q_lower {
                    let matches_q = header.entry_number.to_lowercase().contains(needle)
                        || header.description.to_lowercase().contains(needle)
                        || header
                            .reference
                            .as_deref()
                            .is_some_and(|r| r.to_lowercase().contains(needle))
                        || eff_party_name
                            .as_deref()
                            .is_some_and(|p| p.to_lowercase().contains(needle))
                        || line
                            .description
                            .as_deref()
                            .is_some_and(|d| d.to_lowercase().contains(needle))
                        || line_acct.is_some_and(|a| {
                            a.name.to_lowercase().contains(needle) || a.account_number.to_lowercase().contains(needle)
                        })
                        || cat_acct.is_some_and(|a| a.account_number.to_lowercase().contains(needle))
                        || cat_name.as_deref().is_some_and(|c| c.to_lowercase().contains(needle));
                    if !matches_q {
                        continue;
                    }
                }

                *count_by_account.entry(line.account_id).or_insert(0) += 1;
                if filter.account_id.is_some_and(|target| line.account_id != target) {
                    continue;
                }
                rows_by_account.entry(line.account_id).or_default().push((
                    header.entry_date,
                    header.created_at,
                    LedgerRowItem {
                        id: header.id,
                        line_id: Some(line.id),
                        entry_number: header.entry_number.clone(),
                        reference: header.reference.clone(),
                        entry_date: header.entry_date.to_string(),
                        transaction_type: header.transaction_type.clone(),
                        description: header.description.clone(),
                        status: header.status.clone(),
                        source: effective_source.clone(),
                        is_matched: line.is_matched || any_line_matched,
                        line_count: jlines.len(),
                        party_id: eff_party_id,
                        party_name: eff_party_name,
                        category_account_id: cat_id,
                        category_name: cat_name,
                        department_id: dept_id,
                        department_name: dept_name,
                        location_id: loc_id,
                        location_name: loc_name,
                        created_by_name: header.created_by_name.clone(),
                        created_by_initials: created_by_initials.clone(),
                        debit: format_money(&line.debit),
                        credit: format_money(&line.credit),
                        foreign_debit: (is_foreign_entry && line.foreign_debit > Decimal::from(0))
                            .then(|| format_money(&line.foreign_debit)),
                        foreign_credit: (is_foreign_entry && line.foreign_credit > Decimal::from(0))
                            .then(|| format_money(&line.foreign_credit)),
                        running_balance: None,
                        currency_code: header.currency_code.clone(),
                        functional_total_debit: Some(format_money(&func_total_debit)),
                    },
                ));
            }
        }

        // 4. Build account_balances map for all active accounts
        let mut account_balances: HashMap<Uuid, AccountBalanceSummary> = HashMap::new();
        for acct in accounts {
            let bal = ending_balance_by_account
                .get(&acct.id)
                .cloned()
                .unwrap_or_else(|| Decimal::from(0));
            let count = count_by_account.get(&acct.id).copied().unwrap_or(0);
            account_balances.insert(
                acct.id,
                AccountBalanceSummary {
                    balance: format_money(&bal),
                    count,
                },
            );
        }

        // 5. Single-account flat view (with exact opening_balance & ASC-computed running_balance) vs grouped view
        if let Some(target_acct_id) = filter.account_id {
            let acct_type = accounts_by_id
                .get(&target_acct_id)
                .map(|a| a.account_type.as_str())
                .unwrap_or("asset");

            let opening_row: Option<AccountBalanceRow> = db::query!(
                "SELECT jl.account_id,
                        COALESCE(SUM(jl.debit), 0) AS total_debit,
                        COALESCE(SUM(jl.credit), 0) AS total_credit
                 FROM journal_lines jl
                 JOIN journal_headers jh ON jh.id = jl.journal_header_id
                 WHERE jl.workspace_id = {ws_id}
                   AND jh.workspace_id = {ws_id}
                   AND jl.account_id = {target_acct_id}
                   AND jh.status = 'posted'
                   AND jh.entry_date < {date_from}
                 GROUP BY jl.account_id"
            )
            .select_as()
            .await?
            .into_iter()
            .next();

            let opening_dec = opening_row
                .as_ref()
                .map(|r| signed_balance(acct_type, &r.total_debit, &r.total_credit))
                .unwrap_or_else(|| Decimal::from(0));

            // Compute true chronological running_balance across ALL lines for target_acct_id in
            // [date_from, date_to] starting from opening_dec BEFORE applying non-date row filters.
            let mut full_timeline: Vec<(Date, Timestamp, Uuid, Uuid, bool, &Decimal, &Decimal)> = Vec::new();
            for header in &headers {
                if let Some(jlines) = lines_by_header.get(&header.id) {
                    let is_posted = header.status == "posted";
                    for line in jlines {
                        if line.account_id == target_acct_id {
                            full_timeline.push((
                                header.entry_date,
                                header.created_at,
                                header.id,
                                line.id,
                                is_posted,
                                &line.debit,
                                &line.credit,
                            ));
                        }
                    }
                }
            }
            full_timeline.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| a.3.cmp(&b.3))
            });

            let mut running = opening_dec.clone();
            let mut running_balance_by_line: HashMap<Uuid, String> = HashMap::with_capacity(full_timeline.len());
            for (_, _, _, line_id, is_posted, debit, credit) in full_timeline {
                if is_posted {
                    running += signed_balance(acct_type, debit, credit);
                }
                running_balance_by_line.insert(line_id, format_money(&running));
            }

            let mut acct_rows = rows_by_account.remove(&target_acct_id).unwrap_or_default();
            for (_, _, row) in &mut acct_rows {
                row.running_balance = row.line_id.and_then(|lid| running_balance_by_line.get(&lid).cloned());
            }
            // Present in DESC display order (newest first)
            acct_rows.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| b.2.id.cmp(&a.2.id))
                    .then_with(|| b.2.line_id.cmp(&a.2.line_id))
            });

            let rows: Vec<LedgerRowItem> = acct_rows.into_iter().map(|(_, _, r)| r).collect();
            return Ok(LedgerReadResult {
                date_range: LedgerDateRange {
                    from: date_from.to_string(),
                    to: date_to.to_string(),
                },
                account_balances,
                rows,
                opening_balance: Some(format_money(&opening_dec)),
                groups: Vec::new(),
            });
        }

        // Grouped view (one group per account with >= 1 matching line, sorted by account_number)
        let mut sorted_accounts: Vec<&Account> = accounts.iter().collect();
        sorted_accounts.sort_by(|a, b| {
            a.account_number
                .cmp(&b.account_number)
                .then_with(|| a.name.cmp(&b.name))
        });

        let mut groups = Vec::new();
        for acct in sorted_accounts {
            let Some(mut acct_rows) = rows_by_account.remove(&acct.id) else {
                continue;
            };
            if acct_rows.is_empty() {
                continue;
            }
            acct_rows.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| b.2.id.cmp(&a.2.id))
                    .then_with(|| b.2.line_id.cmp(&a.2.line_id))
            });
            let total_count = acct_rows.len();
            let has_more = group_limit.is_some_and(|lim| total_count > lim);
            let transactions: Vec<LedgerRowItem> = match group_limit {
                Some(lim) => acct_rows.into_iter().take(lim).map(|(_, _, r)| r).collect(),
                None => acct_rows.into_iter().map(|(_, _, r)| r).collect(),
            };
            let bal = ending_balance_by_account
                .get(&acct.id)
                .cloned()
                .unwrap_or_else(|| Decimal::from(0));

            groups.push(AccountGroupItem {
                account_id: acct.id,
                account_name: acct.name.clone(),
                account_number: Some(acct.account_number.clone()),
                account_type: acct.account_type.clone(),
                account_subtype: acct.subtype.clone(),
                parent_path: build_parent_path(acct, &accounts_by_id),
                balance: format_money(&bal),
                transaction_count: total_count,
                transactions,
                has_more,
            });
        }

        Ok(LedgerReadResult {
            date_range: LedgerDateRange {
                from: date_from.to_string(),
                to: date_to.to_string(),
            },
            account_balances,
            rows: Vec::new(),
            opening_balance: None,
            groups,
        })
    }

    pub async fn grouped_page(
        ctx: &LedgerReadContext<'_>,
        account_id: Uuid,
        base_filter: &LedgerQueryFilter,
        offset: usize,
        limit: usize,
    ) -> laravel::Result<GroupedPageResult> {
        let clamped_limit = limit.clamp(1, MAX_GROUP_LIMIT);
        let mut scoped = base_filter.clone();
        scoped.account_id = Some(account_id);
        let res = Self::query(ctx, &scoped).await?;
        let total = res.rows.len();
        let page: Vec<LedgerRowItem> = res.rows.into_iter().skip(offset).take(clamped_limit).collect();
        let has_more = offset.saturating_add(page.len()) < total;
        Ok(GroupedPageResult {
            transactions: page,
            has_more,
        })
    }
}
