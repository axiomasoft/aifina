// Shared by the SQLite and PostgreSQL advance-storage checks.
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};

pub(super) fn deployed(dialect: &str) -> Result<String, Box<dyn std::error::Error>> {
    // Exact 0003 files from the supplied 4b93e13 slice base.
    let digest = match dialect {
        "sqlite" => "392e1f03b1ca180f553fa8f2afffa9d9caa4d7ad7a23309be6c4e98269a97894",
        "pg" => "860839ab99acb1638fe84c3d3359534c745524ab9f96bd837953a7d27a2bde13",
        _ => return Err("unknown VAT fixture dialect".into()),
    };
    let mut baseline = String::new();
    zip::ZipArchive::new(Cursor::new(include_bytes!("deployed.zip")))?
        .by_name(&format!("{dialect}.sql"))?
        .read_to_string(&mut baseline)?;
    assert_eq!(hex::encode(Sha256::digest(&baseline)), digest);
    Ok(baseline)
}
