# P6.2 · Материал #25 — Валидация XML ЮЗЭДО в песочнице, Route-Scoped CSP для `/edo/sign/*` (без `COEP: require-corp`) и цикл откреплённой `CAdES-BES -> CAdES-XLT1`

> **Карточка задачи:** [`P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md`](../../P6.2-edo-provider-port-diadoc-sbis-roaming-and-us-cutoff.md)  
> **Нормативные спеки:** [`specs/v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/06`](../../../../specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) (§1.2–§1.3, §2, §3) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Архитектурный закон:** `0` HTTP внутри транзакций БД (`INV-NO-IO-IN-TX`), `0` `is_cloud` в доменном коде, строго `Detached ONLY` подписи, `0` обращений к токену УКЭП при отправке безподписных Универсальных сообщений (`1999..4003`, `BLRAPN`) после `2027-01-11`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Соответствие `§2 Locked Write Set` карточки `P6.2`
| Файл | Назначение | Инвариант |
|---|---|---|
| `crates/aifina-rs/crates/aifina-ports/src/edo.rs` | Чистый Rust-трейт `EdoProviderPort`, `UniversalMessageCode`, требование `&HumanActorProof` на `send_signed_upd` | `#![forbid(unsafe_code)]`; `0` `axum`/`sqlx`/`rusqlite`/`tokio` |
| `packs/ru/connector/src/universal_messages_us.rs` | Сериализатор и парсер безподписных XML УС (`1999`, `2007`, `2999`, `3999`, `4002`, `4003`, `BLRAPN`) по Приказу ФНС № ЕД-7-26/546@ | `quick-xml = "0.41.0"` + `encoding_rs = "0.8"` + `transcode_cp1251_xml` + `XsdValidator` (`libxml2 2.15.4` sandbox) |
| `packs/ru/connector/src/diadoc_v8_adapter.rs` | `GetNewEvents V8`, `PostMessage V3` / `Patch V4`, `Shelf > 512_000 B`, карантин `HTTP 410 Gone` (`QUARANTINED_BY_OPERATOR`) | Входящие XML валидируются в `aifina-parser-sandbox` до записи конверта |
| `packs/ru/connector/src/saby_4tuple_adapter.rs` | `СБИС.СписокИзменений` с 4-компонентным курсором JCS + `60 s` overlap + `FileCustodyPort::put_immutable_blob` ДО сдвига курсора (`INV-EDO-02`) | `0` временных URL `online.sbis.ru` в БД |
| `packs/ru/connector/src/gis_epd_adapter.rs` & `offline_zip_edo_adapter.rs` | ЭТрН `Т1–Т6` и Air-Gap `.zip` криптопакеты | Все XML проверяются через `aifina-parser-sandbox` |
| `packs/ru/connector/src/universal_message_cutoff_policy.rs` | `DualReceiptUntilCutoff = '2027-01-11'`, роуминг `1 УПД = 1 конверт`, карантин входящих `551@`/`552@` | Детерминированный переход `DualReceipt -> UsOnly` |
| `crates/aifina-rs/crates/aifina-api/src/routes/edo.rs` | Маршруты `/api/v1/edo/*` + middleware **Route-Scoped CSP** для `/edo/sign/*` (без `COEP: require-corp`!) | Строгие заголовки + `cadesplugin_api.js >= 2.4.2` локально с SRI |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Валидация входящих/исходящих XML ЮЗЭДО через `transcode_cp1251_xml` + `aifina-parser-sandbox`
Каждый входящий (Диадок `GetEntityContent V4`, СБИС `Вложение.Файл.Ссылка`, ГИС ЭПД, Offline ZIP) и исходящий XML (УПД `5.03`, УКД `5.02`, Титул 2 `ON_NSCHFDOPPOK`, безподписные УС `1999..4003` и `BLRAPN`) проходит единый конвейер без перекодирования оригинала под подпись:

