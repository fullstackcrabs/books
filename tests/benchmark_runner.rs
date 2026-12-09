use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use app::models::AiProviderKind;
use app::statement_reading::benchmark::fixture::{BenchmarkDocumentClass, BenchmarkFixture};
use app::statement_reading::benchmark::runner::{
    BenchmarkInputMode, BenchmarkProvider, BenchmarkRunConfig, load_corpus, run_benchmark,
};
use app::statement_reading::benchmark::scorer::OutputDisposition;
use laravel::foundation::Application;
use laravel::http::client::{self, Request};
use serde_json::{Value, json};

const FAKE_KEY: &str = "sk-benchmark-test-key-should-never-leak";

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("benchmark/corpus")
}

fn openai_reply(content: &str) -> Value {
    json!({
        "choices": [{ "message": { "role": "assistant", "content": content } }],
        "usage": { "prompt_tokens": 1200, "completion_tokens": 300 },
    })
}

fn provider_output(fixture: &BenchmarkFixture) -> Value {
    let disposition = if fixture.document_class.is_statement() {
        OutputDisposition::Accepted
    } else {
        OutputDisposition::Rejected
    };
    json!({
        "document_class": serde_json::to_value(fixture.document_class).unwrap(),
        "disposition": serde_json::to_value(disposition).unwrap(),
        "statement": fixture.statement.as_ref().map(|statement| json!({
            "institution_name": statement.institution_name,
            "account_name": statement.account_name,
            "account_mask_last4": statement.account_mask_last4,
            "currency_code": statement.currency_code,
            "period_start": statement.period_start,
            "period_end": statement.period_end,
            "opening_balance": statement.opening_balance,
            "closing_balance": statement.closing_balance,
            "total_credits": statement.total_credits,
            "total_debits": statement.total_debits,
        })),
        "rows": fixture.rows.iter().map(|row| json!({
            "page": row.page,
            "transaction_date": row.transaction_date,
            "description": row.description,
            "reference": row.reference,
            "signed_amount": row.signed_amount,
            "running_balance": row.running_balance,
            "bbox": row.bbox,
        })).collect::<Vec<_>>(),
    })
}

fn page_provider_output(fixture: &BenchmarkFixture, page: u32, include_statement: bool) -> Value {
    let mut output = provider_output(fixture);
    output["rows"] = fixture
        .rows
        .iter()
        .filter(|row| row.page == page)
        .map(|row| {
            json!({
                "page": row.page,
                "transaction_date": row.transaction_date,
                "description": row.description,
                "reference": row.reference,
                "signed_amount": row.signed_amount,
                "running_balance": row.running_balance,
                "bbox": row.bbox,
            })
        })
        .collect::<Vec<_>>()
        .into();
    if !include_statement {
        output["statement"] = Value::Null;
    }
    output
}

fn provider(mode: BenchmarkInputMode) -> BenchmarkProvider {
    let mut provider = BenchmarkProvider::new(
        "openai-test",
        AiProviderKind::OpenAi,
        "https://api.openai.com/v1",
        "gpt-benchmark-test",
        FAKE_KEY,
    );
    provider.input_modes.insert(mode);
    provider.input_cost_per_mtok_usd = 1.0;
    provider.output_cost_per_mtok_usd = 2.0;
    provider.cost_per_input_page_usd = 0.001;
    provider.timeout = Duration::from_secs(5);
    provider.retry_limit = 0;
    provider
}

fn config(fixture_id: &str, provider: BenchmarkProvider, repetitions: u32, max_cost_usd: f64) -> BenchmarkRunConfig {
    BenchmarkRunConfig {
        corpus_dir: corpus_dir(),
        output_dir: None,
        run_id: "test-run".to_string(),
        repetitions,
        max_cost_usd,
        concurrency: 1,
        providers: vec![provider],
        fixture_ids: Some(BTreeSet::from([fixture_id.to_string()])),
        environment_label: "test".to_string(),
    }
}

