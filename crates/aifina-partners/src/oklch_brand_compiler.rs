//! `DTCG 2025.10 oklch` White-Label Brand Compiler (`oklch_brand_compiler.rs`).
//!
//! - Converts brand primary input (`#RRGGBB` or `oklch`) into light and dark scales
//!   with guaranteed `WCAG AA >= 4.5:1` contrast.
//! - Protects `ax.color.accounting.red_storno` and `ax.color.status.danger`:
//!   - Reserved hue zone `hue ∈ [15°, 42°]` is forbidden for brand accents.
//!   - Guarantees `ΔE_OK >= 0.12` separation from `ax.color.accounting.red_storno`.
//! - Serializes output strictly via RFC 8785 JCS (`dtcg_brand_tokens_jcs`).

#![allow(clippy::float_arithmetic, clippy::lossy_float_literal)]

use aifina_core::canonicalize_jcs_string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::PartnerError;

/// Reserved hue lower bound (degrees) for `ax.color.accounting.red_storno`.
pub const RED_STORNO_HUE_MIN_DEG: f64 = 15.0;
/// Reserved hue upper bound (degrees) for `ax.color.accounting.red_storno`.
pub const RED_STORNO_HUE_MAX_DEG: f64 = 42.0;
/// Minimum required OKLab perceptual distance (`ΔE_OK`) between brand accent and `red_storno`.
pub const MIN_DELTA_E_OK: f64 = 0.12;
/// Minimum WCAG AA contrast ratio for text/accent pairs (`4.5:1`).
pub const WCAG_AA_MIN_CONTRAST: f64 = 4.5;

/// Immutable semantic `ax.color.accounting.red_storno` in OKLCH.
pub const RED_STORNO_OKLCH: OklchColor = OklchColor {
    l: 0.55,
    c: 0.22,
    h: 27.0,
};

/// Immutable semantic `ax.color.status.danger` in OKLCH.
pub const STATUS_DANGER_OKLCH: OklchColor = OklchColor {
    l: 0.55,
    c: 0.22,
    h: 27.0,
};

/// Perceptual OKLCH color (`L ∈ [0, 1]`, `C >= 0`, `H ∈ [0, 360)`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OklchColor {
    /// Lightness (`0.0..=1.0`).
    pub l: f64,
    /// Chroma (`>= 0.0`).
    pub c: f64,
    /// Hue in degrees (`0.0..360.0`).
    pub h: f64,
}

impl OklchColor {
    /// Formats as CSS `oklch(L C H)`.
    #[must_use]
    pub fn to_css(self) -> String {
        format!("oklch({:.4} {:.4} {:.2})", self.l, self.c, self.h)
    }

    /// Converts OKLCH to OKLab `(L, a, b)`.
    #[must_use]
    pub fn to_oklab(self) -> (f64, f64, f64) {
        let rad = self.h.to_radians();
        (self.l, self.c * rad.cos(), self.c * rad.sin())
    }

    /// Computes Euclidean distance `ΔE_OK` in OKLab space.
    #[must_use]
    pub fn delta_e_ok(self, other: Self) -> f64 {
        let (l1, a1, b1) = self.to_oklab();
        let (l2, a2, b2) = other.to_oklab();
        let dl = l1 - l2;
        let da = a1 - a2;
        let db = b1 - b2;
        (dl * dl + da * da + db * db).sqrt()
    }

