use std::collections::{HashMap, HashSet};

use laravel::numeric::Decimal;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use serde::Serialize;

use crate::accounting::money::parse_strict_decimal;
use crate::models::{FinancialAccount, StatementLine};

#[derive(Debug, Clone)]
pub struct LedgerCandidate {
    pub journal_line_id: Uuid,
    pub entry_number: String,
    pub entry_date: Date,
    pub description: String,
    pub reference: Option<String>,
    pub party_name: Option<String>,
    pub signed_amount: Decimal,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatchSuggestionReason {
    pub code: &'static str,
    pub label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatchSuggestion {
    pub statement_line_id: Uuid,
    pub journal_line_id: Uuid,
    pub confidence: &'static str,
    pub score: u8,
    pub exact_match: bool,
    pub reasons: Vec<MatchSuggestionReason>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SuggestedTransactionPrefill {
    pub entry_date: String,
    pub amount: Decimal,
    pub description: String,
    pub reference: Option<String>,
    pub financial_account_id: Uuid,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReconciliationException {
    pub id: String,
    pub kind: &'static str,
    pub severity: &'static str,
    pub statement_line_id: Uuid,
    pub journal_line_id: Option<Uuid>,
    pub title: String,
    pub detail: String,
    pub date_diff_days: Option<i64>,
    pub suggested_transaction: Option<SuggestedTransactionPrefill>,
}

#[derive(Debug, Clone, Default)]
pub struct PriorMatchHistory {
    pub party_stmt_pairs: HashSet<(String, String)>,
    pub stmt_descriptions: HashSet<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatementDetectionResult {
    pub is_statement: bool,
    pub rejection_reason: Option<String>,
    pub detected_financial_account_id: Option<Uuid>,
    pub detected_financial_account_name: Option<String>,
    pub detected_year: Option<i32>,
    pub detected_month: Option<u8>,
    pub statement_start_date: Option<String>,
    pub statement_end_date: Option<String>,
    pub statement_ending_balance: Option<String>,
    pub confidence: &'static str,
    pub reasons: Vec<String>,
}

fn days_since_epoch(date: Date) -> i64 {
    let mut y = i64::from(date.year());
    let mut m = i64::from(date.month());
    let d = i64::from(date.day());
    if m <= 2 {
        y -= 1;
        m += 12;
    }
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (m - 3) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn date_diff_days(a: Date, b: Date) -> i64 {
    days_since_epoch(a) - days_since_epoch(b)
}

pub fn last_day_of_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) => 29,
        _ => 28,
    }
}

fn normalize_text(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn meaningful_tokens(s: &str) -> HashSet<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "inc", "corp", "llc", "ltd", "payment", "bills", "credit", "debit", "transfer", "batch",
        "auto", "online", "bank", "ref", "from", "with", "vat", "input", "output", "pesonet", "instapay",
    ];
    normalize_text(s)
        .split_whitespace()
        .filter(|tok| tok.len() >= 3 && !STOP.contains(tok) && !tok.chars().all(|c| c.is_ascii_digit()))
        .map(ToString::to_string)
        .collect()
}

fn clean_ref(s: Option<&str>) -> Option<String> {
    let raw = s?.trim();
    if raw.is_empty() {
        return None;
    }
    let norm: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if norm.len() >= 3 { Some(norm) } else { None }
}

pub fn compute_match_suggestions(
    statement_lines: &[StatementLine],
    ledger_lines: &[LedgerCandidate],
    matched_stmt_ids: &HashSet<Uuid>,
    matched_journal_ids: &HashSet<Uuid>,
    history: &PriorMatchHistory,
) -> Vec<MatchSuggestion> {
    struct ScoredCandidate {
        suggestion: MatchSuggestion,
        abs_days: i64,
    }

    let mut candidates: Vec<ScoredCandidate> = Vec::new();

    for sl in statement_lines {
        if sl.is_ignored || matched_stmt_ids.contains(&sl.id) {
            continue;
        }
        let sl_norm_desc = normalize_text(&sl.description);
        let sl_tokens = meaningful_tokens(&sl.description);
        let sl_ref = clean_ref(sl.reference.as_deref());
        let sl_ext = clean_ref(sl.external_id.as_deref());

        for jl in ledger_lines {
            if matched_journal_ids.contains(&jl.journal_line_id) {
                continue;
            }
            if sl.amount != jl.signed_amount {
                continue;
            }

            let abs_days = date_diff_days(sl.transaction_date, jl.entry_date).abs();
            let mut score: u16 = 45;
            let mut reasons: Vec<MatchSuggestionReason> = vec![MatchSuggestionReason {
                code: "exact_amount",
                label: "Exact amount match".to_string(),
            }];

            let mut corroborated = false;

            if abs_days == 0 {
                score += 25;
                corroborated = true;
                reasons.push(MatchSuggestionReason {
                    code: "exact_date",
                    label: "Same transaction date".to_string(),
                });
            } else if abs_days <= 3 {
                score += 15;
                reasons.push(MatchSuggestionReason {
                    code: "near_date",
                    label: format!("Date within {abs_days} day{}", if abs_days == 1 { "" } else { "s" }),
                });
            } else if abs_days <= 7 {
                score += 5;
                reasons.push(MatchSuggestionReason {
                    code: "window_date",
                    label: format!("Date within {abs_days} days"),
                });
            }

            let jl_ref = clean_ref(jl.reference.as_deref());
            let jl_num = clean_ref(Some(&jl.entry_number));
            let ref_matched =
                [sl_ref.as_deref(), sl_ext.as_deref()].into_iter().flatten().any(|sr| {
                    jl_ref.as_deref().is_some_and(|jr| jr == sr) || jl_num.as_deref().is_some_and(|jn| jn == sr)
                }) || jl_ref
                    .as_deref()
                    .is_some_and(|jr| jr.len() >= 5 && sl_norm_desc.replace(' ', "").contains(jr));

            if ref_matched {
                score += 25;
                corroborated = true;
                let ref_label = jl
                    .reference
                    .as_deref()
                    .or(sl.reference.as_deref())
                    .unwrap_or(&jl.entry_number);
                reasons.push(MatchSuggestionReason {
                    code: "reference_match",
                    label: format!("Reference {ref_label} matches"),
                });
            }

            if let Some(party) = jl.party_name.as_deref().filter(|p| !p.trim().is_empty()) {
                let party_tokens = meaningful_tokens(party);
                let party_norm = normalize_text(party);
                let hits = party_tokens.iter().filter(|t| sl_tokens.contains(*t)).count();
                if (!party_norm.is_empty() && sl_norm_desc.contains(&party_norm)) || hits > 0 {
                    score += 15;
                    corroborated = true;
                    reasons.push(MatchSuggestionReason {
                        code: "party_match",
                        label: format!("Payee matches {party}"),
                    });
                }
            }

            let jl_tokens = meaningful_tokens(&jl.description);
            let overlap = sl_tokens.iter().filter(|t| jl_tokens.contains(*t)).count();
            if overlap > 0 {
                score += 10;
                reasons.push(MatchSuggestionReason {
                    code: "description_match",
                    label: "Description matches ledger entry".to_string(),
                });
            }

            let party_key = jl.party_name.as_deref().map(normalize_text).unwrap_or_default();
            let past_hit = if !party_key.is_empty() {
                history.party_stmt_pairs.contains(&(party_key, sl_norm_desc.clone()))
            } else {
                history.stmt_descriptions.contains(&sl_norm_desc)
            };
            if past_hit {
                score += 15;
                corroborated = true;
                reasons.push(MatchSuggestionReason {
                    code: "past_behavior",
                    label: "Matched in prior reconciliations".to_string(),
                });
            }

            let clamped = score.min(100) as u8;
            let confidence = if clamped >= 80 {
                "high"
            } else if clamped >= 60 {
                "medium"
            } else {
                "low"
            };
            let exact_match = abs_days <= 3 && corroborated;

            candidates.push(ScoredCandidate {
                suggestion: MatchSuggestion {
                    statement_line_id: sl.id,
                    journal_line_id: jl.journal_line_id,
                    confidence,
                    score: clamped,
                    exact_match,
                    reasons,
                },
                abs_days,
            });
        }
    }

    candidates.sort_by(|a, b| {
        b.suggestion
            .score
            .cmp(&a.suggestion.score)
            .then_with(|| b.suggestion.exact_match.cmp(&a.suggestion.exact_match))
            .then_with(|| a.abs_days.cmp(&b.abs_days))
            .then_with(|| a.suggestion.statement_line_id.cmp(&b.suggestion.statement_line_id))
            .then_with(|| a.suggestion.journal_line_id.cmp(&b.suggestion.journal_line_id))
    });

    let mut used_stmt: HashSet<Uuid> = HashSet::new();
    let mut used_journal: HashSet<Uuid> = HashSet::new();
    let mut selected = Vec::new();

    for cand in candidates {
        if used_stmt.contains(&cand.suggestion.statement_line_id)
            || used_journal.contains(&cand.suggestion.journal_line_id)
        {
            continue;
        }
        used_stmt.insert(cand.suggestion.statement_line_id);
        used_journal.insert(cand.suggestion.journal_line_id);
        selected.push(cand.suggestion);
    }

    selected
}

pub fn compute_exceptions(
    financial_account_id: Uuid,
    statement_lines: &[StatementLine],
    ledger_lines: &[LedgerCandidate],
    matched_stmt_ids: &HashSet<Uuid>,
    matched_journal_ids: &HashSet<Uuid>,
) -> Vec<ReconciliationException> {
    let mut date_amount_counts: HashMap<(Date, Decimal), usize> = HashMap::new();
    let mut external_id_counts: HashMap<String, usize> = HashMap::new();
    for sl in statement_lines {
        if sl.is_ignored {
            continue;
        }
        *date_amount_counts
            .entry((sl.transaction_date, sl.amount.clone()))
            .or_insert(0) += 1;
        if let Some(ext) = sl.external_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            *external_id_counts.entry(ext.to_ascii_lowercase()).or_insert(0) += 1;
        }
    }

    let matched_ledger_keys: HashSet<(Date, Decimal)> = ledger_lines
        .iter()
        .filter(|jl| matched_journal_ids.contains(&jl.journal_line_id))
        .map(|jl| (jl.entry_date, jl.signed_amount.clone()))
        .collect();

    let unmatched_ledger: Vec<&LedgerCandidate> = ledger_lines
        .iter()
        .filter(|jl| !matched_journal_ids.contains(&jl.journal_line_id))
        .collect();

    let mut exceptions = Vec::new();

    for sl in statement_lines {
        if sl.is_ignored || matched_stmt_ids.contains(&sl.id) {
            continue;
        }

        let dup_by_date_amount = date_amount_counts
            .get(&(sl.transaction_date, sl.amount.clone()))
            .copied()
            .unwrap_or(0)
            > 1;
        let dup_by_ext = sl
            .external_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|e| external_id_counts.get(&e.to_ascii_lowercase()).copied())
            .unwrap_or(0)
            > 1;
        let dup_of_matched = matched_ledger_keys.contains(&(sl.transaction_date, sl.amount.clone()));

        if dup_by_date_amount || dup_by_ext || dup_of_matched {
            let detail = if dup_of_matched {
                format!(
                    "{} ({}) matches an already-reconciled ledger entry on the same date.",
                    sl.description, sl.amount
                )
            } else {
                format!(
                    "Duplicate statement line on {} for {} ({}).",
                    sl.transaction_date, sl.amount, sl.description
                )
            };
            exceptions.push(ReconciliationException {
                id: format!("possible_duplicate:{}", sl.id),
                kind: "possible_duplicate",
                severity: "error",
                statement_line_id: sl.id,
                journal_line_id: None,
                title: "Possible duplicate".to_string(),
                detail,
                date_diff_days: None,
                suggested_transaction: None,
            });
            continue;
        }

        let same_amount_candidates: Vec<(&LedgerCandidate, i64)> = unmatched_ledger
            .iter()
            .filter(|jl| jl.signed_amount == sl.amount)
            .map(|jl| (*jl, date_diff_days(sl.transaction_date, jl.entry_date)))
            .collect();

        if same_amount_candidates.is_empty() {
            exceptions.push(ReconciliationException {
                id: format!("missing_in_books:{}", sl.id),
                kind: "missing_in_books",
                severity: "warning",
                statement_line_id: sl.id,
                journal_line_id: None,
                title: "Missing in books".to_string(),
                detail: format!(
                    "No unmatched ledger entry for {} on {} ({}).",
                    sl.amount, sl.transaction_date, sl.description
                ),
                date_diff_days: None,
                suggested_transaction: Some(SuggestedTransactionPrefill {
                    entry_date: sl.transaction_date.to_string(),
                    amount: sl.amount.clone(),
                    description: sl.description.clone(),
                    reference: sl.reference.clone(),
                    financial_account_id,
                }),
            });
            continue;
        }

        let closest = same_amount_candidates
            .iter()
            .min_by_key(|(_, diff)| diff.abs())
            .copied();

        if let Some((jl, diff)) = closest
            && diff.abs() > 3
        {
            exceptions.push(ReconciliationException {
                id: format!("date_mismatch:{}", sl.id),
                kind: "date_mismatch",
                severity: "warning",
                statement_line_id: sl.id,
                journal_line_id: Some(jl.journal_line_id),
                title: "Date mismatch".to_string(),
                detail: format!(
                    "Amount matches {} ({}), but dates differ by {} days ({} vs {}).",
                    jl.entry_number,
                    jl.description,
                    diff.abs(),
                    sl.transaction_date,
                    jl.entry_date
                ),
                date_diff_days: Some(diff),
                suggested_transaction: None,
            });
        }
    }

