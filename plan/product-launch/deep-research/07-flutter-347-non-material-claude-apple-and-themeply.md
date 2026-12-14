# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Flutter Systems & Visual Design Craft Architect, специализирующийся на **современном Flutter 3.40–3.47+ (2025–2026: отделение Material/Cupertino, Blank `WidgetsApp`, Impeller 120 FPS, Display P3 wide-gamut Color, Fragment Shaders, Desktop macOS/Windows/Linux craft)**, визуальном языке **Claude Desktop / Apple HIG (Liquid Glass & Vibrancy) / Linear / Raycast / Mercury** и токенизированных дизайн-системах (**W3C DTCG 2025.10 + OKLCH + APCA/WCAG 2.2**).

Провести предельно глубокое инженерно-дизайнерское исследование по теме **«Flutter 3.47+ БЕЗ стандартного Material: выбор лучшего не-Material UI-фундамента (2026), полная дизайн-система "Claude × Apple" (`AiFina Atelier`) и единый компилятор токенов `Themeply` → `@themeply/flutter` (Dart) + Vue 3.5 (CSS)»** для флагманского нативного приложения **AiFina 2.0 (`apps/aifina-client`)**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-04`, гейта **`Design Lock`** и вехи `W1-M4` Мастер-плана, закрыв следующие развилки:
1. **`DF-12` — Архитектурный фундамент Flutter 3.47+ UI без шаблонного Material:** владелец продукта категорически не хочет «типичный Material из коробки» и требует визуал **«среднее между Claude и Apple — минималистичный, воздушный, аж лоснится, тактильно приятный»**, максимально используя новейшие современные возможности Flutter 2025–2026. Выбрать и обосновать оптимальный стек среди:
   - **Опция A:** Чистый **`WidgetsApp` (0 визуального Material) + собственный примитивный кит `aifina_ui`** на базе `Raw*` виджетов Flutter 3.47+ (`RawMenuAnchor`, `OverlayPortal`, `FocusTraversalGroup`, `EditableText`, `Impeller` анимации и шейдеры);
   - **Опция B:** Готовая современная **не-Material Flutter-библиотека 2025–2026** (**Forui**, **shadcn_flutter**, **flutter_shadcn_ui**, **Mix / `flutter_mix`**, **macos_ui / fluent_ui**, **Moon Design**, **Blanket / новые headless-пакеты 2026** — проверить реальную живую активность, поддержку Desktop/keyboard/a11y и совместимость с Flutter `3.47+`!);
   - **Опция C:** Гибрид: **`WidgetsApp` + 1 зрелая headless/primitive библиотека для сложных интерактивных узлов (Popover/Dropdown/Calendar/Focus/Select) + собственный визуальный слой «Claude × Apple» (`aifina_ui`) на токенах `Themeply`**.
2. **`DF-13` — Дизайн-система `AiFina Atelier` (Claude × Apple) и генератор `@themeply/flutter`:** спроектировать полную систему OKLCH-токенов (светлая и тёмная темы, две плотности `comfortable 44px` и `compact 28px`, кириллическая типографика + `tabular-nums`, микровзаимодействия без Android-риппла, защищённые бухгалтерские цвета) и расширение нашего существующего движка **`Themeply` (`packages/themeon`)**, чтобы из **одного `theme.tokens.json` (DTCG 2025.10)** генерировались одновременно строго типизированный Dart-код для Flutter (с Display P3 / wide-gamut `Color.from(...)`) и CSS-токены для Vue 3.5!

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина нашей системы на **2026-12-14**.

## 1. Флагманский Flutter-клиент (`apps/aifina-client`, `[EXTEND]`)
- **Стек и версии:** Dart `^3.14.0`, Flutter `>= 3.47.0 < 4.0.0`, Native Desktop (**macOS, Windows, Linux**) + Mobile (**iOS, Android**). **0% Flutter Web**, **0% бизнес-логики**, **0% прямого SQLite/PG**.
- **Текущие зависимости (`pubspec.yaml`):** `two_dimensional_scrollables: ^0.5.7`, `window_manager: ^0.7.2`, `telosnex_inappwebview: ^1.0.5`, `material_ui: ^1.13.0` *(временный прототип, от визуала Material нужно уйти!)*.
- **Мост к Rust-ядру:** `flutter_rust_bridge` v2 (`aifina-client-bridge`, нативный C-ABI для офлайн `SQLite3MC`) + HTTPS/WS (`aifina-api` для Облака/LAN).
- **Текущий пакет `packages/aifina_ui`:** пока пустой каркас на `32` строки; `AfDualPersonaShell` (147 строк) использует голый `MaterialApp`/`Scaffold`/`TextButton`.
- **Защита White-Label (`AfWhitelabelThemeConsumer`, `[EXISTING]`):** партнёры-бухфирмы могут кастомизировать бренд-акцент через DTCG OKLCH JSON, но слой `axioma_protected_invariants` **запрещает переопределять цвет красного сторно** (`ax.color.accounting.red_storno`, `oklch(0.55 0.22 27.0)`) и критической опасности (`ax.color.status.danger`).
- **Бюджет производительности (L0):** холодный старт Desktop `< 1.2с`, переключение персоны/темы `< 50 ms`, 120 FPS на Impeller (`< 8.3 ms/frame`), обязательный **Windows Skia opt-out** (`< 400 ms`) на корпоративных ПК с проблемными GPU-драйверами или RDP!

## 2. Существующий движок дизайн-токенов (`packages/themeon` / `Themeply`, `[EXISTING]`)
- TypeScript-монорепо Axioma Soft (9 пакетов):
  - `@themeply/core`: 3-уровневая модель токенов (`ref`/`sys`/`comp`), `defineTheme` / `defineAxesTheme` (многоосевые темы: `mode × density × contrast`), сериализатор **DTCG 2025.10**, multi-tenant patches.
  - `@themeply/colors`: генерация 12-ступенчатых OKLCH-шкал из seed-цвета, автоматический гейт контраста **WCAG 2.2 AA/AAA + APCA**, `solveOnColor` / `ensureContrast` / `remediateThemeLookup`, симуляция дальтонизма (CVD).
  - `@themeply/vue`, `@themeply/vite`, `@themeply/tailwind`, `@themeply/cli` (`build/check/diff/mcp`).
- **Цель:** добавить пакет **`@themeply/flutter`** в `packages/themeon`, чтобы Web (`apps/aifina-web` на Vue 3.5 + Nuxt UI v4) и Native (`apps/aifina-client` на Flutter) питались из **одного токенового файла** и выглядели как один премиальный продукт!

## 3. Границы с соседними промптами серии (НЕ дублировать!)
- Инженерный дизайн высокоплотного `AxDataGrid` (`100k` строк), рендеринг 12 компонентов `UiSchemaV2`, Vue 3.5 паритет и Web-криптография — в **`DR-08`**.
- Архитектура клиентских UI-плагинов и SEP-1865 WebView — в **`DR-09`**.
- Информационная архитектура 8 персон, борьба с минусами 1С и онбординг — в **`DR-10` / `DR-11`**.
- Упаковка инсталляторов `.msi`/`.dmg`/`.AppImage` — в **`DR-17`**.
- **Здесь 100% фокуса на: (1) Flutter 3.47+ не-Material UI-фундаменте 2026, (2) анатомии эстетики «Claude × Apple» (палитра, типографика, поверхности, физика анимаций, Desktop window chrome), и (3) компиляторе `@themeply/flutter` + гейте `Design Lock`!**

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий инженерно-дизайнерский разбор (актуальность на **конец 2026**!):
1. **Новейшие возможности Flutter 3.40–3.47+ (2025–2026):**
   - Отделение библиотек `material` и `cupertino` от фреймворка (`Blanket` / `WidgetsApp` / decoupled `material_ui` / `cupertino_ui`), встроенные **headless/raw виджеты** (`RawMenuAnchor`, `RawAutocomplete`, `OverlayPortal`, `WidgetStatesController`, `TreeSliver`, `EditableText`, `SelectionArea`), **wide-gamut Color API** (`Color.from(alpha, red, green, blue, colorSpace: ColorSpace.displayP3)`), Impeller на macOS/Windows/Linux/iOS/Android, **Fragment Shaders** (деликатный шум/стекло/свечение для «лоска» без просадки FPS), нативный Desktop window chrome (`window_manager`, macOS vibrancy/unified titlebar, Windows Mica/Acrylic, Linux CSD).
2. **Реальный аудит не-Material Flutter UI-библиотек (проверить pub.dev / GitHub состояние на 2025–2026!):**
   - **Forui** (minimalist design system, zero Material dependency, headless/styled);
   - **shadcn_flutter** и **flutter_shadcn_ui** (сравнить оба проекта: кто реально не тянет Material, как работают на Desktop/keyboard/IME/кириллице);
   - **Mix (`flutter_mix`)** (utility/token styling engine для Flutter);
   - **macos_ui** / **fluent_ui** (адаптивный нативный подход vs единый брендовый стиль «Claude × Apple»);
   - **Moon Design** / другие свежие не-Material киты 2025–2026.
   - *Строго запрещено выдумывать несуществующие пакеты или API — помечай неподтверждённое тегом `[UNKNOWN / NEEDS EMPIRICAL TEST]`!*
3. **Инженерная анатомия эстетики «Claude × Apple × Linear × Mercury»:**
   - **Поверхности и глубина без Material-теней:** тёплые каменные/кремовые нейтралы в светлой теме (в духе Claude: мягкий тёплый фон `#FAF9F5` / `#F4F2EC`, чистые белые карточки, тончайшие `0.5–1px` полупрозрачные hairlines) и глубокий тёплый графит в тёмной теме (не чёрный `#000` и не холодный синюшный Material!), аккуратный сдержанный акцент, **0 Android `InkSplash` ripple**.
   - **Типографический лоск для кириллицы и финансов:** сравнение шрифтовых пар (Inter / SF Pro / Golos Text / Onest / IBM Plex Sans / Geist + JetBrains Mono / SF Mono) с обязательными OpenType-фичами `tnum` (табличные цифры), `cv05`/`ss01`, правильным кириллическим кернингом и контрастом по **APCA** (`Lc 75..90` для основного текста, `Lc 60` для вторичного).
   - **Тактильные микровзаимодействия 120 FPS:** пружинная физика (`SpringSimulation`), мгновенный hover/press (`80–120ms`), деликатный Apple-style focus ring (`2px` offset), плавные skeleton-лоадеры, без «дёрганых» Material-переходов.

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Глубокий аудит не-Material UI-стеков Flutter 3.47+ и вердикт (`DF-12`)
- Сравнить **6+ кандидатов** (`Чистый WidgetsApp + aifina_ui`, `Forui`, `shadcn_flutter`, `flutter_shadcn_ui`, `Mix + aifina_ui`, `macos_ui/fluent_ui`, `Гибрид WidgetsApp + headless primitives + aifina_ui`) по **9 жёстким осям**:
  1. 0% визуального Material (чистый `WidgetsApp`, никаких `Theme.of(context)` от Material);
  2. Полноценный Desktop UX (Win/macOS/Linux: выделение текста, `Tab` focus traversal, ховеры, скроллбары, правый клик, IME/кириллица);
  3. Мобильный UX (iOS/Android: safe area, touch targets, sheets);
  4. Живая совместимость с Flutter `3.47+` (bus factor, частота релизов 2025–2026, лицензия MIT/BSD);
  5. Управляемость на 100% из токенов `Themeply` (вкл. `comfortable`/`compact` плотность и White-Label);
  6. Impeller 120 FPS + расход RAM + работа при Skia fallback на Windows RDP;
  7. Готовность базовых сложных примитивов (DatePicker, Combobox/Async Search, Popover, ContextMenu, Tooltip, Toast, Command Palette, Split View, Dialog/Sheet);
  8. Трудоёмкость сборки 20 базовых компонентов в Волне 1 (`LOC` / недели);
  9. Иммунитет к апгрейдам Flutter.
