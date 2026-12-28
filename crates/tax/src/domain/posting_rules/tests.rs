use super::*;

fn sample_rules_json() -> &'static str {
    r#"[
      {
        "rule_id": "sales.domestic.goods.default",
        "priority": 10,
        "when": "doc.kind == 'SALES_INVOICE' && line.item_class == 'MERCHANDISE'",
        "calculations": [],
        "postings": [
          {
            "debit_role": "AR_CUSTOMER",
            "credit_role": "REVENUE_MERCHANDISE",
            "amount": "line.net_minor",
            "tax_grid_tags": ["+SALES_EXEMPT"]
          }
        ]
      },
      {
        "rule_id": "sales.domestic.goods.standard_tax",
        "priority": 100,
        "overrides": "sales.domestic.goods.default",
        "legal_ref": "GEN-TAX-STD",
        "when": "doc.kind == 'SALES_INVOICE' && line.item_class == 'MERCHANDISE' && policy.tax_exempt == false",
        "calculations": [
          {
            "var": "tax_minor",
            "expr": "doc.price_behavior == 'INCLUSIVE' ? money_mul_ratio(line.gross_minor, policy.tax_rate.num, policy.tax_rate.num + policy.tax_rate.den, 'HALF_UP') : money_mul_ratio(line.net_minor, policy.tax_rate.num, policy.tax_rate.den, 'HALF_UP')"
          },
          {
            "var": "net_minor",
            "expr": "doc.price_behavior == 'INCLUSIVE' ? (line.gross_minor - tax_minor) : line.net_minor"
          }
        ],
        "postings": [
          {
            "debit_role": "AR_CUSTOMER",
            "credit_role": "REVENUE_MERCHANDISE",
            "amount": "net_minor + tax_minor",
            "tax_grid_tags": ["+SALES_GROSS_STD"]
          },
          {
            "debit_role": "TAX_SALES_CLEARING",
            "credit_role": "OUTPUT_TAX_PAYABLE",
            "amount": "tax_minor",
            "tax_grid_tags": ["+TAX_OUTPUT_STD_TAX"]
          }
        ]
      }
    ]"#
}

#[test]
fn compiles_and_evaluates_inclusive_tax_with_override_and_trace_hash() -> Result<(), RuleError> {
    let engine = PostingRuleEngine::from_json(sample_rules_json(), 2)?;
    assert_eq!(engine.rule_count(), 2);

    let facts = BTreeMap::from([
        (
            "doc".to_owned(),
            CelFactValue::Map(BTreeMap::from([
                ("kind".to_owned(), CelFactValue::Str("SALES_INVOICE".into())),
                (
                    "price_behavior".to_owned(),
                    CelFactValue::Str("INCLUSIVE".into()),
                ),
            ])),
        ),
        (
            "line".to_owned(),
            CelFactValue::Map(BTreeMap::from([
                (
                    "item_class".to_owned(),
                    CelFactValue::Str("MERCHANDISE".into()),
                ),
                ("gross_minor".to_owned(), CelFactValue::Int(11_500)),
                ("net_minor".to_owned(), CelFactValue::Int(10_000)),
            ])),
        ),
        (
            "policy".to_owned(),
            CelFactValue::Map(BTreeMap::from([
                ("tax_exempt".to_owned(), CelFactValue::Bool(false)),
                (
                    "tax_rate".to_owned(),
                    CelFactValue::Map(BTreeMap::from([
                        ("num".to_owned(), CelFactValue::Int(15)),
                        ("den".to_owned(), CelFactValue::Int(100)),
                    ])),
                ),
            ])),
        ),
    ]);

    let result = engine.evaluate(&facts, CurrencyCode::USD)?;
    // Inclusive 15% on 11_500 => 11_500 * 15 / 115 = 1_500; net = 10_000.
    assert_eq!(result.traces.len(), 1);
    assert_eq!(
        result.traces[0].rule_id,
        "sales.domestic.goods.standard_tax"
    );
    assert_eq!(
        result.traces[0].calculated_vars.get("tax_minor"),
        Some(&1_500)
    );
    assert_eq!(
        result.traces[0].calculated_vars.get("net_minor"),
        Some(&10_000)
    );
    assert_eq!(result.lines.len(), 2);
    assert_eq!(result.lines[0].amount.minor, 11_500);
    assert_eq!(result.lines[1].amount.minor, 1_500);
    assert_eq!(result.balanced_total.minor, 13_000);
    assert_eq!(result.rule_trace_sha256.len(), 64);

    // Deterministic replay produces identical trace hash.
    let replay = engine.evaluate(&facts, CurrencyCode::USD)?;
    assert_eq!(result.rule_trace_sha256, replay.rule_trace_sha256);

    let mut exempt = facts;
    exempt.insert(
        "policy".into(),
        CelFactValue::Map(BTreeMap::from([(
            "tax_exempt".into(),
            CelFactValue::Bool(true),
        )])),
    );
    let base = engine.evaluate(&exempt, CurrencyCode::USD)?;
    assert_eq!(base.traces.len(), 1);
    assert_eq!(base.traces[0].rule_id, "sales.domestic.goods.default");
    assert!(base.traces[0].calculated_vars.is_empty());
    assert_eq!(base.balanced_total.minor, 10_000);
    Ok(())
}

#[test]
fn rejects_loops_floats_and_non_money_mul_ratio_functions() {
    let loop_rule = vec![PostingRuleSpec {
        rule_id: "bad.loop".to_owned(),
        priority: 1,
        overrides: None,
        legal_ref: None,
        when: "[1, 2].all(x, x > 0)".to_owned(),
        calculations: vec![],
        postings: vec![PostingTemplateSpec {
            debit_role: "A".to_owned(),
            credit_role: "B".to_owned(),
            amount: "100".to_owned(),
            tax_grid_tags: vec![],
        }],
    }];
    assert_eq!(
        PostingRuleEngine::compile(loop_rule, 2).err(),
        Some(RuleError::Forbidden)
    );

    let float_rule = vec![PostingRuleSpec {
        rule_id: "bad.float".to_owned(),
        priority: 1,
        overrides: None,
        legal_ref: None,
        when: "true".to_owned(),
        calculations: vec![CalculationStepSpec {
            var: "x".to_owned(),
            expr: "1.5".to_owned(),
        }],
        postings: vec![PostingTemplateSpec {
            debit_role: "A".to_owned(),
            credit_role: "B".to_owned(),
            amount: "x".to_owned(),
            tax_grid_tags: vec![],
        }],
    }];
    assert_eq!(
        PostingRuleEngine::compile(float_rule, 2).err(),
        Some(RuleError::Float)
    );

    let legacy_fn = vec![PostingRuleSpec {
        rule_id: "bad.legacy_fn".to_owned(),
        priority: 1,
        overrides: None,
        legal_ref: None,
        when: "true".to_owned(),
        calculations: vec![CalculationStepSpec {
            var: "x".to_owned(),
            expr: "mul_rational(100, 1, 10, 'HALF_UP')".to_owned(),
        }],
        postings: vec![PostingTemplateSpec {
            debit_role: "A".to_owned(),
            credit_role: "B".to_owned(),
            amount: "x".to_owned(),
            tax_grid_tags: vec![],
        }],
    }];
    assert_eq!(
        PostingRuleEngine::compile(legacy_fn, 2).err(),
        Some(RuleError::Forbidden)
    );
}
