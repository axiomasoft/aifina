//! Sealed documents and independent expectations shared by the two archive hosts.
use crate::{document_scenario::Call, journal_fixture::*};
use aifina_core::{BusinessDate, CommandReceiptId, OrgId, canonicalize_jcs_bytes};
use aifina_ports::{CustodyBlobRef, CustodyHoldMode, custody::ArchiveCustodyPort};
use serde_json::{Value, json};

/// Errors from both native and hosted tests.
pub type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// Receipt, replay flag, aggregate.
pub type Receipt = (String, bool, String);
/// Original document, also linked to the journal.
pub const DOC: &str = "doc_01J00000000000000000000011";
/// Same bytes, longer retention, separate manifest.
pub const LONG: &str = "doc_01J00000000000000000000012";
/// Event-based holds attached to the same person.
pub const ASSET: &str = "doc_01J00000000000000000000013";
/// Last-use hold.
pub const LOSS: &str = "doc_01J00000000000000000000014";
/// Control visible only in other organizations.
pub const CONTROL: &str = "doc_01J00000000000000000000015";
/// Additional classifications run serially against independent control originals.
pub const CLASSIFICATIONS: [(&str, &str, Option<&str>); 3] = [
    (
        "doc_01J00000000000000000000016",
        "FIVE_YEARS",
        Some("2031-12-31"),
    ),
    (
        "doc_01J00000000000000000000017",
        "FIFTY_YEARS",
        Some("2076-12-31"),
    ),
    ("doc_01J00000000000000000000018", "OPEN_HOLD", None),
];
/// Protected party.
pub const SUBJECT: &str = "pii_01J00000000000000000000011";
/// Previous generation of records, now eligible for actual expiry under the database clock.
pub const HISTORIC: &str = "pii_01J00000000000000000000012";
/// Original whose six calendar years have elapsed.
pub const OLD_DOC: &str = "doc_01J00000000000000000000019";
/// Independent digest of the CRLF-terminated original.
pub const XML: &str = "35f27fb7173fc401b02c8df85f87ee6ea7772db30a831807723b4f9efddc3ba7";
/// Independent digest of the binary signature fixture.
pub const SIG: &str = "98b566553ff7c69984dd39fd3ed65934584c09d61de987e4e88f052cf17eb981";
/// Archive projection.
pub const VIEW: &str = "docs.archive.manifest";
/// Exact denial at the domain and transport boundaries.
pub const LOCKED: &str = "aifina.archive.legal_hold_locked";
/// Additive upgrade starts with existing primary documents and no archive tables.
pub const PREDECESSOR: &str = "DROP TABLE ru_tks_demand_archive_item;
DROP TABLE ru_tks_demand_archive_response;
DROP TABLE doc_archive_evidence;
DROP TABLE doc_archive_artifact;
DROP TABLE doc_archive_manifest;";
/// Ordered composite parent keys.
pub const PARENTS: &[&str] = &[
    "doc_archive_artifact:org_id,manifest_id>doc_archive_manifest:org_id,id",
    "doc_archive_artifact:org_id>core_organization:id",
    "doc_archive_evidence:org_id,artifact_id>doc_archive_artifact:org_id,id",
    "doc_archive_evidence:org_id,cades_signature_id>doc_ukep_signature:org_id,id",
    "doc_archive_evidence:org_id>core_organization:id",
    "doc_archive_manifest:org_id,document_id>doc_header:org_id,id",
    "doc_archive_manifest:org_id>core_organization:id",
];

