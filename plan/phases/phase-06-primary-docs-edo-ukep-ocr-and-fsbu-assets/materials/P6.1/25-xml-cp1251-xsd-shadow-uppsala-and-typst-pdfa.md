# P6.1 · Материал #25 — Транскодер `CP1251 -> UTF-8`, обёртка `aifina-xml-xsd`, shadow CI `uppsala =0.12.1` и `Typst 0.15.1` (`PDF/A-2u/3u` + `lopdf` XMP + `veraPDF`)

> **Карточка задачи:** [`P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md`](../../P6.1-primary-docs-upd503-5b-ukd502-etrn-and-typst-forms.md)  
> **Нормативные спеки:** [`specs/v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/06`](../../../../specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) (§3.1, §3.3) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Архитектурный закон:** `0` `f32`/`f64`, `0` `.unwrap()`/`.expect()`, `ignore_system_fonts = true`, `comemo::evict(0)` после каждого документа, `libxml2_ffi.rs <= 200 LOC`, `xmp_pdfa3_lopdf.rs <= 150 LOC`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Соответствие `§2 Locked Write Set` карточки `P6.1`
| Файл | Назначение | Жёсткий бюджет / пин |
|---|---|---|
| `crates/aifina-rs/crates/aifina-xml-xsd/src/transcode.rs` | 14-строчный детерминированный `transcode_cp1251_xml` (с сохранением `byte offset 0` корневого элемента) | `encoding_rs = "0.8"`; fail-closed на битом байте `0x98` |
| `crates/aifina-rs/crates/aifina-xml-xsd/src/lib.rs` | Тонкая обёртка `<= 200 LOC` над `libxml2 2.15.4` (+5 CVE-патчей) через `aifina-parser-sandbox` | `XML_PARSE_NONET \| XML_PARSE_NOBLANKS \| XML_PARSE_COMPACT`; 0 `NOENT`/`DTDLOAD` |
| `crates/aifina-rs/crates/aifina-xml-xsd/tests/xsd_shadow_uppsala.rs` | CI shadow diff-тест `libxml2` vs `uppsala = "=0.12.1"` на FNS XSD (УПД `5.03`, УКД `5.02`, Счёт `5.01`, ЭТрН, НДС `5.12`) | Feature `ci-shadow-uppsala`; `set_lenient(true)` |
| `packs/ru/connector/src/upd_503_ukd_502.rs` | Сериализатор УПД `5.03` (строка `5б` `АСЧФ`), УКД `5.02/5.01`, Счёта `5.01` (`ST00012`), ЭТрН `Т1–Т6`, `OutboundHardGate` против `551@/552@` | `quick-xml = "0.41.0"` (RUSTSEC-2026-0194), `encoding_rs = "0.8"` |
| `crates/aifina-rs/crates/aifina-render/src/primary_forms_pdfa.rs` | Герметичный `AifinaTypstWorld` (`Typst =0.15.1`, `PdfStandard::A_2u`/`A_3u` + `Ua_1`, `comemo::evict(0)`, `RenderSignaturePolicyGuard`) | `typst = "=0.15.1"`, `typst-pdf = "=0.15.1"`, `comemo = "0.4"` |
| `crates/aifina-rs/crates/aifina-render/src/xmp_pdfa3_lopdf.rs` | Детерминированный XMP-патчер `PDF/A-3u` (обход Typst Issue `#5667`) + проверка `veraPDF` | `lopdf = "0.35"`; **строго `<= 150 LOC`** (~100 LOC) |

