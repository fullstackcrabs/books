use std::collections::{BTreeMap, HashMap, HashSet};

use laravel::db;
use laravel::numeric::Decimal;
use laravel::str::{self, Uuid};
use laravel::time::civil::{Date, Weekday};
use serde::Serialize;

use crate::accounting::reconciliation_smart::{date_diff_days, last_day_of_month};
use crate::accounting::reports::date_in_timezone;
use crate::models::{Account, WorkspaceRole};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeGranularity {
    Day,
    Week,
    Month,
    Quarter,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryDateRange {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategorySummaryBucket {
    pub label: String,
    pub start: String,
    pub end: String,
    pub value: String,
    pub transaction_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategorySummary {
    pub granularity: TimeGranularity,
    pub buckets: Vec<CategorySummaryBucket>,
    pub total_amount: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryTransactionRow {
    pub id: Uuid,
    pub line_group_id: String,
    pub entry_date: String,
    pub entry_number: String,
    pub description: String,
    pub reference: Option<String>,
    pub party_name: Option<String>,
    pub category_id: Uuid,
    pub category_name: String,
    pub department_name: Option<String>,
    pub source: String,
    pub creator_name: Option<String>,
    pub creator_initials: Option<String>,
    pub total_amount: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChildCategoryStat {
    pub count: usize,
    pub balance: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChildCategoryMonthPoint {
    pub year: i32,
    pub month: u8,
    pub value: String,
    pub signed_value: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountTreeNode {
    #[serde(flatten)]
    pub account: Account,
    pub children: Vec<AccountTreeNode>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountCommentView {
    pub id: Uuid,
    pub account_id: Uuid,
    pub user_id: i64,
    pub author_name: String,
    pub author_email: String,
    pub body: String,
    pub created_at: String,
    pub updated_at: String,
}

pub fn is_debit_normal_type(account_type: &str) -> bool {
    matches!(account_type, "asset" | "cost_of_revenue" | "expense" | "other_expense")
}

pub fn signed_normal_amount(account_type: &str, debit: Decimal, credit: Decimal) -> Decimal {
    if is_debit_normal_type(account_type) {
        debit - credit
    } else {
        credit - debit
    }
}

pub fn default_category_date_range(tz_name: &str) -> (Date, Date) {
    let today = date_in_timezone(laravel::time::Timestamp::now(), tz_name);
    let from = Date::new(today.year(), 1, 1).unwrap_or(today);
    let last_day = last_day_of_month(i32::from(today.year()), today.month() as u8) as i8;
    let to = Date::new(today.year(), today.month(), last_day).unwrap_or(today);
    (from, to)
}

pub fn resolve_granularity(from: Date, to: Date) -> TimeGranularity {
    let span_days = date_diff_days(to, from);
    if span_days <= 14 {
        TimeGranularity::Day
    } else if span_days <= 90 {
        TimeGranularity::Week
    } else if span_days <= 730 {
        TimeGranularity::Month
    } else {
        TimeGranularity::Quarter
    }
}

fn weekday_short(w: Weekday) -> &'static str {
    match w {
        Weekday::Monday => "Mon",
        Weekday::Tuesday => "Tue",
        Weekday::Wednesday => "Wed",
        Weekday::Thursday => "Thu",
        Weekday::Friday => "Fri",
        Weekday::Saturday => "Sat",
        Weekday::Sunday => "Sun",
    }
}

fn month_short(month: i8) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "?",
    }
}

fn add_days(date: Date, days: i64) -> Date {
    let mut d = date;
    if days >= 0 {
        for _ in 0..days {
            if let Ok(next) = d.tomorrow() {
                d = next;
            } else {
                break;
            }
        }
    } else {
        for _ in 0..(-days) {
            if let Ok(prev) = d.yesterday() {
                d = prev;
            } else {
                break;
            }
        }
    }
    d
}

struct BucketSpec {
    label: String,
    start: Date,
    end: Date,
    value: Decimal,
    tx_ids: HashSet<Uuid>,
}

fn generate_bucket_specs(from: Date, to: Date, granularity: TimeGranularity) -> Vec<BucketSpec> {
    if from > to {
        return Vec::new();
    }

    match granularity {
        TimeGranularity::Day => {
            let mut out = Vec::new();
            let mut cursor = from;
            while cursor <= to {
                out.push(BucketSpec {
                    label: weekday_short(cursor.weekday()).to_string(),
                    start: cursor,
                    end: cursor,
                    value: Decimal::from(0),
                    tx_ids: HashSet::new(),
                });
                let Ok(next) = cursor.tomorrow() else {
                    break;
                };
                cursor = next;
            }
            out
        }
        TimeGranularity::Week => {
            let mut out = Vec::new();
            let mut cursor = from;
            let mut week_num = 1usize;
            while cursor <= to {
                let raw_end = add_days(cursor, 6);
                let end = if raw_end > to { to } else { raw_end };
                out.push(BucketSpec {
                    label: format!("Week {week_num}"),
                    start: cursor,
                    end,
                    value: Decimal::from(0),
                    tx_ids: HashSet::new(),
                });
                let next = add_days(cursor, 7);
                if next <= cursor {
                    break;
                }
                cursor = next;
                week_num += 1;
            }
            out
        }
        TimeGranularity::Month => {
            let cross_year = from.year() != to.year();
            let mut out = Vec::new();
            let mut y = from.year();
            let mut m = from.month();
            loop {
                let start = Date::new(y, m, 1).unwrap_or(from);
                let end_day = last_day_of_month(y as i32, m as u8) as i8;
                let end = Date::new(y, m, end_day).unwrap_or(to);
                let label = if cross_year {
                    format!("{} {}", month_short(m), y)
                } else {
                    month_short(m).to_string()
                };
                out.push(BucketSpec {
                    label,
                    start,
                    end,
                    value: Decimal::from(0),
                    tx_ids: HashSet::new(),
                });
                if y > to.year() || (y == to.year() && m >= to.month()) {
                    break;
                }
                if m == 12 {
                    y += 1;
                    m = 1;
                } else {
                    m += 1;
                }
            }
            out
        }
        TimeGranularity::Quarter => {
            let mut out = Vec::new();
            let mut y = from.year();
            let mut q: i8 = ((from.month() - 1) / 3) + 1;
            let end_y = to.year();
            let end_q: i8 = ((to.month() - 1) / 3) + 1;
            loop {
                let start_month = (q - 1) * 3 + 1;
                let end_month = q * 3;
                let start = Date::new(y, start_month, 1).unwrap_or(from);
                let end_day = last_day_of_month(y as i32, end_month as u8) as i8;
                let end = Date::new(y, end_month, end_day).unwrap_or(to);
                out.push(BucketSpec {
                    label: format!("Q{q} {y}"),
                    start,
                    end,
                    value: Decimal::from(0),
                    tx_ids: HashSet::new(),
                });
                if y > end_y || (y == end_y && q >= end_q) {
                    break;
                }
                if q == 4 {
                    y += 1;
                    q = 1;
                } else {
                    q += 1;
                }
            }
            out
        }
    }
}

fn source_label_for_transaction_type(tx_type: &str) -> &'static str {
    match tx_type {
        "pay_in" => "Pay in",
        "pay_out" => "Pay out",
        "transfer" => "Transfer",
        "journal" => "Journal",
        _ => "Journal",
    }
}

fn initials_from_name(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split_whitespace().filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    let mut out = String::new();
    for part in parts.iter().take(2) {
        if let Some(ch) = part.chars().next() {
            out.push(ch.to_ascii_uppercase());
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

pub fn build_children_tree(parent_id: Uuid, all_accounts: &[Account]) -> Vec<AccountTreeNode> {
    all_accounts
        .iter()
        .filter(|a| a.parent_id == Some(parent_id))
        .map(|child| AccountTreeNode {
            account: child.clone(),
            children: build_children_tree(child.id, all_accounts),
        })
        .collect()
}

pub struct CategoryActivityService;

impl CategoryActivityService {
    pub async fn descendant_ids(workspace_id: Uuid, root_id: Uuid) -> laravel::Result<Vec<Uuid>> {
        #[derive(laravel::db::FromRow)]
        struct IdRow {
            id: Uuid,
        }
        let rows: Vec<IdRow> = db::query!(
            "WITH RECURSIVE tree AS (
                 SELECT id
                 FROM accounts
                 WHERE workspace_id = {workspace_id}
                   AND parent_id = {root_id}
                 UNION ALL
                 SELECT a.id
                 FROM accounts a
                 INNER JOIN tree t ON a.parent_id = t.id
                 WHERE a.workspace_id = {workspace_id}
             )
             SELECT id FROM tree"
        )
        .select_as()
        .await?;
        Ok(rows.into_iter().map(|r| r.id).collect())
    }

    pub async fn summary(
        workspace_id: Uuid,
        account_id: Uuid,
        from: Date,
        to: Date,
        include_children: bool,
    ) -> laravel::Result<CategorySummary> {
        let granularity = resolve_granularity(from, to);
        let mut buckets = generate_bucket_specs(from, to, granularity);

        #[derive(laravel::db::FromRow)]
        struct DailyJournalRow {
            entry_date: Date,
            journal_id: Uuid,
            account_type: String,
            total_debit: Decimal,
            total_credit: Decimal,
        }

        let rows: Vec<DailyJournalRow> = db::query!(
            "WITH RECURSIVE scope AS (
                 SELECT id
                 FROM accounts
                 WHERE workspace_id = {workspace_id}
                   AND id = {account_id}
                 UNION ALL
                 SELECT a.id
                 FROM accounts a
                 INNER JOIN scope s ON a.parent_id = s.id
                 WHERE {include_children}
                   AND a.workspace_id = {workspace_id}
             )
             SELECT jh.entry_date,
                    jh.id AS journal_id,
                    a.account_type,
                    COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM journal_lines jl
             INNER JOIN scope sc ON sc.id = jl.account_id
             INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
             INNER JOIN accounts a ON a.id = jl.account_id
             WHERE jh.workspace_id = {workspace_id}
               AND jl.workspace_id = {workspace_id}
               AND jh.status = 'posted'
               AND jh.reversed_by_journal_id IS NULL
               AND jh.reverses_journal_id IS NULL
               AND jh.entry_date >= {from}
               AND jh.entry_date <= {to}
             GROUP BY jh.entry_date, jh.id, a.account_type
             ORDER BY jh.entry_date ASC"
        )
        .select_as()
        .await?;

        for row in rows {
            let signed = signed_normal_amount(&row.account_type, row.total_debit, row.total_credit);
            if signed == Decimal::from(0) {
                continue;
            }
            if let Some(bucket) = buckets
                .iter_mut()
                .find(|b| row.entry_date >= b.start && row.entry_date <= b.end)
            {
                bucket.value += signed;
                bucket.tx_ids.insert(row.journal_id);
            }
        }

        let mut total_amount = Decimal::from(0);
        let formatted_buckets = buckets
            .into_iter()
            .map(|b| {
                total_amount += b.value.clone();
                CategorySummaryBucket {
                    label: b.label,
                    start: b.start.to_string(),
                    end: b.end.to_string(),
                    value: b.value.to_string(),
                    transaction_count: b.tx_ids.len(),
                }
            })
            .collect();

        Ok(CategorySummary {
            granularity,
            buckets: formatted_buckets,
            total_amount: total_amount.to_string(),
        })
    }

    pub async fn transactions(
        workspace_id: Uuid,
        account_id: Uuid,
        from: Date,
        to: Date,
        include_children: bool,
    ) -> laravel::Result<Vec<CategoryTransactionRow>> {
        #[derive(laravel::db::FromRow)]
        struct GroupedTxRow {
            journal_id: Uuid,
            account_id: Uuid,
            entry_date: Date,
            entry_number: String,
            description: String,
            reference: Option<String>,
            transaction_type: String,
            party_name: Option<String>,
            category_name: String,
            account_type: String,
            department_name: Option<String>,
            creator_name: Option<String>,
            total_debit: Decimal,
            total_credit: Decimal,
        }

        let rows: Vec<GroupedTxRow> = db::query!(
            "WITH RECURSIVE scope AS (
                 SELECT id
                 FROM accounts
                 WHERE workspace_id = {workspace_id}
                   AND id = {account_id}
                 UNION ALL
                 SELECT a.id
                 FROM accounts a
                 INNER JOIN scope s ON a.parent_id = s.id
                 WHERE {include_children}
                   AND a.workspace_id = {workspace_id}
             )
             SELECT jh.id AS journal_id,
                    jl.account_id,
                    jh.entry_date,
                    jh.entry_number,
                    jh.description,
                    jh.reference,
                    jh.transaction_type,
                    MAX(p.name) AS party_name,
                    a.name AS category_name,
                    a.account_type,
                    STRING_AGG(DISTINCT d.name, ', ' ORDER BY d.name) AS department_name,
                    u.name AS creator_name,
                    COALESCE(SUM(jl.debit), 0) AS total_debit,
                    COALESCE(SUM(jl.credit), 0) AS total_credit
             FROM journal_lines jl
             INNER JOIN scope sc ON sc.id = jl.account_id
             INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
             INNER JOIN accounts a ON a.id = jl.account_id
             LEFT JOIN parties p ON p.id = COALESCE(jl.party_id, jh.party_id)
             LEFT JOIN dimensions d ON d.id = jl.dimension_id AND d.dimension_type = 'department'
             LEFT JOIN users u ON u.id = jh.created_by
             WHERE jh.workspace_id = {workspace_id}
               AND jl.workspace_id = {workspace_id}
               AND jh.status = 'posted'
               AND jh.reversed_by_journal_id IS NULL
               AND jh.reverses_journal_id IS NULL
               AND jh.entry_date >= {from}
               AND jh.entry_date <= {to}
             GROUP BY jh.id, jl.account_id, jh.entry_date, jh.entry_number, jh.description,
                      jh.reference, jh.transaction_type, a.name, a.account_type, a.account_number, u.name
             ORDER BY jh.entry_date DESC, jh.entry_number DESC, a.account_number ASC"
        )
        .select_as()
        .await?;

        let zero = Decimal::from(0);
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let signed = signed_normal_amount(&row.account_type, row.total_debit, row.total_credit);
            if signed == zero {
                continue;
            }
            let creator_initials = row.creator_name.as_deref().and_then(initials_from_name);
            out.push(CategoryTransactionRow {
                id: row.journal_id,
                line_group_id: format!("{}_{}", row.journal_id, row.account_id),
                entry_date: row.entry_date.to_string(),
                entry_number: row.entry_number,
                description: row.description,
                reference: row.reference,
                party_name: row.party_name,
                category_id: row.account_id,
                category_name: row.category_name,
                department_name: row.department_name,
                source: source_label_for_transaction_type(&row.transaction_type).to_string(),
                creator_name: row.creator_name,
                creator_initials,
                total_amount: signed.to_string(),
            });
        }

        Ok(out)
    }

    pub async fn child_stats(
        workspace_id: Uuid,
        parent_id: Uuid,
        from: Date,
        to: Date,
    ) -> laravel::Result<BTreeMap<String, ChildCategoryStat>> {
        let descendant_ids = Self::descendant_ids(workspace_id, parent_id).await?;
        if descendant_ids.is_empty() {
            return Ok(BTreeMap::new());
        }

        #[derive(laravel::db::FromRow)]
        struct ChildStatRow {
            account_id: Uuid,
            account_type: String,
            tx_count: i64,
            total_debit: Decimal,
            total_credit: Decimal,
        }

        let rows: Vec<ChildStatRow> = db::query!(
            "WITH RECURSIVE tree AS (
                 SELECT id
                 FROM accounts
                 WHERE workspace_id = {workspace_id}
                   AND parent_id = {parent_id}
                 UNION ALL
                 SELECT a.id
                 FROM accounts a
                 INNER JOIN tree t ON a.parent_id = t.id
                 WHERE a.workspace_id = {workspace_id}
             ),
             per_tx AS (
                 SELECT jl.account_id,
                        a.account_type,
                        jh.id AS journal_id,
                        COALESCE(SUM(jl.debit), 0) AS total_debit,
                        COALESCE(SUM(jl.credit), 0) AS total_credit
                 FROM journal_lines jl
                 INNER JOIN tree t ON t.id = jl.account_id
                 INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
                 INNER JOIN accounts a ON a.id = jl.account_id
                 WHERE jh.workspace_id = {workspace_id}
                   AND jl.workspace_id = {workspace_id}
                   AND jh.status = 'posted'
                   AND jh.reversed_by_journal_id IS NULL
                   AND jh.reverses_journal_id IS NULL
                   AND jh.entry_date >= {from}
                   AND jh.entry_date <= {to}
                 GROUP BY jl.account_id, a.account_type, jh.id
                 HAVING COALESCE(SUM(jl.debit), 0) <> COALESCE(SUM(jl.credit), 0)
             )
             SELECT account_id,
                    account_type,
                    COUNT(*)::BIGINT AS tx_count,
                    COALESCE(SUM(total_debit), 0) AS total_debit,
                    COALESCE(SUM(total_credit), 0) AS total_credit
             FROM per_tx
             GROUP BY account_id, account_type"
        )
        .select_as()
        .await?;

        let mut map: BTreeMap<String, ChildCategoryStat> = BTreeMap::new();
        for id in &descendant_ids {
            map.insert(
                id.to_string(),
                ChildCategoryStat {
                    count: 0,
                    balance: Decimal::from(0).to_string(),
                },
            );
        }

        for row in rows {
            let signed = signed_normal_amount(&row.account_type, row.total_debit, row.total_credit);
            map.insert(
                row.account_id.to_string(),
                ChildCategoryStat {
                    count: row.tx_count.max(0) as usize,
                    balance: signed.to_string(),
                },
            );
        }

        Ok(map)
    }

    pub async fn child_time_series(
        workspace_id: Uuid,
        parent_id: Uuid,
        from: Date,
        to: Date,
    ) -> laravel::Result<BTreeMap<String, Vec<ChildCategoryMonthPoint>>> {
        let descendant_ids = Self::descendant_ids(workspace_id, parent_id).await?;
        if descendant_ids.is_empty() {
            return Ok(BTreeMap::new());
        }

        #[derive(laravel::db::FromRow)]
        struct ChildSeriesRow {
            account_id: Uuid,
            account_type: String,
            year: i32,
            month: i32,
            tx_count: i64,
            total_debit: Decimal,
            total_credit: Decimal,
        }

        let rows: Vec<ChildSeriesRow> = db::query!(
            "WITH RECURSIVE tree AS (
                 SELECT id
                 FROM accounts
                 WHERE workspace_id = {workspace_id}
                   AND parent_id = {parent_id}
                 UNION ALL
                 SELECT a.id
                 FROM accounts a
                 INNER JOIN tree t ON a.parent_id = t.id
                 WHERE a.workspace_id = {workspace_id}
             ),
             per_tx AS (
                 SELECT jl.account_id,
                        a.account_type,
                        EXTRACT(YEAR FROM jh.entry_date)::INT AS year,
                        EXTRACT(MONTH FROM jh.entry_date)::INT AS month,
                        jh.id AS journal_id,
                        COALESCE(SUM(jl.debit), 0) AS total_debit,
                        COALESCE(SUM(jl.credit), 0) AS total_credit
                 FROM journal_lines jl
                 INNER JOIN tree t ON t.id = jl.account_id
                 INNER JOIN journal_headers jh ON jh.id = jl.journal_header_id
                 INNER JOIN accounts a ON a.id = jl.account_id
                 WHERE jh.workspace_id = {workspace_id}
                   AND jl.workspace_id = {workspace_id}
                   AND jh.status = 'posted'
                   AND jh.reversed_by_journal_id IS NULL
                   AND jh.reverses_journal_id IS NULL
                   AND jh.entry_date >= {from}
                   AND jh.entry_date <= {to}
                 GROUP BY jl.account_id, a.account_type,
                          EXTRACT(YEAR FROM jh.entry_date),
                          EXTRACT(MONTH FROM jh.entry_date),
                          jh.id
                 HAVING COALESCE(SUM(jl.debit), 0) <> COALESCE(SUM(jl.credit), 0)
             )
             SELECT account_id,
                    account_type,
                    year,
                    month,
                    COUNT(*)::BIGINT AS tx_count,
                    COALESCE(SUM(total_debit), 0) AS total_debit,
                    COALESCE(SUM(total_credit), 0) AS total_credit
             FROM per_tx
             GROUP BY account_id, account_type, year, month
             ORDER BY account_id ASC, year ASC, month ASC"
        )
        .select_as()
        .await?;

        let mut map: BTreeMap<String, Vec<ChildCategoryMonthPoint>> = BTreeMap::new();
        for row in rows {
            let signed = signed_normal_amount(&row.account_type, row.total_debit, row.total_credit);
            let abs_val = if signed < Decimal::from(0) {
                -signed.clone()
            } else {
                signed.clone()
            };
            map.entry(row.account_id.to_string())
                .or_default()
                .push(ChildCategoryMonthPoint {
                    year: row.year,
                    month: row.month.clamp(1, 12) as u8,
                    value: abs_val.to_string(),
                    signed_value: signed.to_string(),
                    count: row.tx_count.max(0) as usize,
                });
        }

        Ok(map)
    }
}

pub struct AccountCommentService;

impl AccountCommentService {
    pub async fn list(workspace_id: Uuid, account_id: Uuid) -> laravel::Result<Vec<AccountCommentView>> {
        let exists: Option<i64> =
            db::query!("SELECT 1::BIGINT FROM accounts WHERE id = {account_id} AND workspace_id = {workspace_id}")
                .scalar()
                .await?;
        if exists.is_none() {
            return Err(laravel::Error::msg("Category not found"));
        }

        #[derive(laravel::db::FromRow)]
        struct CommentRow {
            id: Uuid,
            account_id: Uuid,
            user_id: i64,
            author_name: String,
            author_email: String,
            body: String,
            created_at: laravel::time::Timestamp,
            updated_at: laravel::time::Timestamp,
        }

        let rows: Vec<CommentRow> = db::query!(
            "SELECT c.id, c.account_id, c.user_id,
                    u.name AS author_name, u.email AS author_email,
                    c.body, c.created_at, c.updated_at
             FROM account_comments c
             INNER JOIN users u ON u.id = c.user_id
             WHERE c.workspace_id = {workspace_id}
               AND c.account_id = {account_id}
             ORDER BY c.created_at ASC, c.id ASC"
        )
        .select_as()
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| AccountCommentView {
                id: r.id,
                account_id: r.account_id,
                user_id: r.user_id,
                author_name: r.author_name,
                author_email: r.author_email,
                body: r.body,
                created_at: r.created_at.to_string(),
                updated_at: r.updated_at.to_string(),
            })
            .collect())
    }

    pub async fn create(
        workspace_id: Uuid,
        account_id: Uuid,
        user_id: i64,
        body: String,
    ) -> laravel::Result<AccountCommentView> {
        let exists: Option<i64> =
            db::query!("SELECT 1::BIGINT FROM accounts WHERE id = {account_id} AND workspace_id = {workspace_id}")
                .scalar()
                .await?;
        if exists.is_none() {
            return Err(laravel::Error::msg("Category not found"));
        }

        let trimmed = body.trim().to_string();
        if trimmed.is_empty() {
            return Err(laravel::Error::msg("Comment body cannot be empty"));
        }
        if trimmed.chars().count() > 4000 {
            return Err(laravel::Error::msg("Comment body must be at most 4000 characters"));
        }

        let id = str::uuid();
        db::query!(
            "INSERT INTO account_comments (id, workspace_id, account_id, user_id, body)
             VALUES ({id}, {workspace_id}, {account_id}, {user_id}, {trimmed})"
        )
        .insert()
        .await?;

        #[derive(laravel::db::FromRow)]
        struct CommentRow {
            id: Uuid,
            account_id: Uuid,
            user_id: i64,
            author_name: String,
            author_email: String,
            body: String,
            created_at: laravel::time::Timestamp,
            updated_at: laravel::time::Timestamp,
        }

        let row: CommentRow = db::query!(
            "SELECT c.id, c.account_id, c.user_id,
                    u.name AS author_name, u.email AS author_email,
                    c.body, c.created_at, c.updated_at
             FROM account_comments c
             INNER JOIN users u ON u.id = c.user_id
             WHERE c.id = {id} AND c.workspace_id = {workspace_id}"
        )
        .select_one_as()
        .await?
        .ok_or_else(|| laravel::Error::msg("Failed to load created comment"))?;

        Ok(AccountCommentView {
            id: row.id,
            account_id: row.account_id,
            user_id: row.user_id,
            author_name: row.author_name,
            author_email: row.author_email,
            body: row.body,
            created_at: row.created_at.to_string(),
            updated_at: row.updated_at.to_string(),
        })
    }

    pub async fn delete(
        workspace_id: Uuid,
        account_id: Uuid,
        comment_id: Uuid,
        actor_user_id: i64,
        actor_role: WorkspaceRole,
    ) -> laravel::Result<()> {
        let owner_id: Option<i64> = db::query!(
            "SELECT user_id
             FROM account_comments
             WHERE id = {comment_id}
               AND workspace_id = {workspace_id}
               AND account_id = {account_id}"
        )
        .scalar()
        .await?;

        let Some(owner_id) = owner_id else {
            return Err(laravel::Error::msg("Comment not found"));
        };

        let can_delete = owner_id == actor_user_id || matches!(actor_role, WorkspaceRole::Owner | WorkspaceRole::Admin);
        if !can_delete {
            return Err(laravel::Error::msg("Forbidden: you cannot delete this comment"));
        }

        db::query!(
            "DELETE FROM account_comments
             WHERE id = {comment_id}
               AND workspace_id = {workspace_id}
               AND account_id = {account_id}"
        )
        .delete()
        .await?;

        Ok(())
    }
}

