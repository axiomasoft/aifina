//! Fast `--lib` smoke tests for transactional `payroll.statutory.compile`, fail-closed PII audit,
//! `hr_efs1_delivery_claim` lost-ACK idempotency, and Studio `CatalogGuard` YAML validation.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use crate::engines::tks::{
    approval::{ABILITY, Approval},
    submission_orchestrator as orch,
};
use aifina_authz::TrustedMfaEvidence;
use aifina_config_payroll::payroll_statutory::{
    self,
    precheck::validate_xml_offline,
    prefetch::{HostPiiScope, PersonPii},
};
use aifina_config_payroll::{
    application::{
        egress_verify::{deliver_efs1_via_egress, issue_efs1_step_up_proof},
        hr::{HrVaultKeys, SubmitSignedEfs1Command},
    },
    domain::encrypt_dual_slot_pii,
};
use aifina_core::{
    PrefixedUlid, ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_org::pii_vault::{AadContextParts, PiiEnvelopeCrypto, scan_text_for_raw_pii};
use aifina_pack_ru_pack_builder::release_candidate::prepare_release;
use aifina_pack_ru_wasm::compile_return_xml;
use aifina_ports::{
    BoxFuture, EgressPort, EgressRequest, EgressResponse, HumanActorProof, UiSchemaDocument,
};
use aifina_studio::{adapters::yaml_loader, domain::catalog_guard::CatalogGuard};
use aifina_tax::{
    adapters::dispatch::{InstallRequest, PackHost},
    domain::pack::Archive,
    ports::CountryTaxPackRunner,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::calendar_smoke::{Error, fixture, hire};
use super::SqliteDeliveryClaims;
use crate::adapters::tax::transaction::Transaction;

const NOW_MS: i64 = 1_800_000_000_000;
const DIR: &str = "dir_00000000000000000000000001";

struct NativeTaxHost;
impl PackHost for NativeTaxHost {
    type Runner = Self;
    fn archive(&self, req: &InstallRequest) -> Result<Archive, ProblemDetails> {
        aifina_tax_host::CountryPackHost.archive(req)
    }
    fn validate(&self, name: &str, xsd: &str, xml: &[u8]) -> Result<(), ProblemDetails> {
        validate_xml_offline(name, xsd.as_bytes(), xml).map(|_| ())
    }
    fn component(
        &self,
        module: &[u8],
        digest: &str,
        _: &str,
        _: i64,
    ) -> Result<Self, ProblemDetails> {
        (hex::encode(Sha256::digest(module)) == digest)
            .then_some(Self)
            .ok_or_else(|| {
                ProblemDetails::from_code("aifina.tax.digest_mismatch", "wasm").with_status(422)
            })
    }
}
impl CountryTaxPackRunner for NativeTaxHost {
    fn run_period_procedure(&mut self, code: &str, batch: &str) -> Result<String, ProblemDetails> {
        let ds = aifina_pack_ru_wasm::dispatch_procedure(code, batch)
            .map_err(|e| ProblemDetails::from_code(&e.code, e.detail).with_status(422))?;
        let w: Vec<Value> = ds.into_iter().map(|d| json!({"entryKind":d.entry_kind,"sign":d.sign,"baseMinor":d.base_minor.to_string(),"taxMinor":d.tax_minor.to_string(),"account":d.gl_account_code,"tags":d.tags,"metadata":d.metadata_json})).collect();
        canonicalize_jcs_string(&w).map_err(|e| {
            ProblemDetails::from_code("aifina.tax.jcs", e.to_string()).with_status(422)
        })
    }
    fn compile_return(
        &mut self,
        f: &str,
        v: &str,
        p: &str,
        b: &[(String, i64)],
        j: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        compile_return_xml(f, v, p, b, j)
            .map_err(|e| ProblemDetails::from_code(&e.code, e.detail).with_status(422))
    }
}

fn id(p: &str) -> Result<String, Error> {
    Ok(PrefixedUlid::generate(p)?.to_string())
}

fn seed(
    db: &Connection,
    ctx: &mut TenantCtx,
    keys: &HrVaultKeys,
) -> Result<(TaxId, String, String, Vec<u8>), Error> {
    ctx.visible_direction_ids = "*".into();
    db.execute_batch(include_str!("../../../sql/sys_outbox.sql"))?;
    let (org, dig) = (ctx.org_id.as_str(), "b".repeat(64));
    db.execute(
        "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
        params![org, ctx.tenant_id.as_str()],
    )?;
    db.execute("INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) VALUES(?1,?2,1,'payroll.engine_mode',?3,'json',1,1)", params![id("set")?, org, r#"{"mode":"ZUP_FULL"}"#])?;
    let rel = prepare_release("2026.12.0", b"ru-payroll-statutory-test".to_vec())?;
    let (_, pack) = rel.parse()?;
    let (pkg, jur, pack_id, reg_id, unit_id) = (
        id("pkg")?,
        id("jur")?,
        TaxId::generate(),
        TaxId::generate(),
        TaxId::generate(),
    );
    db.execute("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES(?1,0,'2026.12.0','stable','statutory',2,'{}',?2,'tax_pack')", params![pkg, dig])?;
    db.execute("INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES(?1,'RU','COUNTRY','RU','RUB','2020-01-01')", [&jur])?;
    db.execute("INSERT INTO tax_pack_install(org_id,id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,module_bytes,trust_state_jcs) VALUES(?1,?2,?3,'ru.statutory',?4,'2026.12.0',?5,'verified','ACTIVE',1,?6,?8,?7,X'01',?9,'{}')", params![org, pack_id.as_str(), ctx.tenant_id.as_str(), jur, dig, pkg, serde_json::to_string(&pack)?, std::str::from_utf8(&rel.manifest)?, rel.module])?;
    db.execute("INSERT INTO tax_regime(org_id,id,created_at,pack_install_id,jurisdiction_id,code,name_i18n,payer_kinds,compatible_with,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json) VALUES(?1,?2,1,?3,?4,'ru_payroll','{}','[]','[]','Payroll','PAYROLL','CASH','NONE','QUARTERLY','2026-01-01',1,'{}')", params![org, reg_id.as_str(), pack_id.as_str(), jur])?;
    db.execute("INSERT INTO tax_filing_unit(org_id,id,tenant_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref) VALUES(?1,?2,?3,?4,?5,'RUB',2,'2026-01-01',1,'rsbu_94n')", params![org, unit_id.as_str(), ctx.tenant_id.as_str(), jur, reg_id.as_str()])?;
    let (vid, sid, pid, eid, tid) = (id("hpv")?, id("sub")?, id("pty")?, id("emp")?, id("trn")?);
    let pt =
        r#"{"fullName":"Северов Иван Петрович","inn":"519012345678","snils":"112-233-445 95"}"#;
    let (oct, sct) = encrypt_dual_slot_pii(
        &ctx.org_id,
        &sid,
        &keys.operational_dek,
        &keys.statutory_dek,
        b"{}",
        pt.as_bytes(),
    )?;
    db.execute("INSERT INTO hr_pii_vault(id,org_id,subject_id,snils_hmac_sha256_hex,inn_hmac_sha256_hex,operational_pii_ciphertext,statutory_archive_ciphertext,archive_lock_state,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,'ACTIVE_HR',1)", params![vid, org, sid, "1".repeat(64), "2".repeat(64), oct, sct])?;
    db.execute("INSERT INTO hr_person(id,org_id,hr_pii_vault_id,snils_blind_idx,inn_blind_idx,tax_residency_kind,is_eio_director,children_deduction_spec_jcs,created_at) VALUES(?1,?2,?3,?4,?5,'RESIDENT_RF',0,'[]',1)", params![pid, org, vid, "1".repeat(64), "2".repeat(64)])?;
    db.execute("INSERT INTO hr_employment(id,org_id,person_id,direction_id,employment_kind,fte_fraction_bps,rk_statutory_bps,sn_statutory_bps,is_executive_secret,hired_on,created_at) VALUES(?1,?2,?3,?4,'PRIMARY_TD',10000,10000,0,0,'2026-01-01',1)", params![eid, org, pid, DIR])?;
    db.execute("INSERT INTO hr_pay_period_tranche(org_id,id,employment_id,direction_id,kind,cash_date,accrual_month,currency,actual_minor,net_minor,offset_minor,cash_bases_jcs,carry_jcs,request_sha256,pack_sha256,result_jcs,created_at) VALUES(?1,?2,?3,?4,'FINAL_H2','2026-10-20','2026-10','RUB',240420000,209220000,0,'{}','{}',?5,?6,'{}',1)", params![org, tid, eid, DIR, "c".repeat(64), dig])?;
    db.execute("INSERT INTO pay_ndfl_ledger(org_id,id,person_id,source_id,movement_kind,direction_id,is_sensitive,currency,delta_minor,pack_sha256,kbk,cash_date,gross_base_minor,net_base_minor,calculated_minor,withheld_minor,credit_minor,ens_window,notification_due,payment_due) VALUES(?1,?2,?3,?4,'TAX_WITHHELD',?5,1,'RUB',31200000,?6,'18210102010011000110','2026-10-20',240420000,240000000,31200000,31200000,0,'34/01','2026-10-25','2026-10-28')", params![org, id("mov")?, pid, tid, DIR, dig])?;
    db.execute("INSERT INTO pay_contrib_rsv_buckets_ledger(org_id,id,person_id,source_id,movement_kind,direction_id,is_sensitive,currency,delta_minor,pack_sha256,for_period_month,bucket,base_01_in_minor,base_01_over_minor,base_32_in_minor,base_32_over_minor,amount_01_in_minor,amount_01_over_minor,amount_32_in_minor,amount_32_over_minor,injury_base_minor,injury_minor,deficit_minor) VALUES(?1,?2,?3,?4,'CONTRIB',?5,1,'RUB',2100000,?6,'2026-11','MAIN',4000000,0,0,6000000,1200000,0,0,900000,10000000,20000,0)", params![org, id("mov")?, pid, id("set")?, DIR, dig])?;
    Ok((unit_id, pid, sid, sct))
}

#[tokio::test]
async fn compile_snapshot_and_zero_pii_leak() -> Result<(), Error> {
    let (_dir, host, mut ctx) = fixture().await?;
    let keys = HrVaultKeys::derive_from_host_secret(&[9; 32]);
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let (unit_id, pid, sid, sct) = seed(db, &mut ctx, &keys)?;
    let (org, calls) = (ctx.org_id.clone(), Arc::new(AtomicUsize::new(0)));
    let scope = |c: &TenantCtx| {
        let (org, pid, sid, sct, dek, cnt) = (
            org.clone(),
            pid.clone(),
            sid.clone(),
            sct.clone(),
            keys.statutory_dek,
            Arc::clone(&calls),
        );
        HostPiiScope::bind(c, move |_| {
            cnt.fetch_add(1, Ordering::SeqCst);
            let aad = AadContextParts {
                org_id: org.as_str(),
                subject_id: &sid,
                key_id: "statutory_125fz",
                schema_version: 1,
            };
            let pt = PiiEnvelopeCrypto::decrypt_payload(&dek, &aad, &sct[..24], &sct[24..])
                .map_err(|e| {
                    ProblemDetails::from_code("aifina.pii.decrypt", e.to_string()).with_status(500)
                })?;
            let v: Value = serde_json::from_slice(&pt).map_err(|e| {
                ProblemDetails::from_code("aifina.pii.json", e.to_string()).with_status(500)
            })?;
            Ok(BTreeMap::from([(
                pid.clone(),
                PersonPii {
                    full_name: v["fullName"].as_str().unwrap_or_default().into(),
                    snils: v["snils"].as_str().unwrap_or_default().into(),
                    inn: v["inn"].as_str().map(str::to_owned),
                    birth_date: None,
                },
            )]))
        })
    };
    let req6 = format!(
        r#"{{"filingUnitId":"{unit_id}","formCode":"1151100","inn":"5190112233","kpp":"519001001","oktmo":"47701000","period":"2026","quarterPrefix":"34"}}"#
    );

    // (a) Fail-closed AuditReadObligation -> 503 error & 0 decrypted/persisted bytes.
    db.execute_batch("CREATE TRIGGER trg_fail_audit BEFORE INSERT ON authz_read_audit BEGIN SELECT RAISE(ABORT, 'audit down'); END;")?;
    let err = scope(&ctx)
        .run(orch::command(
            &mut Transaction(db),
            &NativeTaxHost,
            &ctx,
            payroll_statutory::COMPILE,
            &req6,
            "i-a",
            NOW_MS,
            "hex(f.payload)",
        ))
        .await
        .expect_err("audit fail");
    assert_eq!(
        (err.status, err.code.as_str(), calls.load(Ordering::SeqCst)),
        (503, "aifina.authz.audit_read_obligation_failed", 0)
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM tax_return_file WHERE org_id=?1",
            [ctx.org_id.as_str()],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    db.execute_batch("DROP TRIGGER trg_fail_audit;")?;

    // (b) Valid 6-NDFL -> READY_FOR_SIGN, 0 refusals, 100% populated PII in XML file.
    let ok_rec: Value = serde_json::from_str(
        &scope(&ctx)
            .run(orch::command(
                &mut Transaction(db),
                &NativeTaxHost,
                &ctx,
                payroll_statutory::COMPILE,
                &req6,
                "i-b",
                NOW_MS,
                "hex(f.payload)",
            ))
            .await?,
    )?;
    assert_eq!(
        (
            ok_rec["status"].as_str(),
            ok_rec["criticalRefusalCount"].as_i64(),
            calls.load(Ordering::SeqCst)
        ),
        (Some("READY_FOR_SIGN"), Some(0), 1)
    );
    let (st, rc, payload): (String, i64, Vec<u8>) = db.query_row("SELECT s.status,s.cel_critical_refusal_count,f.payload FROM tax_return_snapshot s JOIN tax_return_file f ON f.org_id=s.org_id AND f.snapshot_id=s.id WHERE s.org_id=?1 AND s.id=?2", params![ctx.org_id.as_str(), ok_rec["aggregateId"].as_str()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let (xml, bad) = encoding_rs::WINDOWS_1251.decode_without_bom_handling(&payload);
    assert!(
        st == "READY_FOR_SIGN"
            && rc == 0
            && !bad
            && xml.contains("Северов Иван Петрович")
            && xml.contains("112-233-445 95")
            && xml.contains("519012345678")
    );

    // (c) Violated KS (RSV KS-RSV-SV-1_152) -> REJECTED + finding + ru.tks.submit 422.
    let req_rsv = format!(
        r#"{{"appendix31":{{"min_share_bps":7000,"okved_code":"26.20","profile_income":{{"currency":"RUB","minor":"84000000"}},"rounding_mode":"HALF_UP","total_income":{{"currency":"RUB","minor":"100000000"}}}},"filingUnitId":"{unit_id}","formCode":"1151111","inn":"7701123456","kpp":"770101001","oktmo":"45375000","period":"2026"}}"#
    );
    let rej_raw = scope(&ctx)
        .run(orch::command(
            &mut Transaction(db),
            &NativeTaxHost,
            &ctx,
            payroll_statutory::COMPILE,
            &req_rsv,
            "i-c",
            NOW_MS,
            "hex(f.payload)",
        ))
        .await?;
    assert_eq!(
        payroll_statutory::check_receipt(&rej_raw)
            .expect_err("refusal")
            .status,
        422
    );
    let rej: Value = serde_json::from_str(&rej_raw)?;
    let rej_id = rej["aggregateId"].as_str().ok_or("rej id")?;
    let fc: i64 = db.query_row("SELECT COUNT(*) FROM tax_control_finding WHERE org_id=?1 AND snapshot_id=?2 AND rule_code='KS-RSV-SV-1_152'", params![ctx.org_id.as_str(), rej_id], |r| r.get(0))?;
    assert_eq!((rej["status"].as_str(), fc), (Some("REJECTED"), 1));
    let sub: Value = serde_json::from_str(&format!(
        r#"{{"authorityCode":"7701","returnId":"{rej_id}","signatureB64":"AQID"}}"#
    ))?;
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        issued_at_epoch_seconds: NOW_MS / 1000,
        max_age_seconds: 300,
        proof_token: "ok".into(),
    };
    let ev = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        factor_kind: "webauthn".into(),
        verified: true,
        issued_at_epoch_seconds: NOW_MS / 1000,
        payment_scope: None,
        bound_operation: Some(ABILITY.into()),
        bound_amount_minor: None,
        bound_account: None,
    };
    let sub_err = Approval::verify(&ctx, &sub, proof, &ev, false, NOW_MS / 1000)?
        .run(orch::command(
            &mut Transaction(db),
            &NativeTaxHost,
            &ctx,
            orch::SUBMIT,
            &canonicalize_jcs_string(&sub)?,
            "i-s",
            NOW_MS,
            "hex(f.payload)",
        ))
        .await
        .expect_err("rejected submit");
    assert_eq!(
        (sub_err.status, sub_err.code.as_str()),
        (422, "aifina.tax.ks_critical_refusal")
    );

    // (d) Zero raw PII tokens in GL, snapshot metadata, findings, and audit log.
    for sql in [
        "SELECT input_snapshot_jcs FROM tax_return_snapshot WHERE org_id=?1",
        "SELECT detail FROM tax_control_finding WHERE org_id=?1",
        "SELECT resource_type || ' ' || resource_id || ' ' || channel FROM authz_read_audit WHERE org_id=?1",
        "SELECT description FROM fin_journal_entry WHERE org_id=?1",
    ] {
        let mut s = db.prepare(sql)?;
        for txt in s.query_map([ctx.org_id.as_str()], |r| r.get::<_, String>(0))? {
            assert!(
                scan_text_for_raw_pii(&txt?, false).is_empty(),
                "PII leak in `{sql}`"
            );
        }
    }
    tx.commit()?;
    Ok(())
}

struct LostAckEgress {
    posts: AtomicUsize,
    lookups: AtomicUsize,
    receipts: Mutex<BTreeMap<String, Vec<u8>>>,
}
impl EgressPort for LostAckEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            self.posts.fetch_add(1, Ordering::SeqCst);
            let k = req
                .headers
                .get("Idempotency-Key")
                .cloned()
                .unwrap_or_default();
            self.receipts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    k,
                    br#"{"delivered":true,"deliveryReceiptId":"sfr-rcpt-2026-001"}"#.to_vec(),
                );
            Err(
                ProblemDetails::from_code("aifina.egress.lost_ack", "lost ACK after external POST")
                    .with_status(503),
            )
        })
    }
    fn lookup_delivery_receipt<'a>(
        &'a self,
        _: &'a aifina_core::OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            self.lookups.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .receipts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(key)
                .cloned()
                .map(|body_bytes| EgressResponse {
                    status_code: 200,
                    headers: BTreeMap::new(),
                    body_bytes,
                }))
        })
    }
}

