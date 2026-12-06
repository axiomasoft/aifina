# Домен 04: Первичные документы РФ 2026+, ЮЗЭДО, ГОСТ УКЭП, МЧД 003, OCR/Анти-BEC и архив 402-ФЗ

> **Архитектурный фундамент 2.0:** [00-ARCHITECTURE-OVERRIDE.md](../00-ARCHITECTURE-OVERRIDE.md), [01-rust-erp-sdk-structure-naming-and-pins.md](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md).
> **Кластер решений:** `ADR-033 .. ADR-037` (см. [05-edo-ukep-archive-and-bank-treasury.md](../decisions/05-edo-ukep-archive-and-bank-treasury.md), [01-platform-stack-rust-and-3-contours.md](../decisions/01-platform-stack-rust-and-3-contours.md), [DECISIONS.md](../DECISIONS.md))
> **Связанные спецификации:** [S01-database-schema-parity-and-rls-matrix.md](../specs/S01-database-schema-parity-and-rls-matrix.md), [03-tax-fsbu-ens-bank-and-edo-tables.md](../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md), [03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md](../specs/flows/03-bank-sbp-acquiring-edo-upd503-and-1c-migration.md), [03-atcp-v2-axioma-ir-and-tks-edo-ports.md](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md), [01-abilities-roles-and-active-persona-matrix.md](../specs/access/01-abilities-roles-and-active-persona-matrix.md), [01-formal-accounting-and-tax-invariants.md](../specs/safety/01-formal-accounting-and-tax-invariants.md), [02-statutory-golden-vectors-and-xsd-ks-harness.md](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md)
> **Закрываемые развилки и коллизии:** `DF-02`, `DF-10`, `DF-11`, `DF-14`, `C-01`, `C-14`, `C-16`, `C-18`.

---

## 1. Владение крейтов, архитектура 3 контуров и модель данных домена

### 1.1. Границы ответственности (`aifina-docs`, `aifina-assets`, `packs/ru`, `CryptoProvider`, `aifina-parser-sandbox`, `Vaulter`)

Подсистема первичных учётных документов РФ 2026+, мультиоператорного юридически значимого электронного документооборота (ЮЗЭДО), квалифицированной электронной подписи ГОСТ, машиночитаемых доверенностей МЧД `003`, потокового распознавания сканов и архива 402-ФЗ построена в **Unified Rust Core** (`Edition 2024`, `rustc >= 1.99.1`, `#![forbid(unsafe_code)]` в доменных крейтах, принцип **Reuse First**: `0` самописных крипто-велосипедов, `0` самописных XSD/ZIP64-движков, `0%` серверного Dart):

| Контур / Крейт / Пакет | Слой DAG AiFina 2.0 | Зона владения и живые точки интеграции |
|---|---|---|
| `crates/aifina-docs` (`#![forbid(unsafe_code)]`) | Уровень 5 Core SDK | Каноническая модель 17 видов первичных документов, паттерн `Recorder` с тремя датами ФСБУ 27/2021 (`document_date`, `economic_date`, `posted_at`), правило стыка кварталов НДС, контроль прослеживаемости РНПТ и маркировки Честный ЗНАК, детерминированные пост-фильтры OCR (`ArithmeticIntegrityChecker` на `i128` `10^11`, `AntiFraudEngine`, `SupplierItemMatcher`, `DedupEngine`), `RetentionPolicyCalculator` и автоответчик по ст. 93 НК РФ `TaxDemandResponder`. |
| `crates/aifina-assets` + `crates/aifina-org` | Уровни 4 и 2 Core SDK | В `aifina-assets`: событийные триггеры удержания ОС/НМА (`FIXED_ASSET_5Y_POST_EXIT`, `open_ended_until_event` для архива 402-ФЗ). В `aifina-org`: 6-табличный суррогатный `PII Vault` (152-ФЗ Crypto-Shredding). |
| `packs/ru/connector/edo/` | Уровень 8 Country Pack (`packs/ru`) | Адаптеры мультиоператорного шлюза `DiadocAdapter` (v3/v4/v8), `SabyAdapter` (JSON-RPC 2.0 с 4-компонентным курсором), `EpdAdapter` (ГИС ЭПД ЭТрН `Т1–Т6`) и `OfflinePackageEdoAdapter` (Air-Gap ZIP); политика переходных окон ФНС (`2026-01-01` и `2027-01-11`), компактный парсер **`mchd_003` (`<= 250 LOC` поверх `quick-xml >= 0.41` + `libxml2`)** и 7-шаговый `MchdValidatorService`. |
| `crates/aifina-ports` (`DocumentRenderPort`, `EdoProviderPort`, `GostSignerPort`, `CryptoProvider`, `XsdValidator`, `FileCustodyPort`, `OcrPort`, `TabularParserPort`, `EgressPort`) | Уровень 1 (`0` `axum`/`sqlx`/`rusqlite`/`tokio`) | Чистые Rust-трейты, обеспечивающие 100% паритет между `Cloud SaaS`, `On-Prem Server` и `Standalone Desktop / Mobile` (`sqlite3mc 2.7.1`, SQLite `>= 3.54`). Все внешние юридические отправки и подписание УКЭП требуют **`&HumanActorProof`**. |
| `crates/aifina-render` (Reuse First) | Слой 1 Инфраструктура | Библиотечный компилятор **`Typst 0.15.1`** (`AifinaTypstWorld` в RAM со шрифтами и шаблонами `.typ` из `.atcp`, профили `PDF/A-2u` и гибридный `PDF/A-3u` + `~100 LOC` XMP-патчер через **`lopdf >= 0.35`** + гейт **`veraPDF`**, `RenderSignaturePolicyGuard`, QR ГОСТ `ST00012` / СБП / `PDF417`, нормализатор 8-bit grayscale сканов `<= 60 МБ`) + **`rust_xlsxwriter >= 0.105.0`** (`~100 LOC`, `constant_memory`, `TMPDIR` на диск, барьер `10^15-1` + экранирование формул `=+-@`; **0 самописного `xlsx_zip64_stream.rs`**). |
| `crates/aifina-xml-xsd` + `crates/aifina-parser-sandbox` (Reuse First) | Слой 1 Инфраструктура | Тонкая обёртка **`<= 200 LOC` над `libxml2`** (`XML_PARSE_NONET`, **запрет `NOENT`/`DTDLOAD`/`<!DOCTYPE>`**, `encoding_rs 0.8` `windows-1251 <-> UTF-8`) + **`quick-xml >= 0.41.0`** + shadow CI дифф-тест на **`uppsala >= 0.12.1`** + **`calamine >= 0.39.0`** (`128 MiB` / `500k` ячеек), строго изолированные в **`aifina-parser-sandbox`** (`bwrap` / `sandbox-exec` / Win `JobObject`). Валидирует УПД `5.03` со строкой `5б`, УКД `5.02`/`5.01`, Счёт `5.01`, ЭТрН `Т1–Т6`, УС `1999..4003`, МЧД `003`, опись `ON_DOCNPNO 5.03` и КНД `1184076`. |
| `crates/aifina-crypto-gost` (Reuse First — `0` `gost_verify.rs`/`cades_enhancer.rs`/`gost3410`) | Слой 1 Инфраструктура | Унифицированный **`CryptoProvider`**: сертифицированные СКЗИ в 63-ФЗ проде (**КриптоПро `libcades`/DSS** + **`cryptoki >= 0.12.1`** в сохранённом `pkcs11_bridge.rs`), **RustCrypto** (`cms >= 0.2.3`, `x509-cert >= 0.3.1`, `der >= 0.8.3`, `streebog >= 0.11`) для инспекции CMS/X.509, **OpenSSL 3.5 LTS + `gost-provider v3.0.5`** в CI превью, живой **cross-test `CAdES-A` с `CryptCP 5.0`**, плановая перештамповка `ArchivalRestamperJob` (`CAdES-X Long Type 1 -> CAdES-A`) и локальный мост `aifina-crypto-bridge`. |
| `Vaulter` CAS (`FileCustodyPort`) | Слой хранения CAS | Контентно-адресуемое хранилище CAS с шифрованием чанков `XChaCha20-Poly1305`, потоковым антивирусом ClamAV `>= 1.5.5`, неизменяемой записью S3 `If-None-Match: "*"` и сервисом **WORM Legal Hold `NodeDeletionGuard`**, возвращающим `HTTP 423 Locked` на любую попытку удаления до истечения `retention_until` (в On-Prem и Standalone — `LocalVaultCasAdapter` в `aifina-store-sqlite` с триггером `BEFORE DELETE`). |
| `KnowKit` + `AgentHub` + `Proxyma` | Инфра OCR / Egress | В `KnowKit`: конвейер `Docling` (`docling-layout-heron` + `TableFormer ACCURATE`) + `Tesseract 5 RU/EN` + векторный индекс `pgvector` + фильтр скрытых PDF-спанов + HSV-фильтр синих печатей. В `AgentHub`: маршрутизация VLM (`tools = []`). В `Proxyma`: ГОСТ TLS/mTLS, GCRA и SSRF IP-pinning к шлюзам Диадока, СБИС, ГИС ЭПД, ГИС МТ и ЦПРР ФНС. |
| `crates/aifina-ledger`, `aifina-tax`, `aifina-authz`, `aifina-api`, `aifina-store-pg/sqlite` | Слои 0–3 Core SDK | Таблицы `doc_document`, `doc_line`, `doc_draft_entry`, `doc_attachment`, `party_party`, `party_identifier` (`edo.participant_id`), `fin_journal_entry` / `fin_journal_line`, `aifina-tax` + `ru.atcp`, `authz_read_audit`, `SpotlightingEncoder`, `FrozenPlanBounds`, `Outbox` и двухшаговое утверждение `ConfirmationPackage`. |