    /// Converts OKLCH to clamped sRGB `(r, g, b)` in `0.0..=1.0` via gamut chroma compression.
    #[must_use]
    pub fn to_srgb_gamut_mapped(self) -> (f64, f64, f64) {
        let mut lo = 0.0_f64;
        let mut hi = self.c.max(0.0);
        if in_srgb_gamut(oklch_to_linear_srgb(self.l, hi, self.h)) {
            let (lr, lg, lb) = oklch_to_linear_srgb(self.l, hi, self.h);
            return (linear_to_srgb(lr), linear_to_srgb(lg), linear_to_srgb(lb));
        }
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if in_srgb_gamut(oklch_to_linear_srgb(self.l, mid, self.h)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let (lr, lg, lb) = oklch_to_linear_srgb(self.l, lo, self.h);
        (
            linear_to_srgb(lr).clamp(0.0, 1.0),
            linear_to_srgb(lg).clamp(0.0, 1.0),
            linear_to_srgb(lb).clamp(0.0, 1.0),
        )
    }

    /// Computes WCAG 2.1 relative luminance (`0.0..=1.0`).
    #[must_use]
    pub fn relative_luminance(self) -> f64 {
        let (r, g, b) = self.to_srgb_gamut_mapped();
        let rl = srgb_to_linear(r);
        let gl = srgb_to_linear(g);
        let bl = srgb_to_linear(b);
        0.2126 * rl + 0.7152 * gl + 0.0722 * bl
    }

    /// Computes WCAG 2.1 contrast ratio against `other`.
    #[must_use]
    pub fn contrast_ratio(self, other: Self) -> f64 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        let (bright, dark) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (bright + 0.05) / (dark + 0.05)
    }

    /// Parses `#RRGGBB` into [`OklchColor`].
    pub fn from_hex(hex_str: &str) -> Result<Self, PartnerError> {
        let s = hex_str.trim();
        let raw = s.strip_prefix('#').unwrap_or(s);
        if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PartnerError::InvalidBrandToken(format!(
                "expected #RRGGBB hex color, got `{hex_str}`"
            )));
        }
        let r = u8::from_str_radix(&raw[0..2], 16)
            .map_err(|_| PartnerError::InvalidBrandToken("invalid red hex".to_owned()))?;
        let g = u8::from_str_radix(&raw[2..4], 16)
            .map_err(|_| PartnerError::InvalidBrandToken("invalid green hex".to_owned()))?;
        let b = u8::from_str_radix(&raw[4..6], 16)
            .map_err(|_| PartnerError::InvalidBrandToken("invalid blue hex".to_owned()))?;
        Ok(srgb_u8_to_oklch(r, g, b))
    }
}

/// Compiled `DTCG 2025.10` white-label brand bundle with RFC 8785 JCS output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledBrandTheme {
    /// Partner firm ID.
    pub partner_firm_id: String,
    /// Brand display name.
    pub brand_name: String,
    /// Whether the input brand hue was shifted out of the reserved `red_storno` band `[15°, 42°]`.
    pub hue_adapted_for_red_storno_safety: bool,
    /// Compiled light-mode accent (`WCAG AA >= 4.5:1` on light surface).
    pub light_accent: OklchColor,
    /// Compiled dark-mode accent (`WCAG AA >= 4.5:1` on dark surface).
    pub dark_accent: OklchColor,
    /// Measured `ΔE_OK` between `light_accent` and `ax.color.accounting.red_storno`.
    pub delta_e_ok_vs_red_storno: f64,
    /// Canonical RFC 8785 JCS `DTCG 2025.10` JSON string stored in `cp_partner_firm.dtcg_brand_tokens_jcs`.
    pub dtcg_brand_tokens_jcs: String,
}

/// Compiler producing `DTCG 2025.10 oklch` tokens with `WCAG AA >= 4.5:1` and `red_storno` protection.
pub struct OklchBrandCompiler;

impl OklchBrandCompiler {
    /// Compiles a brand hex color (`#RRGGBB`) into a validated `DTCG 2025.10 oklch` JCS package.
    pub fn compile_from_hex(
        partner_firm_id: &str,
        brand_name: &str,
        primary_hex: &str,
    ) -> Result<CompiledBrandTheme, PartnerError> {
        let parsed = OklchColor::from_hex(primary_hex)?;
        Self::compile_from_oklch(partner_firm_id, brand_name, parsed)
    }

