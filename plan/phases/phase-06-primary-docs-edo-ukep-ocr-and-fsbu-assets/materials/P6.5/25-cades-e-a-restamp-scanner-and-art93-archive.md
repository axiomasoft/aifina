# P6.5 · Материал #25 — Жизненный цикл `Detached ONLY` `CAdES-BES -> XLT1 -> CAdES-E-A` (`0xdd`), рекурсивный сканер RustCrypto (`NotAfter - 90d`), `FileCustodyPort` `HTTP 423 Locked` и `ON_DOCNPNO 5.03` в `КНД 1184076`

> **Карточка задачи:** [`P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md`](../../P6.5-vaulter-402fz-legal-hold-cades-a-and-art93-on-docnpno.md)  
> **Нормативные спеки:** [`specs/v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/06`](../../../../specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) (§1.3, §3) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Архитектурный закон:** **Detached ONLY** подписи (прикреплённые `Attached` ЗАПРЕЩЕНЫ в архиве 402-ФЗ!), append-only версионирование `.sig.v{N+1}` в `doc_archive_evidence`, `HTTP 423 Locked` до истечения `retention_until_date` или при `litigation_hold = true`, `0` устаревших описей `16@`/`263@`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Соответствие `§2 Locked Write Set` карточки `P6.5`
| Файл | Назначение | Инвариант / пин |
|---|---|---|
| `crates/aifina-rs/crates/aifina-ports/src/custody.rs` | Расширение `FileCustodyPort`: `apply_retention_hold`, `extend_retention_hold`, `verify_custody_integrity`, guarded `delete_blob`/`commit_new_version`/`restore_revision` -> `HTTP 423 Locked` | `#![forbid(unsafe_code)]`; `0` `axum`/`sqlx`/`rusqlite`/`tokio` |
| `crates/aifina-rs/crates/aifina-crypto-gost/src/cades_a_ats_v3.rs` | `CAdES-E-A` (`0xdd`, `archive-time-stamp-v3` OID `0.4.0.1733.2.4` + `ATSHashIndexV3` OID `0.4.0.19122.1.5`) через DSS 2.0 `>= 2.0.5153` + SVS либо `CryptCP 5.0 >= 5.0.13600` / low-level `CadesMsgEnhanceSignature`; **рекурсивный сканер сроков TSA** на RustCrypto (`cms >= 0.2.3`, `x509-cert >= 0.3.1`, `der >= 0.8.3`, `streebog >= 0.11`) | `#![forbid(unsafe_code)]`; строгий `Detached ONLY`; монотонность `new_gen_time > prev_gen_time` |
| `crates/aifina-rs/crates/aifina-crypto-gost/tests/cryptcp_cades_crosstest.rs` | Обязательный живой cross-test `XLT1 -> CAdES-A -> CAdES-A v2` с `CryptCP 5.0` и SVS | Проверка канонической пересортировки DER `UnsignedAttributes SET` |
| `packs/ru/connector/src/archival_restamper_job.rs` | Ежедневный идемпотентный воркер по индексу `doc_ukep_restamp_due_idx` (`tsp_cert_expires_at_ms <= now + 90d`, пачки `<= 100`) | Добавляет `.sig.v{N+1}` в `doc_archive_evidence`, никогда не перезаписывает `.sig.vN` |
| `packs/ru/connector/src/on_docnpno_503_knd1184076.rs` | Сериализатор `ON_DOCNPNO 5.03` (КНД `1165086`, `windows-1251`) + транспортный контейнер `КНД 1184076` (`<= 10 GiB` / файл `<= 8 GiB`) + валидация `libxml2 2.15.4` sandbox (+ shadow `uppsala =0.12.1`) | `quick-xml = "0.41.0"`, `encoding_rs = "0.8"`; запрет `16@`/`263@` |
| `crates/aifina-rs/crates/aifina-render/src/art93_scan_normalizer.rs` | Приведение сканов к 8-bit grayscale `150–300 DPI`, имя `<= 100` симв., нарезка по границам страниц `<= 60 MiB` (`vol_001..vol_NNN`) | Приказ ФНС № ММВ-7-6/535@ |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Жизненный цикл `Detached ONLY` `CAdES-BES -> CAdES-XLT1 -> CAdES-E-A` (402-ФЗ, 5–75 лет)
```mermaid
flowchart LR
    WEB["Клиент (Browser Plug-in MV3 / PKCS#11)<br/>Откреплённая CAdES-BES (0x01)"]
    SRV["Сервер AiFina (libcades / CSP 5.0 R3)<br/>CAdES-X Long Type 1 (0x5d, .21..25)"]
    ARCH["Архивный контур (DSS >= 2.0.5153 + SVS<br/>или CryptCP >= 5.0.13600 / CadesMsgEnhanceSignature)<br/>CAdES-E-A (0xdd, archive-time-stamp-v3 + ATSHashIndexV3)"]
    SCAN["Ежедневный сканер RustCrypto<br/>cms >= 0.2.3 + x509-cert >= 0.3.1<br/>Рекурсивный NotAfter - 90d"]
    VAULT["Vaulter / FileCustodyPort<br/>Append-only .sig.v1 -> .sig.v2 -> .sig.vN<br/>HTTP 423 Locked"]

    WEB --> SRV --> ARCH --> VAULT
    VAULT --> SCAN -->|"min(NotAfter) <= now + 90d"| ARCH
```