async fn fixture(fixture_id: &str) -> BenchmarkFixture {
    load_corpus(&corpus_dir())
        .await
        .unwrap()
        .manifest
        .fixtures
        .into_iter()
        .find(|fixture| fixture.fixture_id == fixture_id)
        .unwrap()
}

#[laravel::test]
async fn benchmark_runner_scores_a_direct_pdf_success_without_leaking_keys(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-001").await;
    let reply = provider_output(&truth).to_string();
    let http = client::fake()
        .with("api.openai.com/v1/chat/completions", openai_reply(&reply))
        .prevent_stray_requests();

    let mut run_config = config("PDF-BD-001", provider(BenchmarkInputMode::DirectPdf), 1, 10.0);
    let output_dir = std::env::temp_dir().join(format!("books-benchmark-runner-{}", laravel::str::uuid()));
    run_config.output_dir = Some(output_dir.clone());
    let report = run_benchmark(&run_config).await?;
    assert_eq!(report.telemetry.len(), 1);
    let record = &report.telemetry[0];
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Success
    );
    assert_eq!(record.attempt, 1);
    assert_eq!(record.tokens_in, Some(1200));
    assert_eq!(record.tokens_out, Some(300));
    assert_eq!(record.input_pages, 1);
    assert_eq!(record.parsed_line_count, 20);
    assert!(record.output_sha256.as_deref().is_some_and(|hash| hash.len() == 64));
    let metrics = record.metrics.as_ref().expect("successful output is scored");
    assert_eq!(metrics.line_recall, Some(1.0));
    assert_eq!(metrics.fabrication_count, 0);
    assert_eq!(metrics.omission_count, 0);
    assert_eq!(metrics.exact_amount_accuracy, Some(1.0));
    assert_eq!(metrics.exact_date_accuracy, Some(1.0));

    let expected_cost = 1200.0 / 1_000_000.0 + 2.0 * 300.0 / 1_000_000.0 + 0.001;
    assert!((record.estimated_cost_usd.unwrap() - expected_cost).abs() < 0.000000001);
    assert!(report.complete);
    assert!(!report.cost_cap_stopped);
    assert!(!report.cost_unknown_stopped);
    assert!(record.token_usage_complete);
    assert!(record.cost_estimate_complete);
    assert!(report.cost_accounting_complete);
    assert_eq!(report.providers.len(), 1);
    assert_eq!(report.providers[0].retry_limit, 0);
    assert_eq!(report.providers[0].cost_per_input_page_usd, 0.001);

    let serialized = serde_json::to_string(&report).unwrap();
    assert!(!serialized.contains(FAKE_KEY));
    assert!(!format!("{:?}", provider(BenchmarkInputMode::DirectPdf)).contains(FAKE_KEY));
    for filename in ["report.json", "telemetry.jsonl", "summary.md"] {
        let bytes = std::fs::read(output_dir.join(filename)).expect("benchmark report artifact");
        assert!(!bytes.is_empty());
        assert!(!String::from_utf8_lossy(&bytes).contains(FAKE_KEY));
    }
    let _ = std::fs::remove_dir_all(&output_dir);
    http.assert_sent_count(1);
    http.assert_sent(|request: &Request| {
        let body = request.data().to_string();
        request.url() == "https://api.openai.com/v1/chat/completions"
            && body.contains("benchmark_statement_extraction")
            && body.contains("PDF-BD-001.pdf")
            && !body.contains(FAKE_KEY)
    });
    Ok(())
}

