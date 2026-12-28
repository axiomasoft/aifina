//! Static audit of the two extractor forms and the object module assembled by Designer.
#![forbid(unsafe_code)]

use std::{fs, path::Path};

fn ordered(mut source: &str, steps: &[&str]) -> Result<(), String> {
    for step in steps {
        let Some((_, rest)) = source.split_once(step) else {
            return Err(format!("missing or out of order {step}"));
        };
        source = rest;
    }
    Ok(())
}

fn function<'a>(module: &'a str, name: &str) -> Result<&'a str, String> {
    module
        .split_once(&format!("Функция {name}("))
        .and_then(|(_, tail)| tail.split_once("КонецФункции"))
        .map(|(body, _)| body)
        .ok_or_else(|| format!("missing function {name}"))
}

#[test]
fn migration_ingest_bsl_safe_mode() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/1c-extractor");
    let forbidden = regex::Regex::new(
        r"(?iu)(?:^|[^.\w])выполнить\s*\(|вычислить\s*\(|comобъект|запуститьприложение|httpсоединение|\.выполнить\s*\(\s*\)\s*\.выгрузить\s*\(|установитьбезопасныйрежим\s*\(\s*ложь",
    )?;
    let mut pending = vec![root.clone()];
    assert!(!forbidden.is_match("Запрос.Выполнить().Выбрать()"));
    assert!(forbidden.is_match("Выполнить(Код)"));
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
        }
    }
    let object = fs::read_to_string(root.join("AiFina_Extractor/Ext/ObjectModule.bsl"))?;
    let manifest = fs::read_to_string(root.join("src/Manifest.bsl"))?;
    let profile = "ВыполнитьПредварительныйПрофильAfmig";
    let extract = "ВыполнитьПолнуюВыгрузкуAfmig";
    for entry in [profile, extract] {
        ordered(
            function(&object, entry)?,
            &[
                "УстановитьБезопасныйРежим(Истина);",
                "ПроинспектироватьМетаданныеДонора(ОрганизацияСсылка, Парадигма);",
            ],
        )?;
    }
    ordered(
        function(&object, extract)?,
        &[
            "ПрофильДонора = ПроинспектироватьМетаданныеДонора(",
            "ПолучитьГраницуСрезаВключая(ДатаПереходаНачалаДня)",
            "ВыгрузитьПланСчетовДонора(",
            "ВыгрузитьКонтрольнуюОСВПоСчетам(",
            "ВыгрузитьВсеСемьСубкниг(",
            "ЗаписатьМанифестПакета(",
        ],
    )?;
    ordered(
        function(&object, "ПолучитьГраницуСрезаВключая")?,
        &[
            "НачалоДняПерехода = НачалоДня(ДатаПереходаНачалаДня);",
            "КонецПредыдущегоДня = КонецДня(НачалоДняПерехода - 86400);",
            "Возврат Новый Граница(КонецПредыдущегоДня, ВидГраницы.Включая);",
        ],
    )?;
    assert!(function(&object, "ВыгрузитьКонтрагентовКурсором")?.contains("ПЕРВЫЕ 2000"));
    ordered(
        function(&object, "ВыгрузитьКонтрольнуюОСВПоСчетам")?,
        &[
            "НЕ Сч.ПометкаУдаления",
            "И НЕ Сч.ЗапретитьИспользоватьВПроводках",
            "ЗапросСчетов.Выполнить().Выбрать()",
            "СуммаОстатокДт",
            "СуммаРазвернутыйОстатокДт",
            "Остатки(&ГраницаСреза, Счет = &Счет, , Организация = &Организация)",
            r#"ЗапросОстатка.УстановитьПараметр("ГраницаСреза", ГраницаСреза)"#,
            "ЗапросОстатка.Выполнить().Выбрать()",
            "КолДтМикро = КоличествоВМикроЦелое(Выб.КолДт);",
            "КолКтМикро = КоличествоВМикроЦелое(Выб.КолКт);",
            r#""qty_debit_micro_str", ЦелоеВСтрокуБезГруппировки(КолДтМикро)"#,
            r#""qty_credit_micro_str", ЦелоеВСтрокуБезГруппировки(КолКтМикро)"#,
        ],
    )?;
    for (name, expression) in [
        ("КоличествоВМикроЦелое", "КоличествоЕдиниц * 1000000"),
        ("СуммаВКопейкиЦелое", "СуммаВРублях * 100"),
    ] {
        assert!(function(&object, name)?.contains(&format!(
            "Возврат Окр({expression}, 0, РежимОкругления.Окр15как20);"
        )));
    }
    ordered(
        function(&object, "ВычислитьSHA256ФайлаВНижнемРегистре")?,
        &[
            "ФункцияХеширования.SHA256",
            "Хеш.ДобавитьФайл(ПутьКФайлу);",
            "Возврат НРег(ПолучитьHexСтрокуИзДвоичныхДанных(Хеш.ХешСумма));",
        ],
    )?;
    ordered(
        &manifest,
        &[
            r#"Профиль.Вставить("ЕстьРегистрРасходыПриУСН","#,
            r#"Метаданные.РегистрыНакопления.Найти("РасходыПриУСН") <> Неопределено"#,
            "pii/06_hr_pii_subjects.jsonl",
            "СводкаСреза.СтатусАдаптера",
            r#""adapter_status", СтатусАдаптера"#,
            r#""sha256", ВычислитьSHA256ФайлаВНижнемРегистре(ПолныйПуть)"#,
        ],
    )?;
    assert_eq!(manifest.matches("NOT_APPLICABLE").count(), 1);
    let fallback = function(&manifest, "ВыгрузитьСрезСубкнигиПоРоли")?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    ordered(
        &fallback,
        &[
            r#"Статус = ?(РольСубкниги = "SUBLEDGER_04_USN_KUDIR_PAID_LOTS" И НЕ Профиль.ЕстьРегистрРасходыПриУСН, "NOT_APPLICABLE", "UNIMPLEMENTED_ADAPTER");"#,
            r#"Возврат Новый Структура("СтатусАдаптера,КоличествоСтрок,ДебетКоп,КредитКоп", Статус, 0, 0, 0);"#,
        ],
    )?;
    for form in ["ФормаУправляемая", "ФормаОбычная"] {
        let path = root
            .join("AiFina_Extractor/Forms")
            .join(form)
            .join("Ext/Form/Module.bsl");
        let text = fs::read_to_string(path)?;
        ordered(
            &text,
            &[
                "Если ТолькоПрофиль Тогда",
                profile,
                "Иначе",
                extract,
                "КонецЕсли;",
            ],
        )?;
    }
    Ok(())
}