**Три критических технических правила `CAdES-E-A` в стеке КриптоПро:**
1. **Строго `Detached ONLY`:** при смене алгоритма хэширования ГОСТ проверка/усовершенствование *прикреплённой* (`attached`) `CAdES-A` подписи вызывает `IAdESException` КриптоПро и ломает независимую проверку оригинального XML/PDF.
2. **Неприменимость упрощённой `CadesEnhanceMessage` для detached `CAdES-A`:** `CadesEnhanceMessage` не принимает буфер исходного документа, без которого невозможно вычислить `H(content)` для `ATSHashIndexV3` (`0.4.0.19122.1.5`). Поэтому для откреплённых подписей используются строго:
   - **Enterprise Cloud / On-Prem:** REST API v2 **КриптоПро DSS 2.0 (`>= 2.0.5153`, `DSS-5131`/`DSS-5135`)** (`EnhanceOperation`, `SignatureType: "CAdES"`) + верификация **КриптоПро SVS (`DSS-2956`)** (`POST https://<host>/<app>/rest/api/signatures` с `{"SignatureType":"CAdES","Content":"<b64 sig>","Source":"<b64 orig>"}`, проверка `Result == true` для каждого элемента `VerificationResultRest`). *Важно: DSS Lite поддерживает только `CAdES-T` и `XLT1`, для `CAdES-A` нужен полный SignServer DSS `>= 2.0.5153`!*
   - **Standalone / автономный сервер без DSS:** CLI **`CryptCP 5.0` (`>= 5.0.13600 Wyvern` / `5.0.13800`, `libcades >= 2.0.15700`, `CPCSP-14537`)** либо низкоуровневый C API `CryptMsgOpenToDecode` (с подачей документа) + `CadesMsgEnhanceSignature(hMsg, 0, &signPara)` с `dwCadesType = CADES_A (0xdd)`. *(Сборка `5.0.12444` ломает второй архивный штамп, а `5.0.13003` ещё не содержит `-enhance` в `cryptcp`!)*
3. **Вложенные сертификаты TSA и DER-пересортировка `SET`:** `cryptcp` часто помещает сертификаты и CRL оператора штампов времени внутрь вложенных неподписанных атрибутов `signature-time-stamp` (`1.2.840.113549.1.9.16.2.14`) и `CAdES-C-time-stamp` (`1.2.840.113549.1.9.16.2.25`), а не в корень `SignedData.certificates`, а при `CAdES-A -> CAdES-A v2` пересортировывает `UnsignedAttributes ::= SET OF Attribute` по X.690. Поэтому сканер `RustCrypto` обязан обходить дерево **рекурсивно**, а проверка `ATSHashIndexV3` сопоставляет хэши по множеству `unsignedAttrsHashIndex`, а не по позиционному индексу.