/// Existing signed documents, the journal and its audit trail, before archive DDL.
/// The host supplies its native name collation for the privacy constraint.
pub fn seed(org: &OrgId, owner: bool, sort_key: fn(&str) -> String) -> Res<String> {
    let actor = "usr_01J00000000000000000000011";
    let party = "pty_01J00000000000000000000011";
    let previous = "pty_01J00000000000000000000012";
    let mut sql = String::from("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
VALUES ('cur_00000000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;");
    if owner {
        for (party, subject) in [(party, SUBJECT), (previous, HISTORIC)] {
            let name = format!("Физлицо #{party}");
            sql += &format!("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path,pii_subject_id)
VALUES ('{org}','{party}',1000,'person','{name}','{}','{{}}',TRUE,FALSE,'/','{subject}');",sort_key(&name));
        }
    }
    let docs: &[_] = if owner {
        &[DOC, LONG, ASSET, LOSS, OLD_DOC]
    } else {
        &[
            CONTROL,
            LONG,
            CLASSIFICATIONS[0].0,
            CLASSIFICATIONS[1].0,
            CLASSIFICATIONS[2].0,
        ]
    };
    for &doc in docs {
        let date = if doc == OLD_DOC {
            "2015-12-31"
        } else {
            "2026-12-31"
        };
        let link = if doc == OLD_DOC {
            format!("'{previous}'")
        } else if !owner || doc == LONG {
            "NULL".into()
        } else {
            format!("'{party}'")
        };
        let ext = if matches!(doc, ASSET | LOSS) || CLASSIFICATIONS.iter().any(|row| row.0 == doc) {
            r#"{"original":{"fileId":"register","xmlBase64":"PHIvPg=="},"signature":"c2ln"}"#
        } else {
            r#"{"original":{"fileId":"record","xmlBase64":"PG9yaWdpbmFsLz4NCg=="},"signature":"ZGV0YWNoZWQA/w=="}"#
        };
        sql+=&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision,party_id)
 VALUES('{doc}','{org}',1000,'UPD_503',1000,'{date}','DRAFT','RUB',10000,0,'NATIVE','{ext}',1,{link});
 INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,accepted_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor)
 VALUES('{org}','{doc}','UPD_503','{date}','{date}','{date}','RUB',2,10000,0,10000);");
    }
    if owner {
        sql += &cash_and_receivable_accounts(org.as_str(), "RUB");
        let mut entry = JournalFixture::new(
            org.as_str(),
            actor,
            "jrn_01J00000000000000000000011",
            "2026-12-31",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        entry.document = Some(aifina_core::DocumentId::parse(DOC)?);
        sql += &entry.sql()?.complete();
        sql+=&format!("INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,reason,correlation_id)
 VALUES('{org}','aud_01J00000000000000000000011',1000,'HUMAN','{actor}','seal','document','{DOC}','retention','cmd_01J00000000000000000000011');");
    }
    Ok(sql)
}

/// Same key and payload on both sides of a process restart.
pub fn seal(doc: &str, tag: &str) -> Call {
    let rule = match doc {
        LONG => "SEVENTY_FIVE_YEARS",
        ASSET => "FA_5Y_POST_EXIT",
        LOSS => "LOSS_CARRY_15Y",
        _ => "SIX_YEARS",
    };
    Call::new(
        "docs.archive.seal",
        tag,
        json!({"docId":doc,"retentionRule":rule}),
    )
}

/// Check the full immutable projection independently of the seal receipt.
pub fn manifest(doc: &str) -> Value {
    let (rule, until) = if doc == LONG {
        ("SEVENTY_FIVE_YEARS", "2101-12-31")
    } else if doc == OLD_DOC {
        ("SIX_YEARS", "2021-12-31")
    } else {
        ("SIX_YEARS", "2032-12-31")
    };
    json!({"documentId":doc,"retentionRule":rule,"retainUntil":until,"artifacts":[
 {"filename":"record.xml","blobRef":format!("vault://sha256/{XML}"),"sha256":XML},
 {"filename":"record.sig","blobRef":format!("vault://sha256/{SIG}"),"sha256":SIG}]})
}

/// Seal and re-read. Keep the actual receipt even when simulating a lost response.
pub async fn exercise(
    mut send: impl AsyncFnMut(Call) -> Res<Receipt>,
    mut read: impl AsyncFnMut(&str) -> Res<Value>,
    prior: Option<&str>,
) -> Res<String> {
    let (receipt, replay, id) = send(seal(DOC, "seal")).await?;
    CommandReceiptId::parse(&receipt)?;
    assert_eq!(id, DOC);
    assert_eq!(replay, prior.is_some());
    if let Some(expected) = prior {
        assert_eq!(receipt, expected);
    }
    assert_eq!(
        canonicalize_jcs_bytes(&read(DOC).await?)?,
        canonicalize_jcs_bytes(&manifest(DOC))?
    );
    let (_, again, id) = send(seal(OLD_DOC, OLD_DOC)).await?;
    assert_eq!(again, replay);
    assert_eq!(id, OLD_DOC);
    assert_eq!(read(OLD_DOC).await?, manifest(OLD_DOC));
    for (doc, rule) in [(ASSET, "FA_5Y_POST_EXIT"), (LOSS, "LOSS_CARRY_15Y")] {
        let (other, again, id) = send(seal(doc, doc)).await?;
        assert_ne!(other, receipt);
        assert_eq!(again, replay);
        assert_eq!(id, doc);
        let row = read(doc).await?;
        assert_eq!(row["retentionRule"], rule);
        assert_eq!(row.get("retainUntil"), Some(&Value::Null));
    }
    Ok(receipt)
}

/// Verify the original, detached signature and monotone maximum after competing writers.
pub async fn custody(cas: &dyn ArchiveCustodyPort, org: &OrgId, extended: bool, code: &str) -> Res {
    for (sha, expected) in [(XML, &b"<original/>\r\n"[..]), (SIG, b"detached\0\xff")] {
        let blob = CustodyBlobRef(format!("vault://sha256/{sha}"));
        assert_eq!(cas.get_blob_stream(org, &blob, None, None).await?, expected);
        let err = cas
            .delete_blob(org, &blob)
            .await
            .err()
            .ok_or("retained blob deleted")?;
        assert_eq!((err.status, err.code.as_str()), (423, code));
        reject_shortening(cas, org, &blob).await?;
        let receipt = cas
            .apply_retention_hold(org, &blob, CustodyHoldMode::WormRetention, 1)
            .await?;
        assert_eq!(receipt.mode, CustodyHoldMode::WormRetention);
        assert_eq!(
            receipt.retain_until_epoch_seconds,
            if extended {
                4_165_516_799
            } else {
                1_988_150_399
            }
        );
    }
    Ok(())
}

async fn reject_shortening(
    cas: &dyn ArchiveCustodyPort,
    org: &OrgId,
    blob: &CustodyBlobRef,
) -> Res {
    let e = cas
        .extend_archive_hold(org, blob, Some(BusinessDate::parse("2031-12-31")?))
        .await
        .err()
        .ok_or("shortened archive hold")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (423, "axioma.archive.legal_hold_locked")
    );
    Ok(())
}

/// A finite extension cannot close either of the unresolved event holds.
pub async fn open_custody(cas: &dyn ArchiveCustodyPort, org: &OrgId) -> Res {
    for (bytes, sha) in [
        (
            &b"<r/>"[..],
            "5382511e672645156e2889ebc21c72a0e59377fcbe774abaa703e0a42b3d2006",
        ),
        (
            b"sig",
            "a543997d84f12798350c09bdef2cdb171bf41ed3e4a5f808af2feb0c56263009",
        ),
    ] {
        let blob = CustodyBlobRef(format!("vault://sha256/{sha}"));
        assert_eq!(cas.get_blob_stream(org, &blob, None, None).await?, bytes);
        reject_shortening(cas, org, &blob).await?;
        let current = cas
            .apply_retention_hold(org, &blob, CustodyHoldMode::WormRetention, 1)
            .await?;
        assert_eq!(
            (current.mode, current.retain_until_epoch_seconds),
            (CustodyHoldMode::LegalHold, i64::MAX)
        );
    }
    Ok(())
}

/// Exercise the remaining calendar rules and an unconditional hold on the same bytes.
pub async fn classifications(
    mut send: impl AsyncFnMut(Call) -> Res<String>,
    mut read: impl AsyncFnMut(&str) -> Res<Value>,
) -> Res {
    for (doc, rule, expected) in CLASSIFICATIONS {
        let c = Call::new(
            "docs.archive.seal",
            doc,
            json!({"docId":doc,"retentionRule":rule}),
        );
        assert_eq!(send(c).await?, doc);
        let row = read(doc).await?;
        assert_eq!(row["documentId"], doc);
        assert_eq!(row["retentionRule"], rule);
        assert_eq!(row.get("retainUntil"), Some(&json!(expected)));
    }
    Ok(())
}