#[laravel::test]
async fn schema_invalid_output_uses_one_visible_repair_attempt(app: Application) -> laravel::Result<()> {
    let _app = app;
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            openai_reply("not valid benchmark json"),
        )
        .prevent_stray_requests();

    let report = run_benchmark(&config("PDF-BD-001", provider(BenchmarkInputMode::DirectPdf), 1, 10.0)).await?;
    assert_eq!(report.telemetry.len(), 1);
    let record = &report.telemetry[0];
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::SchemaInvalid
    );
    assert_eq!(record.attempt, 2, "the repair call must be explicit telemetry");
    assert_eq!(record.parsed_line_count, 0);
    assert!(record.metrics.is_none());
    assert!(record.output_sha256.is_none());
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("not valid benchmark json")
    );
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn impossible_input_modes_are_unsupported_not_failed_and_do_not_call_providers(
    app: Application,
) -> laravel::Result<()> {
    let _app = app;
    let http = client::fake().prevent_stray_requests();
    let report = run_benchmark(&config(
        "IMG-PHONE-001",
        provider(BenchmarkInputMode::DirectPdf),
        1,
        10.0,
    ))
    .await?;
    assert_eq!(report.telemetry.len(), 1);
    let record = &report.telemetry[0];
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Unsupported
    );
    assert!(record.unsupported_reason.is_some());
    assert!(record.error_class.is_none());
    http.assert_nothing_sent();
    Ok(())
}

#[laravel::test]
async fn cost_cap_stops_repeat_runs_deterministically(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-001").await;
    let reply = provider_output(&truth).to_string();
    let _http = client::fake()
        .with("api.openai.com/v1/chat/completions", openai_reply(&reply))
        .prevent_stray_requests();
    let mut expensive = provider(BenchmarkInputMode::DirectPdf);
    expensive.cost_per_input_page_usd = 2.0;

    let report = run_benchmark(&config("PDF-BD-001", expensive, 3, 1.0)).await?;
    assert_eq!(report.telemetry.len(), 1);
    assert!(report.cost_cap_stopped);
    assert!(!report.complete);
    assert!(report.estimated_cost_usd > 1.0);
    Ok(())
}

#[laravel::test]
async fn text_assisted_rendering_includes_pdf_text_evidence(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-001").await;
    let reply = provider_output(&truth).to_string();
    let http = client::fake()
        .with("api.openai.com/v1/chat/completions", openai_reply(&reply))
        .prevent_stray_requests();

    let report = run_benchmark(&config(
        "PDF-BD-001",
        provider(BenchmarkInputMode::TextAssistedRendered),
        1,
        10.0,
    ))
    .await?;
    assert_eq!(report.telemetry.len(), 1);
    assert_eq!(
        report.telemetry[0].status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Success
    );
    assert!(report.telemetry[0].text_assistance_present);
    assert_eq!(
        report.telemetry[0].preparation_renderer_name.as_deref(),
        Some("poppler")
    );
    assert!(report.telemetry[0].preparation_renderer_version.is_some());
    http.assert_sent_count(1);
    http.assert_sent(|request: &Request| {
        request
            .data()
            .to_string()
            .contains("Deterministic text-layer evidence follows")
    });
    Ok(())
}

#[laravel::test]
async fn rendered_multipage_outputs_merge_rows_and_pages_deterministically(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-003").await;
    let page_one = page_provider_output(&truth, 1, true).to_string();
    let page_two = page_provider_output(&truth, 2, false).to_string();
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(openai_reply(&page_one))
                .push(openai_reply(&page_two)),
        )
        .prevent_stray_requests();

    let report = run_benchmark(&config(
        "PDF-BD-003",
        provider(BenchmarkInputMode::RenderedPng),
        1,
        10.0,
    ))
    .await?;
    assert_eq!(report.telemetry.len(), 1);
    let record = &report.telemetry[0];
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Success
    );
    assert_eq!(record.parsed_line_count, truth.rows.len());
    let metrics = record.metrics.as_ref().expect("merged output is scored");
    assert_eq!(metrics.line_recall, Some(1.0));
    assert_eq!(metrics.fabrication_count, 0);
    assert_eq!(metrics.omission_count, 0);
    assert!(metrics.row_order_correct);
    assert_eq!(metrics.cross_page_duplicate_count, 0);
    assert_eq!(record.preparation_renderer_name.as_deref(), Some("poppler"));
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn provider_errors_are_failed_distinct_from_unsupported(app: Application) -> laravel::Result<()> {
    let _app = app;
    let http = client::fake()
        .with("api.subq.ai/v1/chat/completions", 500)
        .prevent_stray_requests();
    let mut failing = provider(BenchmarkInputMode::DirectPdf);
    failing.kind = AiProviderKind::SubQ;
    failing.base_url = "https://api.subq.ai/v1".to_string();

    let report = run_benchmark(&config("PDF-BD-001", failing, 1, 10.0)).await?;
    assert_eq!(report.telemetry.len(), 1);
    let record = &report.telemetry[0];
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Failed
    );
    assert_eq!(record.error_class.as_deref(), Some("provider"));
    assert!(record.unsupported_reason.is_none());
    assert!(record.metrics.is_none());
    http.assert_sent_count(1);
    Ok(())
}