### 2.2. Проверенные команды `CryptCP 5.0` (`>= 5.0.13600`) для Standalone/CI cross-test
```bash
# 1. Первичная откреплённая CAdES-A (или XLT1 -> A)
/opt/cprocsp/bin/amd64/cryptcp -sign -thumbprint <SHA1_HEX> -der -detached \
  -cadesa -cadesTSA "http://<tsa-host>/tsp/tsp.srf" doc.xml doc.xml.sig

# 2. Перештамповка CAdES-XLT1 -> CAdES-A и повторная CAdES-A -> CAdES-A v2 (CSP >= 5.0.13600)
/opt/cprocsp/bin/amd64/cryptcp -enhance -cadesa \
  -cadesTSA "http://<tsa-new>/tsp/tsp.srf" /var/aifina/archive/doc.xml.sig

# 3. Офлайн-проверка откреплённой CAdES-A (ErrorCode: 0x00000000; проверяет все 3 слоя штампов)
/opt/cprocsp/bin/amd64/cryptcp -verify -detached -errchain -cadesa \
  /var/aifina/archive/doc.xml /var/aifina/archive/doc.xml.sig
```

### 2.3. Рекурсивный сканер сроков TSA и проверка монотонности `CAdES-E-A` (`cades_a_ats_v3.rs`)
```rust
// crates/aifina-rs/crates/aifina-crypto-gost/src/cades_a_ats_v3.rs (#![forbid(unsafe_code)])
use aifina_core::Failure;
use cms::content_info::ContentInfo;
use cms::signed_data::SignedData;
use der::Decode;
use x509_cert::Certificate;

pub const OID_SIG_TIMESTAMP_STR: &str     = "1.2.840.113549.1.9.16.2.14";
pub const OID_CADES_C_TIMESTAMP_STR: &str = "1.2.840.113549.1.9.16.2.25";
pub const OID_ARCHIVE_TS_V3_STR: &str     = "0.4.0.1733.2.4";
pub const OID_ATS_HASH_INDEX_V3_STR: &str = "0.4.0.19122.1.5";
pub const OID_CERT_VALUES_STR: &str       = "1.2.840.113549.1.9.16.2.23";
pub const RESTAMP_LEAD_DAYS_MS: i64       = 90 * 86_400_000;
pub const MAX_CMS_RECURSION_DEPTH: usize  = 16;

#[derive(Debug, Clone)]
pub struct ArchivalScanSummary {
    pub archive_ts_v3_count: u32,
    pub has_ats_hash_index_v3: bool,
    pub min_tsa_cert_not_after_ms: i64,
    pub latest_gen_time_ms: i64,
    pub needs_restamp_now: bool,
}

/// Рекурсивно обходит SignedData (корень + вложенные токены TSP .14, .25, archive-time-stamp-v3
/// и неподписанный атрибут certificate-values .23), собирая минимальный NotAfter сертификатов TSA.
pub fn scan_detached_cades_for_restamp(
    cms_der: &[u8],
    now_utc_ms: i64,
) -> Result<ArchivalScanSummary, Failure> {
    let ci = ContentInfo::from_der(cms_der).map_err(|e| {
        Failure::unprocessable("aifina.crypto.cms_der_invalid", &format!("CMS DER: {e}"), None)
    })?;
    let sd = ci.content.decode_as::<SignedData>().map_err(|e| {
        Failure::unprocessable("aifina.crypto.cms_not_signed_data", &format!("SignedData: {e}"), None)
    })?;

    // Архивный инвариант 402-ФЗ: подпись обязана быть ОТКРЕПЛЁННОЙ (encap_content_info.econtent == None)
    if sd.encap_content_info.econtent.is_some() {
        return Err(Failure::unprocessable(
            "aifina.crypto.attached_signature_forbidden_in_archive",
            "Прикреплённые (attached) подписи запрещены в архиве 402-ФЗ (используйте Detached ONLY).",
            Some("Сформируйте откреплённую подпись CAdES-XLT1 / CAdES-E-A."),
        ));
    }

    let mut not_after_list: Vec<i64> = Vec::new();
    let mut gen_times: Vec<i64> = Vec::new();
    let mut archive_ts_v3_count: u32 = 0;
    let mut has_ats_hash_index_v3 = false;

    collect_recursive(
        &sd,
        0,
        &mut not_after_list,
        &mut gen_times,
        &mut archive_ts_v3_count,
        &mut has_ats_hash_index_v3,
    )?;

    let min_tsa_cert_not_after_ms = not_after_list.into_iter().min().ok_or_else(|| {
        Failure::unprocessable("aifina.crypto.no_tsa_certificates_found", "В контейнере отсутствуют сертификаты TSA", None)
    })?;
    let latest_gen_time_ms = gen_times.into_iter().max().unwrap_or(0);
    let needs_restamp_now = min_tsa_cert_not_after_ms <= now_utc_ms.saturating_add(RESTAMP_LEAD_DAYS_MS);

    Ok(ArchivalScanSummary {
        archive_ts_v3_count,
        has_ats_hash_index_v3,
        min_tsa_cert_not_after_ms,
        latest_gen_time_ms,
        needs_restamp_now,
    })
}

/// Строгий инвариант перештамповки: новый штамп обязан быть позже предыдущего
/// и строго ДО истечения сертификата предыдущего штампа TSA.
pub fn validate_restamp_monotonic_window(
    prev_gen_time_ms: i64,
    prev_tsa_cert_not_after_ms: i64,
    new_gen_time_ms: i64,
) -> Result<(), Failure> {
    if !(new_gen_time_ms > prev_gen_time_ms && new_gen_time_ms < prev_tsa_cert_not_after_ms) {
        return Err(Failure::unprocessable(
            "aifina.crypto.cades_a_restamp_window_violation",
            "Нарушено окно монотонности архивного штампа (требуется prev_gen_time < new_gen_time < prev_not_after).",
            Some("Проверьте синхронизацию NTP/TSP и актуальность цепочки сертификатов TSA."),
        ));
    }
    Ok(())
}

fn collect_recursive(
    sd: &SignedData,
    depth: usize,
    not_after_list: &mut Vec<i64>,
    gen_times: &mut Vec<i64>,
    archive_ts_v3_count: &mut u32,
    has_ats_hash_index_v3: &mut bool,
) -> Result<(), Failure> {
    if depth > MAX_CMS_RECURSION_DEPTH {
        return Err(Failure::unprocessable("aifina.crypto.cms_recursion_limit", "Превышена глубина вложенности CMS", None));
    }
    if let Some(certs) = &sd.certificates {
        for choice in certs.0.iter() {
            if let cms::cert::CertificateChoices::Certificate(cert) = choice {
                push_cert_not_after(cert, not_after_list);
            }
        }
    }
    for si in sd.signer_infos.0.iter() {
        if let Some(unsigned) = &si.unsigned_attrs {
            for attr in unsigned.0.iter() {
                let oid_str = attr.oid.to_string();
                if oid_str == OID_ARCHIVE_TS_V3_STR {
                    *archive_ts_v3_count = archive_ts_v3_count.saturating_add(1);
                }
                if oid_str == OID_ATS_HASH_INDEX_V3_STR {
                    *has_ats_hash_index_v3 = true;
                }
                if oid_str == OID_SIG_TIMESTAMP_STR
                    || oid_str == OID_CADES_C_TIMESTAMP_STR
                    || oid_str == OID_ARCHIVE_TS_V3_STR
                {
                    for val in attr.values.iter() {
                        if let Ok(nested_ci) = ContentInfo::from_der(val.value()) {
                            if let Ok(nested_sd) = nested_ci.content.decode_as::<SignedData>() {
                                // Извлекаем genTime из TSTInfo (encap_content_info) и рекурсивно обходим вложенные сертификаты
                                if let Some(gt) = extract_tst_info_gen_time_ms(&nested_sd) {
                                    gen_times.push(gt);
                                }
                                collect_recursive(&nested_sd, depth + 1, not_after_list, gen_times, archive_ts_v3_count, has_ats_hash_index_v3)?;
                            }
                        }
                    }
                } else if oid_str == OID_CERT_VALUES_STR {
                    for val in attr.values.iter() {
                        if let Ok(certs_seq) = der::asn1::SequenceOf::<Certificate, 32>::from_der(val.value()) {
                            for cert in certs_seq.iter() {
                                push_cert_not_after(cert, not_after_list);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn push_cert_not_after(cert: &Certificate, out: &mut Vec<i64>) {
    let unix_secs = cert.tbs_certificate.validity.not_after.to_unix_duration().as_secs() as i64;
    out.push(unix_secs.saturating_mul(1_000));
}

fn extract_tst_info_gen_time_ms(sd: &SignedData) -> Option<i64> {
    let raw = sd.encap_content_info.econtent.as_ref()?.value();
    // ASN.1 TSTInfo: version, policy, messageImprint, serialNumber, genTime (GeneralizedTime)
    let mut reader = der::SliceReader::new(raw).ok()?;
    reader.sequence(|r| {
        let _ver: der::Any = r.decode()?;
        let _pol: der::Any = r.decode()?;
        let _imp: der::Any = r.decode()?;
        let _ser: der::Any = r.decode()?;
        let gt: der::asn1::GeneralizedTime = r.decode()?;
        Ok(gt.to_unix_duration().as_secs() as i64 * 1_000)
    }).ok()
}
```

