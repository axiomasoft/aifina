//! Worker projection and atomic staging of verified custody objects.
use super::{
    AfmigAdapter, DonorTopology, EnterpriseDataAdapter, MigrationSourceAdapter,
    ZeroEpfBundleAdapter,
};
use aifina_core::{
    CurrencyCode, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::CustodyBlobRef;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use aifina_tax::{
    adapters::{dispatch::verify_org, storage::failure},
    ports::TaxStorePort,
};
use aifina_xml_xsd::{XmlXsdError, ZipGuardPolicy, stream_zip_entries};

/// Public command key on both transports.
pub const INGEST: &str = "migration.ingest";
/// Capability required for migration writes.
pub const ABILITY: &str = "org.migration.execute";

/// Supported document grammars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Extractor archive and its manifest.
    Afmig,
    /// Standalone exchange.
    EnterpriseData,
    /// Exchange and OSV workbook in a data dump.
    ZeroEpf,
}

/// Inputs on the command seam can only name immutable originals.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Intake {
    /// Uploaded original owned by the active organization.
    pub blob_ref: CustodyBlobRef,
    /// Source grammar selected by the operator.
    pub source: Source,
    /// Donor topology for sources without manifests.
    pub topology: DonorTopology,
    /// Optional second original for loose Zero-EPF exchanges.
    pub workbook_ref: Option<CustodyBlobRef>,
}

/// IPC output. Private documents stay separate from the staged business projection.
#[derive(Serialize, Deserialize)]
pub struct Projection {
    #[serde(default)]
    adapter_status: std::collections::BTreeMap<String, String>,
    chunks: Vec<Vec<Row>>,
    subjects: Vec<String>,
    topology: DonorTopology,
}

#[derive(Serialize, Deserialize)]
struct Row {
    raw: String,
    hash: String,
}

/// Files interpreted by a fresh worker, including a detached workbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Document {
    /// One of the three complete import channels.
    Source(Source),
    /// Loose trial balance paired with a separate exchange.
    Workbook,
}

/// Normalize exactly one document inside the worker.
pub fn project(
    document: Document,
    topology: DonorTopology,
    org: &PrefixedUlid,
    bytes: &[u8],
) -> Result<Projection, XmlXsdError> {
    let normalized = match document {
        Document::Source(Source::Afmig) => AfmigAdapter { archive: bytes }.normalize(org)?,
        Document::Source(Source::EnterpriseData) => EnterpriseDataAdapter {
            xml: bytes,
            topology,
            currency: CurrencyCode::RUB,
        }
        .normalize(org)?,
        Document::Source(Source::ZeroEpf) => ZeroEpfBundleAdapter {
            exchange: bytes,
            osv_xlsx: None,
            topology,
        }
        .normalize(org)?,
        Document::Workbook => {
            let mut out = super::NormalizedImport::new(org, topology)?;
            super::zero_epf_bundle_adapter::append_workbook(&mut out, bytes)?;
            out
        }
    };
    let mut subjects = Vec::new();
    if let Some(route) = normalized.pii.iter().find(|r| r.rows != 0) {
        stream_zip_entries(bytes, &ZipGuardPolicy::afmig_strict(), |meta, reader| {
            if meta.name == route.path {
                for line in BufReader::new(reader).lines() {
                    let line =
                        line.map_err(|_| super::source_adapter::invalid("invalid subject bytes"))?;
                    if line.trim().is_empty() {
                        continue;
                    }
                    aifina_core::scan_json_strict(line.as_bytes())
                        .map_err(|_| super::source_adapter::invalid("invalid subject JSON"))?;
                    let record: serde_json::Map<String, serde_json::Value> =
                        serde_json::from_str(&line).map_err(|_| {
                            super::source_adapter::invalid("expected subject object")
                        })?;
                    subjects.push(
                        canonicalize_jcs_string(&record)
                            .map_err(|_| super::source_adapter::invalid("invalid subject"))?,
                    );
                }
            }
            Ok(())
        })?;
    }
    let chunks = normalized
        .batches
        .iter()
        .map(|b| {
            b.rows()
                .iter()
                .map(|r| {
                    Ok(Row {
                        raw: String::from_utf8(r.raw.clone())
                            .map_err(|_| super::source_adapter::invalid("invalid projection"))?,
                        hash: r.dedup_hash.clone(),
                    })
                })
                .collect()
        })
        .collect::<Result<_, XmlXsdError>>()?;
    Ok(Projection {
        adapter_status: normalized.adapter_status,
        chunks,
        subjects,
        topology: normalized.topology,
    })
}

impl Projection {
    /// Append the chunks from a detached workbook after both workers have succeeded.
    pub fn append(&mut self, mut workbook: Self) {
        self.chunks.append(&mut workbook.chunks);
    }
}

/// Verified request and worker output, kept off the public command wire.
pub struct Prepared {
    /// Custody references attested by the host.
    pub intake: Intake,
    /// Normalized in an isolated worker.
    pub projection: Projection,
}

/// Check migration scope before accessing custody or staging.
pub fn authorize(ctx: &TenantCtx, local: bool) -> Result<(), ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, Some(ABILITY), local)?;
    if !ctx.read_sensitive || ctx.visible_direction_ids != "*" {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "migration requires full organization scope",
        )
        .with_status(403));
    }
    Ok(())
}

