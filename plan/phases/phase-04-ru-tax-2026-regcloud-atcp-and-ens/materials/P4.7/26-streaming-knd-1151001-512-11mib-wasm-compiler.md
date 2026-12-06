# P4.7 · Материал #26 — Потоковый WASM-компилятор КНД 1151001 XSD `5.12` (`<= 11 MiB` RAM на 100k СФ), офлайн `libxml2` XSD и `TaxSubmissionPort` с `HumanActorProof`

> **Карточка задачи:** [`P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md`](../../P4.7-tax-submission-port-astral-kontur-and-xsd-declarations.md)
> **Нормативные спеки:** [`v2/02 Universal Tax Engine & Packs`](../../../../specs/v2/02-universal-tax-engine-and-packs.md) · [`aifina-tax.wit`](../../../../examples/wit/aifina-tax.wit) · [`v2/01 Rust ERP SDK`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)

---

## 1. Карта файлов, крейтов и точных пинов

**Reuse First и чистота портов:** `crates/aifina-ports` имеет **`0` зависимостей от `axum`/`sqlx`/`rusqlite`/`tokio`**; `crates/aifina-tax/**` не изменяется; **любой самописный XSD-валидатор запрещён** — используется исключительно тонкая обёртка `<= 200 LOC` над пропатченным `libxml2 2.15.4` в `aifina-parser-sandbox` (+ shadow CI `uppsala = "=0.12.1"`).

| Путь файла | Ответственность |
|---|---|
| `crates/aifina-rs/crates/aifina-ports/src/tax.rs` | Чистый трейт `TaxSubmissionPort`: `prepare_transport_container`, `submit_signed_container(&HumanActorProof)` (`ai_forbidden = true`), `poll_docflow_and_demands`, `request_ens_ion_reconciliation` |
| `packs/ru/wasm/src/declarations/xml_return_compiler.rs` | Реализация WIT ресурса `stream-compiler` (`aifina:tax@1.0.0`) для **КНД 1151001 v5.12** (`windows-1251`, `<= 11 MiB` RAM на 100k СФ) и `compile-return` для `1152017`, `1151006`, `1153008`, `ON_OTTRNDS 5.04` |
| `crates/aifina-rs/crates/aifina-xml-xsd/src/statutory_profiles.rs` | Профильный драйвер `<= 200 LOC` над `libxml2 2.15.4` (+ 5 CVE-патчей, `--with-minimum --with-schemas`, `XML_PARSE_NONET`, 0 `NOENT`/`DTD`, `transcode_cp1251_xml`) в `aifina-parser-sandbox` + shadow `uppsala = "=0.12.1"` |
| `crates/aifina-rs/crates/aifina-render/src/statutory_pdf417.rs` | Генерация машиночитаемых бланков `PDF417` через `Typst =0.15.1` (`PdfStandard::A_2u` + `Ua_1`, `comemo::evict(0)`, `PackagePolicy::deny_all()`, `ignore_system_fonts = true`) |
| `packs/ru/connector/src/tks/mchd_envelope.rs` | Обёртка `<= 250 LOC` (`quick-xml =0.41.0` + `libxml2`) для МЧД ФНС `5.03`/`5.02`, универсальной `003` (`EMCHD_1`) и СФР `2.0` |
| `packs/ru/connector/src/tks/{astral_platform,kontur_extern,standalone_xml_pdf417}_adapter.rs` | 3 асинхронных адаптера ТКС за `OutboxPort` + `EgressPort` (`INV-NO-IO-IN-TX`), горячий failover `Astral -> Kontur` при `5xx`, метрика порога `20 000` юрлиц |
| `packs/ru/connector/src/tks/{submission_orchestrator,demand_504_builder}.rs` | Оркестратор `compile_return -> CEL КС -> XsdValidator -> Streebog-256 -> Outbox`; таймеры `6` р.д. + `5 / 10` р.д., продление `1125045`, дедупликация п. 5 ст. 93 и `ON_OTTRNDS 5.04` |
| `packs/ru/connector/migrations/{pg,sqlite}/0017_ru_tks_submission_outbox_docflow_demands.sql` | `ru_tax_submission_outbox`, `ru_tks_docflow`, `ru_tks_demand`, `ru_tks_demand_item_submission` + Paired `FORCE RLS` / SQLite `STRICT` |
| `crates/aifina-rs/crates/aifina-api/src/routes/tax_returns.rs` | Axum 0.8 + `utoipa 6` OpenAPI 3.1 маршруты (`S03.01 §2.9`) поверх `CommandBus`/`SemanticQuery` |

