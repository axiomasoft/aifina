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
| `crates/aifina-rs/crates/aifina-crypto-gost/src/cades_a_ats_v3.rs` | `CAdES-E-A` (`0xdd`, `archive-time-stamp-v3` OID `0.4.0.1733.2.4` + `ATSHashIndexV3` OID `0.4.0.19122.1.5`) через DSS 2.0 `>= 2.0.5153` + SVS либо `CryptCP 5.0 >= 5.0.13600` (`std::process::Command` с массивом аргументов, `0` shell, TSA URL из allowlist конфигурации; low-level `CadesMsgEnhanceSignature` потребовал бы расширения `libcades_ffi.rs` из `P6.3` — вне write set `P6.5`); оригинальный документ передаётся **обязательно**; **рекурсивный сканер сроков TSA последнего штампа** на RustCrypto (`cms >= 0.2.3`, `x509-cert >= 0.3.1`, `der >= 0.8.3`, `streebog >= 0.11`) | `#![forbid(unsafe_code)]`; строгий `Detached ONLY`; монотонность `new_gen_time > prev_gen_time` |
| `crates/aifina-rs/crates/aifina-crypto-gost/tests/cryptcp_cades_crosstest.rs` | Обязательный живой cross-test `XLT1 -> CAdES-A -> CAdES-A v2` с `CryptCP 5.0` и SVS | Проверка канонической пересортировки DER `UnsignedAttributes SET` |
| `packs/ru/connector/src/archival_restamper_job.rs` | Ежедневный идемпотентный воркер по индексу `doc_ukep_restamp_due_idx` (`tsp_cert_expires_at_ms <= now + 90d`, пачки `<= 100`, `FOR UPDATE SKIP LOCKED`) | Добавляет `.sig.v{N+1}` в `doc_archive_evidence` (`UNIQUE (org_id, cades_signature_id, evidence_seq)` + CAS по `tsp_cert_expires_at_ms`, см. §2.3), никогда не перезаписывает `.sig.vN` |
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
    SCAN["Ежедневный сканер RustCrypto<br/>cms >= 0.2.3 + x509-cert >= 0.3.1<br/>Рекурсивный обход, NotAfter TSA последнего штампа - 90d"]
    VAULT["Vaulter / FileCustodyPort<br/>Append-only .sig.v1 -> .sig.v2 -> .sig.vN<br/>HTTP 423 Locked"]

    WEB --> SRV --> ARCH --> VAULT
    VAULT --> SCAN -->|"NotAfter(TSA latest genTime) <= now + 90d"| ARCH
```

**Три критических технических правила `CAdES-E-A` в стеке КриптоПро:**
1. **Строго `Detached ONLY`:** при смене алгоритма хэширования ГОСТ проверка/усовершенствование *прикреплённой* (`attached`) `CAdES-A` подписи вызывает `IAdESException` КриптоПро и ломает независимую проверку оригинального XML/PDF.
2. **Неприменимость упрощённой `CadesEnhanceMessage` для detached `CAdES-A`:** `CadesEnhanceMessage` не принимает буфер исходного документа, без которого невозможно вычислить `H(content)` для `ATSHashIndexV3` (`0.4.0.19122.1.5`). Поэтому для откреплённых подписей используются строго:
   - **Enterprise Cloud / On-Prem:** REST API v2 **КриптоПро DSS 2.0 (`>= 2.0.5153`, `DSS-5131`/`DSS-5135`)** (`EnhanceOperation`, `SignatureType: "CAdES"`) + верификация **КриптоПро SVS (`DSS-2956`)** (`POST https://<host>/<app>/rest/api/signatures` с `{"SignatureType":"CAdES","Content":"<b64 sig>","Source":"<b64 orig>"}`, проверка `Result == true` для каждого элемента `VerificationResultRest`). *Важно: DSS Lite поддерживает только `CAdES-T` и `XLT1`, для `CAdES-A` нужен полный SignServer DSS `>= 2.0.5153`!*
   - **Standalone / автономный сервер без DSS:** CLI **`CryptCP 5.0` (`>= 5.0.13600 Wyvern` / `5.0.13800`, `libcades >= 2.0.15700`, `CPCSP-14537`)** либо низкоуровневый C API `CryptMsgOpenToDecode` (с подачей документа) + `CadesMsgEnhanceSignature(hMsg, 0, &signPara)` с `dwCadesType = CADES_A (0xdd)`. *(Сборка `5.0.12444` ломает второй архивный штамп, а `5.0.13003` ещё не содержит `-enhance` в `cryptcp`!)* В `P6.5` низкоуровневый путь не реализуется: `cades_a_ats_v3.rs` — `#![forbid(unsafe_code)]`, а расширение `libcades_ffi.rs` (`<= 200 LOC`) принадлежит `P6.3`; Standalone использует `cryptcp` как подпроцесс. Метод `CryptoProvider::enhance_to_xlt1` / `CadesEnhanceMessage*` из `P6.3` для `CAdES-A` **запрещён**.