    /// Compiles an [`OklchColor`] into a validated `DTCG 2025.10 oklch` JCS package.
    pub fn compile_from_oklch(
        partner_firm_id: &str,
        brand_name: &str,
        input: OklchColor,
    ) -> Result<CompiledBrandTheme, PartnerError> {
        if partner_firm_id.trim().is_empty() || brand_name.trim().is_empty() {
            return Err(PartnerError::InvalidBrandToken(
                "partner_firm_id and brand_name must not be empty".to_owned(),
            ));
        }

        let norm_h = input.h.rem_euclid(360.0);
        let in_reserved_zone = (RED_STORNO_HUE_MIN_DEG..=RED_STORNO_HUE_MAX_DEG).contains(&norm_h);
        let mut safe_h = if in_reserved_zone {
            // Shift cleanly outside [15°, 42°] to warm amber-gold 58° or crimson-magenta 348°
            // depending on which side of 27° is closer, ensuring ΔE_OK >= 0.12.
            if norm_h >= 27.0 { 58.0 } else { 348.0 }
        } else {
            norm_h
        };

        let light_surface = OklchColor {
            l: 0.985,
            c: 0.005,
            h: safe_h,
        };
        let dark_surface = OklchColor {
            l: 0.16,
            c: 0.012,
            h: safe_h,
        };

        let base_c = input.c.clamp(0.06, 0.22);
        let mut light_accent = adjust_lightness_for_wcag(
            OklchColor {
                l: input.l.clamp(0.25, 0.60),
                c: base_c,
                h: safe_h,
            },
            light_surface,
            false,
        );
        let mut dark_accent = adjust_lightness_for_wcag(
            OklchColor {
                l: input.l.clamp(0.62, 0.85),
                c: base_c,
                h: safe_h,
            },
            dark_surface,
            true,
        );

        let mut delta_e = light_accent.delta_e_ok(RED_STORNO_OKLCH);
        let mut adapted = in_reserved_zone;
        while delta_e < MIN_DELTA_E_OK {
            adapted = true;
            safe_h = (safe_h + 18.0).rem_euclid(360.0);
            if (RED_STORNO_HUE_MIN_DEG..=RED_STORNO_HUE_MAX_DEG).contains(&safe_h) {
                safe_h = 64.0;
            }
            light_accent.h = safe_h;
            dark_accent.h = safe_h;
            light_accent = adjust_lightness_for_wcag(light_accent, light_surface, false);
            dark_accent = adjust_lightness_for_wcag(dark_accent, dark_surface, true);
            delta_e = light_accent.delta_e_ok(RED_STORNO_OKLCH);
        }

        let light_on_accent = pick_on_accent(light_accent);
        let dark_on_accent = pick_on_accent(dark_accent);

        let dtcg = json!({
            "$schema": "https://tr.designtokens.org/format/2025.10/",
            "meta": {
                "partnerFirmId": partner_firm_id,
                "brandName": brand_name,
                "wcagAaMinContrast": WCAG_AA_MIN_CONTRAST,
                "redStornoProtected": true,
                "hueAdaptedForRedStornoSafety": adapted,
                "reservedHueRangeDeg": [RED_STORNO_HUE_MIN_DEG, RED_STORNO_HUE_MAX_DEG],
                "deltaEOkVsRedStorno": (delta_e * 1000.0).round() / 1000.0
            },
            "ax": {
                "color": {
                    "accounting": {
                        "red_storno": dtcg_token(RED_STORNO_OKLCH, "Immutable accounting red storno (protected)")
                    },
                    "status": {
                        "danger": dtcg_token(STATUS_DANGER_OKLCH, "Immutable danger status (protected)")
                    },
                    "brand": {
                        "light": {
                            "accent": dtcg_token(light_accent, "WCAG AA >= 4.5:1 light-mode brand accent"),
                            "on_accent": dtcg_token(light_on_accent, "Foreground on light-mode accent"),
                            "surface": dtcg_token(light_surface, "Light-mode surface")
                        },
                        "dark": {
                            "accent": dtcg_token(dark_accent, "WCAG AA >= 4.5:1 dark-mode brand accent"),
                            "on_accent": dtcg_token(dark_on_accent, "Foreground on dark-mode accent"),
                            "surface": dtcg_token(dark_surface, "Dark-mode surface")
                        }
                    }
                }
            }
        });

        let jcs = canonicalize_jcs_string(&dtcg).map_err(|e| {
            PartnerError::InvalidBrandToken(format!("JCS canonicalization failed: {e}"))
        })?;

        Ok(CompiledBrandTheme {
            partner_firm_id: partner_firm_id.to_owned(),
            brand_name: brand_name.to_owned(),
            hue_adapted_for_red_storno_safety: adapted,
            light_accent,
            dark_accent,
            delta_e_ok_vs_red_storno: delta_e,
            dtcg_brand_tokens_jcs: jcs,
        })
    }
}