### 1.1 Бюджет линейной памяти КНД 1151001 на 100 000 счетов-фактур (`<= 11 MiB` vs 683.6 MiB OOM)
Профиль из `image1.png` (Neon, `Wasmtime =51.0.1`, лимит `StoreLimits: 64.0 MiB`):
| Компонент памяти `packs/ru.wasm` | Потоковый `stream-compiler` (1 000–2 000 СФ/чанк) | Монолитная JSON DOM-сборка (ЗАПРЕЩЕНА) |
|---|---|---|
| Код WASM + Стек (`max_wasm_stack = 2 MiB`) | `3.00 MiB` | `3.00 MiB` |
| Заголовок + агрегаты `tax_entry_tag` (Разделы 1–7) | `0.50 MiB` | `0.50 MiB` |
| Входной чанк `push-chunk` (`1 000` СФ default / `<= 2 000` max) | `0.49 – 0.98 MiB` | `~420.0 MiB` (весь JSON массив 100k СФ) |
| Переиспользуемый выходной буфер `windows-1251` XML | `2.00 MiB` (сброс на каждый чанк) | `~260.1 MiB` (весь DOM/строка XML) |
| Скретч + 3 инкрементальных `Sha256` + аккумуляторы КС | `4.00 MiB` | — |
| **ИТОГО ПИКОВОЙ RAM** | **`9.99 – 10.48 MiB` (`<= 11 MiB`, запас `6.1×` до 64 MiB)** | **`683.6 MiB` (OOM Trap!)** |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1 Потоковый ресурс `stream-compiler` КНД 1151001 v5.12 (`packs/ru/wasm/src/declarations/xml_return_compiler.rs`)
Реализует `interface streaming { resource stream-compiler }` строго по `plan/examples/wit/aifina-tax.wit`:
- `open` (`constructor(form_code, format_version, period, header_jcs, boxes)`) →
- чанкованный `push-chunk(section_code, chunk_jcs)` (хост подаёт чанки по **`1 000`** счетов-фактур, жёсткий потолок ресурса `MAX_CHUNK_ROWS = 2_000`) →
- `finish()` (закрывает XML, проверяет межканальные суммы Раздел 3 vs Раздел 8/9, возвращает финальные байты и контрольные суммы).