### 1.2. Зафиксированные зависимости (`Cargo.toml`)
```toml
# crates/aifina-rs/crates/aifina-render/Cargo.toml
[dependencies]
aifina-core     = { workspace = true }
aifina-ports    = { workspace = true }
typst           = { workspace = true } # =0.15.1
typst-pdf       = { workspace = true } # =0.15.1
comemo          = { workspace = true } # 0.4
lopdf           = { workspace = true } # 0.35
qrcode          = { workspace = true } # 0.14 (svg)
blake3          = { workspace = true } # 1.5
jiff            = { workspace = true } # 0.2 (0 chrono!)
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. 14-строчный детерминированный `transcode_cp1251_xml` (`aifina-xml-xsd/src/transcode.rs`)
ФНС поставляет УПД `5.03`, УКД `5.02`, Счёт `5.01`, НДС `5.12`, БФО `5.11` в `windows-1251` без BOM, тогда как `uppsala =0.12.1` декодирует только UTF-8/UTF-16, а `libxml2` собран с `--without-iconv --without-icu`. Простая замена `windows-1251` (12 байт) на `UTF-8` (5 байт) сдвигает байтовый offset корня на `-7` байт. Замена на `UTF-8` + `7` пробелов перед `?>` (валидно по XML 1.0 rule `[23] XMLDecl`) сохраняет **byte offset 0** корневого тега `<Файл` и точные номера строк/колонок в ошибках XSD; `decode_without_bom_handling_and_without_replacement` работает fail-closed и отвергает невалидный байт CP1251 `0x98`:

```rust
// crates/aifina-rs/crates/aifina-xml-xsd/src/transcode.rs
use std::borrow::Cow;
use encoding_rs::WINDOWS_1251;

/// Декодирует windows-1251 XML в UTF-8, сохраняя byte offset 0 корневого элемента.
/// Fail-closed на не-ASCII байтах в прологе <?xml ... ?> и на невалидном байте CP1251 0x98.
pub fn transcode_cp1251_xml(raw: &[u8]) -> Result<Cow<'_, [u8]>, &'static str> {
    let body = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw);
    let head = &body[..body.len().min(256)];
    if head.starts_with(b"<?xml") {
        let end = head.windows(2).position(|w| w == b"?>").ok_or("unclosed_xml_decl")?;
        if !head[..end + 2].is_ascii() { return Err("non_ascii_xml_decl"); }
        if let Some(e) = head[..end].windows(8).position(|w| w.eq_ignore_ascii_case(b"encoding")) {
            let q = head[e..end].iter().position(|&b| b == b'"' || b == b'\'').ok_or("bad_encoding")? + e;
            let q2 = head[q + 1..end].iter().position(|&b| b == head[q]).ok_or("unclosed_quote")? + q + 1;
            let enc = &head[q + 1..q2];
            if enc.eq_ignore_ascii_case(b"windows-1251") || enc.eq_ignore_ascii_case(b"cp1251") || enc.eq_ignore_ascii_case(b"x-cp1251") {
                let text = WINDOWS_1251.decode_without_bom_handling_and_without_replacement(body).ok_or("invalid_cp1251_byte")?;
                let pad = " ".repeat(enc.len().saturating_sub(5));
                return Ok(Cow::Owned(format!("{}UTF-8{}{}{}", &text[..q + 1], &text[q2..end], pad, &text[end..]).into_bytes()));
            } else if !enc.eq_ignore_ascii_case(b"utf-8") && !enc.eq_ignore_ascii_case(b"utf8") {
                return Err("unsupported_xml_encoding");
            }
        }
    }
    std::str::from_utf8(body).map(|_| Cow::Borrowed(body)).map_err(|_| "invalid_utf8")
}
```

### 2.2. Shadow CI дифф-раннер `libxml2 2.15.4` vs `uppsala =0.12.1` (`xsd_shadow_uppsala.rs`)
```rust
// crates/aifina-rs/crates/aifina-xml-xsd/tests/xsd_shadow_uppsala.rs
#![cfg(feature = "ci-shadow-uppsala")]

use std::path::Path;
use aifina_ports::xsd::XsdValidator as XsdValidatorPort;
use aifina_xml_xsd::transcode::transcode_cp1251_xml;