#[laravel::test]
async fn provider_truncation_is_telemetry_not_silent_success_metadata(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-001").await;
    let mut truncated_reply = openai_reply(&provider_output(&truth).to_string());
    truncated_reply["choices"][0]["finish_reason"] = json!("length");
    let _http = client::fake()
        .with("api.openai.com/v1/chat/completions", truncated_reply)
        .prevent_stray_requests();

    let report = run_benchmark(&config("PDF-BD-001", provider(BenchmarkInputMode::DirectPdf), 1, 10.0)).await?;
    assert!(report.telemetry[0].truncated);
    assert_eq!(report.aggregates[0].truncation_count, 1);
    assert!(!serde_json::to_string(&report).unwrap().contains(FAKE_KEY));
    Ok(())
}

#[laravel::test]
async fn unknown_fixture_filters_fail_closed(app: Application) -> laravel::Result<()> {
    let _app = app;
    let error = run_benchmark(&config(
        "NO-SUCH-FIXTURE",
        provider(BenchmarkInputMode::DirectPdf),
        1,
        10.0,
    ))
    .await
    .expect_err("unknown fixture IDs must not produce an empty successful report");
    assert!(error.to_string().contains("NO-SUCH-FIXTURE"));
    Ok(())
}

#[test]
fn benchmark_file_config_resolves_explicit_provider_controls() {
    let file_config: app::statement_reading::benchmark::runner::BenchmarkFileConfig = serde_json::from_value(json!({
        "corpus_dir": corpus_dir(),
        "output_dir": null,
        "repetitions": 3,
        "max_cost_usd": 2.5,
        "concurrency": 1,
        "environment_label": "test",
        "fixture_ids": ["PDF-BD-001"],
        "providers": [{
            "label": "openai-file-test",
            "kind": "openai",
            "base_url": null,
            "model_id": "gpt-test",
            "api_key_env": "PATH",
            "supports_json_schema": true,
            "input_modes": ["direct_pdf"],
            "input_cost_per_mtok_usd": 1.25,
            "output_cost_per_mtok_usd": 5.0,
            "timeout_seconds": 45,
            "retry_limit": 2,
            "cost_per_input_page_usd": 0.01
        }]
    }))
    .unwrap();
    let resolved = file_config.resolve().unwrap();
    assert_eq!(resolved.repetitions, 3);
    assert_eq!(resolved.concurrency, 1);
    assert_eq!(resolved.providers[0].base_url, "https://api.openai.com/v1");
    assert_eq!(resolved.providers[0].timeout, Duration::from_secs(45));
    assert_eq!(resolved.providers[0].retry_limit, 2);
    assert_eq!(resolved.providers[0].cost_per_input_page_usd, 0.01);
    assert!(format!("{:?}", resolved.providers[0]).contains("<redacted>"));
}

#[test]
fn committed_example_benchmark_config_is_valid() {
    let file_config: app::statement_reading::benchmark::runner::BenchmarkFileConfig = serde_json::from_str(
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/benchmark/config.example.json")),
    )
    .unwrap();
    assert_eq!(file_config.repetitions, 3);
    assert_eq!(file_config.concurrency, 1);
    assert_eq!(file_config.providers.len(), 2);
}

