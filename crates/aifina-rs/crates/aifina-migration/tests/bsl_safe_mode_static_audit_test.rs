//! Static audit of the two extractor forms and the object module assembled by Designer.
use std::{fs, path::Path};

#[test]
fn migration_ingest_bsl_safe_mode() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../tools/1c-extractor");
    let forbidden = regex::Regex::new(
        r"(?iu)(?:^|[^.\w])выполнить\s*\(|вычислить\s*\(|comобъект|запуститьприложение|httpсоединение|\.выполнить\(\)\.выгрузить\(",
    )?;
    let mut pending = vec![root.clone()];
    let mut sources = String::new();
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            for entry in fs::read_dir(path)? {
                pending.push(entry?.path());
            }
        } else if matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("xml" | "bsl")
        ) {
            let text = fs::read_to_string(&path)?;
            assert!(
                !forbidden.is_match(&text),
                "unsafe expression in {}",
                path.display()
            );
            sources.push_str(&text);
        }
    }
    for required in [
        "УстановитьБезопасныйРежим(Истина)",
        "ПЕРВЫЕ 2000",
        "НЕ Сч.ЗапретитьИспользоватьВПроводках",
        "СуммаОстатокДт",
        "СуммаРазвернутыйОстатокДт",
        "ПолучитьHexСтрокуИзДвоичныхДанных",
        "НачалоДня(ДатаПереходаНачалаДня)",
        "КонецДня(НачалоДняПерехода - 86400)",
        "ВидГраницы.Включая",
        "pii/06_hr_pii_subjects.jsonl",
    ] {
        assert!(sources.contains(required), "missing {required}");
    }
    for form in ["ФормаУправляемая", "ФормаОбычная"] {
        let path = root
            .join("AiFina_Extractor/Forms")
            .join(form)
            .join("Ext/Form/Module.bsl");
        let text = fs::read_to_string(path)?;
        for phase in [
            "ВыполнитьПредварительныйПрофильAfmig",
            "ВыполнитьПолнуюВыгрузкуAfmig",
        ] {
            assert!(text.contains(phase), "{form} missing {phase}");
        }
    }
    Ok(())
}
