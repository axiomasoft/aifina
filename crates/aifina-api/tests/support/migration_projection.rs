//! Shared literal expectations for HTTP and native intake. No parser or staging calls.
use aifina_core::{PrefixedUlid, canonicalize_jcs_bytes, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_org::pii_vault::{AadContextParts, PiiEnvelopeCrypto};
use aifina_ports::{ExternalRetentionKeyringPort, SubjectKeySlotRef};
use aifina_testkit::extractor_archive::{afmig, archive, workbook};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};
use zip::ZipArchive;

pub(super) type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
const SINGLE: &str = "ACCOUNTING_SINGLE";
const LINKED: &str = "COMPOSITE_MULTI_BASE";
const OPERATIONS: &str = "OPERATIONAL_ONLY";
pub(super) const FIRST: &str = "migration-vault-retry";
pub(super) const RIVAL: &str = "migration-vault-rival";
pub(super) const BAD: &str = "migration-invalid-member";

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("vault://sha256/{:x}", Sha256::digest(bytes))
}

pub(super) fn sanitized(text: &str) {
    for sentinel in ["passport", "0000 000000", "MODIFIED", "Private Name"] {
        assert!(!text.contains(sentinel), "source material escaped custody");
    }
}

pub(super) fn record_logs() -> Check<tempfile::NamedTempFile> {
    let file = tempfile::NamedTempFile::new()?;
    tracing_subscriber::fmt()
        .with_writer(std::sync::Arc::new(file.reopen()?))
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .try_init()
        .map_err(|e| e.to_string())?;
    tracing::info!("migration observation started");
    Ok(file)
}

pub(super) fn check_logs(logs: &tempfile::NamedTempFile) -> Check {
    let text = std::fs::read_to_string(logs.path())?;
    assert!(text.contains("migration observation started"));
    sanitized(&text);
    Ok(())
}

pub(super) struct Case {
    pub key: &'static str,
    pub source: &'static str,
    pub requested: &'static str,
    profile: &'static str,
    pub bytes: Vec<u8>,
    pub sheet: Option<Vec<u8>>,
    pub total: usize,
    pub inserted: usize,
}

fn donor(topology: &str) -> Check<Vec<u8>> {
    let mut zip = ZipArchive::new(Cursor::new(afmig("EXTRACTED", false, false)?))?;
    let mut files = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        let name = entry.name()?.into_owned();
        if name == "manifest.json" {
            let mut manifest: Value = serde_json::from_slice(&bytes)?;
            manifest["donor_infobase"]["donor_topology"] = json!(topology);
            bytes = canonicalize_jcs_bytes(&manifest)?;
        }
        files.push((name, bytes));
    }
    archive(
        &files
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect::<Vec<_>>(),
    )
}

pub(super) fn original() -> Check<Case> {
    Ok(Case {
        key: FIRST,
        source: "afmig",
        requested: SINGLE,
        profile: SINGLE,
        bytes: afmig("EXTRACTED", false, false)?,
        sheet: None,
        total: 503,
        inserted: 503,
    })
}

pub(super) fn corrupt() -> Check<Case> {
    Ok(Case {
        key: BAD,
        bytes: afmig("EXTRACTED", true, false)?,
        ..original()?
    })
}

fn exchange(rows: usize) -> Vec<u8> {
    let docs = (0..rows)
        .map(|id| {
            format!("<Document.Sale><Ref>{rows}-{id}</Ref><Amount>123.45</Amount></Document.Sale>")
        })
        .collect::<String>();
    format!("<Message FormatVersion='1.20'><Body>{docs}</Body></Message>").into_bytes()
}