    exceptions
}

fn is_raster_image_mime(content_type: &str) -> bool {
    matches!(
        content_type.trim().to_ascii_lowercase().as_str(),
        "image/png" | "image/jpeg" | "image/jpg" | "image/webp"
    )
}

fn is_generic_capture_filename(filename: &str) -> bool {
    let lower = filename.trim().to_ascii_lowercase();
    lower.starts_with("screenshot")
        || lower.starts_with("screen shot")
        || lower.starts_with("cleanshot")
        || lower.starts_with("capture")
        || lower.starts_with("img_")
        || lower.starts_with("pxl_")
        || lower.starts_with("photo_")
        || lower.starts_with("image")
}

fn extract_document_text(content_type: &str, bytes: &[u8]) -> String {
    if is_raster_image_mime(content_type) {
        return String::new();
    }

    let slice = &bytes[..bytes.len().min(256 * 1024)];
    let mut out = String::with_capacity(slice.len().min(65_536) + 16);

    if content_type.eq_ignore_ascii_case("image/svg+xml")
        && let Ok(utf8) = std::str::from_utf8(slice)
    {
        let mut in_tag = false;
        for ch in utf8.chars() {
            match ch {
                '<' => {
                    in_tag = true;
                    out.push(' ');
                }
                '>' => {
                    in_tag = false;
                    out.push(' ');
                }
                _ if !in_tag => out.push(ch),
                _ => {}
            }
        }
        return out
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'");
    }

    // PDF / text fallback: collect printable ASCII runs of length >= 4
    let mut run = String::new();
    for &b in slice {
        if b.is_ascii_graphic() || b == b' ' {
            run.push(b as char);
        } else {
            if run.len() >= 4 {
                out.push_str(&run);
                out.push(' ');
            }
            run.clear();
        }
    }
    if run.len() >= 4 {
        out.push_str(&run);
    }
    out
}

