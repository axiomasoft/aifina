//! CP1251 exchange document against the published NO_BUHOTCH 5.11 schema.
use crate::engines::bfo::{
    Generate, invalid,
    projection::{Lines, Source},
};
use aifina_core::ProblemDetails;
use aifina_ports::XsdValidator;
use quick_xml::{
    Writer,
    events::{BytesDecl, BytesEnd, BytesStart, Event},
};

const SCHEMA_ID: &str = "NO_BUHOTCH_1_105_00_05_11_01";
pub(crate) const XSD_SHA: &str = "ec08952e2f893e531140a59e9111199ab3886687bf35e32376378c968737b420";
struct Xml(Writer<Vec<u8>>);
impl Xml {
    fn tag(
        &mut self,
        name: &str,
        attrs: &[(&str, &str)],
        empty: bool,
    ) -> Result<(), ProblemDetails> {
        let mut el = BytesStart::new(name);
        el.extend_attributes(attrs.iter().copied());
        self.0
            .write_event(if empty {
                Event::Empty(el)
            } else {
                Event::Start(el)
            })
            .map_err(invalid)
    }
    fn end(&mut self, name: &str) -> Result<(), ProblemDetails> {
        self.0
            .write_event(Event::End(BytesEnd::new(name)))
            .map_err(invalid)
    }
    fn balance(&mut self, name: &str, values: [i64; 3], empty: bool) -> Result<(), ProblemDetails> {
        let [a, b, c] = values.map(|n| n.to_string());
        self.tag(
            name,
            &[("СумОтч", &a), ("СумПрдщ", &b), ("СумПрдшв", &c)],
            empty,
        )
    }
    fn movement(&mut self, name: &str, values: [i64; 2]) -> Result<(), ProblemDetails> {
        let [a, b] = values.map(|n| n.to_string());
        self.tag(name, &[("СумОтч", &a), ("СумПред", &b)], true)
    }
    fn equity(&mut self, name: &str, capital: i64) -> Result<(), ProblemDetails> {
        let n = capital.to_string();
        self.tag(name, &[("УстКапитал", &n), ("Итог", &n)], true)
    }
}