```mermaid
flowchart TB
    subgraph Inputs["Входящие и исходящие каналы первички"]
        Edo["Операторы ЮЗЭДО (Диадок v8, СБИС 4-tuple, ГИС ЭПД, Роуминг)"]
        Ocr["Сканы PDF / Фото / XLSX (Почта, Мессенджеры, Мобильное приложение)"]
        Eco["Швы экосистемы: aifina-bridges (FlexCRM aifina.deal.invoices, Billium)"]
    end

    subgraph DomainRust["crates/aifina-docs + aifina-assets + packs/ru/connector/edo/ (Rust Edition 2024)"]
        Hdr["Каноническое ядро doc_primary_* (3 даты ФСБУ 27/2021, QtyScaled11 i128, i64 minor)"]
        Guard["Post-OCR Verifiers: i128 10^11 + AntiFraud BEC + DedupEngine"]
        Mchd["mchd_003 (<=250 LOC) + 7-шаговый MchdValidatorService (ЦПРР 3-tuple, TTL=0 ACTIVE)"]
        Arc["RetentionPolicyCalculator (5-75 лет, aifina-assets) + PII Vault (aifina-org) + TaxDemandResponder"]
    end

    subgraph InfraRust["Reuse First Rust Infrastructure + aifina-parser-sandbox"]
        RXml["aifina-xml-xsd: libxml2 <=200 LOC + quick-xml >=0.41 + calamine >=0.39 (shadow uppsala)"]
        RRnd["aifina-render: Typst 0.15.1 PDF/A-2u/3u (+ lopdf XMP + veraPDF) + rust_xlsxwriter >=0.105"]
        RGost["aifina-crypto-gost: CryptoProvider (libcades/DSS + cryptoki >=0.12.1 + CryptCP 5.0 CAdES-A)"]
    end

    subgraph Storage["Хранение и Учётные книги"]
        Vault["Vaulter CAS / LocalVaultCasAdapter (XChaCha20-Poly1305 + WORM HTTP 423 Legal Hold)"]
        Ledger["aifina-ledger (fin_journal_entry) + aifina-tax / packs/ru (Книги НДС гр. 11а / КУДиР)"]
    end

    Edo --> Mchd & RXml
    Ocr --> Guard --> Hdr
    Eco --> Hdr
    Hdr --> RXml & RRnd & RGost
    RXml --> Hdr
    Hdr --> Ledger
    Hdr --> Arc --> Vault
    RGost --> Vault
```

### 1.2. Контракты доменных портов (`crates/aifina-ports`)

```rust
// crates/aifina-ports/src/{crypto,edo,render}.rs  (#![forbid(unsafe_code)])
pub enum GostKeySource {
    WebCadesPlugin, WebLocalBridge, DesktopPkcs11, DesktopCsp,
    MobileRutokenNfc, MobileGoskey, CloudDss,
}
pub enum UniversalMsgCode {
    Receipt1999, PoaQuery2007, Clarification2999, Rejection3999, Info4002, Structured4003,
}
pub enum SignatureStampMode { None, FacsimileAllowedOnlyNonTax, BlueEsigStamp }

pub trait CryptoProvider: Send + Sync {
    fn list_qualified_certificates(&self) -> Result<Vec<SignerCertificateInfo>, ProblemDetails>;
    fn sign_detached(&self, req: SignRequest, proof: &HumanActorProof) -> Result<CmsSignature, ProblemDetails>;
    fn verify_detached(&self, payload: &[u8], sig: &CmsSignature) -> Result<VerificationReport, ProblemDetails>;
    fn enhance_cades(&self, sig: &CmsSignature, target: CadesLevel) -> Result<CmsSignature, ProblemDetails>;
    fn inspect_cms_metadata(&self, sig: &CmsSignature) -> Result<CmsMetadata, ProblemDetails>; // RustCrypto cms + x509-cert
}

pub trait EdoProviderPort: Send + Sync {
    fn check_counterparty_routing(
        &self, box_id: &str, counterparty_inn: &str, counterparty_kpp: Option<&str>,
    ) -> BoxFuture<'_, Result<PreflightRoutingStatus, ProblemDetails>>;
    fn send_signed_upd(
        &self, req: SendSignedUpdRequest, proof: &HumanActorProof,
    ) -> BoxFuture<'_, Result<EdoEnvelopeReceipt, ProblemDetails>>;
    fn send_buyer_title(
        &self, req: SendBuyerTitleRequest, proof: &HumanActorProof,
    ) -> BoxFuture<'_, Result<EdoPatchReceipt, ProblemDetails>>;
    fn send_universal_message(
        &self, req: SendUniversalMsgRequest,
    ) -> BoxFuture<'_, Result<EdoPatchReceipt, ProblemDetails>>;
    fn poll_events(
        &self, box_id: &str, cursor_jcs: &str, page_size: u16,
    ) -> BoxFuture<'_, Result<EdoEventBatch, ProblemDetails>>;
}

pub trait DocumentRenderPort: Send + Sync {
    fn render_pdf(
        &self, atcp_template_id: &str, canonical_inputs_jcs: &str, stamp_mode: SignatureStampMode,
    ) -> Result<RenderedPdfArtifact, ProblemDetails>; // Typst 0.15.1 + lopdf XMP + veraPDF
    fn write_xlsx_stream(
        &self, spec: &XlsxWorkbookSpec, rows: &mut dyn Iterator<Item = Vec<XlsxCellValue>>,
    ) -> Result<Vec<u8>, ProblemDetails>; // rust_xlsxwriter >= 0.105 constant_memory
}
```

### 1.3. Каталог таблиц домена (`aifina-docs`, `packs/ru`, `aifina-org` PII Vault)

Все таблицы следуют стандарту `DDL 00` ([00-conventions-types-triggers-and-rls-templates.md](../specs/ddl/00-conventions-types-triggers-and-rls-templates.md)) и [v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md): первичные и внутренние внешние ключи — **Префиксные ULID** (`doc_01J...`, `org_01J...`, `pty_01J...`, `jrn_01J...`, `ast_01J...`, шаблон `^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$`, `TEXT COLLATE "C" NOT NULL` в PostgreSQL 19 / `TEXT NOT NULL` с `length(id) BETWEEN 30 AND 31` в SQLite `>= 3.54` `STRICT` + `WAL`), тенантный столбец `org_id TEXT COLLATE "C" NOT NULL REFERENCES core_organization(id)` защищён **Paired `FORCE ROW LEVEL SECURITY`** (`axioma_app` + `axioma_ledger_guard`, 8-GUC), денежные суммы — строго `i64` копеек (на проводе `{"currency":"RUB","minor":"..."}`), а количества и цены табличной части — `QtyScaled11` (`i128` масштаба **`10^11`**, `NUMERIC(28,0)` в PG 19 / десятичная строка в SQLite и на проводе, покрывающая формат ФНС `N(26.11)` без переполнения `i64` при промежуточном произведении `10^22`). Полный DDL приведён в [03-tax-fsbu-ens-bank-and-edo-tables.md](../specs/ddl/03-tax-fsbu-ens-bank-and-edo-tables.md).