#[tokio::test]
async fn efs1_lost_ack_single_post_and_workbench_schema() -> Result<(), Error> {
    let (_dir, host, ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let hired = hire(tx.conn()?, &ctx, "2026-03-06")?;
    tx.commit()?;
    let (keys, claims, ctr) = (
        HrVaultKeys::derive_from_host_secret(&[11; 32]),
        SqliteDeliveryClaims::new(&host, &ctx, "idem-efs1-001"),
        "vault://efs1/2026/001.xml",
    );
    let eg = LostAckEgress {
        posts: AtomicUsize::new(0),
        lookups: AtomicUsize::new(0),
        receipts: Mutex::new(BTreeMap::new()),
    };

    let mk = |proof| SubmitSignedEfs1Command {
        efs1_id: hired.efs1_outbox_id.clone(),
        xml_vaulter_ref: ctr.into(),
        human_actor_proof: proof,
    };
    assert_eq!(
        deliver_efs1_via_egress(Some(&eg), &keys, &ctx, mk(None), NOW_MS, &claims)
            .await
            .expect_err("no proof")
            .status,
        403
    );
    let mut bad_p =
        issue_efs1_step_up_proof(&keys, &ctx, &hired.efs1_outbox_id, ctr, NOW_MS / 1000, 300)?;
    bad_p.proof_token = "0".repeat(64);
    assert_eq!(
        deliver_efs1_via_egress(Some(&eg), &keys, &ctx, mk(Some(bad_p)), NOW_MS, &claims)
            .await
            .expect_err("bad proof")
            .status,
        403
    );
    assert_eq!(eg.posts.load(Ordering::SeqCst), 0);

    let cmd = mk(Some(issue_efs1_step_up_proof(
        &keys,
        &ctx,
        &hired.efs1_outbox_id,
        ctr,
        NOW_MS / 1000,
        300,
    )?));
    assert_eq!(
        deliver_efs1_via_egress(Some(&eg), &keys, &ctx, cmd.clone(), NOW_MS, &claims)
            .await
            .expect_err("lost ack")
            .status,
        503
    );
    let c1 = deliver_efs1_via_egress(Some(&eg), &keys, &ctx, cmd.clone(), NOW_MS, &claims).await?;
    let c2 = deliver_efs1_via_egress(Some(&eg), &keys, &ctx, cmd, NOW_MS, &claims).await?;
    assert_eq!(
        (
            c1.delivery.delivery_receipt_id.as_str(),
            c1.delivery == c2.delivery,
            eg.posts.load(Ordering::SeqCst),
            eg.lookups.load(Ordering::SeqCst)
        ),
        ("sfr-rcpt-2026-001", true, 1, 1)
    );

    let yaml = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs/payroll/studio/payroll_zup_statutory_workbench.aifina.yaml");
    assert!(std::fs::read_to_string(&yaml)?.lines().count() <= 180);
    let doc: Value = serde_json::from_slice(&yaml_loader::load_file(&yaml)?.jcs)?;
    CatalogGuard::from_schema()
        .map_err(|e| format!("{e:?}"))?
        .validate_renderer_document(&UiSchemaDocument {
            form_key: "payroll.zup_statutory_workbench".into(),
            version: 1,
            schema_sha256: jcs_sha256_hex(&doc)?,
            schema_json: doc.clone(),
        })?;
    let flat = serde_json::to_string(&doc)?;
    assert!(
        flat.contains("\"queryRef\":\"pay_ndfl_ledger\"")
            && flat.contains("\"queryRef\":\"pay_calc_register\"")
    );
    let acts = doc["root"]["children"][0]["children"][0]["actions"]
        .as_array()
        .ok_or("actions")?;
    assert!(
        acts.iter()
            .filter(|a| a["actionId"].as_str().is_some_and(|s| s.contains("submit")))
            .all(|a| a["requiresHumanProof"] == true)
    );
    Ok(())
}