fn count_statement_keyword_hits(content_lower: &str) -> usize {
    const STATEMENT_KEYWORDS: &[&str] = &[
        "bank statement",
        "statement of account",
        "account statement",
        "statement period",
        "billing period",
        "statement for",
        "opening balance",
        "beginning balance",
        "ending balance",
        "closing balance",
        "new balance",
        "available balance",
        "ledger balance",
        "running balance",
        "account summary",
        "account number",
        "transaction history",
        "total deposits",
        "total withdrawals",
    ];

    STATEMENT_KEYWORDS
        .iter()
        .filter(|kw| content_lower.contains(**kw))
        .count()
}

fn scan_numeric_year_months(text: &str, weight: usize, counts: &mut HashMap<(i32, u8), usize>) {
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let mut i = 0usize;
    while i + 7 <= bytes.len() {
        if bytes[i..i + 4].iter().all(u8::is_ascii_digit)
            && (bytes[i + 4] == b'-' || bytes[i + 4] == b'/' || bytes[i + 4] == b'_')
            && bytes[i + 5..i + 7].iter().all(u8::is_ascii_digit)
        {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_digit();
            let next_ok = i + 7 == bytes.len() || !bytes[i + 7].is_ascii_digit();
            if prev_ok
                && next_ok
                && let (Ok(y), Ok(m)) = (
                    std::str::from_utf8(&bytes[i..i + 4]).unwrap_or("").parse::<i32>(),
                    std::str::from_utf8(&bytes[i + 5..i + 7]).unwrap_or("").parse::<u8>(),
                )
                && (2000..=2099).contains(&y)
                && (1..=12).contains(&m)
            {
                let prefix_start = i.saturating_sub(28);
                let prefix = lower.get(prefix_start..i).unwrap_or("");
                let is_issue_date =
                    prefix.contains("issue") || prefix.contains("generated") || prefix.contains("printed");
                if !is_issue_date {
                    *counts.entry((y, m)).or_insert(0) += weight;
                }
            }
        }
        i += 1;
    }
}

