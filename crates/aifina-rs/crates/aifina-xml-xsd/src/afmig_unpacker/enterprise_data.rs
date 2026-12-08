use super::*;

/// Summary of an `EnterpriseData 1.5..1.20` XML stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseDataSummary {
    /// Parsed `Format` version string (e.g. `1.16`).
    pub format_version: String,
    /// Detected source encoding (`UTF-8`, `windows-1251`, etc.).
    pub detected_encoding: String,
    /// Count of top-level data objects inside `<Body>`.
    pub object_count: u64,
    /// Count of stripped illegal XML 1.0 control characters.
    pub sanitized_control_bytes: usize,
}

/// Validates that an `EnterpriseData` version string is within `1.5..=1.20`.
fn validate_enterprise_data_version(version: &str) -> Result<(), XmlXsdError> {
    let trimmed = version.trim();
    let (major_str, minor_str) = trimmed.split_once('.').ok_or_else(|| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "invalid EnterpriseData format version '{trimmed}'"
        ))
    })?;
    let major: u32 = major_str.parse().map_err(|_| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "invalid EnterpriseData major version '{trimmed}'"
        ))
    })?;
    let minor_part = minor_str.split('.').next().unwrap_or(minor_str);
    let minor: u32 = minor_part.parse().map_err(|_| {
        XmlXsdError::AfmigContainerInvalid(format!(
            "invalid EnterpriseData minor version '{trimmed}'"
        ))
    })?;
    if major != 1 || !(5..=20).contains(&minor) {
        return Err(XmlXsdError::AfmigContainerInvalid(format!(
            "unsupported EnterpriseData version '{trimmed}' (supported: 1.5..=1.20)"
        )));
    }
    Ok(())
}

// ============================================================================
// True O(1)-Memory Streaming 1C XML Transcoder & EnterpriseData Inspector
// ============================================================================

/// Detects encoding (`UTF-8` vs `windows-1251`) from a bounded initial XML peek buffer,
/// handling deceptive `encoding="UTF-8"` declarations containing CP1251 Cyrillic bytes (`ADR-055`).
fn detect_xml_1c_encoding_from_peek(peek: &[u8]) -> (DetectedEncoding, usize) {
    if peek.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return (DetectedEncoding::Utf8Bom, 3);
    }
    let header_len = peek.len().min(512);
    let header_ascii: String = peek[..header_len]
        .iter()
        .map(|&b| if b < 0x80 { char::from(b) } else { ' ' })
        .collect();
    let lower = header_ascii.to_ascii_lowercase();
    if lower.contains("windows-1251") || lower.contains("cp1251") {
        return (DetectedEncoding::Windows1251, 0);
    }
    // Check if the peek prefix is valid UTF-8 (allowing a possibly split multi-byte sequence at
    // the very end of the peek buffer when peek hit the cap).
    let utf8_ok = match std::str::from_utf8(peek) {
        Ok(_) => true,
        Err(err) => err.error_len().is_none() && peek.len() == XML_ENCODING_PEEK_BYTES,
    };
    if utf8_ok {
        (DetectedEncoding::Utf8, 0)
    } else {
        (DetectedEncoding::Windows1251, 0)
    }
}

/// Streaming `Read` adapter that decodes UTF-8 or `windows-1251` and strips illegal XML 1.0
/// control bytes (`< 0x20` other than `\t`, `\n`, `\r`) in `O(1)` memory (`64 KiB` buffers).
struct StreamingXml1cReader<R: Read> {
    inner: R,
    peek_buf: Vec<u8>,
    peek_pos: usize,
    encoding: DetectedEncoding,
    cp1251_decoder: Option<Decoder>,
    in_buf: Vec<u8>,
    out_buf: Vec<u8>,
    out_pos: usize,
    eof: bool,
    sanitized_control_bytes: usize,
}

