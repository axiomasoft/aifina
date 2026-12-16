//! Execute sealed VAT examples and the two-country holding on the production tax adapters.
use crate::{CiError, read_utf8_file};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, DocumentId, Money, OrgId, PrefixedUlid,
    SessionId, TenantCtx, TenantId, canonicalize_jcs_string,
};
use aifina_licensing::versioned::{TrustedKeyRing, axlic_issuer::sign_payload_value_as_axlic};
use aifina_tax::{
    application::engine::{TaxEngine, UniversalTaxEngine},
    domain::quote::total,
    ports::contracts::{BundleMetadata, InstallRequest, ProvisionRequest, TaxContext},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;

mod filing;
pub use filing::validate_filing;

pub(crate) fn fail(e: impl std::fmt::Display) -> CiError {
    CiError::Gate(e.to_string())
}
const BASE: &str = "ru-federal-2026";
const OVERLAY: &str = "ru-reg-77-2026";
const EMIRATES: &str = "ae-federal-2026";

/// A posted document and its independent, sealed monetary oracle.
#[derive(Clone)]
pub struct Example {
    id: String,
    doc: DocumentId,
    kind: String,
    date: BusinessDate,
    basis: Money,
    expected: Money,
}
/// Selector fields from a corpus entry whose digest has been checked against the lock.
#[derive(Deserialize)]
pub struct StatutoryVector {
    /// Sealed vector identifier.
    pub id: String,
    /// Canonical family name.
    pub family: String,
    /// First applicable phase.
    pub target_phase: String,
    atcp_pack_ref: String,
    commands: Vec<Value>,
    required_xml_validations: Vec<Value>,
    expected_gl_rsbu: Vec<Value>,
    expected_registers: Value,
}
impl StatutoryVector {
    /// Extract a source document only when every requested operation and oracle is supported.
    pub fn into_vat_example(self) -> Result<Option<Example>, CiError> {
        let [command] = self.commands.as_slice() else {
            return Ok(None);
        };
        let kind = match command["op"].as_str() {
            Some("vat.sale") => "shipment",
            Some("vat.advance") => "advance",
            _ => return Ok(None),
        };
        if self.atcp_pack_ref != "ru-federal-2026@2026.4.1"
            || !self.required_xml_validations.is_empty()
            || !self.expected_gl_rsbu.is_empty()
            || self.expected_registers.as_object().map(|o| o.len()) != Some(1)
        {
            return Ok(None);
        }
        let facts = &command["facts"];
        let rate = facts["rate"]["rate_num"]
            .as_i64()
            .ok_or_else(|| fail("missing VAT rate"))?;
        Ok(Some(Example {
            id: self.id,
            doc: DocumentId::generate(),
            kind: format!("vat_{kind}_{rate}"),
            date: serde_json::from_value(facts["tax_point"].clone()).map_err(fail)?,
            basis: serde_json::from_value(facts["base"].clone()).map_err(fail)?,
            expected: serde_json::from_value(self.expected_registers["tax"].clone())
                .map_err(fail)?,
        }))
    }
}
impl Example {
    fn golden(root: &Path, file: &str, kind: &str) -> Result<Self, CiError> {
        #[derive(Deserialize)]
        struct Vector {
            doc_type: String,
            date: BusinessDate,
            basis: aifina_tax::domain::quote::Basis,
            expected: Money,
        }
        let vectors: Vec<Vector> =
            serde_json::from_str(&read_utf8_file(&root.join(file))?).map_err(fail)?;
        let v = vectors
            .into_iter()
            .find(|v| v.doc_type == kind)
            .ok_or_else(|| fail(file))?;
        Ok(Self {
            id: kind.into(),
            doc: DocumentId::generate(),
            kind: v.doc_type,
            date: v.date,
            basis: v.basis.amount,
            expected: v.expected,
        })
    }
    async fn check(
        &self,
        engine: &UniversalTaxEngine<'_>,
        ctx: &TenantCtx,
        unit: &aifina_core::TaxId,
    ) -> Result<String, CiError> {
        let quote = engine
            .quote(
                ctx,
                &TaxContext {
                    filing_unit_id: unit.clone(),
                    source_doc_id: self.doc.clone(),
                },
            )
            .await
            .map_err(fail)?;
        let sum = total(self.expected.currency, quote.legs.iter().map(|l| l.tax)).map_err(fail)?;
        let functional = total(
            self.expected.currency,
            quote.legs.iter().map(|l| l.reporting_tax),
        )
        .map_err(fail)?;
        if quote.legs.is_empty()
            || quote.basis.amount != self.basis
            || sum != self.expected
            || functional != self.expected
        {
            return Err(fail(format!(
                "{} expected {:?}, got {:?} (reporting {:?})",
                self.id, self.expected, sum, functional
            )));
        }
        aifina_core::jcs_sha256_hex(&quote).map_err(fail)
    }
}

struct Release {
    version: &'static str,
    code: &'static str,
    digest: String,
    request: InstallRequest,
}
impl Release {
    fn load(
        root: &Path,
        country: &str,
        version: &'static str,
        code: &'static str,
        module: Option<Vec<u8>>,
    ) -> Result<Self, CiError> {
        let releases = root.join("packs").join(country).join("atcp/releases");
        let target = format!("{version}/{code}.atcp");
        let archive = std::fs::read(releases.join(&target)).map_err(fail)?;
        let role = |name| read_utf8_file(&releases.join(format!("tuf/{name}.json")));
        let metadata = BundleMetadata {
            roots: vec![],
            timestamp: role("timestamp")?,
            snapshot: role("snapshot")?,
            targets: role("targets")?,
            delegated: None,
            export: read_utf8_file(&releases.join(format!("{target}.export.json")))?,
        };
        Ok(Self {
            version,
            code,
            digest: hex::encode(Sha256::digest(&archive)),
            request: InstallRequest {
                target,
                archive: STANDARD.encode(archive),
                module: module.map(|m| STANDARD.encode(m)),
                metadata,
            },
        })
    }
    async fn activate(
        self,
        engine: &UniversalTaxEngine<'_>,
        org: &TenantCtx,
    ) -> Result<(), CiError> {
        let mut publisher = org.clone();
        publisher.active_role_id = "org_admin".into();
        publisher.correlation_id = CommandReceiptId::generate();
        let receipt = engine
            .install_pack(&publisher, self.request)
            .await
            .map_err(|e| fail(format!("{}: {e}", self.code)))?;
        if receipt.outcome != "Activated" {
            return Err(fail(format!("{}: {}", self.code, receipt.outcome)));
        }
        Ok(())
    }
}

/// Isolated holding with two registered organizations, signed releases and source documents.
pub struct Holding {
    pub(crate) ru: TenantCtx,
    pub(crate) ae: TenantCtx,
    base: Release,
    overlay: Release,
    emirates: Release,
    rub: Vec<Example>,
    regional: Example,
    dirham: Example,
}
impl Holding {
    /// Load the committed artifacts. The production loader verifies signatures and component digests.
    pub fn load(root: &Path, rub: Vec<Example>) -> Result<Self, CiError> {
        if rub.is_empty() {
            return Err(fail("statutory selection executed zero VAT vectors"));
        }
        let ru = TenantCtx {
            tenant_id: TenantId::generate(),
            org_id: OrgId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "chief_accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let ae = TenantCtx {
            org_id: OrgId::generate(),
            correlation_id: CommandReceiptId::generate(),
            ..ru.clone()
        };
        Ok(Self {
            ru,
            ae,
            rub,
            base: Release::load(
                root,
                "ru",
                "2026.4.1",
                BASE,
                Some(
                    aifina_testkit::vat_scenario::fixtures::resolve_ru_wasm_bytes()
                        .map_err(fail)?,
                ),
            )?,
            overlay: Release::load(root, "ru", "2026.4.1", OVERLAY, None)?,
            emirates: Release::load(
                root,
                "ae",
                "2026.1.0",
                EMIRATES,
                Some(std::fs::read(root.join("packs/ae/ae.wasm")).map_err(fail)?),
            )?,
            regional: Example::golden(
                root,
                "packs/ru/atcp/baseline/regional_golden.json",
                "osno_profit_25_rb",
            )?,
            dirham: Example::golden(root, "packs/ae/atcp/golden_tests/vat201.json", "sale_AE-DU")?,
        })
    }

    pub(crate) async fn exercise(self, engine: UniversalTaxEngine<'_>) -> Result<usize, CiError> {
        self.base.activate(&engine, &self.ru).await?;
        self.overlay.activate(&engine, &self.ru).await?;
        let initial = ("2025-Q4", "2025-10-01", "2025-12-31");
        let ru = provision(&engine, &self.ru, OVERLAY, "ru_osno_vat_22", initial).await?;
        let mut before = Vec::new();
        for case in self.rub.iter().chain([&self.regional]) {
            before.push(case.check(&engine, &self.ru, &ru).await?);
        }
        self.emirates.activate(&engine, &self.ae).await?;
        let initial = ("2026-Q1", "2026-01-01", "2026-03-31");
        let ae = provision(&engine, &self.ae, EMIRATES, "ae_mainland_vat", initial).await?;
        self.dirham.check(&engine, &self.ae, &ae).await?;
        for (case, digest) in self.rub.iter().chain([&self.regional]).zip(before) {
            if case.check(&engine, &self.ru, &ru).await? != digest {
                return Err(fail(format!("{} changed after AE activation", case.id)));
            }
        }
        Ok(self.rub.len())
    }
}
async fn provision(
    engine: &UniversalTaxEngine<'_>,
    ctx: &TenantCtx,
    pack: &str,
    preset: &str,
    (period, start, end): (&str, &str, &str),
) -> Result<aifina_core::TaxId, CiError> {
    engine
        .provision_filing_unit(
            ctx,
            ProvisionRequest {
                pack_code: pack.into(),
                preset: preset.into(),
                period: period.into(),
                start: BusinessDate::parse(start).map_err(fail)?,
                end: BusinessDate::parse(end).map_err(fail)?,
            },
        )
        .await
        .map_err(fail)
}

// Only for fresh, private CI databases. Seed the external publisher registry, registered
// taxpayer, entitlement and posted source documents. Activation and quotes go through CQRS.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}
impl Holding {
    pub(crate) fn catalog(&self) -> Result<String, CiError> {
        let anchor = include_str!("../../../packs/ru/atcp/releases/tuf/root.json");
        let meta =
            literal(&canonicalize_jcs_string(&json!({"trustedRootJcs":anchor})).map_err(fail)?);
        let mut sql = String::new();
        for r in [&self.base, &self.overlay, &self.emirates] {
            let id = PrefixedUlid::generate("pkg").map_err(fail)?;
            let kind = if r.code == OVERLAY {
                "regional_overlay"
            } else {
                "federal_base"
            };
            sql += &format!(
                "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES('{id}',1,'{}','development','global',2,{meta},'{}','{kind}');",
                r.version, r.digest
            );
        }
        for (country, currency, num) in [("RU", "RUB", "643"), ("AE", "AED", "784")] {
            let jur = aifina_core::TaxId::generate();
            let cur = PrefixedUlid::generate("cur").map_err(fail)?;
            sql += &format!("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('{cur}','{currency}','{num}',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING;
            INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES('{jur}','{country}','COUNTRY','{country}','{currency}','2020-01-01');");
        }
        let tenant = &self.ru.tenant_id;
        let signing_key = aifina_testkit::license::test_signing_key();
        let template = aifina_testkit::license::signed_license_for_account(
            &signing_key,
            tenant.as_str(),
            1,
            "2029-12-31T23:59:59Z",
        )
        .map_err(fail)?;
        let mut license: Value = serde_json::from_str(&template).map_err(fail)?;
        let envelope = &mut license["envelope"];
        envelope["payload"]["planeBRegcontent"]["channels"] = json!(["development"]);
        let key = envelope["keyId"]
            .as_str()
            .ok_or_else(|| fail("fixture issuer key missing"))?;
        let mut ring = TrustedKeyRing::empty();
        ring.insert(key, signing_key.verifying_key());
        let verified = sign_payload_value_as_axlic(key, &signing_key, &envelope["payload"], &ring)
            .map_err(fail)?;
        let signed = literal(&verified.envelope_jcs);
        let digest = verified.payload_sha256_hex;
        let id = PrefixedUlid::generate("lic").map_err(fail)?;
        sql += &format!("INSERT INTO lic_state(id,created_at,verification_state,updated_at,scope_key,account_id,envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state) VALUES('{id}',1,'VERIFIED_ACTIVE',1,'{tenant}','{tenant}',1,'{digest}',{signed},'VALID');
        INSERT INTO lic_scope_state(scope_key,lic_state_id,account_id,last_accepted_envelope_seq,payload_sha256,signed_envelope_jcs,plane_a_state,updated_at) VALUES('{tenant}','{id}','{tenant}',1,'{digest}',{signed},'VALID',1);");
        Ok(sql)
    }

    pub(crate) fn taxpayer(&self, ctx: &TenantCtx, pg: bool) -> Result<String, CiError> {
        let (org, ten) = (&ctx.org_id, &ctx.tenant_id);
        let russian = org == &self.ru.org_id;
        let (country, currency, settings) = if russian {
            ("RU", "RUB", r#"{"taxRegionCode":"77"}"#)
        } else {
            ("AE", "AED", "{}")
        };
        let mut sql = format!(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}','{ten}',1,'Statutory holding','{country}','{currency}','LEGAL_ENTITY',1,'ACTIVE','{settings}');"
        );
        let (id_field, id_value) = if pg {
            sql += &format!(
                "SELECT axioma.seed_org_authority_and_epoch('{org}',1,'lin_{org}','lin_{org}',1,1);
                INSERT INTO sys_tenant_sync_seq(org_id,last_commit_seq) VALUES('{org}',0);"
            );

            (
                "id,",
                format!("'{}',", PrefixedUlid::generate("lob").map_err(fail)?),
            )
        } else {
            ("", String::new())
        };
        sql += &format!(
            "INSERT INTO lic_org_scope_binding({id_field}org_id,scope_key,account_id,updated_at) VALUES({id_value}'{org}','{ten}','{ten}',1);"
        );
        for case in self
            .rub
            .iter()
            .chain([&self.regional, &self.dirham])
            .filter(|c| c.basis.currency.as_str() == currency)
        {
            let kind = literal(&case.kind);
            let num = literal(&case.id);
            sql += &format!(
                "INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision) VALUES('{}','{org}',1,{kind},{num},1,'{}','POSTED','{currency}',{},0,'manual','{{}}',1,'operator',1);",
                case.doc, case.date, case.basis.minor
            );
        }
        Ok(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn holding() -> Result<Holding, CiError> {
        let root = crate::discover_repo_root()?;
        let path =
            root.join("tools/statutory_harness/vectors/01_vat_2026_transition/VAT-SALE-008.json");
        let v: StatutoryVector = serde_json::from_str(&read_utf8_file(&path)?).map_err(fail)?;
        let example = v
            .into_vat_example()?
            .ok_or_else(|| fail("missing smoke vector"))?;
        Holding::load(&root, vec![example])
    }
    #[tokio::test]
    async fn statutory_holding_smoke() -> Result<(), CiError> {
        assert_eq!(crate::statutory_sqlite(holding()?).await?, 1);
        Ok(())
    }
    #[tokio::test]
    async fn unrelated_signed_export_refuses_activation() -> Result<(), CiError> {
        let mut h = holding()?;
        h.base.request.metadata.export = h.overlay.request.metadata.export.clone();
        let err = crate::statutory_sqlite(h)
            .await
            .expect_err("export binds the archive digest");
        assert!(err.to_string().contains("aifina.tax.tuf_invalid"), "{err}");
        Ok(())
    }
}
