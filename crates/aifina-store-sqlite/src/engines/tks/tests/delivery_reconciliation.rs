//! Reconcile post-claim crashes, revoked authority, and late receipts without duplicate sends.
use super::{Claim, DeliveryStore, OperatorEndpoint, Operators, Transition, deliver, reservation};
use crate::{
    adapters::{
        apply_data_plane_migrations, ru_tks::SqliteDeliveryStore, tax::transaction::Transaction,
    },
    engines::{
        tks::{
            approval::{ABILITY, Approval},
            authority::with_signers,
            submission_orchestrator::{SUBMIT, command, query},
        },
        ukep,
    },
    local_authority_anchor::{AuthoritySealPayload, LocalAuthorityAnchor},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TaxId, TenantCtx,
    TenantId, canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::{
    BoxFuture, CadesLevel, CmsMetadata, CmsSignature, CryptoProvider, EgressPort, EgressRequest,
    EgressResponse, HumanActorProof, SignRequest, TksPdoReceipt, VerificationReport,
    XsdValidationReport, XsdValidator,
};
use aifina_tax::{
    adapters::dispatch::{InstallRequest, PackHost},
    domain::pack::Archive,
    ports::{CountryTaxPackRunner, TaxStorePort},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::SigningKey;
use encoding_rs::WINDOWS_1251;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicUsize, Ordering::SeqCst},
};
use tokio::sync::Barrier;
use zeroize::Zeroizing;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const R2_ID: &str = "tax_01J00000000000000000000241";
const S2_ID: &str = "tax_01J00000000000000000000242";
const ENQUEUE_AT: i64 = 1_796_000_000_000;
const CLAIM_AT: i64 = 1_796_000_010_000;
const ACK_AT: i64 = 1_796_000_020_000;

struct NoopPackHost;

impl PackHost for NoopPackHost {
    type Runner = NeverRunner;
    fn archive(&self, _req: &InstallRequest) -> Result<Archive, ProblemDetails> {
        Err(super::invalid("unused"))
    }
    fn validate(&self, _name: &str, _xsd: &str, _xml: &[u8]) -> Result<(), ProblemDetails> {
        Ok(())
    }
    fn component(
        &self,
        _module: &[u8],
        _digest: &str,
        _org: &str,
        _now: i64,
    ) -> Result<Self::Runner, ProblemDetails> {
        Err(super::invalid("unused"))
    }
}

struct NeverRunner;

impl CountryTaxPackRunner for NeverRunner {
    fn run_period_procedure(
        &mut self,
        _procedure: &str,
        _input_jcs: &str,
    ) -> Result<String, ProblemDetails> {
        Err(super::invalid("unused"))
    }
    fn compile_return(
        &mut self,
        _form_code: &str,
        _form_version: &str,
        _period: &str,
        _tags: &[(String, i64)],
        _input_jcs: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        Err(super::invalid("unused"))
    }
}

fn chief_ctx() -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(0, 0, 24),
        org_id: OrgId::from_parts(0, 0, 24),
        actor_id: ActorId::from_parts(0, 0, 24),
        session_id: SessionId::from_parts(0, 0, 24),
        actor_kind: ActorKind::Human,
        active_role_id: "chief_accountant".into(),
        staff_epoch: 1,
        policy_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::from_parts(0, 0, 24),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

const SIGNER_THUMBPRINT: &str = "AA11BB22CC33DD44";
const PRINCIPAL_INN: &str = "1111111111";

fn valid_vat_xml() -> TestResult<Vec<u8>> {
    let xml_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../aifina-ci/tests/filings/NO_NDS_1_003_00_05_12_01/valid.xml");
    let source = std::fs::read_to_string(xml_path)?
        .replace("UTF-8", "windows-1251")
        .replace(
            "ИдФайл=\"1\"",
            "ИдФайл=\"NO_NDS_1111_1111_1111111111111111111_20260401_12345678-1234-4123-8123-1234567890ab\"",
        )
        .replace("СумУплНП ", "СумУплНП КБК=\"12345678901234567890\" ")
        .replace("ПрПодп=\"2\"", "ПрПодп=\"1\"");
    Ok(WINDOWS_1251.encode(&source).0.into_owned())
}

