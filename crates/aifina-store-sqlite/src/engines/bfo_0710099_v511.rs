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
    fn equity(
        &mut self,
        name: &str,
        [capital, oci, earnings]: [i64; 3],
    ) -> Result<(), ProblemDetails> {
        self.tag(
            name,
            &[
                ("УстКапитал", &capital.to_string()),
                ("НакопДооц", &oci.to_string()),
                ("НераспПриб", &earnings.to_string()),
                ("Итог", &(capital + oci + earnings).to_string()),
            ],
            true,
        )
    }

    fn section(
        &mut self,
        lines: &Lines,
        name: &str,
        code: &str,
        children: &[(&str, &str)],
    ) -> Result<(), ProblemDetails> {
        self.balance(name, lines[code], false)?;
        for &(tag, key) in children {
            self.balance(tag, lines[key], true)?;
        }
        self.end(name)
    }

    fn group(
        &mut self,
        lines: &Lines,
        name: &str,
        children: &[(&str, &str)],
    ) -> Result<(), ProblemDetails> {
        if children.is_empty() {
            return Ok(());
        }
        let total = |col: usize| {
            children
                .iter()
                .map(|(code, _)| lines[*code][col])
                .sum::<i64>()
                .to_string()
        };
        self.tag(
            name,
            &[("СумОтч", &total(0)), ("СумПред", &total(1))],
            false,
        )?;
        for &(key, tag) in children {
            self.movement(tag, pair(lines, key))?;
        }
        self.end(name)
    }
}

fn pair(lines: &Lines, code: &str) -> [i64; 2] {
    let [a, b, _] = lines[code];
    [a, b]
}

