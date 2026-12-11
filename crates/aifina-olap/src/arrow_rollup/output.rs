use super::*;

/// Formats a signed `i128` decimal with explicit scale using `rust_decimal` (falling back to
/// exact integer digit placement for values beyond 96-bit `Decimal` range) with zero float usage.
#[must_use]
pub fn format_decimal128_exact(unscaled: i128, scale: i8) -> String {
    if scale >= 0
        && let Ok(scale_u32) = u32::try_from(scale)
        && let Some(dec) = Decimal::try_from_i128_with_scale(unscaled, scale_u32).ok()
    {
        return dec.to_string();
    }
    if scale <= 0 {
        return unscaled.to_string();
    }
    let scale_usize = usize::try_from(scale).unwrap_or(0);
    let is_neg = unscaled < 0;
    let digits = unscaled.unsigned_abs().to_string();
    let mut out = String::new();
    if is_neg {
        out.push('-');
    }
    if digits.len() <= scale_usize {
        out.push_str("0.");
        for _ in 0..(scale_usize - digits.len()) {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        let split = digits.len() - scale_usize;
        out.push_str(&digits[..split]);
        out.push('.');
        out.push_str(&digits[split..]);
    }
    out
}

pub(super) fn extract_key_cell(col: &ArrayRef, row: usize) -> Result<Option<String>, OlapError> {
    if col.is_null(row) {
        return Ok(None);
    }
    if let Some(arr) = col.as_any().downcast_ref::<StringArray>() {
        return Ok(Some(arr.value(row).to_owned()));
    }
    if let Some(arr) = col.as_any().downcast_ref::<StringViewArray>() {
        return Ok(Some(arr.value(row).to_owned()));
    }
    if let Some(arr) = col.as_any().downcast_ref::<Int64Array>() {
        return Ok(Some(arr.value(row).to_string()));
    }
    Err(OlapError::QueryFailed(format!(
        "unsupported group_by column type {:?}; expected Utf8, Utf8View, or Int64",
        col.data_type()
    )))
}

pub(super) fn build_rollup_output_ipc(
    group_by: &[String],
    i64_cols: &[String],
    dec_cols: &[(String, u8, i8)],
    accum: &BTreeMap<Vec<Option<String>>, GroupAccumulator>,
) -> Result<Vec<u8>, OlapError> {
    let mut fields = Vec::with_capacity(group_by.len() + i64_cols.len() + dec_cols.len() + 1);
    for col in group_by {
        // Preserve SQL/Arrow NULL distinctly from empty string `""`.
        fields.push(Field::new(col, DataType::Utf8, true));
    }
    for col in i64_cols {
        fields.push(Field::new(col, DataType::Int64, false));
    }
    for (col, prec, scale) in dec_cols {
        fields.push(Field::new(col, DataType::Decimal128(*prec, *scale), false));
    }
    fields.push(Field::new("row_count", DataType::Int64, false));

    let schema = Arc::new(Schema::new(fields));
    let mut columns: Vec<ArrayRef> = Vec::with_capacity(schema.fields().len());

    for g_idx in 0..group_by.len() {
        let vals: Vec<Option<&str>> = accum
            .keys()
            .map(|k| k.get(g_idx).and_then(|opt| opt.as_deref()))
            .collect();
        columns.push(Arc::new(StringArray::from(vals)));
    }
    for i_idx in 0..i64_cols.len() {
        let vals: Vec<i64> = accum.values().map(|a| a.sums_i64[i_idx]).collect();
        columns.push(Arc::new(Int64Array::from(vals)));
    }
    for (d_idx, (col_name, prec, scale)) in dec_cols.iter().enumerate() {
        let vals: Vec<i128> = accum.values().map(|a| a.sums_dec[d_idx]).collect();
        for &v in &vals {
            validate_decimal128_precision_bound(v, *prec, col_name)?;
        }
        let arr = Decimal128Array::from(vals)
            .with_precision_and_scale(*prec, *scale)
            .map_err(|err| {
                OlapError::QueryFailed(format!("Decimal128 output array build failed: {err}"))
            })?;
        arr.validate_decimal_precision(*prec).map_err(|err| {
            OlapError::NumericOverflow(format!(
                "Decimal128 output precision validation failed for '{col_name}': {err}"
            ))
        })?;
        columns.push(Arc::new(arr));
    }
    let counts: Vec<i64> = accum
        .values()
        .map(|a| i64::try_from(a.row_count).unwrap_or(i64::MAX))
        .collect();
    columns.push(Arc::new(Int64Array::from(counts)));

    let batch = RecordBatch::try_new(Arc::clone(&schema), columns).map_err(|err| {
        OlapError::QueryFailed(format!("rollup output RecordBatch build failed: {err}"))
    })?;
    write_arrow_ipc_stream(&schema, &[batch])
}