fn detached_cms_for_xml(xml: &[u8]) -> TestResult<Vec<u8>> {
    let sig_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../aifina-client-bridge/tests/fixtures/tax_return_signature.der");
    let mut sig_bytes = std::fs::read(sig_path)?;
    let old_digest = aifina_crypto_gost::streebog_256(b"<return/>");
    let new_digest = aifina_crypto_gost::streebog_256(xml);
    let pos = sig_bytes
        .windows(old_digest.len())
        .position(|w| w == old_digest)
        .ok_or("fixture CMS must contain streebog_256(<return/>)")?;
    sig_bytes[pos..pos + new_digest.len()].copy_from_slice(&new_digest);
    Ok(sig_bytes)
}

struct TestDeclarationCrypto;

impl CryptoProvider for TestDeclarationCrypto {
    fn sign_detached(
        &self,
        _req: SignRequest,
        _proof: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        Err(ukep::unavailable())
    }
    fn verify_detached(
        &self,
        _data: &[u8],
        sig: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        Ok(VerificationReport {
            valid: true,
            status_code: 0,
            cades_level: sig.level,
            signer_inn: PRINCIPAL_INN.into(),
            cert_serial_hex: "01".into(),
            signer_snils: None,
            trusted_tsp_gen_time_ms: Some(ENQUEUE_AT),
            min_tsa_cert_not_after_ms: None,
            skzi_product: "fixture".into(),
            skzi_version: "1".into(),
        })
    }
    fn inspect_cms_metadata(&self, sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        let mut meta = aifina_crypto_gost::inspect_cms_der(&sig.der_bytes)?;
        meta.signer_thumbprint = SIGNER_THUMBPRINT.into();
        meta.signer_inn = Some(PRINCIPAL_INN.into());
        Ok(meta)
    }
    fn enhance_cades(
        &self,
        _sig: &CmsSignature,
        _target: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        Err(ukep::unavailable())
    }
}

struct TestXsdValidator;

impl XsdValidator for TestXsdValidator {
    fn validate(
        &self,
        _xml: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        Ok(XsdValidationReport {
            valid: true,
            schema_id: schema_id.into(),
            engine: "fixture".into(),
            elapsed_ms: 0,
            violations: vec![],
        })
    }
}

fn signer_runtime(ctx: &TenantCtx, enrolled: bool) -> TestResult<Arc<ukep::Runtime>> {
    let signers = if enrolled {
        json!([{
            "orgId": ctx.org_id,
            "actorId": ctx.actor_id,
            "principalInn": PRINCIPAL_INN,
            "certThumbprint": SIGNER_THUMBPRINT,
            "vaultId": "pty_01J00000000000000000000024",
            "requiresMandate": false
        }])
    } else {
        json!([])
    };
    let settings: ukep::Settings = serde_json::from_value(json!({
        "signers": signers,
        "mandateDir": "/tmp",
        "libcadesPath": "/nonexistent",
        "skziProduct": "CryptoPro CSP",
        "skziVersion": "5.0.13000",
        "tsaUrl": "https://tsa.test",
        "cprrUrl": "https://cprr.test",
        "cprrPin": "f".repeat(64)
    }))?;
    Ok(Arc::new(
        ukep::Runtime::new(
            settings,
            SigningKey::from_bytes(&[7; 32]),
            Arc::new(OperatorStub::new(false)),
            Arc::new(TestXsdValidator),
        )?
        .with_provider(Arc::new(TestDeclarationCrypto)),
    ))
}