pub(super) fn matrix() -> Check<Vec<Case>> {
    let mut cases = Vec::new();
    // Manifest topology is authoritative even when the caller supplied a different hint.
    for (key, requested, profile) in [
        ("migration-linked-afmig", LINKED, LINKED),
        ("migration-operations-afmig", OPERATIONS, OPERATIONS),
        ("migration-other-hint", OPERATIONS, SINGLE),
    ] {
        cases.push(Case {
            key,
            source: "afmig",
            requested,
            profile,
            bytes: donor(profile)?,
            sheet: None,
            total: 503,
            inserted: 0,
        });
    }
    for (key, profile, total) in [
        ("migration-sales-499", SINGLE, 499),
        ("migration-sales-500", LINKED, 500),
        ("migration-sales-501", OPERATIONS, 501),
    ] {
        cases.push(Case {
            key,
            source: "enterprise_data",
            requested: profile,
            profile,
            bytes: exchange(total),
            sheet: None,
            total,
            inserted: total,
        });
    }
    let xml = exchange(1);
    let sheet = workbook()?;
    for (key, profile, loose, inserted) in [
        ("migration-loose-sheet", SINGLE, true, 3),
        ("migration-bundle-linked", LINKED, false, 0),
        ("migration-bundle-operations", OPERATIONS, false, 0),
    ] {
        let bytes = if loose {
            xml.to_vec()
        } else {
            archive(&[("EnterpriseData.xml", &xml), ("trial.xlsx", &sheet)])?
        };
        cases.push(Case {
            key,
            source: "zero_epf",
            requested: profile,
            profile,
            bytes,
            sheet: loose.then(|| sheet.to_vec()),
            total: 3,
            inserted,
        });
    }
    Ok(cases)
}

pub(super) type Batch = (String, String, String, i64, String);
pub(super) type Row = (String, String, bool);

impl Case {
    pub(super) fn body(&self, native: bool, id: impl Fn(&[u8]) -> Check<String>) -> Check<Value> {
        let mut body = json!({"source":self.source, "topology":self.requested});
        body[if native { "blobRef" } else { "blobId" }] = json!(id(&self.bytes)?);
        if let Some(sheet) = &self.sheet {
            body[if native { "workbookRef" } else { "workbookId" }] = json!(id(sheet)?);
        }
        Ok(body)
    }

