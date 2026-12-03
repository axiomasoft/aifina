---
title: "U6 — Выбор базового Flutter UI-kit для ядра оболочки axioma_ui"
project: AxiomaErpSdk
type: research
date: 2026-07-07
status: done
tags: [axioma, research, flutter, ui-kit, axioma_ui, design-system, datagrid, syncfusion, material3, theming]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/U6_flutter_ui_kit.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/U6_flutter_ui_kit.md"
archive_git_blob: 59a382aa0e0a7719dce0eb666d0d67276471ad3c
---

# U6. Базовый Flutter UI-kit для ядра оболочки `axioma_ui`

> **Probe-исследование** для дизайн-программы Axioma (фазы 00–04 закрыты, эта пробa питает Фазу 05 Design System).
> State of art на середину 2026. Внешние факты — с источниками (раздел «Источники»).
> **НЕ финальный выбор.** Задача — сузить до 2–3 фаворитов и заложить ADR-кандидат Фазы 05.
> Контекст-грунт: `02_Codebase_Architecture.md` (роль `axioma_ui`: `catalog/` ~25 виджетов + `axf/` → reactive_forms + `theme/` ThemeContract + `slots/`), `04_UI_Shell_and_Interface.md` §6 (контракт-ограничитель).

## TL;DR — ключевые выводы

1. **Выбор kit — деталь реализации под капотом каталога `axioma_ui`, скрытая от разработчиков модулей** (04 §6: разработчик потребляет санкционированный словарь блоков + intent-роли, не сырые виджеты). Мы **свободны менять kit** без ломки плагин-контракта. → Это снимает главный риск lock-in и переносит вес критериев с «эстетики kit» на «покрытие ERP-плотности из коробки» и «дружба с токен-темизацией».
2. **Нет ни одного kit, закрывающего все 6 требований разом.** Реальная ось выбора не «A vs B vs C», а **где провести шов «ядро (тема+базовые виджеты) ↔ тяжёлые виджеты (DataGrid/charts)»**. Гибридная гипотеза заказчика верна и ложится на нашу архитектуру буквально: `catalog/table` = адаптер над внешним grid, `catalog/chart` = адаптер над внешним charts. Источник виджета скрыт слотом.
3. **Material 3 в Flutter 3.44 — «production-ready, но mobile-biased»**: ColorScheme расширен tone-based поверхностями, `VisualDensity.compact` уже дефолт на desktop, но **density не трогает текст/иконки и НЕТ enterprise-DataGrid из коробки** — родной `DataTable`/`PaginatedDataTable` не тянет журналы проводок на 100k+ строк [1][4][7]. Material — сильный **baseline темы+форм**, слабый по data-density.
4. **ERP-плотность из коробки закрывает только Syncfusion** (30+ типов charts, SfDataGrid с редактированием/виртуализацией/keyboard-nav на всех desktop-платформах вкл. Linux; +PDF/XlsIO/scheduler/gantt) [2][3][5]. Это единственный «максимум потребностей» кандидат. **DevExpress Flutter DataGrid НЕ существует** и не планируется [DevExpress→нет]. Цена: closed-source + лицензия.
5. **Syncfusion Community License реально бесплатна, но пороги низкие для SaaS**: <$1M выручки/год, ≤5 разработчиков, ≤10 сотрудников, никогда не привлекали >$3M капитала [2]. Axioma-масштаб пробьёт пороги → закладывать переход на платную per-developer подписку в unit-экономику. Код при переходе не меняется.
6. **Современная эстетика («жёсткие рамки, эстетично») без Google-generic** — трек shadcn-стиля: **Forui** (0.21, desktop/touch-first, CLI-генерация темы, Flutter 3.41+) наиболее зрелый для desktop-prod; **shadcn_flutter** (84 компонента, design-tokens, широкий) — амбициознее; **flutter_shadcn_ui** (0.54) — альтернатива. **Moon Design — избегать** (v1 в maintenance-only, theming «lacks flexibility», v2 не готов) [1s][2s][3s].
7. **Токен-темизация (Фаза 05, DTCG-форма) дружит и с Material, и с shadcn-треком**: паттерн 2026 = свои token-структуры → `ColorScheme` (M3) + `ThemeExtension` для не-Material (zebra-строки таблиц, grid-selection outline), Material-токены как implementation detail, не source of truth [1][3]. shadcn_flutter/Forui несут собственные design-tokens — совместимы, но требуют маппинга нашего каталога intent-ролей на их токен-слой.
8. **OSS-DataGrid как страховка от Syncfusion-лицензии реальна, но с оговоркой**: оригинальный **PlutoGrid фактически заброшен** автором; **живой форк ровно один — `trina_grid`** (активный, v2.2.2 май 2026, мейнтейнер Feras/doonfrs; boolean-колонки, frozen-rows, валидаторы, лучше editing). **`pluto_grid_plus` — EOL**: pub.dev/README пакета явно пишут «no longer maintained, switch to TrinaGrid» (тот же автор свернул форк заброшенного upstream) — как fallback НЕ рассматривать [1p][2p]. `fl_chart` — живой OSS-baseline charts; `graphic` — grammar-of-graphics для report-builder [1c][2c].
9. **fluent_ui (4.15, Windows-native, зрелый) и macos_ui (отстаёт)** — нишевые, НЕ базовый kit для кросс-платформенной единой оболочки Axioma (противоречит требованию «один kit на 3 контура × 3 платформы», D-04.7). Максимум — тонкая обёртка window-chrome под ОС поверх нашего каталога.
10. **Рекомендация-с-оговоркой (не вердикт): фаворит — гибрид «Material 3 baseline (тема+формы+навигация) + Syncfusion как pluggable data-layer (DataGrid+charts) за адаптерами каталога», с Forui/shadcn как кандидатом на эстетический слой поверх Material для не-табличных экранов.** Финал — за заказчиком в Фазе 05, после калибровки на реальных экранах.

