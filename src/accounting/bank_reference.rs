use laravel::db::{self, FromRow};
use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::civil::Date;

/// Canonicalizes a bank reference for identity comparisons: trim, retain ASCII
/// alphanumeric characters only, and lowercase. Punctuation, separators, spaces,
/// and non-ASCII characters never affect identity.
pub fn normalize_bank_reference(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Returns the canonical reference only when it is specific enough to identify
/// one bank transaction. The conservative boundary is intentionally strict: at
/// least six canonical characters, at least one digit, no generic placeholders
/// or generic word plus serial number, no trivial repetition/sequence, and no
/// check-number-like `chk/check/cheque` form. Numeric-only references must also
/// be at least eight digits, retain at least six digits after leading zeroes,
/// contain at least four distinct digits, and not become a monotone sequence
/// after leading zeroes are removed. Uncertain references are weak and therefore
/// never hard-dedupe.
pub fn strong_bank_reference(raw: &str) -> Option<String> {
    let normalized = normalize_bank_reference(raw);
    if normalized.len() < 6 || !normalized.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }

    const GENERIC: &[&str] = &[
        "payment",
        "receipt",
        "none",
        "null",
        "na",
        "test",
        "deposit",
        "withdrawal",
        "transfer",
        "ref",
        "reference",
    ];
    if GENERIC.contains(&normalized.as_str())
        || GENERIC.iter().any(|prefix| {
            normalized
                .strip_prefix(prefix)
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        })
    {
        return None;
    }

    for prefix in ["check", "cheque", "chk"] {
        if let Some(rest) = normalized.strip_prefix(prefix)
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
    }

    let bytes = normalized.as_bytes();
    if bytes.iter().all(|b| *b == bytes[0]) {
        return None;
    }

    let repeated_unit = (1..=bytes.len() / 2).any(|unit_len| {
        bytes.len().is_multiple_of(unit_len) && bytes.chunks(unit_len).all(|chunk| chunk == &bytes[..unit_len])
    });
    if repeated_unit {
        return None;
    }

    if is_monotone_sequence(bytes) {
        return None;
    }

    if bytes.iter().all(|b| b.is_ascii_digit()) {
        let significant = normalized.trim_start_matches('0');
        let distinct_digits = bytes.iter().collect::<std::collections::BTreeSet<_>>().len();
        if bytes.len() < 8
            || significant.len() < 6
            || distinct_digits < 4
            || is_monotone_sequence(significant.as_bytes())
        {
            return None;
        }
    }

    Some(normalized)
}

fn is_monotone_sequence(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && bytes.windows(2).all(|pair| {
            let diff = pair[1] as i16 - pair[0] as i16;
            diff == 1 || diff == -1
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankReferenceExisting {
    pub journal_id: Uuid,
    pub entry_number: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BankReferenceMatch {
    None,
    Duplicate(BankReferenceExisting),
    Conflict {
        existing: BankReferenceExisting,
        mismatched_fields: Vec<&'static str>,
    },
}

#[derive(Debug, FromRow)]
struct ReferenceHeaderRow {
    id: Uuid,
    entry_number: String,
    entry_date: Date,
    transaction_type: String,
    status: String,
}

#[derive(Debug, FromRow)]
struct BankLineRow {
    account_id: Uuid,
    debit: Decimal,
    credit: Decimal,
    subtype: Option<String>,
    is_financial_account: bool,
}

/// Finds an active non-void journal carrying the same strong canonical bank
/// reference. Reversed originals and reversal entries are not active economic
/// representations; replacement journals remain eligible. The SQL normalization
/// expression is only a candidate filter; canonical normalization and strong/weak
/// classification remain owned by Rust.
pub async fn find_bank_reference_match(
    workspace_id: Uuid,
    bank_account_id: Uuid,
    entry_date: Date,
    amount: Decimal,
    is_inflow: bool,
    strong_reference: &str,
) -> laravel::Result<BankReferenceMatch> {
    let headers: Vec<ReferenceHeaderRow> = db::query!(
        "SELECT id, entry_number, entry_date, transaction_type, status
         FROM journal_headers
         WHERE workspace_id = {workspace_id}
           AND status <> 'void'
           AND reversed_by_journal_id IS NULL
           AND reverses_journal_id IS NULL
           AND reference IS NOT NULL
           AND lower(regexp_replace(reference, '[^A-Za-z0-9]', '', 'g')) = {strong_reference}
         ORDER BY created_at ASC, entry_number ASC"
    )
    .select_as()
    .await?;

    let mut first_conflict: Option<(BankReferenceExisting, Vec<&'static str>)> = None;

    for header in headers {
        let journal_header_id = header.id;
        let lines: Vec<BankLineRow> = db::query!(
            "SELECT jl.account_id, jl.debit, jl.credit, a.subtype,
                    EXISTS (
                        SELECT 1 FROM financial_accounts fa
                        WHERE fa.workspace_id = jl.workspace_id AND fa.account_id = jl.account_id
                    ) AS is_financial_account
             FROM journal_lines jl
             INNER JOIN accounts a ON a.id = jl.account_id AND a.workspace_id = jl.workspace_id
             WHERE jl.workspace_id = {workspace_id}
               AND jl.journal_header_id = {journal_header_id}
             ORDER BY jl.line_number ASC"
        )
        .select_as()
        .await?;

        let existing = BankReferenceExisting {
            journal_id: header.id,
            entry_number: header.entry_number.clone(),
            status: header.status.clone(),
        };
        let bank_lines: Vec<&BankLineRow> = lines.iter().filter(|line| line.account_id == bank_account_id).collect();

        let looks_like_bank_transaction = matches!(header.transaction_type.as_str(), "pay_in" | "pay_out" | "transfer")
            || lines
                .iter()
                .any(|line| line.is_financial_account || matches!(line.subtype.as_deref(), Some("bank" | "cash")));
        if bank_lines.is_empty() && !looks_like_bank_transaction {
            continue;
        }

        let mismatches = if bank_lines.len() != 1 {
            vec!["account"]
        } else {
            let line = bank_lines[0];
            let existing_is_inflow = line.debit > Decimal::from(0);
            let existing_amount = if existing_is_inflow {
                line.debit.clone()
            } else {
                line.credit.clone()
            };
            let mut mismatches = Vec::new();
            if existing_amount != amount {
                mismatches.push("amount");
            }
            if header.entry_date != entry_date {
                mismatches.push("date");
            }
            if existing_is_inflow != is_inflow {
                mismatches.push("direction");
            }
            mismatches
        };

        if mismatches.is_empty() {
            return Ok(BankReferenceMatch::Duplicate(existing));
        }
        if first_conflict.is_none() {
            first_conflict = Some((existing, mismatches));
        }
    }

    Ok(match first_conflict {
        Some((existing, mismatched_fields)) => BankReferenceMatch::Conflict {
            existing,
            mismatched_fields,
        },
        None => BankReferenceMatch::None,
    })
}