    pub(super) fn check(
        &self,
        org: &str,
        data: &Value,
        batch: Batch,
        rows: Vec<Row>,
        inserted: usize,
    ) -> Check {
        let id = data["aggregateId"].as_str().ok_or("no batch")?;
        PrefixedUlid::parse_with_prefix("imp", id)?;
        let uri = digest(&self.bytes);
        assert_eq!(
            data,
            &json!({"aggregateId":id,"blobRef":uri,"insertedRows":inserted,"sourceRows":self.total})
        );
        let roles = if self.source == "afmig" {
            json!({"CONTROL_OSV":"EXTRACTED","NSI_ITEMS":"EXTRACTED","COA_CUSTOM":"EXTRACTED",
               "SUBLEDGER_01_AR_AP_OPEN_ITEMS":"EXTRACTED","SUBLEDGER_02_VAT_ADVANCE_76AB_76VA":"EXTRACTED",
               "SUBLEDGER_03_INVENTORY_FIFO_LOTS":"EXTRACTED","SUBLEDGER_04_USN_KUDIR_PAID_LOTS":"EXTRACTED",
               "SUBLEDGER_05_FA_AND_FSBU25_LEASES":"EXTRACTED","SUBLEDGER_06_HR_AVG_12M_AND_96":"EXTRACTED",
               "SUBLEDGER_06B_HR_PII_SUBJECTS":"EXTRACTED","SUBLEDGER_07_TAX_YTD_ENS_EQUITY":"EXTRACTED"})
        } else {
            json!({})
        };
        let profile =
            canonicalize_jcs_string(&(self.profile, self.sheet.as_deref().map(digest), roles))?;
        assert_eq!(
            batch,
            (
                self.source.into(),
                "STAGED".into(),
                uri,
                i64::try_from(self.total)?,
                profile
            )
        );
        assert_eq!(rows.len(), inserted);
        if inserted == 0 {
            return Ok(());
        }
        let mut actual = std::collections::BTreeMap::new();
        let mut private = 0;
        for (raw, hash, sensitive) in rows {
            sanitized(&raw);
            let row: Value = serde_json::from_str(&raw)?;
            assert_eq!(raw, canonicalize_jcs_string(&row)?);
            if sensitive {
                let subject = row["subject_ulid"]
                    .as_str()
                    .ok_or("missing private pointer")?;
                PrefixedUlid::parse_with_prefix("pii", subject)?;
                assert_eq!(row, json!({"subject_ulid":subject}));
                assert_eq!(
                    hash,
                    jcs_sha256_hex(&(org, "HR_PII", r#"{"passport":"0000 000000"}"#))?
                );
                private += 1;
            } else {
                assert_eq!(row["fingerprint"], hash);
                assert!(actual.insert(hash, row).is_none());
            }
        }
        let af = self.source == "afmig";
        assert_eq!(private, usize::from(af));
        let mut check = |role: &str,
                         source: &str,
                         ordinal: usize,
                         content: Value,
                         mut expected: Value|
         -> Check {
            let hash = jcs_sha256_hex(&(org, role, content))?;
            expected["fingerprint"] = json!(hash);
            expected["role"] = json!(role);
            expected["ordinal"] = json!(ordinal);
            expected["source"] = json!(source);
            assert_eq!(
                actual.remove(&hash).ok_or("unexpected source hash")?,
                expected
            );
            Ok(())
        };
        let money = |minor: &str| json!({"currency":"RUB","minor":minor});
        if af {
            for id in 0..499 {
                check(
                    "NSI_ITEMS",
                    "nsi/items.jsonl",
                    id,
                    json!({"id":id,"name":"Private Name"}),
                    json!({}),
                )?;
            }
            check(
                "SUBLEDGER_01_AR_AP_OPEN_ITEMS",
                "opening_balances/ar_ap.jsonl",
                0,
                json!({"id":1}),
                json!({}),
            )?;
        } else {
            let n = if self.source == "zero_epf" {
                1
            } else {
                self.total
            };
            for id in 0..n {
                check(
                    "document",
                    "EnterpriseData.xml",
                    id,
                    json!({"kind":"Document","object_type":"Sale","reference":format!("{n}-{id}"),"description":null,"amount":money("12345")}),
                    json!({"amount":money("12345")}),
                )?;
            }
        }
        if self.source != "enterprise_data" {
            let (path, controls) = if af {
                (
                    "control_osv.jsonl",
                    [("62", "10001", "0"), ("80", "0", "10001")],
                )
            } else {
                ("osv.xlsx", [("62", "12345", "0"), ("84", "0", "12345")])
            };
            for (i, (account, d, c)) in controls.into_iter().enumerate() {
                let opening = if af {
                    [money(d), money(c)]
                } else {
                    [money("0"), money("0")]
                };
                let balances = json!({"opening":opening,"turnover":[money("0"),money("0")],"closing":[money(d),money(c)]});
                let detail = if af {
                    json!({"account_code":account,"debit_bu_minor_str":d,"credit_bu_minor_str":c})
                } else {
                    Value::Null
                };
                check(
                    "CONTROL_OSV",
                    path,
                    i,
                    json!([account, "", balances, detail]),
                    json!({"account":account,"analytical":false,"balances":balances}),
                )?;
            }
        }
        assert!(actual.is_empty());
        Ok(())
    }
}

pub(super) const BATCH: &str = "SELECT source,status,archive_vaulter_ref,total_rows,donor_profile_jcs FROM imp_batch WHERE org_id=$1 AND id=$2";
pub(super) const ROWS: &str =
    "SELECT raw,dedup_hash,is_sensitive FROM imp_row WHERE org_id=$1 AND batch_id=$2";
pub(super) const SLOTS: &str = r#"SELECT s.id,k.id,k.retention_bucket_id,k.key_slot,k.wrapped_dek_blob,c.nonce_24b,c.ciphertext_blob,c.cipher_slot
    FROM imp_row r JOIN pii_vault_subject s ON r.org_id=s.org_id AND r.raw='{"subject_ulid":"'||s.id||'"}'
    JOIN pii_vault_key k ON s.id=k.subject_id AND s.org_id=k.org_id
    JOIN pii_vault_cipher c ON c.org_id=k.org_id AND c.subject_id=s.id AND c.key_id=k.id
    WHERE r.org_id=$1 AND r.is_sensitive AND k.key_state='ACTIVE' AND c.schema_version=1 ORDER BY c.cipher_slot"#;
pub(super) type Slot = (
    String,
    String,
    String,
    String,
    Vec<u8>,
    Vec<u8>,
    Vec<u8>,
    String,
);

pub(super) fn vault(
    keys: &dyn ExternalRetentionKeyringPort,
    org: &str,
    slots: Vec<Slot>,
) -> Check<String> {
    assert_eq!(slots.len(), 2);
    let subject = &slots[0].0;
    for ((id, key, bucket, slot, wrapped, nonce, ct, cipher), (label, expected)) in
        slots.iter().zip([
            ("CORE_PII", r#"{"passport":"0000 000000"}"#),
            ("OPERATIONAL_PII", "{}"),
        ])
    {
        assert_eq!(id, subject);
        assert_eq!(cipher, label);
        let scope = SubjectKeySlotRef::new(org, bucket, id, slot);
        let dek = PiiEnvelopeCrypto::unwrap_dek_external(keys, &scope, wrapped)?;
        let aad = AadContextParts {
            org_id: org,
            subject_id: id,
            key_id: key,
            schema_version: 1,
        };
        let bytes = PiiEnvelopeCrypto::decrypt_payload(&dek, &aad, nonce, ct)?;
        assert!(
            bytes.as_slice() == expected.as_bytes(),
            "unexpected vault content"
        );
    }
    Ok(subject.to_owned())
}

pub(super) const COMPANY:&str="INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
    VALUES($1,$2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')";
pub(super) const PRIOR_BATCH:&str="INSERT INTO imp_batch(org_id,id,created_at,source,status,total_rows,donor_profile_jcs)
    VALUES($1,'imp_01J00000000000000000000001',1,'enterprise_data','STAGED',1,'[\"ACCOUNTING_SINGLE\",null,{}]')";
pub(super) const PRIOR_ROW:&str="INSERT INTO imp_row(org_id,id,batch_id,created_at,raw,dedup_hash,is_sensitive)
    VALUES($1,'imr_01J00000000000000000000002','imp_01J00000000000000000000001',1,'{\"role\":\"catalog\"}','prior',FALSE)";
pub(super) const PRIOR_RUN:&str="INSERT INTO imp_migration_run(org_id,tenant_id,id,batch_id,donor_id,cutoff_date,base_currency,status)
    VALUES($1,$2,'run_01J00000000000000000000003','imp_01J00000000000000000000001','don_01J00000000000000000000004','2025-12-31','USD','STAGED')";
pub(super) const PRIOR:&str="SELECT b.id||':'||r.id||':'||m.id||':'||b.donor_profile_jcs||':'||r.raw||':'||r.dedup_hash||':'||m.status
    FROM imp_batch b JOIN imp_row r ON r.org_id=b.org_id AND r.batch_id=b.id
    JOIN imp_migration_run m ON m.org_id=b.org_id AND m.batch_id=b.id
    WHERE b.org_id=$1 AND m.tenant_id=$2 ORDER BY b.id,r.id,m.id";
pub(super) const OLD: &str = r#"imp_01J00000000000000000000001:imr_01J00000000000000000000002:run_01J00000000000000000000003:["ACCOUNTING_SINGLE",null,{}]:{"role":"catalog"}:prior:STAGED"#;
