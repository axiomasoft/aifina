//! Real AFSB transport, provider file formats and production quota enforcement.
#![forbid(unsafe_code)]
#[path = "../../aifina-xml-xsd/tests/support/register.rs"]
mod register;
use aifina_parser_sandbox::{
    MAX_IPC_FRAME_BYTES, SandboxedParserHost, resolve_parser_worker_binary,
};
use aifina_ports::tabular::{
    AcquiringFormat::{self, *},
    AcquiringRegistryParserPort,
};
use register::*;
use std::fmt::Write;

fn worker() -> Test<SandboxedParserHost> {
    Ok(SandboxedParserHost::new(
        resolve_parser_worker_binary().ok_or("missing parser worker")?,
        None,
    ))
}
fn rejected(host: &SandboxedParserHost, fmt: AcquiringFormat, input: &[u8], detail: &str) -> Test {
    let e = host
        .parse_acquiring(fmt, input)
        .err()
        .ok_or("accepted invalid registry")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "aifina.bank.invalid_acquiring_registry"),
        "{e}"
    );
    assert!(e.detail.contains(detail), "{e:?}");
    Ok(())
}

#[test]
fn exact_provider_fields_and_malformed_evidence() -> Test {
    let host = worker()?;
    // BIFF8 exported by LibreOffice Calc with all seven CSV columns imported as text.
    let xls = include_bytes!("../../aifina-xml-xsd/tests/support/register.xls");
    for (fmt, bytes) in [
        (Csv, format!("{HEADER}\n{ROW}").into_bytes()),
        (Xls, xls.to_vec()),
        (Xlsx, book(1, "", "40000", "A1:G2")?),
    ] {
        let out = host.parse_acquiring(fmt, &bytes)?;
        assert_eq!(out.registry.slips.len(), 1);
        assert_eq!(out.network_ids["S1"], "0001");
        let s = &out.registry.slips[0];
        assert_eq!(
            (
                s.slip_id.as_str(),
                s.gross_amount.minor,
                s.fee_amount.minor,
                s.gross_amount.currency.as_str(),
                s.is_sbp
            ),
            ("S1", 40000, 1000, "RUB", true)
        );
    }
    rejected(
        &host,
        Xlsx,
        &book(2, "", "40000", "A1:G2")?,
        "expected one worksheet",
    )?;
    rejected(
        &host,
        Xlsx,
        &book(1, "E2", "40000", "A1:G2")?,
        "missing register cell",
    )?;
    rejected(
        &host,
        Xlsx,
        &book(1, "", "40000.01", "A1:G2")?,
        "invalid digit",
    )?;
    rejected(
        &host,
        Csv,
        format!("{HEADER}\n{ROW}\n{ROW}").as_bytes(),
        "inconsistent register evidence",
    )?;
    Ok(())
}

#[test]
fn complete_grids_include_the_header() -> Test {
    let host = worker()?;
    let mut csv = format!("{HEADER}\n");
    for i in 1..=71427 {
        writeln!(csv, "2026-04-13,S{i},{i},40000,1000,RUB,true")?;
    }
    assert_eq!(csv.lines().count() * 7, 499996);
    let result = host.parse_acquiring(Csv, csv.as_bytes())?;
    assert_eq!(result.registry.slips.len(), 71427);
    assert_eq!(result.network_ids["S71427"], "71427");
    csv.push_str("2026-04-13,S71428,71428,40000,1000,RUB,true\n");
    assert_eq!(csv.lines().count() * 7, 500003);
    rejected(&host, Csv, csv.as_bytes(), "register dimensions")
}

#[test]
fn unpacked_limit_below_ipc_ceiling() -> Test {
    let host = worker()?;
    assert_eq!(MAX_IPC_FRAME_BYTES, 67108864);
    let bytes = padded(134217729)?;
    assert!(bytes.len() < MAX_IPC_FRAME_BYTES);
    rejected(&host, Xlsx, &bytes, "total unpacked limit of 134217728")?;
    let e = host
        .parse_acquiring(Csv, &vec![0; 67108865])
        .err()
        .ok_or("accepted oversized frame")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (413, "aifina.parser.payload_too_large")
    );
    Ok(())
}
