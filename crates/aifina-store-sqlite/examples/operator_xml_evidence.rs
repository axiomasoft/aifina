//! Offline deployment check. Supply a trusted fixture directory, approved schema SHA-256,
//! parser worker path and approved worker SHA-256, in that order. The directory contains
//! <schema-id>.xsd and <code>.in.xml, <code>.out.xml, <code>.reason.txt for each code.
//! Reason files contain the exact expected UTF-8 text without a trailing newline.
#![forbid(unsafe_code)]
use aifina_parser_sandbox::SandboxedParserHost;
use aifina_ports::{XsdValidator, edo::UniversalMessageCode::*};
use aifina_store_sqlite::engines::universal_messages_us::UniversalMessage;
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

const SCHEMA: &str = "ON_UNIVSOOB_1_997_00_05_01_01";

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [directory, schema_hash, worker, worker_hash] = args.as_slice() else {
        return Err("expected fixture-dir schema-sha256 worker-bin worker-sha256".into());
    };
    let dir = PathBuf::from(directory);
    let schema = fs::read(dir.join(format!("{SCHEMA}.xsd")))?;
    let schema_id = digest(&schema);
    let worker_id = digest(&fs::read(worker)?);
    if Some(schema_id.as_str()) != schema_hash.to_str()
        || Some(worker_id.as_str()) != worker_hash.to_str()
    {
        return Err("unapproved schema or parser worker digest".into());
    }
    // Give the sandbox only the bytes checked above, isolated from the sample files.
    let schemas = tempfile::tempdir()?;
    fs::write(schemas.path().join(format!("{SCHEMA}.xsd")), schema)?;
    let validator = SandboxedParserHost::new(worker.into(), Some(schemas.path().into()));
    for (literal, code) in [
        ("1999", Us1999Receipt),
        ("2007", Us2007MchdHold),
        ("2999", Us2999Clarify),
        ("3999", Us3999Reject),
        ("4002", Us4002Info),
        ("4003", Us4003Structured),
        ("BLRAPN", BlrapnBelarus),
    ] {
        let input = fs::read(dir.join(format!("{literal}.in.xml")))?;
        let output = fs::read(dir.join(format!("{literal}.out.xml")))?;
        let reason = fs::read_to_string(dir.join(format!("{literal}.reason.txt")))?;
        let expected = (!reason.is_empty()).then_some(reason);
        let message = UniversalMessage::decode(&input, &validator, SCHEMA)?;
        if message.code != code
            || message.reason_text != expected
            || message.encode(&validator, SCHEMA)? != output
        {
            return Err(format!("operator sample mismatch for {literal}").into());
        }
        let report = validator.validate(&output, SCHEMA)?;
        if !report.valid || report.schema_id != SCHEMA || !report.violations.is_empty() {
            return Err("operator schema validation failed".into());
        }
        println!(
            "{literal} engine={} worker={worker_id} schema={schema_id} in={} out={}",
            report.engine,
            digest(&input),
            digest(&output)
        );
    }
    Ok(())
}
