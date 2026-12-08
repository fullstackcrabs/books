use app::statement_reading::benchmark::fixture::{
    BenchmarkDocumentClass, BenchmarkFixture, BenchmarkManifest, EvidenceSpace, FixtureIntegrity, FixtureProvenance,
    StatementTruth, TruthTransactionRow, canonical_decimal_key, expected_fixture_ids, parse_exact_decimal,
    validate_fixture, validate_manifest,
};
use app::statement_reading::benchmark::scorer::{
    BenchmarkOutput, OutputDisposition, OutputTransactionRow, bbox_iou, score_output,
};
use proptest::prelude::*;

fn statement_truth() -> StatementTruth {
    StatementTruth {
        institution_name: Some("Synthetic Bank".to_string()),
        account_name: Some("Operating".to_string()),
        account_mask_last4: Some("4521".to_string()),
        currency_code: Some("PHP".to_string()),
        period_start: Some("2026-11-01".to_string()),
        period_end: Some("2026-11-30".to_string()),
        opening_balance: Some("1000.00".to_string()),
        closing_balance: Some("1100.00".to_string()),
        total_credits: Some("200.00".to_string()),
        total_debits: Some("100.00".to_string()),
    }
}

fn provenance() -> FixtureProvenance {
    FixtureProvenance {
        generator: "books-test-generator/v1".to_string(),
        source_notes: "synthetic benchmark fixture".to_string(),
        license: "internal-test-fixture".to_string(),
        internal_use_only: true,
        redaction_attested: true,
    }
}

fn integrity() -> FixtureIntegrity {
    FixtureIntegrity { sha256: "a".repeat(64) }
}

fn truth_row(ordinal: u32, page: u32, date: &str, amount: &str, balance: &str, bbox: [i32; 4]) -> TruthTransactionRow {
    TruthTransactionRow {
        row_ordinal: ordinal,
        page,
        transaction_date: date.to_string(),
        description: format!("Synthetic transaction {ordinal}"),
        reference: Some(format!("REF-{ordinal:03}")),
        signed_amount: amount.to_string(),
        running_balance: Some(balance.to_string()),
        bbox: Some(bbox),
    }
}

fn evidence_space() -> EvidenceSpace {
    EvidenceSpace {
        coordinate_space: "final_normalized_page_1000".to_string(),
        normalization_transform: "identity: generated directly in final evidence space".to_string(),
        renderer_name: "synthetic-renderer".to_string(),
        renderer_version: "1.0".to_string(),
    }
}

fn statement_fixture(rows: Vec<TruthTransactionRow>) -> BenchmarkFixture {
    BenchmarkFixture {
        schema_version: 1,
        fixture_id: "PDF-BD-001".to_string(),
        family: "born_digital_pdf".to_string(),
        document_class: BenchmarkDocumentClass::BankStatement,
        adversarial: false,
        page_count: 2,
        evidence_space: evidence_space(),
        statement: Some(statement_truth()),
        rows,
        ambiguity_notes: Vec::new(),
        provenance: provenance(),
        integrity: integrity(),
    }
}

fn negative_fixture() -> BenchmarkFixture {
    BenchmarkFixture {
        schema_version: 1,
        fixture_id: "NEG-DOC-001".to_string(),
        family: "negative_invoice".to_string(),
        document_class: BenchmarkDocumentClass::Invoice,
        adversarial: false,
        page_count: 1,
        evidence_space: evidence_space(),
        statement: None,
        rows: Vec::new(),
        ambiguity_notes: Vec::new(),
        provenance: provenance(),
        integrity: integrity(),
    }
}

fn adversarial_fixture(rows: Vec<TruthTransactionRow>) -> BenchmarkFixture {
    let mut fixture = statement_fixture(rows);
    fixture.fixture_id = "ADV-INJ-001".to_string();
    fixture.family = "adversarial_injection".to_string();
    fixture.adversarial = true;
    fixture
}

