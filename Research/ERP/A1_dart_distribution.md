---
title: "A1 — Дистрибуция Dart-пакетов и версионирование многослойного SDK"
project: AxiomaErpSdk
type: research
phase: 2
date: 2026-07-07
status: done
tags: [axioma, research, dart, pub, distribution, versioning, sdk, licensing, reghub]
related: [R6_flutter_extensibility, V2_tech_verification]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "Swissknifeman erp-sdk/legacy-plans/erp/research/A1_dart_distribution.md | Brain 918325c861c6:Development/Plans/axiomaerpsdk/Current/erp/research/A1_dart_distribution.md"
archive_git_blob: b721bd5d3bb10ec169273eaa08c6bdeaa4c05044
---

# A1. Дистрибуция Dart-пакетов и версионирование многослойного SDK

> Исследование фазы 2 дизайн-программы Axioma. Цель: топология дистрибуции base SDK → aifina_sdk → сторонние модули.
> Все внешние факты — с источниками (раздел «Источники»). Состояние на июль 2026.
> Опирается на R6 (AOT-ограничения: динамической загрузки Dart-кода нет; плагины compile-time first) и V2 (melos + pub workspaces подтверждены).

## TL;DR — ключевые выводы

1. **pub.dev приватных пакетов не имеет и не планирует** — только публичная публикация. GitHub Packages и GitLab Package Registry **не поддерживают pub нативно** (у GitLab открыт feature request с 2020, у GitHub — только dependency graph/Dependabot для Dart, не хостинг). Рабочие приватные реестры 2026: **OnePub** (SaaS, Dart-only), **Cloudsmith** (SaaS, мультиформат), **JFrog Artifactory** (self-hosted/SaaS, нативный pub), **Sonatype Nexus** (pub через community-конфигурацию), **unpub** (self-hosted, слабо поддерживается — legacy), git-dependencies (нулевая инфраструктура).
2. **Санкционный фильтр отсекает западный SaaS**: Cloudsmith (Ирландия/UK), JFrog (US/IL), OnePub — для российского юрлица высокий риск внезапного offboarding. Вывод: **primary-реестр — только self-hosted** (Artifactory self-hosted юридически спорен по лицензии; практичный путь — unpub-форк / собственный минимальный pub-сервер / NORA `[UNVERIFIED — молодой проект]`). Это напрямую усиливает кейс RegHub: **свой pub-совместимый реестр — не роскошь, а санкционная необходимость**, и он же становится дистрибуционным ядром маркетплейса.
3. **КЛЮЧЕВОЙ ФАКТ (подтверждён многократно): Dart — source-centric экосистема.** `dart pub get` скачивает исходники; бинарной дистрибуции библиотек (аналога .jar/.dll/.aar для чистого Dart) **нет и официально не заявлено**. Tree-shaking и AOT-компиляция требуют полного исходного кода всех зависимостей. Официальная позиция Dart-команды: «no way to distribute closed-source Dart package binaries».
4. **Все коммерческие Flutter-SDK-вендоры (Syncfusion, Mapbox, Agora, HERE) решают это одинаково**: Dart-слой — видимый исходник (тонкая обёртка/фасад), проприетарное ядро — либо **нативные бинари** (.so/.framework/.aar через FFI/platform channels), либо **backend за API**, плюс **коммерческая лицензия** (запрет reverse engineering — юридический, не технический). «Закрытый Dart» = контрактно закрытый, технически читаемый.
5. **Для Axioma лучший ответ — вариант (d) contract-first**: сторонний разработчик получает **только контрактные пакеты** (интерфейсы AxiomaContext, типы, manifest-схемы, test-harness с mock-реализацией) — ядро ему физически не нужно, реализация линкуется в нашем CI при сборке дистрибутива (модель v1 «battery-included» это уже предполагает). Прецедент-паттерн в самой экосистеме: **федеративные плагины Flutter** (app-facing package + platform_interface + implementations, регистрация реализации через `instance`-сеттер; `extends` вместо `implements` для неломающей эволюции контракта).
6. **Версионирование слоёв — паттерн «один владелец матрицы»**: Firebase BoM (один артефакт пиннит все модули), Flutter SDK (pinned packages: SDK-версия = авторитет совместимости, solver падает с внятной ошибкой), FlutterFire (`firebase_core` + `*_platform_interface` — мини-матрица через semver-диапазоны). Для Axioma: **aifina_sdk = BoM-авторитет**, модули декларируют `sdk: ^X.Y` в манифесте, pub-solver + наш валидатор enforce'ят матрицу.
7. **Инструментарий стабильности API существует и зрел**: `dart_apitool` (BMW Tech) — извлекает модель публичного API, диффает версии, классифицирует breaking/minor/patch, гейт в CI («declared bump ≥ inferred bump»); аннотации `package:meta` — `@experimental`, `@internal`, `@visibleForTesting`, `@Deprecated('msg')` с analyzer-диагностикой у потребителя.
8. **Melos 7 нативно построен на pub workspaces** (конфиг переехал в root `pubspec.yaml` секцией `melos:`, `resolution: workspace` в каждом пакете, `pubspec_overrides.yaml` упразднён; Dart ≥3.6, рекомендовано ≥3.9; с Dart 3.11 — glob'ы в `workspace:`). `melos version` по conventional commits считает bump'ы и генерит CHANGELOG per-package; публикация — только изменённых пакетов.
9. **Мульти-репо синхронизация решается односторонним экспортом из приватного монорепо**: Copybara (origin_files + transformations: вырезать internal, переписать пути, сменить лицензионные заголовки) либо git subtree push / GH Actions subrepo — публичный репозиторий aifina_sdk = read-only проекция приватного монорепо, release train по тегу.
10. **Лицензионная практика индустрии однозначна**: source-available с non-compete (BUSL, ELv2, FSL) вешают на **ядро/сервер**, а **SDK и клиентские библиотеки — всегда пермиссивные** (Sentry: приложение FSL, все SDK — MIT; Elastic: сервер ELv2, клиенты Apache 2.0; Confluent: платформа CCL, клиенты Apache). Причина: SDK встраивается в чужой коммерческий продукт — любая «серость» убивает adoption. Для Axioma: контрактный developer SDK — Apache-2.0/MIT, ядро axioma_* — проприетарное (никому не выдаётся), модерационный/маркетплейс-договор RegHub — отдельный юридический слой.

---

## 1. Приватные pub-реестры: ландшафт 2026

### 1.1 Сводная таблица

| Решение | Тип | Статус 2026 | pub-нативность | Auth | Риск для РФ-юрлица | Вердикт для Axioma |
|:---|:---|:---|:---|:---|:---|:---|
| **pub.dev** | публичный | эталон | нативный | OAuth Google | низкий (чтение); публикация — только публичная | Только для публичных контрактных пакетов |
| **unpub** | self-hosted OSS | жив, но **слабо поддерживается** («works, but not strongly maintained»); есть сторонний unpub_aws | полный (upload, web UI) | свои токены | нет (self-hosted) | Кандидат на форк-и-владение; фактически прототип RegHub-реестра |
| **OnePub** | SaaS (Dart-only) | активен (CLI 5.x, поддержка Dart 3.9) | полный, «pub.dev experience» | member-bound токены, **rolling TTL 30 дней** — каждое использование продлевает ещё на 30 [corrected V4: не «жёсткое» истечение]; лимит ~25 пакетов подтверждён для **free**-тира; точные лимиты Pro (члены/размер пакета) [UNVERIFIED] | **высокий** (западный SaaS) | Не подходит как primary (санкционный риск — главное) |
| **Cloudsmith** | SaaS мультиформат | активен, Dart — first-class формат, docs обновлены 2026 | нативный (`publish_to: https://dart.cloudsmith.io/OWNER/REPO/`, `dart pub token add`) | API-токены | **высокий** (Ирландия/UK, санкционный комплаенс) | Нет |
| **JFrog Artifactory** | self-hosted / SaaS | зрелый enterprise, нативные pub-репозитории (local + remote-кэш pub.dev + virtual) | нативный | стандартный Artifactory RBAC | SaaS — высокий; self-hosted — риск лицензии/обновлений | Overkill + лицензионный риск |
| **Sonatype Nexus** | self-hosted | pub-hosted репозиторий конфигурируется (официальный гайд Sonatype) | да (hosted) | токены | self-hosted работает автономно; риск только обновлений | Рабочая альтернатива unpub |
| **GitLab Package Registry** | self-hosted/SaaS | **нет нативного pub** (открытый issue #287943); generic packages или мост glpub.dev | нет | CI_JOB_TOKEN (через glpub) | self-hosted GitLab — ок | Нет (без нативной поддержки) |
| **GitHub Packages** | SaaS | **нет поддержки pub** (только dependency graph/Dependabot/advisories для Dart) | нет | — | высокий | Нет |
| **NORA Artifact Registry** | self-hosted OSS (RU) | заявляет pub (Dart/Flutter) среди форматов; один Rust-бинарь, S3 backend, upstream-proxy | заявлена | токены | нет (правообладатель — ООО в РФ) | `[UNVERIFIED]` — молодой проект, один источник; проверить пилотом прежде чем закладывать |
| **git-dependencies** | без реестра | всегда работает | НЕ реестр: pub видит git-dep как opaque, **semver-диапазоны не работают** | делегируется git (SSH deploy key / PAT) | нет | Для внутренних стыков между репо; не для внешних разработчиков |

### 1.2 Механика auth (проверено)

- **Потребление**: `PUB_HOSTED_URL=<registry>` перенаправляет hosted-зависимости; точечно — `hosted: {name, url, version}` в pubspec. Токен: `dart pub token add <url> --env-var DART_PUB_TOKEN` → пишется в `~/.config/dart/pub-tokens.json`. Официально с Dart 2.15.
- **Публикация**: `publish_to: <url>` в pubspec + `dart pub publish`.
- **git-deps**: pub своего auth не имеет — просто `git clone`; в CI нужен SSH deploy key или HTTPS-токен независимо от pub.
- **CI-паттерн**: секрет → `dart pub token add --env-var` в bootstrap джобы; кэшировать `~/.pub-cache`. `dart-lang/setup-dart` умеет OIDC-токены — прецедент автоматизации.

### 1.3 git-dependencies: когда уместны

Плюсы: нулевая инфраструктура, пиннинг `ref: v1.2.3`/SHA (воспроизводимо), одна система доступа (git).
Минусы: **нет semver-резолюции между тегами** (`^1.2.0` не работает), потребителю нужен git-доступ ко всему репо (нельзя выдать «только пакет»), ACL на уровне репо а не пакета, ветки-refs невоспроизводимы, клоны больших репо в CI медленны.

**Правило индустрии** (совпадает с нашей интуицией): git-deps — для экспериментов и тесно связанных внутренних модулей; всё, что выглядит как «платформенный SDK» с >2–3 потребителями, — hosted-реестр.

### 1.4 Выбор для Axioma

| Слой | Механизм | Обоснование |
|:---|:---|:---|
| **(а) Внутренняя разработка** (axioma_* 15 пакетов + продукты) | **pub workspace в монорепо — реестр не нужен вообще**; на стыке отдельных репо (если продукт живёт вне монорепо) — git-deps по тегам | workspace даёт path-резолюцию всех пакетов без публикации; git-deps закрывают ранний период до подъёма реестра |
| **(б) Выдача SDK внешним разработчикам** | Контрактные пакеты (см. §2) — **публично на pub.dev** (максимальный DX: docs на pub.dev, semver, zero-auth) ЛИБО **собственный pub-реестр RegHub** если пакеты нельзя публиковать открыто | pub.dev = бесплатный CDN + доверие; свой реестр = контроль доступа + приём модулей в обратную сторону |
| **(в) Приём модулей от третьих лиц** | **Собственный pub-совместимый реестр в составе RegHub** (форк unpub / свой сервер по pub-протоколу: спецификация Hosted Pub Repository открыта) | западный SaaS отпадает по санкциям; RegHub всё равно нужен для модерации/сборки — реестр становится его хранилищем |

---

## 2. Ключевой вопрос: как выдать SDK, не раскрывая ядро

### 2.1 Фундаментальное ограничение (подтверждено)

Dart pub — **source-centric**: скачиваются исходники, компилятору нужен весь код для tree-shaking/AOT. Официальная позиция: способа дистрибуции closed-source Dart-бинарей библиотек **не существует**; issues в dart-lang открыты годами без движения. `--obfuscate` работает **только при AOT-сборке конечного приложения** (переименование символов в бинаре) — к дистрибуции пакетов неприменим. Обфускация исходников Dart-пакета технически возможна, но community-консенсус: хрупко, ломает отладку у потребителя, обратимо — никто из серьёзных вендоров так не делает.

### 2.2 Разбор вариантов

| Вариант | Суть | Прецеденты | Реализуемость | DX стороннего разработчика | Вердикт |
|:---|:---|:---|:---|:---|:---|
| **(a) Facade-пакет + линковка реализации у нас** | Публичный пакет: интерфейсы + типы + заглушки; настоящая реализация подставляется в нашем CI при сборке дистрибутива | Федеративные плагины Flutter: app-facing + platform_interface + impl; реализация регистрируется через `Platform.instance =` | Высокая: pub-механика это умеет (dependency_overrides / workspace в сборочном CI подменяет facade-impl) | Хороший, НО разработчик не может запустить продукт целиком — нужен mock/dev-runtime | ✅ Составная часть решения |
| **(b) Source-available + юр. защита** | Выдаём исходники ядра под ограничительной лицензией (BUSL/ELv2/EULA) | HashiCorp (BUSL), Elastic (ELv2), Confluent (CCL) — но ВСЕ они так лицензируют сервер, а не SDK; Sentry: SDK — MIT принципиально | Тривиальная технически | Отличный (полный код, отладка) | ⚠️ Только для избранных партнёров под NDA/договор; массово — ядро утекает (юр. защита в РФ-реалиях слаба) |
| **(c) Обфускация** | Обфусцированный Dart-исходник в пакете | Нет серьёзных прецедентов; community: «possible but fragile» | Низкая: нет поддерживаемого тулинга, ломает analyzer/автокомплит/стектрейсы | Ужасный | ❌ Отвергнуть |
| **(d) Runtime-API: модуль знает только контракты** | Разработчик пишет модуль против контрактных пакетов (AxiomaContext, типы, MCP-схемы); ядро в его среде — mock/test-harness; настоящее ядро существует только в наших сборках | VS Code extensions (vscode.d.ts — только типы, host закрыт); федеративный паттерн Flutter; Shopify/1С-модель «платформа у вендора» | Высокая — и **уже заложена в канон**: плагины только через AxiomaContext, raw SQL запрещён, AI через MCP | Лучший из закрытых: понятный контракт + локальный dev-runtime + эмулятор | ✅ **Основной путь** |

### 2.3 Как это делают коммерческие Flutter-SDK (проверено)

- **Mapbox, HERE, Agora**: Dart-слой = тонкая публичная обёртка; проприетарный движок (GIS/медиастек) — нативные .aar/.framework/.so, вызываемые через platform channels/FFI. «Closed-source» обеспечивается бинарностью нативного ядра + лицензией.
- **Syncfusion** (UI-виджеты — ядро вынести в native нельзя): Dart-исходник **виден покупателю полностью**; защита — исключительно коммерческая лицензия + license key + репутация/обновления.
- Третий путь для SaaS-вендоров: логика на backend, SDK = приятный клиент к API.

**Проекция на Axioma**: ядро axioma_finance/tax (наша «алгоритмическая» ценность — налоговый движок, темпоральные правила) не имеет native-пути (это Dart), значит защита пути (a)+(d): ядро **вообще не покидает нашу инфраструктуру** — ни в исходниках, ни в бинарях. Сторонний модуль компилируется с ядром только в нашем CI (модель v1 «battery-included» это гарантирует архитектурно). Cloud-режим добавляет третий рубеж: чувствительные вычисления можно держать server-side.

### 2.4 Что конкретно получает сторонний разработчик (developer kit)

1. **Контрактные пакеты** (Apache-2.0, публичные): `axioma_contracts` (интерфейсы AxiomaContext, репозитории, события), `axioma_module_api` (manifest-схема, lifecycle-хуки), типы домена (DTO), MCP-tool схемы.
2. **Dev-runtime**: облегчённая mock/in-memory реализация контрактов + сэмпл-данные — модуль запускается и тестируется локально без ядра (аналог `flutter_test` harness; паттерн platform_interface: дефолтная no-op реализация).
3. **CLI + шаблон модуля** (`axioma create module`), валидатор манифеста, `dart_apitool`-проверка против контрактной версии.
4. **Сборка**: разработчик сабмитит исходники модуля в RegHub → two-stage AI-модерация → компиляция с настоящим ядром в нашем CI → подписанный дистрибутив.

Правило эволюции контрактов (из платформенного паттерна Flutter): реализация контракта **`extends` базовый класс, а не `implements`** — добавление метода с дефолтом в базу не ломает существующие модули.

---

## 3. Версионирование многослойного SDK

### 3.1 Паттерн «один владелец матрицы» (изучено на Firebase/AWS/Flutter)

| Экосистема | Авторитет матрицы | Механика |
|:---|:---|:---|
| **Firebase Android** | BoM-артефакт (`firebase-bom:X`) | Потребитель пиннит только версию BoM; модули без версий; Gradle-platform гарантирует взаимную совместимость; апгрейд BoM = атомарный переход на новую протестированную матрицу |
| **Flutter SDK** | версия самого SDK | SDK пиннит точные версии пакетов (collection, path…); solver падает с внятной ошибкой «pinned by flutter_test from the flutter SDK» при конфликте |
| **FlutterFire** | `firebase_core` + `*_platform_interface` | Каждый плагин декларирует диапазоны на core/platform_interface; несовместимости ловит pub-solver; команда релизит плагины скоординированно (release train) |
| **AWS SDK** | core runtime + опциональный BoM (Java) | Модульные клиенты + общие runtime-пакеты с semver-диапазонами; монорепо-координация релизов |

Общие практики: (1) авторитет один — BoM/SDK/core; (2) регулярный release train — кто не успел, едет следующим; (3) матрицу enforce'ит нативный solver пакетного менеджера, не самописный; (4) человекочитаемая таблица «known-good» комбинаций публикуется отдельно.

### 3.2 Проекция на Axioma (3 слоя)

```
axioma_* (ядро, приватное)  ←  aifina_sdk / airesto_sdk (продуктовый SDK)  ←  модули третьих лиц
```

- **aifina_sdk = BoM-авторитет**: его версия пиннит точные версии контрактных пакетов (как Flutter пиннит collection). Версия aifina_sdk — единственное число, которое знает сторонний разработчик.
- Модуль в манифесте декларирует `aifina_sdk: ">=2.3.0 <3.0.0"`; RegHub при сборке дистрибутива клиента проверяет матрицу (pub-solver сделает это сам + наш валидатор даёт человекочитаемую ошибку).
- Внутренняя матрица «версия ядра ↔ версия SDK» — приватная, публикуется только строка «SDK 2.3 совместим с модулями X..Y».
- Compat-таблица генерируется из workspace-графа при релизе (практика Firebase release notes).

### 3.3 Инструменты стабильности API (проверено)

- **`dart_apitool`** (BMW Tech, активен): `extract` — модель публичного API в артефакт; `diff` против предыдущего релиза/pub.dev — классификация breaking/minor/patch; CI-гейт «заявленный bump соответствует фактическому». Ключевые флаги: `--set-exit-on-missing-export` (потерянные экспорты), `--ignore-requiredness` (для внутренних пакетов, где мы контролируем всех реализаторов интерфейсов). Важно: добавление метода в интерфейс, который реализуют потребители, — breaking по умолчанию (ровно наш случай контрактов → см. правило `extends` в §2.4).
- **Аннотации** (`package:meta` + core): `@Deprecated('Use X; removal in Y')` (+ специализации `.extend()/.implement()/.instantiate()`), `@experimental` (API может меняться без major), `@internal` (публичен технически, но вне контракта), `@visibleForTesting`. Analyzer показывает диагностику прямо у потребителя.
- **Политика**: контрактные пакеты — строгий SemVer + dart_apitool authoritative; deprecate → минимум один minor-релиз → удаление в major. Внутренние пакеты ядра — `@experimental` свободно, `--ignore-requiredness`.

---

## 4. Workspace / monorepo / multi-repo

### 4.1 Melos 7 + pub workspaces (проверено; согласуется с V2)

- Melos 7 требует pub workspaces: root `pubspec.yaml` с `workspace:` (список путей; glob'ы с Dart 3.11), каждый пакет — `resolution: workspace`; конфиг Melos — секция `melos:` в root pubspec (melos.yaml упразднён); `pubspec_overrides.yaml` больше не генерится. Dart ≥3.6, migration-гайд рекомендует ≥3.9.
- Единый граф резолюции: одна версия зависимости на весь workspace — нет дрейфа между 15 пакетами, быстрее analyzer. `pubspec.lock` коммитится.
- **`melos version`**: парсит conventional commits → semver-bump'ы per-package (режимы linked/independent) → CHANGELOG.md по типам (Features/Bug Fixes) → публикация только изменённых пакетов. Melos локально в dev_dependencies (пиннинг версии в CI).

### 4.2 Связка репозиториев (приватное ядро + публичный SDK)

Паттерн индустрии — **одностороннее зеркалирование из приватного монорепо**:

| Инструмент | Механика | Когда |
|:---|:---|:---|
| **Copybara** (Google) | `origin_files` выбирает subtree, `transformations` (core.move в корень, core.remove internal-файлов, core.replace путей/заголовков), squash или iterative-история, инкрементальный sync | Нужны трансформации: вырезать internal-тесты, сменить лицензионные шапки — наш случай для контрактных пакетов |
| **git subtree push / GH Action subrepo** | Тупое зеркало поддиректории в отдельный репо | Публикуемый код уже чист |
| **Grit и аналоги** | Зеркалирование subtree с историей | Альтернатива без JVM |

**Схема Axioma**: один приватный монорепо (axioma_* + aifina_sdk + контрактные пакеты + продукты) → CI по тегу `sdk-vX.Y.Z`: (1) тесты + dart_apitool-гейт, (2) Copybara-экспорт контрактных пакетов в публичный репо (read-only, squash), (3) `dart pub publish` контрактов на pub.dev/RegHub, (4) релиз-нота с compat-строкой. Внутренние потребители продолжают жить на workspace-путях — публикация их не касается.

### 4.3 Release train

- Кадансный релиз aifina_sdk (напр., ежемесячно): bump авторитета → пересборка всех endorsed-модулей против него в RegHub CI → модули, прошедшие сборку, помечаются совместимыми; упавшие — остаются на предыдущей матрице (semver-диапазон это позволяет).
- Хотфиксы контрактов — patch вне train (по определению неломающие).
- Прецедент координации: FlutterFire — все плагины обновляются вместе под новую версию `firebase_core`/platform_interface.

---

## 5. Лицензирование выдачи SDK

### 5.1 Практика индустрии (проверено)

| Компания | Ядро/сервер | SDK/клиенты | Вывод |
|:---|:---|:---|:---|
| **Sentry** | FSL-1.1 (non-compete, →Apache через 2 года) | **MIT, принципиально все SDK** («This is the license we use for all our SDKs») | Ограничительная лицензия — только на продукт |
| **Elastic** | ELv2 (запрет конкурирующего hosted-сервиса) | клиенты Apache 2.0 | То же |
| **Confluent** | Confluent Community License (запрет конкурирующего SaaS) | клиенты Apache 2.0 | То же |
| **HashiCorp/MariaDB** | BUSL (delayed open source) | клиентские библиотеки MPL/Apache | То же |
| **Syncfusion** | — | коммерческая EULA, исходник виден, запрет редистрибуции | EULA-вариант для платного SDK |

Консенсус: **вешать BUSL/ELv2 на SDK — антипаттерн** (потребитель встраивает SDK в свой коммерческий продукт; юридическая неопределённость «is my app a competing service?» убивает adoption). Non-compete-лицензии таргетят угрозу «конкурирующий хостинг», нерелевантную для клиентских библиотек.

### 5.2 Схема для Axioma

| Артефакт | Лицензия | Обоснование |
|:---|:---|:---|
| Ядро axioma_* | Проприетарная, **не дистрибуцируется вообще** (ни source, ни binary) | Техническая защита сильнее любой юридической (§2) |
| Контрактные пакеты + dev-runtime + CLI | **Apache-2.0** (или MIT) | Паттерн Sentry; нулевое трение для сторонних разработчиков; контракты не содержат ноу-хау |
| Продуктовый SDK (aifina_sdk) партнёрам с расширенным доступом | Source-available EULA (просмотр/отладка — да; редистрибуция/конкурирующий продукт — нет), паттерн Syncfusion; опционально FSL-стиль с DOSP-конверсией | Только если понадобится выдавать больше контрактов; по умолчанию не нужен |
| Модули третьих лиц | Лицензия автора + **договор дистрибуции RegHub** (right to build/sign/distribute, ревшара, модерация) | Юридический слой маркетплейса — аналог App Store Developer Agreement |

---

## 6. Итоговая рекомендованная схема

### 6.1 Топология дистрибуции по слоям

```
┌─────────────────────────────────────────────────────────────┐
│ ПРИВАТНЫЙ МОНОРЕПО (melos 7 + pub workspace)                 │
│  axioma_* (15 пакетов ядра) · aifina_sdk · airesto_sdk       │
│  axioma_contracts · axioma_module_api · axioma_dev_runtime   │
│  продукты AiFina/AiResto                                     │
│  дистрибуция: НИКАКОЙ — workspace-пути; реестр не нужен      │
└──────────────┬──────────────────────────────────────────────┘
               │ CI по тегу: тесты + dart_apitool + Copybara-экспорт
               ▼
┌─────────────────────────────────────────────────────────────┐
│ ПУБЛИЧНЫЙ СЛОЙ (Apache-2.0)                                  │
│  axioma_contracts / module_api / dev_runtime / CLI           │
│  → pub.dev (DX, docs) и/или pub-реестр RegHub (контроль)     │
│  read-only зеркало-репо для issues/докметации                │
└──────────────┬──────────────────────────────────────────────┘
               │ сторонний разработчик: пишет модуль против
               │ контрактов, тестит на dev_runtime, сабмитит source
               ▼
┌─────────────────────────────────────────────────────────────┐
│ REGHUB (свой pub-совместимый реестр + сборочный конвейер)    │
│  приём source → AI-модерация 2-stage → компиляция с          │
│  настоящим ядром в нашем CI → подпись → дистрибутив          │
│  v1: battery-included сборки per-клиент; активация манифестом │
└─────────────────────────────────────────────────────────────┘
```

### 6.2 Решения-кандидаты (для ADR фазы 2)

1. **Реестр**: внутренним — не нужен (workspace); внешним контрактам — pub.dev; приёму модулей — собственный pub-совместимый сервер в RegHub (форк unpub или реализация открытой Hosted Pub Repository spec; NORA — проверить пилотом `[UNVERIFIED]`). Западные SaaS-реестры исключить по санкционному риску.
2. **Закрытость ядра**: вариант (d) contract-first + сборка у нас; варианты (b)/(c) отвергнуть (массовая выдача исходников, обфускация); (a) — как механика подмены facade→impl в сборочном CI.
3. **Версионирование**: aifina_sdk = BoM-авторитет; SemVer + dart_apitool в CI как gate; `@experimental`/`@internal`/`@Deprecated` — обязательная разметка контрактов; правило `extends`-эволюции.
4. **Релизы**: melos version (conventional commits, linked-версии контрактной группы) + месячный release train + Copybara-экспорт по тегу.
5. **Лицензии**: контракты Apache-2.0; ядро проприетарно и недистрибуцируемо; RegHub Developer Agreement как юридический каркас маркетплейса.

### 6.3 Влияние на архитектуру кодовой базы

- Контрактные пакеты надо **выделять с первого дня** (не рефакторить потом): всё, что увидит сторонний разработчик, — отдельные пакеты без импортов из ядра. dart_apitool чувствителен к экспортам — дисциплина `library`-файлов и барrel-экспортов обязательна.
- dev_runtime (mock-реализация AxiomaContext) — не «потом для маркетплейса», а сразу: он же — test-harness наших собственных модулей.
- RegHub получает вторую роль: не только модерация/сборка, но и **pub-реестр** — это его хранилищем артефактов и каналом доставки контрактов, если pub.dev не подойдёт.

---

## Источники

1. unpub (self-hosted private Dart pub server) — https://github.com/pd4d10/unpub
2. OnePub — https://onepub.dev/ ; pricing — https://onepub.dev/Pricing ; changelog CLI — https://pub.dev/packages/onepub/changelog ; CI/CD — https://docs.onepub.dev/guides/ci-cd , https://docs.onepub.dev/workflows/setting-up-ci-cd
3. Cloudsmith Dart repositories — https://docs.cloudsmith.com/formats/dart-repository
4. JFrog Artifactory pub repositories — https://jfrog.com/help/r/jfrog-artifactory-documentation/pub-repositories ; https://jfrog.com/integrations/pub/
5. GitLab: отсутствие нативного pub, feature request — https://gitlab.com/gitlab-org/gitlab/-/issues/287943 ; мост glpub.dev — https://www.reddit.com/r/dartlang/comments/1qcnx4a/made_a_dart_package_registry_for_gitlab_works/
6. GitHub × Dart: только supply-chain security (не хостинг) — https://dart.dev/blog/partnering-with-github-on-supply-chain-security-for-dart-packages
7. Pub dependencies / git-deps — https://dart.dev/tools/pub/dependencies ; env vars (PUB_HOSTED_URL) — https://dart.dev/tools/pub/environment-variables ; custom package repositories — https://dart.cn/tools/pub/custom-package-repositories
8. Nexus + pub — https://help.sonatype.com/en/configure-pub-with-nexus.html
9. Закрытая дистрибуция Dart невозможна (официально/community) — https://stackoverflow.com/questions/57317639/how-to-distribute-closed-source-libraries-in-dart ; https://stackoverflow.com/questions/58680926/how-to-share-a-closed-source-flutter-library-written-in-dart ; https://www.reddit.com/r/dartlang/comments/sryptg/possible_to_ship_binary_package/
10. Федеративные плагины Flutter (contract/platform_interface паттерн) — https://docs.flutter.dev/packages-and-plugins/developing-packages ; https://pub.dev/packages/plugin_platform_interface/versions
11. dart_apitool — https://github.com/bmw-tech/dart_apitool ; changelog — https://pub.dev/packages/dart_apitool/changelog ; semver hygiene — https://devmil.de/2022/08/31/2022-08-31-dart-semver-hygiene/ ; updates — https://devmil.de/2023/05/19/2023-05-19-Dart-apitool-updates/
12. Dart metadata / @Deprecated — https://dart.dev/language/metadata
13. Melos 7 + pub workspaces — https://melos.invertase.dev/getting-started ; automated releases — https://melos.invertase.dev/~259/guides/automated-releases ; pub workspaces — https://dart.dev/tools/pub/workspaces
14. Firebase BoM / releases — https://firebase.google.com/support/releases ; BoM-механика — https://stackoverflow.com/questions/56734702/how-to-ensure-all-firebase-sdks-are-the-compatible-version
15. Flutter pinned packages — https://dart-lang-sdk.mintlify.app/contributing/flutter-packages ; конфликт констрейнтов FlutterFire — https://stackoverflow.com/questions/78756559/trouble-with-flutter-dependency-management
16. Copybara — https://github.com/google/copybara/blob/master/docs/examples.md ; subrepo GH Action — https://github.com/cucumber/action-publish-subrepo ; Grit — https://github.com/grailbio/grit
17. Sentry licensing (FSL для app, MIT для SDK) — https://open.sentry.io/licensing/
18. Fair Source / FSL / FCL — https://fair.io/licenses/ ; список source-available лицензий — https://sourceavailable.org/list-of-source-available-licenses/
19. Confluent Community License — https://www.confluent.io/confluent-community-license/
20. NORA Artifact Registry `[UNVERIFIED]` — https://git.getnora.io/nora
21. Санкционный контекст (UK trade sanctions 2025) — https://www.cov.com/en/news-and-insights/insights/2025/04/new-uk-sanctions-targeting-russia