```rust
#![forbid(unsafe_code)]

use crate::math::{format_n19_2_minor, format_whole_rubles_half_up, parse_i64_str};
use sha2::{Digest, Sha256};
use serde::Deserialize;

pub const DEFAULT_HOST_CHUNK_ROWS: usize = 1_000;
pub const MAX_CHUNK_ROWS: usize = 2_000;          // жёсткий лимит из aifina-tax.wit
pub const REUSABLE_XML_BUF_CAP: usize = 2 * 1024 * 1024; // 2.00 MiB переиспользуемый буфер CP1251

#[derive(Debug, Deserialize)]
pub struct Knd1151001Header {
    pub inn: String,
    pub kpp: Option<String>,
    pub ifns_code: String,
    pub oktmo: String,
    pub tax_period_code: String,     // "21" Q1, "22" Q2, "23" Q3, "24" Q4
    pub report_year: u16,
    pub correction_number: u16,
    pub file_id_main: String,        // NO_NDS_...
    pub file_id_sec8: String,        // NO_NDS.8_... / NO_NDS.81_...
    pub file_id_sec9: String,        // NO_NDS.9_... / NO_NDS.91_...
    pub carry_over_sec8_unchanged: bool, // ПризнСвед = 1 для неизменившихся разделов при уточнёнке
    pub carry_over_sec9_unchanged: bool,
}

#[derive(Debug, Deserialize)]
pub struct BookInvoiceChunkRow {
    pub row_num: u32,
    pub op_code: String,                        // КВО 01..61
    pub invoice_num: String,
    pub invoice_date: String,                   // DD.MM.YYYY
    pub col_7a_shipment_sf_ref: Option<String>, // графа 7а Книги покупок ПП № 26
    pub col_11a_advance_sf_ref: Option<String>, // графа 11а Книги продаж ПП № 26 (строка 5б)
    pub counterparty_inn: String,
    pub counterparty_kpp: Option<String>,
    pub currency_okv: String,                   // "643"
    pub gross_total_minor: String,
    pub base_22_minor: String,
    pub vat_22_minor: String,
    pub base_10_minor: String,
    pub vat_10_minor: String,
    pub base_7_minor: String,
    pub vat_7_minor: String,
    pub base_5_minor: String,
    pub vat_5_minor: String,
    pub col_14a_pre2026_base_minor: String,     // графа 14а ПП № 26
    pub col_17a_pre2026_vat20_minor: String,    // графа 17а ПП № 26
}

pub struct Knd1151001StreamCompiler {
    header: Knd1151001Header,
    buf_cp1251: Vec<u8>,
    hash_main: Sha256,
    hash_sec8: Sha256,
    hash_sec9: Sha256,
    sec3_expected_out_vat_minor: i64,
    sec3_expected_deduct_vat_minor: i64,
    sec8_acc_deduct_vat_minor: i64,
    sec9_acc_out_vat_minor: i64,
    sec8_opened: bool,
    sec9_opened: bool,
    finished: bool,
}

impl Knd1151001StreamCompiler {
    pub fn open(
        form_code: &str,
        format_version: &str,
        header_jcs: &str,
        boxes: &[(String, i64)],
    ) -> Result<Self, (String, String, String)> {
        if form_code != "KND_1151001" || format_version != "5.12" {
            return Err((
                "aifina.tax.unsupported_form_version".into(),
                format!("expected KND_1151001 v5.12, got {form_code} v{format_version}"),
                "Установите актуальный пакет packs/ru версии 5.12".into(),
            ));
        }
        let header: Knd1151001Header = serde_json::from_str(header_jcs)
            .map_err(|e| ("aifina.tax.invalid_header_jcs".into(), e.to_string(), "Проверьте header-jcs".into()))?;
        let sec3_out = boxes.iter().find(|(k, _)| k == "RU:VAT:S3:OUT_TOTAL").map(|(_, v)| *v).unwrap_or(0);
        let sec3_ded = boxes.iter().find(|(k, _)| k == "RU:VAT:S3:DED_TOTAL").map(|(_, v)| *v).unwrap_or(0);

        Ok(Self {
            header,
            buf_cp1251: Vec::with_capacity(REUSABLE_XML_BUF_CAP),
            hash_main: Sha256::new(),
            hash_sec8: Sha256::new(),
            hash_sec9: Sha256::new(),
            sec3_expected_out_vat_minor: sec3_out,
            sec3_expected_deduct_vat_minor: sec3_ded,
            sec8_acc_deduct_vat_minor: 0,
            sec9_acc_out_vat_minor: 0,
            sec8_opened: false,
            sec9_opened: false,
            finished: false,
        })
    }

    /// Потоковая обработка чанка SECTION_8 (NO_NDS.8) или SECTION_9 (NO_NDS.9) с возвратом готовых CP1251 байт.
    pub fn push_chunk(
        &mut self,
        section_code: &str,
        chunk_jcs: &str,
    ) -> Result<Vec<u8>, (String, String, String)> {
        if self.finished {
            return Err(("aifina.tax.stream_already_finished".into(), "stream closed".into(), "Создайте новый stream-compiler".into()));
        }
        let rows: Vec<BookInvoiceChunkRow> = serde_json::from_str(chunk_jcs)
            .map_err(|e| ("aifina.tax.invalid_chunk_jcs".into(), e.to_string(), "Проверьте JSON чанка".into()))?;
        if rows.len() > MAX_CHUNK_ROWS {
            return Err((
                "aifina.tax.stream_chunk_too_large".into(),
                format!("chunk size {} exceeds MAX_CHUNK_ROWS ({MAX_CHUNK_ROWS})", rows.len()),
                "Уменьшите размер чанка хоста до 1 000..2 000 строк".into(),
            ));
        }
        self.buf_cp1251.clear(); // переиспользование единого буфера без роста heap!

        match section_code {
            "SECTION_8" => {
                if !self.sec8_opened {
                    encode_cp1251_strict(
                        &format!(
                            "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\n<Файл ИдФайл=\"{}\" ВерсФорм=\"5.12\"><Документ КНД=\"1151001\"><КнигаПокуп ПризнСвед=\"{}\">",
                            xml_escape(&self.header.file_id_sec8),
                            u8::from(self.header.carry_over_sec8_unchanged)
                        ),
                        &mut self.buf_cp1251,
                    )?;
                    self.sec8_opened = true;
                }
                for r in &rows {
                    let vat = parse_i64_str(&r.vat_22_minor).unwrap_or(0)
                        + parse_i64_str(&r.vat_10_minor).unwrap_or(0);
                    let gross = parse_i64_str(&r.gross_total_minor).unwrap_or(0);
                    self.sec8_acc_deduct_vat_minor += vat;
                    let col7a = r.col_7a_shipment_sf_ref.as_deref()
                        .map(|v| format!(" СведСчФОтгр=\"{}\"", xml_escape(v)))
                        .unwrap_or_default();
                    let line = format!(
                        "<КнПокСтр НомерПор=\"{}\" КодВидОпер=\"{}\" НомСчФПрод=\"{}\" ДатаСчФПрод=\"{}\" СтоимПокупВ=\"{}\" СумНДСВыч=\"{}\"{}/>",
                        r.row_num, xml_escape(&r.op_code), xml_escape(&r.invoice_num),
                        xml_escape(&r.invoice_date), format_n19_2_minor(gross), format_n19_2_minor(vat), col7a
                    );
                    encode_cp1251_strict(&line, &mut self.buf_cp1251)?;
                }
                self.hash_sec8.update(&self.buf_cp1251);
            }
            "SECTION_9" => {
                if !self.sec9_opened {
                    encode_cp1251_strict(
                        &format!(
                            "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\n<Файл ИдФайл=\"{}\" ВерсФорм=\"5.12\"><Документ КНД=\"1151001\"><КнигаПрод ПризнСвед=\"{}\">",
                            xml_escape(&self.header.file_id_sec9),
                            u8::from(self.header.carry_over_sec9_unchanged)
                        ),
                        &mut self.buf_cp1251,
                    )?;
                    self.sec9_opened = true;
                }
                for r in &rows {
                    let vat22 = parse_i64_str(&r.vat_22_minor).unwrap_or(0);
                    let vat10 = parse_i64_str(&r.vat_10_minor).unwrap_or(0);
                    let vat7  = parse_i64_str(&r.vat_7_minor).unwrap_or(0);
                    let vat5  = parse_i64_str(&r.vat_5_minor).unwrap_or(0);
                    let vat20 = parse_i64_str(&r.col_17a_pre2026_vat20_minor).unwrap_or(0);
                    self.sec9_acc_out_vat_minor += vat22 + vat10 + vat7 + vat5 + vat20;
                    let col11a = r.col_11a_advance_sf_ref.as_deref()
                        .map(|v| format!(" СведАвансСчФ=\"{}\"", xml_escape(v)))
                        .unwrap_or_default();
                    let line = format!(
                        "<КнПродСтр НомерПор=\"{}\" КодВидОпер=\"{}\" НомСчФПрод=\"{}\" ДатаСчФПрод=\"{}\" СтоимПродСФ22=\"{}\" СумНДССФ22=\"{}\" СтоимПродСФ7=\"{}\" СумНДССФ7=\"{}\" СтоимПродСФ5=\"{}\" СумНДССФ5=\"{}\" СтПродБезНДС20=\"{}\" СумНДС20=\"{}\"{}/>",
                        r.row_num, xml_escape(&r.op_code), xml_escape(&r.invoice_num), xml_escape(&r.invoice_date),
                        format_n19_2_minor(parse_i64_str(&r.base_22_minor).unwrap_or(0)), format_n19_2_minor(vat22),
                        format_n19_2_minor(parse_i64_str(&r.base_7_minor).unwrap_or(0)),  format_n19_2_minor(vat7),
                        format_n19_2_minor(parse_i64_str(&r.base_5_minor).unwrap_or(0)),  format_n19_2_minor(vat5),
                        format_n19_2_minor(parse_i64_str(&r.col_14a_pre2026_base_minor).unwrap_or(0)),
                        format_n19_2_minor(vat20), col11a
                    );
                    encode_cp1251_strict(&line, &mut self.buf_cp1251)?;
                }
                self.hash_sec9.update(&self.buf_cp1251);
            }
            other => {
                return Err(("aifina.tax.unknown_section".into(), other.to_owned(), "Ожидается SECTION_8 или SECTION_9".into()));
            }
        }
        Ok(self.buf_cp1251.clone())
    }

    /// Финализация XML + межканальная сверка Раздел 3 <-> Книги покупок/продаж (допуск <= 50 коп. округления ст. 52).
    pub fn finish(&mut self) -> Result<Vec<u8>, (String, String, String)> {
        if self.finished {
            return Err(("aifina.tax.stream_already_finished".into(), "already finished".into(), "".into()));
        }
        self.finished = true;
        if (self.sec9_acc_out_vat_minor - self.sec3_expected_out_vat_minor).abs() > 50
            || (self.sec8_acc_deduct_vat_minor - self.sec3_expected_deduct_vat_minor).abs() > 50
        {
            return Err((
                "aifina.tax.ks_critical_refusal".into(),
                "Section 3 totals diverge from Section 8/9 books beyond Art. 52 rounding tolerance".into(),
                "Пересоберите книги покупок/продаж и проверьте расхождения КС перед подписанием".into(),
            ));
        }
        self.buf_cp1251.clear();
        let closing = format!(
            "</КнигаПокуп></Документ></Файл>\n<!-- MAIN_OUT_RUB={} MAIN_DED_RUB={} -->",
            format_whole_rubles_half_up(self.sec3_expected_out_vat_minor),
            format_whole_rubles_half_up(self.sec3_expected_deduct_vat_minor),
        );
        encode_cp1251_strict(&closing, &mut self.buf_cp1251)?;
        Ok(self.buf_cp1251.clone())
    }
}

/// Fail-closed транскодирование UTF-8 -> windows-1251 (запрещены непредставимые символы/эмодзи).
fn encode_cp1251_strict(s: &str, out: &mut Vec<u8>) -> Result<(), (String, String, String)> {
    for ch in s.chars() {
        let byte = match ch as u32 {
            0x00..=0x7F => ch as u8,
            0x0410..=0x044F => (ch as u32 - 0x0410 + 0xC0) as u8, // А..я
            0x0401 => 0xA8, // Ё
            0x0451 => 0xB8, // ё
            0x2116 => 0xB9, // №
            0x00AB => 0xAB, // «
            0x00BB => 0xBB, // »
            0x2013 => 0x96, // –
            0x2014 => 0x97, // —
            _ => {
                return Err((
                    "aifina.tax.xml_cp1251_unrepresentable_char".into(),
                    format!("character U+{:04X} cannot be encoded in windows-1251", ch as u32),
                    "Удалите неподдерживаемые символы из реквизитов первичного документа".into(),
                ));
            }
        };
        out.push(byte);
    }
    Ok(())
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}
```

