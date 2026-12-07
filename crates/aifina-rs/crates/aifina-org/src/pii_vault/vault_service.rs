//! Domain `PiiVaultService`: subject creation, authorized audited decryption
//! (`pii.subject.read` / `pii.statutory_archive.read`), hold management, and
//! consent-withdrawal vs explicit full-shredding entrypoint (`ADR-013`).

use std::fmt;
use std::sync::Arc;

use aifina_core::{ActorKind, IJSON_MAX_SAFE_INT, IJSON_MIN_SAFE_INT, PrefixedUlid};
use aifina_ports::{
    DocumentRenderPort, ExternalRetentionKeyringPort, FileCustodyPort, SubjectKeySlotRef,
};
use ed25519_dalek::{SigningKey, VerifyingKey};
use jiff::Timestamp;
use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use zeroize::Zeroizing;

use crate::pii_vault::blind_index::{BlindIndexFieldKind, compute_blind_index_hmac};
use crate::pii_vault::envelope_crypto::{AadContextParts, PiiEnvelopeCrypto};
use crate::pii_vault::records::{
    BlindIndexRecord, RetentionHoldRecord, SubjectRecord, VaultCipherRecord, VaultKeyRecord,
};
use crate::pii_vault::replay_and_bundle::WormDestructionHistorySink;
use crate::pii_vault::retention::{retention_bucket_for_iso_date, utc_date_from_epoch_secs};
use crate::pii_vault::rkn179_act_builder::{
    Rkn179EntityDetails, Rkn179Signer, Rkn179SignerEvidenceMode,
};
use crate::pii_vault::store_port::{
    ArchiveReadRequest, CreateSubjectInput, DestructionAuditAttribution, OperationalReadRequest,
    PiiVaultAuthzContext, PiiVaultReadAuditEntry, PiiVaultStore, ScheduledRetentionMandate,
};
use crate::pii_vault::types::{
    CipherSlot, DestructionReasonCode, DestructionSlot, KeySlot, PiiVaultError, VaultStatus,
};
use crate::pii_vault::vault_orchestrator::{
    CrashBoundary, DestructionOutcome, DestructionRequest, PiiDestructionOrchestrator,
};

/// Strict allowlist of statutory keys permitted inside `CORE_PII` (`CORE_STATUTORY_DEK`).
/// Operational contact fields (`phone`, `mobilePhone`, `email`, `notes`, messengers, marketing
/// preferences, etc.) MUST live exclusively in `OPERATIONAL_PII` (`OPT_OPERATIONAL_DEK`) so
/// consent withdrawal under hold immediately and irreversibly destroys them (`Blocker 3` invariant).
const CORE_STATUTORY_ALLOWED_KEYS: &[&str] = &[
    "fio",
    "fullName",
    "lastName",
    "firstName",
    "middleName",
    "patronymic",
    "birthDate",
    "birthPlace",
    "citizenship",
    "taxResidency",
    "snils",
    "inn",
    "innFl",
    "passport",
    "passportSeries",
    "passportNumber",
    "passportIssuedBy",
    "passportIssuedAt",
    "identityDoc",
    "registrationAddress",
    "legalAddress",
    "statutoryBasis",
    "employmentRecord",
];

/// Operational/contact key tokens forbidden even inside nested objects of statutory `CORE_PII` fields.
const FORBIDDEN_NESTED_OPERATIONAL_TOKENS: &[&str] = &[
    "phone",
    "mobile",
    "telephone",
    "email",
    "mail",
    "telegram",
    "whatsapp",
    "viber",
    "messenger",
    "skype",
    "note",
    "comment",
    "marketing",
    "channel",
    "contact",
    "correspondence",
    "sms",
    "chat",
];

/// Zeroizing JSON object key wrapper so deserialized keys are wiped on drop (`Major 7`).
struct ZeroizingJsonKey(Zeroizing<String>);

impl<'de> Deserialize<'de> for ZeroizingJsonKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl Visitor<'_> for KeyVisitor {
            type Value = ZeroizingJsonKey;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object key string")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(ZeroizingJsonKey(Zeroizing::new(v.to_owned())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(ZeroizingJsonKey(Zeroizing::new(v)))
            }
        }
        deserializer.deserialize_string(KeyVisitor)
    }
}

/// Zeroizing JSON AST used for PII payload partitioning and validation (`Major 7`).
///
/// Every string and object key allocation is wrapped in [`Zeroizing<String>`] from creation and
/// moved (never cloned) during partitioning, so zero unzeroized plaintext copies are dropped.
enum ZeroizingPiiValue {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    String(Zeroizing<String>),
    Array(Vec<ZeroizingPiiValue>),
    Object(Vec<(Zeroizing<String>, ZeroizingPiiValue)>),
}

impl ZeroizingPiiValue {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn estimated_json_bytes(&self) -> usize {
        match self {
            Self::Null | Self::Bool(_) => 5,
            Self::Int(_) | Self::UInt(_) => 24,
            Self::String(s) => s.len().saturating_mul(2).saturating_add(4),
            Self::Array(items) => items
                .iter()
                .map(|i| i.estimated_json_bytes().saturating_add(1))
                .sum::<usize>()
                .saturating_add(2),
            Self::Object(entries) => entries
                .iter()
                .map(|(k, v)| {
                    k.len()
                        .saturating_mul(2)
                        .saturating_add(v.estimated_json_bytes())
                        .saturating_add(5)
                })
                .sum::<usize>()
                .saturating_add(2),
        }
    }
}

