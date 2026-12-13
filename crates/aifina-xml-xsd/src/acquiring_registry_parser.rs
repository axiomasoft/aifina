//! Bounded provider register with integer minor-unit columns and textual identifiers.
use crate::{
    CalamineParseOptions, CellValue, parse_calamine_bytes,
    zip_bomb_guard::{ZipGuardPolicy, inspect_zip_archive},
};
use aifina_core::{BusinessDate, Money, ProblemDetails};
use aifina_ports::{
    AcquiringSlip, AcquiringSlipRegistry, SandboxQuota,
    tabular::{AcquiringFormat, Channel, ParsedAcquiringRegistry, SlipEvidence},
};
use std::collections::BTreeMap;

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.bank.invalid_acquiring_registry", detail.to_string())
        .with_status(422)
}

const HEADER: [&str; 7] = [
    "settlement_date",
    "slip_id",
    "network_id",
    "gross_minor",
    "fee_minor",
    "currency",
    "is_sbp",
];

/// Normalize one provider file inside the isolated worker.
pub fn parse(
    format: AcquiringFormat,
    bytes: &[u8],
    quota: &SandboxQuota,
) -> Result<ParsedAcquiringRegistry, ProblemDetails> {
    let hard = SandboxQuota::default_spreadsheet();
    let limit = quota
        .max_uncompressed_bytes
        .min(hard.max_uncompressed_bytes);
    let max_cells = usize::try_from(quota.max_cells.min(hard.max_cells)).map_err(invalid)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("register byte limit"));
    }
    let mut slips = Vec::new();
    let mut date = None;
    let mut references = BTreeMap::new();
    let mut evidence_v2 = BTreeMap::new();
    let mut width = 0;
    let mut cells = 0;
    let mut row = |fields: &[&str]| -> Result<(), ProblemDetails> {
        let header = cells == 0;
        cells += fields.len();
        if cells > max_cells || (!header && fields.len() != width) {
            return Err(invalid("register dimensions"));
        }
        if header {
            width = fields.len();
            return if fields == HEADER || fields.strip_prefix(&HEADER) == Some(&["evidence_v2"][..])
            {
                Ok(())
            } else {
                Err(invalid("unexpected register header"))
            };
        }
        let day = BusinessDate::parse(fields[0]).map_err(invalid)?;
        if date.replace(day).is_some_and(|d| d != day)
            || fields[1].trim().is_empty()
            || (width == HEADER.len() && fields[2].trim().is_empty())
            || references
                .insert(fields[1].to_owned(), fields[2].to_owned())
                .is_some()
        {
            return Err(invalid("inconsistent register evidence"));
        }
        let currency = fields[5].parse().map_err(invalid)?;
        let amount = |s: &str| {
            let n: i64 = s.parse().map_err(invalid)?;
            if n.to_string() != s {
                return Err(invalid("noncanonical minor units"));
            }
            Money::new(n, currency).map_err(invalid)
        };
        let gross = amount(fields[3])?;
        let fee = amount(fields[4])?;
        if gross.minor <= 0 || !(0..=gross.minor).contains(&fee.minor) {
            return Err(invalid("invalid fee or gross"));
        }
        let is_sbp = fields[6].parse().map_err(invalid)?;
        if let Some(raw) = fields.get(7) {
            let item: SlipEvidence = serde_json::from_str(raw).map_err(invalid)?;
            if !item.valid(fields[2])
                || item.operation_date > day
                || is_sbp != (item.channel == Channel::SbpNspkExempt)
            {
                return Err(invalid("invalid extended evidence"));
            }
            evidence_v2.insert(fields[1].to_owned(), item);
        }
        slips.push(AcquiringSlip {
            slip_id: fields[1].into(),
            gross_amount: gross,
            fee_amount: fee,
            vat_rate_nano: 0,
            is_sbp,
        });
        Ok(())
    };
    if format == AcquiringFormat::Csv {
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(false)
            .from_reader(bytes);
        for record in reader.records() {
            let record = record.map_err(invalid)?;
            row(&record.iter().collect::<Vec<_>>())?;
        }
    } else {
        if format == AcquiringFormat::Xlsx {
            let policy = ZipGuardPolicy {
                max_unpacked_bytes: limit,
                max_compression_ratio: u64::from(quota.max_zip_ratio.min(hard.max_zip_ratio)),
                ..ZipGuardPolicy::spreadsheet_strict()
            };
            inspect_zip_archive(bytes, &policy).map_err(invalid)?;
        } else if bytes.starts_with(b"PK") {
            return Err(invalid("expected binary XLS"));
        }
        let workbook = parse_calamine_bytes(
            bytes,
            &CalamineParseOptions {
                max_cells,
                ..Default::default()
            },
        )
        .map_err(invalid)?;
        let [sheet] = workbook.sheets.as_slice() else {
            return Err(invalid("expected one worksheet"));
        };
        for record in &sheet.rows {
            let mut fields = Vec::new();
            for cell in &record.cells {
                if cell.col == 3 && fields.len() == 2 {
                    fields.push(String::new());
                }
                if cell.col != fields.len() {
                    return Err(invalid("missing register cell"));
                }
                fields.push(match &cell.value {
                    CellValue::Text { value } => value.clone(),
                    CellValue::Int { value } if matches!(cell.col, 3 | 4) => value.to_string(),
                    CellValue::Decimal { decimal_str, .. } if matches!(cell.col, 3 | 4) => {
                        decimal_str.clone()
                    }
                    CellValue::Bool { value } if cell.col == 6 => value.to_string(),
                    _ => return Err(invalid("expected exact register field")),
                });
            }
            row(&fields.iter().map(String::as_str).collect::<Vec<_>>())?;
        }
    }
    Ok(ParsedAcquiringRegistry {
        registry: AcquiringSlipRegistry {
            settlement_date: date.ok_or_else(|| invalid("empty register"))?,
            slips,
        },
        network_ids: references,
        evidence_v2,
    })
}

#[test]
fn acquiring_exact_register_and_small_quotas() -> Result<(), ProblemDetails> {
    let bytes=b"settlement_date,slip_id,network_id,gross_minor,fee_minor,currency,is_sbp\n2026-04-13,S1,0001,999999999999999,30,RUB,true\n";
    let mut quota = SandboxQuota::default_spreadsheet();
    let parsed = parse(AcquiringFormat::Csv, bytes, &quota)?;
    assert_eq!(parsed.network_ids["S1"], "0001");
    assert_eq!(
        parsed.registry.slips[0].gross_amount.minor,
        999_999_999_999_999
    );
    quota.max_cells = 13;
    assert!(parse(AcquiringFormat::Csv, bytes, &quota).is_err());
    quota.max_cells = 14;
    quota.max_uncompressed_bytes = bytes.len() as u64 - 1;
    assert!(parse(AcquiringFormat::Csv, bytes, &quota).is_err());
    Ok(())
}