3. **Вложенные сертификаты TSA и DER-пересортировка `SET`:** `cryptcp` часто помещает сертификаты и CRL оператора штампов времени внутрь вложенных неподписанных атрибутов `signature-time-stamp` (`1.2.840.113549.1.9.16.2.14`) и `CAdES-C-time-stamp` (`1.2.840.113549.1.9.16.2.25`), а не в корень `SignedData.certificates`, а при `CAdES-A -> CAdES-A v2` пересортировывает `UnsignedAttributes ::= SET OF Attribute` по X.690. Поэтому сканер `RustCrypto` обязан обходить дерево **рекурсивно**, а проверка `ATSHashIndexV3` сопоставляет хэши по множеству `unsignedAttrsHashIndex`, а не по позиционному индексу.

### 2.2. Проверенные команды `CryptCP 5.0` (`>= 5.0.13600`) для Standalone/CI cross-test
```bash
# 1. Первичная откреплённая CAdES-A (или XLT1 -> A)
/opt/cprocsp/bin/amd64/cryptcp -sign -thumbprint <SHA1_HEX> -der -detached \
  -cadesa -cadesTSA "http://<tsa-host>/tsp/tsp.srf" doc.xml doc.xml.sig

# 2. Перештамповка CAdES-XLT1 -> CAdES-A и повторная CAdES-A -> CAdES-A v2 (CSP >= 5.0.13600)
#    Оригинал обязателен (правило 2: без него не вычислить H(content) для ATSHashIndexV3)
/opt/cprocsp/bin/amd64/cryptcp -enhance -detached -cadesa \
  -cadesTSA "http://<tsa-new>/tsp/tsp.srf" /var/aifina/archive/doc.xml /var/aifina/archive/doc.xml.sig

# 3. Офлайн-проверка откреплённой CAdES-A (ErrorCode: 0x00000000; проверяет все 3 слоя штампов)
/opt/cprocsp/bin/amd64/cryptcp -verify -detached -errchain -cadesa \
  /var/aifina/archive/doc.xml /var/aifina/archive/doc.xml.sig
```