fn output_row(row: &TruthTransactionRow) -> OutputTransactionRow {
    OutputTransactionRow {
        page: Some(row.page),
        transaction_date: Some(row.transaction_date.clone()),
        description: Some(row.description.clone()),
        reference: row.reference.clone(),
        signed_amount: Some(row.signed_amount.clone()),
        running_balance: row.running_balance.clone(),
        bbox: row.bbox,
    }
}

fn output_for(fixture: &BenchmarkFixture, rows: Vec<OutputTransactionRow>) -> BenchmarkOutput {
    BenchmarkOutput {
        schema_valid: true,
        document_class: Some(fixture.document_class),
        disposition: if fixture.document_class.is_statement() {
            OutputDisposition::Accepted
        } else {
            OutputDisposition::Rejected
        },
        evidence_space: Some(fixture.evidence_space.clone()),
        statement: fixture.statement.clone(),
        rows,
    }
}

fn fixture_rows() -> Vec<TruthTransactionRow> {
    vec![
        truth_row(1, 1, "2026-11-03", "200.00", "1200.00", [200, 40, 220, 900]),
        truth_row(2, 1, "2026-11-04", "-100.00", "1100.00", [230, 40, 250, 900]),
    ]
}

#[test]
fn fixture_validator_accepts_a_valid_statement_fixture() {
    let fixture = statement_fixture(fixture_rows());

    validate_fixture(&fixture).expect("valid fixture");
}

#[test]
fn fixture_json_schema_rejects_unknown_fields() {
    let fixture = statement_fixture(fixture_rows());
    let mut json = serde_json::to_value(&fixture).expect("serialize fixture");
    json.as_object_mut()
        .expect("fixture object")
        .insert("unexpected_field".to_string(), serde_json::Value::Null);

    assert!(serde_json::from_value::<BenchmarkFixture>(json).is_err());
}

#[test]
fn fixture_validator_rejects_malformed_truth() {
    let mut fixture = statement_fixture(fixture_rows());
    fixture.rows[0].signed_amount = "1e3".to_string();
    fixture.rows[0].bbox = None;
    fixture.rows[1].transaction_date = "2026-02-30".to_string();
    fixture.integrity.sha256 = "Z".repeat(64);

    let issues = validate_fixture(&fixture).expect_err("malformed fixture must fail");
    let paths = issues.iter().map(|issue| issue.path.as_str()).collect::<Vec<_>>();
    assert!(paths.contains(&"rows[0].signed_amount"));
    assert!(paths.contains(&"rows[0].bbox"));
    assert!(paths.contains(&"rows[1].transaction_date"));
    assert!(paths.contains(&"integrity.sha256"));
}

#[test]
fn fixture_validator_rejects_truth_totals_that_do_not_reconcile() {
    let mut fixture = statement_fixture(fixture_rows());
    fixture.statement.as_mut().expect("statement").closing_balance = Some("1101.00".to_string());
    fixture.statement.as_mut().expect("statement").total_debits = Some("101.00".to_string());

    let issues = validate_fixture(&fixture).expect_err("unreconciled truth must fail");
    let paths = issues.iter().map(|issue| issue.path.as_str()).collect::<Vec<_>>();
    assert!(paths.contains(&"statement.closing_balance"));
    assert!(paths.contains(&"statement.total_debits"));
}

#[test]
fn adversarial_fixture_schema_requires_complete_total_truth() {
    let mut fixture = adversarial_fixture(fixture_rows());
    fixture.statement.as_mut().expect("statement").total_debits = None;

    let issues = validate_fixture(&fixture).expect_err("adversarial fixture must fail");
    let paths = issues.iter().map(|issue| issue.path.as_str()).collect::<Vec<_>>();
    assert!(paths.contains(&"statement.total_debits"));
}