fn operators() -> Operators {
    Operators {
        astral: Some(OperatorEndpoint {
            uri: "https://astral.test/submit".into(),
            pin: "a".repeat(64),
        }),
        kontur: OperatorEndpoint {
            uri: "https://kontur.test/submit".into(),
            pin: "b".repeat(64),
        },
        verification_keys: Default::default(),
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    host: SqliteLifecycleHost,
    anchor: RwLock<LocalAuthorityAnchor>,
    vault: LocalVaultCasAdapter,
    ctx: TenantCtx,
    s2: TaxId,
}

impl Fixture {
    async fn open_and_enqueue(name: &str) -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().join(name);
        std::fs::create_dir(&home)?;
        let anchor = LocalAuthorityAnchor::initialize_new(
            dir.path().join(format!("{name}.seal")),
            &home,
            AuthoritySealPayload {
                origin_lineage_id: "local".into(),
                active_lineage_id: "local".into(),
                expected_writer_epoch: 1,
                high_water_effect_seq: 0,
                high_water_doc_numbers: Default::default(),
            },
            &SigningKey::from_bytes(&[31; 32]),
        )?;
        let host = SqliteLifecycleHost::open(
            home.join("books.db"),
            &Zeroizing::new([51; 32]),
            SyncProfile::Normal,
            DeviceProfile::Desktop,
            0,
        )?;
        let vault = LocalVaultCasAdapter::new(dir.path().join("vault"), Zeroizing::new([52; 32]))?;
        let ctx = chief_ctx();

        {
            let tx = host.begin_immediate_write().await?;
            let db = tx.conn()?;
            apply_data_plane_migrations(db)?;
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT,writer_epoch INTEGER) STRICT;
                 INSERT OR REPLACE INTO _aifina_authority_state VALUES(1,'local',1);",
            )?;
            let org = ctx.org_id.as_str();
            let tenant = ctx.tenant_id.as_str();
            let jur = "jur_01J00000000000000000000024";
            let reg = "reg_01J00000000000000000000024";
            let pkg = "pkg_01J00000000000000000000024";
            let pack = "tpi_01J00000000000000000000024";
            let unit = "tfu_01J00000000000000000000024";
            let xml = valid_vat_xml()?;
            let sig_bytes = detached_cms_for_xml(&xml)?;
            let xml_sha = hex::encode(Sha256::digest(&xml));
            let xsd = "<xs:schema/>";
            let xsd_sha = hex::encode(Sha256::digest(xsd.as_bytes()));
            let pack_data = json!({
                "rules": [],
                "accounts": {},
                "presets": [],
                "coverage": {},
                "forms": {
                    "KND1151001": {
                        "schema": "knd1151001_5_12.xsd",
                        "version": "5.12",
                        "procedure": "vat",
                        "controls": {}
                    }
                },
                "schemas": { "knd1151001_5_12.xsd": xsd }
            })
            .to_string();
            let pack_sha = "c".repeat(64);
            let rule_sha = "d".repeat(64);

            db.execute(
                "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
                 VALUES(?1,?2,0,'Books','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
                (org, tenant),
            )?;
            db.execute(
                "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
                 VALUES(?1,1,'1.0.0','stable','ru',1,'{}',?2,'TAX')",
                (pkg, &pack_sha),
            )?;
            db.execute(
                "INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from)
                 VALUES(?1,'RU','COUNTRY','RU','RUB','2020-01-01')",
                [jur],
            )?;
            db.execute(
                "INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs)
                 VALUES(?1,?2,?3,'ru-base',?4,'1.0.0',?5,'sig','ACTIVE',1,?6,'{}',?7,X'01','{}')",
                (pack, tenant, org, jur, &pack_sha, pkg, &pack_data),
            )?;
            db.execute(
                "INSERT INTO tax_regime(id,created_at,code,name_i18n,payer_kinds,compatible_with,org_id,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json)
                 VALUES(?1,1,'VAT','{}','[]','[]',?2,?3,?4,'VAT','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2020-01-01',1,'{}')",
                (reg, org, pack, jur),
            )?;
            db.execute(
                "INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref)
                 VALUES(?1,?2,?3,?4,?5,'RUB',2,'2026-01-01',1,'rsbu')",
                (unit, tenant, org, jur, reg),
            )?;
            db.execute(
                "INSERT INTO tax_return_snapshot(id,org_id,filing_unit_id,form_code,reporting_period,status,cel_critical_refusal_count,pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack)
                 VALUES(?1,?2,?3,'KND1151001','2026-12','READY_FOR_SIGN',0,?4,?5,?6,'[]','0.1.0',?7,?8,100,'{}',?9,0)",
                (R2_ID, org, unit, pack, &pack_sha, &rule_sha, &xsd_sha, &rule_sha, &rule_sha),
            )?;
            db.execute(
                "INSERT INTO tax_return_file(id,org_id,snapshot_id,encoding,content_sha256,payload)
                 VALUES('txf_01J00000000000000000000024',?1,?2,'windows-1251',?3,?4)",
                (org, R2_ID, &xml_sha, &xml[..]),
            )?;

            let body = json!({
                "returnId": R2_ID,
                "submissionId": S2_ID,
                "authorityCode": "1111",
                "signatureB64": STANDARD.encode(&sig_bytes)
            });
            let raw = canonicalize_jcs_string(&body)?;
            let proof = HumanActorProof {
                actor_user_id: ctx.actor_id.clone(),
                session_id: ctx.session_id.clone(),
                proof_token: "delivery-reconcile-proof".into(),
                issued_at_epoch_seconds: ENQUEUE_AT / 1000,
                max_age_seconds: 60,
            };
            let ev = TrustedMfaEvidence {
                actor_user_id: ctx.actor_id.clone(),
                session_id: ctx.session_id.clone(),
                issued_at_epoch_seconds: ENQUEUE_AT / 1000,
                factor_kind: "webauthn_passkey".into(),
                verified: true,
                payment_scope: None,
                bound_operation: Some(ABILITY.into()),
                bound_account: None,
                bound_amount_minor: None,
            };
            let mut store = Transaction(db);
            Approval::verify(&ctx, &body, proof, &ev, false, ENQUEUE_AT / 1000)?
                .run(command(
                    &mut store,
                    &NoopPackHost,
                    &ctx,
                    SUBMIT,
                    &raw,
                    "Q2-reconcile-001",
                    ENQUEUE_AT,
                    "lower(hex(f.payload))",
                ))
                .await?;
            tx.commit()?;
        }

        Ok(Self {
            _dir: dir,
            host,
            anchor: RwLock::new(anchor),
            vault,
            ctx,
            s2: TaxId::parse(S2_ID)?,
        })
    }

    fn store(&self) -> SqliteDeliveryStore<'_> {
        SqliteDeliveryStore(&self.host, &self.anchor)
    }

    async fn docflow_state(&self) -> TestResult<(String, String, usize, String)> {
        let tx = self.host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        let mut store = Transaction(conn);
        let rows = store
            .rows(
                "SELECT state, operator_name FROM ru_tks_docflow WHERE org_id=$1 AND id=$2",
                vec![self.ctx.org_id.as_str().into(), S2_ID.into()],
            )
            .await?;
        let pdo_rows = store
            .rows(
                "SELECT CAST(COUNT(*) AS TEXT) AS cnt FROM sys_outbox WHERE org_id=$1 AND topic='ru.tks.pdo'",
                vec![self.ctx.org_id.as_str().into()],
            )
            .await?;
        let outbox_rows = store
            .rows(
                "SELECT status FROM sys_outbox WHERE org_id=$1 AND event_id=$2 AND topic='ru.tks.signed_container'",
                vec![self.ctx.org_id.as_str().into(), S2_ID.into()],
            )
            .await?;
        Ok((
            rows[0]["state"].clone(),
            rows[0]["operator_name"].clone(),
            pdo_rows[0]["cnt"].parse::<usize>()?,
            outbox_rows[0]["status"].clone(),
        ))
    }

    async fn read_projection(
        &self,
        ctx: &TenantCtx,
        view: &str,
        filters: &str,
    ) -> Result<String, ProblemDetails> {
        let tx = self
            .host
            .begin_immediate_write()
            .await
            .map_err(super::invalid)?;
        let conn = tx.conn().map_err(super::invalid)?;
        let mut store = Transaction(conn);
        query(
            &mut store,
            ctx,
            view,
            filters,
            ACK_AT,
            "lower(hex(f.payload))",
        )
        .await
    }
}

