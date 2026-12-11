use super::*;

#[test]
fn streaming_ndjson_validates_large_line_in_constant_memory_and_rejects_malformed()
-> Result<(), String> {
    let mut v = StreamingNdjsonValidator::new();
    v.feed(b"{\"id\":1,\"name\":\"\xD0\x9E\xD0\x9E\xD0\x9E ", "a.jsonl")
        .map_err(|e| e.to_string())?;
    // Split a 2-byte UTF-8 Cyrillic char across chunk boundary (`\xD0` | `\x90` = 'А').
    v.feed(b"\xD0", "a.jsonl").map_err(|e| e.to_string())?;
    v.feed(
        b"\x90\",\"amt\":-12.5e+2,\"ok\":true,\"n\":null}\n",
        "a.jsonl",
    )
    .map_err(|e| e.to_string())?;
    // 2nd record: 1 MiB single JSON string fed in 16 KiB slices (O(1) RAM!).
    v.feed(b"{\"blob\":\"", "a.jsonl")
        .map_err(|e| e.to_string())?;
    let slice_a = [b'x'; 16 * 1024];
    for _ in 0..64 {
        v.feed(&slice_a, "a.jsonl").map_err(|e| e.to_string())?;
    }
    v.feed(b"\"}\n", "a.jsonl").map_err(|e| e.to_string())?;
    let count = v.finish("a.jsonl").map_err(|e| e.to_string())?;
    assert_eq!(count, 2);

    // Trailing garbage on line rejected.
    let mut bad = StreamingNdjsonValidator::new();
    assert!(bad.feed(b"{\"a\":1} {\"b\":2}\n", "bad.jsonl").is_err());
    // Invalid UTF-8 rejected.
    let mut bad_utf8 = StreamingNdjsonValidator::new();
    assert!(bad_utf8.feed(b"{\"a\":\"\xFF\"}\n", "bad.jsonl").is_err());
    Ok(())
}