| Таблица | Ключевые колонки и инварианты | Назначение и связь с Core SDK |
|---|---|---|
| `doc_primary_header` | `id`, `org_id`, `doc_document_id` (FK `doc_document`), `direction`, `doc_kind` (17 типов), `upd_status` (`1`, `2`), `fns_function`, `fns_format_version` (`5.03`, `5.02`, `5.01`), `document_date`, `title_transfer_date`, `physical_receipt_date`, `sf_received_at`, `buyer_consent_at`, `economic_date`, `posted_at`, `party_id` (FK `party_party`), `total_net_kopecks`, `total_vat_kopecks`, `total_gross_kopecks` (`CHECK net + vat = gross`), `buyer_accept_code` (`1..3`), `deal_fingerprint`, `journal_entry_id`, `retention_category`, `retention_until`, `litigation_hold` | Единый заголовок первичных документов с 4 датами стыка кварталов (ФСБУ 27/2021 + ст. 167/172 НК РФ) и горизонтом архивного удержания. |
| `doc_primary_line` | `id`, `org_id`, `doc_id`, `line_no`, `okei_code`, `qty_scaled_11`, `price_scaled_11`, `before_qty_scaled_11`, `before_price_scaled_11`, `net_kopecks`, `vat_rate_code` (`22%`, `20%`, `10%`, `7%`, `5%`, `0%`, `22/122`, `10/110`, `7/107`, `5/105`, `NONE`), `vat_kopecks`, `gross_kopecks`, `vat_treatment` (`DEDUCTIBLE`, `INCLUDED_IN_COST`, `PROPORTIONAL`, `NOT_APPLICABLE`), `gl_account_code`, `kkt_receipt_meta`, `ocr_bbox_json` | Строки ТМЦ/работ/услуг с точной целочисленной арифметикой `10^11`, авторежимом НДС для УСН 5%/7% и координатами подсветки на скане. |
| `doc_advance_invoice_link` | `id`, `org_id`, `shipment_doc_id`, `advance_sf_doc_id`, `payment_doc_number`, `payment_doc_date`, `adv_sf_number`, `adv_sf_date`, `adv_sf_rev_no`, `adv_sf_rev_date`, `offset_gross_kopecks`, `offset_vat_kopecks` | Связка `M:N` отгрузочного УПД `5.03` со статусом `1` и зачтённых авансовых счетов-фактур для заполнения обязательной **строки `5б`** и графы `11а` Книги продаж. |
| `doc_line_marking_trace` | `id`, `org_id`, `doc_line_id`, `rnpt_number` (гр. 11), `trace_okei_code` (гр. 12), `trace_qty_scaled_11` (гр. 13), `trace_net_kopecks` (гр. 14 в рублях и копейках!), `gtin`, `cis_kiz`, `transport_pack_sscc`, `osu_marked_qty`, `prod_batch_code` | Налоговая прослеживаемость импортных товаров (РНПТ) и коды маркировки ГИС МТ «Честный ЗНАК» (поэкземплярный и объёмно-сортовой режимы). |
| `doc_edo_sync_cursor` | `id`, `org_id`, `provider` (`DIADOC`, `SABY`, `GIS_EPD`), `box_id`, `cursor_state_json`, `universal_msg_cutoff` (`DEFAULT '2027-01-11'`), `UNIQUE(org_id, provider, box_id)` | Персистентное состояние безпотерьного чтения ленты событий оператора ЭДО и флаг отсечки перехода на УС. |
| `doc_edo_envelope` | `id`, `org_id`, `doc_id`, `provider`, `box_id`, `external_message_id`, `external_entity_id`, `is_roaming`, `roaming_operator_code`, `edo_workflow_state`, `seller_xml_vaulter_uuid`, `buyer_xml_vaulter_uuid`, `last_us_code` (`1999..4003`) | Иммутабельный транспортный конверт ЮЗЭДО / ГИС ЭПД с защитой от дублей `UNIQUE(org_id, provider, box_id, external_message_id, external_entity_id)`. |
| `doc_edo_signature` | `id`, `org_id`, `envelope_id`, `title_side` (`SELLER`, `BUYER`, `ANNULMENT`, `DEMAND_REPLY`), `cades_profile` (`CADES_BES_STAGED`, `CADES_X_LONG_1`, `CADES_A`), `cert_serial_hex`, `cert_thumbprint_sha1`, `signer_inn`, `signer_pii_id`, `mchd_guid`, `tsp_gen_time`, `tsp_cert_expires_at`, `cms_vaulter_uuid`, `verification_report_json` | Реестр криптографических контейнеров УКЭП с индексом по `tsp_cert_expires_at` для упреждающей перештамповки в `CAdES-A`. |
| `local_cades_enhance_queue` | `id`, `org_id`, `edo_signature_id`, `content_vaulter_uuid`, `cert_not_after`, `status` (`PENDING_NETWORK`, `ENHANCED`, `EXPIRED_ERROR`) | Офлайн-очередь Standalone/On-Prem для автоматического дообогащения `CAdES-BES` штампами TSP/OCSP при появлении сети без повторного ввода PIN. |
| `doc_mchd_registry` | `id` (ULID), `org_id`, `mchd_guid` (36-симв. UUID ЦПРР), `issuer_inn`, `issuer_kpp`, `representative_inn`, `representative_snils_hash`, `representative_pii_id`, `format_version` (`'003'`), `valid_from`, `valid_to`, `cprr_status` (`ACTIVE`, `REVOCATION_PENDING`, `REVOKED`, `EXPIRED`), `revoked_effective_at`, `esnsi_authority_codes_json`, `max_amount_kopecks`, `xml_vaulter_uuid`, `sig_vaulter_uuid` | Реестр машиночитаемых доверенностей формата `003` (`EMCHD_1`) с индексацией по 3-кортежу `(mchd_guid, issuer_inn, representative_inn)`. |
| `doc_archive_manifest` и `doc_archive_evidence` | `id`, `org_id`, `doc_id` (`UNIQUE`), `vaulter_root_node_uuid`, `manifest_blake3`, `retention_until`; в `doc_archive_evidence`: `evidence_seq`, `prev_evidence_id`, `cades_profile` (`CADES_X_LONG_1`, `CADES_A`), `sig_vaulter_uuid` (`.sig.vN`), `tsp_cert_expires_at`; в `doc_fns_submission_item`: `(org_id, artifact_sha256, demand_ref)` | Юридический манифест архивного пакета, append-only цепочка архивных перештамповок `.sig.vN` и пообъектный учёт ранее представленных в ИФНС файлов (п. 5 ст. 93 НК РФ). |
| `doc_supplier_item_map` | `id`, `org_id`, `supplier_party_id`, `supplier_sku_norm`, `raw_name_blake3`, `mapped_item_id`, `gl_account_code`, `vat_treatment`, `confirmations_count` | Самообучающийся словарь привязки номенклатуры поставщика к справочнику ТМЦ и счетам учёта РСБУ. |
| `pii_vault_*` (6 таблиц `ADR-013`) | `pii_vault_subject` (`ACTIVE`, `RESTRICTED_LEGAL_HOLD`, `CRYPTO_SHREDDED`), `pii_vault_retention_hold` (`open_ended_until_event`), `pii_vault_key` (`CORE_STATUTORY_DEK` / `OPT_OPERATIONAL_DEK`, `ACTIVE` / `DESTROYED`), `pii_vault_cipher`, `pii_vault_blind_index`, `pii_vault_destruction_act` | 6-табличный изолированный сейф ПДн ФЛ/ИП для разрешения коллизии ст. 21 152-ФЗ и ст. 29 402-ФЗ методом Crypto-Shredding. |

---

## 2. Первичные документы РФ 2026+, маркировка/прослеживаемость и рендеринг `Typst 0.15.1` + `O(1)` `.xlsx`

### 2.1. Спецификация документов 2026+ (Счёт, УПД 5.03 со строкой `5б`, УКД 5.02, ТОРГ-12/Акт, ЭТрН, РНПТ и Честный ЗНАК)

Каждое проведение первичного документа через `Recorder` строго разделяет три темпоральные координаты п. 8 ФСБУ 27/2021 ([03-metadata-ledger-and-zero-reposting.md](../decisions/03-metadata-ledger-and-zero-reposting.md)): `document_date` (дата составления), `economic_date` (реальная дата отгрузки у продавца либо фактического оприходования `ДатаПрин` у покупателя) и `posted_at` (системный штамп записи в `fin_journal_entry`), синхронно обновляя РСБУ, Управленческую книгу и налоговые регистры ([04-tax-fsbu-regcloud-and-ens.md](../decisions/04-tax-fsbu-regcloud-and-ens.md)).

1. **Счёт на оплату (`INVOICE` и XML `ON_CHETOP` 5.01, КНД `1110379`, Приказ ФНС № ЕД-7-26/29@):**
   - Синхронно экспонируется в карточку сделки `FlexCRM` (`aifina.deal.invoices`) через идемпотентный `CommandStore` (`cmd_receipt`).
   - На печатном бланке и в карточке клиента кодируются два векторных QR-кода: (а) межбанковский реквизитный код по п. 5.2 ГОСТ Р 56042-2014 `ST00012|Name=...|PersonalAcc=...|BankName=...|BIC=...|CorrespAcc=...|Sum={total_gross_kopecks}|PayeeINN=...|KPP=...|Purpose=...` (поле `Sum` передаётся строго целым числом копеек из `Money.amountMinor`); (б) динамическая ссылка НСПК СБП (`sbp_qrc_id`, освобождённая от НДС эквайринга по пп. 3 п. 3 ст. 149 НК РФ).

2. **УПД версии 5.03 (`ON_NSCHFDOPPR` + `ON_NSCHFDOPPOK`, КНД `1115132`, Приказ ФНС № ЕД-7-26/970@ в ред. № ЕД-7-26/1032@) и обязательная строка `5б`:**
   - Файл сериализуется крейтом `aifina-xml-xsd` строго в кодировке **`windows-1251`** с каноническим именем `ON_NSCHFDOPPR_A_O_GGGGMMDD_N1_N2_N3_N4_N5_N6_N7.xml`.
   - **Обязательные реквизиты авансового счёта-фактуры в строке `5б` (ПП РФ от 23.01.2026 № 26, 425-ФЗ и Письмо ФНС № ЕА-4-26/11336@, обязательно с `2026-04-01`):** при выставлении отгрузочного УПД со статусом `1` (`Функция="СЧФДОП"` или `"СЧФ"`), засчитывающего ранее полученную предоплату из `doc_advance_invoice_link`, в дополнение к строке `5` (`СвПРД`: номер и дата платёжного поручения) каждый зачтённый авансовый счёт-фактура выгружается в повторяющийся узел `СвСчФакт/ДопСвФХЖ1/СопрДокФХЖ/РеквДокТип` с константой **`РеквНаимДок="АСЧФ"`**, атрибутами `РеквНомерДок`, `РеквДатаДок` и (если к авансовому СФ выпускалось исправление) `РеквДопСведДок="ИспАСЧФ №{rev_no} от {DD.MM.YYYY}"`. Эти реквизиты автоматически переносятся в новую графу **`11а` Книги продаж** продавца. На УПД со статусом `2` (`ДОП`), авансовые и корректировочные СФ правило строки `5б` не распространяется; у покупателя отсутствие строки `5б` во входящем УПД поставщика вычет НДС не блокирует.
   - **Реквизиты ИП и ставки НДС 2026+:** устаревшие реквизиты свидетельства ИП заменены на `ОГРНИП` + `ДатаОГРНИП` (таблица 5.36 формата № 970). Поддерживается полная сетка ставок 425-ФЗ из пакета `.atcp`: базовая **`22%`** (расчётная `22/122` / `18,03%`), льготная `10%` (`10/110`), спецставки УСН **`7%`** (`7/107`) и **`5%`** (`5/105`), экспортная/льготная `0%` и `Без НДС` (`NONE`). Если покупатель применяет УСН со ставками `5%` / `7%` или освобождён от НДС по ст. 145 НК РФ (доход `<= 20 млн ₽`), входящий НДС `22%` поставщика автоматически получает `vat_treatment = 'INCLUDED_IN_COST'` и включается в себестоимость ТМЦ/расходов без счёта `19`.

