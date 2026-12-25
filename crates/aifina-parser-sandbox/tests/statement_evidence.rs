//! Exercise the real isolated bank worker and typed AFSB response.
#![forbid(unsafe_code)]
use aifina_core::{BusinessDate, CurrencyCode, DateRange};
use aifina_parser_sandbox::{SandboxedParserHost, resolve_parser_worker_binary};
use aifina_ports::tabular::{BankFileCatalog, BankFileFormat, BankStatementParserPort};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn worker(format: BankFileFormat) -> Test<(SandboxedParserHost, BankFileCatalog)> {
    let period = DateRange::new(
        BusinessDate::parse("2026-04-14")?,
        BusinessDate::parse("2026-04-16")?,
    )?;
    Ok((
        SandboxedParserHost::new(
            resolve_parser_worker_binary().ok_or("build aifina-parser-worker")?,
            None,
        ),
        BankFileCatalog {
            format,
            period,
            accounts: [
                ("001".into(), (CurrencyCode::RUB, 2)),
                ("002".into(), (CurrencyCode::EUR, 2)),
            ]
            .into(),
            collect_line_errors: false,
        },
    ))
}

fn section(start: &str, end: &str, open: &str, close: &str) -> String {
    format!(
        "СекцияРасчСчет\nРасчСчет=001\nДатаНачала={start}.04.2026\nДатаКонца={end}.04.2026\nНачальныйОстаток={open}\nКонечныйОстаток={close}\nКонецРасчСчет\n"
    )
}
fn text(body: &str) -> String {
    format!(
        "1CClientBankExchange\nКодировка=UTF-8\n{body}СекцияДокумент=Поручение\nНомер=1\nПолучательСчет=001\nДатаПоступило=14.04.2026\nСумма=2.15\nКонецДокумента\nСекцияДокумент=Поручение\nНомер=2\nПлательщикСчет=001\nДатаСписано=16.04.2026\nСумма=1.00\nКонецДокумента\nСекцияДокумент=Поручение\nНомер=3\nДата=15.04.2026\nПлательщикСчет=001\nСумма=5.00\nКонецДокумента\nКонецФайла\n"
    )
}
#[test]
fn dated_sections_partition_bookings_and_outer_totals_confirm_no_days() -> Test {
    let (host, catalog) = worker(BankFileFormat::ClientBank)?;
    let read = |s: &str| host.parse_statement(&catalog, text(s).as_bytes());
    let first = section("14", "14", "0", "2.15");
    let middle = section("15", "15", "2.15", "2.15");
    let last = section("16", "16", "2.15", "1.15");
    let file = read(&format!("{last}{first}{middle}"))?;
    assert_eq!(file.batches.len(), 3);
    for (batch, (day, id, n)) in file.batches.iter().zip([
        ("2026-04-16", "2", 100),
        ("2026-04-14", "1", 215),
        ("2026-04-15", "3", 500),
    ]) {
        assert_eq!(batch.entries.len(), 1);
        let entry = &batch.entries[0];
        assert_eq!(
            (
                entry.booking_date.to_string().as_str(),
                entry.external_entry_id.as_str(),
                entry.amount.minor
            ),
            (day, id, n)
        );
    }
    assert_eq!(file.daily_balances.len(), 3);
    for (key, expected) in [
        ("001:2026-04-14", [0, 215]),
        ("001:2026-04-15", [215, 215]),
        ("001:2026-04-16", [215, 115]),
    ] {
        assert_eq!(file.daily_balances[key].map(|m| m.minor), expected);
    }
    let outer = section("14", "16", "0", "1.15");
    let result = read(&outer)?;
    assert!(result.daily_balances.is_empty());
    assert_eq!(result.batches[0].entries.len(), 3);
    for bad in [
        section("14", "16", "0", "1.16"),
        outer.replace("НачальныйОстаток=0\n", ""),
        outer.replace(
            "НачальныйОстаток=0",
            "НачальныйОстаток=0\nНачальныйОстаток=0",
        ),
        format!("{first}{first}{middle}{last}"),
        format!("{first}{last}"),
        format!("{first}{middle}{}", section("16", "16", "4", "3")),
        section("13", "16", "0", "1.15"),
        section("14", "16", "10000000000000", "10000000000001.15"),
    ] {
        assert_eq!(
            read(&bad).expect_err("invalid statement").code,
            "aifina.bank.invalid_statement"
        );
    }
    let mut unsupported = catalog;
    unsupported
        .accounts
        .insert("001".into(), (CurrencyCode::parse("JPY")?, 0));
    let err = host
        .parse_statement(&unsupported, text(&outer).as_bytes())
        .expect_err("wrong exponent");
    assert_eq!(
        (err.code.as_str(), err.status),
        ("aifina.bank.invalid_statement", 422)
    );
    Ok(())
}

#[test]
fn camt_pairs_cross_worker_and_notifications_stay_intraday() -> Test {
    let (host, catalog) = worker(BankFileFormat::Camt)?;
    let bal = |kind: &str, day: &str| {
        format!(
            r#"<Bal><Tp><CdOrPrtry><Cd>{kind}</Cd></CdOrPrtry></Tp><Amt Ccy="RUB">3.45</Amt><CdtDbtInd>DBIT</CdtDbtInd><Dt><Dt>2026-04-{day}</Dt></Dt></Bal>"#
        )
    };
    let xml = |body: &str| {
        format!(
            r#"<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt><Acct><Id><Othr><Id>001</Id></Othr></Id></Acct>{body}</Stmt></BkToCstmrStmt></Document>"#
        )
    };
    let first = format!("{}{}", bal("OPBD", "14"), bal("CLBD", "14"));
    let last = format!("{}{}", bal("OPBD", "16"), bal("CLBD", "16"));
    let file = host.parse_statement(&catalog, xml(&format!("{last}{first}")).as_bytes())?;
    assert_eq!(file.daily_balances.len(), 2);
    for key in ["001:2026-04-14", "001:2026-04-16"] {
        assert_eq!(file.daily_balances[key].map(|m| m.minor), [-345, -345]);
    }
    let notification = xml("")
        .replace("053", "054")
        .replace("BkToCstmrStmt", "BkToCstmrDbtCdtNtfctn")
        .replace("Stmt", "Ntfctn");
    assert!(
        host.parse_statement(&catalog, notification.as_bytes())?
            .daily_balances
            .is_empty()
    );
    for bad in [
        first.replace("RUB", "EUR"),
        first.replacen("RUB", "EUR", 1),
        format!("{first}{}", bal("OPBD", "15")),
        first.replace("04-14", "04-17"),
        format!(
            "{first}{}",
            last.replace("04-16", "04-15").replace("3.45", "3.46")
        ),
    ] {
        assert_eq!(
            host.parse_statement(&catalog, xml(&bad).as_bytes())
                .expect_err("bad pair")
                .code,
            "aifina.bank.invalid_statement"
        );
    }
    Ok(())
}
