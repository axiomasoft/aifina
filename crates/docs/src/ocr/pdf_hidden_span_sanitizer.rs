//! Classify spans from the sandbox PDF display list before exposing text to OCR.

use aifina_core::ProblemDetails;
use aifina_ports::ocr::OcrPage;
use std::ops::Range;

/// Coordinates in milli-points, aligned to the displayed raster after page rotation.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
pub struct Rect {
    /// Left edge.
    pub left: i32,
    /// Bottom edge.
    pub bottom: i32,
    /// Right edge.
    pub right: i32,
    /// Top edge.
    pub top: i32,
}

impl Rect {
    fn intersects(self, other: Self) -> bool {
        self.left.max(other.left) < self.right.min(other.right)
            && self.bottom.max(other.bottom) < self.top.min(other.top)
    }
}

/// Text and effective paint attributes supplied by the PDF decoder.
#[derive(Debug, serde::Deserialize)]
pub struct PdfSpan {
    /// Text of this run.
    pub text: String,
    /// Foreground/background contrast ratio in thousandths.
    pub contrast_milli: u32,
    /// Effective opacity (0 transparent, 255 opaque).
    pub opacity: u8,
    /// Effective font size in milli-points.
    pub font_millipt: u32,
    /// PDF text rendering mode.
    pub render_mode: u8,
    /// Span bounds in page coordinates.
    pub bounds: Rect,
}

/// Bounded decoder output; RGB is the visible page raster, independent of extracted text.
pub struct DecodedPage {
    /// Raster width.
    pub width: u32,
    /// Raster height.
    pub height: u32,
    /// Row-major RGB samples.
    pub pixels: Vec<[u8; 3]>,
    /// Effective PDF crop box.
    pub crop: Rect,
    /// Candidate text runs.
    pub spans: Vec<PdfSpan>,
}

/// Clip an interval and round its pixel coverage outward at both ends.
fn pixel_range(low: i32, high: i32, min: i32, max: i32, extent: u32) -> Range<usize> {
    let denominator = u64::from(max.abs_diff(min));
    let scaled = |v: i32| u64::from(v.clamp(min, max).abs_diff(min)) * u64::from(extent);
    (scaled(low) / denominator) as usize..scaled(high).div_ceil(denominator) as usize
}

impl DecodedPage {
    /// Remove hidden text. Mask its painted footprint before any OCR image enhancement.
    /// Transparent and non-painting overlays leave underlying visible pixels intact.
    pub fn strip_hidden_spans(
        mut self,
        remaining_mask_bytes: &mut u64,
    ) -> Result<(OcrPage, usize), ProblemDetails> {
        let crop = self.crop;
        if !crop.intersects(crop)
            || self.pixels.is_empty()
            || self.pixels.len() as u64 != u64::from(self.width) * u64::from(self.height)
        {
            return Err(crate::invalid("invalid OCR page geometry"));
        }
        let count = self.spans.len();
        let mut text = Vec::new();
        for span in self.spans {
            let b = span.bounds;
            if span.opacity == 0
                || !matches!(span.render_mode, 0..=2 | 4..=6)
                || !crop.intersects(b)
            {
                continue;
            }
            if span.contrast_milli >= 1080
                && span.font_millipt >= 3000
                && b.left >= crop.left
                && b.bottom >= crop.bottom
                && b.right <= crop.right
                && b.top <= crop.top
            {
                text.push(span.text);
                continue;
            }
            let x = pixel_range(b.left, b.right, crop.left, crop.right, self.width);
            let y = pixel_range(b.bottom, b.top, crop.bottom, crop.top, self.height);
            let area = (x.len() * y.len()) as u64;
            *remaining_mask_bytes = remaining_mask_bytes
                .checked_sub(area.saturating_mul(3))
                .ok_or_else(|| {
                    crate::invalid("OCR raster masking exceeded document byte budget")
                        .with_status(413)
                })?;
            // PDF y increases upwards. Row zero of the displayed raster is the top row.
            for row in self.height as usize - y.end..self.height as usize - y.start {
                let start = row * self.width as usize;
                self.pixels[start + x.start..start + x.end].fill([255; 3]);
            }
        }
        let removed = count - text.len();
        Ok((
            OcrPage {
                width: self.width,
                height: self.height,
                pixels: self.pixels,
                text,
            },
            removed,
        ))
    }
}