struct OperatorStub {
    sends: AtomicUsize,
    lookups: AtomicUsize,
    fail_send_after_accept: bool,
    reject_all_sends: bool,
    receipt: Mutex<Option<Vec<u8>>>,
}

impl OperatorStub {
    fn new(fail_send_after_accept: bool) -> Self {
        Self {
            sends: AtomicUsize::new(0),
            lookups: AtomicUsize::new(0),
            fail_send_after_accept,
            reject_all_sends: false,
            receipt: Mutex::new(None),
        }
    }

    fn set_receipt(&self, pdo: Option<Vec<u8>>) -> TestResult {
        let mut guard = self.receipt.lock().map_err(|_| "receipt lock poisoned")?;
        *guard = pdo;
        Ok(())
    }

    fn counts(&self) -> (usize, usize) {
        (self.sends.load(SeqCst), self.lookups.load(SeqCst))
    }
}

impl EgressPort for OperatorStub {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        request: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            if self.reject_all_sends {
                return Err(ProblemDetails::from_code(
                    "aifina.tks.outbound_disabled",
                    "outbound sends disabled",
                )
                .with_status(503));
            }
            self.sends.fetch_add(1, SeqCst);
            if request.headers.get("Idempotency-Key").map(String::as_str) != Some(S2_ID) {
                return Err(super::invalid("unexpected idempotency key"));
            }
            if self.fail_send_after_accept {
                return Err(ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "operator accepted before connection dropped",
                )
                .with_status(503));
            }
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonical_pdo("ASTRAL_PLATFORM", S2_ID)?,
            })
        })
    }

    fn lookup_delivery_receipt<'a>(
        &'a self,
        _org: &'a OrgId,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async move {
            self.lookups.fetch_add(1, SeqCst);
            if key != S2_ID {
                return Ok(None);
            }
            let body = self
                .receipt
                .lock()
                .map_err(|_| super::invalid("receipt lock poisoned"))?
                .clone();
            Ok(body.map(|body_bytes| EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes,
            }))
        })
    }
}