pub struct ShadowDiffOutcome {
    pub schema_id: String,
    pub libxml2_valid: bool,
    pub uppsala_valid: bool,
    pub matched: bool,
    pub uppsala_errors: Vec<String>,
}

pub fn run_shadow_diff(
    libxml2_validator: &dyn XsdValidatorPort,
    schema_id: &str,
    schema_root: &Path,
    schema_entry_xml: &[u8],
    raw_xml: &[u8],
) -> Result<ShadowDiffOutcome, String> {
    let lib_report = libxml2_validator
        .validate(raw_xml, schema_id)
        .map_err(|e| format!("libxml2 transport failure: {e:?}"))?;

    // Транскодирование CP1251 -> UTF-8 обязательно до входа в uppsala (и для схемы, и для документа)
    let schema_utf8 = transcode_cp1251_xml(schema_entry_xml)
        .map_err(|e| format!("schema transcode error: {e}"))?;
    let doc_utf8 = transcode_cp1251_xml(raw_xml)
        .map_err(|e| format!("doc transcode error: {e}"))?;

    let schema_str = std::str::from_utf8(&schema_utf8).map_err(|e| e.to_string())?;
    let doc_str = std::str::from_utf8(&doc_utf8).map_err(|e| e.to_string())?;

    // Корень base_path обязателен для многофайловых xs:include (защита F-10 в composition.rs)
    let mut uppsala_validator = uppsala::xsd::XsdValidator::from_schema_with_base_path(
        schema_str,
        schema_root,
    )
    .map_err(|e| format!("uppsala schema compile failed: {e:?}"))?;

    // ADR 0012 / specs/v2/06 §3.3: set_lenient(true) выравнивает xs:anyURI с libxml2
    // без ослабления xs:pattern и totalDigits/fractionDigits.
    uppsala_validator.set_lenient(true);

    let parsed = uppsala::parse(doc_str).map_err(|e| format!("uppsala xml parse: {e:?}"))?;
    let errors = uppsala_validator.validate(&parsed);
    let uppsala_valid = errors.is_empty();

    Ok(ShadowDiffOutcome {
        schema_id: schema_id.to_owned(),
        libxml2_valid: lib_report.valid,
        uppsala_valid,
        matched: lib_report.valid == uppsala_valid,
        uppsala_errors: errors.into_iter().map(|e| format!("{e:?}")).collect(),
    })
}
```

### 2.3. Герметичный рендер `Typst 0.15.1` (`PDF/A-2u` / `PDF/A-3u` + `Ua_1` + `comemo::evict(0)`) и `RenderSignaturePolicyGuard`
```rust
// crates/aifina-rs/crates/aifina-render/src/primary_forms_pdfa.rs
use aifina_core::Failure;
use typst_pdf::{PdfOptions, PdfStandard, PdfStandards};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimaryFormKind {
    Invoice501,
    Upd503,
    Ukd502,
    Torg12,
    Act,
    CashKo1,
    CashKo2,
    AdvanceReportAo1,
    Etrn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureStampMode {
    BlankWetSignatureLine,
    BlueEsigStamp,                 // Серийный номер сертификата + время TSP + 36-симв. GUID МЧД 003
    FacsimileAllowedOnlyNonTax,    // Разрешено ИСКЛЮЧИТЕЛЬНО для Invoice501 (INV-DOC-04)!
}

pub fn enforce_signature_policy(
    kind: PrimaryFormKind,
    mode: SignatureStampMode,
) -> Result<(), Failure> {
    if mode == SignatureStampMode::FacsimileAllowedOnlyNonTax && kind != PrimaryFormKind::Invoice501 {
        return Err(Failure::forbidden(
            "aifina.render.facsimile_forbidden_on_statutory_doc",
            "Факсимиле запрещено на первичных и налоговых документах (ст. 9 402-ФЗ, ст. 169 НК РФ).",
            Some("Используйте BlankWetSignatureLine или BlueEsigStamp (визуализация УКЭП)."),
        ));
    }
    Ok(())
}

pub fn build_pdf_options(kind: PrimaryFormKind, fixed_timestamp: typst_pdf::Timestamp) -> Result<PdfOptions<'static>, Failure> {
    let list: &[PdfStandard] = match kind {
        PrimaryFormKind::Upd503 | PrimaryFormKind::Ukd502 => &[PdfStandard::A_3u, PdfStandard::Ua_1],
        _ => &[PdfStandard::A_2u, PdfStandard::Ua_1],
    };
    let standards = PdfStandards::new(list).map_err(|e| {
        Failure::internal("aifina.render.pdf_standard_init", &format!("PdfStandards: {e}"))
    })?;
    Ok(PdfOptions {
        standards,
        timestamp: Some(fixed_timestamp), // Побайтовый детерминизм BLAKE3
        ..PdfOptions::default()
    })
}

