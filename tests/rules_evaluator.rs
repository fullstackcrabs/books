use app::rules::{
    EvaluationContext, RuleActionFamily, RuleError, RuleOrigin, RuleRowInput, RuleVersion, evaluate_rules,
    normalize_rule_text,
};
use proptest::prelude::*;
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str(include_str!("rules/conformance-v1.json")).expect("valid conformance fixture")
}

fn parse_rule(value: &Value, origin: RuleOrigin, priority: i64) -> Result<RuleVersion, RuleError> {
    RuleVersion::from_json(value, origin, priority)
}

fn generated_rule(vector: &Value) -> Value {
    let predicate = serde_json::json!({"field":"direction","op":"eq","value":"outflow"});
    match vector["generator"].as_str().unwrap() {
        "depth" => {
            let mut condition = serde_json::json!({"all":[predicate]});
            for _ in 1..vector["depth"].as_u64().unwrap() {
                condition = serde_json::json!({"all":[condition]});
            }
            serde_json::json!({
                "schema_version":1,"evaluator_version":1,"normalizer_version":1,
                "condition":condition,
                "actions":[{"family":"add_tag","tags":["x"]}]
            })
        }
        "nodes" => serde_json::json!({
            "schema_version":1,"evaluator_version":1,"normalizer_version":1,
            "condition":{"all":vec![predicate; vector["nodes"].as_u64().unwrap() as usize]},
            "actions":[{"family":"add_tag","tags":["x"]}]
        }),
        "actions" => serde_json::json!({
            "schema_version":1,"evaluator_version":1,"normalizer_version":1,
            "condition":{"all":[predicate]},
            "actions":vec![serde_json::json!({"family":"add_tag","tags":["x"]}); vector["actions"].as_u64().unwrap() as usize]
        }),
        "in_list" => serde_json::json!({
            "schema_version":1,"evaluator_version":1,"normalizer_version":1,
            "condition":{"all":[{"field":"direction","op":"in","value":vec!["outflow"; vector["values"].as_u64().unwrap() as usize]}]},
            "actions":[{"family":"add_tag","tags":["x"]}]
        }),
        "tags" => serde_json::json!({
            "schema_version":1,"evaluator_version":1,"normalizer_version":1,
            "condition":{"all":[predicate]},
            "actions":[{"family":"add_tag","tags":(0..vector["tags"].as_u64().unwrap()).map(|index| format!("tag{index}")).collect::<Vec<_>>()}]
        }),
        generator => panic!("unknown generated schema vector {generator}"),
    }
}

fn simple_limit_rule(predicates: usize, salt: usize) -> RuleVersion {
    let predicates = (0..predicates)
        .map(|index| serde_json::json!({"field":"description_normalized","op":"contains_token","value":format!("token{index}")}))
        .collect::<Vec<_>>();
    RuleVersion::from_json(
        &serde_json::json!({
            "schema_version":1,"evaluator_version":1,"normalizer_version":1,
            "condition":{"all":predicates},
            "actions":[{"family":"add_tag","tags":[format!("rule{salt}")]}]
        }),
        RuleOrigin::Workspace,
        0,
    )
    .unwrap()
}

fn effect(evaluation: &app::rules::RowEvaluation, family: RuleActionFamily) -> Option<&app::rules::OutputEffect> {
    evaluation.effects.iter().find(|effect| effect.action_family == family)
}

