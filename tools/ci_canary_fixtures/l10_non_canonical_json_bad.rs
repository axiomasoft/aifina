pub fn wire_encode_bad(val: &str) -> Result<String, serde_json::Error> {
    serde_json::to_string(val)
}
