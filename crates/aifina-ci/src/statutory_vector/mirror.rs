use super::{
    BTreeMap, BTreeSet, CiError, Deserialize, Digest, Path, Sha256, canonical, fs, invalid,
};
pub(crate) fn mirror(dir: &Path) -> Result<BTreeSet<String>, CiError> {
    #[derive(Deserialize)]
    struct Mirror {
        files: BTreeMap<String, Entry>,
    }
    #[derive(Deserialize)]
    struct Entry {
        sha256: String,
    }
    let dir = dir.join("xsd_mirror");
    let path = dir.join("xsd_manifest.lock.json");
    if !dir.symlink_metadata().map_err(invalid)?.is_dir()
        || !path.symlink_metadata().map_err(invalid)?.is_file()
    {
        return Err(invalid("invalid XSD mirror or lock"));
    }
    let (value, bytes) = canonical(&path)?;
    // Pin the reviewed third-party snapshot. An edited lock cannot authorize new schemas.
    if hex::encode(Sha256::digest(bytes))
        != "f32a5dd32612f5757d5cdf769a9b117e5e4b429125822cf7e6c808cff4f26749"
    {
        return Err(invalid("unrecognized XSD lock"));
    }
    let lock: Mirror = serde_json::from_value(value).map_err(invalid)?;
    let mut names = BTreeSet::new();
    for file in fs::read_dir(&dir).map_err(invalid)? {
        let file = file.map_err(invalid)?;
        let name = file
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid schema filename"))?;
        if name == "xsd_manifest.lock.json" {
            continue;
        }
        let entry = lock
            .files
            .get(&name)
            .ok_or_else(|| invalid("unlisted XSD"))?;
        if !file.file_type().map_err(invalid)?.is_file()
            || !name.ends_with(".xsd")
            || hex::encode(Sha256::digest(fs::read(file.path()).map_err(invalid)?)) != entry.sha256
        {
            return Err(invalid("invalid XSD inventory entry"));
        }
        names.insert(name);
    }
    if names.len() != lock.files.len() || names.is_empty() {
        return Err(invalid("incomplete XSD inventory"));
    }
    Ok(names)
}