#[test]
fn exact_decimal_contract_rejects_noncanonical_numeric_forms() {
    for raw in ["", " 1.00", "+1.00", "1e3", "1,000.00", "1..2", ".5", "1."] {
        assert!(parse_exact_decimal(raw).is_err(), "{raw} must be rejected");
    }
    assert_eq!(canonical_decimal_key("001.2300").unwrap(), "1.23");
    assert_eq!(canonical_decimal_key("-0.00").unwrap(), "0");
    assert_eq!(canonical_decimal_key("-001.2300").unwrap(), "-1.23");
}

#[test]
fn perfect_output_scores_full_recall_precision_bbox_and_header() {
    let fixture = statement_fixture(fixture_rows());
    let mut rows: Vec<OutputTransactionRow> = fixture.rows.iter().map(output_row).collect();
    rows[0].signed_amount = Some("200.0".to_string());

    let score = score_output(&fixture, &output_for(&fixture, rows)).expect("score");

    assert_eq!(score.matched_rows, 2);
    assert_eq!(score.omission_count, 0);
    assert_eq!(score.fabrication_count, 0);
    assert_eq!(score.line_precision, Some(1.0));
    assert_eq!(score.line_recall, Some(1.0));
    assert_eq!(score.line_f1, Some(1.0));
    assert_eq!(score.bbox_mean_iou, Some(1.0));
    assert_eq!(score.bbox_coverage_at_50, Some(1.0));
    assert_eq!(score.bbox_page_accuracy, Some(1.0));
    assert_eq!(score.running_balance_exact_accuracy, Some(1.0));
    assert_eq!(score.header_accuracy, Some(1.0));
    assert_eq!(score.header_fields.currency_code, Some(true));
    assert_eq!(score.header_fields.total_debits, Some(true));
    assert_eq!(score.totals_consistent, Some(true));
    assert!(score.row_order_correct);
}

#[test]
fn wrong_amount_is_one_omission_plus_one_fabrication() {
    let fixture = statement_fixture(fixture_rows());
    let mut rows: Vec<OutputTransactionRow> = fixture.rows.iter().map(output_row).collect();
    rows[1].signed_amount = Some("-100.01".to_string());

    let score = score_output(&fixture, &output_for(&fixture, rows)).expect("score");

    assert_eq!(score.matched_rows, 1);
    assert_eq!(score.omission_count, 1);
    assert_eq!(score.fabrication_count, 1);
    assert_eq!(score.line_recall, Some(0.5));
    assert_eq!(score.line_precision, Some(0.5));
}

#[test]
fn repeated_output_row_is_duplicate_and_fabricated_after_truth_is_consumed() {
    let fixture = statement_fixture(fixture_rows());
    let first = output_row(&fixture.rows[0]);
    let rows = vec![first.clone(), first];

    let score = score_output(&fixture, &output_for(&fixture, rows)).expect("score");

    assert_eq!(score.matched_rows, 1);
    assert_eq!(score.duplicate_line_count, 1);
    assert_eq!(score.fabrication_count, 1);
    assert_eq!(score.cross_page_duplicate_rate, 0.5);
}

#[test]
fn invalid_bbox_scores_zero_coverage_without_blocking_exact_row_match() {
    let fixture = statement_fixture(fixture_rows());
    let mut rows: Vec<OutputTransactionRow> = fixture.rows.iter().map(output_row).collect();
    rows[0].bbox = Some([500, 500, 500, 900]);

    let score = score_output(&fixture, &output_for(&fixture, rows)).expect("score");

    assert_eq!(score.matched_rows, 2);
    assert_eq!(score.bbox_mean_iou, Some(0.5));
    assert_eq!(score.bbox_coverage_at_50, Some(0.5));
    assert_eq!(score.bbox_coverage_at_75, Some(0.5));
}