pub(crate) fn build(
    req: &Generate,
    source: &Source,
    lines: &Lines,
    file: &str,
    notes: &str,
) -> Result<Vec<u8>, ProblemDetails> {
    let id = &source.identity;
    let date = req.document_date.inner();
    let mut x = Xml(Writer::new(Vec::new()));
    x.0.write_event(Event::Decl(BytesDecl::new(
        "1.0",
        Some("windows-1251"),
        None,
    )))
    .map_err(invalid)?;
    x.tag(
        "Файл",
        &[
            ("ИдФайл", file),
            ("ВерсПрог", "AiFina"),
            ("ВерсФорм", "5.11"),
        ],
        false,
    )?;
    x.tag(
        "Документ",
        &[
            ("КНД", "0710099"),
            ("Период", "34"),
            (
                "ДатаДок",
                &format!("{:02}.{:02}.{}", date.day(), date.month(), date.year()),
            ),
            ("ОтчетГод", &req.selection.year.to_string()),
            ("НомКорр", "0"),
            ("ОКЕИ", "384"),
            ("ПрАудит", "0"),
            ("ПрУтвер", "0"),
        ],
        false,
    )?;
    x.tag("СвНП", &[("ОКОПФ", &id.okopf), ("ОКФС", &id.okfs)], false)?;
    x.tag(
        "НПЮЛ",
        &[
            ("НаимОрг", &source.name),
            ("ИННЮЛ", &id.inn),
            ("КПП", &id.kpp),
            ("АдрМН", &id.address),
        ],
        true,
    )?;
    x.end("СвНП")?;
    x.tag("Подписант", &[("ПрПодп", "1")], false)?;
    x.tag(
        "ФИО",
        &[("Фамилия", &id.surname), ("Имя", &id.given_name)],
        true,
    )?;
    x.end("Подписант")?;
    x.tag("Баланс", &[("ОКУД", "0710001")], false)?;
    x.balance("Актив", lines["1600"], false)?;
    x.balance("ОбА", lines["1200"], false)?;
    x.balance("ДебЗад", lines["1230"], true)?;
    x.balance("ДенежнСр", lines["1250"], true)?;
    x.end("ОбА")?;
    x.end("Актив")?;
    x.balance("Пассив", lines["1700"], false)?;
    x.balance("Капитал", lines["1300"], false)?;
    x.balance("УставКапитал", lines["1310"], true)?;
    x.end("Капитал")?;
    x.end("Пассив")?;
    x.end("Баланс")?;
    x.tag("ФинРез", &[("ОКУД", "0710002")], false)?;
    x.movement("ЧистПрибУб", [0; 2])?;
    x.end("ФинРез")?;
    let [current, prior, opening] = lines["3300"];
    x.tag("ОтчетИзмКап", &[("ОКУД", "0710004")], false)?;
    for (group, end, start, finish) in [
        ("ИзмКапПред", "НаДатуОкон", opening, prior),
        ("ИзмКапОтч", "НаОтчетДат", prior, current),
    ] {
        x.tag(group, &[], false)?;
        x.equity("Кап31ДекПред", start)?;
        if finish != start {
            x.equity("ИнИзмОпСоб", finish - start)?;
        }
        x.equity(end, finish)?;
        x.end(group)?;
    }
    x.end("ОтчетИзмКап")?;
    let [current, prior, opening] = lines["4500"];
    let flow = [current - prior, prior - opening];
    x.tag("ДвижениеДен", &[("ОКУД", "0710005")], false)?;
    x.tag("ФинОпер", &[], false)?;
    x.movement("СальдоФин", flow)?;
    if flow.iter().any(|&v| v > 0) {
        let incoming = flow.map(|v| v.max(0));
        x.tag(
            "Поступ",
            &[
                ("СумОтч", &incoming[0].to_string()),
                ("СумПред", &incoming[1].to_string()),
            ],
            false,
        )?;
        x.movement("ВкладСоб", incoming)?;
        x.end("Поступ")?;
    }
    if flow.iter().any(|&v| v < 0) {
        return Err(invalid(
            "capital distribution requires a payment classification",
        ));
    }
    x.end("ФинОпер")?;
    x.movement("СальдоОтч", flow)?;
    x.movement("ОстНачОтч", [prior, opening])?;
    x.movement("ОстКонОтч", [current, prior])?;
    x.end("ДвижениеДен")?;
    x.tag("Пояснения", &[("НаимФайлПЗ", notes)], true)?;
    x.end("Документ")?;
    x.end("Файл")?;
    let text = String::from_utf8(x.0.into_inner()).map_err(invalid)?;
    let (bytes, _, loss) = encoding_rs::WINDOWS_1251.encode(&text);
    if loss {
        return Err(invalid("statement text cannot be encoded in Windows-1251"));
    }
    let bytes = bytes.into_owned();
    let worker = aifina_parser_sandbox::resolve_parser_worker_binary()
        .ok_or_else(|| invalid("parser worker unavailable"))?;
    let dir = tempfile::tempdir().map_err(invalid)?;
    let schema_archive = crate::engines::load_pack_asset("forms/fns/0710099_511/schema.zip")?;
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(schema_archive)).map_err(invalid)?;
    let filename = format!("{SCHEMA_ID}.xsd");
    let mut schema = Vec::new();
    std::io::Read::read_to_end(
        &mut archive.by_name(&filename).map_err(invalid)?,
        &mut schema,
    )
    .map_err(invalid)?;
    if crate::engines::bfo::digest(&schema) != XSD_SHA {
        return Err(invalid("bundled 5.11 schema digest mismatch"));
    }
    std::fs::write(dir.path().join(filename), schema).map_err(invalid)?;
    let report =
        aifina_parser_sandbox::SandboxedParserHost::new(worker, Some(dir.path().to_owned()))
            .validate(&bytes, SCHEMA_ID)?;
    if !report.valid {
        return Err(invalid(format!(
            "5.11 validation failed: {:?}",
            report.violations
        )));
    }
    Ok(bytes)
}
