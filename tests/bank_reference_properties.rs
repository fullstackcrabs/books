use app::accounting::bank_reference::{normalize_bank_reference, strong_bank_reference};
use proptest::prelude::*;

#[test]
fn bank_reference_normalization_contract_is_exact() {
    assert_eq!(normalize_bank_reference(" UI-BANK-001 "), "uibank001");
    assert_eq!(normalize_bank_reference("ui bank/001"), "uibank001");
    assert_eq!(normalize_bank_reference("UI\tBANK\n001"), "uibank001");
    assert_eq!(normalize_bank_reference("UI-BANK-001é"), "uibank001");
    assert_eq!(normalize_bank_reference("  "), "");
}

#[test]
fn strong_bank_reference_boundary_examples() {
    for strong in ["UI-BANK-001", "00842177", "abc123xyz", "BPI-2026-0001"] {
        assert_eq!(
            strong_bank_reference(strong),
            Some(normalize_bank_reference(strong)),
            "{strong}"
        );
    }

    for weak in [
        "",
        "   ",
        "abc12",
        "abcdef",
        "payment",
        "receipt",
        "none",
        "null",
        "n/a",
        "test",
        "deposit",
        "withdrawal",
        "transfer",
        "ref",
        "reference",
        "test123",
        "payment1",
        "reference1",
        "receipt001",
        "deposit2024",
        "transfer001",
        "ref12345",
        "000001",
        "00000001",
        "00001111",
        "00123456",
        "1234567",
        "111111",
        "123456",
        "654321",
        "ababab",
        "123123",
        "chk1234",
        "check-00042",
        "cheque 998877",
    ] {
        assert_eq!(strong_bank_reference(weak), None, "{weak}");
    }
}

proptest! {
    #[test]
    fn normalization_is_lowercase_ascii_alphanumeric_and_idempotent(input in proptest::collection::vec(any::<char>(), 0..96).prop_map(|chars| chars.into_iter().collect::<String>())) {
        let normalized = normalize_bank_reference(&input);
        prop_assert!(normalized.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
        prop_assert_eq!(normalize_bank_reference(&normalized), normalized);
    }

    #[test]
    fn strong_references_survive_case_separator_and_punctuation_variants(
        core in "[a-z0-9]{6,24}",
        uppercase in any::<bool>(),
    ) {
        prop_assume!(core.bytes().any(|b| b.is_ascii_digit()));
        prop_assume!(strong_bank_reference(&core).is_some());
        let mut decorated = String::from("  ");
        for (index, ch) in core.chars().enumerate() {
            if index > 0 {
                decorated.push_str(match index % 3 {
                    0 => "-",
                    1 => " / ",
                    _ => "__",
                });
            }
            decorated.push(if uppercase { ch.to_ascii_uppercase() } else { ch });
        }
        decorated.push_str("  ");
        prop_assert_eq!(strong_bank_reference(&decorated), Some(core));
    }

    #[test]
    fn strong_references_always_meet_the_documented_minimum_shape(input in proptest::collection::vec(any::<char>(), 0..96).prop_map(|chars| chars.into_iter().collect::<String>())) {
        if let Some(strong) = strong_bank_reference(&input) {
            prop_assert!(strong.len() >= 6);
            prop_assert!(strong.bytes().any(|b| b.is_ascii_digit()));
            prop_assert_eq!(normalize_bank_reference(&strong), strong);
        }
    }
}
