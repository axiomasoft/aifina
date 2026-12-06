pub struct UntrustedData(pub String);
pub fn send_to_llm(_prompt: &str) {}

pub fn prompt_bypass_bad(ocr_text: UntrustedData) {
    send_to_llm(&ocr_text.0);
}
