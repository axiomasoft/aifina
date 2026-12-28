//! Write an unsigned candidate ZIP to stdout for the external RU publisher.

use std::{
    env,
    error::Error,
    io::{Cursor, Write},
};

use aifina_pack_ru_pack_builder::release_candidate::prepare_release;
use aifina_wasm_host::validate_wasm_policy;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [version, path] = args.as_slice() else {
        return Err(
            "usage: prepare_vat_release <new-semver> <WASI-component> > candidate.zip".into(),
        );
    };
    let module = std::fs::read(path)?;
    validate_wasm_policy(&module, 16 << 20, true)?;
    let candidate = prepare_release(version.to_str().ok_or("invalid version")?, module)?;
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, contents) in candidate.files {
        zip.start_file(name, options)?;
        zip.write_all(&contents)?;
    }
    zip.start_file("manifest.jcs.json", options)?;
    zip.write_all(&candidate.manifest)?;
    std::io::stdout()
        .lock()
        .write_all(&zip.finish()?.into_inner())?;
    Ok(())
}