#[test]
fn versioned_conformance_vectors() {
    let fixture = fixture();
    assert_eq!(fixture["version"].as_u64(), Some(1));
    let context = EvaluationContext::new(fixture["workspace_timezone"].as_str().unwrap()).unwrap();
    let rows = &fixture["rows"];
    for vector in fixture["vectors"].as_array().unwrap() {
        let name = vector["name"].as_str().unwrap();
        match vector["kind"].as_str().unwrap() {
            "match" => {
                let parsed = parse_rule(&vector["rule"], RuleOrigin::Workspace, 0)
                    .unwrap_or_else(|err| panic!("{name}: rule should parse: {err}"));
                let row = RuleRowInput::from_json(&rows[vector["row"].as_str().unwrap()])
                    .unwrap_or_else(|err| panic!("{name}: row should parse: {err}"));
                let batch = evaluate_rules(&[parsed], &[row], &context)
                    .unwrap_or_else(|err| panic!("{name}: evaluation should succeed: {err}"));
                assert_eq!(
                    !batch.rows[0].matched_rule_version_hashes.is_empty(),
                    vector["expect"].as_bool().unwrap(),
                    "{name}"
                );
            }
            "schema_error" => {
                let err = parse_rule(&vector["rule"], RuleOrigin::Workspace, 0)
                    .expect_err(&format!("{name}: rule should fail"));
                assert_eq!(err.code, vector["expect_code"].as_str().unwrap(), "{name}: {err}");
            }
            "row_error" => {
                let err = RuleRowInput::from_json(&vector["row"]).expect_err(&format!("{name}: row should fail"));
                assert_eq!(err.code, vector["expect_code"].as_str().unwrap(), "{name}: {err}");
            }
            "generated_schema_error" => {
                let generated = generated_rule(vector);
                let err = parse_rule(&generated, RuleOrigin::Workspace, 0)
                    .expect_err(&format!("{name}: generated rule should fail"));
                assert_eq!(err.code, vector["expect_code"].as_str().unwrap(), "{name}: {err}");
            }
            "evaluation_limit" => {
                let row = RuleRowInput::from_json(&rows["base"]).unwrap();
                let (rule_count, row_count, predicates_per_rule) = match vector["limit"].as_str().unwrap() {
                    "input_rows" => (1, vector["rows"].as_u64().unwrap() as usize, 1),
                    "rules" => (vector["rules"].as_u64().unwrap() as usize, 1, 1),
                    "evaluation_steps" => (
                        vector["rules"].as_u64().unwrap() as usize,
                        vector["rows"].as_u64().unwrap() as usize,
                        vector["predicates_per_rule"].as_u64().unwrap() as usize,
                    ),
                    limit => panic!("unknown evaluation limit {limit}"),
                };
                let rules = (0..rule_count)
                    .map(|index| simple_limit_rule(predicates_per_rule, index))
                    .collect::<Vec<_>>();
                let input_rows = vec![row; row_count];
                let err = evaluate_rules(&rules, &input_rows, &context)
                    .expect_err(&format!("{name}: evaluation should fail"));
                assert_eq!(err.code, vector["expect_code"].as_str().unwrap(), "{name}: {err}");
            }
            "canonical_equivalent" => {
                let left = parse_rule(&vector["left_rule"], RuleOrigin::Workspace, 0)
                    .unwrap_or_else(|err| panic!("{name}: left parse: {err}"));
                let right = parse_rule(&vector["right_rule"], RuleOrigin::Workspace, 0)
                    .unwrap_or_else(|err| panic!("{name}: right parse: {err}"));
                assert_eq!(
                    left.canonical_sha256() == right.canonical_sha256(),
                    vector["expect"].as_bool().unwrap(),
                    "{name}\nleft:  {}\nright: {}",
                    left.canonical_ast_json(),
                    right.canonical_ast_json()
                );
            }
            "canonical_hash" => {
                let parsed = parse_rule(&vector["rule"], RuleOrigin::Workspace, 0)
                    .unwrap_or_else(|err| panic!("{name}: rule should parse: {err}"));
                if vector["expect_sha256"].as_str().unwrap() == "REPLACE_WITH_CANONICAL_HASH" {
                    println!("canonical hash for {name}: {}", parsed.canonical_sha256());
                    println!("canonical json for {name}: {}", parsed.canonical_ast_json());
                }
                assert_eq!(
                    parsed.canonical_sha256(),
                    vector["expect_sha256"].as_str().unwrap(),
                    "{name}"
                );
            }
            "composition" => {
                let mut rules = Vec::new();
                for input in vector["rules"].as_array().unwrap() {
                    rules.push(
                        parse_rule(
                            &input["rule"],
                            RuleOrigin::parse(input["origin"].as_str().unwrap()).unwrap(),
                            input["priority"].as_i64().unwrap(),
                        )
                        .unwrap_or_else(|err| panic!("{name}: composition rule parse: {err}")),
                    );
                }
                let row = RuleRowInput::from_json(&rows[vector["row"].as_str().unwrap()])
                    .unwrap_or_else(|err| panic!("{name}: row should parse: {err}"));
                let batch = evaluate_rules(&rules, std::slice::from_ref(&row), &context)
                    .unwrap_or_else(|err| panic!("{name}: evaluation should succeed: {err}"));
                if vector["check_reverse_order"].as_bool().unwrap_or(false) {
                    let mut reversed_rules = rules.clone();
                    reversed_rules.reverse();
                    let reversed = evaluate_rules(&reversed_rules, std::slice::from_ref(&row), &context)
                        .unwrap_or_else(|err| panic!("{name}: reversed evaluation should succeed: {err}"));
                    assert_eq!(reversed, batch, "{name}: reversed input order");
                }
                let evaluation = &batch.rows[0];
                let expected = &vector["expect"];
                assert_eq!(
                    effect(evaluation, RuleActionFamily::AssignCategory)
                        .and_then(|effect| effect.target_account_id.map(|id| id.to_string())),
                    expected["assign_category"].as_str().map(str::to_owned),
                    "{name}: assign_category; effects={:?}",
                    evaluation.effects
                );
                assert_eq!(
                    effect(evaluation, RuleActionFamily::AssignParty)
                        .and_then(|effect| effect.target_party_id.map(|id| id.to_string())),
                    expected["assign_party"].as_str().map(str::to_owned),
                    "{name}: assign_party"
                );
                assert_eq!(
                    effect(evaluation, RuleActionFamily::AddTag)
                        .map(|effect| effect.tags.clone())
                        .unwrap_or_default(),
                    expected["tags"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|tag| tag.as_str().unwrap().to_owned())
                        .collect::<Vec<_>>(),
                    "{name}: tags"
                );
                assert_eq!(
                    effect(evaluation, RuleActionFamily::RouteReview)
                        .and_then(|effect| effect.target_review_state.map(|state| state.as_str().to_owned())),
                    expected["route_review"].as_str().map(str::to_owned),
                    "{name}: route_review"
                );
                assert_eq!(
                    evaluation
                        .conflicts
                        .iter()
                        .map(|conflict| conflict.action_family.as_str())
                        .collect::<Vec<_>>(),
                    expected["conflict_families"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|family| family.as_str().unwrap())
                        .collect::<Vec<_>>(),
                    "{name}: conflicts"
                );
                if vector["expect_candidate_order"].as_bool().unwrap_or(false) {
                    let keys = evaluation
                        .action_candidates
                        .iter()
                        .map(|candidate| {
                            (
                                candidate.action_family.as_str(),
                                candidate.rule_version_hash.as_str(),
                                candidate.canonical_target_key.as_str(),
                            )
                        })
                        .collect::<Vec<_>>();
                    let mut sorted = keys.clone();
                    sorted.sort();
                    assert_eq!(keys, sorted, "{name}: candidate ordering");
                }
            }
            kind => panic!("unknown vector kind {kind}"),
        }
    }
}