- **Обязательный артефакт:** Матрица `6+ кандидатов × 9 осей` + формальный вердикт (`Основной выбор / Резерв / Отвергнутые / Как проверить за 1 день на PoC`).

## Блок 2. Дизайн-система `AiFina Atelier` («Claude × Apple») — полная спецификация токенов (`DF-13`)
- Зафиксировать **полную 3-уровневую систему токенов (`ref / sys / comp`)** с точными OKLCH-значениями:
  - **Светлая тема («Warm Parchment × Apple Crisp»)** и **Тёмная тема («Warm Obsidian × Apple Craft»)**: `bg.canvas`, `bg.sidebar`, `bg.surface`, `bg.surface.elevated`, `bg.hover`, `bg.selected`, `border.hairline`, `border.strong`, `text.primary`, `text.secondary`, `text.muted`, `accent.primary`, `accent.subtle`, статусы (`success`, `warning`, `danger`, `info`) + **неприкосновенные бухгалтерские инварианты** (`accounting.red_storno`, `accounting.debit`, `accounting.credit`, `tax.urgent`).
  - **Две оси плотности (`comfortable` для Собственника / `compact` для Главбуха):** точные размеры высоты строк (`44px / 28px`), отступов, радиусов (`6/8/12px`), размеров инпутов и кнопок.
  - **Типографическая шкала** (Display / Page Title / Section / Body / Dense Table / Mono Money / Caption) с выбором лучшей кириллической пары шрифтов и OpenType `fontFeatures`.
  - **Кинетика и глубина:** длительности, кривые/пружины, правила тонких теней (ambient + crisp key shadow, никакой «грязной» Material elevation), опциональные Impeller-эффекты (лёгкий glass/blur в top-bar/overlays с автоотключением на software Skia / `prefers-reduced-motion`).
  - **Нативный Desktop Window Chrome:** рекомендации для macOS (скрытый titlebar + светофоры внутри sidebar), Windows (кастомный компактный titlebar + `window_manager` snap layouts), Linux (чистый CSD/SSD).