fn scan_named_year_months(text: &str, weight: usize, counts: &mut HashMap<(i32, u8), usize>) {
    const MONTH_NAMES: &[(&str, u8)] = &[
        ("january", 1),
        ("february", 2),
        ("march", 3),
        ("april", 4),
        ("may", 5),
        ("june", 6),
        ("july", 7),
        ("august", 8),
        ("september", 9),
        ("october", 10),
        ("november", 11),
        ("december", 12),
        ("jan", 1),
        ("feb", 2),
        ("mar", 3),
        ("apr", 4),
        ("jun", 6),
        ("jul", 7),
        ("aug", 8),
        ("sep", 9),
        ("sept", 9),
        ("oct", 10),
        ("nov", 11),
        ("dec", 12),
    ];

    let norm = normalize_text(text);
    let words: Vec<&str> = norm.split_whitespace().collect();
    for (idx, win) in words.windows(2).enumerate() {
        let prev_word = idx.checked_sub(1).and_then(|p| words.get(p)).copied().unwrap_or("");
        if matches!(prev_word, "issued" | "issue" | "generated" | "printed") {
            continue;
        }
        if let Some((_, m)) = MONTH_NAMES.iter().find(|(name, _)| *name == win[0])
            && let Ok(y) = win[1].parse::<i32>()
            && (2000..=2099).contains(&y)
        {
            *counts.entry((y, *m)).or_insert(0) += weight;
        } else if let Some((_, m)) = MONTH_NAMES.iter().find(|(name, _)| *name == win[1])
            && let Ok(y) = win[0].parse::<i32>()
            && (2000..=2099).contains(&y)
        {
            *counts.entry((y, *m)).or_insert(0) += weight;
        }
    }
}