fn supplements(x: &mut Xml, lines: &Lines) -> Result<(), ProblemDetails> {
    x.tag("ОтчетИзмКап", &[("ОКУД", "0710004")], false)?;
    for (group, end, i) in [
        ("ИзмКапПред", "НаДатуОкон", 1),
        ("ИзмКапОтч", "НаОтчетДат", 0),
    ] {
        x.tag(group, &[], false)?;
        let at = |j: usize| ["1310", "1340", "1370"].map(|k| lines[k][j]);
        x.equity("Кап31ДекПред", at(i + 1))?;
        let [capital, oci, profit] = std::array::from_fn(|j| at(i)[j] - at(i + 1)[j]);
        x.equity("ЧистПриб", [0, 0, profit])?;
        x.equity("ПереоцВнАкт", [0, oci, 0])?;
        x.equity("ИнИзмОпСоб", [capital, 0, 0])?;
        x.equity(end, at(i))?;
        x.end(group)?;
    }
    x.end("ОтчетИзмКап")?;
    x.tag("ДвижениеДен", &[("ОКУД", "0710005")], false)?;
    x.tag("ТекОпер", &[], false)?;
    x.movement("СальдоТек", pair(lines, "4100"))?;
    x.group(
        lines,
        "Поступ",
        &[("4111", "ПродПТРУ"), ("4114", "ПроцЗадолж")],
    )?;
    x.group(
        lines,
        "Платеж",
        &[("4121", "ПоставСМРУ"), ("4122", "ОплатТрудРаб")],
    )?;
    x.end("ТекОпер")?;
    x.tag("ИнвОпер", &[], false)?;
    x.movement("СальдоИнв", pair(lines, "4200"))?;
    x.group(lines, "Платеж", &[("4221", "ПриобрВнАктив")])?;
    x.end("ИнвОпер")?;
    x.tag("ФинОпер", &[], false)?;
    x.movement("СальдоФин", pair(lines, "4300"))?;
    x.group(
        lines,
        "Поступ",
        &[("4311", "КредЗайм"), ("4312", "ВкладСоб")],
    )?;
    x.group(
        lines,
        "Платеж",
        &[("4322", "УплДивИн"), ("4323", "ВыкВексКЗ")],
    )?;
    x.end("ФинОпер")?;
    x.movement("СальдоОтч", pair(lines, "4400"))?;
    let [current, prior, opening] = lines["4500"];
    x.movement("ОстНачОтч", [prior, opening])?;
    x.movement("ОстКонОтч", [current, prior])?;
    x.end("ДвижениеДен")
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
            ("ПрАудит", if id.mandatory_audit { "1" } else { "0" }),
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
    if let Some(a) = &id.auditor {
        x.tag(
            "СвАудит",
            &[
                ("НаимОрг", &a.name),
                ("ИННЮЛ", &a.tax_id),
                ("ОГРН", &a.registration_id),
            ],
            true,
        )?;
    }
    x.tag("Подписант", &[("ПрПодп", "1")], false)?;
    x.tag(
        "ФИО",
        &[("Фамилия", &id.surname), ("Имя", &id.given_name)],
        true,
    )?;
    x.end("Подписант")?;
    x.tag("Баланс", &[("ОКУД", "0710001")], false)?;
    x.balance("Актив", lines["1600"], false)?;
    x.section(
        lines,
        "ВнеОбА",
        "1100",
        &[("НематАкт", "1110"), ("ОснСр", "1150"), ("ФинВлож", "1170")],
    )?;
    x.section(
        lines,
        "ОбА",
        "1200",
        &[
            ("Запасы", "1210"),
            ("НДСПриобрЦен", "1220"),
            ("ДебЗад", "1230"),
            ("ДенежнСр", "1250"),
            ("ПрочОбА", "1260"),
        ],
    )?;
    x.end("Актив")?;
    x.balance("Пассив", lines["1700"], false)?;
    x.section(
        lines,
        "Капитал",
        "1300",
        &[
            ("УставКапитал", "1310"),
            ("НакОцВнеОбА", "1340"),
            ("НераспПриб", "1370"),
        ],
    )?;
    x.section(
        lines,
        "ДолгосрОбяз",
        "1400",
        &[
            ("ЗаемСредств", "1410"),
            ("ОтложНалОбяз", "1420"),
            ("ПрочОбяз", "1450"),
        ],
    )?;
    x.section(
        lines,
        "КраткосрОбяз",
        "1500",
        &[("ЗаемСредств", "1510"), ("КредитЗадолж", "1520")],
    )?;
    x.end("Пассив")?;
    x.end("Баланс")?;
    x.tag("ФинРез", &[("ОКУД", "0710002")], false)?;
    for (tag, code) in [
        ("ЧистПрибУб", "2400"),
        ("РезПрцВОАНеЧист", "2510"),
        ("НалПрибОпНеЧист", "2530"),
        ("СовФинРез", "2500"),
    ] {
        x.movement(tag, pair(lines, code))?;
    }
    x.end("ФинРез")?;
    if !id.simplified {
        supplements(&mut x, lines)?;
    }
    x.tag("Пояснения", &[("НаимФайлПЗ", notes)], true)?;
    if id.mandatory_audit {
        x.tag(
            "АудитОтчет",
            &[("НаимФайлАО", &notes.replacen("NO_BUHPZ_", "NO_BUHAO_", 1))],
            true,
        )?;
    }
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
    std::fs::write(dir.path().join(filename), &schema).map_err(invalid)?;
    let report =
        aifina_parser_sandbox::SandboxedParserHost::new(worker, Some(dir.path().to_owned()))
            .validate(&bytes, SCHEMA_ID)?;
    #[cfg(feature = "ci-shadow-uppsala")]
    {
        let mirror = aifina_xml_xsd::transcode::transcode_cp1251_xml(&schema);
        let shadow = aifina_xml_xsd::validate_shadow_uppsala(&bytes, &mirror, SCHEMA_ID)?;
        if shadow.valid != report.valid {
            return Err(invalid(format!(
                "shadow disagreement: {:?}",
                shadow.violations
            )));
        }
    }
    if !report.valid {
        return Err(invalid(format!(
            "5.11 validation failed: {:?}",
            report.violations
        )));
    }
    Ok(bytes)
}
