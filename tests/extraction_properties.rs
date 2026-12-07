use app::accounting::{Money, parse_strict_decimal};
use app::statement_reading::extraction::{
    AccountCandidate, DocumentType, ExtractionStatus, LineReading, PageInput, PageReading, StatementExtraction,
    assemble, parse_money, valid_bbox,
};
use app::statement_reading::pdf::normalized_bbox;
use laravel::numeric::Decimal;
use laravel::str;
use proptest::prelude::*;

fn reading_line(date: &str, description: &str, amount: &str, balance: &str, bbox: [i32; 4]) -> LineReading {
    LineReading {
        transaction_date: Some(date.to_string()),
        description: Some(description.to_string()),
        reference: None,
        amount: Some(amount.to_string()),
        running_balance: Some(balance.to_string()),
        confidence: Some(0.95),
        bbox: Some(bbox.to_vec()),
    }
}

fn first_page_reading() -> PageReading {
    PageReading {
        document_type: DocumentType::BankStatement,
        is_statement: true,
        statement_score: 0.97,
        institution_name: Some("Bank of the Philippine Islands".to_string()),
        account_name: Some("BPI Corporate Checking".to_string()),
        account_mask_last4: Some("4821".to_string()),
        currency_code: Some("PHP".to_string()),
        period_start: Some("2026-11-01".to_string()),
        period_end: Some("2026-11-30".to_string()),
        opening_balance: Some("100000.00".to_string()),
        closing_balance: Some("103749.50".to_string()),
        total_credits: Some("5000.00".to_string()),
        total_debits: Some("1250.50".to_string()),
        lines: vec![
            reading_line(
                "2026-11-03",
                "Client deposit",
                "5000.00",
                "105000.00",
                [300, 40, 330, 960],
            ),
            reading_line(
                "2026-11-12",
                "MERALCO BILLS PAYMENT",
                "-1250.50",
                "103749.50",
                [340, 40, 370, 960],
            ),
        ],
    }
}

fn continuation_reading() -> PageReading {
    PageReading {
        document_type: DocumentType::BankStatement,
        is_statement: true,
        statement_score: 0.91,
        institution_name: None,
        account_name: None,
        account_mask_last4: None,
        currency_code: None,
        period_start: None,
        period_end: None,
        opening_balance: None,
        closing_balance: None,
        total_credits: None,
        total_debits: None,
        lines: vec![reading_line(
            "2026-11-20",
            "PAGE TWO SERVICE FEE",
            "-10.00",
            "103739.50",
            [380, 40, 410, 960],
        )],
    }
}

fn page_input(index: i32, reading: PageReading) -> PageInput {
    PageInput {
        index,
        width: 1700,
        height: 2200,
        reading: Some(reading),
    }
}

fn bpi_account() -> AccountCandidate {
    AccountCandidate {
        id: str::uuid(),
        name: "BPI Corporate Checking".to_string(),
        account_mask: Some("****4821".to_string()),
        currency_code: "PHP".to_string(),
        is_active: true,
    }
}

fn input_line_key(page: i32, line: &LineReading) -> (i32, String, String, String) {
    (
        page,
        line.transaction_date.clone().unwrap(),
        line.description.clone().unwrap(),
        line.amount.clone().unwrap(),
    )
}

fn output_line_key(line: &app::statement_reading::extraction::ExtractedLine) -> (i32, String, String, String) {
    (
        line.page,
        line.transaction_date.to_string(),
        line.description.clone(),
        line.amount.clone(),
    )
}

fn extraction_for_mask(mask: u8) -> StatementExtraction {
    let mut reading = first_page_reading();
    if mask & 1 != 0 {
        reading.closing_balance = Some("103750.50".to_string());
    }
    if mask & 2 != 0 {
        for line in &mut reading.lines {
            line.bbox = None;
        }
    }
    let accounts = if mask & 4 != 0 { Vec::new() } else { vec![bpi_account()] };
    assemble(&[page_input(0, reading)], &accounts, |_| None)
}

fn failed_check_count(result: &StatementExtraction) -> usize {
    result.checks.iter().filter(|check| !check.passed).count()
}

fn decimal_text(integer: u64, fraction: u32, negative: bool) -> String {
    format!("{}{}.{:08}", if negative { "-" } else { "" }, integer, fraction)
}

const SCALE8: i128 = 100_000_000;