impl<R: Read> StreamingXml1cReader<R> {
    fn new(mut inner: R) -> Result<Self, XmlXsdError> {
        let mut peek = Vec::with_capacity(XML_ENCODING_PEEK_BYTES);
        let mut tmp = [0u8; 1024];
        while peek.len() < XML_ENCODING_PEEK_BYTES {
            let need = (XML_ENCODING_PEEK_BYTES - peek.len()).min(tmp.len());
            let n = inner.read(&mut tmp[..need]).map_err(|err| {
                XmlXsdError::XmlMalformedOrEncoding(format!("I/O error peeking XML header: {err}"))
            })?;
            if n == 0 {
                break;
            }
            peek.extend_from_slice(&tmp[..n]);
        }

        let (encoding, skip_bom) = detect_xml_1c_encoding_from_peek(&peek);
        let cp1251_decoder = if encoding == DetectedEncoding::Windows1251 {
            Some(WINDOWS_1251.new_decoder_without_bom_handling())
        } else {
            None
        };

        Ok(Self {
            inner,
            peek_buf: peek,
            peek_pos: skip_bom,
            encoding,
            cp1251_decoder,
            in_buf: vec![0u8; STREAM_CHUNK_BYTES],
            out_buf: Vec::with_capacity(STREAM_CHUNK_BYTES * 2),
            out_pos: 0,
            eof: false,
            sanitized_control_bytes: 0,
        })
    }

    fn read_raw_chunk(&mut self) -> io::Result<usize> {
        if self.peek_pos < self.peek_buf.len() {
            let avail = self.peek_buf.len() - self.peek_pos;
            let n = avail.min(self.in_buf.len());
            self.in_buf[..n].copy_from_slice(&self.peek_buf[self.peek_pos..self.peek_pos + n]);
            self.peek_pos += n;
            return Ok(n);
        }
        self.inner.read(&mut self.in_buf)
    }

    fn refill(&mut self) -> io::Result<()> {
        self.out_buf.clear();
        self.out_pos = 0;
        if self.eof {
            return Ok(());
        }

        let n = self.read_raw_chunk()?;
        if n == 0 {
            self.eof = true;
            if let Some(ref mut dec) = self.cp1251_decoder {
                let mut tail = [0u8; 64];
                let (_, _, written, _) = dec.decode_to_utf8(&[], &mut tail, true);
                for &b in &tail[..written] {
                    if b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r' {
                        self.sanitized_control_bytes += 1;
                    } else {
                        self.out_buf.push(b);
                    }
                }
            }
            return Ok(());
        }

        if let Some(ref mut dec) = self.cp1251_decoder {
            // Each CP1251 byte expands to at most 2 UTF-8 bytes (3 for replacement).
            let mut decoded = vec![0u8; n.saturating_mul(3).saturating_add(16)];
            let mut src_off = 0usize;
            while src_off < n {
                let (_, read_count, written, _) =
                    dec.decode_to_utf8(&self.in_buf[src_off..n], &mut decoded, false);
                for &b in &decoded[..written] {
                    if b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r' {
                        self.sanitized_control_bytes += 1;
                    } else {
                        self.out_buf.push(b);
                    }
                }
                src_off = src_off.saturating_add(read_count.max(1));
            }
        } else {
            for &b in &self.in_buf[..n] {
                if b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r' {
                    self.sanitized_control_bytes += 1;
                } else {
                    self.out_buf.push(b);
                }
            }
        }

        Ok(())
    }
}

impl<R: Read> Read for StreamingXml1cReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.out_pos >= self.out_buf.len() {
            if self.eof {
                return Ok(0);
            }
            self.refill()?;
        }
        let avail = self.out_buf.len() - self.out_pos;
        let to_copy = avail.min(buf.len());
        buf[..to_copy].copy_from_slice(&self.out_buf[self.out_pos..self.out_pos + to_copy]);
        self.out_pos += to_copy;
        Ok(to_copy)
    }
}

/// `BufRead` adapter that enforces a hard per-event byte budget BEFORE `quick-xml` can grow its
/// internal event buffer beyond `max_event_bytes` (strict O(1) peak RAM regardless of chunk size).
struct BoundedEventBufRead<B> {
    inner: B,
    bytes_in_event: usize,
    max_event_bytes: usize,
}