---

## 1. Рамка оценки: почему выбор kit вторичен к архитектуре

Из `04_UI_Shell_and_Interface.md` §6.1–6.5 и §5 (composition engine): разработчик модуля **физически не видит рендер-дерево оболочки** (6.4), потребляет конечный словарь блоков (`list/record-form/detail-tab/action-bar/kpi-tile/chart/dashboard-grid/menu-entry`) и intent-роли, а не виджеты/цвета/px. `axioma_ui/catalog/` (~25 семантических виджетов, 02) — это **фасад**: `catalog/table` рендерит наружу «таблицу», внутри может звать хоть Material `DataTable`, хоть `SfDataGrid`, хоть `trina_grid`.

**Проектное следствие.** Критерий «эстетика/API конкретного kit» весит **меньше**, чем в обычном приложении: kit меняется под капотом без ломки плагин-контракта (D-04.7: «каталог виджетов+токен-ролей принадлежит host'у»). Веса критериев для Axioma:

| Критерий (из ТЗ) | Вес | Почему |
|:---|:---:|:---|
| ERP-плотность из коробки (DataGrid/charts) — треб. 2 | **высокий** | самое дорогое собрать самим; заказчик: «максимум потребностей» |
| Токен-темизация DTCG-дружба — треб. 3 | **высокий** | несущий инвариант 04 §6.2 (intent-роль, не значение) |
| Мульти-платформа вкл. Linux desktop — треб. 1 | **высокий** | AiResto POS на Linux — критично |
| reactive_forms-совместимость — треб. 6 | средний | форм-слой уже в `axf/`, kit не должен навязывать свой |
| Лицензия/longevity — треб. 5 | средний | влияет на unit-экономику, но изолируемо адаптером |
| Эстетика не-generic — треб. 4 | **низкий** (изолирован) | скрыт каталогом; красится в Фазе 05 темой |

Вывод рамки: сравниваем не «какой kit красивее», а **«какой kit минимизирует объём того, что придётся строить/лицензировать самим, оставаясь темизируемым токенами»**.

---

## 2. Вариант A — Material 3 (first-party) + курируемые OSS-пакеты

**Что это.** Родной Flutter Material 3 как основа темы/форм/навигации + отдельные OSS-пакеты для тяжёлых виджетов: DataGrid (`trina_grid`/`pluto_grid_plus`), charts (`fl_chart`/`graphic`).

**Состояние 2026** [1][4][7]:
- ColorScheme расширен M3-токенами (tone-based surfaces: `surfaceBright/Dim/Container*`), legacy-роли (`background/surfaceVariant`) deprecated; `ColorScheme.fromSeed` + `dynamicSchemeVariant`.
- `VisualDensity.compact` — **уже дефолт на desktop** (Win/mac/Linux); можно ужать сильнее через `ThemeData.visualDensity`. **НО density не трогает текст/иконки** → для настоящей ERP-плотности нужны кастомные table-примитивы с явными `rowHeight/cellPadding`.
- Токен-first-архитектура поверх ColorScheme — зрелый паттерн 2026 (`token_theme_kit` как пример), + `ThemeExtension` для не-Material.

| | Оценка против требований 1–6 |
|:---|:---|
| **Плюсы** | Zero-lock-in, zero-license, first-party longevity (живёт пока жив Flutter). Идеальная база **темы+форм+навигации**. Прямая дружба с DTCG-токенами: наш каталог intent-ролей → ColorScheme + ThemeExtension **без чужого токен-слоя-посредника** (треб. 3 — лучший). reactive_forms — родной Material-partner (треб. 6 — лучший). Linux/desktop — first-class (треб. 1). |
| **Минусы** | **Нет enterprise-DataGrid и charts из коробки** (треб. 2 — провал baseline): родной `DataTable`/`PaginatedDataTable` не тянет 100k+ строк, нет frozen-cols/virtualization/inline-edit уровня ERP. Эстетика — «google-generic» по дефолту (треб. 4), лечится темой но требует работы. Density-потолок ограничен (текст не жмётся). Тяжёлые виджеты = **зоопарк OSS-зависимостей** с рисками поддержки (см. §5). |
| **Покрытие ERP из коробки** | **Низкое** без добора пакетами. С добором (`trina_grid`+`fl_chart`) — среднее, но своими руками собираем то, что у Syncfusion готово. |

**Проектное следствие для Axioma.** Material 3 — **безальтернативный baseline для `theme/` + форм `axf/`** (reactive_forms и ColorScheme — родная связка, DTCG-маппинг прямой). Но `catalog/table` и `catalog/chart` он **не закрывает** — их всё равно делаем адаптером над внешним grid/charts. То есть чистый A на практике превращается в гибрид (§5).

---

## 3. Вариант B — shadcn-трек (Forui / shadcn_flutter / flutter_shadcn_ui)

**Что это.** Опинионированные design-kit'ы в эстетике shadcn/ui: современный «жёсткие рамки, опрятно», встроенные design-tokens, desktop/web-ориентация.

**Состояние 2026** [1s][2s][3s][4s]:
- **Forui** 0.21.0 — «минималистичная UI-библиотека для desktop & touch», 40+ виджетов, **CLI генерации темы/boilerplate**, hooks-интеграция, требует Flutter 3.41.0+. Наиболее зрелый для desktop-prod, **самый низкий архитектурный риск**, сильный theming-workflow.
- **shadcn_flutter** 0.x — 84 компонента, кросс-платформа (Win/Linux/mac стабильны, Android/iOS помечались experimental), встроенные shadcn design-tokens + New York theme, нарратив «замена Material/Cupertino». Амбициознее и шире, но экосистемно-тяжелее.
- **flutter_shadcn_ui** (`shadcn_ui`) 0.54.0 — порт ближе к дефолтному стилю shadcn (не только New York); web-playground на CanvasKit.
- **Moon Design — красный флаг**: v1.0.0 в maintenance-only (только патчи), собственный repo признаёт «v1 theming lacks flexibility» (привязка к deprecating Figma v1), v2 «в работе», не stable. **Избегать для long-lived design-system инвестиции.**

| | Оценка против требований 1–6 |
|:---|:---|
| **Плюсы** | Эстетика «не-generic, современно, жёсткие рамки» из коробки (треб. 4 — лучший). Встроенные design-tokens + theming-CLI (Forui) — близко к нашему DTCG-подходу (треб. 3 — хорошо). Desktop/web-first ergonomics (Forui явно, shadcn_flutter — desktop стабилен раньше mobile) (треб. 1). |
| **Минусы** | **Нет enterprise-DataGrid/charts** (треб. 2 — тот же провал, что A): всё равно добор Syncfusion/OSS. **Зрелость/longevity — риск**: молодые пакеты (0.x версии), малое число мейнтейнеров vs first-party Material. Свой токен-слой = **посредник** между нашим каталогом intent-ролей и рендером (двойной маппинг vs прямой ColorScheme в A) (треб. 3 — минус против A). reactive_forms-совместимость не гарантирована (свои form-контролы) (треб. 6 — риск). i18n RU — не заявлен явно, проверять. |
| **Покрытие ERP из коробки** | **Низкое** (как A): kit покрывает chrome/формы/эстетику, не data-density. |

**Проектное следствие.** shadcn-трек — кандидат на **эстетический слой не-табличных экранов** (dashboard-hub, record-form, wizard) поверх/вместо Material, если Фаза 05 захочет отойти от google-look. Но: (а) не решает data-density (главный вес), (б) вносит токен-посредника и form-риск. **Рационально рассматривать как тему/скин, а не как замену Material-ба基, из-за нашего DTCG-инварианта** — проще темизировать Material под shadcn-эстетику через ColorScheme, чем тащить второй токен-движок. Forui — фаворит трека (зрелость+CLI+desktop). Moon — исключить.

---

## 4. Вариант C — Syncfusion Flutter (коммерческий all-in-one)

**Что это.** Единый вендор-suite: `SfDataGrid` (редактирование/виртуализация/frozen/keyboard-nav), `syncfusion_flutter_charts` (30+ типов, zoom/pan/trackball/crosshair), + PDF, XlsIO, scheduler, gantt, gauges. Целит «максимум потребностей».

**Состояние 2026** [2][3][5][2c][4c]:
- SfDataGrid — pure-Flutter виджет на всех Flutter-платформах вкл. **Linux desktop**; редактирование (begin/commit/cancel программно, editor-виджеты по типу колонки), selection-modes, keyboard-nav (важно для back-office Linux/Win), виртуализация под «десятки/сотни тысяч строк», кастом row-templates/styling (Excel-like, status-color).
- Charts — «enterprise-grade №1 на Flutter 2025–2026»: 30+ типов вкл. financial (OHLC/candle), polar/radial; dark-mode/responsive; оптимизирован под большие серии.
- С версии **Syncfusion Flutter-пакетов 18.3.0.x** (не версии Flutter SDK) **runtime license key больше не нужен** — `registerLicense()` не вызывается; но юридически валидная лицензия (Community/Commercial) обязательна для прода [подтв. Syncfusion licensing docs].
- **DevExpress Flutter DataGrid НЕ существует** и не планируется (только Xamarin) — Syncfusion безальтернативен в нише «вендорский all-in-one для Flutter».

**Лицензия** [2]:
- Community License **бесплатна** при: годовая выручка <$1M, ≤5 разработчиков, ≤10 сотрудников, никогда не привлекали >$3M внешнего капитала. Покрывает **весь** Essential Studio (DataGrid+charts+PDF+…).
- Превышение порога → платная per-developer подписка (цена через sales, без royalty per-end-user). Код не меняется.

| | Оценка против требований 1–6 |
|:---|:---|
| **Плюсы** | **Единственный, кто закрывает ERP-плотность из коробки** (треб. 2 — лучший, с большим отрывом): DataGrid+charts+PDF/Excel-экспорт+scheduler/gantt одним вендором, консистентно. Linux desktop first-class (треб. 1). Зрелость/поддержка/longevity — вендор-backed, активная разработка (треб. 5 — плюс по longevity). Экономит **месяцы** сборки табличного слоя. |
| **Минусы** | **Closed-source + лицензия** (треб. 5 — минус): Community-пороги низкие для SaaS-масштаба (пробьём по выручке/команде/капиталу) → платная подписка в unit-экономику; юридический аудит multi-tenant. Собственная тема/стиль — **маппинг на наш DTCG-каталог intent-ролей нетривиален** (Syncfusion themeData ≠ наш токен-слой) (треб. 3 — риск, требует адаптера). Размер бандла (web) — тяжелее OSS (треб. 5). Vendor lock-in — **но изолирован адаптером каталога** (наш архитектурный козырь снижает риск). |
| **Покрытие ERP из коробки** | **Высокое** — единственный вариант с «из коробки» в табличном/charts/экспорт-слое. |

**Проектное следствие.** Syncfusion — **естественный кандидат на pluggable data-layer** за `catalog/table` + `catalog/chart` + report-export. Наша архитектура (шов-адаптер, D-04.7) **специально гасит** его главный минус — lock-in: если лицензия станет проблемой, `catalog/table` переключается на `trina_grid` без ломки модулей. Токен-маппинг решается в адаптере: intent-роль → Syncfusion `SfDataGridThemeData`. Лицензию — в модель unit-экономики Фазы 05 (ожидаемо платная на масштабе).

---

## 5. Гибридная гипотеза заказчика — ядро + тяжёлые виджеты как плагины

Заказчик: «ядро UI — библиотека, но могут быть custom-плагины для отдельных вещей». **Это не компромисс, а прямое следствие двух фактов:**

1. **Ни один kit не покрывает всё** (§2–4): темизируемый baseline (Material/shadcn) и enterprise-data-density (Syncfusion) — **разные продукты**. Материал/shadcn сильны в chrome/формах/эстетике, слабы в DataGrid; Syncfusion — наоборот.
2. **Наша архитектура уже спроектирована под шов** (04 §6.4, §4.3, D-04.7): `catalog/` — фасад, `dashboardWidget`/`table`/`chart` = **ссылка на артефакт, не его определение** (Frappe-инвариант §4.3). Источник виджета (first-party vs внешний пакет) **скрыт слотом**.

**Раскладка шва на пакеты Axioma:**

```
axioma_ui/
├── theme/        ← Material 3 ColorScheme + DTCG intent-роли (ядро темы, §2)
├── catalog/
│   ├── text/money/date/ref/enum/tabs  ← Material-based (лёгкие, first-party)
│   ├── table  → адаптер → [SfDataGrid | trina_grid]  ← ПЛАГИН-ШОВ (§4/§8)
│   ├── chart  → адаптер → [Syncfusion charts | fl_chart | graphic]  ← ШОВ
│   └── record-form → reactive_forms + Material  ← ядро форм
├── axf/          ← рендерер (нейтрален к источнику виджета)
└── slots/        ← прячет источник от модулей
```

**Проектное следствие.** Гибрид **ложится буквально**. «Тяжёлые виджеты как отдельные зависимости за адаптером» — не костыль, а **реализация архитектурного инварианта** (определение ≠ размещение). Это даёт:
- **Свободу лицензии**: Syncfusion за адаптером → если пороги/цена не устроят, замена на `trina_grid`+`fl_chart` без ломки модулей.
- **Свободу эстетики**: тема (Material vs shadcn-скин) меняется в `theme/` независимо от data-виджетов.
- **Изоляцию риска longevity**: OSS-grid заброшен (PlutoGrid→trina_grid; `pluto_grid_plus` тоже EOL — остаётся единственный живой форк `trina_grid`) — меняется один адаптер, не весь UI. Оговорка: OSS-fallback теперь опирается на **один** активный форк одного мейнтейнера — bus-factor учитывать.

---

## 6. Отброшенные/нишевые: fluent_ui, macos_ui

[7] fluent_ui 4.15 (Windows-native, зрелый, полный набор Fluent-контролов) и macos_ui (отстаёт по breadth/mindshare). **Не базовый kit Axioma**: противоречат требованию «один kit на 3 контура × Linux/Win/mac/web/mobile» (D-04.7) — это ОС-специфичные шеллы, не кросс-платформенная система. Linux (критичный для AiResto POS) ни один из них не таргетит нативно.

**Проектное следствие.** Максимум применения — **тонкая обёртка window-chrome** (заголовок окна, системные кнопки) под ОС поверх нашего каталога, если Фаза 05 захочет «нативности рамки окна». Не влияет на выбор базового kit. Держать вне скоупа U6.

---

## 7. Сводная матрица

| Критерий (вес) | A: Material 3 +OSS | B: shadcn-трек (Forui) | C: Syncfusion |
|:---|:---:|:---:|:---:|
| ERP-плотность из коробки (высокий) | ✗ низкая (добор) | ✗ низкая (добор) | ✓✓ высокая |
| DTCG токен-темизация (высокий) | ✓✓ прямой ColorScheme | ○ свой токен-посредник | ○ маппинг через адаптер |
| Мульти-платформа + Linux (высокий) | ✓✓ first-class | ✓ desktop-first | ✓ Linux ok |
| reactive_forms (средний) | ✓✓ родная связка | ○ риск (свои формы) | n/a (не форм-kit) |
| Лицензия/longevity (средний) | ✓✓ OSS/first-party | ○ молодой 0.x | ✗ closed+платно на масштабе |
| Эстетика не-generic (низкий) | ✗ google-look | ✓✓ shadcn | ○ вендорский стиль |
| i18n RU | ✓ | ? проверить | ✓ |
| **Роль в гибриде** | **ядро темы+форм** | **скин не-табличных экранов** | **data-layer за адаптером** |

Легенда: ✓✓ сильно / ✓ ок / ○ с оговоркой / ✗ слабо.

---

## 8. Рекомендация с оговоркой (НЕ вердикт — решение Фазы 05)

**2–3 фаворита (в порядке приоритета для дальнейшей калибровки):**

1. **Гибрид «Material 3 baseline + Syncfusion data-layer за адаптерами»** — прагматичный фаворит. Material 3 держит `theme/`+формы+навигацию (прямой DTCG-маппинг, reactive_forms-родство, zero-lock-in, Linux first-class); Syncfusion за `catalog/table`+`catalog/chart`+export закрывает «максимум потребностей» ERP-плотности одним вендором. Lock-in погашен архитектурным швом. Цена — лицензия Syncfusion в unit-экономику.
2. **Гибрид «Material 3 baseline + OSS data-layer (trina_grid + fl_chart/graphic)»** — тот же baseline, но OSS-табличный слой. Дешевле/свободнее по лицензии, но: `trina_grid` — форк одного мейнтейнера (риск longevity), меньше фич из коробки (нет 30+ charts, PDF/Excel-export строим сами). Fallback-профиль, если Syncfusion-лицензия/цена не устроят.
3. **Эстетический слой Forui/shadcn поверх Material для не-табличных экранов** — опция Фазы 05, если захотим уйти от google-look. Только как скин через тему, НЕ как замена Material-базы (иначе токен-посредник + form-риск).

**Что заложить в ADR-кандидат Фазы 05:**
- **Решение-грань:** базовый kit = **Material 3 + DTCG-токен-слой** для темы/форм/навигации (обоснование: прямой ColorScheme-маппинг нашего каталога intent-ролей, reactive_forms-родство, zero-lock-in, Linux first-class).
- **Решение-шов:** тяжёлые виджеты (`catalog/table`, `catalog/chart`, report-export) = **pluggable за адаптером каталога**, дефолт-кандидат Syncfusion, fallback trina_grid/fl_chart. Оба варианта скрыты от модулей (D-04.7 подтверждён).
- **Открытые вопросы для Фазы 05:** (а) Syncfusion Community→Commercial порог в unit-экономику; (б) эстетика — темизировать Material под shadcn-look или тащить Forui-скин; (в) i18n RU проверка shadcn-трека; (г) калибровка density-значений на реальных экранах журнала проводок/POS.
- **Инвариант:** источник виджета НИКОГДА не протекает в плагин-API (custom-lint-гейт, как на `DeployProfile` в 04 §2.3) — гарантия свободы замены kit.

**Оговорка.** Финальный выбор — за заказчиком в Фазе 05 после калибровки на реальных экранах (журнал проводок AiFina, POS-сетка AiResto). U6 сужает поле и фиксирует, что **архитектурный шов делает выбор обратимым** — это снижает цену ошибки первого выбора почти до нуля.

---

## Верификация (adversarial)

Скептическая перепроверка несущих внешних фактов через RAG (Perplexity web, 2026-07-07). Пытались опровергнуть.

| # | Проверяемый факт | Вердикт | Источник / примечание |
|:---:|:---|:---:|:---|
| 1 | **DevExpress НЕ имеет Flutter DataGrid** (только Xamarin/MAUI), не планирует | ✅ CONFIRMED | supportcenter.devexpress T1223756: «no plans for Flutter в near future»; только .NET MAUI/Xamarin/web. |
| 2 | Syncfusion Community License: <$1M выручки, ≤5 dev, ≤10 сотрудников, никогда >$3M капитала | ✅ CONFIRMED | syncfusion.com/products/communitylicense — все 4 порога совпадают дословно (+ ограничение gov-funded). |
| 3 | **Forui 0.21.0, требует Flutter 3.41.0+** | ✅ CONFIRMED | pub.dev/packages/forui — latest 0.21.0; min Flutter 3.41.0 (с 0.18.0). |
| 4 | PlutoGrid заброшен; trina_grid — активный форк | ✅ CONFIRMED | github doonfrs/trina_grid — v2.2.2, обновлён май 2026, мейнтейнер Feras. |
| 5 | Syncfusion: runtime license key не нужен с 18.3.0.x | ✅ CONFIRMED (уточнено) | Это версия **Syncfusion-пакетов**, НЕ Flutter SDK (Flutter не на v18). Формулировку в §4 исправил. Лицензия юридически всё равно обязательна. |
| 6 | shadcn_flutter — 84 компонента; Moon Design v1 maintenance-only | ✅ CONFIRMED | pub.dev/packages/shadcn_flutter «84 components and growing»; github coingaming/moon_flutter — v1 «maintained as-is… patches only», v2 в фоне. |
| 7 | **`pluto_grid_plus` — «maintained drop-in» (страховочный fallback)** | ❌ REFUTED | pub.dev/README pluto_grid_plus: «no longer maintained, switch to TrinaGrid». Пакет EOL, НЕ живой форк. Исправлено в TL;DR §8, §5, §8: единственный живой OSS-форк — `trina_grid`. |

**Итог верификации:** 6/7 несущих фактов подтверждены; 1 опровергнут (`pluto_grid_plus` не поддерживается — правки внесены). 1 формулировка уточнена (версия 18.3.0.x — Syncfusion-пакета, не Flutter). Вывод рекомендации §8 не меняется (OSS-fallback = только `trina_grid`+`fl_chart`), но **bus-factor OSS-страховки вырос** — единственный форк одного мейнтейнера; отражено в §5. Непроверенные факты из шапки задачи (цены Syncfusion per-developer, i18n RU shadcn-трека, web-bundle-цифры, desktop density-значения) остаются [UNVERIFIED] по существу — не публичны/калибруются в Фазе 05.

---

## Источники

**Perplexity (web, 2026):**
- [1s][2s][3s][4s] shadcn-трек: Forui / shadcn_flutter / flutter_shadcn_ui / Moon Design — зрелость, токены, desktop/web:
  - https://pub.dev/packages/shadcn_flutter
  - https://pub.dev/packages/shadcn_ui
  - https://github.com/coingaming/moon_flutter
  - https://flutter.ducafecat.com/en/pubs/moon_design-package-info
- [2][3][5] Syncfusion Flutter DataGrid — лицензия/Community/Linux/editing:
  - https://github.com/syncfusion/flutter-widgets/blob/master/packages/syncfusion_flutter_datagrid/LICENSE
  - https://www.syncfusion.com/products/communitylicense
  - https://help.syncfusion.com/flutter/datagrid/editing
  - https://www.syncfusion.com/blogs/post/introducing-a-super-fast-datagrid-widget-for-flutter
- [1c][2c][4c] Charts + DevExpress-нет — fl_chart / graphic / Syncfusion charts:
  - https://www.reddit.com/r/FlutterDev/comments/1c1n9ft/what_are_the_best_libraries_to_create_charts/
  - https://www.syncfusion.com/blogs/post/performance-boost-flutter-charts
  - https://www.devexpress.com/xamarin/data-grid/ (подтверждает отсутствие Flutter-грида)
- [1][4][7] Material 3 / ColorScheme / VisualDensity / fluent_ui / macos_ui:
  - https://docs.flutter.dev/release/breaking-changes/material-design-3-token-update
  - https://docs.flutter.dev/release/breaking-changes/new-color-scheme-roles
  - https://api.flutter.dev/flutter/material/VisualDensity-class.html
  - https://pub.dev/packages/token_theme_kit
- [1p][2p] OSS DataGrid — PlutoGrid заброшен, trina_grid / pluto_grid_plus:
  - https://flutter.ducafecat.com/en/pubs/pluto_grid_plus-package-info
  - https://www.reddit.com/r/FlutterDev/comments/1jfekb0/trina_grid_an_actively_maintained_fork_of_pluto/

**Канон-грунт (vault):** `02_Codebase_Architecture.md` (роль `axioma_ui`), `04_UI_Shell_and_Interface.md` §5–6 (контракт-ограничитель, composition engine, D-04.7), `research/R6_flutter_extensibility.md` (Flutter stack 3.44, rfw, standalone).
</content>
</invoke>