fn decimal_from_scale8(scaled: i128) -> Decimal {
    let negative = scaled < 0;
    let magnitude = scaled.unsigned_abs();
    let integer = magnitude / SCALE8 as u128;
    let fraction = magnitude % SCALE8 as u128;
    format!("{}{integer}.{fraction:08}", if negative { "-" } else { "" })
        .parse()
        .unwrap()
}

fn scaled_decimal_text(text: &str) -> i128 {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (integer, fraction) = unsigned.split_once('.').unwrap();
    assert_eq!(fraction.len(), 8);
    let scaled = integer.parse::<i128>().unwrap() * SCALE8 + fraction.parse::<i128>().unwrap();
    if negative { -scaled } else { scaled }
}

fn independent_half_even_scale8(text: &str) -> Decimal {
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (integer, fraction) = unsigned.split_once('.').unwrap();
    assert!(fraction.len() >= 8);
    let mut scaled = integer.parse::<i128>().unwrap() * SCALE8 + fraction[..8].parse::<i128>().unwrap();

    if fraction.len() > 8 {
        let mut dropped = fraction[8..].bytes();
        let ninth = dropped.next().unwrap() - b'0';
        let rest_nonzero = dropped.any(|digit| digit != b'0');
        if ninth > 5 || (ninth == 5 && (rest_nonzero || scaled % 2 != 0)) {
            scaled += 1;
        }
    }

    decimal_from_scale8(if negative { -scaled } else { scaled })
}

fn half_even_scaled_product_to_scale8(amount_scaled: i128, rate_scaled: i128) -> i128 {
    let negative = (amount_scaled < 0) ^ (rate_scaled < 0);
    let product = amount_scaled.unsigned_abs() * rate_scaled.unsigned_abs();
    let divisor = SCALE8 as u128;
    let quotient = product / divisor;
    let remainder = product % divisor;
    let half = divisor / 2;
    let rounded = if remainder > half || (remainder == half && quotient % 2 == 1) {
        quotient + 1
    } else {
        quotient
    } as i128;

    if negative { -rounded } else { rounded }
}

fn scale8_text(scaled: u64) -> String {
    format!("{}.{:08}", scaled / 100_000_000, scaled % 100_000_000)
}

#[test]
fn valid_bbox_rejects_extreme_coordinates_without_overflow() {
    assert_eq!(valid_bbox(&[i32::MIN, 0, i32::MAX, 1]), None);
    assert_eq!(valid_bbox(&[i32::MIN, i32::MIN, i32::MAX, i32::MAX]), None);
}

#[test]
fn strict_money_decimal_uses_half_even_at_ninth_digit_boundary() {
    // `Decimal::round` is explicitly half-even; these cases pin that contract independently of the implementation.
    for (raw, expected) in [
        ("1.000000004", "1.00000000"),
        ("1.000000005", "1.00000000"),
        ("1.000000015", "1.00000002"),
        ("1.0000000051", "1.00000001"),
        ("1.000000006", "1.00000001"),
        ("-1.000000005", "-1.00000000"),
        ("-1.000000015", "-1.00000002"),
        ("0.999999995", "1.00000000"),
        ("1.23456789", "1.23456789"),
    ] {
        assert_eq!(parse_strict_decimal(raw).unwrap(), expected.parse::<Decimal>().unwrap());
    }
}

#[test]
fn money_conversion_uses_half_even_at_scale_eight_and_rejects_negative_rates() {
    for (amount, rate, expected) in [
        ("0.00000001", "0.50000000", "0.00000000"),
        ("0.00000001", "1.50000000", "0.00000002"),
        ("0.00000002", "1.50000000", "0.00000003"),
        ("0.00000003", "1.50000000", "0.00000004"),
        ("-0.00000001", "1.50000000", "-0.00000002"),
        ("0.99999999", "1.00000001", "1.00000000"),
    ] {
        let money = Money::parse(amount, "PHP").unwrap();
        let rate: Decimal = rate.parse().unwrap();
        assert_eq!(
            money.convert(&rate, "USD").unwrap().amount(),
            &expected.parse::<Decimal>().unwrap()
        );
    }

    let money = Money::parse("1.00000000", "PHP").unwrap();
    assert!(money.convert(&Decimal::from(0_i64), "USD").is_err());
    assert!(money.convert(&Decimal::from(-1_i64), "USD").is_err());
}

