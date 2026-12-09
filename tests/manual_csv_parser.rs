use app::ingestion::ItemDirection;
use app::ingestion::manual_csv::{
    MANUAL_CSV_NORMALIZER_VERSION, MANUAL_CSV_PARSER_VERSION, normalize_manual_csv_text, parse_manual_csv,
};

#[test]
fn parser_preserves_exact_decimal_scale_and_normalizes_unicode() {
    let csv = concat!(
        "\u{feff}date,description,amount\n",
        "2026-12-01,\"Cafe\u{301}   René\",\"1,234.56780000\"\n",
        "2026-12-02,\"CAFÉ RENÉ\",\"-0.00000001\"\n"
    );
    let parsed = parse_manual_csv(csv.as_bytes(), "YYYY-MM-DD", true, "PHP");
    assert_eq!(parsed.error_count, 0, "{:?}", parsed.errors);
    assert_eq!(parsed.rows.len(), 2);
    assert_eq!(parsed.rows[0].description_normalized, "café rené");
    assert_eq!(parsed.rows[0].amount.to_string(), "1234.56780000");
    assert_eq!(parsed.rows[1].amount.to_string(), "-0.00000001");
    assert_eq!(parsed.rows[1].direction, ItemDirection::Outflow);
    assert!(parsed.normalized_payload_sha256.is_some());
}

#[test]
fn parser_rejects_excess_decimal_precision_and_ambiguous_columns() {
    let csv = concat!(
        "date,description,amount,debit\n",
        "2026-12-01,Too precise,0.123456789,\n",
        "2026-12-01,Ambiguous,1.00,1.00\n"
    );
    let parsed = parse_manual_csv(csv.as_bytes(), "YYYY-MM-DD", true, "PHP");
    let codes: Vec<&str> = parsed.errors.iter().map(|error| error.code.as_str()).collect();
    assert!(codes.contains(&"invalid_amount"), "{codes:?}");
    assert!(codes.contains(&"ambiguous_amount_columns"), "{codes:?}");
    assert_eq!(parsed.rows.len(), 0);
    assert!(parsed.normalized_payload_sha256.is_none());
}

#[test]
fn parser_normalizes_debit_credit_direction_and_explicit_sign_rules() {
    let csv = concat!(
        "date,description,debit,credit,direction\n",
        "2026-12-01,Withdrawal,25.50,,\n",
        "2026-12-02,Deposit,,25.50,credit\n"
    );
    let parsed = parse_manual_csv(csv.as_bytes(), "YYYY-MM-DD", true, "PHP");
    assert_eq!(parsed.error_count, 0, "{:?}", parsed.errors);
    assert_eq!(parsed.rows[0].amount.to_string(), "-25.50");
    assert_eq!(parsed.rows[0].direction, ItemDirection::Outflow);
    assert_eq!(parsed.rows[1].amount.to_string(), "25.50");
    assert_eq!(parsed.rows[1].direction, ItemDirection::Inflow);

    let mismatched = "date,description,amount,direction\n2026-12-01,Bad sign,10.00,outflow\n";
    let parsed = parse_manual_csv(mismatched.as_bytes(), "YYYY-MM-DD", true, "PHP");
    assert_eq!(parsed.errors[0].code, "amount_direction_sign_mismatch");
}

#[test]
fn parser_fail_closed_metadata_is_deterministic_and_capped() {
    let csv = "date,description,amount\nnot-a-date,Bad,1.00\n";
    let first = parse_manual_csv(csv.as_bytes(), "YYYY-MM-DD", true, "PHP");
    let second = parse_manual_csv(csv.as_bytes(), "YYYY-MM-DD", true, "PHP");
    assert_eq!(first.errors, second.errors);
    assert_eq!(first.error_count, 1);
    assert!(!first.errors_truncated);
    assert!(first.normalized_payload_sha256.is_none());

    assert_eq!(normalize_manual_csv_text("  A\u{feff}B\tC  "), "a\u{feff}b c");
    assert_eq!(MANUAL_CSV_PARSER_VERSION, "books.manual-csv-parser.v1");
    assert_eq!(MANUAL_CSV_NORMALIZER_VERSION, "books.manual-csv-normalizer.v1");
}

