//! Deterministic Unicode NFC + case-fold normalization for Dual-DB search parity.
//!
//! SQLite's built-in `LOWER()`, `UPPER()`, `LIKE`, and `COLLATE NOCASE` operate on ASCII only,
//! diverging from PostgreSQL `ILIKE` on Cyrillic, Kazakh, Belarusian, Latin diacritics, and
//! Arabic text. Computing a deterministic Rust `search_norm` key removes engine and OS locale
//! divergence without bundling ICU.

use unicode_normalization::UnicodeNormalization;

/// Normalizes `input` into a deterministic Unicode NFC + locale-independent case-folded search key.
///
/// Guarantees:
/// - Canonical equivalence: NFD and NFC inputs produce identical strings (e.g. `Е` + `\u{0308}`
///   and `Ё` both fold to `ё`; `И` + `\u{0306}` and `Й` both fold to `й`).
/// - Locale-independent full case folding (including Cyrillic, Kazakh, Belarusian, Latin `ß`/`ẞ`,
///   Greek final sigma, and Arabic canonical mark ordering).
/// - Idempotence: `search_norm(&search_norm(s)) == search_norm(s)`.
#[must_use]
pub fn search_norm(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut folded = String::with_capacity(input.len());
    for ch in input.nfc() {
        fold_char(ch, &mut folded);
    }
    folded.nfc().collect()
}

fn fold_char(ch: char, out: &mut String) {
    match ch {
        // Unicode CaseFolding (C + F) mappings that differ from `char::to_lowercase()`.
        'ß' | 'ẞ' => out.push_str("ss"),
        'ς' => out.push('σ'),
        'µ' => out.push('μ'),
        'ſ' => out.push('s'),
        '\u{212A}' => out.push('k'), // Kelvin sign
        '\u{212B}' => out.push('å'), // Angstrom sign
        _ => {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::search_norm;

    #[test]
    fn cyrillic_yo_short_i_and_combining_marks_normalize_deterministically() {
        // Ё/ё precomposed vs decomposed (Е + U+0308)
        assert_eq!(search_norm("ЁЛКА"), "ёлка");
        assert_eq!(search_norm("ёлка"), "ёлка");
        assert_eq!(search_norm("Е\u{0308}ЛКА"), "ёлка");
        assert_eq!(search_norm("е\u{0308}лка"), "ёлка");
        assert_ne!(search_norm("ЁЛКА"), search_norm("ЕЛКА"));

        // И/Й precomposed vs decomposed (И + U+0306)
        assert_eq!(search_norm("ЙОГУРТ"), "йогурт");
        assert_eq!(search_norm("И\u{0306}ОГУРТ"), "йогурт");
        assert_eq!(search_norm("и\u{0306}огурт"), "йогурт");
        assert_ne!(search_norm("ЙОГУРТ"), search_norm("ИОГУРТ"));

        // Kazakh and Belarusian Cyrillic extensions (broken under SQLite ASCII LOWER)
        assert_eq!(search_norm("ӘҒҚҢӨҰҮҺІ"), "әғқңөұүһі");
        assert_eq!(search_norm("ЎСКЛАД"), "ўсклад");
    }

    #[test]
    fn latin_diacritics_and_full_case_fold() {
        assert_eq!(search_norm("Café"), "café");
        assert_eq!(search_norm("CAFE\u{0301}"), "café");
        assert_eq!(search_norm("café"), search_norm("cafe\u{0301}"));
        assert_eq!(search_norm("Straße"), "strasse");
        assert_eq!(search_norm("STRAẞE"), "strasse");
        assert_eq!(search_norm("STRASSE"), "strasse");
    }

    #[test]
    fn arabic_combining_hamza_and_diacritic_ordering_normalize_identically() {
        // Decomposed Alef + Hamza Above (U+0627 + U+0654) composes to U+0623 (أ)
        let precomposed = "\u{0623}حمد";
        let decomposed = "\u{0627}\u{0654}حمد";
        assert_eq!(search_norm(precomposed), search_norm(decomposed));
        assert_eq!(search_norm(decomposed), precomposed);

        // Shadda (U+0651, CCC=33) + Fatha (U+064E, CCC=30) vs Fatha + Shadda reorder canonically
        let shadda_then_fatha = "الش\u{0651}\u{064E}رِكَة";
        let fatha_then_shadda = "الش\u{064E}\u{0651}رِكَة";
        assert_eq!(
            search_norm(shadda_then_fatha),
            search_norm(fatha_then_shadda)
        );
    }

    #[test]
    fn search_norm_is_idempotent_and_handles_empty() {
        assert_eq!(search_norm(""), "");
        for sample in [
            "ООО «Ромашка» — Ёжик и Йод",
            "Е\u{0308}ж И\u{0306}ога",
            "STRAẞE Café\u{0301}",
            "الش\u{0651}\u{064E}رِكَة \u{0627}\u{0654}حمد",
        ] {
            let once = search_norm(sample);
            let twice = search_norm(&once);
            assert_eq!(once, twice, "search_norm must be idempotent for `{sample}`");
        }
    }
}
