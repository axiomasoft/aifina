//! Removes blue stamp ink from an RGB raster using exact HSV threshold comparisons.

/// Whiten saturated blue ink. Compare the rational hue and saturation before rounding.
#[cfg(any(test, feature = "legacy-ocr-prep"))]
pub(crate) fn hsv_stamp_filter(pixels: &mut [[u8; 3]]) {
    for pixel in pixels {
        let [r, g, b] = pixel.map(i32::from);
        // Every hue in [195, 265] has blue as the largest channel.
        let delta = b - r.min(g);
        if b < r.max(g) || b <= 64 || 255 * delta <= 71 * b {
            continue;
        }
        let hue_num = 240 * delta + 60 * (r - g);
        if (195 * delta..=265 * delta).contains(&hue_num) {
            *pixel = [255; 3];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_stamp_thresholds_include_hue_endpoints_and_preserve_dark_ink() {
        let mut pixels = [
            [0, 90, 120],
            [50, 0, 120], // 195 and 265 degrees
            [0, 91, 120],
            [51, 0, 120], // just outside the hue interval
            [184, 184, 255],
            [183, 183, 255], // saturation 71 and 72
            [0, 0, 64],
            [0, 0, 65], // value 64 and 65
        ];
        hsv_stamp_filter(&mut pixels);
        assert_eq!(
            pixels,
            [
                [255; 3],
                [255; 3],
                [0, 91, 120],
                [51, 0, 120],
                [184, 184, 255],
                [255; 3],
                [0, 0, 64],
                [255; 3]
            ]
        );
    }
}
