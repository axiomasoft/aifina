use super::*;

#[test]
fn streaming_xml_rejects_oversized_event_before_consuming_full_stream() -> Result<(), String> {
    struct CountingGiantXml {
        pos: usize,
        bytes_read: usize,
    }
    impl Read for CountingGiantXml {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            const PREFIX: &[u8] =
                b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><Message><Format>1.16</Format><Body><Big>";
            const TOTAL_A: usize = 4 * 1024 * 1024;
            let mut written = 0;
            while written < buf.len() {
                if self.pos < PREFIX.len() {
                    buf[written] = PREFIX[self.pos];
                    self.pos += 1;
                    written += 1;
                } else if self.pos < PREFIX.len() + TOTAL_A {
                    buf[written] = b'A';
                    self.pos += 1;
                    written += 1;
                } else {
                    break;
                }
            }
            self.bytes_read += written;
            Ok(written)
        }
    }

    let mut src = CountingGiantXml {
        pos: 0,
        bytes_read: 0,
    };
    let err = inspect_enterprise_data_xml_reader(&mut src)
        .err()
        .ok_or_else(|| "4 MiB single XML event must be rejected".to_owned())?;
    assert!(matches!(err, XmlXsdError::XmlMalformedOrEncoding(_)));
    // Must abort right around MAX_XML_EVENT_BYTES + BufReader chunk, well below the 4 MiB payload!
    assert!(
        src.bytes_read < 512 * 1024,
        "stream consumed {} bytes instead of aborting early at MAX_XML_EVENT_BYTES",
        src.bytes_read
    );
    Ok(())
}
