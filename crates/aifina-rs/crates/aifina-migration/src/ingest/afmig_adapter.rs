//! Verified AFmig extraction manifests, accounting rows and private member routing.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::sync::LazyLock;

use aifina_core::{PrefixedUlid, scan_json_strict};
use aifina_xml_xsd::{
    AfmigManifestFile, AfmigUnpackPolicy, XmlXsdError, stream_zip_entries, unpack_afmig_bytes,
};
use serde::Deserialize;
use serde_json::Value;

use super::source_adapter::{StagedAmounts, invalid};
use super::{DonorTopology, MigrationSourceAdapter, NormalizedImport, PiiArchiveRoute};
use crate::OsvBalanceRow;

const SCHEMA: &str = include_str!(
    "../../../../../../plan/examples/onec-extractor/extraction-manifest.v1.schema.json"
);
const PII_PATH: &str = "pii/06_hr_pii_subjects.jsonl";
const PII_ROLE: &str = "SUBLEDGER_06B_HR_PII_SUBJECTS";

static VALIDATOR: LazyLock<Result<jsonschema::Validator, String>> = LazyLock::new(|| {
    let schema = serde_json::from_str(SCHEMA).map_err(|e| format!("{e}"))?;
    jsonschema::validator_for(&schema).map_err(|e| format!("{e}"))
});

/// Verification and normalization of one in-custody archive.
pub struct AfmigAdapter<'a> {
    /// Original immutable archive bytes.
    pub archive: &'a [u8],
}

#[derive(Deserialize)]
struct Manifest {
    donor_infobase: Donor,
    files: Vec<AfmigManifestFile>,
    control_totals: Totals,
}

#[derive(Deserialize)]
struct Donor {
    donor_topology: DonorTopology,
}

#[derive(Deserialize)]
struct Totals {
    control_osv_debit_minor_str: String,
    control_osv_credit_minor_str: String,
    historical_imbalance_minor_str: String,
}

fn minor(text: &str) -> Result<i64, XmlXsdError> {
    text.parse()
        .map_err(|_| invalid("invalid minor-unit integer"))
}

fn read_manifest(archive: &[u8]) -> Result<Manifest, XmlXsdError> {
    // The guard has already verified the unique manifest and its 4 MiB limit.
    let mut zip =
        zip::ZipArchive::new(Cursor::new(archive)).map_err(|_| invalid("invalid AFmig ZIP"))?;
    let mut bytes = Vec::new();
    zip.by_name("manifest.json")
        .map_err(|_| invalid("missing manifest"))?
        .read_to_end(&mut bytes)
        .map_err(|_| invalid("unreadable manifest"))?;
    scan_json_strict(&bytes).map_err(|_| invalid("invalid manifest JSON"))?;
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid manifest JSON"))?;
    if !VALIDATOR.as_ref().map_err(|e| invalid(e))?.is_valid(&value) {
        return Err(invalid(
            "manifest violates extraction-manifest.v1.schema.json",
        ));
    }
    serde_json::from_value(value).map_err(|_| invalid("invalid AFmig manifest"))
}

#[derive(Deserialize)]
struct ControlRow {
    account_code: String,
    debit_bu_minor_str: String,
    credit_bu_minor_str: String,
    #[serde(default)]
    is_off_balance: bool,
    #[serde(default)]
    subkonto1_repr: String,
    #[serde(default)]
    subkonto2_repr: String,
    #[serde(default)]
    subkonto3_repr: String,
}

fn control_row(value: &Value) -> Result<(OsvBalanceRow, bool), XmlXsdError> {
    let r = ControlRow::deserialize(value).map_err(|_| invalid("invalid CONTROL_OSV row"))?;
    let dims = [r.subkonto1_repr, r.subkonto2_repr, r.subkonto3_repr];
    let subconto = if dims.iter().all(String::is_empty) {
        String::new()
    } else {
        aifina_core::canonicalize_jcs_string(&dims).map_err(|_| invalid("invalid subconto"))?
    };
    let debit = minor(&r.debit_bu_minor_str)?;
    let credit = minor(&r.credit_bu_minor_str)?;
    Ok((
        OsvBalanceRow {
            account: r.account_code,
            subconto,
            opening_debit_minor: debit,
            closing_debit_minor: debit,
            opening_credit_minor: credit,
            closing_credit_minor: credit,
            ..Default::default()
        },
        r.is_off_balance,
    ))
}

fn supports_account(role: &str, account: &str) -> bool {
    let major = account.split('.').next().unwrap_or(account);
    match role {
        "SUBLEDGER_01_AR_AP_OPEN_ITEMS" => matches!(major, "60" | "62"),
        "SUBLEDGER_02_VAT_ADVANCE_76AB_76VA" => {
            matches!(account, "76.АВ" | "76.ВА" | "76.AB" | "76.VA")
        }
        "SUBLEDGER_03_INVENTORY_FIFO_LOTS" => matches!(major, "10" | "41" | "43" | "45"),
        "SUBLEDGER_05_FA_AND_FSBU25_LEASES" => matches!(major, "01" | "02" | "03"),
        "SUBLEDGER_06_HR_AVG_12M_AND_96" => matches!(major, "70" | "96"),
        "SUBLEDGER_07_TAX_YTD_ENS_EQUITY" => matches!(major, "68" | "69" | "84"),
        _ => false,
    }
}