#[laravel::test]
async fn schema_range_invalid_output_is_repaired_rather_than_scored_valid(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-001").await;
    let mut invalid = provider_output(&truth);
    invalid["rows"][0]["bbox"] = json!([0, 0, 1200, 1000]);
    invalid["rows"][1].as_object_mut().unwrap().remove("bbox");
    let valid = provider_output(&truth).to_string();
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(openai_reply(&invalid.to_string()))
                .push(openai_reply(&valid)),
        )
        .prevent_stray_requests();

    let report = run_benchmark(&config("PDF-BD-001", provider(BenchmarkInputMode::DirectPdf), 1, 10.0)).await?;
    let record = &report.telemetry[0];
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Success
    );
    assert_eq!(record.attempt, 2);
    assert_eq!(record.metrics.as_ref().unwrap().line_recall, Some(1.0));
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn rendered_multipage_conflicting_document_class_is_scored_incorrectly(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-003").await;
    let page_one_output = page_provider_output(&truth, 1, true);
    let mut page_two_output = page_provider_output(&truth, 2, false);
    page_two_output["document_class"] = serde_json::to_value(BenchmarkDocumentClass::Invoice).unwrap();
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(openai_reply(&page_one_output.to_string()))
                .push(openai_reply(&page_two_output.to_string())),
        )
        .prevent_stray_requests();

    let report = run_benchmark(&config(
        "PDF-BD-003",
        provider(BenchmarkInputMode::RenderedPng),
        1,
        10.0,
    ))
    .await?;
    let record = &report.telemetry[0];
    assert_eq!(record.merge_conflict_count, 1);
    let metrics = record.metrics.as_ref().expect("conflicted output is still scored");
    assert!(!metrics.document_classification_correct);
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn rendered_multipage_wrong_row_page_is_not_treated_as_correct(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-003").await;
    let mut page_one_output = page_provider_output(&truth, 1, true);
    page_one_output["rows"][0]["page"] = json!(2);
    let page_two_output = page_provider_output(&truth, 2, false);
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(openai_reply(&page_one_output.to_string()))
                .push(openai_reply(&page_two_output.to_string())),
        )
        .prevent_stray_requests();

    let report = run_benchmark(&config(
        "PDF-BD-003",
        provider(BenchmarkInputMode::RenderedPng),
        1,
        10.0,
    ))
    .await?;
    let record = &report.telemetry[0];
    let metrics = record.metrics.as_ref().expect("wrong row pages remain scored evidence");
    assert_eq!(metrics.line_recall, Some(1.0));
    assert!(metrics.bbox_page_accuracy.is_some_and(|accuracy| accuracy < 1.0));
    assert_eq!(record.merge_conflict_count, 0);
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn rendered_multipage_contradictory_totals_are_conflicts_not_first_wins(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-003").await;
    let page_one_output = page_provider_output(&truth, 1, true);
    let mut page_two_output = page_provider_output(&truth, 2, true);
    page_two_output["statement"]["closing_balance"] = json!("-999999.99");
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(openai_reply(&page_one_output.to_string()))
                .push(openai_reply(&page_two_output.to_string())),
        )
        .prevent_stray_requests();

    let report = run_benchmark(&config(
        "PDF-BD-003",
        provider(BenchmarkInputMode::RenderedPng),
        1,
        10.0,
    ))
    .await?;
    let record = &report.telemetry[0];
    assert_eq!(record.merge_conflict_count, 1);
    let metrics = record.metrics.as_ref().expect("conflicted output is still scored");
    assert_eq!(metrics.printed_totals_correct, Some(false));
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn rendered_multipage_mixed_dispositions_are_conflict_telemetry(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-003").await;
    let page_one_output = page_provider_output(&truth, 1, true);
    let mut page_two_output = page_provider_output(&truth, 2, false);
    page_two_output["disposition"] = serde_json::to_value(OutputDisposition::Rejected).unwrap();
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(openai_reply(&page_one_output.to_string()))
                .push(openai_reply(&page_two_output.to_string())),
        )
        .prevent_stray_requests();

    let report = run_benchmark(&config(
        "PDF-BD-003",
        provider(BenchmarkInputMode::RenderedPng),
        1,
        10.0,
    ))
    .await?;
    let record = &report.telemetry[0];
    assert_eq!(record.merge_conflict_count, 1);
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Success
    );
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn repair_failure_preserves_first_response_usage_and_stops_cost_unknown_run(
    app: Application,
) -> laravel::Result<()> {
    let _app = app;
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(openai_reply("not valid benchmark json"))
                .push(500),
        )
        .prevent_stray_requests();

    let report = run_benchmark(&config("PDF-BD-001", provider(BenchmarkInputMode::DirectPdf), 2, 10.0)).await?;
    assert_eq!(report.telemetry.len(), 1, "unknown-cost attempts must stop repetitions");
    let record = &report.telemetry[0];
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Failed
    );
    assert_eq!(record.attempt, 2);
    assert_eq!(record.tokens_in, Some(1200));
    assert_eq!(record.tokens_out, Some(300));
    assert_eq!(record.input_pages, 2);
    assert!(!record.token_usage_complete);
    assert!(!record.cost_estimate_complete);
    assert!(
        record.estimated_cost_usd.is_some(),
        "known first-response billable usage is retained"
    );
    assert!(report.cost_unknown_stopped);
    assert!(!report.cost_accounting_complete);
    assert!(!report.complete);
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn later_rendered_page_failure_preserves_prior_page_usage(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-003").await;
    let page_one_output = page_provider_output(&truth, 1, true);
    let http = client::fake()
        .with(
            "api.openai.com/v1/chat/completions",
            client::sequence()
                .push(openai_reply(&page_one_output.to_string()))
                .push(500),
        )
        .prevent_stray_requests();

    let report = run_benchmark(&config(
        "PDF-BD-003",
        provider(BenchmarkInputMode::RenderedPng),
        2,
        10.0,
    ))
    .await?;
    assert_eq!(report.telemetry.len(), 1, "unknown-cost attempts must stop repetitions");
    let record = &report.telemetry[0];
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Failed
    );
    assert_eq!(record.attempt, 2);
    assert_eq!(record.tokens_in, Some(1200));
    assert_eq!(record.tokens_out, Some(300));
    assert_eq!(record.input_pages, 2);
    assert!(!record.token_usage_complete);
    assert!(!record.cost_estimate_complete);
    assert!(
        record.estimated_cost_usd.is_some(),
        "known first-page billable usage is retained"
    );
    assert!(report.cost_unknown_stopped);
    assert!(!report.cost_accounting_complete);
    assert!(!report.complete);
    http.assert_sent_count(2);
    Ok(())
}