### 2.4. Контракт `FileCustodyPort` `HTTP 423 Locked` и WORM-триггер SQL
```sql
-- crates/aifina-rs/crates/aifina-store-pg/migrations/0065_doc_archive_93nk_schema.sql
CREATE OR REPLACE FUNCTION trg_doc_archive_worm_guard() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ERR_LEGAL_HOLD: WORM archive row cannot be deleted (402-FZ)' USING ERRCODE = 'P0423';
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF OLD.retention_until_date IS NOT NULL
           AND (NEW.retention_until_date IS NULL OR NEW.retention_until_date < OLD.retention_until_date) THEN
            RAISE EXCEPTION 'ERR_LEGAL_HOLD: retention_until_date cannot be shortened' USING ERRCODE = 'P0423';
        END IF;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
```
Любой вызов `FileCustodyPort::delete_blob`, `commit_new_version` или `restore_revision` при `retention_until_date.is_none() || current_date <= retention_until_date || litigation_hold` возвращает RFC 9457 **`HTTP 423 Locked`** (`urn:aifina:problem:archive:legal-hold-locked`).

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Матрица 6 горизонтов хранения 402-ФЗ и коллизия 152-ФЗ
| Категория | Формула `retention_until_date` | Триггер разблокировки / 152-ФЗ |
|---|---|---|
| `STD_5Y` | `{max(doc_year, debt_settled_year) + 5}-12-31` | Сдвигается вперёд при погашении ДЗ/КЗ или зачёте аванса |
| `INSURANCE_6Y` | `{report_year + 6}-12-31` | пп. 6 п. 3.4 ст. 23 НК РФ |
| `FA_5Y_POST_EXIT` | `NULL` (бессрочно на время амортизации) | При `AssetDisposedEvent` -> `{disposal_year + 5}-12-31` |
| `LOSS_CARRY_15Y` | `NULL` (на период переноса убытка ст. 283 НК) | При погашении убытка -> `{loss_exhausted_year + 5}-12-31` |
| `HR_50Y` / `HR_75Y` | `{term_year + 50}-12-31` (`>= 2003`) / `+75` (`< 2003`) | ст. 22.1 125-ФЗ |
| 152-ФЗ отзыв согласия | `ACTIVE -> RESTRICTED_LEGAL_HOLD -> SHREDDED` | До `max(effective_retain_till)` стирается только `opt_pii`, `DEK_subject` защищён; после истечения — шреддинг `DEK_subject` с `0` мутаций `fin_journal_entry` и `.sig` |

