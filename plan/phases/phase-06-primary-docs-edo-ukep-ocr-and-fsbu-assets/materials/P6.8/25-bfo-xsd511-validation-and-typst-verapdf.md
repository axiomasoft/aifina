# P6.8 · Материал #25 — Валидация ГИР БО `КНД 0710099` XSD `5.11` (`libxml2` sandbox + shadow `uppsala =0.12.1`) и печатная форма `Typst 0.15.1` (`PDF/A-2u` + `Ua_1` + `PDF417` + `veraPDF`)

> **Карточка задачи:** [`P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md`](../../P6.8-fsbu-4-2023-bfo-xsd511-and-thousand-rub-balancer.md)  
> **Нормативные спеки:** [`specs/v2/01`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`specs/v2/06`](../../../../specs/v2/06-ru-crypto-cades-sandbox-and-1c-migration.md) (§3.1, §3.3) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)  
> **Архитектурный закон:** `0` страновых токенов РФ (`0710099`, `ГИР БО`, `ФСБУ`, `КНД`) в `crates/aifina-tax`, `0` `f32`/`f64`, `0` `.unwrap()`/`.expect()`, `1600 === 1700`, `1250 === 4500 ОДДС`, `1300 === 3300 ОИК`, `BFO_APPROVED_SEALED` необратим (`I2`).

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Соответствие `§2 Locked Write Set` карточки `P6.8`
| Файл | Назначение | Жёсткий пин / инвариант |
|---|---|---|
| `packs/ru/connector/src/bfo_0710099_v511.rs` | Сериализатор `NO_BUHOTCH_1_..._05_11_xx.xml` (`КНД 0710099` v`5.11`, Приказ ФНС № ЕД-1-1/326@, `windows-1251`, ОКЕИ `384`, полная и упрощённая БФО `0710096` + аудиторское заключение) + вызов `XsdValidator` в `aifina-parser-sandbox` | `quick-xml = "0.41.0"`, `encoding_rs = "0.8"`, `transcode_cp1251_xml`, `libxml2 2.15.4` (+5 CVE-патчей) |
| `crates/aifina-rs/crates/aifina-xml-xsd/tests/xsd_shadow_uppsala.rs` | Добавление БФО `5.11` (`NO_BUHOTCH`) в CI shadow diff-тест против `uppsala = "=0.12.1"` | Проверка `DEFAULT_MAX_DEPTH = 128`, отрицательных значений, `-0`, `xs:key`/`xs:unique` |
| `crates/aifina-rs/crates/aifina-render/src/bfo_fsbu4_print_pdf417.rs` | Печатная машиночитаемая форма БФО ФСБУ 4/2023 (ред. № 159н) в `PDF/A-2u` (`PdfStandard::A_2u` + `Ua_1`) с двумерным штрихкодом `PDF417` и `comemo::evict(0)` | `typst = "=0.15.1"`, `typst-pdf = "=0.15.1"`, `comemo = "0.4"`, `ignore_system_fonts = true`, прохождение `veraPDF --flavour 2u` |
| `crates/aifina-rs/crates/aifina-assets/src/bfo_balancer/thousand_rub_balancer.rs` | Целочисленный балансировщик `LARGEST_REMAINDER_WITH_PLUG` (`UNIT = 100_000` коп., `div_euclid`/`rem_euclid`, заморозка `1250`/`1300`, 2D ОИК) | `#![forbid(unsafe_code)]`; `0` `f32`/`f64` |
| `packs/ru/wasm/src/bfo_fsbu4.rs` & `packs/ru/atcp/forms/fns/0710099_511/{mapping.json,ks_girbo_511.json}` | Сборка через `SemanticQuery { statutory_safe: true, policy: RejectOnPartial }`, Google CEL КС (`cel = "=0.16.1"`), перевод в `BFO_APPROVED_SEALED` | `CHECK (status IN ('DRAFT_CHECKED','REJECTED') OR ks_critical_refusal_count = 0)` |

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Генератор XML `NO_BUHOTCH` `КНД 0710099` v`5.11` (`bfo_0710099_v511.rs`) и офлайн-валидация `libxml2`
```rust
// packs/ru/connector/src/bfo_0710099_v511.rs (#![forbid(unsafe_code)])
use aifina_core::{Failure, PrefixedUlid};
use aifina_ports::custody::FileCustodyPort;
use aifina_ports::xsd::{XsdValidationReport, XsdValidator};
use encoding_rs::WINDOWS_1251;
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, Event};
use std::io::Cursor;

pub const BFO_KND_FULL: &str = "0710099";
pub const BFO_KND_SIMPLIFIED: &str = "0710096";
pub const BFO_XSD_VERSION: &str = "5.11";
pub const BFO_SCHEMA_ID: &str = "NO_BUHOTCH_1_071_00_05_11_01";

#[derive(Debug, Clone)]
pub struct Bfo511Document {
    pub file_id: String,               // NO_BUHOTCH_7701_7701_7701234567770101001_20270315_<UUID>
    pub knd: String,                   // "0710099" | "0710096"
    pub report_year: i32,              // 2026
    pub inn: String,
    pub kpp: String,
    pub okved2: String,
    pub okopf: String,
    pub okfs: String,
    pub mandatory_audit: bool,
    pub balance_lines_thous: Vec<(String, i64, i64, i64)>, // (КодСтр, СумОтч, СумПрдшв, СумПрдщ) в тыс. руб. (ОКЕИ 384)
    pub ofr_lines_thous: Vec<(String, i64, i64)>,          // Вкл. 2420, 2530 (ред. № 159н)
    pub oik_lines_thous: Vec<(String, i64)>,               // Вкл. 3201, 3300
    pub odds_lines_thous: Vec<(String, i64, i64)>,         // Вкл. 4114, 4500
}

pub struct SealedBfoXml {
    pub xml_win1251: Vec<u8>,
    pub xsd_report: XsdValidationReport,
    pub vaulter_node_ref: PrefixedUlid,
}

/// 1) Сериализует БФО 5.11 (целые знаковые тыс. руб., ОКЕИ 384, 0 дробных частей) через quick-xml >= 0.41;
/// 2) Кодирует в windows-1251 (fail-closed при непредставимых символах);
/// 3) Прогоняет через XsdValidator (transcode_cp1251_xml -> libxml2 2.15.4 в aifina-parser-sandbox);
/// 4) Депонирует в FileCustodyPort под Legal Hold.
pub fn build_validate_and_custody_bfo_511(
    doc: &Bfo511Document,
    xsd: &dyn XsdValidator,
    custody: &dyn FileCustodyPort,
    org_id: PrefixedUlid,
) -> Result<SealedBfoXml, Failure> {
    validate_bfo_preconditions(doc)?;

    let mut w = Writer::new(Cursor::new(Vec::<u8>::with_capacity(64 * 1024)));
    w.write_event(Event::Decl(BytesDecl::new("1.0", Some("windows-1251"), None)))
        .map_err(xml_err)?;

    let mut root = BytesStart::new("Файл");
    root.push_attribute(("ИдФайл", doc.file_id.as_str()));
    root.push_attribute(("ВерсПрог", "AiFina 2.0"));
    root.push_attribute(("ВерсФорм", BFO_XSD_VERSION));
    w.write_event(Event::Start(root)).map_err(xml_err)?;

    let mut dok = BytesStart::new("Документ");
    dok.push_attribute(("КНД", doc.knd.as_str()));
    dok.push_attribute(("ОтчетГод", doc.report_year.to_string().as_str()));
    dok.push_attribute(("ОКЕИ", "384")); // Тысячи рублей
    dok.push_attribute(("ПрАудит", if doc.mandatory_audit { "1" } else { "0" }));
    w.write_event(Event::Start(dok)).map_err(xml_err)?;

    let mut sv_np = BytesStart::new("СвНП");
    sv_np.push_attribute(("ОКВЭД2", doc.okved2.as_str()));
    sv_np.push_attribute(("ОКОПФ", doc.okopf.as_str()));
    sv_np.push_attribute(("ОКФС", doc.okfs.as_str()));
    w.write_event(Event::Start(sv_np)).map_err(xml_err)?;
    let mut np_ul = BytesStart::new("НПЮЛ");
    np_ul.push_attribute(("ИННЮЛ", doc.inn.as_str()));
    np_ul.push_attribute(("КПП", doc.kpp.as_str()));
    w.write_event(Event::Empty(np_ul)).map_err(xml_err)?;
    w.write_event(Event::End(BytesEnd::new("СвНП"))).map_err(xml_err)?;

    // Разделы Баланс (Ф1), ОФР (Ф2), ОИК (Ф3), ОДДС (Ф4) — строго целые i64 тыс. руб.
    write_balance_section(&mut w, &doc.balance_lines_thous)?;
    write_ofr_section(&mut w, &doc.ofr_lines_thous)?;
    write_oik_section(&mut w, &doc.oik_lines_thous)?;
    write_odds_section(&mut w, &doc.odds_lines_thous)?;

    w.write_event(Event::End(BytesEnd::new("Документ"))).map_err(xml_err)?;
    w.write_event(Event::End(BytesEnd::new("Файл"))).map_err(xml_err)?;

    let utf8_bytes = w.into_inner().into_inner();
    let utf8_str = std::str::from_utf8(&utf8_bytes)
        .map_err(|e| Failure::internal("aifina.bfo.utf8_encode", &e.to_string()))?;
    let (cp1251_cow, _, had_unmappable) = WINDOWS_1251.encode(utf8_str);
    if had_unmappable {
        return Err(Failure::unprocessable(
            "aifina.bfo.unmappable_cp1251_char",
            "БФО содержит символы, непредставимые в кодировке ФНС windows-1251.",
            Some("Замените спецсимволы в пояснениях/наименовании организации на кириллицу/ASCII."),
        ));
    }
    let xml_win1251 = cp1251_cow.into_owned();

    // Офлайн-валидация в aifina-parser-sandbox (transcode_cp1251_xml + libxml2 2.15.4 + 5 патчей)
    let xsd_report = xsd.validate(&xml_win1251, BFO_SCHEMA_ID)?;
    if !xsd_report.valid {
        return Err(Failure::unprocessable(
            "aifina.bfo.xsd_511_validation_failed",
            &format!("XML БФО 5.11 не прошёл XSD ({} ошибок)", xsd_report.violations.len()),
            Some("Проверьте коды строк 159н, ОКВЭД2/ОКОПФ/ОКФС и обязательные атрибуты."),
        ));
    }

    let stored = custody.put_immutable_blob(org_id, "application/xml; charset=windows-1251", &xml_win1251)?;
    Ok(SealedBfoXml { xml_win1251, xsd_report, vaulter_node_ref: stored.node_ref })
}

fn validate_bfo_preconditions(doc: &Bfo511Document) -> Result<(), Failure> {
    let find_bal = |code: &str| doc.balance_lines_thous.iter().find(|r| r.0 == code).map(|r| r.1).unwrap_or(0);
    let find_odds = |code: &str| doc.odds_lines_thous.iter().find(|r| r.0 == code).map(|r| r.1).unwrap_or(0);
    let find_oik = |code: &str| doc.oik_lines_thous.iter().find(|r| r.0 == code).map(|r| r.1).unwrap_or(0);
    if find_bal("1600") != find_bal("1700") {
        return Err(Failure::unprocessable("aifina.bfo.ks_1600_1700_mismatch", "Баланс не сошёлся: 1600 != 1700", None));
    }
    if find_bal("1250") != find_odds("4500") {
        return Err(Failure::unprocessable("aifina.bfo.ks_1250_4500_mismatch", "Разрыв якоря: 1250 != 4500 ОДДС", None));
    }
    if find_bal("1300") != find_oik("3300") {
        return Err(Failure::unprocessable("aifina.bfo.ks_1300_3300_mismatch", "Разрыв якоря: 1300 != 3300 ОИК", None));
    }
    Ok(())
}

fn write_balance_section(w: &mut Writer<Cursor<Vec<u8>>>, lines: &[(String, i64, i64, i64)]) -> Result<(), Failure> {
    w.write_event(Event::Start(BytesStart::new("Баланс"))).map_err(xml_err)?;
    for (code, y0, y1, y2) in lines {
        let mut el = BytesStart::new("СтрБаланс");
        el.push_attribute(("КодСтр", code.as_str()));
        el.push_attribute(("СумОтч", y0.to_string().as_str()));
        el.push_attribute(("СумПрдшв", y1.to_string().as_str()));
        el.push_attribute(("СумПрдщ", y2.to_string().as_str()));
        w.write_event(Event::Empty(el)).map_err(xml_err)?;
    }
    w.write_event(Event::End(BytesEnd::new("Баланс"))).map_err(xml_err)?;
    Ok(())
}

fn write_ofr_section(w: &mut Writer<Cursor<Vec<u8>>>, lines: &[(String, i64, i64)]) -> Result<(), Failure> {
    w.write_event(Event::Start(BytesStart::new("ФинРез"))).map_err(xml_err)?;
    for (code, y0, y1) in lines {
        let mut el = BytesStart::new("СтрОФР");
        el.push_attribute(("КодСтр", code.as_str()));
        el.push_attribute(("СумОтч", y0.to_string().as_str()));
        el.push_attribute(("СумПрдшв", y1.to_string().as_str()));
        w.write_event(Event::Empty(el)).map_err(xml_err)?;
    }
    w.write_event(Event::End(BytesEnd::new("ФинРез"))).map_err(xml_err)?;
    Ok(())
}

fn write_oik_section(w: &mut Writer<Cursor<Vec<u8>>>, lines: &[(String, i64)]) -> Result<(), Failure> {
    w.write_event(Event::Start(BytesStart::new("ИзмКап"))).map_err(xml_err)?;
    for (code, val) in lines {
        let mut el = BytesStart::new("СтрОИК");
        el.push_attribute(("КодСтр", code.as_str()));
        el.push_attribute(("СумОтч", val.to_string().as_str()));
        w.write_event(Event::Empty(el)).map_err(xml_err)?;
    }
    w.write_event(Event::End(BytesEnd::new("ИзмКап"))).map_err(xml_err)?;
    Ok(())
}

fn write_odds_section(w: &mut Writer<Cursor<Vec<u8>>>, lines: &[(String, i64, i64)]) -> Result<(), Failure> {
    w.write_event(Event::Start(BytesStart::new("ДвижДен"))).map_err(xml_err)?;
    for (code, y0, y1) in lines {
        let mut el = BytesStart::new("СтрОДДС");
        el.push_attribute(("КодСтр", code.as_str()));
        el.push_attribute(("СумОтч", y0.to_string().as_str()));
        el.push_attribute(("СумПрдшв", y1.to_string().as_str()));
        w.write_event(Event::Empty(el)).map_err(xml_err)?;
    }
    w.write_event(Event::End(BytesEnd::new("ДвижДен"))).map_err(xml_err)?;
    Ok(())
}

fn xml_err(e: std::io::Error) -> Failure {
    Failure::internal("aifina.bfo.xml_write_error", &e.to_string())
}
```