### 2.2 Контракт `TaxSubmissionPort` (`crates/aifina-ports/src/tax.rs`) с `HumanActorProof`
```rust
#![forbid(unsafe_code)]
// 0 axum, 0 sqlx, 0 rusqlite, 0 tokio!

use aifina_core::{BoxFuture, HumanActorProof, ProblemDetails};

pub trait TaxSubmissionPort: Send + Sync {
    /// Возвращает открытый XSD-валидированный XML, метаданные ТКС v7.3 и дайджест ГОСТ Streebog-256.
    fn prepare_transport_container(
        &self,
        req: PrepareContainerRequest,
    ) -> BoxFuture<'_, Result<PreparedTransportContainer, ProblemDetails>>;

    /// Требует криптографически подтверждённый `&HumanActorProof` и capability `tax.return.submit`
    /// (`ai_forbidden = true` в `aifina-authz` PDP). В Cloud SaaS сервер НИКОГДА не принимает privateKey/pfx.
    fn submit_signed_container(
        &self,
        req: SubmitContainerRequest,
        proof: &HumanActorProof,
    ) -> BoxFuture<'_, Result<SubmissionReceipt, ProblemDetails>>;

    fn poll_docflow_and_demands(
        &self,
        req: PollDocflowRequest,
    ) -> BoxFuture<'_, Result<Vec<DocflowEvent>, ProblemDetails>>;

    fn request_ens_ion_reconciliation(
        &self,
        req: EnsIonRequest,
    ) -> BoxFuture<'_, Result<IonRequestReceipt, ProblemDetails>>;
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1 Реестр кодов ошибок RFC 9457
| Код ошибки | HTTP | Условие | `hint` |
|---|---|---|---|
| `aifina.auth.ai_execution_forbidden` | 403 | Вызов `submit_signed_container` / `POST /api/v1/tax/returns/{id}/submit` от `ActorKind::AiAgent` или без `HumanActorProof` | Отправка деклараций в ФНС требует физического подтверждения и УКЭП человека |
| `aifina.validation.invalid_payload` | 400 | Передача `privateKeyPem` / `pfxBytes` в API (нарушение периметра ПП РФ № 313, Письмо ФСБ № С-2133) | Подписание выполняется исключительно на клиентском СКЗИ или в HSM спецоператора |
| `aifina.tax.ks_critical_refusal` | 422 | `cel_critical_refusal_count > 0` при переходе в `READY_FOR_SIGN` (плюс SQL `CHECK`) | Устраните критические расхождения контрольных соотношений из `tax_control_finding` |
| `aifina.tax.xsd_validation_failed` | 422 | `libxml2` в `aifina-parser-sandbox` отклонил XML (`<!DOCTYPE` XXE, UTF-8 вместо `windows-1251`, битый `@ИдФайл`, 19-значный КБК) | Проверьте диагностику XSD `5.12` / `ON_OTTRNDS 5.04` и кодировку `windows-1251` |
| `aifina.tax.xml_cp1251_unrepresentable_char` | 422 | Символ вне таблицы `windows-1251` в реквизитах счёта-фактуры | Замените неподдерживаемые Unicode-символы в наименовании/номере документа |

### 3.2 Таймеры требований, CVE-защита и Failover
- **CVE-защита `libxml2 2.15.4`:** 5 CVE-патчей (`CVE-2026-137067/137072/137073/137075/137082`), флаги сборки `--with-minimum --with-schemas` (без `--without-ftp`), `XML_PARSE_NONET`, строгий запрет `XML_PARSE_NOENT`, `XML_PARSE_DTDLOAD`, `<!DOCTYPE`, исполнение строго в `aifina-parser-sandbox` (`bwrap --unshare-net` / Seatbelt / AppContainer) + 14-строчный `transcode_cp1251_xml` (замена 13 байт `windows-1251"` → `UTF-8"       ` с сохранением смещений байтов).
- **Таймеры Требований ФНС (`demand_504_builder.rs`):** `6` р.д. на квитанцию о приёме (п. 5.1 ст. 23 НК РФ, эскалации за `48ч`/`24ч`, защита от блокировки счёта ст. 76); срок ответа **`5` р.д.** (ст. 88 п. 3 / ст. 93.1 п. 5) либо **`10` р.д.** (ст. 93 п. 3), плюс `КНД 1125045` продление и дедупликация ранее поданных документов `(org_id, fns_authority_code, artifact_sha256)` по п. 5 ст. 93 НК РФ.
- **Outbox Failover (`INV-NO-IO-IN-TX`):** `AstralPlatformAdapter` (Primary) → горячий failover на `KonturExternAdapter` (REST v1.1 + `urn:docflow:fns534-ion`) при `5xx`/circuit-breaker → `StandaloneXmlPdf417Adapter` (автономный XML + Typst `PDF417` с `Legal Hold >= 6 лет`).

---

## 4. Матрица верификации и тестов

| Тест-функция | Входные данные | Ожидаемый ассерт |
|---|---|---|
| `t12_xml_stream_invariance_100k_11mib` | `100 000` счетов-фактур, прогон `stream-compiler` чанками `100`, `1 000`, `2 000`, `5 000` (отказ `>2000`) | Побайтово идентичные `SHA-256` для `100`/`1000`/`2000`; пиковая линейная память Wasmtime **`<= 11 MiB`** (профиль `~10.48 MiB`); чанк `5 000` -> `aifina.tax.stream_chunk_too_large` |
| `e2e_11_xsd512_tks_and_demand504::e2e_11_vat_512_failover_and_demand_504` | Сальдо `68.02 = 3_000_040` коп.; `503` на Astral; входящее Требование `1165050` код `4(а)` | Раздел 1/3 `30 000 ₽` + `40` коп. на `91.01`; 9 полей провенанса в `tax_return_snapshot`; офлайн `libxml2` + shadow `uppsala` pass; failover на Kontur + ПДО в `FileCustodyPort`; расчёт `6 + 5 / 10` р.д., `ON_OTTRNDS 5.04` XSD pass; валидный `PDF417` |
| `tks_security_negative::pp313_ai_forbidden_xxe_and_ks_check` | `ActorKind::AiAgent`, `privateKeyPem`, `cel_critical_refusal_count=1`, `<!DOCTYPE` XXE, UTF-8 вместо CP1251, 19-значный КБК | `403 ai_execution_forbidden`, `400 invalid_payload`, `422 ks_critical_refusal`, fail-closed `aifina-parser-sandbox` |
| `rls_mutation_suite` | `M01..M14` на `ru_tax_submission_outbox`, `ru_tks_*` | `14/14` мутантов убиты |

### Команды приёмки
```bash
test ! -e crates/aifina-rs/crates/aifina-xml-xsd/src/xsd_offline_validator.rs
! rg -n '^(axum|sqlx|rusqlite|tokio)\s*=' crates/aifina-rs/crates/aifina-ports/Cargo.toml
cargo build --manifest-path packs/ru/wasm/Cargo.toml --target wasm32-wasip2 --release
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-xml-xsd -p aifina-parser-sandbox -p aifina-render
cargo run --manifest-path crates/aifina-rs/Cargo.toml -p aifina-ci -- zero-skip --packages aifina-pack-ru-connector,aifina-api
cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-store-pg --test rls_mutation_suite -- ru_tax_submission_outbox ru_tks_
```
