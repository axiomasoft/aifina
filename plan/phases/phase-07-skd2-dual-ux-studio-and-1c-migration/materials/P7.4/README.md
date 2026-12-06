# P7.4 — Детализированные инженерные материалы (`materials/P7.4/`)

> **Карточка задачи:** [`P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md`](../../P7.4-dual-persona-axf-owner-10s-cockpit-and-chief-workbench.md)
> **Назначение:** Самодостаточные готовые к сборке модульные чертежи (Rust/SQL/WIT/JSON/Dart/TS, `build.rs`, CVE-обходы, машины состояний и тест-матрицы), извлечённые из перекрёстного синтеза Deep Research `#22..#29` и строго согласованные с `plan/specs/v2/01..08` и `plan/examples/rust/Cargo.workspace.toml`.

| Файл материала | Строк | Фокус |
| --- | ---: | --- |
| [`22-dual-persona-axf-cognitive-budget-and-hotkeys.md`](./22-dual-persona-axf-cognitive-budget-and-hotkeys.md) | 606 | AXF v1 когнитивный бюджет (<=9 секций, глубина <=2, <=1 primary, 0 modal-on-modal), YAML-парсинг `serde-saphyr` + `oneyaml = 1.2.0` с защитой от alias-bomb, OKLCH брендинг, переключение персон Owner Cockpit (10s) vs Chief Accountant Workbench (1C-горячие клавиши `F2/F4/F6/F9/Ins/Del/Ctrl+Enter`) и единый JSON-контракт экранов. |
| [`29-mdi-workspace-tabs-shortcuts-and-responsive-shell.md`](./29-mdi-workspace-tabs-shortcuts-and-responsive-shell.md) | 772 | `MdiWorkspaceHost` для главбуха (20+ открытых вкладок документов/ОСВ/отчётов с мгновенным переключением `<16 ms` через `IndexedStack`/LRU eviction + `grid_export_memento_json`, split-view 2 панели, глобальная таблица шорткатов `Ctrl+Tab`, `Ctrl+W`, `Ctrl+K` Command Palette, сохранение раскладки окна) и адаптивный Mobile/Tablet shell (iOS/Android). |