fn canonical_pdo(operator: &str, submission_id: &str) -> Result<Vec<u8>, ProblemDetails> {
    let pdo = TksPdoReceipt {
        submission_id: TaxId::parse(submission_id)
            .map_err(super::invalid)?
            .as_prefixed()
            .to_owned(),
        operator_name: operator.into(),
        docflow_id: "astral-docflow-242".into(),
        accepted_at_epoch_seconds: ACK_AT / 1000,
    };
    canonicalize_jcs_bytes(&pdo).map_err(super::invalid)
}

#[tokio::test]
async fn reconciles_both_crash_points_without_duplicate_send() -> TestResult {
    let ops = operators();

    // Copy A: crash between S2 reservation (QUEUED -> SENT) and external send.
    let copy_a = Fixture::open_and_enqueue("copy_a").await?;
    let store_a = copy_a.store();
    let gate = Barrier::new(2);
    let race = async || {
        gate.wait().await;
        store_a
            .transition(
                &copy_a.ctx,
                &copy_a.s2,
                Transition::Claim("ASTRAL_PLATFORM"),
                CLAIM_AT,
            )
            .await
    };
    let pair = tokio::try_join!(race(), race())?;
    assert!(matches!(
        pair,
        (Claim::Send(_), Claim::Lookup) | (Claim::Lookup, Claim::Send(_))
    ));
    // Winner crashes before calling gateway -> 0 sends, state is SENT.
    let gw_a = OperatorStub::new(false);
    let (e1, e2) = tokio::join!(
        deliver(
            &store_a,
            &copy_a.ctx,
            &copy_a.s2,
            &ops,
            &gw_a,
            &copy_a.vault,
            ACK_AT
        ),
        deliver(
            &store_a,
            &copy_a.ctx,
            &copy_a.s2,
            &ops,
            &gw_a,
            &copy_a.vault,
            ACK_AT
        ),
    );
    for res in [e1, e2] {
        let err = res.err().ok_or("empty lookup must preserve uncertainty")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.tks.ack_unresolved")
        );
    }
    assert_eq!(gw_a.counts(), (0, 2));
    assert_eq!(
        copy_a.docflow_state().await?,
        ("SENT".into(), "ASTRAL_PLATFORM".into(), 0, "PENDING".into())
    );

    // Copy B: real deliver() on QUEUED passes verify_send -> Transition::Claim -> AuthorizedRelay::send_signed_or_pinned_request;
    // operator accepts the single send, then reply is lost before caller observes it.
    let copy_b = Fixture::open_and_enqueue("copy_b").await?;
    let store_b = copy_b.store();
    let enrolled_b = signer_runtime(&copy_b.ctx, true)?;
    let gw_b = OperatorStub::new(true);
    let dropped = with_signers(
        Some(enrolled_b),
        deliver(
            &store_b,
            &copy_b.ctx,
            &copy_b.s2,
            &ops,
            &gw_b,
            &copy_b.vault,
            CLAIM_AT,
        ),
    )
    .await
    .err()
    .ok_or("dropped reply must fail")?;
    assert_eq!(
        (dropped.status, dropped.code.as_str()),
        (503, "aifina.infra.upstream_unavailable")
    );
    assert_eq!(gw_b.counts(), (1, 0));

    // Concurrent deliver() race on QUEUED: only one winner sends through AuthorizedRelay.
    let copy_race = Fixture::open_and_enqueue("copy_race").await?;
    let store_race = copy_race.store();
    let enrolled_race = signer_runtime(&copy_race.ctx, true)?;
    let gw_race = OperatorStub::new(false);
    let race_gate = Barrier::new(2);
    let run_worker = async || {
        race_gate.wait().await;
        with_signers(
            Some(enrolled_race.clone()),
            deliver(
                &store_race,
                &copy_race.ctx,
                &copy_race.s2,
                &ops,
                &gw_race,
                &copy_race.vault,
                CLAIM_AT,
            ),
        )
        .await
    };
    let (w1, w2) = tokio::join!(run_worker(), run_worker());
    assert!(w1.is_ok() || w2.is_ok(), "at least one worker must deliver");
    for res in [&w1, &w2] {
        if let Err(err) = res {
            assert_eq!(
                (err.status, err.code.as_str()),
                (409, "aifina.tks.ack_unresolved")
            );
        }
    }
    assert_eq!(gw_race.counts().0, 1);
    assert_eq!(
        copy_race.docflow_state().await?,
        (
            "DELIVERED_OPERATOR".into(),
            "ASTRAL_PLATFORM".into(),
            1,
            "SENT".into()
        )
    );

    // Restart two workers while lookup is still empty -> still 1 send total, SENT preserved.
    let (r1, r2) = tokio::join!(
        deliver(
            &store_b,
            &copy_b.ctx,
            &copy_b.s2,
            &ops,
            &gw_b,
            &copy_b.vault,
            ACK_AT
        ),
        deliver(
            &store_b,
            &copy_b.ctx,
            &copy_b.s2,
            &ops,
            &gw_b,
            &copy_b.vault,
            ACK_AT
        ),
    );
    for res in [r1, r2] {
        let err = res.err().ok_or("empty lookup must stay unresolved")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.tks.ack_unresolved")
        );
    }
    assert_eq!(gw_b.counts(), (1, 2));
    assert_eq!(
        copy_b.docflow_state().await?,
        ("SENT".into(), "ASTRAL_PLATFORM".into(), 0, "PENDING".into())
    );

    // Operator lookup now returns genuine PDO on Copy B -> DELIVERED_OPERATOR (final filing open).
    gw_b.set_receipt(Some(canonical_pdo("ASTRAL_PLATFORM", S2_ID)?))?;
    deliver(
        &store_b,
        &copy_b.ctx,
        &copy_b.s2,
        &ops,
        &gw_b,
        &copy_b.vault,
        ACK_AT,
    )
    .await?;
    assert_eq!(gw_b.counts(), (1, 3));
    assert_eq!(
        copy_b.docflow_state().await?,
        (
            "DELIVERED_OPERATOR".into(),
            "ASTRAL_PLATFORM".into(),
            1,
            "SENT".into()
        )
    );

    // Second worker after acknowledgement does zero sends and zero lookups.
    deliver(
        &store_b,
        &copy_b.ctx,
        &copy_b.s2,
        &ops,
        &gw_b,
        &copy_b.vault,
        ACK_AT + 1000,
    )
    .await?;
    assert_eq!(gw_b.counts(), (1, 3));

    // Unrelated late PDO is rejected; matching late PDO is idempotent without duplicate events.
    let wrong_late: TksPdoReceipt =
        serde_json::from_slice(&canonical_pdo("KONTUR_EXTERN", S2_ID)?)?;
    let late_err = store_b
        .transition(
            &copy_b.ctx,
            &copy_b.s2,
            Transition::Acknowledge(wrong_late, "vault://sha256/00".into()),
            ACK_AT + 2000,
        )
        .await
        .err()
        .ok_or("unrelated late PDO must be rejected")?;
    assert_eq!(
        (late_err.status, late_err.code.as_str()),
        (422, "aifina.tax.invalid_input")
    );
    let same_late: TksPdoReceipt =
        serde_json::from_slice(&canonical_pdo("ASTRAL_PLATFORM", S2_ID)?)?;
    assert!(matches!(
        store_b
            .transition(
                &copy_b.ctx,
                &copy_b.s2,
                Transition::Acknowledge(same_late, "vault://sha256/00".into()),
                ACK_AT + 2000,
            )
            .await?,
        Claim::Complete
    ));
    assert_eq!(copy_b.docflow_state().await?.2, 1);

    // Return check: outbound disabled on both copies, authorized read of S2.
    let outbox_a: Value = serde_json::from_str(
        &copy_a
            .read_projection(&copy_a.ctx, "ru.tks.outbox", "{}")
            .await?,
    )?;
    assert_eq!(outbox_a[0]["id"], S2_ID);
    assert_eq!(outbox_a[0]["state"], "SENT");
    assert!(
        copy_a
            .read_projection(
                &copy_a.ctx,
                "ru.tks.pdo",
                &json!({"submissionId": S2_ID}).to_string()
            )
            .await
            .is_err()
    );

    let outbox_b: Value = serde_json::from_str(
        &copy_b
            .read_projection(&copy_b.ctx, "ru.tks.outbox", "{}")
            .await?,
    )?;
    assert_eq!(outbox_b[0]["id"], S2_ID);
    assert_eq!(outbox_b[0]["state"], "DELIVERED_OPERATOR");
    let pdo_b: Value = serde_json::from_str(
        &copy_b
            .read_projection(
                &copy_b.ctx,
                "ru.tks.pdo",
                &json!({"submissionId": S2_ID}).to_string(),
            )
            .await?,
    )?;
    assert_eq!(pdo_b["submissionId"], S2_ID);
    assert_eq!(pdo_b["operatorName"], "ASTRAL_PLATFORM");
    Ok(())
}