```rust
// packs/ru/connector/src/universal_messages_us.rs (фрагмент валидации и маршрутизации)
use aifina_core::{Failure, PrefixedUlid};
use aifina_ports::custody::FileCustodyPort;
use aifina_ports::xsd::XsdValidator;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdoXmlKind {
    Upd503Seller,        // ON_NSCHFDOPPR_1_997_01_05_03_02.xsd
    Upd503Buyer,         // ON_NSCHFDOPPOK_1_997_02_05_03_02.xsd
    Ukd502Seller,        // ON_NKORSCHFDOPPR_..._05_02
    Ukd501LegacyBuyer,   // переходное окно до 2027-03-31
    UniversalMessageUs,  // Приказ ФНС № ЕД-7-26/546@ (1999, 2007, 2999, 3999, 4002, 4003)
    BlrapnBelarus,       // трансграничный ЭДО РБ
    EtrnTitle,           // ГИС ЭПД Т1..Т6
    Legacy551Or552,      // ТОРГ-12 / Акт -> карантин DEPRECATED_FNS_FORMAT
}

pub struct ValidatedEdoXml {
    pub kind: EdoXmlKind,
    pub original_win1251_sha256: [u8; 32],
    pub vaulter_node_ref: PrefixedUlid, // Неизменяемая ссылка в FileCustodyPort (INV-EDO-02)
}

/// 1) Сырые байты windows-1251 сохраняются в FileCustodyPort БЕЗ перекодирования
///    (ГОСТ-дайджест Стрибог-256 и откреплённая CAdES-подпись привязаны именно к ним!).
/// 2) Внутри aifina-parser-sandbox (1 doc = 1 worker) XsdValidator запускает
///    transcode_cp1251_xml -> libxml2 2.15.4 (+5 CVE-патчей, NONET, 0 NOENT/DTD).
pub fn ingest_and_validate_edo_xml(
    custody: &dyn FileCustodyPort,
    xsd: &dyn XsdValidator,
    org_id: PrefixedUlid,
    kind: EdoXmlKind,
    raw_win1251_bytes: &[u8],
) -> Result<ValidatedEdoXml, Failure> {
    let schema_id = match kind {
        EdoXmlKind::Upd503Seller => "ON_NSCHFDOPPR_1_997_01_05_03_02",
        EdoXmlKind::Upd503Buyer => "ON_NSCHFDOPPOK_1_997_02_05_03_02",
        EdoXmlKind::Ukd502Seller => "ON_NKORSCHFDOPPR_1_996_01_05_02_01",
        EdoXmlKind::Ukd501LegacyBuyer => "ON_NKORSCHFDOPPOK_1_996_02_05_01_03",
        EdoXmlKind::UniversalMessageUs => "ON_UNIVSOOB_1_997_00_05_01_01",
        EdoXmlKind::BlrapnBelarus => "BLRAPN_BY_1_0",
        EdoXmlKind::EtrnTitle => "ON_TRNACL_1_999_00_05_01_01",
        EdoXmlKind::Legacy551Or552 => {
            return Err(Failure::unprocessable(
                "aifina.edo.deprecated_fns_format_551_552",
                "Входящий формат 551@/552@ выведен из оборота: требуется перевыставление в УПД 5.03 (УС 2999).",
                Some("Переведите конверт в DEPRECATED_FNS_FORMAT и отправьте безподписное УС 2999."),
            ));
        }
    };

    let report = xsd.validate(raw_win1251_bytes, schema_id)?;
    if !report.valid {
        return Err(Failure::unprocessable(
            "aifina.edo.xml_xsd_validation_failed",
            &format!("XSD {schema_id} отклонил документ ({} нарушений)", report.violations.len()),
            Some("Сверьте строки и атрибуты по списку violations и направьте УС 2999 (уточнение)."),
        ));
    }

    // Сохраняем точные байты оригинала в Vaulter CAS строго ДО сдвига курсора ОЭД (INV-EDO-02)
    let stored = custody.put_immutable_blob(org_id, "application/xml; charset=windows-1251", raw_win1251_bytes)?;
    Ok(ValidatedEdoXml {
        kind,
        original_win1251_sha256: stored.sha256,
        vaulter_node_ref: stored.node_ref,
    })
}
```