impl<'de> Deserialize<'de> for ZeroizingPiiValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PiiValueVisitor;
        impl<'de> Visitor<'de> for PiiValueVisitor {
            type Value = ZeroizingPiiValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a Zero-Float I-JSON value")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(ZeroizingPiiValue::Null)
            }

            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(ZeroizingPiiValue::Bool(v))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                if !(IJSON_MIN_SAFE_INT..=IJSON_MAX_SAFE_INT).contains(&v) {
                    return Err(E::custom("integer exceeds I-JSON safe integer range"));
                }
                Ok(ZeroizingPiiValue::Int(v))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                if v > IJSON_MAX_SAFE_INT as u64 {
                    return Err(E::custom("integer exceeds I-JSON safe integer range"));
                }
                Ok(ZeroizingPiiValue::UInt(v))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(ZeroizingPiiValue::String(Zeroizing::new(v.to_owned())))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(ZeroizingPiiValue::String(Zeroizing::new(v)))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(el) = seq.next_element::<ZeroizingPiiValue>()? {
                    items.push(el);
                }
                Ok(ZeroizingPiiValue::Array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some((ZeroizingJsonKey(k), v)) =
                    map.next_entry::<ZeroizingJsonKey, ZeroizingPiiValue>()?
                {
                    entries.push((k, v));
                }
                Ok(ZeroizingPiiValue::Object(entries))
            }
        }
        deserializer.deserialize_any(PiiValueVisitor)
    }
}

fn upsert_zeroizing_entry(
    entries: &mut Vec<(Zeroizing<String>, ZeroizingPiiValue)>,
    key: Zeroizing<String>,
    val: ZeroizingPiiValue,
) {
    if let Some((_, existing_val)) = entries.iter_mut().find(|(k, _)| k.as_str() == key.as_str()) {
        *existing_val = val;
    } else {
        entries.push((key, val));
    }
}