fn detect_year_month(text: &str) -> Option<(i32, u8, String)> {
    let mut counts: HashMap<(i32, u8), usize> = HashMap::new();

    let upper = text.to_ascii_uppercase();
    for marker in ["STATEMENT PERIOD", "BILLING PERIOD", "STATEMENT FOR", "PERIOD:"] {
        let mut search_from = 0usize;
        while let Some(pos) = upper[search_from..].find(marker) {
            let start = search_from + pos + marker.len();
            let snippet: String = upper[start..].chars().take(64).collect();
            scan_numeric_year_months(&snippet, 6, &mut counts);
            scan_named_year_months(&snippet, 6, &mut counts);
            search_from = start;
        }
    }

    scan_named_year_months(text, 3, &mut counts);
    scan_numeric_year_months(text, 1, &mut counts);

    counts
        .into_iter()
        .max_by_key(|((y, m), c)| (*c, *y, *m))
        .map(|((y, m), _)| (y, m, format!("Detected period {y:04}-{m:02}")))
}

fn detect_ending_balance(text: &str) -> Option<String> {
    let upper = text.to_ascii_uppercase();
    const MARKERS: &[&str] = &[
        "STATEMENT ENDING BALANCE",
        "ENDING BALANCE",
        "CLOSING BALANCE",
        "NEW BALANCE",
    ];

    for marker in MARKERS {
        let mut search_from = 0usize;
        while let Some(pos) = upper[search_from..].find(marker) {
            let start = search_from + pos + marker.len();
            let snippet: String = upper[start..].chars().take(96).collect();

            // Look for first numeric token with optional decimals/commas (skipping 4-digit years like 2026)
            let mut cur = String::new();
            for ch in snippet.chars() {
                if ch.is_ascii_digit() || ch == '.' || ch == ',' || (ch == '-' && cur.is_empty()) {
                    cur.push(ch);
                } else if !cur.is_empty() {
                    if let Some(parsed) = try_parse_balance_token(&cur) {
                        return Some(parsed);
                    }
                    cur.clear();
                }
            }
            if !cur.is_empty()
                && let Some(parsed) = try_parse_balance_token(&cur)
            {
                return Some(parsed);
            }
            search_from = start;
        }
    }
    None
}