proptest! {
    #[test]
    fn assemble_preserves_input_page_and_line_order(
        reverse_pages in any::<bool>(),
        swap_first_page_lines in any::<bool>(),
        duplicate_first_line in any::<bool>(),
        make_second_line_unreadable in any::<bool>(),
    ) {
        let mut first = first_page_reading();
        if swap_first_page_lines {
            first.lines.swap(0, 1);
        }
        if make_second_line_unreadable {
            first.lines[1].description = None;
        }
        if duplicate_first_line {
            let duplicate = first.lines[0].clone();
            first.lines.push(duplicate);
        }
        let mut pages = vec![page_input(0, first), page_input(1, continuation_reading())];
        if reverse_pages {
            pages.reverse();
        }

        let expected_page_indexes: Vec<i32> = pages.iter().map(|page| page.index).collect();
        let expected_lines: Vec<_> = pages
            .iter()
            .flat_map(|page| {
                page.reading
                    .as_ref()
                    .unwrap()
                    .lines
                    .iter()
                    .filter(|line| {
                        line.transaction_date.is_some() && line.description.is_some() && line.amount.is_some()
                    })
                    .map(move |line| input_line_key(page.index, line))
            })
            .collect();

        let result = assemble(&pages, &[bpi_account()], |_| None);

        prop_assert_eq!(result.status, ExtractionStatus::Completed);
        prop_assert_eq!(
            result.pages.iter().map(|page| page.index).collect::<Vec<_>>(),
            expected_page_indexes
        );
        prop_assert_eq!(
            result.lines.iter().map(output_line_key).collect::<Vec<_>>(),
            expected_lines
        );
    }

    #[test]
    fn exact_duplicate_rows_are_flagged_not_dropped(extra_duplicates in 0usize..=3) {
        let mut reading = first_page_reading();
        for _ in 0..extra_duplicates {
            let duplicate = reading.lines[0].clone();
            reading.lines.push(duplicate);
        }
        let expected_len = reading.lines.len();

        let result = assemble(&[page_input(0, reading)], &[bpi_account()], |_| None);

        prop_assert_eq!(result.status, ExtractionStatus::Completed);
        prop_assert_eq!(result.lines.len(), expected_len);
        prop_assert_eq!(
            result
                .lines
                .iter()
                .filter(|line| line.flags.iter().any(|flag| flag == "possible_duplicate"))
                .count(),
            extra_duplicates
        );
    }

    #[test]
    fn extraction_quality_degradations_never_increase_confidence_or_passing_checks(
        mask in 0u8..7,
        unset_choice in 0usize..3,
    ) {
        let unset_bits: Vec<u8> = (0u8..3).filter(|bit| mask & (1_u8 << bit) == 0).collect();
        let bit = 1_u8 << unset_bits[unset_choice % unset_bits.len()];
        let before = extraction_for_mask(mask);
        let after = extraction_for_mask(mask | bit);

        prop_assert_eq!(before.status, ExtractionStatus::Completed);
        prop_assert_eq!(after.status, ExtractionStatus::Completed);
        prop_assert!(after.confidence <= before.confidence);
        prop_assert!(failed_check_count(&after) >= failed_check_count(&before));
    }

    #[test]
    fn valid_bbox_accepts_only_oriented_in_scale_boxes(raw in proptest::collection::vec(any::<i32>(), 0..8)) {
        let expected = match raw.as_slice() {
            [ymin, xmin, ymax, xmax] => {
                let in_range = |value: i32| (0..=1000).contains(&value);
                raw.iter().copied().all(in_range)
                    && ymin < ymax
                    && xmin < xmax
                    && (4..=150).contains(&(i64::from(*ymax) - i64::from(*ymin)))
            }
            _ => false,
        };

        let validated = valid_bbox(&raw);
        prop_assert_eq!(validated.is_some(), expected);
        if let Some(bbox) = validated {
            prop_assert_eq!(bbox, <[i32; 4]>::try_from(raw.as_slice()).unwrap());
        }
    }

    #[test]
    fn normalized_pdf_bbox_never_panics_and_outputs_oriented_boxes_in_scale(
        width in any::<f64>(),
        height in any::<f64>(),
        x0 in any::<f64>(),
        y0 in any::<f64>(),
        x1 in any::<f64>(),
        y1 in any::<f64>(),
    ) {
        if let Some(bbox) = normalized_bbox([x0, y0, x1, y1], width, height) {
            prop_assert!(bbox.iter().all(|value| (0..=1000).contains(value)));
            prop_assert!(bbox[0] < bbox[2]);
            prop_assert!(bbox[1] < bbox[3]);
        }
    }

    #[test]
    fn strict_money_decimal_parse_is_exact_or_bounded_to_scale_eight(
        integer in 0u64..1_000_000_000,
        fraction in 0u32..100_000_000,
        negative in any::<bool>(),
        extra_digits in proptest::collection::vec(0u8..10, 0..=8),
    ) {
        let extra: String = extra_digits.iter().map(|digit| char::from(b'0' + digit)).collect();
        let raw = format!("{}{extra}", decimal_text(integer, fraction, negative));
        let parsed = parse_strict_decimal(&raw).unwrap();

        prop_assert!(parsed.fractional_digit_count() <= 8);
        prop_assert_eq!(parsed, independent_half_even_scale8(&raw));
        let exponent_form = format!("{raw}e0");
        prop_assert!(parse_strict_decimal(&exponent_form).is_err());
    }

    #[test]
    fn statement_money_parser_is_total_and_stays_at_scale_eight(
        input in proptest::collection::vec(any::<char>(), 0..64).prop_map(|chars| chars.into_iter().collect::<String>()),
    ) {
        if let Some(value) = parse_money(&input) {
            prop_assert!(value.fractional_digit_count() <= 8);
            prop_assert_eq!(value.round(8), value);
        }
    }

    #[test]
    fn statement_money_sign_and_currency_forms_preserve_exact_values(
        integer in 0u64..1_000_000,
        fraction in 0u32..100_000_000,
    ) {
        let core = format!("{}.{:08}", integer, fraction);
        let positive = parse_money(&core).unwrap();
        for raw in [
            format!("PHP {core}"),
            format!("₱{core}"),
            format!("${core}"),
            format!("{core} CR"),
        ] {
            prop_assert_eq!(parse_money(&raw), Some(positive.clone()));
        }

        let negative = parse_money(&format!("-{core}")).unwrap();
        for raw in [
            format!("PHP -{core}"),
            format!("-₱{core}"),
            format!("({core})"),
            format!("{core} DR"),
        ] {
            prop_assert_eq!(parse_money(&raw), Some(negative.clone()));
        }
    }

    #[test]
    fn money_addition_and_subtraction_are_exact_inverse_operations_at_scale_eight(
        a_integer in 0u64..1_000_000,
        a_fraction in 0u32..100_000_000,
        a_negative in any::<bool>(),
        b_integer in 0u64..1_000_000,
        b_fraction in 0u32..100_000_000,
        b_negative in any::<bool>(),
    ) {
        let a = Money::parse(&decimal_text(a_integer, a_fraction, a_negative), "php").unwrap();
        let b = Money::parse(&decimal_text(b_integer, b_fraction, b_negative), "PHP").unwrap();

        let sum = a.checked_add(&b).unwrap();
        let round_trip = sum.checked_sub(&b).unwrap();

        prop_assert_eq!(sum.currency(), "PHP");
        prop_assert_eq!(round_trip.amount(), a.amount());
    }

    #[test]
    fn money_conversion_accepts_only_positive_rates_and_preserves_scale_boundaries(
        integer in 0u64..1_000_000,
        fraction in 0u32..100_000_000,
        negative in any::<bool>(),
        rate_scaled in 1u64..1_000_000_000_000,
    ) {
        let amount_text = decimal_text(integer, fraction, negative);
        let money = Money::parse(&amount_text, "PHP").unwrap();
        let rate: Decimal = scale8_text(rate_scaled).parse().unwrap();

        let converted = money.convert(&rate, "usd").unwrap();
        let expected_scaled = half_even_scaled_product_to_scale8(scaled_decimal_text(&amount_text), rate_scaled as i128);
        prop_assert_eq!(converted.currency(), "USD");
        prop_assert!(converted.amount().fractional_digit_count() <= 8);
        prop_assert_eq!(converted.amount().clone(), decimal_from_scale8(expected_scaled));
        prop_assert!(money.convert(&Decimal::from(0_i64), "USD").is_err());
        prop_assert!(money.convert(&(-&rate), "USD").is_err());
    }
}