fn find_entry_str<'a>(
    entries: &'a [(Zeroizing<String>, ZeroizingPiiValue)],
    key: &str,
) -> Option<&'a str> {
    entries
        .iter()
        .find(|(k, _)| k.as_str() == key)
        .and_then(|(_, v)| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn write_jcs_zeroizing_value(
    val: &ZeroizingPiiValue,
    out: &mut Zeroizing<Vec<u8>>,
) -> Result<(), PiiVaultError> {
    match val {
        ZeroizingPiiValue::Null => out.extend_from_slice(b"null"),
        ZeroizingPiiValue::Bool(true) => out.extend_from_slice(b"true"),
        ZeroizingPiiValue::Bool(false) => out.extend_from_slice(b"false"),
        ZeroizingPiiValue::Int(i) => {
            if !(IJSON_MIN_SAFE_INT..=IJSON_MAX_SAFE_INT).contains(i) {
                return Err(PiiVaultError::InvalidIdentifier(
                    "integer exceeds I-JSON safe range".to_owned(),
                ));
            }
            serde_json::to_writer(&mut **out, i)
                .map_err(|e| PiiVaultError::InvalidIdentifier(format!("PII JCS int error: {e}")))?;
        }
        ZeroizingPiiValue::UInt(u) => {
            if *u > IJSON_MAX_SAFE_INT as u64 {
                return Err(PiiVaultError::InvalidIdentifier(
                    "integer exceeds I-JSON safe range".to_owned(),
                ));
            }
            serde_json::to_writer(&mut **out, u).map_err(|e| {
                PiiVaultError::InvalidIdentifier(format!("PII JCS uint error: {e}"))
            })?;
        }
        ZeroizingPiiValue::String(s) => {
            serde_json::to_writer(&mut **out, s.as_str()).map_err(|e| {
                PiiVaultError::InvalidIdentifier(format!("PII JCS string error: {e}"))
            })?;
        }
        ZeroizingPiiValue::Array(items) => {
            out.push(b'[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                write_jcs_zeroizing_value(item, out)?;
            }
            out.push(b']');
        }
        ZeroizingPiiValue::Object(entries) => {
            let mut order: Vec<usize> = (0..entries.len()).collect();
            // RFC 8785 §3.2.3: sort object keys by UTF-16 code unit order.
            order.sort_by(|&a, &b| entries[a].0.encode_utf16().cmp(entries[b].0.encode_utf16()));
            out.push(b'{');
            for (idx, pos) in order.into_iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut **out, entries[pos].0.as_str()).map_err(|e| {
                    PiiVaultError::InvalidIdentifier(format!("PII JCS key error: {e}"))
                })?;
                out.push(b':');
                write_jcs_zeroizing_value(&entries[pos].1, out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

fn serialize_zeroizing_object_jcs(
    entries: Vec<(Zeroizing<String>, ZeroizingPiiValue)>,
) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
    let obj = ZeroizingPiiValue::Object(entries);
    // Pre-allocate full upper bound so the Vec never reallocates & abandons unwiped plaintext.
    let mut out = Zeroizing::new(Vec::with_capacity(obj.estimated_json_bytes().max(64)));
    write_jcs_zeroizing_value(&obj, &mut out)?;
    Ok(out)
}

fn is_core_statutory_allowed_key(key: &str) -> bool {
    CORE_STATUTORY_ALLOWED_KEYS
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(key))
}

fn is_forbidden_nested_operational_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    if lower == "tel" {
        return true;
    }
    FORBIDDEN_NESTED_OPERATIONAL_TOKENS
        .iter()
        .any(|tok| lower.contains(tok))
}

fn check_no_nested_operational_keys(val: &ZeroizingPiiValue) -> Result<(), PiiVaultError> {
    match val {
        ZeroizingPiiValue::Object(entries) => {
            for (k, v) in entries {
                if is_forbidden_nested_operational_key(k.as_str()) {
                    return Err(PiiVaultError::InvalidIdentifier(format!(
                        "operational contact field '{}' must be stored in OPERATIONAL_PII, not CORE_PII",
                        k.as_str()
                    )));
                }
                check_no_nested_operational_keys(v)?;
            }
            Ok(())
        }
        ZeroizingPiiValue::Array(items) => {
            for item in items {
                check_no_nested_operational_keys(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Partitions a person's raw `piiPayload` UTF-8 JSON bytes into strictly separated, zeroizing
/// `(core_pii_json, operational_pii_json, blind_index_fields)` so statutory archive data
/// (`CORE_STATUTORY_DEK`) NEVER retains personal contacts (`phone`, `mobilePhone`, `email`,
/// `notes`, etc.) and intermediate plaintext strings are wiped automatically on drop (`Blocker 3`, `Major 7`).
#[allow(clippy::type_complexity)]
pub fn partition_person_pii_payload_bytes(
    raw_json_bytes: Option<&[u8]>,
) -> Result<
    (
        Zeroizing<Vec<u8>>,
        Zeroizing<Vec<u8>>,
        Vec<(BlindIndexFieldKind, Zeroizing<String>)>,
    ),
    PiiVaultError,
> {
    let parsed: Option<ZeroizingPiiValue> = match raw_json_bytes {
        Some(bytes) if !bytes.is_empty() => Some(serde_json::from_slice(bytes).map_err(|e| {
            PiiVaultError::InvalidIdentifier(format!("invalid person piiPayload JSON: {e}"))
        })?),
        _ => None,
    };
    let mut core_entries: Vec<(Zeroizing<String>, ZeroizingPiiValue)> = Vec::new();
    let mut opt_entries: Vec<(Zeroizing<String>, ZeroizingPiiValue)> = Vec::new();
    let mut blind_fields = Vec::new();

    match parsed {
        None | Some(ZeroizingPiiValue::Null) => {}
        Some(ZeroizingPiiValue::Object(top_entries)) => {
            let mut explicit_core: Option<Vec<(Zeroizing<String>, ZeroizingPiiValue)>> = None;
            let mut explicit_opt: Option<Vec<(Zeroizing<String>, ZeroizingPiiValue)>> = None;
            let mut remaining: Vec<(Zeroizing<String>, ZeroizingPiiValue)> = Vec::new();

            for (k, v) in top_entries {
                if k.as_str() == "core" {
                    if explicit_core.is_some() {
                        return Err(PiiVaultError::InvalidIdentifier(
                            "duplicate 'core' section in person piiPayload is forbidden".to_owned(),
                        ));
                    }
                    match v {
                        ZeroizingPiiValue::Null => {}
                        ZeroizingPiiValue::Object(entries) => explicit_core = Some(entries),
                        _ => {
                            return Err(PiiVaultError::InvalidIdentifier(
                                "explicit 'core' section in piiPayload must be a JSON object"
                                    .to_owned(),
                            ));
                        }
                    }
                } else if k.as_str() == "operational" {
                    if explicit_opt.is_some() {
                        return Err(PiiVaultError::InvalidIdentifier(
                            "duplicate 'operational' section in person piiPayload is forbidden"
                                .to_owned(),
                        ));
                    }
                    match v {
                        ZeroizingPiiValue::Null => {}
                        ZeroizingPiiValue::Object(entries) => explicit_opt = Some(entries),
                        _ => {
                            return Err(PiiVaultError::InvalidIdentifier(
                                "explicit 'operational' section in piiPayload must be a JSON object"
                                    .to_owned(),
                            ));
                        }
                    }
                } else {
                    remaining.push((k, v));
                }
            }

            // Blocker 3 root invariant: Apply the EXACT SAME strict statutory allowlist (plus
            // recursive nested operational-contact rejection) to explicit `"core"` entries!
            if let Some(core_sub) = explicit_core {
                for (k, v) in core_sub {
                    if !is_core_statutory_allowed_key(k.as_str()) {
                        return Err(PiiVaultError::InvalidIdentifier(format!(
                            "field '{}' is not on the statutory CORE_PII allowlist; operational/contact fields must be placed in OPERATIONAL_PII",
                            k.as_str()
                        )));
                    }
                    check_no_nested_operational_keys(&v)?;
                    upsert_zeroizing_entry(&mut core_entries, k, v);
                }
            }
            if let Some(opt_sub) = explicit_opt {
                for (k, v) in opt_sub {
                    upsert_zeroizing_entry(&mut opt_entries, k, v);
                }
            }
            for (k, v) in remaining {
                if is_core_statutory_allowed_key(k.as_str()) {
                    check_no_nested_operational_keys(&v)?;
                    upsert_zeroizing_entry(&mut core_entries, k, v);
                } else {
                    upsert_zeroizing_entry(&mut opt_entries, k, v);
                }
            }

            let extract_core_or_opt = |key: &str| -> Option<Zeroizing<String>> {
                find_entry_str(&core_entries, key)
                    .or_else(|| find_entry_str(&opt_entries, key))
                    .map(|s| Zeroizing::new(s.to_owned()))
            };
            let extract_opt = |key: &str| -> Option<Zeroizing<String>> {
                find_entry_str(&opt_entries, key).map(|s| Zeroizing::new(s.to_owned()))
            };

            if let Some(snils) = extract_core_or_opt("snils") {
                blind_fields.push((BlindIndexFieldKind::Snils11, snils));
            }
            if let Some(inn) = extract_core_or_opt("inn").or_else(|| extract_core_or_opt("innFl")) {
                blind_fields.push((BlindIndexFieldKind::InnFl12, inn));
            }
            if let Some(passport) = extract_core_or_opt("passport") {
                blind_fields.push((BlindIndexFieldKind::PassportHash, passport));
            }
            if let Some(phone) = extract_opt("phone")
                .or_else(|| extract_opt("mobile"))
                .or_else(|| extract_opt("mobilePhone"))
                .or_else(|| extract_opt("contactPhone"))
            {
                blind_fields.push((BlindIndexFieldKind::PhoneE164, phone));
            }
            if let Some(email) = extract_opt("email").or_else(|| extract_opt("workEmail")) {
                blind_fields.push((BlindIndexFieldKind::EmailNorm, email));
            }
        }
        Some(_) => {
            return Err(PiiVaultError::InvalidIdentifier(
                "person piiPayload must be a JSON object".to_owned(),
            ));
        }
    }

    let core_bytes = serialize_zeroizing_object_jcs(core_entries)?;
    let opt_bytes = serialize_zeroizing_object_jcs(opt_entries)?;
    Ok((core_bytes, opt_bytes, blind_fields))
}

/// Validates that a `CORE_PII` JSON payload contains ONLY statutory allowlisted top-level fields
/// and ZERO operational contact fields (`phone`, `mobilePhone`, `email`, `notes`, messengers, etc.)
/// even inside nested objects, wiping all intermediate plaintext strings on drop (`Blocker 3`, `Major 7`).
pub fn validate_core_pii_has_no_operational_fields(core_bytes: &[u8]) -> Result<(), PiiVaultError> {
    if core_bytes.is_empty() {
        return Ok(());
    }
    let val: ZeroizingPiiValue = serde_json::from_slice(core_bytes).map_err(|e| {
        PiiVaultError::InvalidIdentifier(format!("invalid CORE_PII JSON payload: {e}"))
    })?;
    match val {
        ZeroizingPiiValue::Object(entries) => {
            for (k, v) in &entries {
                if !is_core_statutory_allowed_key(k.as_str()) {
                    return Err(PiiVaultError::InvalidIdentifier(format!(
                        "field '{}' is not on the statutory CORE_PII allowlist; operational/contact fields must be stored in OPERATIONAL_PII",
                        k.as_str()
                    )));
                }
                check_no_nested_operational_keys(v)?;
            }
            Ok(())
        }
        _ => Err(PiiVaultError::InvalidIdentifier(
            "CORE_PII payload must be a JSON object".to_owned(),
        )),
    }
}

/// Prepared, encrypted PII Vault subject bundle ready to be persisted atomically inside one DB
/// transaction (`PiiVaultStore::insert_subject_bundle` or a co-committed PG `HttpTx2Bridge` hook).
#[derive(Debug, Clone)]
pub struct PreparedSubjectBundle {
    /// Subject metadata row.
    pub subject: SubjectRecord,
    /// Wrapped DEK rows (`CORE_STATUTORY_DEK` + `OPT_OPERATIONAL_DEK`).
    pub keys: Vec<VaultKeyRecord>,
    /// XChaCha20-Poly1305 AEAD cipher rows (`CORE_PII` + `OPERATIONAL_PII`).
    pub ciphers: Vec<VaultCipherRecord>,
    /// HMAC-SHA256 blind index rows across all active BIK versions.
    pub blind_indexes: Vec<BlindIndexRecord>,
}

/// High-level 152-FZ PII Vault domain service coordinating crypto, authorization, audit, and custody.
pub struct PiiVaultService<S: PiiVaultStore> {
    store: Arc<S>,
    keyring: Arc<dyn ExternalRetentionKeyringPort>,
    renderer: Arc<dyn DocumentRenderPort>,
    custody: Arc<dyn FileCustodyPort>,
    signing_key: SigningKey,
    operator: Rkn179EntityDetails,
    processor: Option<Rkn179EntityDetails>,
    signer_mode: Rkn179SignerEvidenceMode,
    worm_sink: Option<Arc<dyn WormDestructionHistorySink>>,
}

impl<S: PiiVaultStore> PiiVaultService<S> {
    /// Constructs a [`PiiVaultService`].
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        store: Arc<S>,
        keyring: Arc<dyn ExternalRetentionKeyringPort>,
        renderer: Arc<dyn DocumentRenderPort>,
        custody: Arc<dyn FileCustodyPort>,
        signing_key: SigningKey,
        operator: Rkn179EntityDetails,
        processor: Option<Rkn179EntityDetails>,
        signer_mode: Rkn179SignerEvidenceMode,
    ) -> Self {
        Self {
            store,
            keyring,
            renderer,
            custody,
            signing_key,
            operator,
            processor,
            signer_mode,
            worm_sink: None,
        }
    }

    /// Attaches a write-ahead external [`WormDestructionHistorySink`] invoked strictly BEFORE
    /// Phase 4 database destruction commits (`Blocker 6`).
    #[must_use]
    pub fn with_worm_sink(mut self, sink: Arc<dyn WormDestructionHistorySink>) -> Self {
        self.worm_sink = Some(sink);
        self
    }

    /// Validates, encrypts, wraps DEKs, and builds blind indexes for a new subject without yet
    /// committing to storage — enabling atomic co-commit with `party_party`, `sys_outbox`, and
    /// `cmd_receipt` inside a single PostgreSQL `TenantTx` (`Blocker 2` atomicity invariant).
    pub fn prepare_subject_bundle(
        &self,
        input: CreateSubjectInput,
    ) -> Result<PreparedSubjectBundle, PiiVaultError> {
        validate_core_pii_has_no_operational_fields(input.core_pii_json.as_slice())?;
        let deks = PiiEnvelopeCrypto::generate_subject_deks()?;
        let bucket_date = input
            .effective_retain_until
            .as_deref()
            .unwrap_or(&input.creation_date_utc);
        let bucket_id = retention_bucket_for_iso_date(bucket_date)?;

        let org_s = input.org_id.as_str().to_owned();
        let (core_key, core_cipher) = self.build_slot_key_and_cipher(
            &org_s,
            &input.subject_id,
            &bucket_id,
            input.kek_version,
            KeySlot::CoreStatutoryDek,
            &deks.core_zeroizing(),
            input.core_pii_json.as_slice(),
            input.created_at_ms,
        )?;
        let (opt_key, opt_cipher) = self.build_slot_key_and_cipher(
            &org_s,
            &input.subject_id,
            &bucket_id,
            input.kek_version,
            KeySlot::OptOperationalDek,
            &deks.opt_zeroizing(),
            input.operational_pii_json.as_slice(),
            input.created_at_ms,
        )?;

        let subject = SubjectRecord {
            id: input.subject_id.clone(),
            org_id: org_s.clone(),
            party_id: input.party_id.clone(),
            subject_category: input.subject_category,
            vault_status: VaultStatus::Active,
            max_retention_basis: input.max_retention_basis,
            effective_retain_until: input.effective_retain_until.clone(),
            active_fz402_hold: input.active_fz402_hold,
            litigation_hold: input.litigation_hold,
            pending_destruction_op_id: None,
            pending_destruction_slot: None,
            pending_op_state_json: None,
            consent_revoked_at: None,
            shredded_at: None,
            created_at: input.created_at_ms,
        };
        let keys = vec![core_key, opt_key];
        let ciphers = vec![core_cipher, opt_cipher];

        let mut blind_indexes = Vec::new();
        for (bik_version, bik_bytes) in &input.active_biks {
            for (field_kind, raw_val) in &input.blind_index_fields {
                let hmac_hex = compute_blind_index_hmac(bik_bytes, *field_kind, raw_val.as_str())?;
                blind_indexes.push(BlindIndexRecord {
                    id: gen_pii_ulid()?,
                    org_id: org_s.clone(),
                    subject_id: input.subject_id.clone(),
                    field_kind: *field_kind,
                    bik_version: *bik_version,
                    hmac_sha256_hex: hmac_hex,
                    created_at: input.created_at_ms,
                });
            }
        }

        Ok(PreparedSubjectBundle {
            subject,
            keys,
            ciphers,
            blind_indexes,
        })
    }

    /// Creates a new subject with two independent 32-byte DEKs (`CORE_STATUTORY_DEK` and
    /// `OPT_OPERATIONAL_DEK`), externally wrapped through [`ExternalRetentionKeyringPort`],
    /// separate AEAD ciphertexts, and versioned blind indexes.
    pub async fn create_subject(
        &self,
        input: CreateSubjectInput,
    ) -> Result<SubjectRecord, PiiVaultError> {
        let bundle = self.prepare_subject_bundle(input)?;
        self.store
            .insert_subject_bundle(
                &bundle.subject,
                &bundle.keys,
                &bundle.ciphers,
                &bundle.blind_indexes,
            )
            .await?;
        Ok(bundle.subject)
    }

    /// Reads ordinary subject PII (`pii.subject.read`).
    /// Denied for `RESTRICTED_LEGAL_HOLD`, `CRYPTO_SHREDDED`, fenced pending operations, or
    /// unauthorized callers. Persists durable `authz_read_audit` strictly BEFORE plaintext leaves!
    pub async fn read_subject_pii(
        &self,
        authz: &PiiVaultAuthzContext,
        req: &OperationalReadRequest,
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        if !authz.can_read_subject {
            return Err(PiiVaultError::Forbidden(
                "missing pii.subject.read ability".to_owned(),
            ));
        }
        let (subject, keys, ciphers, _holds) = self
            .store
            .load_subject_state(authz.org_id.as_str(), &req.subject_id)
            .await?;
        if subject.vault_status == VaultStatus::RestrictedLegalHold {
            return Err(PiiVaultError::Forbidden(
                "subject is under RESTRICTED_LEGAL_HOLD; ordinary pii.subject.read and AI access are denied"
                    .to_owned(),
            ));
        }
        if subject.vault_status == VaultStatus::CryptoShredded {
            return Err(PiiVaultError::AlreadyShredded(format!(
                "subject {} is CRYPTO_SHREDDED",
                subject.id
            )));
        }
        check_pending_read_fence(&subject, req.cipher_slot)?;

        self.store
            .record_read_audit_durable(&PiiVaultReadAuditEntry {
                org_id: authz.org_id.as_str().to_owned(),
                actor_id: authz.actor_id.clone(),
                subject_id: subject.id.clone(),
                cipher_slot: req.cipher_slot,
                ability_key: "pii.subject.read".to_owned(),
                statutory_purpose: None,
                correlation_id: req.correlation_id.clone(),
                recorded_at_ms: authz.now_epoch_secs.saturating_mul(1000),
            })
            .await?;

        self.decrypt_slot_bytes(&subject, &keys, &ciphers, req.cipher_slot)
    }

    /// Reads statutory archive `CORE_PII` of a `RESTRICTED_LEGAL_HOLD` subject.
    /// Requires `pii.statutory_archive.read`, human actor (0 AI), verified fresh `HumanActorProof`
    /// MFA, an explicit allowed statutory purpose, and durable `authz_read_audit` BEFORE plaintext leaves.
    pub async fn read_statutory_archive_pii(
        &self,
        authz: &PiiVaultAuthzContext,
        req: &ArchiveReadRequest,
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        if authz.actor_kind == ActorKind::Ai {
            return Err(PiiVaultError::AiExecutionForbidden(
                "AI actors are strictly denied access to RESTRICTED_LEGAL_HOLD statutory archives"
                    .to_owned(),
            ));
        }
        if !authz.can_read_statutory_archive {
            return Err(PiiVaultError::Forbidden(
                "missing pii.statutory_archive.read ability".to_owned(),
            ));
        }
        authz.verify_human_mfa("pii.statutory_archive.read")?;

        let (subject, keys, ciphers, _holds) = self
            .store
            .load_subject_state(authz.org_id.as_str(), &req.subject_id)
            .await?;
        if subject.vault_status == VaultStatus::CryptoShredded {
            return Err(PiiVaultError::AlreadyShredded(format!(
                "subject {} is CRYPTO_SHREDDED",
                subject.id
            )));
        }
        check_pending_read_fence(&subject, CipherSlot::CorePii)?;

        self.store
            .record_read_audit_durable(&PiiVaultReadAuditEntry {
                org_id: authz.org_id.as_str().to_owned(),
                actor_id: authz.actor_id.clone(),
                subject_id: subject.id.clone(),
                cipher_slot: CipherSlot::CorePii,
                ability_key: "pii.statutory_archive.read".to_owned(),
                statutory_purpose: Some(format!("{:?}", req.statutory_purpose)),
                correlation_id: req.correlation_id.clone(),
                recorded_at_ms: authz.now_epoch_secs.saturating_mul(1000),
            })
            .await?;

        self.decrypt_slot_bytes(&subject, &keys, &ciphers, CipherSlot::CorePii)
    }

    /// Registers an event-driven hold under the subject lock (`FOR UPDATE` / `BEGIN IMMEDIATE`).
    pub async fn register_hold(
        &self,
        hold: &RetentionHoldRecord,
    ) -> Result<SubjectRecord, PiiVaultError> {
        self.store.register_retention_hold(hold).await
    }

    /// Releases an open hold under the subject lock (`FOR UPDATE` / `BEGIN IMMEDIATE`).
    ///
    /// Security & Major 1 invariants:
    /// - Strictly requires an authenticated human actor (0 AI) with verified fresh `HumanActorProof`.
    /// - Derives `released_by_actor_id` from `authz.actor_id` (never caller-supplied).
    /// - Derives `release_year` and `released_at_ms` from server UTC clock (`authz.now_epoch_secs`).
    /// - Derives `retain_years_after_release` strictly from the locked `pii_vault_retention_hold`
    ///   row in storage and monotonically preserves `max(current, Jan 1 of release_year + 1 + years)`.
    pub async fn release_hold(
        &self,
        authz: &PiiVaultAuthzContext,
        subject_id: &str,
        hold_id: &str,
    ) -> Result<SubjectRecord, PiiVaultError> {
        if authz.actor_kind == ActorKind::Ai {
            return Err(PiiVaultError::AiExecutionForbidden(
                "AI actors are forbidden from releasing PII retention holds".to_owned(),
            ));
        }
        if authz.actor_kind != ActorKind::Human {
            return Err(PiiVaultError::Forbidden(
                "releasing a PII retention hold requires an authenticated human actor".to_owned(),
            ));
        }
        authz.verify_human_mfa("pii.retention_hold.release")?;

        let release_year = Timestamp::from_second(authz.now_epoch_secs)
            .map_err(|e| PiiVaultError::InvalidIdentifier(format!("invalid release epoch: {e}")))?
            .to_zoned(jiff::tz::TimeZone::UTC)
            .year();
        let released_at_ms = authz.now_epoch_secs.saturating_mul(1000);

        self.store
            .release_retention_hold(
                authz.org_id.as_str(),
                subject_id,
                hold_id,
                &authz.actor_id,
                release_year,
                released_at_ms,
            )
            .await
    }

    /// Consent withdrawal (152-FZ Art. 9(2), Art. 21(5)):
    /// - Under active retention/hold: destroys `OPT_OPERATIONAL_DEK` only, clears operational
    ///   ciphertext/nonce and `PHONE_E164`/`EMAIL_NORM`, records an `OPT_OPERATIONAL_DEK` act,
    ///   and enters `RESTRICTED_LEGAL_HOLD`.
    /// - When retention expired and 0 holds: performs full `ALL_SUBJECT_KEYS` shredding.
    pub async fn withdraw_consent(
        &self,
        authz: &PiiVaultAuthzContext,
        subject_id: &str,
        signers: Vec<Rkn179Signer>,
        correlation_id: &str,
        crash_at: Option<CrashBoundary>,
    ) -> Result<DestructionOutcome, PiiVaultError> {
        authz.verify_shred_actor_and_mfa()?;
        let today_utc = utc_date_from_epoch_secs(authz.now_epoch_secs);
        let (subj, _, _, holds) = self
            .store
            .load_subject_state(authz.org_id.as_str(), subject_id)
            .await?;
        let open_holds = holds.iter().filter(|h| h.released_at.is_none()).count();
        let target_slot = match crate::pii_vault::retention::check_full_shred_eligibility(
            &subj, open_holds, &today_utc,
        ) {
            Ok(()) => DestructionSlot::AllSubjectKeys,
            Err(PiiVaultError::LegalHoldLocked(_)) => DestructionSlot::OptOperationalDek,
            Err(other) => return Err(other),
        };
        let attribution = DestructionAuditAttribution::human(&authz.actor_id);
        self.orchestrator()
            .execute(DestructionRequest {
                authz: authz.clone(),
                subject_id: subject_id.to_owned(),
                target_slot,
                reason_code: DestructionReasonCode::ConsentRevoked215,
                signers,
                correlation_id: correlation_id.to_owned(),
                audit_attribution: attribution,
                crash_at,
            })
            .await
    }

    /// Explicit full crypto-shredding (`ALL_SUBJECT_KEYS`).
    /// Under any active hold or retention, returns RFC 9457 `423 aifina.archive.legal_hold_locked`
    /// with ZERO mutations.
    pub async fn shred_subject_all_keys(
        &self,
        authz: &PiiVaultAuthzContext,
        subject_id: &str,
        reason_code: DestructionReasonCode,
        signers: Vec<Rkn179Signer>,
        correlation_id: &str,
        crash_at: Option<CrashBoundary>,
    ) -> Result<DestructionOutcome, PiiVaultError> {
        authz.verify_shred_actor_and_mfa()?;
        let attribution = DestructionAuditAttribution::human(&authz.actor_id);
        self.orchestrator()
            .execute(DestructionRequest {
                authz: authz.clone(),
                subject_id: subject_id.to_owned(),
                target_slot: DestructionSlot::AllSubjectKeys,
                reason_code,
                signers,
                correlation_id: correlation_id.to_owned(),
                audit_attribution: attribution,
                crash_at,
            })
            .await
    }

    /// Scheduled retention-expiry crypto-shredding (`DestructionReasonCode::RetentionExpired` ONLY).
    ///
    /// Authorized strictly by an Ed25519-signed [`ScheduledRetentionMandate`] issued by a human
    /// officer (verified against `officer_verifying_key` at `now_epoch_secs`), executed as
    /// `ActorKind::Service` with `initiator_user_id = mandate.authorized_by_officer_id` — NEVER
    /// forging a `HumanActorProof` and NEVER executable by `ActorKind::Ai`.
    #[allow(clippy::too_many_arguments)]
    pub async fn shred_expired_subject_by_schedule(
        &self,
        mandate: &ScheduledRetentionMandate,
        officer_verifying_key: &VerifyingKey,
        subject_id: &str,
        signers: Vec<Rkn179Signer>,
        correlation_id: &str,
        now_epoch_secs: i64,
    ) -> Result<DestructionOutcome, PiiVaultError> {
        mandate.verify(&mandate.org_id, officer_verifying_key, now_epoch_secs)?;
        let service_actor_id = "svc_retention_scheduler";
        let service_ctx = PiiVaultAuthzContext {
            org_id: mandate.org_id.clone(),
            actor_id: service_actor_id.to_owned(),
            actor_kind: ActorKind::Service,
            can_read_subject: false,
            can_read_statutory_archive: false,
            can_shred_subject: true,
            human_proof: None,
            now_epoch_secs,
        };
        let attribution = DestructionAuditAttribution::scheduled_service(
            service_actor_id,
            mandate.authorized_by_officer_id.as_str(),
        );
        self.orchestrator()
            .execute(DestructionRequest {
                authz: service_ctx,
                subject_id: subject_id.to_owned(),
                target_slot: DestructionSlot::AllSubjectKeys,
                reason_code: DestructionReasonCode::RetentionExpired,
                signers,
                correlation_id: correlation_id.to_owned(),
                audit_attribution: attribution,
                crash_at: None,
            })
            .await
    }

    #[allow(clippy::too_many_arguments)]
    fn build_slot_key_and_cipher(
        &self,
        org_id: &str,
        subject_id: &str,
        bucket_id: &str,
        kek_version: u32,
        key_slot: KeySlot,
        dek: &[u8; 32],
        plaintext: &[u8],
        now_ms: i64,
    ) -> Result<(VaultKeyRecord, VaultCipherRecord), PiiVaultError> {
        let key_id = gen_pii_ulid()?;
        let slot_ref = SubjectKeySlotRef::new(org_id, bucket_id, subject_id, key_slot.as_sql());
        let wrapped = PiiEnvelopeCrypto::wrap_dek_external(self.keyring.as_ref(), &slot_ref, dek)?;
        let (nonce, aad, ct) = PiiEnvelopeCrypto::encrypt_payload(
            dek,
            &AadContextParts {
                org_id,
                subject_id,
                key_id: &key_id,
                schema_version: 1,
            },
            plaintext,
        )?;
        let key = VaultKeyRecord {
            id: key_id.clone(),
            org_id: org_id.to_owned(),
            subject_id: subject_id.to_owned(),
            key_slot,
            kek_version,
            retention_bucket_id: bucket_id.to_owned(),
            wrapped_dek_blob: Some(wrapped),
            dek_sha256_hex: PiiEnvelopeCrypto::dek_sha256_hex(dek),
            active: true,
            created_at: now_ms,
            destroyed_at: None,
        };
        let cipher = VaultCipherRecord {
            id: gen_pii_ulid()?,
            org_id: org_id.to_owned(),
            subject_id: subject_id.to_owned(),
            key_id,
            key_slot,
            cipher_slot: key_slot.cipher_slot(),
            schema_version: 1,
            nonce_24b: Some(nonce.to_vec()),
            aad_context: aad,
            ciphertext_blob: Some(ct),
            updated_at: now_ms,
        };
        Ok((key, cipher))
    }

    fn orchestrator(&self) -> PiiDestructionOrchestrator<S> {
        let orch = PiiDestructionOrchestrator::new(
            Arc::clone(&self.store),
            Arc::clone(&self.keyring),
            Arc::clone(&self.renderer),
            Arc::clone(&self.custody),
            self.signing_key.clone(),
            self.operator.clone(),
            self.processor.clone(),
            self.signer_mode,
        );
        match self.worm_sink {
            Some(ref sink) => orch.with_worm_sink(Arc::clone(sink)),
            None => orch,
        }
    }

    fn decrypt_slot_bytes(
        &self,
        subject: &SubjectRecord,
        keys: &[VaultKeyRecord],
        ciphers: &[VaultCipherRecord],
        cipher_slot: CipherSlot,
    ) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
        let req_key_slot = cipher_slot.required_key_slot();
        let key = keys
            .iter()
            .find(|k| k.key_slot == req_key_slot)
            .ok_or_else(|| PiiVaultError::AlreadyShredded("subject key slot missing".to_owned()))?;
        if !key.active {
            return Err(PiiVaultError::AlreadyShredded(format!(
                "key slot {} is DESTROYED",
                req_key_slot.as_sql()
            )));
        }
        let wrapped = key
            .wrapped_dek_blob
            .as_deref()
            .ok_or_else(|| PiiVaultError::AlreadyShredded("wrapped_dek_blob is NULL".to_owned()))?;
        let cipher = ciphers
            .iter()
            .find(|c| c.cipher_slot == cipher_slot)
            .ok_or_else(|| PiiVaultError::AlreadyShredded("cipher slot missing".to_owned()))?;
        let (Some(nonce), Some(ct)) = (
            cipher.nonce_24b.as_deref(),
            cipher.ciphertext_blob.as_deref(),
        ) else {
            return Err(PiiVaultError::AlreadyShredded(
                "ciphertext_blob / nonce_24b is NULL".to_owned(),
            ));
        };

        let slot_ref = SubjectKeySlotRef::new(
            &subject.org_id,
            &key.retention_bucket_id,
            &subject.id,
            key.key_slot.as_sql(),
        );
        let dek =
            PiiEnvelopeCrypto::unwrap_dek_external(self.keyring.as_ref(), &slot_ref, wrapped)?;
        let aad = AadContextParts {
            org_id: &subject.org_id,
            subject_id: &subject.id,
            key_id: &key.id,
            schema_version: cipher.schema_version,
        };
        PiiEnvelopeCrypto::decrypt_payload(&dek, &aad, nonce, ct)
    }
}

fn gen_pii_ulid() -> Result<String, PiiVaultError> {
    PrefixedUlid::generate("pii")
        .map(|u| u.to_string())
        .map_err(|e| PiiVaultError::Storage(e.to_string()))
}

fn check_pending_read_fence(
    subject: &SubjectRecord,
    cipher_slot: CipherSlot,
) -> Result<(), PiiVaultError> {
    if let (Some(op_id), Some(pending_slot)) = (
        subject.pending_destruction_op_id.as_deref(),
        subject.pending_destruction_slot,
    ) {
        let fenced = match pending_slot {
            DestructionSlot::AllSubjectKeys => true,
            DestructionSlot::OptOperationalDek => cipher_slot == CipherSlot::OperationalPii,
        };
        if fenced {
            return Err(PiiVaultError::DestructionPendingFence(op_id.to_owned()));
        }
    }
    Ok(())
}