fn try_parse_balance_token(raw: &str) -> Option<String> {
    let cleaned = raw.replace(',', "");
    if !cleaned.contains('.') {
        return None;
    }
    parse_strict_decimal(&cleaned).ok()?;
    Some(cleaned)
}

fn account_identifier_tokens(s: &str) -> HashSet<String> {
    const GENERIC: &[&str] = &[
        "checking",
        "savings",
        "account",
        "accounts",
        "current",
        "business",
        "corporate",
        "personal",
        "cash",
        "fund",
        "card",
        "statement",
        "balance",
        "period",
        "banking",
        "commercial",
        "international",
        "national",
        "philippine",
        "philippines",
        "islands",
    ];
    meaningful_tokens(s)
        .into_iter()
        .filter(|tok| !GENERIC.contains(&tok.as_str()))
        .collect()
}

fn has_readable_human_text(content_type: &str, content_text: &str) -> bool {
    if is_raster_image_mime(content_type) {
        return false;
    }
    if content_type.eq_ignore_ascii_case("application/pdf") {
        const PDF_SYNTAX: &[&str] = &[
            "pdf",
            "obj",
            "endobj",
            "stream",
            "endstream",
            "xref",
            "trailer",
            "startxref",
            "eof",
            "type",
            "catalog",
            "pages",
            "page",
            "kids",
            "count",
            "mediabox",
            "resources",
            "font",
            "xobject",
            "image",
            "width",
            "height",
            "colorspace",
            "devicergb",
            "devicegray",
            "bitspercomponent",
            "filter",
            "flatedecode",
            "dctdecode",
            "length",
            "contents",
            "parent",
            "subtype",
            "procset",
            "extgstate",
        ];
        let human_words = normalize_text(content_text)
            .split_whitespace()
            .filter(|w| w.len() >= 3 && w.chars().any(|c| c.is_ascii_alphabetic()) && !PDF_SYNTAX.contains(w))
            .count();
        return human_words >= 2;
    }
    let alpha_chars = content_text.chars().filter(char::is_ascii_alphabetic).count();
    alpha_chars >= 6
}