### 2.2. Route-Scoped CSP на `/edo/sign/*` БЕЗ `COEP: require-corp` (`aifina-api` + `apps/aifina-web`)
Разрешения для расширений КриптоПро Browser Plug-in (`nmcades`) выставляются **ТОЛЬКО** на маршруте подписания `/edo/sign/*` (на остальных маршрутах SPA действует глобальный строгий CSP без `chrome-extension:`):

```rust
// crates/aifina-rs/crates/aifina-api/src/routes/edo.rs (Axum middleware для /edo/sign/*)
use axum::http::{HeaderName, HeaderValue};

/// Нормативные заголовки безопасности для маршрута подписания `/edo/sign/*` (specs/v2/06 §1.3).
/// КРИТИЧНО: `Cross-Origin-Embedder-Policy: require-corp` ЗАПРЕЩЁН на этом маршруте,
/// т.к. блокирует динамическую загрузку `nmcades_plugin_api.js` из origin расширения!
pub fn edo_sign_route_headers(script_nonce: &str) -> Vec<(HeaderName, HeaderValue)> {
    let csp = format!(
        "default-src 'self'; \
         script-src 'self' 'nonce-{nonce}' \
           chrome-extension://pfhgbfnnjiafkhfdkmpiflachepdcjod \
           chrome-extension://iifchhfnnmpdbibifmljnfjhpififfog \
           chrome-extension://epebfcehmdedogndhlcacafjaacknbcm \
           moz-extension:; \
         script-src-elem 'self' 'nonce-{nonce}' \
           chrome-extension://pfhgbfnnjiafkhfdkmpiflachepdcjod \
           chrome-extension://iifchhfnnmpdbibifmljnfjhpififfog \
           chrome-extension://epebfcehmdedogndhlcacafjaacknbcm \
           moz-extension:; \
         connect-src 'self'; \
         object-src 'none'; \
         frame-ancestors 'none'; \
         base-uri 'self'; \
         require-trusted-types-for 'script'; \
         trusted-types aifina-react default;",
        nonce = script_nonce
    );
    vec![
        (HeaderName::from_static("content-security-policy"), HeaderValue::from_str(&csp).unwrap_or_else(|_| HeaderValue::from_static("default-src 'none'"))),
        (HeaderName::from_static("cross-origin-opener-policy"), HeaderValue::from_static("same-origin")),
        // НЕ require-corp! Ослабляем до credentialless для работы nmcades_plugin_api.js
        (HeaderName::from_static("cross-origin-embedder-policy"), HeaderValue::from_static("credentialless")),
    ]
}
```

### 2.3. Строгий цикл `Detached CAdES-BES (клиент) -> CAdES-XLT1 (сервер)` для ЮЗЭДО
```mermaid
sequenceDiagram
    participant W as apps/aifina-web (/edo/sign/*)
    participant API as aifina-api + packs/ru/connector
    participant CP as CryptoProvider (libcades / CSP 5.0 R3)
    participant OED as Диадок V8 / СБИС / ГИС ЭПД

    W->>API: POST /api/v1/edo/envelopes/{envId}/prepare-sign (HumanActorProof)
    API->>API: Проверка ФСБ-гейта СКЗИ + расчёт Streebog-256(exact win1251 XML) + 60s JWS challenge
    API-->>W: { digestHex, oneTimeChallengeJws, summaryForHuman }
    W->>W: nmcades SignHash(..., CADESCOM_CADES_BES = 1) -> Detached CAdES-BES (0 клиентских TSP/OCSP лицензий!)
    W->>API: POST /api/v1/edo/envelopes/{envId}/submit-signature { cadesBesBase64, oneTimeChallengeJws }
    API->>CP: verify_detached(exact_win1251_xml, bes) + enhance_cades(..., CadesXLongType1 = 0x5d)
    CP-->>API: Detached CAdES-XLT1 (атрибуты .21..25 + TSP + OCSP/CRL; 0 тихой деградации до CAdES-T!)
    API->>API: FileCustodyPort::put_immutable_blob(.sig.v1) + Outbox enqueue (0 HTTP в TX БД!)
    API->>OED: Async EdoSyncWorker: PostMessage V3 / Patch V4 (operationId = cmd_ulid, Shelf > 512 KiB)
```

### 2.4. Политика отсечки Универсальных сообщений (`2027-01-11`) и роуминг `1 УПД = 1 конверт`
```rust
// packs/ru/connector/src/universal_message_cutoff_policy.rs
use aifina_core::BusinessDate;
use aifina_ports::edo::UniversalMessageCode;

pub const STATUTORY_US_CUTOFF_DATE: &str = "2027-01-11";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptMode {
    DualReceipt, // business_date < effective_cutoff: классическое ИоП/УоУ + безподписное УС
    UsOnly,      // business_date >= effective_cutoff: ТОЛЬКО безподписное XML УС (0 вызовов УКЭП!)
}

pub fn resolve_receipt_mode(
    business_date: BusinessDate,
    cursor_cutoff: BusinessDate,
    operator_dynamic_start: Option<BusinessDate>,
) -> ReceiptMode {
    let effective = match operator_dynamic_start {
        Some(op_dt) if op_dt < cursor_cutoff => op_dt,
        _ => cursor_cutoff,
    };
    if business_date >= effective {
        ReceiptMode::UsOnly
    } else {
        ReceiptMode::DualReceipt
    }
}

/// Выбор кода отказа: внутри РФ — УС 3999; трансграничный ЭДО с РБ — BLRAPN.
pub fn resolve_rejection_code(counterparty_country_iso2: &str) -> UniversalMessageCode {
    if counterparty_country_iso2.eq_ignore_ascii_case("BY") {
        UniversalMessageCode::BlrapnBelarus
    } else {
        UniversalMessageCode::Us3999Reject
    }
}

/// Закон роуминга: если префикс оператора отправителя != получателя (например 2BM vs 2BE),
/// любой пакет из M > 1 документов принудительно разбивается на M одиночных конвертов (1 УПД = 1 конверт).
pub fn must_split_single_envelopes(sender_edo_id: &str, recipient_edo_id: &str) -> bool {
    let s_prefix = sender_edo_id.get(0..3).unwrap_or("");
    let r_prefix = recipient_edo_id.get(0..3).unwrap_or("");
    s_prefix != r_prefix
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Машина состояний `doc_edo_envelope.edo_state`
| Состояние | Входной триггер | Исходящее действие / инвариант |
|---|---|---|
| `IN_RECEIVED_RAW` | Событие Диадок `V8` / СБИС `4-tuple` после `put_immutable_blob` в `FileCustodyPort` | Валидация XML в `aifina-parser-sandbox` + проверка подписи и МЧД `003` |
| `IN_PENDING_CPRR_RETRY` | Узел ЦПРР ФНС вернул `503`/timeout при проверке МЧД `003` (`fail-closed`) | Экспоненциальный ретрай; **КАТЕГОРИЧЕСКИ запрещена** ложная отправка УС `2007` контрагенту! |
| `IN_HOLD_MCHD_2007` | ЦПРР подтвердил отзыв/прекращение МЧД (вкл. авто-отзыв ЕГРЮЛ 2026) | Автоотправка безподписного УС `2007`; **0** проводок в `fin_journal_entry` и Книге покупок |
| `IN_ACK_1999` | Успешная валидация XML + УКЭП + МЧД | Отправка `DualReceipt` (`< 2027-01-11`) или `UsOnly` УС `1999` (`>= 2027-01-11`, `0` вызовов УКЭП) |
| `IN_CLARIFY_2999` / `IN_REJECT_3999` | Ошибка реквизитов / отказ покупателя | Отправка УС `2999` / `3999` (или `BLRAPN` для РБ) |
| `QUARANTINED_BY_OPERATOR` | Диадок `GetEntityContent V4` вернул `HTTP 410 Gone` + `X-Diadoc-ErrorCode` | Запись стаба метаданных в `FileCustodyPort`, **штатный сдвиг `afterIndexKey`** (лента не зависает!) |
| `DEPRECATED_FNS_FORMAT` | Входящий `551@` / `552@` после отсечки ФНС | Подготовка УС `2999` с требованием перевыставления в УПД `5.03` |
| `OUT_SENT_WAITING` -> `COMPLETED_SIGNED_BOTH` | `send_signed_upd(&HumanActorProof)` с `CAdES-XLT1` -> получение Титула 2 | Передача комплекта в `WormCustodyService` (`P6.5`) |

### 3.2. Критические платформенные и транспортные лимиты
- **Диадок `Shelf`:** любые вложения `> 512_000` байт (`500 KiB`) загружаются чанками в `Shelf`, идемпотентность через `operationId = cmd_ulid`.
- **СБИС 4-tuple (`INV-EDO-02`):** курсор `cursor_state_jcs` обязан содержать `{ dateTimeFromUtc, lastDocumentId, lastEventId, ourOrg: { branchCode, inn, kpp } }`; перекрытие `60 s` при `ЕстьЕще == "Нет"`; все файлы `Вложение.Файл.Ссылка` записываются в `FileCustodyPort` **ДО** транзакции `COMMIT` сдвига курсора (защита от 30-дневного протухания ссылок СБИС).
- **ФСБ-гейт СКЗИ перед подписанием:** блокировка CSP 4.0 и ViPNet 4.4.8 (с `2026-12-28`) кодом **`422 urn:aifina:problem:crypto:expired-skzi`**.
- **Коды RFC 9457:** `urn:aifina:problem:edo:xml-xsd-validation-failed` (`422`), `urn:aifina:problem:edo:cprr-unavailable` (`503`), `urn:aifina:problem:crypto:cades-enhancement-incomplete` (`502/422`), `urn:aifina:problem:crypto:expired-skzi` (`422`).

---

## 4. Матрица верификации и тестов

| Тест-функция | Крейт | Проверяемый инвариант |
|---|---|---|
| `test_us_xml_1999_to_4003_and_blrapn_libxml2_sandbox` | `aifina-pack-ru-connector` | Все 7 кодов УС валидируются `libxml2 2.15.4` в `aifina-parser-sandbox` с `transcode_cp1251_xml`; `0` обращений к `GostSignerPort` |
| `test_cutoff_2027_01_11_dual_receipt_to_us_only` | `aifina-pack-ru-connector` | `2027-01-10` -> `DualReceipt`; `2027-01-11` (и динамическая дата оператора `2026-10-01`) -> `UsOnly` (`0` вызовов УКЭП); контрагент `BY` -> `BLRAPN` |
| `test_roaming_2bm_to_2be_splits_batch_1_to_1` | `aifina-pack-ru-connector` | Пачка из 3 УПД в роуминге (`2BM` -> `2BE`) разбивается ровно на 3 конверта с разными `idempotency_ulid` |
| `test_diadoc_http_410_quarantines_without_stalling_cursor` | `aifina-pack-ru-connector` | `HTTP 410 Gone` переводит конверт в `QUARANTINED_BY_OPERATOR`, следующие 10 УПД доставляются штатно |
| `test_saby_4tuple_proptest_inv_edo_02_500_traces` | `aifina-pack-ru-connector` | Инжекция сбоев `FileCustodyPort` `503` + `60 s` overlap + 2 ИНН: `0` потерь, `0` дублей, `0` сырых URL СБИС в БД |
| `test_edo_sign_route_csp_no_coep_require_corp` | `aifina-api` | На `/edo/sign/*` присутствуют MV3/MV2 extension IDs и `Trusted Types`, а `COEP` != `require-corp`; на `/api/v1/*` `chrome-extension:` отсутствует |
| `test_detached_cades_bes_to_xlt1_no_silent_downgrade` | `aifina-pack-ru-connector` | При обрыве OCSP/TSP возвращается `aifina.crypto.cades_enhancement_incomplete`, `CAdES-BES`/`CAdES-T` не коммитится как завершённый |

```bash
# Команды верификации P6.2
MANIFEST="crates/aifina-rs/Cargo.toml"
cargo clippy --manifest-path "$MANIFEST" -p aifina-ports -p aifina-pack-ru-connector -p aifina-api --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p aifina-pack-ru-connector universal_messages
cargo run --manifest-path "$MANIFEST" -p aifina-ci -- zero-skip --packages aifina-ports,aifina-pack-ru-connector,aifina-api
```