### 3.2. Автоответчик ст. 93 / 93.1 НК РФ (`ON_DOCNPNO 5.03` в `КНД 1184076`)
- **Таймеры (по производственному календарю `packs/ru/atcp`):** `6` р.д. квитанция о приёме (п. 5.1 ст. 23 НК), `10` р.д. ответ по ст. 93 НК vs **`5` р.д.** по встречной проверке ст. 93.1 НК, `1` р.д. на подачу уведомления о продлении `КНД 1125045`.
- **Фильтр п. 5 ст. 93 НК:** совпадение `(org_id, authority_code_4, artifact_sha256)` в `tks_demand_item_submission` исключает повторное вложение файла и формирует узел отказа от повторного представления со ссылкой на прежний `inventory_no`.
- **Нормализация и XSD:** электронные ЮЗЭДО выгружаются побайтово (`windows-1251 XML + .sig.vN + EMCHD_1.xml + EMCHD_1.sig`); бумажные сканы приводятся к 8-bit grayscale `150–300 DPI` и режутся на тома строго `<= 60 MiB`; опись `ON_DOCNPNO 5.03` (`КНД 1165086`, `windows-1251`) валидируется `libxml2 2.15.4` в `aifina-parser-sandbox` (+ shadow `uppsala =0.12.1`) внутри контейнера `КНД 1184076` (`<= 10 GiB`, файл `<= 8 GiB`); перед отправкой `submit_signed_container(&HumanActorProof)` проверяется МЧД `003` с кодами ЕСНСИ **`03, 21, 22`**.