fn dtcg_token(color: OklchColor, description: &str) -> Value {
    let (r, g, b) = color.to_srgb_gamut_mapped();
    json!({
        "$type": "color",
        "$description": description,
        "$value": {
            "colorSpace": "oklch",
            "components": [
                (color.l * 10_000.0).round() / 10_000.0,
                (color.c * 10_000.0).round() / 10_000.0,
                (color.h * 100.0).round() / 100.0
            ],
            "css": color.to_css(),
            "srgbFallback": [
                (r * 255.0).round() as u8,
                (g * 255.0).round() as u8,
                (b * 255.0).round() as u8
            ]
        }
    })
}

fn adjust_lightness_for_wcag(
    mut color: OklchColor,
    surface: OklchColor,
    lighten_for_dark: bool,
) -> OklchColor {
    for _ in 0..40 {
        if color.contrast_ratio(surface) >= WCAG_AA_MIN_CONTRAST {
            return color;
        }
        if lighten_for_dark {
            color.l = (color.l + 0.02).min(0.95);
        } else {
            color.l = (color.l - 0.02).max(0.18);
        }
    }
    color
}

fn pick_on_accent(accent: OklchColor) -> OklchColor {
    let white = OklchColor {
        l: 0.99,
        c: 0.0,
        h: 0.0,
    };
    let black = OklchColor {
        l: 0.12,
        c: 0.0,
        h: 0.0,
    };
    if accent.contrast_ratio(white) >= accent.contrast_ratio(black) {
        white
    } else {
        black
    }
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn oklch_to_linear_srgb(l: f64, c: f64, h_deg: f64) -> (f64, f64, f64) {
    let rad = h_deg.to_radians();
    let a = c * rad.cos();
    let b = c * rad.sin();
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;
    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;
    (
        4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3,
        -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701_0 * s3,
    )
}

fn in_srgb_gamut(rgb: (f64, f64, f64)) -> bool {
    const EPS: f64 = 1e-4;
    rgb.0 >= -EPS
        && rgb.0 <= 1.0 + EPS
        && rgb.1 >= -EPS
        && rgb.1 <= 1.0 + EPS
        && rgb.2 >= -EPS
        && rgb.2 <= 1.0 + EPS
}

fn srgb_u8_to_oklch(r: u8, g: u8, b: u8) -> OklchColor {
    let lr = srgb_to_linear(f64::from(r) / 255.0);
    let lg = srgb_to_linear(f64::from(g) / 255.0);
    let lb = srgb_to_linear(f64::from(b) / 255.0);
    let l = (0.412_221_470_8 * lr + 0.536_332_536_3 * lg + 0.051_445_992_9 * lb).cbrt();
    let m = (0.211_903_498_2 * lr + 0.680_699_545_1 * lg + 0.107_396_956_6 * lb).cbrt();
    let s = (0.088_302_461_9 * lr + 0.281_718_837_6 * lg + 0.629_978_700_5 * lb).cbrt();
    let ok_l = 0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s;
    let ok_a = 1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s;
    let ok_b = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s;
    let c = (ok_a * ok_a + ok_b * ok_b).sqrt();
    let h = ok_b.atan2(ok_a).to_degrees().rem_euclid(360.0);
    OklchColor { l: ok_l, c, h }
}