### 2.3. Рекурсивный сканер сроков TSA и проверка монотонности `CAdES-E-A` (`cades_a_ats_v3.rs`)
**Семантика срока:** перештамповка нужна, когда истекает TSA-сертификат **самого позднего по `genTime`** штампа (он покрывает все предыдущие слои). `min(NotAfter)` по всему дереву (включая сертификат подписанта и TSA `v1..vN-1`) запрещён: после первой же перештамповки истёкший TSA `v1` навсегда оставлял бы `needs_restamp_now == true` и зацикливал ежедневный job. Все ошибки разбора вложенных токенов — **fail-closed** (молча пропущенный токен выбрасывает свой TSA из расчёта срока).
```rust
// crates/aifina-rs/crates/aifina-crypto-gost/src/cades_a_ats_v3.rs (#![forbid(unsafe_code)])
use aifina_core::Failure;
use cms::cert::CertificateChoices;
use cms::content_info::ContentInfo;
use cms::signed_data::{SignedData, SignerIdentifier};
use der::{Any, Decode, Encode, Reader, SliceReader, Tag};
use x509_cert::Certificate;

pub const OID_SIG_TIMESTAMP_STR: &str     = "1.2.840.113549.1.9.16.2.14";
pub const OID_CADES_C_TIMESTAMP_STR: &str = "1.2.840.113549.1.9.16.2.25";
pub const OID_ARCHIVE_TS_V3_STR: &str     = "0.4.0.1733.2.4";
pub const OID_ATS_HASH_INDEX_V3_STR: &str = "0.4.0.19122.1.5";
pub const OID_CERT_VALUES_STR: &str       = "1.2.840.113549.1.9.16.2.23";
pub const OID_SUBJECT_KEY_ID_STR: &str    = "2.5.29.14";
pub const RESTAMP_LEAD_DAYS_MS: i64       = 90 * 86_400_000;
pub const MAX_CMS_RECURSION_DEPTH: usize  = 16;

#[derive(Debug, Clone)]
pub struct ArchivalScanSummary {
    pub archive_ts_v3_count: u32,
    /// `true` <=> каждый `archive-time-stamp-v3` несёт СОБСТВЕННЫЙ `ATSHashIndexV3` (иначе сканер вернул бы `Err`).
    pub has_ats_hash_index_v3: bool,
    pub latest_gen_time_ms: i64,
    /// `NotAfter` TSA-сертификата самого позднего штампа -> `doc_ukep_signature.tsp_cert_expires_at_ms`.
    pub latest_tsa_cert_not_after_ms: i64,
    pub needs_restamp_now: bool,
}

struct TsToken { gen_time_ms: i64, sid: SignerIdentifier }

fn bad(code: &str, msg: String) -> Failure { Failure::unprocessable(code, &msg, None) }

fn signed_data_of(ci: &ContentInfo) -> Result<SignedData, Failure> {
    ci.content.decode_as::<SignedData>().map_err(|e| bad("aifina.crypto.cms_not_signed_data", format!("SignedData: {e}")))
}

/// Рекурсивно обходит SignedData (корень + вложенные токены TSP `.14`, `.25`, `archive-time-stamp-v3`
/// и `certificate-values` `.23`), собирая пул сертификатов и все штампы; срок берётся у TSA последнего штампа.
pub fn scan_detached_cades_for_restamp(cms_der: &[u8], now_utc_ms: i64) -> Result<ArchivalScanSummary, Failure> {
    let ci = ContentInfo::from_der(cms_der).map_err(|e| bad("aifina.crypto.cms_der_invalid", format!("CMS DER: {e}")))?;
    let sd = signed_data_of(&ci)?;
    // Архивный инвариант 402-ФЗ: подпись обязана быть ОТКРЕПЛЁННОЙ (encap_content_info.econtent == None)
    if sd.encap_content_info.econtent.is_some() {
        return Err(Failure::unprocessable(
            "aifina.crypto.attached_signature_forbidden_in_archive",
            "Прикреплённые (attached) подписи запрещены в архиве 402-ФЗ (используйте Detached ONLY).",
            Some("Сформируйте откреплённую подпись CAdES-XLT1 / CAdES-E-A."),
        ));
    }
    let (mut pool, mut tokens, mut archive_ts_v3_count) = (Vec::new(), Vec::new(), 0_u32);
    collect_recursive(&sd, 0, &mut pool, &mut tokens, &mut archive_ts_v3_count)?;

    let latest = tokens.iter().max_by_key(|t| t.gen_time_ms)
        .ok_or_else(|| bad("aifina.crypto.no_timestamp_tokens_found", "В контейнере нет штампов времени (.14/.25/ATSv3)".into()))?;
    let tsa = pool.iter().find(|c| cert_matches_sid(c, &latest.sid))
        .ok_or_else(|| bad("aifina.crypto.no_tsa_certificates_found", "Сертификат TSA последнего штампа не найден в контейнере".into()))?;
    let latest_tsa_cert_not_after_ms = not_after_ms(tsa)?;
    Ok(ArchivalScanSummary {
        archive_ts_v3_count,
        has_ats_hash_index_v3: archive_ts_v3_count > 0,
        latest_gen_time_ms: latest.gen_time_ms,
        latest_tsa_cert_not_after_ms,
        needs_restamp_now: latest_tsa_cert_not_after_ms <= now_utc_ms.saturating_add(RESTAMP_LEAD_DAYS_MS),
    })
}

/// Строгий инвариант перештамповки: новый штамп обязан быть позже предыдущего
/// и строго ДО истечения TSA-сертификата предыдущего (самого позднего) штампа.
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
    pool: &mut Vec<Certificate>,
    tokens: &mut Vec<TsToken>,
    archive_ts_v3_count: &mut u32,
) -> Result<(), Failure> {
    if depth > MAX_CMS_RECURSION_DEPTH {
        return Err(bad("aifina.crypto.cms_recursion_limit", "Превышена глубина вложенности CMS".into()));
    }
    if let Some(certs) = &sd.certificates {
        pool.extend(certs.0.iter().filter_map(|c| match c {
            CertificateChoices::Certificate(cert) => Some(cert.clone()),
            _ => None,
        }));
    }
    for si in sd.signer_infos.0.iter() {
        let Some(unsigned) = &si.unsigned_attrs else { continue };
        for attr in unsigned.iter() { // UnsignedAttributes = SetOfVec<Attribute>: поле `.0` приватно
            let oid = attr.oid.to_string();
            let is_archive_v3 = oid == OID_ARCHIVE_TS_V3_STR;
            if is_archive_v3 || oid == OID_SIG_TIMESTAMP_STR || oid == OID_CADES_C_TIMESTAMP_STR {
                for val in attr.values.iter() {
                    // `decode_as` по полному TLV (НЕ `from_der(val.value())`: `Any::value()` отрезает тег/длину SEQUENCE).
                    let tok_ci = val.decode_as::<ContentInfo>()
                        .map_err(|e| bad("aifina.crypto.cms_der_invalid", format!("TST {oid}: {e}")))?;
                    let tok = signed_data_of(&tok_ci)?;
                    let [tsi] = tok.signer_infos.0.as_slice() else {
                        return Err(bad("aifina.crypto.tst_signer_count", format!("TST {oid}: требуется ровно 1 SignerInfo (RFC 3161)")));
                    };
                    if is_archive_v3 {
                        *archive_ts_v3_count = archive_ts_v3_count.saturating_add(1);
                        // ATSHashIndexV3 — неподписанный атрибут SignerInfo САМОГО archive-time-stamp-v3 (EN 319 122-1 §5.5.2).
                        let has_idx = tsi.unsigned_attrs.as_ref()
                            .is_some_and(|u| u.iter().any(|a| a.oid.to_string() == OID_ATS_HASH_INDEX_V3_STR));
                        if !has_idx {
                            return Err(bad("aifina.crypto.ats_hash_index_v3_missing", "archive-time-stamp-v3 без ATSHashIndexV3".into()));
                        }
                    }
                    tokens.push(TsToken { gen_time_ms: tst_gen_time_ms(&tok)?, sid: tsi.sid.clone() });
                    collect_recursive(&tok, depth + 1, pool, tokens, archive_ts_v3_count)?;
                }
            } else if oid == OID_CERT_VALUES_STR {
                for val in attr.values.iter() {
                    pool.extend(val.decode_as::<Vec<Certificate>>()
                        .map_err(|e| bad("aifina.crypto.cms_der_invalid", format!("certificate-values: {e}")))?);
                }
            }
        }
    }
    Ok(())
}

fn cert_matches_sid(cert: &Certificate, sid: &SignerIdentifier) -> bool {
    let tbs = &cert.tbs_certificate;
    match sid {
        SignerIdentifier::IssuerAndSerialNumber(ias) => tbs.issuer == ias.issuer && tbs.serial_number == ias.serial_number,
        SignerIdentifier::SubjectKeyIdentifier(skid) => tbs.extensions.as_ref().is_some_and(|exts| exts.iter().any(|e| {
            e.extn_id.to_string() == OID_SUBJECT_KEY_ID_STR && skid.to_der().is_ok_and(|d| d.as_slice() == e.extn_value.as_bytes())
        })),
    }
}

fn not_after_ms(cert: &Certificate) -> Result<i64, Failure> {
    let secs = cert.tbs_certificate.validity.not_after.to_unix_duration().as_secs();
    i64::try_from(secs).ok().and_then(|s| s.checked_mul(1_000))
        .ok_or_else(|| bad("aifina.crypto.cert_time_overflow", "NotAfter вне диапазона i64 мс".into()))
}

/// TSTInfo ::= SEQUENCE { version, policy, messageImprint, serialNumber, genTime GeneralizedTime, .. }.
/// genTime читается сырым TLV: `der::asn1::GeneralizedTime` отвергает дробные секунды, которые RFC 3161 §2.4.2
/// разрешает (КриптоПро TSP выдаёт `YYYYMMDDHHMMSS.fffZ`) — иначе штамп выпал бы, а монотонность потеряла бы мс.
fn tst_gen_time_ms(tok: &SignedData) -> Result<i64, Failure> {
    let err = |m: String| bad("aifina.crypto.tst_gen_time_invalid", m);
    let raw = tok.encap_content_info.econtent.as_ref().ok_or_else(|| err("TST без eContent".into()))?.value();
    let tst_info = Any::from_der(raw).map_err(|e| err(e.to_string()))?;
    if tst_info.tag() != Tag::Sequence { return Err(err("TSTInfo не SEQUENCE".into())); }
    let mut r = SliceReader::new(tst_info.value()).map_err(|e| err(e.to_string()))?;
    for _ in 0..4 { let _: Any = r.decode().map_err(|e| err(e.to_string()))?; } // version, policy, messageImprint, serialNumber
    let gt: Any = r.decode().map_err(|e| err(e.to_string()))?;
    if gt.tag() != Tag::GeneralizedTime { return Err(err("genTime не GeneralizedTime".into())); }
    parse_generalized_time_ms(gt.value()).ok_or_else(|| err("genTime: ожидается YYYYMMDDHHMMSS[.f{1,9}]Z".into()))
}

/// Дробная часть усекается до миллисекунд (явное усечение к нулю, не округление).
fn parse_generalized_time_ms(b: &[u8]) -> Option<i64> {
    let s = std::str::from_utf8(b).ok()?.strip_suffix('Z')?; // DER: строго UTC
    let (main, frac) = s.split_once('.').unwrap_or((s, ""));
    let digits = |x: &str| x.bytes().all(|c| c.is_ascii_digit());
    if main.len() != 14 || !digits(main) || frac.len() > 9 || !digits(frac) { return None; }
    let p = |a: usize, z: usize| main.get(a..z)?.parse::<i16>().ok();
    let q = |a: usize, z: usize| i8::try_from(p(a, z)?).ok();
    let dt = jiff::civil::DateTime::new(p(0, 4)?, q(4, 6)?, q(6, 8)?, q(8, 10)?, q(10, 12)?, q(12, 14)?, 0).ok()?;
    let ms: i64 = format!("{:0<3}", frac.get(..frac.len().min(3))?).parse().ok()?;
    dt.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_millisecond().checked_add(ms)
}
```