- **Обязательный артефакт:** Полная таблица OKLCH-токенов (Light + Dark + Density + Protected Invariants) + таблица типографики и анимаций + спецификация 5 эталонных экранов для гейта **`Design Lock`** (`aifina_ui_gallery`).

## Блок 3. Архитектура компилятора `@themeply/flutter` (единый источник для Flutter + Vue 3.5) (`DF-13`)
- Спроектировать расширение `packages/themeon` — новый пакет **`@themeply/flutter`**:
  - Вход: единый `theme.tokens.json` (DTCG 2025.10) + оси `mode` (`light|dark`) × `density` (`comfortable|compact`).
  - Выход 1 (Web): существующий `@themeply/vue` + `@themeply/tailwind` → CSS Custom Properties для `apps/aifina-web` (Vue 3.5 + Nuxt UI v4).
  - Выход 2 (Flutter): детерминированный `aifina_tokens.g.dart` (`InheritedWidget` / `AfThemeData` без зависимости от Material `ThemeData`, поддержка wide-gamut `Display P3` с fallback в sRGB, `lerp` для плавного переключения темы/плотности за 150 ms, runtime-наложение партнёрского White-Label JSON с жестким фильтром `axioma_protected_invariants` и авто-проверкой контраста!).
- **Обязательный артефакт:** Mermaid `flowchart` пайплайна `Themeply → Dart + Vue CSS` + пример входного DTCG-фрагмента и сгенерированного Dart-кода `AfThemeData` + матрица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2).

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **Ввод текста на русском/казахском/арабском (IME) без `MaterialApp`:** если мы уходим от `MaterialApp` на чистый `WidgetsApp`, как обеспечить полноценный `EditableText`, копипасту, системное контекстное меню, курсор и локализацию на Win/macOS/Linux/iOS/Android без скрытых крашей «No MaterialLocalizations found»!
2. **Windows с устаревшими драйверами Intel HD или удалённый рабочий стол (RDP):** как переключение на Skia/software rendering отключает тяжёлые blur/shaders и сохраняет кристальную чёткость шрифтов и `0.5–1px` границ.
3. **Нестандартное дробное масштабирование Windows (125% / 150%) и Linux HiDPI:** как избежать «плавающей» толщины `1px` hairlines и мыльной кириллицы во Flutter Desktop (физическое выравнивание `1.0 / devicePixelRatio`).
4. **Плавное переключение темы Light ↔ Dark и плотности `44px ↔ 28px` на экране с 200 виджетами:** как перерисовать без jank (`< 50 ms`) и без пересоздания состояния полей (`StatefulWidget` preservation).
5. **Партнёрский White-Label с токсичным или неконтрастным цветом:** бухфирма задала жёлтый акцент `#FFFF00` на белом фоне или попыталась перекрасить `red_storno` — как `Themeply` (на сервере) и `AfWhitelabelThemeConsumer` (на клиенте) гарантируют читаемость APCA/WCAG AA и неизменность `red_storno`.
6. **Мобильная адаптация (iOS/Android `390×844`) той же дизайн-системы:** как боковой sidebar, hover-действия и верхняя панель безболезненно трансформируются в touch-friendly навигацию и bottom sheets в Волне 2, не ломая Desktop-код Волны 1.
7. **Доступность клавиатуры и скринридеров (a11y) в кастомном не-Material ките:** как не потерять `FocusNode`, `Shortcuts`, `Semantics`, `Tab`-обход и видимый focus ring при отказе от готовых Material-кнопок.

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** при отказе от Material во Flutter Desktop/Mobile и построении собственной дизайн-системы на базе `Themeply`, с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** официальные релиз-ноты и документация Flutter `3.40–3.47+` (Material decoupling, Impeller, wide-gamut Color, `WidgetsApp`, `OverlayPortal`), актуальные репозитории Forui / shadcn_flutter / flutter_shadcn_ui / Mix, Apple HIG (2025–2026), W3C DTCG 2025.10, APCA/WCAG 2.2, актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить локальным прототипом>]`.
3. **Точность идентификаторов:** сохранять `apps/aifina-client`, `aifina_ui`, `Themeply` (`packages/themeon`), `@themeply/flutter`, `AfWhitelabelThemeConsumer`, `ax.color.accounting.red_storno`, `Design Lock`, `aifina_ui_gallery` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, реализующий `ADR-PL-04`, `@themeply/flutter` и `aifina_ui_gallery` (`Design Lock`).
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. Аудит Flutter 3.47+ без Material и анатомия эстетики Claude × Apple (2026)`
   - `## 2. Вердикты по развилкам DF-12 и DF-13`
   - `## 3. Полная спецификация токенов `AiFina Atelier` (OKLCH, типографика, плотность, кинетика)`
   - `## 4. Архитектура компилятора `@themeply/flutter` и спецификация гейта `Design Lock``
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`