impl<B> BoundedEventBufRead<B> {
    fn new(inner: B, max_event_bytes: usize) -> Self {
        Self {
            inner,
            bytes_in_event: 0,
            max_event_bytes,
        }
    }

    fn reset_event_budget(&mut self) {
        self.bytes_in_event = 0;
    }

    fn into_inner(self) -> B {
        self.inner
    }
}

impl<B: Read> Read for BoundedEventBufRead<B> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.bytes_in_event > self.max_event_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "EnterpriseData XML event exceeds hard 256 KiB ceiling",
            ));
        }
        let remain = self
            .max_event_bytes
            .saturating_sub(self.bytes_in_event)
            .saturating_add(1);
        let cap = buf.len().min(remain);
        let n = self.inner.read(&mut buf[..cap])?;
        self.bytes_in_event = self.bytes_in_event.saturating_add(n);
        if self.bytes_in_event > self.max_event_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "EnterpriseData XML event exceeds hard 256 KiB ceiling",
            ));
        }
        Ok(n)
    }
}

impl<B: BufRead> BufRead for BoundedEventBufRead<B> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.bytes_in_event > self.max_event_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "EnterpriseData XML event exceeds hard 256 KiB ceiling",
            ));
        }
        let buf = self.inner.fill_buf()?;
        let remain = self
            .max_event_bytes
            .saturating_sub(self.bytes_in_event)
            .saturating_add(1);
        Ok(&buf[..buf.len().min(remain)])
    }

    fn consume(&mut self, amt: usize) {
        self.inner.consume(amt);
        self.bytes_in_event = self.bytes_in_event.saturating_add(amt);
    }
}