**Контракт `archival_restamper_job.rs` (идемпотентность и конкурентность):** выборка `doc_ukep_restamp_due_idx` пачками `<= 100` под `FOR UPDATE SKIP LOCKED` (PG 19) / единственный writer (SQLite); оригинальный документ (`windows-1251` XML / `PDF/A-3u`) **обязательно** передаётся в DSS / `cryptcp` вместе с `.sig.vN`; новый контейнер принимается только если `scan_detached_cades_for_restamp(new)` даёт `archive_ts_v3_count == prev + 1`, `validate_restamp_monotonic_window(prev.latest_gen_time_ms, prev.latest_tsa_cert_not_after_ms, new.latest_gen_time_ms)` и `!new.needs_restamp_now` (иначе `aifina.crypto.cades_a_new_tsa_expiring` — защита от вечного цикла на TSA с коротким сертификатом); запись — одна транзакция `INSERT doc_archive_evidence (.sig.v{N+1})` с `UNIQUE (org_id, cades_signature_id, evidence_seq)` + CAS `UPDATE doc_ukep_signature SET cades_profile = 'CADES_A_ARCHIVAL', tsp_cert_expires_at_ms = :new_latest_tsa_not_after WHERE id = :id AND tsp_cert_expires_at_ms = :prev` (0 строк -> откат, второй воркер не создаёт дубль `.sig.v{N+1}`).