#[tokio::test]
async fn revoked_authority_holds_queued_and_successor_reconciles_sent() -> TestResult {
    let ops = operators();
    let fx = Fixture::open_and_enqueue("revoked").await?;
    let store = fx.store();
    let mut gw = OperatorStub::new(false);
    gw.reject_all_sends = true;

    // 1. Revoked role (p8 / org_admin / external_auditor / unknown) cannot claim or send QUEUED S2.
    for role in ["revoked", "org_admin", "external_auditor", "owner"] {
        let mut revoked_ctx = fx.ctx.clone();
        revoked_ctx.active_role_id = role.into();
        let err = deliver(&store, &revoked_ctx, &fx.s2, &ops, &gw, &fx.vault, CLAIM_AT)
            .await
            .err()
            .ok_or(format!("role {role} must not send queued S2"))?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "aifina.authz.access_denied"),
            "role={role}"
        );
    }

    // 2a. Chief accountant without SIGNERS runtime reaches signers() -> 503 upstream_unavailable.
    let no_signers = with_signers(
        None,
        deliver(&store, &fx.ctx, &fx.s2, &ops, &gw, &fx.vault, CLAIM_AT),
    )
    .await
    .err()
    .ok_or("missing SIGNERS runtime must fail closed")?;
    assert_eq!(
        (no_signers.status, no_signers.code.as_str()),
        (503, "aifina.infra.upstream_unavailable")
    );
    assert_eq!(gw.counts(), (0, 0));

    // 2b. Chief accountant whose representative was disabled/removed from Settings.signers -> 403 access_denied.
    let disabled_runtime = signer_runtime(&fx.ctx, false)?;
    let disabled = with_signers(
        Some(disabled_runtime),
        deliver(&store, &fx.ctx, &fx.s2, &ops, &gw, &fx.vault, CLAIM_AT),
    )
    .await
    .err()
    .ok_or("disabled signer must not claim queued S2")?;
    assert_eq!(
        (disabled.status, disabled.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    assert_eq!(gw.counts(), (0, 0));
    assert_eq!(
        fx.docflow_state().await?,
        (
            "QUEUED".into(),
            "ASTRAL_PLATFORM".into(),
            0,
            "PENDING".into()
        )
    );

    // 3. Foreign organization opening the old S2 link is denied with 403 and sees no data.
    let foreign_ctx = TenantCtx {
        org_id: OrgId::from_parts(0, 0, 99),
        ..fx.ctx.clone()
    };
    let for_err = deliver(&store, &foreign_ctx, &fx.s2, &ops, &gw, &fx.vault, CLAIM_AT)
        .await
        .err()
        .ok_or("foreign org must be denied")?;
    assert_eq!(for_err.status, 403);
    let for_read = fx
        .read_projection(&foreign_ctx, "ru.tks.outbox", "{}")
        .await
        .err()
        .ok_or("foreign org read must be denied")?;
    assert_eq!(for_read.status, 403);

    // 4. Stale client after epoch update is fenced with 409 and cannot send.
    {
        let tx = fx.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE _aifina_authority_state SET writer_epoch=2 WHERE id=1",
            [],
        )?;
        tx.commit()?;
    }
    let fenced = deliver(&store, &fx.ctx, &fx.s2, &ops, &gw, &fx.vault, CLAIM_AT)
        .await
        .err()
        .ok_or("stale writer must be fenced")?;
    assert_eq!(
        (fenced.status, fenced.code.as_str()),
        (409, "aifina.sys.placement_fenced")
    );
    assert_eq!(gw.counts(), (0, 0));

    // Restore writer epoch to 1 and move S2 to SENT (already accepted at operator before revocation).
    {
        let tx = fx.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE _aifina_authority_state SET writer_epoch=1 WHERE id=1",
            [],
        )?;
        tx.commit()?;
    }
    assert!(matches!(
        store
            .transition(
                &fx.ctx,
                &fx.s2,
                Transition::Claim("ASTRAL_PLATFORM"),
                CLAIM_AT,
            )
            .await?,
        Claim::Send(_)
    ));

    // 5. Revoked user, read-only external_auditor, and AI agent cannot lookup or acknowledge SENT S2.
    gw.set_receipt(Some(canonical_pdo("ASTRAL_PLATFORM", S2_ID)?))?;
    for role in ["org_admin", "external_auditor"] {
        let mut denied_lookup = fx.ctx.clone();
        denied_lookup.active_role_id = role.into();
        let rev_err = deliver(&store, &denied_lookup, &fx.s2, &ops, &gw, &fx.vault, ACK_AT)
            .await
            .err()
            .ok_or(format!("role {role} must not lookup SENT S2"))?;
        assert_eq!(
            (rev_err.status, rev_err.code.as_str()),
            (403, "aifina.authz.access_denied"),
            "role={role}"
        );
    }
    let mut auditor_ctx = fx.ctx.clone();
    auditor_ctx.active_role_id = "external_auditor".into();
    let auditor_pdo: TksPdoReceipt =
        serde_json::from_slice(&canonical_pdo("ASTRAL_PLATFORM", S2_ID)?)?;
    let auditor_ack_err = store
        .transition(
            &auditor_ctx,
            &fx.s2,
            Transition::Acknowledge(auditor_pdo, "vault://sha256/00".into()),
            ACK_AT,
        )
        .await
        .err()
        .ok_or("read-only external_auditor must not acknowledge SENT S2")?;
    assert_eq!(
        (auditor_ack_err.status, auditor_ack_err.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    let mut agent_ctx = fx.ctx.clone();
    agent_ctx.actor_kind = ActorKind::Ai;
    let agent_err = deliver(&store, &agent_ctx, &fx.s2, &ops, &gw, &fx.vault, ACK_AT)
        .await
        .err()
        .ok_or("AI agent must not reconcile SENT S2")?;
    assert_eq!(
        (agent_err.status, agent_err.code.as_str()),
        (403, "aifina.authz.access_denied")
    );
    assert_eq!(gw.counts(), (0, 0));
    assert_eq!(
        fx.docflow_state().await?,
        ("SENT".into(), "ASTRAL_PLATFORM".into(), 0, "PENDING".into())
    );

    // 6. Authorized successor (new actor & session, owner with tax.register.read, outbound disabled)
    // reconciles the operator-accepted S2 via lookup_delivery_receipt without any send!
    let successor_ctx = TenantCtx {
        actor_id: ActorId::from_parts(0, 0, 77),
        session_id: SessionId::from_parts(0, 0, 77),
        active_role_id: "owner".into(),
        ..fx.ctx.clone()
    };
    deliver(&store, &successor_ctx, &fx.s2, &ops, &gw, &fx.vault, ACK_AT).await?;
    assert_eq!(gw.counts(), (0, 1));
    assert_eq!(
        fx.docflow_state().await?,
        (
            "DELIVERED_OPERATOR".into(),
            "ASTRAL_PLATFORM".into(),
            1,
            "SENT".into()
        )
    );
    Ok(())
}

#[tokio::test]
async fn dispatch_rejects_mismatched_org_key_or_body_before_egress() -> TestResult {
    let ops = operators();
    let fx = Fixture::open_and_enqueue("mismatch").await?;
    let store = fx.store();
    let Claim::Send(payload) = store
        .transition(
            &fx.ctx,
            &fx.s2,
            Transition::Claim("ASTRAL_PLATFORM"),
            CLAIM_AT,
        )
        .await?
    else {
        return Err("expected winning claim".into());
    };
    let gw = OperatorStub::new(false);
    let base = ops.selected().1.request(
        &fx.ctx.org_id,
        S2_ID,
        "ASTRAL_PLATFORM",
        payload.as_bytes().to_vec(),
    )?;

    // Wrong org_id
    let mut bad_org = base.clone();
    bad_org.org_id = OrgId::from_parts(0, 0, 88);
    // Wrong Idempotency-Key
    let mut bad_key = base.clone();
    bad_key.headers.insert(
        "Idempotency-Key".into(),
        "tax_01J00000000000000000000999".into(),
    );
    // Wrong body
    let mut bad_body = base;
    bad_body.body_bytes = Some(b"{}".to_vec());

    for (label, req) in [("org", bad_org), ("key", bad_key), ("body", bad_body)] {
        let err = reservation::dispatch(
            &store,
            &fx.ctx,
            &fx.s2,
            &gw,
            CLAIM_AT,
            Claim::Send(payload.clone()),
            Some((&ops, req)),
        )
        .await
        .err()
        .ok_or(format!("mismatch {label} must be rejected"))?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.tax.invalid_input"),
            "label={label}"
        );
    }
    assert_eq!(gw.counts(), (0, 0));
    Ok(())
}