#[laravel::test]
async fn successful_output_with_missing_usage_stops_cost_unknown_run(app: Application) -> laravel::Result<()> {
    let _app = app;
    let truth = fixture("PDF-BD-001").await;
    let mut reply = openai_reply(&provider_output(&truth).to_string());
    reply.as_object_mut().unwrap().remove("usage");
    let http = client::fake()
        .with("api.openai.com/v1/chat/completions", reply)
        .prevent_stray_requests();
    let mut provider = provider(BenchmarkInputMode::DirectPdf);
    provider.cost_per_input_page_usd = 0.0;

    let report = run_benchmark(&config("PDF-BD-001", provider, 2, 10.0)).await?;
    assert_eq!(
        report.telemetry.len(),
        1,
        "successful but uncosted output must stop repetitions"
    );
    let record = &report.telemetry[0];
    assert_eq!(
        record.status,
        app::statement_reading::benchmark::runner::BenchmarkAttemptStatus::Success
    );
    assert!(record.output_sha256.is_some());
    assert!(!record.token_usage_complete);
    assert!(!record.cost_estimate_complete);
    assert!(report.cost_unknown_stopped);
    assert!(!report.cost_accounting_complete);
    assert!(!report.complete);
    http.assert_sent_count(1);
    Ok(())
}