### 2.2. Печатная форма `PDF/A-2u` (`Typst 0.15.1` + `Ua_1` + `PDF417` + `comemo::evict(0)` + `veraPDF`)
```rust
// crates/aifina-rs/crates/aifina-render/src/bfo_fsbu4_print_pdf417.rs (#![forbid(unsafe_code)])
use aifina_core::Failure;
use typst_pdf::{PdfOptions, PdfStandard, PdfStandards};

pub struct BfoPrintPayload {
    pub knd: String,                // "0710099"
    pub xsd_version: String,        // "5.11"
    pub pdf417_svg_pages: Vec<String>, // Детерминированные векторные SVG-штрихкоды PDF417 (ФНС машиночитаемый бланк)
    pub canonical_json_input: String,  // RFC 8785 JCS
}

/// Компилирует `packs/ru/atcp/templates/typst/bfo_0710099_159n.typ` в герметичном AifinaTypstWorld
/// (ignore_system_fonts = true, PackagePolicy::deny_all()) строго в профиле PDF/A-2u + PDF/UA-1.
pub fn render_bfo_pdfa2u_with_pdf417(
    world_compile: &dyn Fn(&BfoPrintPayload, PdfOptions<'static>) -> Result<Vec<u8>, Failure>,
    payload: &BfoPrintPayload,
    fixed_ts: typst_pdf::Timestamp,
) -> Result<Vec<u8>, Failure> {
    let standards = PdfStandards::new(&[PdfStandard::A_2u, PdfStandard::Ua_1]).map_err(|e| {
        Failure::internal("aifina.render.bfo_pdf_standard", &format!("{e}"))
    })?;
    let opts = PdfOptions {
        standards,
        timestamp: Some(fixed_ts),
        ..PdfOptions::default()
    };
    let result = world_compile(payload, opts);
    // Обязательная очистка memoization-кэша Typst после каждого комплекта БФО!
    comemo::evict(0);
    result
}
```

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Особенности БФО `5.11` в `libxml2 2.15.4` и `uppsala =0.12.1` shadow CI
| Параметр / Конструкция XSD `5.11` | `libxml2 2.15.4` (prod sandbox) | `uppsala =0.12.1` (shadow CI) | Обязательная проверка |
|---|---|---|---|
| Кодировка `windows-1251` | `transcode_cp1251_xml` (offset `0`) -> `libxml2` (`--without-iconv`) | `transcode_cp1251_xml` -> `uppsala::parse` | Байт `0x98` и непредставимые символы отклоняются обоими |
| Знаковые целые `xs:integer` (убытки `(1370)`, оттоки ОДДС, `-0`) | Поддержка XSD 1.0 | Проверка `minInclusive`, нормализация `-0`, `set_enforce_qname_length_facets(true)` | Тест-вектор с отрицательными строками `(1370)`, `(1320)`, `2420`, `2530` и `-0` |
| Глубина дерева табличных групп + пояснений | Лимит `MAX_XML_DEPTH = 64` | `DEFAULT_MAX_DEPTH = 128` | Тест-вектор полной БФО + необязательные пояснения |
| Обязательность `xs:key` / `xs:unique` по кодам строк | Лексическое сравнение строк | `identity.rs` (`idc_tuple_key`) | Тест уникальности кодов строк баланса `1110..1700` |
| Блокирующие КС ГИР БО (`cel = "=0.16.1"`) | `1600 === 1700`, `1250 === 4500`, `1300 === 3300` | `ks_critical_refusal_count == 0` | `tax_declaration_snapshot` `CHECK` запрещает подпись при `ks_critical_refusal_count > 0` |