```xml
<?xml version="1.0" encoding="windows-1251"?>
<Файл ИдФайл="ON_NSCHFDOPPR_2BM-7701_2BE-7702_20260415_8f14e45f-ceea-467a-9538-1234567890ab_1_1_0_0_0_00"
      ВерсФорм="5.03" ВерсПрог="AiFina 2.0">
  <Документ Функция="СЧФДОП" ПоФактХЖ="Документ об отгрузке товаров (выполнении работ)"
            НаимДокОпр="Универсальный передаточный документ" ДатаИнфПр="15.04.2026" ВремИнфПр="14.20.00">
    <СвСчФакт НомерДок="412" ДатаДок="15.04.2026">
      <СвПРД НомерПРД="88" ДатаПРД="10.03.2026"/>
      <ДопСвФХЖ1 НаимОКВ="Российский рубль" КодОКВ="643">
        <СопрДокФХЖ>
          <РеквДокТип РеквНаимДок="АСЧФ" РеквНомерДок="105" РеквДатаДок="10.03.2026"/>
        </СопрДокФХЖ>
      </ДопСвФХЖ1>
    </СвСчФакт>
  </Документ>
</Файл>
```

3. **УКД 5.02 (`ON_NKORSCHFDOPPR`, Приказ ФНС № ЕД-1-26/29@) и частичная приёмка с расхождениями:**
   - В переходном окне до `2027-03-31` соблюдается симметрия версий: если продавец выставил УКД в формате `5.01` до `2027-03-31`, ответный титул покупателя формируется строго в `5.01` даже при подписании после `2027-04-01`; все новые корректировки с `2027-04-01` создаются исключительно в формате `5.02`.
   - При выявлении недостачи/брака на складе покупателя (например, принято `92` из `100` шт.) исходный УПД `5.03` не отклоняется: покупатель подписывает титул `ON_NSCHFDOPPOK` с `КодИтога="2"` и ссылкой на электронный акт `ТОРГ-2` в `РеквДокРасх`, оприходует в `fin_journal_entry` и Книге покупок ровно `92` шт. (непринятые `8` шт. — на забалансовый счёт `002`), а система продавца автоматически выпускает **УКД `5.02`** на дельту `-8` шт. с вычетом разницы НДС в Книге покупок продавца (`Дт 68.02 Кт 90.03`).

4. **Бумажные ТОРГ-12 и Акты, Касса, АО-1 и ТТН/ЭТрН ГИС ЭПД:**
   - Бумажные `PAPER_TORG12`, `PAPER_ACT` и строительные `KS2_KS3` сохраняют юридическую силу при собственноручном подписании и парсятся конвейером §5. В кассовых ордерах `CASH_PKO` / `CASH_RKO` детерминированно блокируется превышение лимита расчётов наличными **`100 000 ₽`** по одному договору между ЮЛ/ИП (Указание ЦБ РФ № 3210-У). В авансовом отчёте `ADVANCE_REPORT` (`АО-1`) QR чека ККТ верифицируется через Мастер-токен организации в ФНС / JSON API ОФД с автозагрузкой товарных строк.
   - По Федеральному закону № 140-ФЗ с `2026-09-01` перевозки оформляются электронными транспортными накладными (**ЭТрН**) через аккредитованных операторов ИС ЭПД в **ГИС ЭПД** (`EpdAdapter`): логистические титулы `Т1` (грузоотправитель), `Т2` (приём груза перевозчиком), `Т3` (выдача грузополучателю) и `Т4` (перевозчик о сдаче) формируют доказательственную базу реальности сделки по ст. 54.1, 172 и 252 НК РФ, а финансовые титулы стоимости перевозки `Т5` (`ON_TRNACLGROT`) и `Т6` генерируют проводку транспортных расходов `Дт 44 / 26 / 10 Кт 60.01`.

5. **Налоговая прослеживаемость (РНПТ) и маркировка ГИС МТ «Честный ЗНАК»:**
   - При наличии в документе хотя бы одной прослеживаемой позиции в имени файла выставляется флаг `N2="1"`, заполняются графы `11–13` (`НомТовПрослеж`, `ЕдИзмПрослеж`, `КолВЕдПрослеж`), а графа `14` (`СтТовБезНДСПрослеж`) по ПП РФ № 26 выгружается **строго с рублями и копейками** (для непрослеживаемых товаров на бумажном бланке графы `12–14` не печатаются).
   - Для маркированных товаров Честный ЗНАК выставляется флаг `N3="1"` и поддерживаются оба нормативных режима Таблицы 5.18 формата № 970: **поэкземплярный учёт** (выгрузка индивидуальных `КИЗ` потребительской упаковки в узел `КИЗ` либо кодов агрегированной транспортной упаковки SSCC в узлы `ИдентТрансУпак` / `НомУпак`) и **объёмно-сортовой учёт (ОСУ)** (`ГТИН` 14 цифр + количество `КолВедМарк` + партия `ПрПартМарк`). Перед отправкой исходящего УПД префлайт-проверка в ГИС МТ сверяет статус `INTRODUCED` и принадлежность кодов `КИЗ` ИНН продавца, предотвращая отказ оператора ЭДО.

6. **Четырёхдатовое разрешение стыка кварталов (`30 марта` отгрузка vs `3 апреля` приёмка в ЭДО):**
   - Заголовок `doc_primary_header` разделяет `document_date`, **`title_transfer_date`** (переход права собственности), **`physical_receipt_date`** (`ДатаПрин` на складе) и **`sf_received_at` / `buyer_consent_at`**.
   - У **Продавца** при отгрузке `2026-03-30` обязанность начислить НДС 22% по п. 1 ст. 167 НК РФ фиксируется строго в **I квартале** (Книга продаж Q1; если `title_transfer_date = 2026-04-03`, `30.03` формируются `Дт 45 Кт 41` и `Дт 76.ОТ Кт 68.02`, а выручка `Дт 62.01 Кт 90.01` признаётся `03.04`). По УКД на уменьшение вычет продавца (п. 10 ст. 172 НК РФ) открывается строго не ранее `buyer_consent_at`.
   - У **Покупателя**: при переходе права собственности в момент отгрузки `30.03` (`title_transfer_date = 2026-03-30`) оприходуются товары в пути **`Дт 41.ТП Кт 60.01`** (`03.04` — перевод `Дт 41.01 Кт 41.ТП`); если же принятие на учёт относится ко II кварталу (`title_transfer_date >= 2026-04-01` и `physical_receipt_date = 2026-04-03`), перенос вычета НДС в I квартал **заблокирован**, а правило абз. 2 п. 1.1 ст. 172 НК РФ разрешает вычет за Q1 только при принятии на учёт (`41.ТП`/`41.01`) до `31 марта` **и** получении электронного УПД у оператора ЭДО **`sf_received_at <= 25 апреля`**.

### 2.2. Печатные формы `Typst 0.15.1` (`PDF/A-2u`, гибридный `PDF/A-3u` + `lopdf` XMP + `veraPDF`) и потоковый `.xlsx` (`rust_xlsxwriter >= 0.105`) в `aifina-render`

