//! Grayscale scan normalization and page-aligned PDF volumes.

use aifina_core::ProblemDetails;
use lopdf::{Document, Object, Stream, dictionary};
use sha2::{Digest, Sha256};

/// Maximum serialized size of a scan volume.
pub const MAX_VOLUME_BYTES: usize = 60 * 1024 * 1024;

fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

/// Validate a portable attachment basename, counting Unicode characters.
pub fn validate_filename(name: &str) -> Result<(), ProblemDetails> {
    if name.trim().is_empty()
        || name.trim() != name
        || name.chars().count() > 100
        || name.starts_with('.')
        || name.ends_with('.')
        || name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
    {
        return Err(invalid("invalid attachment filename"));
    }
    Ok(())
}

/// One normalized page in row-major, eight-bit grayscale.
pub struct GrayPage {
    width: u32,
    height: u32,
    dpi: u16,
    pixels: Vec<u8>,
}

impl GrayPage {
    /// Output image geometry and resolution.
    pub fn geometry(&self) -> (u32, u32, u16) {
        (self.width, self.height, self.dpi)
    }

    /// Gray samples from black (0) to white (255).
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Normalize RGB8 pixels using integer luma and nearest-neighbour scaling.
    pub fn from_rgb(
        width: u32,
        height: u32,
        source_dpi: u16,
        rgb: &[[u8; 3]],
    ) -> Result<Self, ProblemDetails> {
        if width == 0
            || height == 0
            || source_dpi == 0
            || u64::from(width) * u64::from(height) != rgb.len() as u64
        {
            return Err(invalid(
                "scan dimensions, pixel count or resolution invalid",
            ));
        }
        let dpi = source_dpi.clamp(150, 300);
        let scaled = |n| {
            u32::try_from(
                ((u64::from(n) * u64::from(dpi) + u64::from(source_dpi) / 2)
                    / u64::from(source_dpi))
                .max(1),
            )
            .map_err(invalid)
        };
        let (w, h) = (scaled(width)?, scaled(height)?);
        let len = u64::from(w) * u64::from(h);
        if len > MAX_VOLUME_BYTES as u64 {
            return Err(invalid("single grayscale page exceeds volume limit"));
        }
        let mut pixels = Vec::with_capacity(len as usize);
        for y in 0..h {
            let row = (u64::from(y) * u64::from(height) / u64::from(h)) * u64::from(width);
            for x in 0..w {
                let col = u64::from(x) * u64::from(width) / u64::from(w);
                let [r, g, b] = rgb[(row + col) as usize].map(u32::from);
                pixels.push(((299 * r + 587 * g + 114 * b + 500) / 1000) as u8);
            }
        }
        Ok(Self {
            width: w,
            height: h,
            dpi,
            pixels,
        })
    }
}

/// Independently readable PDF plus SHA-256 of exactly its serialized bytes.
pub struct ScanVolume {
    /// Sequential volume identifier, starting at `vol_001`.
    pub name: String,
    /// PDF containing whole pages in source order.
    pub bytes: Vec<u8>,
    /// Digest for the submission inventory.
    pub sha256: [u8; 32],
}

// Express physical dimensions in thousandths of a PDF point without binary rounding.
fn points(samples: u32, dpi: u16) -> String {
    let n = (u64::from(samples) * 72_000 + u64::from(dpi) / 2) / u64::from(dpi);
    format!("{}.{:03}", n / 1000, n % 1000)
}

fn pdf(pages: &[GrayPage]) -> Result<Vec<u8>, ProblemDetails> {
    let mut doc = Document::with_version("1.4");
    let parent = doc.new_object_id();
    let mut kids = Vec::with_capacity(pages.len());
    for page in pages {
        let w = points(page.width, page.dpi);
        let h = points(page.height, page.dpi);
        let image = doc.add_object(Stream::new(dictionary! {
            "Type"=>"XObject", "Subtype"=>"Image", "ColorSpace"=>"DeviceGray",
            "BitsPerComponent"=>8, "Width"=>i64::from(page.width), "Height"=>i64::from(page.height)
        }, page.pixels.clone()));
        let contents = doc.add_object(Stream::new(
            dictionary! {},
            format!("q {w} 0 0 {h} 0 0 cm /Scan Do Q\n").into_bytes(),
        ));
        let extent = |n| (i64::from(n) * 72 + i64::from(page.dpi) - 1) / i64::from(page.dpi);
        let id = doc.add_object(dictionary!{
            "Type"=>"Page", "Parent"=>parent, "Contents"=>contents,
            "MediaBox"=>vec![0.into(),0.into(),extent(page.width).into(),extent(page.height).into()],
            "Resources"=>dictionary!{"XObject"=>dictionary!{"Scan"=>image}}
        });
        kids.push(Object::Reference(id));
    }
    doc.objects.insert(
        parent,
        dictionary! {"Type"=>"Pages","Count"=>kids.len() as i64,"Kids"=>kids}.into(),
    );
    let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>parent});
    doc.trailer.set("Root", root);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).map_err(invalid)?;
    Ok(bytes)
}

/// Partition into whole-page PDFs. A smaller transport limit may be requested.
pub fn split_volumes(
    mut pages: &[GrayPage],
    limit: usize,
) -> Result<Vec<ScanVolume>, ProblemDetails> {
    if pages.is_empty() || !(1..=MAX_VOLUME_BYTES).contains(&limit) {
        return Err(invalid("invalid page batch or volume limit"));
    }
    let mut volumes = Vec::new();
    while !pages.is_empty() {
        if volumes.len() >= 999 {
            return Err(invalid("volume count exceeds transport limit"));
        }
        // Every uncompressed page has at least its raw samples and one PDF
        // image dictionary. Bound the candidate before allocating PDF objects.
        let mut minimum_bytes = 0;
        let upper = pages
            .iter()
            .take_while(|page| {
                minimum_bytes += page.pixels.len() + 64;
                minimum_bytes <= limit
            })
            .count();
        let mut low = 1;
        let mut high = upper;
        let mut count = upper;
        let mut best = None;
        while low <= high {
            let bytes = pdf(&pages[..count])?;
            if bytes.len() <= limit {
                best = Some((count, bytes));
                low = count + 1;
            } else {
                high = count - 1;
            }
            count = low.midpoint(high);
        }
        let (count, bytes) =
            best.ok_or_else(|| invalid("a page exceeds the serialized volume limit"))?;
        volumes.push(ScanVolume {
            name: format!("vol_{:03}", volumes.len() + 1),
            sha256: Sha256::digest(&bytes).into(),
            bytes,
        });
        pages = &pages[count..];
    }
    Ok(volumes)
}