#[test]
fn parser_is_deterministic_and_non_panicking_on_generated_inputs() {
    for seed in 1..512u64 {
        let input = generated_csv_input(seed);
        let first = std::panic::catch_unwind(|| parse_manual_csv(input.as_bytes(), "YYYY-MM-DD", true, "PHP"));
        let second = std::panic::catch_unwind(|| parse_manual_csv(input.as_bytes(), "YYYY-MM-DD", true, "PHP"));
        let first = first.unwrap_or_else(|_| panic!("parser panicked for seed {seed}"));
        let second = second.unwrap_or_else(|_| panic!("parser panicked for seed {seed}"));
        assert_eq!(first.errors, second.errors, "nondeterministic errors for seed {seed}");
        assert_eq!(
            first.rows.len(),
            second.rows.len(),
            "nondeterministic row count for seed {seed}"
        );
        assert_eq!(first.normalized_payload_sha256, second.normalized_payload_sha256);
        assert_eq!(first.normalized_payload_sha256.is_some(), first.error_count == 0);
    }
}

fn generated_csv_input(seed: u64) -> String {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let headers = [
        "date,description,amount",
        "date,description,debit,credit,reference",
        "date,description,amount,currency,direction",
    ][(next() % 3) as usize];
    let alphabet = [
        '0', '1', '2', '9', '.', ',', '-', '+', '(', ')', '$', '₱', ' ', '\n', '"', 'é', 'ß', '\t', 'x',
    ];
    let mut input = format!("{headers}\n");
    for _ in 0..(next() % 4 + 1) {
        for column in 0..headers.matches(',').count() + 1 {
            if column > 0 {
                input.push(',');
            }
            for _ in 0..(next() % 18) {
                input.push(alphabet[(next() % alphabet.len() as u64) as usize]);
            }
        }
        input.push('\n');
    }
    input
}

#[test]
fn parser_enforces_row_and_raw_payload_caps() {
    let mut rows = String::from("date,description,amount\n");
    for day in 1..=5_001 {
        rows.push_str(&format!("2026-12-01,Row {day},1.00\n"));
    }
    let parsed = parse_manual_csv(rows.as_bytes(), "YYYY-MM-DD", true, "PHP");
    assert!(parsed.errors.iter().any(|error| error.code == "row_limit_exceeded"));
    assert_eq!(parsed.rows.len(), 5_000);
    assert!(parsed.normalized_payload_sha256.is_none());

    let oversized_description = "x".repeat(64 * 1024);
    let csv = format!("date,description,amount\n2026-12-01,{oversized_description},1.00\n");
    let parsed = parse_manual_csv(csv.as_bytes(), "YYYY-MM-DD", true, "PHP");
    assert!(parsed.errors.iter().any(|error| error.code == "raw_payload_too_large"));
    assert_eq!(parsed.rows.len(), 0);
}

#[test]
fn parser_enforces_numeric_20_8_magnitude_boundaries() {
    let csv = concat!(
        "date,description,amount\n",
        "2026-12-01,Positive boundary,999999999999.99999999\n",
        "2026-12-02,Negative boundary,-999999999999.99999999\n",
        "2026-12-03,Positive overflow,1000000000000\n",
        "2026-12-04,Negative overflow,-1000000000000\n"
    );
    let parsed = parse_manual_csv(csv.as_bytes(), "YYYY-MM-DD", true, "PHP");
    assert_eq!(parsed.rows.len(), 2, "{:?}", parsed.errors);
    assert_eq!(parsed.rows[0].amount.to_string(), "999999999999.99999999");
    assert_eq!(parsed.rows[1].amount.to_string(), "-999999999999.99999999");
    let overflow_errors: Vec<_> = parsed
        .errors
        .iter()
        .filter(|error| error.code == "amount_out_of_range")
        .collect();
    assert_eq!(overflow_errors.len(), 2, "{:?}", parsed.errors);
    assert!(parsed.normalized_payload_sha256.is_none());

    let debit_overflow = "date,description,debit\n2026-12-01,Debit overflow,1000000000000\n";
    let parsed = parse_manual_csv(debit_overflow.as_bytes(), "YYYY-MM-DD", true, "PHP");
    assert_eq!(parsed.rows.len(), 0);
    assert!(parsed.errors.iter().any(|error| error.code == "amount_out_of_range"));
}

#[test]
fn parser_rejects_nul_before_durable_payload_storage() {
    let csv = b"date,description,amount\n2026-12-01,Bad\0byte,1.00\n";
    let parsed = parse_manual_csv(csv, "YYYY-MM-DD", true, "PHP");
    assert_eq!(parsed.errors.len(), 1);
    assert_eq!(parsed.errors[0].code, "unsupported_null_character");
    assert_eq!(parsed.rows.len(), 0);
}