pub fn generate_next_account_number(
    existing_accounts: &[Account],
    parent_id: Option<Uuid>,
    account_type: &str,
) -> String {
    let used: HashSet<&str> = existing_accounts.iter().map(|a| a.account_number.trim()).collect();
    let by_id: HashMap<Uuid, &Account> = existing_accounts.iter().map(|a| (a.id, a)).collect();

    if let Some(pid) = parent_id
        && let Some(parent) = by_id.get(&pid)
        && let Ok(parent_num) = parent.account_number.trim().parse::<u64>()
    {
        let sibling_nums: Vec<u64> = existing_accounts
            .iter()
            .filter(|a| a.parent_id == Some(pid))
            .filter_map(|a| a.account_number.trim().parse::<u64>().ok())
            .collect();

        let step: u64 = if parent_num % 100 == 0 { 10 } else { 1 };
        let start = sibling_nums
            .iter()
            .copied()
            .max()
            .map(|m| m.saturating_add(step))
            .unwrap_or_else(|| parent_num.saturating_add(step));

        for candidate in (start..).take(10_000) {
            let s = candidate.to_string();
            if !used.contains(s.as_str()) {
                return s;
            }
        }
    }

    let base: u64 = match account_type {
        "asset" => 1000,
        "liability" => 2000,
        "equity" => 3000,
        "revenue" => 4000,
        "cost_of_revenue" => 5000,
        "expense" => 6000,
        "other_income" => 7000,
        "other_expense" => 8000,
        _ => 9000,
    };

    let same_type_max: Option<u64> = existing_accounts
        .iter()
        .filter(|a| a.account_type == account_type && a.parent_id.is_none())
        .filter_map(|a| a.account_number.trim().parse::<u64>().ok())
        .filter(|&n| n >= base && n < base + 1000)
        .max();

    let base_start = same_type_max.map(|m| m + 10).unwrap_or(base);
    for candidate in (base_start..).take(10_000) {
        let s = candidate.to_string();
        if !used.contains(s.as_str()) {
            return s;
        }
    }

    format!("{base}99")
}