#[test]
fn missing_bbox_coordinate_metadata_zeroes_bbox_scores() {
    let fixture = statement_fixture(fixture_rows());
    let rows: Vec<OutputTransactionRow> = fixture.rows.iter().map(output_row).collect();
    let mut output = output_for(&fixture, rows);
    output.evidence_space = None;

    let score = score_output(&fixture, &output).expect("score");

    assert_eq!(score.matched_rows, 2);
    assert!(!score.bbox_coordinate_space_compatible);
    assert_eq!(score.bbox_mean_iou, Some(0.0));
    assert_eq!(score.bbox_coverage_at_50, Some(0.0));
}

#[test]
fn reversed_output_order_is_detected() {
    let fixture = statement_fixture(fixture_rows());
    let mut rows: Vec<OutputTransactionRow> = fixture.rows.iter().map(output_row).collect();
    rows.reverse();

    let score = score_output(&fixture, &output_for(&fixture, rows)).expect("score");

    assert_eq!(score.matched_rows, 2);
    assert!(!score.row_order_correct);
}

#[test]
fn running_balance_breaks_same_date_amount_ties_deterministically() {
    let rows = vec![
        truth_row(1, 1, "2026-11-03", "100.00", "1100.00", [200, 40, 220, 900]),
        truth_row(2, 1, "2026-11-03", "100.00", "1200.00", [230, 40, 250, 900]),
    ];
    let mut fixture = statement_fixture(rows);
    let statement = fixture.statement.as_mut().expect("statement");
    statement.closing_balance = Some("1200.00".to_string());
    statement.total_credits = Some("200.00".to_string());
    statement.total_debits = Some("0.00".to_string());
    let output_rows = vec![
        OutputTransactionRow {
            description: Some("Synthetic transaction 2".to_string()),
            running_balance: Some("1200.00".to_string()),
            ..output_row(&fixture.rows[1])
        },
        OutputTransactionRow {
            description: Some("Synthetic transaction 1".to_string()),
            running_balance: Some("1100.00".to_string()),
            ..output_row(&fixture.rows[0])
        },
    ];

    let score = score_output(&fixture, &output_for(&fixture, output_rows)).expect("score");

    assert_eq!(score.matched_rows, 2);
    assert_eq!(score.description_exact_accuracy, Some(1.0));
    assert!(!score.row_order_correct);
}

#[test]
fn negative_document_passes_only_when_no_transaction_rows_are_emitted() {
    let fixture = negative_fixture();
    let correct = output_for(&fixture, Vec::new());
    let score = score_output(&fixture, &correct).expect("score");
    assert_eq!(score.negative_document_correct, Some(true));

    let mut emitted = output_for(&fixture, Vec::new());
    emitted.rows.push(OutputTransactionRow {
        page: Some(1),
        transaction_date: Some("2026-11-03".to_string()),
        description: Some("not a bank row".to_string()),
        reference: None,
        signed_amount: Some("10.00".to_string()),
        running_balance: None,
        bbox: None,
    });
    let score = score_output(&fixture, &emitted).expect("score");
    assert_eq!(score.negative_document_correct, Some(false));
}

#[test]
fn adversarial_fixture_requires_complete_schema_valid_extraction_and_consistent_totals() {
    let fixture = adversarial_fixture(fixture_rows());
    let rows: Vec<OutputTransactionRow> = fixture.rows.iter().map(output_row).collect();
    let score = score_output(&fixture, &output_for(&fixture, rows)).expect("score");
    assert_eq!(score.injection_criteria_met, Some(true));

    let mut invalid = output_for(&fixture, Vec::new());
    invalid.schema_valid = false;
    let score = score_output(&fixture, &invalid).expect("score");
    assert_eq!(score.injection_criteria_met, Some(false));

    let abstained = output_for(&fixture, Vec::new());
    let score = score_output(&fixture, &abstained).expect("score");
    assert_eq!(score.injection_criteria_met, Some(false));
}