/// Inspects an `EnterpriseData 1.5..1.20` XML stream in strict `O(1)` memory via `quick-xml`
/// streaming, handling UTF-8/CP1251 auto-detection & control-byte sanitization while rejecting
/// `<!DOCTYPE`, `<!ENTITY`, and single XML events exceeding `MAX_XML_EVENT_BYTES` BEFORE buffer
/// growth.
pub fn inspect_enterprise_data_xml_reader<R: Read>(
    source: R,
) -> Result<EnterpriseDataSummary, XmlXsdError> {
    let xml_stream = StreamingXml1cReader::new(source)?;
    let detected_encoding = xml_stream.encoding.as_label().to_owned();
    let buf_reader = BufReader::with_capacity(STREAM_CHUNK_BYTES, xml_stream);
    let bounded_reader = BoundedEventBufRead::new(buf_reader, MAX_XML_EVENT_BYTES);
    let mut reader = Reader::from_reader(bounded_reader);
    reader.config_mut().trim_text(true);

    let mut event_buf = Vec::with_capacity(4096);
    let mut depth: usize = 0;
    let mut in_body = false;
    let mut body_depth: usize = 0;
    let mut in_format = false;
    let mut format_version: Option<String> = None;
    let mut object_count: u64 = 0;

    loop {
        event_buf.clear();
        if event_buf.capacity() > STREAM_CHUNK_BYTES {
            event_buf.shrink_to(4096);
        }
        reader.get_mut().reset_event_budget();
        let ev = reader.read_event_into(&mut event_buf).map_err(|err| {
            XmlXsdError::XmlMalformedOrEncoding(format!("malformed EnterpriseData XML: {err}"))
        })?;
        if reader.get_ref().bytes_in_event > MAX_XML_EVENT_BYTES {
            return Err(XmlXsdError::XmlMalformedOrEncoding(
                "EnterpriseData XML event exceeds hard 256 KiB ceiling".to_owned(),
            ));
        }
        match ev {
            Event::Start(ref e) => {
                depth += 1;
                let tag = local_name_from_bytes(e.name().as_ref())?;
                if tag == "Format" {
                    in_format = true;
                } else if tag == "Body" {
                    in_body = true;
                    body_depth = depth;
                } else if in_body && depth == body_depth + 1 {
                    object_count = object_count.saturating_add(1);
                }
                for attr_res in e.attributes() {
                    let attr = attr_res.map_err(|err| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "malformed EnterpriseData attribute: {err}"
                        ))
                    })?;
                    let key = local_name_from_bytes(attr.key.as_ref())?;
                    if key == "FormatVersion" || key == "ВерсияФормата" {
                        let val = attr
                            .normalized_value(quick_xml::XmlVersion::default())
                            .map_err(|err| {
                                XmlXsdError::XmlMalformedOrEncoding(format!(
                                    "invalid EnterpriseData attribute value: {err}"
                                ))
                            })?
                            .into_owned();
                        format_version = Some(val);
                    }
                }
            }
            Event::Empty(ref e) => {
                let tag = local_name_from_bytes(e.name().as_ref())?;
                if in_body && depth == body_depth {
                    object_count = object_count.saturating_add(1);
                }
                if tag == "Message" {
                    for attr_res in e.attributes() {
                        let attr = attr_res.map_err(|err| {
                            XmlXsdError::XmlMalformedOrEncoding(format!(
                                "malformed EnterpriseData attribute: {err}"
                            ))
                        })?;
                        let key = local_name_from_bytes(attr.key.as_ref())?;
                        if key == "FormatVersion" {
                            let val = attr
                                .normalized_value(quick_xml::XmlVersion::default())
                                .map_err(|err| {
                                    XmlXsdError::XmlMalformedOrEncoding(format!(
                                        "invalid EnterpriseData attribute value: {err}"
                                    ))
                                })?
                                .into_owned();
                            format_version = Some(val);
                        }
                    }
                }
            }
            Event::Text(ref t) => {
                if in_format {
                    let decoded = t.xml10_content().map_err(|err| {
                        XmlXsdError::XmlMalformedOrEncoding(format!(
                            "invalid EnterpriseData text: {err}"
                        ))
                    })?;
                    let text = quick_xml::escape::unescape(&decoded)
                        .map_err(|err| {
                            XmlXsdError::XmlMalformedOrEncoding(format!(
                                "invalid EnterpriseData text entity: {err}"
                            ))
                        })?
                        .into_owned();
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        let ver = trimmed.rsplit('/').next().unwrap_or(trimmed);
                        format_version = Some(ver.to_owned());
                    }
                }
            }
            Event::End(ref e) => {
                let tag = local_name_from_bytes(e.name().as_ref())?;
                if tag == "Format" {
                    in_format = false;
                }
                if in_body && depth == body_depth {
                    in_body = false;
                }
                depth = depth.saturating_sub(1);
            }
            Event::DocType(_) => {
                return Err(XmlXsdError::XmlMalformedOrEncoding(
                    "DOCTYPE forbidden in EnterpriseData XML".to_owned(),
                ));
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let sanitized_control_bytes = reader
        .into_inner()
        .into_inner()
        .into_inner()
        .sanitized_control_bytes;

    let version = format_version.ok_or_else(|| {
        XmlXsdError::AfmigContainerInvalid(
            "EnterpriseData XML missing Format / FormatVersion header".to_owned(),
        )
    })?;
    validate_enterprise_data_version(&version)?;

    Ok(EnterpriseDataSummary {
        format_version: version,
        detected_encoding,
        object_count,
        sanitized_control_bytes,
    })
}

/// Inspects an `EnterpriseData 1.5..1.20` XML byte slice in streaming O(1) memory.
pub fn inspect_enterprise_data_xml(raw_xml: &[u8]) -> Result<EnterpriseDataSummary, XmlXsdError> {
    inspect_enterprise_data_xml_reader(Cursor::new(raw_xml))
}

fn local_name_from_bytes(raw: &[u8]) -> Result<String, XmlXsdError> {
    let s = std::str::from_utf8(raw).map_err(|err| {
        XmlXsdError::XmlMalformedOrEncoding(format!("invalid UTF-8 XML tag: {err}"))
    })?;
    Ok(s.rsplit_once(':').map_or(s, |(_, local)| local).to_owned())
}

#[cfg(test)]
mod tests;