impl MigrationSourceAdapter for AfmigAdapter<'_> {
    fn normalize(&self, org: &PrefixedUlid) -> Result<NormalizedImport, XmlXsdError> {
        let policy = AfmigUnpackPolicy::default();
        unpack_afmig_bytes(self.archive, &policy)?;
        let manifest = read_manifest(self.archive)?;
        let mut out = NormalizedImport::new(org, manifest.donor_infobase.donor_topology)?;
        let mut inventory = BTreeMap::new();
        let mut counts = BTreeMap::<&str, u64>::new();
        for file in &manifest.files {
            let path = file.archive_path.as_str();
            let role = file
                .role
                .as_deref()
                .ok_or_else(|| invalid("missing file role"))?;
            if inventory.insert(path, file).is_some() {
                return Err(invalid("duplicate manifest path"));
            }
            if (role == PII_ROLE) != (path == PII_PATH)
                || (path.starts_with("pii/") && path != PII_PATH)
            {
                return Err(invalid("invalid PII route"));
            }
            let status = file.adapter_status.as_deref().unwrap_or("EXTRACTED");
            if status != "EXTRACTED"
                && (file.row_count != Some(0)
                    || file.sum_debit_minor_str.as_deref() != Some("0")
                    || file.sum_credit_minor_str.as_deref() != Some("0"))
            {
                return Err(invalid("inactive adapter declares nonempty data"));
            }
            if out
                .adapter_status
                .insert(role.to_owned(), status.to_owned())
                .is_some_and(|previous| previous != status)
            {
                return Err(invalid("conflicting statuses for the same role"));
            }
            *counts.entry(role).or_default() +=
                file.row_count.ok_or_else(|| invalid("missing row count"))?;

            if role == PII_ROLE && status == "EXTRACTED" {
                out.pii.push(PiiArchiveRoute {
                    path: path.into(),
                    sha256: file
                        .sha256
                        .clone()
                        .ok_or_else(|| invalid("missing PII digest"))?,
                    rows: file
                        .row_count
                        .ok_or_else(|| invalid("missing PII row count"))?,
                });
            }
        }
        if out.topology == DonorTopology::AccountingSingle {
            for required in [
                "COA_CUSTOM",
                "CONTROL_OSV",
                "SUBLEDGER_01_AR_AP_OPEN_ITEMS",
                "SUBLEDGER_02_VAT_ADVANCE_76AB_76VA",
                "SUBLEDGER_03_INVENTORY_FIFO_LOTS",
                "SUBLEDGER_04_USN_KUDIR_PAID_LOTS",
                "SUBLEDGER_05_FA_AND_FSBU25_LEASES",
                "SUBLEDGER_06_HR_AVG_12M_AND_96",
                "SUBLEDGER_07_TAX_YTD_ENS_EQUITY",
            ] {
                if !counts.contains_key(required) {
                    return Err(invalid("missing accounting donor role"));
                }
            }
        }
        let mut totals = [0_i128; 2];
        stream_zip_entries(
            self.archive,
            &policy.to_clamped_zip_policy(),
            |meta, reader| {
                if meta.name == "manifest.json" || meta.name == PII_PATH {
                    return Ok(());
                }
                let file = inventory
                    .get(meta.name.as_str())
                    .ok_or_else(|| invalid("undeclared file"))?;
                let role = file
                    .role
                    .as_deref()
                    .ok_or_else(|| invalid("missing role"))?;
                let mut file_totals = [0_i128; 2];
                for (ordinal, line) in BufReader::new(reader).lines().enumerate() {
                    let line = line.map_err(|_| invalid("invalid JSONL bytes"))?;
                    if line.trim().is_empty() {
                        continue;
                    }
                    scan_json_strict(line.as_bytes())
                        .map_err(|_| invalid("invalid JSONL number or key"))?;
                    let record: Value =
                        serde_json::from_str(&line).map_err(|_| invalid("invalid JSONL record"))?;
                    if !record.is_object() {
                        return Err(invalid("expected JSONL object"));
                    }
                    if role == "CONTROL_OSV" {
                        let (osv, off_balance) = control_row(&record)?;
                        if !off_balance {
                            file_totals[0] += i128::from(osv.closing_debit_minor);
                            file_totals[1] += i128::from(osv.closing_credit_minor);
                        }
                        out.stage_osv((&meta.name, ordinal), osv, &record)?;
                    } else {
                        out.stage(
                            role,
                            (&meta.name, ordinal),
                            &record,
                            &StagedAmounts::Empty {},
                        )?;
                    }
                }
                if role == "CONTROL_OSV" {
                    let declared = |sum: Option<&str>| {
                        minor(sum.ok_or_else(|| invalid("missing control sum"))?).map(i128::from)
                    };
                    if file_totals
                        != [
                            declared(file.sum_debit_minor_str.as_deref())?,
                            declared(file.sum_credit_minor_str.as_deref())?,
                        ]
                    {
                        return Err(invalid("CONTROL_OSV file totals mismatch"));
                    }
                    totals[0] += file_totals[0];
                    totals[1] += file_totals[1];
                }
                Ok(())
            },
        )?;
        let t = manifest.control_totals;
        if totals
            != [
                i128::from(minor(&t.control_osv_debit_minor_str)?),
                i128::from(minor(&t.control_osv_credit_minor_str)?),
            ]
            || totals[0] - totals[1] != i128::from(minor(&t.historical_imbalance_minor_str)?)
        {
            return Err(invalid("control OSV totals mismatch"));
        }
        for (role, _) in counts.iter().filter(|(_, n)| **n == 0) {
            if out.osv.iter().any(|r| {
                (r.closing_debit_minor != 0 || r.closing_credit_minor != 0)
                    && supports_account(role, &r.account)
            }) {
                return Err(invalid("MIG_SUBLEDGER_MISSING"));
            }
        }
        Ok(out)
    }
}