Отказ от коммерческого Syncfusion (`D43`), тяжёлых демонов LibreOffice / Chromium и самописного ZIP64-велосипеда (`xlsx_zip64_stream.rs` удалён по манифесту Reuse First) реализован крейтом `crates/aifina-rs/crates/aifina-render` (`ADR-007` + [v2/01](../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md)):
- **Герметичный компилятор `Typst 0.15.1` (`SLA < 30 мс p99`):** виртуальное окружение `AifinaTypstWorld` работает целиком в RAM (`PackagePolicy::deny_all()`, `ignore_system_fonts = true`, `0` обращений к ФС и сети). Версионированные шаблоны (`upd_503_pp26.typ`, `ukd_502.typ`, `invoice_qr.typ`, `torg12.typ`, `act.typ`, `ks2_ks3.typ`, `ko1_ko2_ko4.typ`, `ao1.typ`, `kudir_816.typ`, `bfo_fsbu4_2023.typ`) и метрически совместимые кириллические шрифты (`PT Sans`, `PT Serif`, `Liberation Sans`, `JetBrains Mono`) загружаются из подписанного TUF-пакета `.atcp`, а предрассчитанные из `i64` суммы передаются через `sys.inputs` с побайтовым детерминизмом `BLAKE3`.
- **Два архивных стандарта ISO 19005 (`PDF/A-2u` и гибридный `PDF/A-3u`) + `lopdf` XMP + `veraPDF`:** бумажные и внутренние отчёты компилируются в `PDF/A-2u` (полное встраивание глифов и таблиц ToUnicode). Для визуализации документов ЮЗЭДО и гибридных договоров (Приказ ФНС № ЕД-7-26/236@) выпускается контейнер **`PDF/A-3u`**, внутрь которого вшиваются точный исходный XML `windows-1251` и откреплённые подписи `.sig`; тонкий `~100 LOC` XMP-патчер на **`lopdf >= 0.35`** дополняет XMP-метаданные (Factur-X / ZUGFeRD / `PDF/A-3u`, обход Typst Issue #5667), а CI-гейт **`veraPDF`** проверяет 100% соответствие ISO 19005.
- **Барьер `RenderSignaturePolicyGuard`:** режим `FacsimileAllowedOnlyNonTax` разрешён исключительно для коммерческого `INVOICE`, а на всех первичных, кассовых и налоговых формах (ст. 169 НК РФ, ст. 9 402-ФЗ) факсимиле физически заблокировано — рендерится синий штамп визуализации `BlueEsigStamp` с серийным номером УКЭП, временем штампа TSP и 36-символьным GUID **МЧД `003`**.
- **Потоковый генератор `.xlsx` на `rust_xlsxwriter >= 0.105.0` (`~100 LOC`, Reuse First):** использует `features = ["constant_memory", "rust_decimal", "zmij"]` (`TMPDIR` на диске, не `tmpfs` в Docker!) для выгрузки реестров документов, Книг покупок/продаж, КУДиР и ОСВ на `200 000+` строк в `O(1)` RAM. Тонкая обёртка обеспечивает барьер точности **`10^15 - 1`** и принудительное экранирование формульных инъекций (`=`, `+`, `-`, `@` -> текстовая ячейка), сохраняя живые иерархические формулы `SUBTOTAL(9, ...)` с предрассчитанным кэшем значений листа.

---

## 3. Мультипровайдерный ЮЗЭДО (`EdoProviderPort`), отмена ТОРГ-12/Акт XML и переход на УС (`2027-01-11`)

### 3.1. Архитектура `EdoProviderPort`: Диадок API, СБИС API и межоператорский роуминг

Для защиты бизнеса от простоев отдельных операторов и исключения платного роуминга при наличии у компании ящиков в обоих сервисах порт `EdoProviderPort` ([03-atcp-v2-axioma-ir-and-tks-edo-ports.md](../specs/contracts/03-atcp-v2-axioma-ir-and-tks-edo-ports.md)) унифицирует асимметричные протоколы Контур.Диадок и СБИС (Saby) поверх `EgressPort` (`Proxyma` в Cloud SaaS / прямой пиннинг сертификатов Минцифры в On-Prem и Standalone):

| Аспект интеграции | `DiadocAdapter` (Контур.Диадок REST / Protobuf) | `SabyAdapter` (СБИС / Saby JSON-RPC 2.0) | Межоператорский роуминг и `OfflinePackageEdoAdapter` |
|---|---|---|---|
| **Модель сущностей и идемпотентность** | Иммутабельные `PostMessage V3` + дописываемые патчи `PostMessagePatch V4`; внутренний ULID команды передаётся в `operationId`; файлы `> 500 КБ` загружаются через `Shelf`. | Граф редакций и действий (`СБИС.ЗаписатьДокумент` -> `СБИС.ПодготовитьДействие` -> `СБИС.ВыполнитьДействие`); ULID передаётся в `Документ.Идентификатор` и `Редакция.Идентификатор`. | В Air-Gap контуре `OfflinePackageEdoAdapter` обменивается криптопакетами `.zip` (`XML windows-1251 + .sig CAdES-X Long + EMCHD_1.xml`). |
| **Курсор безпотерьного чтения (`EdoSyncWorker`)** | Линейный `GET /V8/GetNewEvents?boxId=...&limit=250&afterIndexKey=...` + `GetDocflows_V4` (`DocflowV5`) + `GetEntityContent V4`. При `HTTP 410 Gone` с `X-Diadoc-ErrorCode` (карантин антивируса оператора) конверт помечается `QUARANTINED_BY_OPERATOR` без зависания курсора. | Метод `СБИС.СписокИзменений` (`РазмерСтраницы = "50"`) со строгим **4-компонентным курсором**: `(ИдентификаторСобытия, ИдентификаторДокумента, ДатаВремяС, НашаОрганизация{ИНН, КПП, КодФилиала})`. По окончании страниц `ДатаВремяС` сдвигается на `ДатаВремяПо - 60 сек.` с дедупликацией по `uq_edo_entity`. | Префлайт `checkCounterpartyRouting` по `party_identifier` (`edo.participant_id`: `2BM-...`, `2BE-...`). При `is_roaming = true` жёстко действует правило **`1 юридический комплект (УПД / УКД) = 1 транспортный конверт`** (исключает отказ роумингового хаба Тензор/Контур при разных статусах документов в пакете). |
| **Защита от истечения ссылок и асимметрии квитанций** | Все тела XML и `.sig` записываются в `Vaulter` до коммита сдвига `afterIndexKey` в `doc_edo_sync_cursor`. | Временные URL `Вложение.Файл.Ссылка` в СБИС протухают ровно через **30 дней** — воркер скачивает и фиксирует артефакты в `Vaulter` синхронно в момент чтения события. | Учитывается роуминговая асимметрия СБИС: на Титул 1 УС `1999` формируется всегда, на Титул 2 — по флагу запроса внешнего оператора роуминга. |

### 3.2. Деплой переходных регуляторных окон 2026–2027 гг. (отмена ТОРГ-12/Акт XML и отмена ИоП/УоУ)

Конфигурация регуляторных гейтов в `packs/ru/connector/edo/` поставляется из пакета `ru.atcp` без перекомпиляции бинарников и управляет двумя критическими переходными окнами ФНС России:

1. **Переходное окно отмены XML-форматов ТОРГ-12 и Акта (Приказ ФНС № ЕД-7-26/28@ и переходные регламенты завершения документооборота Приказ № ЕД-7-26/36@):**
   - С `2026-01-01` утратили силу электронные XML-форматы товарной накладной ТОРГ-12 (Приказ № ММВ-7-10/551@) и акта о выполнении работ/услуг (Приказ № ММВ-7-10/552@).
   - **Исходящий контур (`OutboundHardGate`):** создание новых исходящих формализованных XML `DP_TOVTORGPR` (`551@`) и `DP_REZRUISP` (`552@`) с датой документа `>= 2026-01-01` заблокировано — система автоматически формирует канонический **УПД `5.03`** со статусом `2` (`Функция="ДОП"`, передаточный документ без счёта-фактуры) либо со статусом `1` (`Функция="СЧФДОП"`). Неформализованные PDF/A-3 акты остаются допустимыми для сделок, не требующих счёта-фактуры и прослеживаемости.
   - **Входящий и переходный контур (`TransitionalInboundWindow`):** для сделок, отгруженных продавцом до отсечки отмены форматов (или находящихся в незавершённом роуминговом транзите и архивных выгрузках прошлых лет), парсер `aifina-xml-xsd` сохраняет полную поддержку чтения, XSD-валидации, формирования второго титула завершения переходного пакета и выгрузки в ИФНС по ст. 93 НК РФ. Входящий XML `551@`/`552@` с датой составления после закрытия переходного окна переводится в карантин `DEPRECATED_FNS_FORMAT` с автопредложением отправить поставщику запрос уточнения УС `2999` на перевыставление в формате УПД `5.03`.

2. **Отмена подписываемых технологических извещений ИоП/УоУ и переход на Универсальные сообщения с `DualReceiptUntilCutoff = 2027-01-11` (Приказ ФНС № ЕД-7-26/546@):**
   - Подписываемые УКЭП извещения о получении (`ИоП`) и уведомления об уточнении (`УоУ`) заменяются безподписными транспортабельными XML **Универсальными сообщениями (УС)**, что снимает с бухгалтера ручное подписание технических квитанций токеном.
   - Параметр `doc_edo_sync_cursor.universal_msg_cutoff` по умолчанию равен **`2027-01-11`** (и может быть сдвинут раньше для конкретного ящика при получении динамического флага `UniversalMessagesStartDate` из `GetDocumentTypes V3` оператора):
     - **Режим `DUAL_RECEIPT` (`CURRENT_DATE < 2027-01-11`):** при приёме/уточнении документа адаптер формирует совместимую пару `классическое ИоП/УоУ + безподписной XML УС`, гарантируя приём квитанции старыми учётными системами контрагентов в роуминге.
     - **Режим `US_ONLY` (`CURRENT_DATE >= 2027-01-11`):** генерация устаревших `ИоП` и `УоУ` полностью отключается; обмен служебными статусами идёт исключительно безподписными XML УС: код **`1999`** (подтверждение получения), **`2007`** (запрос/ошибка полномочий МЧД `003`), **`2999`** (требование уточнения реквизитов/цены), **`3999`** (мотивированный отказ от подписания внутри РФ; для трансграничного ЭДО с Республикой Беларусь сохраняется служебное сообщение `BLRAPN`), **`4002`** и **`4003`** (внепроцессные информационные сообщения).

```mermaid
stateDiagram-v2
    state "IN_RECEIVED_RAW (Чтение курсора Диадок V8 / СБИС 4-tuple)" as Raw
    state "IN_ACK_1999 (Запись в Vaulter + УС 1999 [до 2027-01-11 дубль с ИоП])" as Ack
    state "IN_CRYPTO_MCHD (Проверка CAdES-X Long + 7 шагов МЧД 003 в ЦПРР)" as Check
    state "IN_HOLD_2007 (Карантин МЧД -> отправка УС 2007, 0 проводок ГК)" as Hold2007
    state "IN_MATCH_STAGING (Сверка договора, цен N 26.11, РНПТ/КИЗ и Dedup со сканом)" as Match
    state "IN_CLARIFY_2999 (Расхождение цены/формата -> отправка УС 2999)" as Clarify
    state "IN_REJECT_3999 (Отказ приёмки -> УС 3999 или Титул КодИтога=3)" as Reject
    state "IN_POSTED_LEDGER (Подпись ON_NSCHFDOPPOK КодИтога 1 или 2 -> ГК и Книга покупок)" as Posted

    [*] --> Raw
    Raw --> Ack
    Ack --> Check
    Check --> Hold2007 : "МЧД отозвана / просрочена / нет кода ЕСНСИ"
    Check --> Match : "CAdES-X Long и МЧД 003 валидны"
    Match --> Clarify : "Ошибка реквизитов или старый XML 551@/552@"
    Match --> Reject : "Отказ от поставки"
    Match --> Posted : "Складская приёмка ДатаПрин + УКЭП покупателя"
```

---

## 4. Split-архитектура ГОСТ УКЭП (`GostSignerPort` → `aifina-crypto-gost`) и 7-шаговый валидатор МЧД `003`

### 4.1. Двухступенчатое подписание УКЭП без передачи закрытого ключа на сервер (`ADR-035`)

Попытка собирать архивную подпись `CAdES-X Long Type 1` на клиентском ПК падает из-за отсутствия клиентских лицензий КриптоПро TSP/OCSP (`0xc2110140`) и блокировки OCSP-портов корпоративными прокси, а хранение голого `CAdES-BES` делает документ неверифицируемым через 15 месяцев после истечения сертификата директора. В AiFina 2.0 утверждена архитектура **`Split CAdES Enhancement`** поверх сертифицированных СКЗИ (`CryptoProvider` в `crates/aifina-crypto-gost`, `0` самописных `gost_verify.rs`/`cades_enhancer.rs`/`gost3410`; все операции вызова УКЭП несут флаг `ai_forbidden = true` в `aifina-authz` и требуют `&HumanActorProof`):

1. **Ступень 1 — Клиентское подписание `CryptoProvider::sign_detached` (строго откреплённый `CAdES-BES`, `0` сети на клиенте, закрытый ключ никогда не покидает токен/устройство):**
   - **Web-клиент (`apps/aifina-web` — Thin React 19 / TS, `0` Flutter Web):** нативный браузерный адаптер к `cadesplugin_api.js` (КриптоПро Browser Plug-in, расширение Chromium **Manifest V3** `nmcades` Native Messaging) + резервный локальный мост `aifina-crypto-bridge` на `127.0.0.1` (проверяет белый список `Origin`, одноразовый серверный JWS-токен `TTL = 60 с` со связанным хэшем Стрибог-256 документа и запрашивает PIN-код в системном окне ОС вне DOM браузера для защиты от XSS/CSRF).
   - **Настольный клиент (`apps/aifina-client` Thin Flutter Native → `aifina-client-bridge` FRB v2 → `crates/aifina-crypto-gost`):** прямой вызов из Rust через **`cryptoki >= 0.12.1`** (`pkcs11_bridge.rs`, закрывает **RUSTSEC-2026-0286**) библиотек **PKCS#11** (`librtpkcs11ecp.so` / `rtPKCS11ECP.dll` / `librtpkcs11ecp.dylib` для сертифицированных ФСБ токенов **Рутокен ЭЦП 3.0** с неизвлекаемым ключом `CKA_TOKEN = TRUE`) и провайдера **КриптоПро CSP 5.0 R3** (`libcades` / `CAPI` / `libssp`). В полностью офлайновом ноутбуке Standalone подпись сохраняется в `local_cades_enhance_queue` (`aifina-store-sqlite`) со статусом `CADES_BES_STAGED` и автоматически доусиливается при выходе в сеть до наступления `cert_not_after` без повторного ввода PIN (с алертом за 14 суток до истечения сертификата).
   - **Мобильный контур (`apps/aifina-client` iOS 13+ / Android 7+) и безтокенные сценарии руководителя:** (а) локальное касание смартфона токеном **Рутокен ЭЦП 3.0 NFC** по ISO 7816 через нативный канал -> `RtPcsc` + `rtpkcs11ecp` (с принудительным занулением буфера PIN в `zeroize` и поддержкой Рутокен VCR для iPad); (б) приложение **«Госключ»** по REST API ЕПГУ (пуш-запрос по СНИЛС / OID ЕСИА, подписанный обезличенной КЭП ИС с `TTL = 60 с`, окно подписи на смартфоне `24 ч`); (в) **облачный КриптоПро DSS** аккредитованного УЦ / оператора ЭДО с двухфакторным подтверждением на мобильном устройстве владельца ключа (закрытый ключ хранится в HSM УЦ и никогда не передаётся в AiFina).

2. **Ступень 2 — Серверное доусиление `CAdES-BES -> CAdES-X Long Type 1` через `CryptoProvider::enhance_cades` (`crates/aifina-crypto-gost`):**
   - В 63-ФЗ продакшене исполняется строго сертифицированным СКЗИ (**КриптоПро `libcades`/DSS**, с учётом лицензий КриптоПро TSP/OCSP Client и продления сертификата ViPNet 4.4.8); для парсинга метаданных CMS/X.509 используется **RustCrypto** (`cms >= 0.2.3`, `x509-cert >= 0.3.1`, `der >= 0.8.3`, `streebog >= 0.11`), а в CI превью — **OpenSSL 3.5 LTS + `gost-provider v3.0.5`**. Проверка выполняется над точным байтовым массивом `windows-1251` без перекодирования символов (OID ТК26 `1.2.643.7.1.1.1.1/2` и Стрибог `1.2.643.7.1.1.2.2` по RFC 9215).
   - Через `EgressPort` запрашивается штамп времени RFC 3161 у аккредитованного **TSP**-сервера (`signature-time-stamp`, фиксирующий доверенный момент `T_sig`), собирается цепочка сертификатов по AIA (до 8 звеньев) и подписанные ответы **OCSP / CRL** УЦ ФНС, Казначейства и Минцифры, монтируя полный набор неподписанных атрибутов `.21–.25` ветки `id-aa-ets-*` (ссылки, штамп `CAdES-C`, тела сертификатов и доказательства неотзыва).
   - **Запрет тихой деградации и живой cross-test `CryptCP 5.0`:** неполный профиль (например, наличие ссылок `.21–.24` без штампа `.25` или недоступность OCSP) жёстко отклоняется ошибкой без понижения до `CAdES-T`; результат на 100% проходит обязательный **cross-test с эталонной утилитой `CryptCP 5.0`** (`cryptcp -verify -xlongtype1` и `-cadesa`).

### 4.2. Семишаговый детерминированный валидатор МЧД `003` (`mchd_003 <= 250 LOC` в `packs/ru`)

Машиночитаемые доверенности обрабатываются в едином формате **версии `003`** (схема `EMCHD_1`, Приказ ФНС № ЕД-7-26/648@ с обязательным составом сведений представителя по Приказу Минцифры № 1001 с `2026-02-01`). XML-парсер **`mchd_003`** сжат по Reuse First до **`<= 250 LOC`** поверх `quick-xml >= 0.41.0` + `libxml2` (`aifina-parser-sandbox`) и вынесен на границу **`packs/ru`**. На каждом входящем и исходящем подписании `MchdValidatorService` исполняет 7 обязательных шагов:

1. **Верификация контейнера документа:** проверка `CAdES-X Long Type 1` подписи документа, извлечение доверенного штампа времени `T_sig` и атрибутов субъекта сертификата (`ИННФЛ`, `СНИЛС`, при наличии — `ИННЮЛ`).
2. **Разрешение роли подписанта:** если сертификат принадлежит лицу, действующему без доверенности по ЕГРЮЛ (ЕИО) либо самому ИП, доверенность не требуется; для любого иного физлица наличие МЧД `003` строго обязательно.
3. **Онлайн-запрос в ЦПРР ФНС по 3-кортежу с `TTL = 0` для `ACTIVE` и очередью ретраев `IN_PENDING_CPRR_RETRY`:** обращение к распределённому реестру `m4d.nalog.gov.ru` / узлу ОЭД выполняется со строгой передачей **трёх обязательных с `2025-06-01` параметров** `(mchd_guid, issuer_inn, representative_inn)` и нулевым кэшированием `ACTIVE` (`TTL = 0`). При временном сбое ЦПРР (`HTTP 503` / таймаут) входящий документ ставится в очередь ретраев с экспоненциальным бэкоффом **`IN_PENDING_CPRR_RETRY`** (без ложной отправки `2007`/`3999`), а исходящее подписание блокируется `fail-closed`.
4. **Криптопроверка самой доверенности:** математическая проверка откреплённой УКЭП ЕИО доверителя (либо УКЭП нотариуса в порядке передоверия ст. 187 ГК РФ) над файлом `EMCHD_1.xml`.
5. **Сверка субъектов:** побайтовое совпадение `ИННФЛ` и `СНИЛС` сертификата подписанта со сведениями о представителе в `EMCHD_1` (ПДн представителя связываются с `pii_vault_subject`), а также `ИННЮЛ` доверителя — со стороной документа (при смене КПП организации из-за переезда МЧД сохраняет силу, если полномочия не ограничены конкретной старой ИФНС).
6. **Точный темпоральный предикат действительности и интервал доусиления `[t_precheck, T_tsp]`:** доверенность признаётся действовавшей на момент подписания тогда и только тогда, когда выполняется условие **`valid_from <= T_sig <= valid_to AND (revoked_effective_at IS NULL OR NOT (revoked_effective_at <= T_sig))`**, где `T_sig` — доверенный штамп времени RFC 3161 `signature-time-stamp`, а `revoked_effective_at` — момент вступления отзыва в силу в ЦПРР ФНС (что защищает исторически валидные документы с `T_sig < revoked_effective_at` при последующем отзыве доверенности). Если при двухфазном доусилении `CAdES-BES -> CAdES-X Long Type 1` отзыв `revoked_effective_at` попадает внутрь окна `(t_precheck, T_tsp]` (или `T_tsp > valid_to`), операция переводится в **`HOLD / MCHD_INTERVAL_AMBIGUOUS`**; при `revoked_effective_at <= T_sig` исходящее подписание блокируется ошибкой `MchdRevokedError`, а входящий конверт изолируется в карантине `IN_HOLD_MCHD_2007` с отправкой УС `2007` (`0` проводок ГК).
7. **Контроль полномочий ЕСНСИ и лимитов сделки:** сверка машиночитаемых кодов полномочий классификатора ЕСНСИ (включая связку кодов **`03, 21, 22`** для сдачи описей и ответов на требования ИФНС без нотариальной доверенности) и проверка суммового потолка `max_amount_kopecks >= total_gross_kopecks`.

---

## 5. Потоковый OCR/VLM конвейер первички (Docling / `AgentHub` Vision, арифметика НДС, анти-BEC и анти-инъекция)

### 5.1. Изоляция недоверенного входа (`taint_source = untrusted_external`), фильтрация печатей и разбор таблиц

Любой входящий PDF-счёт, фото бумажного УПД/ТОРГ-12 из мессенджера или книга `.xlsx` является недоверенным входом (`taint_source = untrusted_external`). Обработка строится по принципу эшелонированной обороны (`ADR-037`):
1. **Заморозка полномочий строго до чтения первого байта файла:** после проверки чанков в `Vaulter` антивирусом ClamAV `>= 1.5.5` оркестратор (`aifina-authz` `FrozenPlanBounds` + `SpotlightingEncoder`) фиксирует мандат сессии `write_scope = {doc_draft_entry:create}` (`ToolTier 1`): у воркера физически отсутствуют инструменты записи в `party_party`, банковские счета `bnk_account` и платёжные поручения `bnk_payment_order`, а VLM/LLM вызывается исключительно в режиме Constrained JSON Decoding (`tools = []`).
2. **Быстрый обход OCR по штрихкоду:** если на скане счёта или чека обнаружен валидный двумерный код ГОСТ `ST00012` или фискальный QR ККТ, реквизиты и сумма в копейках извлекаются напрямую без нейросетевых искажений.
3. **Защита от скрытого Prompt Injection и синих оттисков печатей в `KnowKit` (`OcrPort`):**
   - *Санитайзер PDF-слоёв:* сопоставляет текстовый слой PDF с растровым рендером страницы и вырезает невидимые спаны (белый текст по белому фону, `opacity == 0`, кегль `< 3 pt`, координаты за пределами `CropBox`) с записью инцидента `PROMPT_INJECTION_ATTEMPT` в `sys_audit_record`.
   - *Спектральное удаление синих/фиолетовых печатей в HSV:* классическая бинаризация Оцу превращает круглую печать поверх таблицы в чёрное пятно и уничтожает цифры цены; препроцессор переводит скан в HSV и заменяет пиксели `H ∈ [195°, 265°], S > 0.28, V > 0.25` на белый цвет, на 100% сохраняя чёрный тонер цифр под оттиском (`V <= 0.25`).
   - *Структурное извлечение таблиц:* связка `Docling` (`docling-layout-heron` + `TableFormer ACCURATE`) + `Tesseract 5 RU/EN` (с резервным мультимодальным разбором сложных мятых фото через `AgentHub` Vision под замком `tools = []`) возвращает строки с координатами рамок `ocr_bbox_json` (`[page, x0, y0, x1, y1]`) для синхронной подсветки ячеек в split-screen UI бухгалтера.
4. **Песочница табличных файлов (`TabularParserPort` → `crates/aifina-parser-sandbox`):** книги `.xlsx/.xls/.xlsb` разбираются строго внутри **`aifina-parser-sandbox`** (`bwrap --die-with-parent --new-session --unshare-all --unshare-net --cap-drop ALL --tmpfs /tmp --tmpfs /run` на Linux, `sandbox-exec` на macOS, Windows `JobObject`) крейтом **`calamine >= 0.39.0`** (закрывает **RUSTSEC-2026-0628**) с жёстким лимитом распаковки `128 MiB` и `500 000` ячеек против Zip-bomb.

```mermaid
sequenceDiagram
    autonumber
    participant V as "Vaulter + ClamAV >= 1.5.5"
    participant A as "aifina-authz (FrozenPlanBounds, SpotlightingEncoder, tools = [])"
    participant K as "KnowKit Docling (PDF Sanitizer + HSV фильтр печатей) / AgentHub Vision"
    participant R as "crates/aifina-docs Verifiers (i128 10^11 + AntiFraud BEC + Dedup)"
    participant U as "doc_draft_entry + ConfirmationPackage(facts_hash)"

    V->>A: "Входящий скан PDF / фото УПД / прайс XLSX (taint_source = untrusted_external)"
    A->>A: "Фиксация write_scope = {doc_draft_entry:create} ДО чтения байтов"
    A->>K: "Вырезание скрытых спанов + HSV снятие синей печати + разбор таблицы"
    K-->>R: "Структурированный JSON строк + ocr_bbox_json"
    R->>R: "Проверка i128 10^11 и ставок НДС 22%/20%/10%/7%/5%/0% (0 коп. невязки итога)"
    R->>R: "Сверка БИК/р/с с историей Дт 60 Кт 51 (BEC-барьер) и deal_fingerprint (Скан <-> ЭДО)"
    R->>U: "Черновик (или бесшовная склейка со сканом) под человеческое утверждение"
```

### 5.2. Четыре детерминированных пост-валидатора (арифметика НДС, анти-BEC и склейка `Скан ↔ ЭДО`)

Выход модели никогда не пишется напрямую в учёт и проходит четыре строгих алгоритмических барьера в `crates/aifina-docs` (`#![forbid(unsafe_code)]`):
1. **Кросс-проверка арифметики строк и ставок НДС (`ArithmeticIntegrityChecker`):**
   - Количество и цена каждой строки переводятся в `i128` (`QtyScaled11` масштаба `10^11`): проверяется строковое тождество `calc_net = (qty_scaled_11 * price_scaled_11 + 5 * 10^19) / 10^20` (допуск округления поставщика на одной строке `<= ±1 коп.`).
   - Проверяется сумма НДС по полному справочнику ставок **22% / 20% / 10% / 7% / 5% / 0% / Без НДС** (плюс расчётные `22/122`, `10/110`, `7/107`, `5/105`): для любого документа с `document_date >= 2026-01-01`, где распознана старая ставка **`20%`** (кроме исправлений/корректировок к отгрузкам 2025 года), поднимается блокирующий флаг **`LEGACY_VAT_20_IN_2026`**; вертикальные итоги по документу обязаны сойтись с точностью **0 копеек** (`Σ net_kopecks + Σ vat_kopecks == Σ gross_kopecks == total_gross_kopecks`).
2. **Анти-BEC защита от подмены банковских реквизитов (`AntiFraudEngine`):**
   - Проверяет контрольный ключ 20-значного р/с по БИК ЦБ РФ (Письмо ЦБ № 515) и сопоставляет пару `(БИК, р/с)` на счёте с верифицированными реквизитами контрагента и фактической историей прошлых оплат **`Дт 60 Кт 51` в `fin_journal_entry`**.
   - Если по известному ИНН поставщика из неформализованного источника (email/скан без УКЭП) пришёл новый БИК или расчётный счёт, документ помечается критическим карантином **`BEC_BANK_ACCOUNT_MISMATCH`** (`ToolTier 3`): создание заявки на оплату и платёжного поручения аппаратно заблокировано до получения подписанного УКЭП письма в ЮЗЭДО либо двухфакторного подтверждения CFO/казначеем.
3. **Автоматчинг номенклатуры (`SupplierItemMatcher`):** каскад `(supplier_party_id, supplier_sku_norm / GTIN)` -> `BLAKE3(lower_trim(raw_name))` в `doc_supplier_item_map` -> семантический поиск `pgvector` в `KnowKit` строго внутри совместимой группы единиц ОКЕИ. Утверждение черновика человеком защищено от подмены данных между показом и кликом хэшем `ConfirmationPackage(facts_hash)`.
4. **Антидубль `Скан ↔ ЭДО` (`DedupEngine` + уникальный СФ в Книге покупок):** контролирует уникальность регистрации СФ по `(org_id, seller_inn, seller_kpp, norm_sf_no, sf_date)` и вычисляет `deal_fingerprint = SHA256(org_id || '|' || seller_inn || '|' || buyer_inn || '|' || norm_doc_no || '|' || doc_date || '|' || total_gross_kopecks)`. При точном совпадении электронного УПД `5.03` с ранее проведённым сканом открывается режим `AttachEdoOriginalToExistingRecord` (**без второй проводки в Главной книге**, с переносом `physical_receipt_date` в `ДатаПрин`), а при нечётком совпадении в окне `±3 дня` / `±1%` суммы выставляется карантин **`POSSIBLE_DUPLICATE_HARD_BLOCK`** до явного решения главбуха (`AttachEdoOriginalToExistingRecord` vs `DistinctSupplyConfirmed`).

---

## 6. Архив 402-ФЗ (`Vaulter` WORM Legal Hold, `CAdES-A`, 152-ФЗ) и выгрузка по ст. 93 НК РФ / Налоговому мониторингу (`ON_DOCNPNO` 5.03)

### 6.1. Матрица сроков хранения `Vaulter` WORM Legal Hold (`HTTP 423 Locked`) и крипто-шреддинг 152-ФЗ

По ч. 1 ст. 29 402-ФЗ и п. 24 ФСБУ 27/2021 электронные первичные документы хранятся исключительно в исходном формате `XML + .sig` (бумажная копия не заменяет электронный оригинал). При закрытии документа создаётся неизменяемый манифест `doc_archive_manifest` (`manifest_blake3`), а все узлы в `Vaulter` берутся под защиту `NodeDeletionGuard` с возвратом **`HTTP 423 Locked`** (в On-Prem и Standalone — триггер `BEFORE DELETE` в PG 19 / SQLite, выбрасывающий `LegalHoldLockedException`). Сервис `RetentionPolicyCalculator` автоматически рассчитывает и событийно продлевает `retention_until`:

| Категория хранения | Законное основание РФ | Формула расчёта и событийного продления `retention_until` |
|---|---|---|
| **`STD_5Y` (5 лет — бухучёт)** | Ч. 1 ст. 29 402-ФЗ, пп. 8 п. 1 ст. 23 НК РФ, Перечень Росархива № 236 (ст. 277, 317) | `31.12.(год_последнего_использования + 5)` (при погашении долгосрочной ДЗ/КЗ или зачёте аванса пересчитывается от года закрытия долга; для КУДиР опциональный профиль 10 лет). |
| **`INSURANCE_6Y` (6 лет — НУ и страховые взносы)** | Пп. 6 п. 3.4 ст. 23 НК РФ, ст. 295, 308 Перечня № 236 | `31.12.(отчётный_год + 6)` для всех первичных документов и актов ГПХ с лицевыми счетами, формирующих базу исчисления и уплаты налогов и страховых взносов. |
| **`FIXED_ASSET_5Y_POST_EXIT` (ОС и НМА)** | Ст. 29 402-ФЗ, ст. 23 НК РФ, ст. 323 Перечня № 236 | Бессрочный событийный холд `open_ended_until_event = true` (`pii_vault_retention_hold` без магической даты `9999-12-31`) на весь период эксплуатации -> после выбытия/ликвидации объекта переводится в `31.12.(год_выбытия + 5)`. |
| **`TAX_LOSS_CARRY_5Y` (перенос убытка НУ)** | П. 2, 4 ст. 283 НК РФ (прибыль), п. 7 ст. 346.18 НК РФ (УСН 15%) | Открытый холд `open_ended_until_event = true` на весь период переноса налогового убытка по ст. 283 НК РФ плюс **5 лет** после года полного списания остатка убытка. |
| **`HR_50Y` (50 / 75 лет — кадры и личный состав)** | Ст. 22.1 125-ФЗ, ст. 434–445, 553 Перечня № 236, КЭДО | **`+50 лет`** после года прекращения договора для документов, созданных с `2003-01-01` включительно, и **`+75 лет`** для документов до 2003 г. (включая договоры/акты ГПХ без лицевых счетов). |
| **`PDN_CONSENT_3Y` и `litigation_hold`** | Ст. 21 152-ФЗ, Перечень № 236; АПК / ГПК РФ | Согласия на ПДн хранятся `+3 года` после отзыва; флаг судебного спора `litigation_hold = true` замораживает удаление поверх любой даты до ручного снятия юристом/главбухом. |

**Разрешение правовой коллизии 152-ФЗ vs 402-ФЗ (`6-табличный PII Vault`, `ADR-013`):** в таблицах леджера `fin_journal_entry` и документах `doc_primary_header` хранятся только суррогатные ULID `party_id`, а ПДн субъекта изолированы в 6 таблицах `pii_vault_*` (`pii_vault_subject`, `pii_vault_retention_hold`, `pii_vault_key` с раздельными `CORE_STATUTORY_DEK` и `OPT_OPERATIONAL_DEK`, `pii_vault_cipher`, `pii_vault_blind_index`, `pii_vault_destruction_act`). При отзыве согласия **до истечения** законных сроков хранения субъект переводится в `RESTRICTED_LEGAL_HOLD` (`OPT_OPERATIONAL_DEK` и слепые индексы уничтожаются мгновенно, а `CORE_STATUTORY_DEK` сохраняется по п. 2 ч. 1 ст. 6 и ч. 5 ст. 21 152-ФЗ только для `CHIEF_ACCOUNTANT` / `TAX_AUDITOR` под запись в `authz_read_audit`). По истечении `effective_retain_until` и закрытии всех `open_ended_until_event` ключи DEK переводятся в терминальный статус `DESTROYED` с занулением материала (**`CRYPTO_SHREDDED`**) и выпуском `pii_vault_destruction_act` без изменения ни одного байта в `fin_journal_entry`.

### 6.2. Цепочка `doc_archive_evidence` (`.sig.vN` `CAdES-A`) и выгрузка в ИФНС по ст. 93 / 93.1 НК РФ (`ON_DOCNPNO` 5.03)

1. **Периодическая архивная перештамповка `CAdES-X Long Type 1 -> CAdES-A` (`ArchivalRestamperJob` + `doc_archive_evidence`):**
   - Квалифицированный ГОСТ-сертификат самого сервера штампов времени TSP имеет конечный срок жизни (обычно 15 месяцев — 3 года), тогда как налоговая проверка или кадровый спор могут состояться через 4–50 лет.
   - Ежесуточный фоновый джоб сканирует `tsp_cert_expires_at` и **за 90 дней до истечения сертификата текущего штампа TSP** вызывает `CryptoProvider::enhance_cades(..., CadesLevel::CadesA)` в `crates/aifina-rs/crates/aifina-crypto-gost` (`libcades`/DSS + обязательный CI cross-test с `CryptCP 5.0`; при приближении `<= 30 дней` без новой перештамповки поднимается критический алерт `ARCHIVE_CHAIN_GAP`).
   - Движок строит канонический индекс `ATSHashIndexV3`, монтирует `archive-time-stamp-v3` и дописывает новое неизменяемое звено **`doc_archive_evidence`** (`evidence_seq = N`, артефакт `.sig.vN` в `Vaulter` CAS со ссылкой `prev_evidence_id` без перезаписи исходной `doc_edo_signature`).

2. **Пакетная выгрузка по требованию ФНС (ст. 93 / 93.1 НК РФ) и в контуре Налогового мониторинга (ст. 105.26 НК РФ):**
   - Сервис `TaxDemandResponder` контролирует **6 рабочих дней** на отправку квитанции о приёме (п. 5.1 ст. 23 НК РФ) и дифференцирует срок ответа по основанию требования: **10 рабочих дней** по **п. 3 ст. 93 НК РФ** (и при встречной проверке контрагента, с дедлайном уведомления о продлении `КНД 1125045` не позднее следующего рабочего дня) против **5 рабочих дней** по требованию информации о конкретной сделке вне рамок проверки (**п. 5 ст. 93.1 НК РФ**).
   - **Пообъектная отсечка повторного истребования (п. 5 ст. 93 НК РФ) и вложение МЧД:** реестр `doc_fns_submission_item` учитывает ранее сданные файлы строго по **`artifact_sha256`** (исключая из пересылки только идентичные бинарные артефакты и гарантируя отправку новых ИСФ/УКД к тому же документу), а ко всем электронным документам, подписанным представителем по МЧД `003`, автоматически прикладывает связанную пару `EMCHD_1.xml + .sig`.
   - **Двухпоточная подготовка вложений:** (а) электронные документы (`УПД 5.03`, `УКД 5.02`, `Счёт 5.01`, `ЭТрН`, `PDF/A-3u`) выгружаются из `Vaulter` побайтово в исходном виде `XML + .sig` без распечатки и перекодирования; (б) бумажные сканы нормализуются в `crates/aifina-rs/crates/aifina-render`: перевод в **8-bit grayscale (`256` градаций серого)**, плотность **`150–300 DPI`**, длина имени файла `<= 100` символов и автоматическая нарезка многостраничных PDF/TIFF свыше **`60 МБ`** (Приказ ФНС № ММВ-7-6/535@) на отдельные подписываемые тома.
   - **Генерация XML-описи `ON_DOCNPNO` версии 5.03 и транспортного контейнера:** крейт `aifina-xml-xsd` формирует формализованную XML-опись **`ON_DOCNPNO` версии `5.03` (КНД `1165086`**, схема `ON_DOCNPNO_1_886_00_05_03_xx.xsd` актуального реестра форматов ФНС: введена взамен отменённых форматов № 16@ / № 263@ Приказом ФНС № ЕД-7-26/535@ с учётом актуальных редакций реестра представлений Приказ № ЕД-7-26/691@) с привязкой каждого файла к пункту требования ИФНС и упаковывает опись вместе со вложениями в транспортный ТКС-контейнер **КНД `1184076`** (до `10 ГБ` на контейнер и до `8 ГБ` на файл, Приказ ФНС № ЕА-7-26/1024@, запретивший неформализованные письма с вложениями). Пакет подписывается УКЭП ЕИО либо представителя с МЧД `003` (коды полномочий ЕСНСИ `03, 21, 22`).

### 6.3. Закрытые развилки, риски и формальные инварианты домена

Полный набор формальных проверок и XSD/КС-стендов зафиксирован в [01-formal-accounting-and-tax-invariants.md](../specs/safety/01-formal-accounting-and-tax-invariants.md) и [02-statutory-golden-vectors-and-xsd-ks-harness.md](../specs/safety/02-statutory-golden-vectors-and-xsd-ks-harness.md):

- **`INV-DOC-01 (Exact N 26.11 & Kopeck Conservation)`:** в каждой строке `doc_primary_line` количества и цены хранятся в целых числах масштаба `10^11`, выполняется `net_kopecks + vat_kopecks == gross_kopecks`, а сумма строк по документу строго равна `total_gross_kopecks` с погрешностью **0 копеек**.
- **`INV-DOC-02 (Quarter-Boundary VAT Gate)`:** вычет входного НДС у покупателя в квартале `Q` физически невозможен, если дата фактического принятия ТМЦ на учёт `economic_date` (`ДатаПрин`) принадлежит кварталу `Q + 1`; у продавца начисление НДС 22% при отгрузке всегда фиксируется в квартале физической отгрузки.
- **`INV-DOC-03 (Line 5b & Traceability XSD Compliance)`:** любой исходящий XML `ON_NSCHFDOPPR` 5.03 со статусом `1` при наличии зачтённой предоплаты содержит узлы `СопрДокФХЖ/РеквДокТип[@РеквНаимДок="АСЧФ"]`, графу `14` РНПТ с копейками и проходит 100% валидацию по официальной XSD ФНС в кодировке `windows-1251`.
- **`INV-DOC-04 (No Facsimile on Tax/Primary Docs)`:** попытка рендеринга любого документа, кроме коммерческого `INVOICE`, с режимом `FacsimileAllowed` детерминированно прерывается исключением `RenderSignaturePolicyGuard`.
- **`INV-EDO-01 (Split CAdES & Zero-TTL Active MChD)`:** ни один документ ЮЗЭДО не переходит в статус проведённого без валидного контейнера `CAdES-X Long Type 1` (или `CAdES-A`) и онлайн-подтверждения МЧД `003` в ЦПРР ФНС по 3-кортежу `(mchd_guid, issuer_inn, representative_inn)` с `TTL = 0` на статус `ACTIVE`.
- **`INV-EDO-02 (Lossless Saby/Diadoc Cursor)`:** сдвиг курсора в `doc_edo_sync_cursor` никогда не коммитится раньше успешной записи всех скачанных тел `XML` и `.sig` в `Vaulter` CAS (нулевой риск утраты протухающих через 30 дней ссылок СБИС).
- **`INV-ARC-01 (WORM Legal Hold & Ledger-Safe Crypto-Shredding)`:** ни один артефакт в `Vaulter` с `CURRENT_DATE <= retention_until OR litigation_hold = true` не может быть удалён (`HTTP 423 Locked`), причём за 90 суток до истечения сертификата TSP контейнер автоматически перештамповывается в `CAdES-A`, а уничтожение ключа `K_subject` по ст. 21 152-ФЗ после истечения срока хранения не изменяет ни одного байта в `fin_journal_entry` и `sys_audit_record`.