#[test]
fn unicode_normalization_is_nfc_full_casefold_and_tokenized() {
    assert_eq!(
        normalize_rule_text("Cafe\u{301}  GROSSE — Straße!"),
        "café grosse — strasse!"
    );
    assert_eq!(normalize_rule_text("ẞ"), "ss");
}

#[test]
fn repeated_evaluation_and_rule_order_are_deterministic() {
    let fixture = fixture();
    let context = EvaluationContext::new("Asia/Manila").unwrap();
    let row = RuleRowInput::from_json(&fixture["rows"]["base"]).unwrap();
    let composition = fixture["vectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|vector| vector["name"] == "compatible_families_compose_sorted_tags")
        .unwrap();
    let mut rules = composition["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|input| {
            RuleVersion::from_json(
                &input["rule"],
                RuleOrigin::parse(input["origin"].as_str().unwrap()).unwrap(),
                input["priority"].as_i64().unwrap(),
            )
            .unwrap()
        })
        .collect::<Vec<_>>();
    let first = evaluate_rules(&rules, std::slice::from_ref(&row), &context).unwrap();
    for _ in 0..20 {
        assert_eq!(
            evaluate_rules(&rules, std::slice::from_ref(&row), &context).unwrap(),
            first
        );
    }
    rules.reverse();
    assert_eq!(
        evaluate_rules(&rules, std::slice::from_ref(&row), &context).unwrap(),
        first
    );
}

fn amount_hash_rule(amount: &str) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "evaluator_version": 1,
        "normalizer_version": 1,
        "condition": {"all": [{"field":"amount","op":"eq","value":amount,"currency":"PHP"}]},
        "actions": [{"family":"add_tag","tags":["x"]}]
    })
}

proptest! {
    #[test]
    fn equivalent_exact_decimal_representations_canonicalize_to_same_hash(
        integer in 0u32..1_000_000,
        fraction in 0u32..10_000_000,
        scale in 1usize..=7,
    ) {
        let modulus = 10u32.pow(scale as u32);
        let fraction = fraction % modulus;
        let significant = format!("{fraction:0width$}", width = scale);
        let short = format!("{integer}.{significant}");
        let long = format!("{integer}.{significant}{}", "0".repeat(8 - scale));
        let left = RuleVersion::from_json(&amount_hash_rule(&short), RuleOrigin::Workspace, 0).unwrap();
        let right = RuleVersion::from_json(&amount_hash_rule(&long), RuleOrigin::Workspace, 0).unwrap();
        prop_assert_eq!(left.canonical_sha256(), right.canonical_sha256());
    }
}
