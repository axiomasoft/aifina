use super::*;

#[test]
fn afmig_streaming_unpack_verifies_v1_schema_digests_symlink_guard_and_rollback()
-> Result<(), String> {
    let jsonl = b"{\"account\":\"51\",\"debit_minor\":100000,\"credit_minor\":0}\n{\"account\":\"62.01\",\"debit_minor\":50000,\"credit_minor\":0}\n";
    let ed_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Message xmlns:msg="http://www.1c.ru/SSL/Exchange/Message">
  <Header><Format>http://v8.1c.ru/edi/edi_stnd/EnterpriseData/1.16</Format></Header>
  <Body>
    <Документ.РеализацияТоваровУслуг/>
    <Справочник.Контрагенты/>
  </Body>
</Message>"#
        .as_bytes();

    // Also test deceptive UTF-8 header with CP1251 Cyrillic payload + control char 0x07 (ADR-055).
    let (deceptive_body, _, _) = WINDOWS_1251.encode(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Message><Header><Format>1.18</Format></Header><Body><Справочник>\x07ООО Ромашка</Справочник></Body></Message>",
    );
    let decoded_lenient = decode_xml_1c_lenient(&deceptive_body).map_err(|e| e.to_string())?;
    assert_eq!(decoded_lenient.encoding, DetectedEncoding::Windows1251);
    assert_eq!(decoded_lenient.sanitized_control_bytes, 1);
    let ed_summary = inspect_enterprise_data_xml(&deceptive_body).map_err(|e| e.to_string())?;
    assert_eq!(ed_summary.format_version, "1.18");
    assert_eq!(ed_summary.object_count, 1);

    let jsonl_sha = hex::encode(Sha256::digest(jsonl));
    let jsonl_b3 = blake3::hash(jsonl).to_hex().to_string();
    let xml_sha = hex::encode(Sha256::digest(ed_xml));

    // Blocker 4: Canonical `extraction-manifest.v1.schema.json` format!
    let manifest = format!(
        r#"{{
  "schema_version": "1.0.0",
  "package_format": "afmig/1",
  "extraction_id": "9f4b2c10-d83a-4e19-9a77-51c208e4b001",
  "extracted_at_utc": "2026-01-02T08:15:42.120Z",
  "extractor_version": "2.0.0",
  "donor_infobase": {{
    "config_name": "БухгалтерияПредприятия",
    "donor_topology": "ACCOUNTING_SINGLE"
  }},
  "files": [
    {{
      "archive_path": "opening_balances/osv.jsonl",
      "role": "CONTROL_OSV",
      "row_count": 2,
      "uncompressed_bytes": {},
      "sha256": "{jsonl_sha}",
      "blake3": "{jsonl_b3}",
      "sum_debit_minor_str": "150000",
      "sum_credit_minor_str": "0"
    }},
    {{
      "archive_path": "enterprise/ed.xml",
      "role": "NSI_COUNTERPARTIES",
      "row_count": 2,
      "uncompressed_bytes": {},
      "sha256": "{xml_sha}",
      "sum_debit_minor_str": "0",
      "sum_credit_minor_str": "0"
    }}
  ]
}}"#,
        jsonl.len(),
        ed_xml.len()
    );

    let build_zip =
        |manifest_str: &str, extra_undeclared: Option<(&str, &[u8])>| -> Result<Vec<u8>, String> {
            let mut cursor = Cursor::new(Vec::new());
            {
                let mut writer = ZipWriter::new(&mut cursor);
                writer
                    .start_file("manifest.json", SimpleFileOptions::default())
                    .map_err(|e| e.to_string())?;
                writer
                    .write_all(manifest_str.as_bytes())
                    .map_err(|e| e.to_string())?;
                writer
                    .start_file("opening_balances/osv.jsonl", SimpleFileOptions::default())
                    .map_err(|e| e.to_string())?;
                writer.write_all(jsonl).map_err(|e| e.to_string())?;
                writer
                    .start_file("enterprise/ed.xml", SimpleFileOptions::default())
                    .map_err(|e| e.to_string())?;
                writer.write_all(ed_xml).map_err(|e| e.to_string())?;
                if let Some((extra_name, extra_bytes)) = extra_undeclared {
                    writer
                        .start_file(extra_name, SimpleFileOptions::default())
                        .map_err(|e| e.to_string())?;
                    writer.write_all(extra_bytes).map_err(|e| e.to_string())?;
                }
                writer.finish().map_err(|e| e.to_string())?;
            }
            Ok(cursor.into_inner())
        };

    let good_zip = build_zip(&manifest, None)?;
    let report =
        unpack_afmig_bytes(&good_zip, &AfmigUnpackPolicy::default()).map_err(|e| e.to_string())?;
    assert_eq!(report.manifest_schema, "afmig/1@1.0.0");
    assert_eq!(report.chunks.len(), 2);
    assert_eq!(report.chunks[0].record_count, 2);
    assert_eq!(report.chunks[1].record_count, 2);
    assert_eq!(
        report.chunks[1].enterprise_data_version.as_deref(),
        Some("1.16")
    );

    // Major 8: Streaming directly from file path (`unpack_afmig_file_to_staging_dir`) works cleanly!
    let tmp_base = make_temp_test_dir("afmig_file_stream")?;
    let archive_path = tmp_base.join("export.afmig");
    let staging_ok = tmp_base.join("staging_ok");
    fs::write(&archive_path, &good_zip).map_err(|e| e.to_string())?;
    let file_report =
        unpack_afmig_file_to_staging_dir(&archive_path, &staging_ok, &AfmigUnpackPolicy::default())
            .map_err(|e| e.to_string())?;
    assert_eq!(file_report.chunks.len(), 2);
    assert!(staging_ok.join("opening_balances/osv.jsonl").exists());

    // Major 6a: Tampered manifest digest -> status 61 AND staging_dir MUST remain clean (atomic rollback)!
    let bad_manifest = manifest.replace(
        &jsonl_sha,
        "0000000000000000000000000000000000000000000000000000000000000000",
    );
    let bad_zip = build_zip(&bad_manifest, None)?;
    let staging_rollback = tmp_base.join("staging_rollback");
    let bad_err =
        unpack_afmig_to_staging_dir(&bad_zip, &staging_rollback, &AfmigUnpackPolicy::default())
            .err()
            .ok_or_else(|| "expected SHA-256 mismatch error".to_owned())?;
    assert_eq!(
        bad_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );
    assert!(
        !staging_rollback.join("opening_balances/osv.jsonl").exists(),
        "failed digest verification must leave zero unverified files in staging"
    );

    // Major 6b: Undeclared extra file in archive -> rejected with status 61!
    let undeclared_zip = build_zip(&manifest, Some(("sneaky/undeclared.jsonl", b"{}\n")))?;
    let und_err = unpack_afmig_bytes(&undeclared_zip, &AfmigUnpackPolicy::default())
        .err()
        .ok_or_else(|| "expected undeclared file rejection".to_owned())?;
    assert_eq!(
        und_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );

    // Major 6c: Manifest entry without ANY digest (neither sha256 nor blake3) -> rejected with status 61!
    let no_hash_manifest = format!(
        r#"{{
  "schema_version": "1.0.0",
  "package_format": "afmig/1",
  "files": [
    {{ "archive_path": "opening_balances/osv.jsonl", "uncompressed_bytes": {} }},
    {{ "archive_path": "enterprise/ed.xml", "sha256": "{xml_sha}" }}
  ]
}}"#,
        jsonl.len()
    );
    let no_hash_zip = build_zip(&no_hash_manifest, None)?;
    let no_hash_err = unpack_afmig_bytes(&no_hash_zip, &AfmigUnpackPolicy::default())
        .err()
        .ok_or_else(|| "expected missing digest rejection".to_owned())?;
    assert_eq!(
        no_hash_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );

    // Major 7: Pre-existing symlink at target filename inside staging_dir -> blocked with status 30
    // and victim file outside staging MUST remain untouched!
    #[cfg(unix)]
    {
        let victim_file = tmp_base.join("outside_victim.txt");
        fs::write(&victim_file, b"DO_NOT_OVERWRITE").map_err(|e| e.to_string())?;
        let staging_sym = tmp_base.join("staging_symlink");
        fs::create_dir_all(staging_sym.join("opening_balances")).map_err(|e| e.to_string())?;
        std::os::unix::fs::symlink(&victim_file, staging_sym.join("opening_balances/osv.jsonl"))
            .map_err(|e| e.to_string())?;

        let sym_err =
            unpack_afmig_to_staging_dir(&good_zip, &staging_sym, &AfmigUnpackPolicy::default())
                .err()
                .ok_or_else(|| "expected symlink target escape rejection".to_owned())?;
        assert_eq!(
            sym_err.ffi_status_code(),
            AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
        );
        assert_eq!(
            fs::read(&victim_file).map_err(|e| e.to_string())?,
            b"DO_NOT_OVERWRITE"
        );
    }

    // Round 2 Major 4: `require_manifest: false` MUST be rejected unconditionally (never commit unmanifested!).
    let mut unmanifested_buf = Cursor::new(Vec::new());
    {
        let mut w = ZipWriter::new(&mut unmanifested_buf);
        w.start_file("opening_balances/osv.jsonl", SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        w.write_all(jsonl).map_err(|e| e.to_string())?;
        w.finish().map_err(|e| e.to_string())?;
    }
    let unmanifested_zip = unmanifested_buf.into_inner();
    let bypass_policy = AfmigUnpackPolicy {
        require_manifest: false,
        ..AfmigUnpackPolicy::default()
    };
    let unman_err = unpack_afmig_bytes(&unmanifested_zip, &bypass_policy)
        .err()
        .ok_or_else(|| "require_manifest=false must be rejected".to_owned())?;
    assert_eq!(
        unman_err.ffi_status_code(),
        AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID
    );

    // Major 9: Sub-64KiB high-ratio ZIP bomb (32 KiB zeros -> ~60 bytes) MUST be rejected with
    // status 30, AND an inflated caller policy (u64::MAX / usize::MAX / 999_999) MUST be clamped!
    let small_bomb = build_forged_zip_bomb(32 * 1024, 128)?;
    let inflated_policy = AfmigUnpackPolicy {
        max_unpacked_bytes: u64::MAX,
        max_compression_ratio: 999_999,
        max_entries: usize::MAX,
        require_manifest: true,
    };
    let bomb_err = unpack_afmig_bytes(&small_bomb, &inflated_policy)
        .err()
        .ok_or_else(|| {
            "expected sub-64KiB high-ratio bomb rejection despite inflated policy".to_owned()
        })?;
    assert_eq!(
        bomb_err.ffi_status_code(),
        AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL
    );

    let _ = fs::remove_dir_all(&tmp_base);
    Ok(())
}