---

## 4. Матрица верификации и тестов

| Тест-функция | Крейт | Проверяемый инвариант |
|---|---|---|
| `test_worm_423_locked_and_152fz_legal_hold_lifecycle` | `aifina-docs` | `delete_blob`/`commit_new_version`/`restore_revision` -> `HTTP 423`; отзыв 152-ФЗ -> `RESTRICTED_LEGAL_HOLD`; шреддинг после срока не меняет `fin_journal_entry`/`.sig` |
| `test_cades_a_recursive_scanner_and_90d_trigger` | `aifina-crypto-gost` | Сканер находит `NotAfter` во вложенных атрибутах `.14`/`.25`/`archive-time-stamp-v3`; при `89` сутках выставляет `needs_restamp_now == true`; attached CMS -> отказ |
| `test_cryptcp_50_double_restamp_cades_a_v1_to_v2` | `aifina-crypto-gost` | Цикл `XLT1 -> CAdES-A v1 -> CAdES-A v2` подтверждён живым `CryptCP 5.0`, SVS и `scan_detached_cades_for_restamp`; `new_gen <= prev_gen` -> `cades_a_restamp_window_violation` |
| `test_art93_e2e16_95mib_split_dedup_and_on_docnpno_503_xsd` | `aifina-pack-ru-connector` | УПД `412` отсечён по п. 5 ст. 93 НК; скан `95 MiB` нарезан на `42 MiB + 31 MiB` (8-bit grayscale `<= 60 MiB`); `ON_DOCNPNO 5.03` проходит `libxml2` sandbox + shadow `uppsala =0.12.1` |
| `test_aifina_backup_cas_manifest_verifies_402fz_blobs` | `aifina-store-sqlite` | Все 402-ФЗ артефакты входят в `cas-manifest.jcs.json`; порча 1 байта -> fail-closed `BACKUP_CAS_BLOB_MISSING_OR_CORRUPT` |

```bash
# Команды верификации P6.5
MANIFEST="crates/aifina-rs/Cargo.toml"
! rg -n 'ММВ-7-6/16@|ЕД-7-26/263@' crates/aifina-rs packs/ru
cargo test --manifest-path "$MANIFEST" -p aifina-crypto-gost cryptcp_cades_crosstest
cargo test --manifest-path "$MANIFEST" -p aifina-render art93_scan_normalizer
cargo test --manifest-path "$MANIFEST" -p aifina-pack-ru-connector on_docnpno_503
cargo test --manifest-path "$MANIFEST" -p aifina-xml-xsd --features ci-shadow-uppsala xsd_shadow_uppsala
```