pub fn detect_statement_metadata(
    filename: &str,
    content_type: &str,
    bytes: &[u8],
    document_text: Option<&str>,
    accounts: &[FinancialAccount],
) -> StatementDetectionResult {
    if is_raster_image_mime(content_type) {
        return StatementDetectionResult {
            is_statement: true,
            rejection_reason: None,
            detected_financial_account_id: None,
            detected_financial_account_name: None,
            detected_year: None,
            detected_month: None,
            statement_start_date: None,
            statement_end_date: None,
            statement_ending_balance: None,
            confidence: "none",
            reasons: vec![
                "Image OCR is not enabled yet — select account, statement period, and ending balance manually."
                    .to_string(),
            ],
        };
    }

    let content_text = document_text
        .map(str::to_string)
        .unwrap_or_else(|| extract_document_text(content_type, bytes));
    if !has_readable_human_text(content_type, &content_text) {
        return StatementDetectionResult {
            is_statement: true,
            rejection_reason: None,
            detected_financial_account_id: None,
            detected_financial_account_name: None,
            detected_year: None,
            detected_month: None,
            statement_start_date: None,
            statement_end_date: None,
            statement_ending_balance: None,
            confidence: "none",
            reasons: vec![
                "No readable text layer found in this file — select account, statement period, and ending balance manually."
                    .to_string(),
            ],
        };
    }
    let content_lower = content_text.to_ascii_lowercase();
    let content_tokens = account_identifier_tokens(&content_text);

    let safe_filename_hint = if is_generic_capture_filename(filename) {
        ""
    } else {
        filename
    };
    let combined_text = if safe_filename_hint.is_empty() {
        content_text.clone()
    } else {
        format!("{safe_filename_hint}\n{content_text}")
    };
    let text_lower = combined_text.to_ascii_lowercase();
    let text_tokens = account_identifier_tokens(&combined_text);

    let mut best_account: Option<(&FinancialAccount, u16, Vec<String>, bool)> = None;
    let mut account_tied = false;

    for fa in accounts.iter().filter(|a| a.is_active) {
        let mut score: u16 = 0;
        let mut reasons: Vec<String> = Vec::new();
        let mut matched_in_content = false;

        if let Some(mask) = fa.account_mask.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            let digits: String = mask.chars().filter(char::is_ascii_digit).collect();
            if digits.len() >= 4 && text_lower.contains(&digits) {
                score += 55;
                reasons.push(format!("Matched account mask {digits}"));
                if content_lower.contains(&digits) {
                    matched_in_content = true;
                }
            }
        }

        if let Some(inst) = fa.institution_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let inst_lower = inst.to_ascii_lowercase();
            let inst_tokens = account_identifier_tokens(inst);
            if text_lower.contains(&inst_lower) || inst_tokens.iter().any(|t| text_tokens.contains(t)) {
                score += 30;
                reasons.push(format!("Matched institution {inst}"));
                if content_lower.contains(&inst_lower) || inst_tokens.iter().any(|t| content_tokens.contains(t)) {
                    matched_in_content = true;
                }
            }
        }

        let name_lower = fa.name.to_ascii_lowercase();
        let name_tokens = account_identifier_tokens(&fa.name);
        let name_hits = name_tokens.iter().filter(|t| text_tokens.contains(*t)).count();
        let content_name_hits = name_tokens.iter().filter(|t| content_tokens.contains(*t)).count();
        if text_lower.contains(&name_lower) {
            score += 35;
            reasons.push(format!("Matched account name {}", fa.name));
            if content_lower.contains(&name_lower) {
                matched_in_content = true;
            }
        } else if name_hits > 0 {
            score += (name_hits as u16 * 15).min(30);
            reasons.push(format!("Matched account keywords for {}", fa.name));
            if content_name_hits > 0 {
                matched_in_content = true;
            }
        }

        if score > 0 {
            match best_account.as_ref() {
                None => {
                    best_account = Some((fa, score, reasons, matched_in_content));
                    account_tied = false;
                }
                Some((_, best_score, _, _)) if score > *best_score => {
                    best_account = Some((fa, score, reasons, matched_in_content));
                    account_tied = false;
                }
                Some((_, best_score, _, _)) if score == *best_score => {
                    account_tied = true;
                }
                _ => {}
            }
        }
    }

    let content_period = detect_year_month(&content_text);
    let period = content_period.clone().or_else(|| detect_year_month(&combined_text));
    let ending_balance = detect_ending_balance(&content_text);
    let statement_keyword_hits = count_statement_keyword_hits(&content_lower);
    let content_account_matched = best_account.as_ref().is_some_and(|(_, _, _, in_content)| *in_content);

    let is_statement = (content_account_matched
        && (statement_keyword_hits >= 1 || content_period.is_some() || ending_balance.is_some()))
        || statement_keyword_hits >= 2
        || (ending_balance.is_some() && (statement_keyword_hits >= 1 || content_period.is_some()));

    if !is_statement {
        return StatementDetectionResult {
            is_statement: false,
            rejection_reason: Some(
                "This file does not appear to be a bank statement (no account details, statement period, or balance summary found in document text). Upload a text-based bank statement PDF or SVG."
                    .to_string(),
            ),
            detected_financial_account_id: None,
            detected_financial_account_name: None,
            detected_year: None,
            detected_month: None,
            statement_start_date: None,
            statement_end_date: None,
            statement_ending_balance: None,
            confidence: "none",
            reasons: Vec::new(),
        };
    }

    let mut reasons = Vec::new();
    let (detected_financial_account_id, detected_financial_account_name, acct_score) = if account_tied {
        reasons.push("Multiple financial accounts matched equally; select target account".to_string());
        (None, None, 0)
    } else if let Some((fa, score, mut r, _)) = best_account {
        reasons.append(&mut r);
        (Some(fa.id), Some(fa.name.clone()), score)
    } else {
        (None, None, 0)
    };

    let (detected_year, detected_month, statement_start_date, statement_end_date) = if let Some((y, m, reason)) = period
    {
        reasons.push(reason);
        let last_day = last_day_of_month(y, m);
        (
            Some(y),
            Some(m),
            Some(format!("{y:04}-{m:02}-01")),
            Some(format!("{y:04}-{m:02}-{last_day:02}")),
        )
    } else {
        (None, None, None, None)
    };

    if let Some(ref bal) = ending_balance {
        reasons.push(format!("Detected ending balance {bal}"));
    }

    let confidence = if detected_financial_account_id.is_some() && detected_year.is_some() && acct_score >= 50 {
        "high"
    } else if detected_financial_account_id.is_some() || detected_year.is_some() {
        "medium"
    } else {
        "low"
    };

    StatementDetectionResult {
        is_statement: true,
        rejection_reason: None,
        detected_financial_account_id,
        detected_financial_account_name,
        detected_year,
        detected_month,
        statement_start_date,
        statement_end_date,
        statement_ending_balance: ending_balance,
        confidence,
        reasons,
    }
}
