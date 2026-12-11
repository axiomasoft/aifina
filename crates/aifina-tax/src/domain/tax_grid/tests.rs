use super::*;

fn sample_grid_json() -> &'static str {
    r#"{
      "form_code": "TAX_RETURN_STD",
      "currency_exponent": 2,
      "lines": [
        {
          "section": "S1",
          "line_code": "030",
          "description": "Net payable tax",
          "terms": [
            { "kind": "line_ref", "section": "S1", "line_code": "010", "sign": "ADD" },
            { "kind": "line_ref", "section": "S1", "line_code": "020", "sign": "SUB" }
          ]
        },
        {
          "section": "S1",
          "line_code": "010",
          "description": "Output tax",
          "terms": [
            { "kind": "tag", "tag": "TAX_OUTPUT", "sign": "ADD" }
          ]
        },
        {
          "section": "S1",
          "line_code": "020",
          "description": "Input tax credit",
          "terms": [
            { "kind": "tag", "tag": "TAX_INPUT", "sign": "ADD" }
          ]
        }
      ],
      "ks_rules": [
        {
          "code": "KS_NET_EQ_DIFF",
          "severity": "CRITICAL",
          "expression": "read_cell('S1', '030', 1) == read_cell('S1', '010', 1) - read_cell('S1', '020', 1)",
          "legal_ref": "CTL-01"
        },
        {
          "code": "KS_NON_NEGATIVE_PAYABLE",
          "severity": "CRITICAL",
          "expression": "read_cell('S1', '030', 1) >= 0",
          "legal_ref": "CTL-02"
        }
      ]
    }"#
}

#[test]
fn aggregates_signed_tags_into_lines_and_runs_ks_ast() -> Result<(), TaxGridError> {
    let aggregator = TaxGridAggregator::from_json(sample_grid_json())?;
    let usd = CurrencyCode::USD;
    let postings = vec![
        TaggedPostingAmount {
            amount: Money::new(5_000, usd).map_err(|_| TaxGridError::Overflow)?,
            tax_grid_tags: vec!["+TAX_OUTPUT".to_owned()],
        },
        TaggedPostingAmount {
            amount: Money::new(500, usd).map_err(|_| TaxGridError::Overflow)?,
            tax_grid_tags: vec!["-TAX_OUTPUT".to_owned()],
        },
        TaggedPostingAmount {
            amount: Money::new(1_200, usd).map_err(|_| TaxGridError::Overflow)?,
            tax_grid_tags: vec!["+TAX_INPUT".to_owned()],
        },
    ];

    let report = aggregator.aggregate(usd, &postings)?;
    assert_eq!(
        report
            .lines
            .get(&("S1".into(), "010".into()))
            .map(|m| m.minor),
        Some(4_500)
    );
    assert_eq!(
        report
            .lines
            .get(&("S1".into(), "020".into()))
            .map(|m| m.minor),
        Some(1_200)
    );
    assert_eq!(
        report
            .lines
            .get(&("S1".into(), "030".into()))
            .map(|m| m.minor),
        Some(3_300)
    );
    assert!(report.all_critical_passed);
    assert!(report.ks_findings.is_empty());
    assert_eq!(report.report_jcs_sha256.len(), 64);

    let refund_postings = vec![
        TaggedPostingAmount {
            amount: Money::new(1_000, usd).map_err(|_| TaxGridError::Overflow)?,
            tax_grid_tags: vec!["+TAX_OUTPUT".to_owned()],
        },
        TaggedPostingAmount {
            amount: Money::new(2_500, usd).map_err(|_| TaxGridError::Overflow)?,
            tax_grid_tags: vec!["+TAX_INPUT".to_owned()],
        },
    ];
    let failed = aggregator.aggregate(usd, &refund_postings)?;
    assert!(!failed.all_critical_passed);
    assert_eq!(failed.ks_findings.len(), 1);
    assert_eq!(failed.ks_findings[0].code, "KS_NON_NEGATIVE_PAYABLE");
    Ok(())
}

#[test]
fn rejects_line_cycles_and_currency_mismatch() {
    let cyclic = TaxGridSpec {
        form_code: "F".to_owned(),
        currency_exponent: 2,
        lines: vec![
            TaxGridLineSpec {
                section: "S".to_owned(),
                line_code: "1".to_owned(),
                description: String::new(),
                terms: vec![TaxGridTerm::LineRef {
                    section: "S".to_owned(),
                    line_code: "2".to_owned(),
                    sign: GridSign::Add,
                }],
            },
            TaxGridLineSpec {
                section: "S".to_owned(),
                line_code: "2".to_owned(),
                description: String::new(),
                terms: vec![TaxGridTerm::LineRef {
                    section: "S".to_owned(),
                    line_code: "1".to_owned(),
                    sign: GridSign::Add,
                }],
            },
        ],
        ks_rules: vec![],
    };
    assert!(matches!(
        TaxGridAggregator::compile(cyclic).err(),
        Some(TaxGridError::CyclicLineReference(_))
    ));

    let ok = TaxGridAggregator::from_json(sample_grid_json());
    assert!(ok.is_ok());
    if let Ok(agg) = ok {
        let err = agg.aggregate(
            CurrencyCode::USD,
            &[TaggedPostingAmount {
                amount: Money {
                    minor: 100,
                    currency: CurrencyCode::EUR,
                },
                tax_grid_tags: vec!["+TAX_OUTPUT".to_owned()],
            }],
        );
        assert!(matches!(err, Err(TaxGridError::CurrencyMismatch { .. })));
    }
}
