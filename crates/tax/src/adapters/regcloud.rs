//! Persist a verified publication inside the serialized pack activation.
use super::storage::{field, insert, missing};
use crate::{
    application::evidence::Publication,
    ports::{Param, TaxStorePort},
};
use erp_sdk_content_watch::ReviewQueue;
use aifina_core::{ProblemDetails, TaxId, canonicalize_jcs_string};

async fn append(
    db: &mut impl TaxStorePort,
    org: &str,
    now: i64,
    table: &'static str,
    mut fields: Vec<(&'static str, Param)>,
) -> Result<TaxId, ProblemDetails> {
    let id = TaxId::generate();
    fields.extend([
        ("id", id.as_str().into()),
        ("org_id", org.into()),
        ("recorded_at_ms", now.into()),
    ]);
    insert(db, table, fields).await?;
    Ok(id)
}

impl Publication<'_> {
    pub(super) async fn persist(
        &self,
        db: &mut impl TaxStorePort,
        org: &str,
        hash: &str,
        now: i64,
        install: bool,
    ) -> Result<(), ProblemDetails> {
        let target = Param::Bytes(hex::decode(hash).map_err(missing)?);
        let s = &self.evidence.statement;
        let approvals = &self.evidence.approvals;
        let proof = canonicalize_jcs_string(&(s, approvals)).map_err(missing)?;
        let existing=db.rows("SELECT signatures_jcs FROM regcloud_tuf_ceremony WHERE org_id=$1 AND target_sha256=$2",vec![org.into(),target.clone()]).await?;
        if !install || !existing.is_empty() {
            return match existing.as_slice() {
                [row] if !install && field(row, "signatures_jcs")? == proof => Ok(()),
                _ => Err(missing("publication conflicts with installed target")),
            };
        }
        let version = i64::try_from(s.targets_version).map_err(missing)?;
        let token = version.to_string();
        let rows=db.rows("SELECT id,cursor_token FROM regcloud_source_cursor WHERE org_id=$1 AND source_code=$2",vec![org.into(),s.channel.as_str().into()]).await?;
        let cursor = if let Some(row) = rows.first() {
            let id = TaxId::parse(field(row, "id")?).map_err(missing)?;
            if field(row, "cursor_token")?
                .parse::<i64>()
                .map_err(missing)?
                >= version
            {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.tuf_rollback_detected",
                    "source cursor stalled",
                )
                .with_status(409));
            }
            db.execute("UPDATE regcloud_source_cursor SET cursor_token=$3,recorded_at_ms=$4 WHERE org_id=$1 AND id=$2",vec![org.into(),id.as_str().into(),token.into(),now.into()]).await?;
            id
        } else {
            append(
                db,
                org,
                now,
                "regcloud_source_cursor",
                vec![
                    ("source_code", s.channel.as_str().into()),
                    ("cursor_token", token.into()),
                ],
            )
            .await?
        };
        let raw = append(
            db,
            org,
            now,
            "regcloud_raw_act",
            vec![
                ("source_cursor_id", cursor.as_str().into()),
                ("source_uri", s.source_uri.as_str().into()),
                ("content_sha256", s.source_sha256.as_str().into()),
                ("blob_ref", s.blob_ref.as_str().into()),
                ("published_on", s.published_on.to_string().into()),
            ],
        )
        .await?;
        let diff = append(
            db,
            org,
            now,
            "regcloud_norm_diff",
            vec![
                ("raw_act_id", raw.as_str().into()),
                ("diff_jcs", s.verification_jcs.as_str().into()),
                ("verbatim_quote", self.quote.as_str().into()),
                ("effective_on", self.effective_on.to_string().into()),
                ("require_exclusion_pair_test", Param::Bool(self.exclusion)),
            ],
        )
        .await?;
        let patch = append(
            db,
            org,
            now,
            "regcloud_candidate_patch",
            vec![
                ("norm_diff_id", diff.as_str().into()),
                ("patch_jcs", self.evidence.candidate_jcs.as_str().into()),
                ("candidate_sha256", Param::Bytes(self.digest.to_vec())),
                ("extractor_provider", s.extractor_provider.as_str().into()),
                ("verifier_provider", s.verifier_provider.as_str().into()),
                ("verification_jcs", s.verification_jcs.as_str().into()),
            ],
        )
        .await?;
        let shadow = append(
            db,
            org,
            now,
            "regcloud_shadow_run",
            vec![
                ("candidate_patch_id", patch.as_str().into()),
                ("profiles_total", 500.into()),
                ("foreign_region_leak_count", 0.into()),
                ("report_jcs", self.evidence.report_jcs.as_str().into()),
            ],
        )
        .await?;
        let queue = match s.queue {
            ReviewQueue::A => "QUEUE_A",
            ReviewQueue::B => "QUEUE_B",
            ReviewQueue::C => return Err(missing("review held")),
        };
        let review = append(
            db,
            org,
            now,
            "regcloud_hitl_review",
            vec![
                ("shadow_run_id", shadow.as_str().into()),
                ("queue", queue.into()),
                ("decision", "APPROVED".into()),
                (
                    "votes_jcs",
                    canonicalize_jcs_string(&approvals.reviewers)
                        .map_err(missing)?
                        .into(),
                ),
            ],
        )
        .await?;
        append(
            db,
            org,
            now,
            "regcloud_tuf_ceremony",
            vec![
                ("hitl_review_id", review.as_str().into()),
                ("target_sha256", target),
                ("targets_version", version.into()),
                ("expires_at_ms", s.expires_at_ms.into()),
                ("signatures_jcs", proof.into()),
            ],
        )
        .await?;
        Ok(())
    }
}