/// Encrypt both vault slots and derive blind indexes using the keyring shared with vault reads.
pub fn encrypt_subject(
    keyring: &dyn aifina_ports::ExternalRetentionKeyringPort,
    org: &aifina_core::OrgId,
    id: String,
    record: &str,
    now: i64,
) -> Result<aifina_org::pii_vault::PreparedSubjectBundle, ProblemDetails> {
    use aifina_org::pii_vault::*;
    let (core, operational, fields) = partition_person_pii_payload_bytes(Some(record.as_bytes()))
        .map_err(|_| failure("invalid private subject"))?;
    let root = keyring
        .get_or_create_bucket_key(&format!("ORG_BIK_ROOT:{}", org.as_str()))
        .map_err(failure)?;
    let bik = PiiEnvelopeCrypto::derive_bik_org(org.as_str(), &root, 1, b"aifina-org-bik-salt-v1")
        .map_err(failure)?;
    let created = retention::utc_date_from_epoch_secs(now / 1000);
    let year = retention::parse_iso_date(&created).map_err(failure)?.year();
    let deadline = retention::compute_release_retain_until(year, 50).map_err(failure)?;
    PreparedSubjectBundle::encrypt(
        keyring,
        CreateSubjectInput {
            org_id: org.clone(),
            subject_id: id,
            party_id: None,
            subject_category: SubjectCategory::Employee,
            max_retention_basis: RetentionBasis::Fz125Hr50y,
            effective_retain_until: Some(deadline),
            active_statutory_hold: false,
            litigation_hold: false,
            core_pii_json: core,
            operational_pii_json: operational,
            blind_index_fields: fields,
            kek_version: 1,
            active_index_keys: vec![(1, bik)],
            created_at_ms: now,
            creation_date_utc: created,
        },
    )
    .map_err(failure)
}

/// Commit the staged business rows. Returns private rows for vault co-commit in the same transaction.
pub async fn stage<'a>(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    data: &'a Prepared,
    now: i64,
) -> Result<(String, Vec<(String, &'a str)>), ProblemDetails> {
    verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let new_id = |prefix| {
        PrefixedUlid::generate(prefix)
            .map(|id| id.to_string())
            .map_err(failure)
    };
    let batch = new_id("imp")?;
    let plan = &data.projection;
    let rows = plan.chunks.iter().map(Vec::len).sum::<usize>() + plan.subjects.len();
    let profile = canonicalize_jcs_string(&(
        plan.topology,
        &data.intake.workbook_ref,
        &plan.adapter_status,
    ))
    .map_err(failure)?;
    let source = match data.intake.source {
        Source::Afmig => "afmig",
        Source::EnterpriseData => "enterprise_data",
        Source::ZeroEpf => "zero_epf",
    };
    db.execute(
        "INSERT INTO imp_batch(id,org_id,created_at,source,status,archive_vaulter_ref,total_rows,donor_profile_jcs)
         VALUES($1,$2,$3,$4,'STAGED',$5,$6,$7)",
        vec![
            batch.as_str().into(), org.into(), now.into(), source.into(),
            data.intake.blob_ref.0.as_str().into(), i64::try_from(rows).map_err(failure)?.into(),
            profile.into(),
        ],
    ).await?;
    let insert = "INSERT INTO imp_row(id,org_id,created_at,batch_id,raw,dedup_hash,is_sensitive)
                  VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(org_id,dedup_hash) DO NOTHING";
    let args = |raw: String, hash: String, sensitive| -> Result<_, ProblemDetails> {
        Ok(vec![
            new_id("imr")?.into(),
            org.into(),
            now.into(),
            batch.as_str().into(),
            raw.into(),
            hash.into(),
            aifina_tax::ports::Param::Bool(sensitive),
        ])
    };
    let mut inserted = 0;
    for chunk in &plan.chunks {
        if chunk.len() > 500 {
            return Err(failure("invalid worker chunk"));
        }
        for r in chunk {
            inserted += db
                .execute(insert, args(r.raw.clone(), r.hash.clone(), false)?)
                .await?;
        }
    }
    let mut private = Vec::new();
    for records in plan.subjects.chunks(500) {
        for record in records {
            let hash = jcs_sha256_hex(&(org, "HR_PII", record)).map_err(failure)?;
            let id = new_id("pii")?;
            let raw = canonicalize_jcs_string(&serde_json::json!({"subject_ulid":id}))
                .map_err(failure)?;
            if db.execute(insert, args(raw, hash, true)?).await? == 1 {
                inserted += 1;
                private.push((id, record.as_str()));
            }
        }
    }
    let receipt = canonicalize_jcs_string(&serde_json::json!({
        "aggregateId": batch, "insertedRows": inserted,
        "sourceRows": rows, "blobRef": data.intake.blob_ref
    }))
    .map_err(failure)?;
    Ok((receipt, private))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_ingest_caps_worker_chunks_at_five_hundred()
    -> Result<(), Box<dyn std::error::Error>> {
        let org = PrefixedUlid::generate("org")?;
        let records = (0..501)
            .map(|id| format!("<Catalog.Items><Ref>{id}</Ref></Catalog.Items>"))
            .collect::<String>();
        let xml = format!("<Message FormatVersion='1.20'><Body>{records}</Body></Message>");
        let projection = project(
            Document::Source(Source::EnterpriseData),
            DonorTopology::AccountingSingle,
            &org,
            xml.as_bytes(),
        )?;
        assert_eq!(
            projection.chunks.iter().map(Vec::len).collect::<Vec<_>>(),
            [500, 1]
        );
        Ok(())
    }
}