### 3.2. Коды ошибок RFC 9457 (`P6.8`)
- `422 urn:aifina:problem:bfo:xsd-511-validation-failed` — отклонение XML схемой `NO_BUHOTCH 5.11`.
- `422 urn:aifina:problem:bfo:ks-critical-refusal` — срабатывание блокирующего CEL КС ГИР БО (`1600 != 1700`, `1250 != 4500`, `1300 != 3300`).
- `409 urn:aifina:problem:ledger:period-closed` — попытка `ReopenPeriod` для года в терминальном статусе `BFO_APPROVED_SEALED` (`I2`).
- `403 urn:aifina:problem:analytics:scope-partial-restricted` — попытка собрать БФО под ролью с ограниченным доступом (`INV-SEM-2`).

---

## 4. Матрица верификации и тестов

| Тест-функция | Крейт | Проверяемый инвариант |
|---|---|---|
| `test_bfo_0710099_v511_xml_libxml2_and_uppsala_shadow` | `aifina-pack-ru-connector` / `aifina-xml-xsd` | Полная БФО 2026 (с `2420`/`2530`/`3201`/`4114`, отрицательным убытком и пояснениями) валидна в `libxml2 2.15.4` sandbox и даёт `0` расхождений с `uppsala =0.12.1` |
| `test_bfo_fsbu4_print_pdf417_verapdf_a2u_and_determinism` | `aifina-render` | `Typst 0.15.1` (`A_2u` + `Ua_1` + `PDF417` + `comemo::evict(0)`) проходит `verapdf --flavour 2u`, два рендера дают идентичный `BLAKE3` |
| `test_bfo_balancer_2000_proptest_and_five_halves` | `aifina-assets` | `1600 === 1700`, `1250 === 4500`, `1300 === 3300`, 2D ОИК сходится по строкам и столбцам, нули не сдвигаются |
| `test_bfo_approved_sealed_blocks_reopen_period` | `aifina-pack-ru-wasm` | `ReopenPeriod` -> `409 aifina.ledger.period_closed`; `aifina-tax` содержит `0` RU-токенов |

```bash
# Команды верификации P6.8
MANIFEST="crates/aifina-rs/Cargo.toml"
cargo test --manifest-path "$MANIFEST" -p aifina-pack-ru-connector bfo_0710099_v511
cargo test --manifest-path "$MANIFEST" -p aifina-xml-xsd --features ci-shadow-uppsala xsd_shadow_uppsala
cargo test --manifest-path "$MANIFEST" -p aifina-render bfo_fsbu4_print_pdf417
cargo test --manifest-path "$MANIFEST" -p aifina-render verapdf_pdfa
```