### 2.4. Контракт `FileCustodyPort` `HTTP 423 Locked` и WORM-триггер SQL
```sql
-- crates/aifina-rs/crates/aifina-store-pg/migrations/0065_doc_archive_93nk_schema.sql
CREATE OR REPLACE FUNCTION trg_doc_archive_worm_guard() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'ERR_LEGAL_HOLD: WORM archive row cannot be deleted (402-FZ)' USING ERRCODE = 'P0423';
    END IF;
    IF TG_OP = 'UPDATE' THEN
        -- Запечатанный манифест неизменяем: мутабельны только продление срока, litigation_hold и last_fns_93nk_*
        IF (NEW.org_id, NEW.primary_header_id, NEW.retention_category, NEW.manifest_jcs, NEW.manifest_blake3_hex, NEW.sealed_at_ms)
           IS DISTINCT FROM (OLD.org_id, OLD.primary_header_id, OLD.retention_category, OLD.manifest_jcs, OLD.manifest_blake3_hex, OLD.sealed_at_ms) THEN
            RAISE EXCEPTION 'ERR_LEGAL_HOLD: sealed manifest is immutable (402-FZ)' USING ERRCODE = 'P0423';
        END IF;
        IF OLD.retention_until_date IS NOT NULL
           AND (NEW.retention_until_date IS NULL OR NEW.retention_until_date < OLD.retention_until_date) THEN
            RAISE EXCEPTION 'ERR_LEGAL_HOLD: retention_until_date cannot be shortened' USING ERRCODE = 'P0423';
        END IF;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

-- doc_archive_artifact / doc_archive_evidence: безусловный append-only (перештамповка = INSERT .sig.v{N+1})
CREATE OR REPLACE FUNCTION trg_doc_archive_append_only() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'ERR_LEGAL_HOLD: % is append-only (402-FZ)', TG_TABLE_NAME USING ERRCODE = 'P0423';
END;
$$ LANGUAGE plpgsql;
```
```sql
-- crates/aifina-rs/crates/aifina-store-sqlite/migrations/0065_doc_archive_93nk_schema.sql (паритет SQLite 3.54+ STRICT)
CREATE TRIGGER doc_archive_manifest_no_delete BEFORE DELETE ON doc_archive_manifest
BEGIN SELECT RAISE(ABORT, 'ERR_LEGAL_HOLD: WORM archive row cannot be deleted (402-FZ)'); END;
CREATE TRIGGER doc_archive_manifest_worm BEFORE UPDATE ON doc_archive_manifest
WHEN NEW.org_id IS NOT OLD.org_id OR NEW.primary_header_id IS NOT OLD.primary_header_id
  OR NEW.retention_category IS NOT OLD.retention_category OR NEW.manifest_jcs IS NOT OLD.manifest_jcs
  OR NEW.manifest_blake3_hex IS NOT OLD.manifest_blake3_hex OR NEW.sealed_at_ms IS NOT OLD.sealed_at_ms
  OR (OLD.retention_until_date IS NOT NULL
      AND (NEW.retention_until_date IS NULL OR NEW.retention_until_date < OLD.retention_until_date))
BEGIN SELECT RAISE(ABORT, 'ERR_LEGAL_HOLD: sealed manifest immutable / retention cannot be shortened'); END;
-- + BEFORE UPDATE / BEFORE DELETE ... RAISE(ABORT, ...) без WHEN на doc_archive_artifact и doc_archive_evidence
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
| 152-ФЗ отзыв согласия | `ACTIVE -> RESTRICTED_LEGAL_HOLD -> SHREDDED` | До `max(effective_retain_till)` стирается только `opt_pii`, `DEK_subject` защищён; после истечения — шреддинг `DEK_subject` с `0` мутаций `fin_journal_entry` и `.sig`. **Любой холд с `effective_retain_till IS NULL` (открытый `FA_5Y_POST_EXIT` / `LOSS_CARRY_15Y`) = `+inf`**: SQL `MAX()` игнорирует `NULL`, поэтому предикат шреддинга — `NOT EXISTS (hold WHERE effective_retain_till IS NULL OR effective_retain_till >= :today OR litigation_hold)` |

### 3.2. Автоответчик ст. 93 / 93.1 НК РФ (`ON_DOCNPNO 5.03` в `КНД 1184076`)
- **Таймеры (по производственному календарю `packs/ru/atcp`):** `6` р.д. квитанция о приёме (п. 5.1 ст. 23 НК), `10` р.д. ответ по ст. 93 НК vs **`5` р.д.** по встречной проверке ст. 93.1 НК, `1` р.д. на подачу уведомления о продлении `КНД 1125045`.
- **Фильтр п. 5 ст. 93 НК:** совпадение `(org_id, authority_code_4, artifact_sha256)` в `tks_demand_item_submission` исключает повторное вложение файла и формирует узел отказа от повторного представления со ссылкой на прежний `inventory_no`.
- **Нормализация и XSD:** электронные ЮЗЭДО выгружаются побайтово (`windows-1251 XML + .sig.vN + EMCHD_1.xml + EMCHD_1.sig`); бумажные сканы приводятся к 8-bit grayscale `150–300 DPI` и режутся на тома строго `<= 60 MiB`; опись `ON_DOCNPNO 5.03` (`КНД 1165086`, `windows-1251`) валидируется `libxml2 2.15.4` в `aifina-parser-sandbox` (+ shadow `uppsala =0.12.1`) внутри контейнера `КНД 1184076` (`<= 10 GiB`, файл `<= 8 GiB`); перед отправкой `submit_signed_container(&HumanActorProof)` проверяется МЧД `003` с кодами ЕСНСИ **`03, 21, 22`**.

---

## 4. Матрица верификации и тестов

| Тест-функция | Крейт | Проверяемый инвариант |
|---|---|---|
| `test_worm_423_locked_and_152fz_legal_hold_lifecycle` | `aifina-docs` | `delete_blob`/`commit_new_version`/`restore_revision` -> `HTTP 423`; отзыв 152-ФЗ -> `RESTRICTED_LEGAL_HOLD`; шреддинг после срока не меняет `fin_journal_entry`/`.sig` |
| `test_cades_a_recursive_scanner_and_90d_trigger` | `aifina-crypto-gost` | Сканер находит TSA-сертификаты во вложенных `.14`/`.25`/`archive-time-stamp-v3`/`.23`; при `89` сутках до `NotAfter` TSA последнего штампа -> `needs_restamp_now == true`; после `v2` истёкший TSA `v1` и сертификат подписанта -> `false` (нет вечного цикла); `genTime` с `.fffZ` сохраняет мс; битый вложенный токен, ATSv3 без `ATSHashIndexV3` или attached CMS -> отказ |
| `test_cryptcp_50_double_restamp_cades_a_v1_to_v2` | `aifina-crypto-gost` | Цикл `XLT1 -> CAdES-A v1 -> CAdES-A v2` подтверждён живым `CryptCP 5.0`, SVS и `scan_detached_cades_for_restamp`; `new_gen <= prev_gen` -> `cades_a_restamp_window_violation` |
| `test_art93_e2e16_95mib_split_dedup_and_on_docnpno_503_xsd` | `aifina-pack-ru-connector` | УПД `412` отсечён по п. 5 ст. 93 НК; скан `95 MiB` нарезан на `42 MiB + 31 MiB` (8-bit grayscale `<= 60 MiB`); `ON_DOCNPNO 5.03` проходит `libxml2` sandbox + shadow `uppsala =0.12.1` |
| `test_aifina_backup_cas_manifest_verifies_402fz_blobs` | `aifina-store-sqlite` | Все 402-ФЗ артефакты входят в `cas-manifest.jcs.json`; порча 1 байта -> fail-closed `BACKUP_CAS_BLOB_MISSING_OR_CORRUPT` |

```bash
# Команды верификации P6.5
MANIFEST="crates/aifina-rs/Cargo.toml"
if rg -n 'ММВ-7-6/16@|ЕД-7-26/263@' crates/aifina-rs packs/ru; then exit 1; fi  # `! cmd` не роняет `set -e`
cargo test --manifest-path "$MANIFEST" -p aifina-crypto-gost cryptcp_cades_crosstest
cargo test --manifest-path "$MANIFEST" -p aifina-render art93_scan_normalizer
cargo test --manifest-path "$MANIFEST" -p aifina-pack-ru-connector on_docnpno_503
cargo test --manifest-path "$MANIFEST" -p aifina-xml-xsd xsd_shadow_uppsala
```
