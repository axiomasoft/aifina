use super::*;

/// Encodes a `ThreeGateReconReport` and its canonical RFC 8785 JCS JSON into a non-empty,
/// zero-float Apache Arrow 54.2 IPC stream so `RustComputePort.queryArrowOlap` callers always
/// receive the complete, unambiguous pass/fail verdict and discrepancy details.
pub fn encode_3gate_report_arrow_ipc(
    report: &ThreeGateReconReport,
    report_jcs: &str,
) -> Result<Vec<u8>, OlapError> {
    let schema = Arc::new(Schema::new(vec![
        Field::new("passed", DataType::Boolean, false),
        Field::new("gate1_passed", DataType::Boolean, false),
        Field::new("gate2_passed", DataType::Boolean, false),
        Field::new("gate3_passed", DataType::Boolean, false),
        Field::new("gate1_rows_scanned", DataType::Int64, false),
        Field::new("gate1_debit_minus_credit_minor", DataType::Utf8, false),
        Field::new("gate1_account_000_net_minor", DataType::Utf8, false),
        Field::new("gate1_account_000_unm_rows", DataType::Int64, false),
        Field::new("gate2_keys_checked", DataType::Int64, false),
        Field::new("gate2_discrepancy_count", DataType::Int64, false),
        Field::new("gate3_keys_checked", DataType::Int64, false),
        Field::new("gate3_discrepancy_count", DataType::Int64, false),
        Field::new("report_jcs", DataType::Utf8, false),
    ]));

    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(BooleanArray::from(vec![report.passed])),
            Arc::new(BooleanArray::from(vec![report.gate1.passed])),
            Arc::new(BooleanArray::from(vec![report.gate2.passed])),
            Arc::new(BooleanArray::from(vec![report.gate3.passed])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate1.rows_scanned).unwrap_or(i64::MAX),
            ])),
            Arc::new(StringArray::from(vec![
                report.gate1.debit_minus_credit_minor.as_str(),
            ])),
            Arc::new(StringArray::from(vec![
                report.gate1.account_000_net_minor.as_str(),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate1.account_000_unm_rows).unwrap_or(i64::MAX),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate2.keys_checked).unwrap_or(i64::MAX),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate2.discrepancies.len()).unwrap_or(i64::MAX),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate3.keys_checked).unwrap_or(i64::MAX),
            ])),
            Arc::new(Int64Array::from(vec![
                i64::try_from(report.gate3.discrepancies.len()).unwrap_or(i64::MAX),
            ])),
            Arc::new(StringArray::from(vec![report_jcs])),
        ],
    )
    .map_err(|err| OlapError::QueryFailed(format!("3-gate Arrow IPC RecordBatch failed: {err}")))?;

    write_arrow_ipc_stream(&schema, &[batch])
}