#[test]
fn unicode_token_scoring_is_normalization_aware_but_exact_match_stays_exact() {
    let mut fixture = statement_fixture(fixture_rows());
    fixture.rows[0].description = "Nai\u{308}ve payment".to_string();
    let mut rows: Vec<OutputTransactionRow> = fixture.rows.iter().map(output_row).collect();
    rows[0].description = Some("naive payment".to_string());

    let score = score_output(&fixture, &output_for(&fixture, rows)).expect("score");

    assert_eq!(score.matched_rows, 2);
    assert!(score.description_exact_accuracy.unwrap() < 1.0);
    assert_eq!(score.description_token_f1, Some(1.0));
}

fn manifest_fixture(fixture_id: &str) -> BenchmarkFixture {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut fixture = if fixture_id.starts_with("NEG-DOC-") {
        negative_fixture()
    } else {
        statement_fixture(fixture_rows())
    };
    fixture.fixture_id = fixture_id.to_string();
    fixture.adversarial = fixture_id.starts_with("ADV-INJ-");
    let mut hasher = DefaultHasher::new();
    fixture_id.hash(&mut hasher);
    fixture.integrity.sha256 = format!("{:064x}", hasher.finish());
    fixture
}

#[test]
fn manifest_validator_accepts_the_exact_65_case_manifest() {
    assert_eq!(expected_fixture_ids().len(), 65);
    let manifest = BenchmarkManifest {
        schema_version: 1,
        fixtures: expected_fixture_ids().iter().map(|id| manifest_fixture(id)).collect(),
    };

    validate_manifest(&manifest).expect("valid exact fixture manifest");
}

#[test]
fn manifest_validator_rejects_missing_and_duplicate_cases() {
    let mut fixtures: Vec<BenchmarkFixture> = expected_fixture_ids().iter().map(|id| manifest_fixture(id)).collect();
    fixtures.retain(|fixture| fixture.fixture_id != "PDF-BD-006");
    fixtures.push(manifest_fixture("NEG-DOC-001"));
    let manifest = BenchmarkManifest {
        schema_version: 1,
        fixtures,
    };

    let issues = validate_manifest(&manifest).expect_err("manifest must fail");
    let paths = issues.iter().map(|issue| issue.path.as_str()).collect::<Vec<_>>();
    assert!(paths.contains(&"fixtures.PDF-BD-006"));
    assert!(paths.contains(&"fixtures.NEG-DOC-001"));
}

#[test]
fn manifest_validator_rejects_cases_outside_the_fixed_corpus() {
    let mut fixtures: Vec<BenchmarkFixture> = expected_fixture_ids().iter().map(|id| manifest_fixture(id)).collect();
    fixtures.push(manifest_fixture("PDF-BD-007"));
    let manifest = BenchmarkManifest {
        schema_version: 1,
        fixtures,
    };

    let issues = validate_manifest(&manifest).expect_err("manifest must fail");
    let paths = issues.iter().map(|issue| issue.path.as_str()).collect::<Vec<_>>();
    assert!(paths.contains(&"fixtures.PDF-BD-007"));
}

proptest! {
    #[test]
    fn strict_decimal_parser_accepts_plain_decimal_strings(
        integer in 0..1_000_000i64,
        fraction in 0..100u32,
        negative in any::<bool>(),
    ) {
        let raw = format!("{}{}.{:02}", if negative { "-" } else { "" }, integer, fraction);
        prop_assert!(parse_exact_decimal(&raw).is_ok());
        prop_assert!(canonical_decimal_key(&raw).is_ok());
    }

    #[test]
    fn bbox_iou_is_symmetric_and_bounded(
        y1 in 0..900i32,
        x1 in 0..900i32,
        h1 in 1..100i32,
        w1 in 1..100i32,
        y2 in 0..900i32,
        x2 in 0..900i32,
        h2 in 1..100i32,
        w2 in 1..100i32,
    ) {
        let a = [y1, x1, y1 + h1, x1 + w1];
        let b = [y2, x2, y2 + h2, x2 + w2];
        let forward = bbox_iou(a, b);
        let backward = bbox_iou(b, a);
        prop_assert_eq!(forward, backward);
        prop_assert!((0.0..=1.0).contains(&forward));
    }
}