/// Вызов строго после каждого скомпилированного документа:
/// 1) предотвращает линейную утечку RAM в глобальном кэше memoization Typst;
/// 2) гарантирует независимость повторных рендеров.
pub fn evict_typst_memo_cache() {
    comemo::evict(0);
}
```
Обязательные параметры `AifinaTypstWorld`:
- `ignore_system_fonts: true` (шрифты берутся строго из детерминированного бандла `packs/ru/atcp`, 0 системных шрифтов ОС).
- `PackagePolicy::deny_all()` (0 сетевых загрузок пакетов Typst).
- Сегментация больших табличных документов: при `lines.len() > 1_500` документ разбивается на тома по `1 500` строк с `comemo::evict(0)` между томами.

### 2.4. Детерминированный XMP-патчер `PDF/A-3u` (`xmp_pdfa3_lopdf.rs`, `<= 150 LOC`, обход Typst Issue `#5667`)
```rust
// crates/aifina-rs/crates/aifina-render/src/xmp_pdfa3_lopdf.rs (<= 150 LOC)
use aifina_core::Failure;
use lopdf::{Dictionary, Document, Object, Stream};

/// Патчит XMP-метаданные PDF/A-3u (pdfaid:part=3, pdfaid:conformance=U, pdfaExtension schema
/// для AFRelationship=Source) после генерации Typst 0.15.1, сохраняя побайтовый детерминизм.
pub fn patch_pdfa3u_xmp(pdf_bytes: &[u8], doc_title: &str, embedded_xml_name: &str) -> Result<Vec<u8>, Failure> {
    let mut doc = Document::load_mem(pdf_bytes).map_err(|e| {
        Failure::internal("aifina.render.lopdf_load", &format!("lopdf load_mem: {e}"))
    })?;

    let xmp_xml = build_canonical_pdfa3u_xmp(doc_title, embedded_xml_name);
    let mut meta_dict = Dictionary::new();
    meta_dict.set("Type", Object::Name(b"Metadata".to_vec()));
    meta_dict.set("Subtype", Object::Name(b"XML".to_vec()));
    let meta_stream = Stream::new(meta_dict, xmp_xml.into_bytes());
    let meta_id = doc.add_object(Object::Stream(meta_stream));

    let catalog_id = doc
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .map_err(|e| Failure::internal("aifina.render.lopdf_catalog", &format!("no Root: {e}")))?;

    let catalog = doc
        .get_object_mut(catalog_id)
        .and_then(Object::as_dict_mut)
        .map_err(|e| Failure::internal("aifina.render.lopdf_catalog_dict", &format!("Root dict: {e}")))?;
    catalog.set("Metadata", Object::Reference(meta_id));

    // Проставляем /AFRelationship /Source на каждый Filespec вложения
    for object in doc.objects.values_mut() {
        if let Object::Dictionary(d) = object {
            let is_filespec = d
                .get(b"Type")
                .ok()
                .and_then(|o| o.as_name().ok())
                .is_some_and(|n| n == b"Filespec");
            if is_filespec && !d.has(b"AFRelationship") {
                d.set("AFRelationship", Object::Name(b"Source".to_vec()));
            }
        }
    }

    let mut out = Vec::with_capacity(pdf_bytes.len() + 2048);
    doc.save_to(&mut out).map_err(|e| {
        Failure::internal("aifina.render.lopdf_save", &format!("lopdf save_to: {e}"))
    })?;
    Ok(out)
}

fn build_canonical_pdfa3u_xmp(title: &str, xml_name: &str) -> String {
    let esc_title = title.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let esc_name = xml_name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        concat!(
            "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>",
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">",
            "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">",
            "<rdf:Description rdf:about=\"\" ",
            "xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\" ",
            "xmlns:dc=\"http://purl.org/dc/elements/1.1/\" ",
            "xmlns:pdfaExtension=\"http://www.aiim.org/pdfa/ns/extension/\" ",
            "xmlns:pdfaSchema=\"http://www.aiim.org/pdfa/ns/schema#\" ",
            "xmlns:pdfaProperty=\"http://www.aiim.org/pdfa/ns/property#\">",
            "<pdfaid:part>3</pdfaid:part><pdfaid:conformance>U</pdfaid:conformance>",
            "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{title}</rdf:li></rdf:Alt></dc:title>",
            "<dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">Embedded FNS XML: {xml}</rdf:li></rdf:Alt></dc:description>",
            "</rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end=\"r\"?>"
        ),
        title = esc_title,
        xml = esc_name,
    )
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Известные расхождения `uppsala =0.12.1` vs `libxml2 2.15.4` на FNS XSD (правила CI shadow)
| Формат ФНС | XSD-особенность | Поведение `uppsala 0.12.1` | Обязательная настройка / тест-вектор |
|---|---|---|---|
| **УПД 5.03** (`ON_NSCHFDOPPR_1_997_01_05_03_02.xsd`) | `windows-1251`, `xs:unique`, `totalDigits`/`fractionDigits`, `xs:pattern`, ставки `5%`/`7%`/`22%`, строка `5б` (`АСЧФ`) | `identity.rs` (`idc_tuple_key`) нормализует ключи через `idc_parse_decimal` — строковые `"01"` и `"1"` могут склеиться; `XsdRegex` имеет бюджет `max(1_000_000, input_chars * 100)` | Прогон через `transcode_cp1251_xml`; векторы `"01"`/`"1"`, граничные суммы `99999999999999999.00` vs `.01`, `<НаимТов>` 1 000 симв., буквы `Ё`/`ё`, `№`, `«»`, `—`, битый байт `0x98` |
| **УКД 5.02 / 5.01** (`ON_NKORSCHFDOPPR`) | `windows-1251`, отрицательные дельты (`РазнСум`), переходное окно `5.01` до `2027-03-31` | XSD 1.1 `xs:all` и `totalDigits` на `-0.00` | Дифф-векторы уменьшения/увеличения стоимости с `-0.00` и симметрией титула покупателя `5.01` vs `5.02` |
| **Счёт 5.01** (`ON_CHETOP`) | `windows-1251`, `ST00012\|...\|Sum={minor}\|...` | Кириллица в `xs:pattern` (`Ё`/`ё` вне `[А-Яа-я]`) | Векторы с `Ё`/`ё` в наименованиях, `Sum` строго целым `i64` |
| **ЭТрН Т1–Т6** (140-ФЗ с `2026-09-01`) | Многофайловые `xs:include`, `xs:anyURI` | `F-10` в `composition.rs` блокирует `../` за пределы `base_path`, `MAX_INCLUDE_DEPTH = 16` | Компиляция от верхнего корня `packs/ru/schemas/etrn/` + `set_lenient(true)` |

### 3.2. Коды ошибок RFC 9457 (`P6.1`) и `veraPDF` профили
| HTTP | `type` | Триггер |
|---|---|---|
| `400` | `urn:aifina:problem:xml:invalid-cp1251-byte` | Входящий XML содержит невалидный байт `0x98` CP1251 или не-ASCII байт внутри `<?xml ... ?>`. |
| `422` | `urn:aifina:problem:docs:outbound-legacy-551-552-forbidden` | Попытка выгрузить исходящий XML `DP_TOVTORGPR` (`551@`) или `DP_REZRUISP` (`552@`) при `document_date >= 2026-01-01` (перенаправляется в УПД `5.03` статус `2` `ДОП`). |
| `403` | `urn:aifina:problem:render:facsimile-forbidden-on-statutory-doc` | `FacsimileAllowedOnlyNonTax` на любом документе кроме `INVOICE_501` (`INV-DOC-04`). |
| `422` | `urn:aifina:problem:render:verapdf-conformance-failed` | Отклонение сгенерированного PDF/A-2u (`--flavour 2u`) или PDF/A-3u (`--flavour 3u`) валидатором `veraPDF`. |

---

## 4. Матрица верификации и тестов

| Тест-функция | Крейт | Что проверяется |
|---|---|---|
| `test_transcode_cp1251_preserves_byte_offset_zero` | `aifina-xml-xsd` | Смещение `<Файл` до и после `transcode_cp1251_xml` совпадает с точностью до `0` байт; байт `0x98` и не-ASCII в `<?xml ... ?>` возвращают `Err` |
| `test_shadow_uppsala_upd503_ukd502_schet501_etrn` | `aifina-xml-xsd` | `libxml2 2.15.4` (в `aifina-parser-sandbox`) и `uppsala =0.12.1` (`set_lenient(true)`) дают `0` расхождений на валидных и невалидных фикстурах УПД `5.03` (со строкой `5б` `АСЧФ`), УКД `5.02`, Счёта `5.01`, ЭТрН |
| `test_upd503_line5b_and_outbound_hard_gate` | `aifina-pack-ru-connector` | Статус `'1'` + `doc_advance_invoice_link` генерирует `РеквНаимДок="АСЧФ"`; статус `'2'` не генерирует; `551@`/`552@` в 2026 г. блокируются |
| `test_primary_forms_pdfa_determinism_and_evict` | `aifina-render` | Два рендера одного JSON дают идентичный `BLAKE3` (`< 30 ms p99`); `comemo::evict(0)` держит RSS плоским на 100 итерациях; `ignore_system_fonts == true` |
| `test_verapdf_pdfa2u_and_pdfa3u_embedded_xml` | `aifina-render` | `verapdf --flavour 2u --format mrr` (ТОРГ-12/Счёт) и `verapdf --flavour 3u --format mrr` (УПД `5.03` после `patch_pdfa3u_xmp`) возвращают `isCompliant="true"`; извлечённый из PDF/A-3u XML побайтово равен исходному `windows-1251` по `BLAKE3` |
| `test_render_signature_policy_guard_blocks_facsimile` | `aifina-render` | `FacsimileAllowedOnlyNonTax` на `UPD_503`/`UKD_502`/`CASH_KO2` возвращает `aifina.render.facsimile_forbidden_on_statutory_doc` |

```bash
# Команды верификации P6.1 (XML/XSD/Shadow/Typst/veraPDF)
MANIFEST="crates/aifina-rs/Cargo.toml"
test "$(wc -l < crates/aifina-rs/crates/aifina-render/src/xmp_pdfa3_lopdf.rs)" -le 150
cargo test --manifest-path "$MANIFEST" -p aifina-pack-ru-connector upd_503
cargo test --manifest-path "$MANIFEST" -p aifina-xml-xsd --features ci-shadow-uppsala xsd_shadow_uppsala
cargo test --manifest-path "$MANIFEST" -p aifina-render primary_forms_pdfa
cargo test --manifest-path "$MANIFEST" -p aifina-render verapdf_pdfa
```
