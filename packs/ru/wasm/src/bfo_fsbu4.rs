//! Pack-owned mapping for annual capital and cash presentation.
use crate::json::{JVal, parse_json};
use alloc::string::String;

/// Resolve supported postable account codes, including subaccounts.
/// Missing mappings require a richer statement profile before filing.
pub fn mapped_line(account: &str) -> Option<String> {
    let JVal::Object(map) = parse_json(include_str!(
        "../../atcp/forms/fns/0710099_511/mapping.json"
    ))
    .ok()?
    else {
        return None;
    };
    let mut code = account;
    loop {
        if let Some(JVal::Str(line)) = map.get(code) {
            return Some(line.clone());
        }
        code = code.rsplit_once('.')?.0;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn bfo_mapped_accounts() {
        assert_eq!(super::mapped_line("51.01").as_deref(), Some("1250"));
        assert_eq!(super::mapped_line("75.01").as_deref(), Some("1230"));
        assert_eq!(super::mapped_line("55.04"), None);
    }
}
