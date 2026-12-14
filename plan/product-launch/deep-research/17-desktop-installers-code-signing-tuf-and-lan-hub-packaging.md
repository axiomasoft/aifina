# РОЛЬ И ЦЕЛЬ DEEP RESEARCH АУДИТА

Ты — Principal Desktop Release Engineering, Cross-Platform Packaging & Multi-Repo Build Architect, проектировавший промышленную доставку нативных desktop-приложений (Flutter + встроенные Rust-библиотеки + вспомогательные воркеры) уровня **VS Code / Linear / Raycast / Telegram Desktop / 1С:Предприятие / JetBrains Toolbox** под **Windows, macOS, Linux (вкл. Astra Linux ЗПС)**, с криптографическим автообновлением (**TUF `Slot A/B`**), подписью кода ОС, 1-клик установкой локальных офисных серверов и воспроизводимым мульти-репозиторным CI/Docker (Rust Cargo + PHP Composer + TypeScript pnpm).

Провести предельно глубокое инженерно-релизное исследование по теме **«Дистрибуция и упаковка "Скачал и работает": нативные инсталляторы Desktop (Win/macOS/Linux/Astra ZPS), подпись кода, TUF `Slot A/B` автообновления, 1-клик установщик "Офисного LAN Hub" без DevOps и воспроизводимая мульти-репозиторная сборка/Docker CI (`aifina + erp-sdk + portal-kit`)»**.

Исследование должно **разблокировать конкретные решения** для `ADR-PL-08` и вех `W1-M1` / `W1-M3` / `W1-M4` Мастер-плана, закрыв следующие развилки:
1. **`DF-25` — Архитектура сборки, упаковки, подписи и автообновления клиентского дистрибутива + «Офисного LAN Hub»:**
   - как упаковать в **один чистый скачиваемый файл** для обычного пользователя Windows/macOS/Linux сразу 5 разнородных артефактов: (1) нативный Flutter Desktop `apps/aifina-client`, (2) скомпилированную нативную Rust-библиотеку `aifina-client-bridge` (`.dll`/`.dylib`/`.so` с `sqlite3mc 2.7.1`), (3) песочный бинарник `aifina-parser-worker` (`libxml2 2.15.4` + 5 CVE-патчей), (4) встроенный базовый налоговый пакет `packs/ru` (`.atcp` + `.wasm`/`.cwasm`) и (5) нативный TUF-обновлятор **`crates/aifina-launcher`** (`Slot A / Slot B`, `tough >= 0.24.0`);
   - как упаковать **1-клик установщик «Офисный сервер AiFina (LAN Hub)»** для офисов на `5–50` бухгалтеров (где нет Linux DevOps!) — сравнить варианты базы данных и службы (встроенный portable/managed **PostgreSQL 19** под Windows Service / `systemd` / macOS LaunchDaemon vs Docker-бандл vs встроенный режим `aifina-server` поверх `SQLite3MC` в WAL для малых команд `<= 10` чел. — с честной оценкой конкурентности!), автоматические локальные бэкапы и веб-мастер первичной настройки;
   - актуальная на **2026 год** реальность **подписи кода (Windows Authenticode / Azure Trusted Signing / РФ-сертификаты против SmartScreen, macOS Developer ID + Notarization, Linux GPG/DEB/AppImage + Astra Linux ЗПС)** для компании из РФ!
2. **`OQ-04` — Мульти-репозиторная стратегия зависимостей и Docker CI (`aifina + erp-sdk + polyglot-kit + portal-kit + pubhub + billium-rust`):** сейчас `aifina/Cargo.toml` использует `path = "../packages/erp-sdk/crates/axioma-*"`, что **уже сломало** `deploy/oci/Containerfile.aifina-server` (и локальную сборку при рассинхроне `erp-sdk`!). Спроектировать чистую, надёжную систему версионирования, локальных dev-оверрайдов и reproducible CI/Docker сборок одновременно для **Rust (Cargo), PHP (Composer) и TS (pnpm)** по 10+ приватным репозиториям.

---

# САМОДОСТАТОЧНЫЙ ЛОКАЛЬНЫЙ КОНТЕКСТ ПРОЕКТА

> **Важно:** У тебя нет доступа к нашему локальному репозиторию, ADR и коду. Ниже приведена полная фактическая картина нашей системы на **2026-12-14**.

## 1. Живые сборочные артефакты и ограничения (`[EXISTING]` / `[BROKEN]`)
- **Нативные бинарники и библиотеки, которые должны попасть в Desktop-дистрибутив (`[EXISTING]`):**
  1. `apps/aifina-client` (Flutter `>= 3.47.0`, Dart `^3.14.0`, нативный Desktop Win/macOS/Linux; `aifina_bridge` использует Dart Native Assets `hook/build.dart` с опцией `prebuilt_lib_dir` и `build_from_source: false`);
  2. `crates/aifina-client-bridge` (`flutter_rust_bridge =2.13.0` + `aifina-store-sqlite` на `sqlite3mc 2.7.1` / SQLite `>= 3.54`, `libsqlite3-sys` патчен через `erp-sdk`);
  3. `crates/aifina-parser-worker` (выделенный дочерний бинарник с прилинкованным пропатченным `libxml2 2.15.4`, запускаемый в `bwrap`+`seccomp` на Linux / `sandbox-exec` на macOS / `AppContainer`+`JobObject` на Windows);
  4. `crates/aifina-launcher` (нативный Rust-бинарник автообновления поверх `tough >= 0.24.0` TUF + атомарное переключение `Slot A / Slot B`, совместимый с Astra Linux ЗПС);
  5. `packs/ru` (базовый `.atcp` v2 + `packs/ru.wasm`).
- **Серверный бинарник для LAN Hub и Cloud (`[EXISTING]`):**
  - `crates/aifina-server` (единый Rust-бинарник `Axum 0.8` + `sqlx 0.9` + `Wasmtime =51.0.1`).
  - **Живые баги в `deploy/oci/`:** `Containerfile.aifina-server` не включает `../packages/erp-sdk` в контекст сборки и задаёт `ENV AIFINA_LISTEN_ADDR="0.0.0.0:8080"` вместо `AIFINA_BIND_ADDR` (которое реально читает `main.rs:52`); `Containerfile.aifina-web` падает из-за импорта `../../../crates/aifina-studio/src/adapters/account_card.json`.
- **Мульти-репозиторная экосистема (10+ приватных репозиториев на GitHub `axiomasoft/*`):**
  - Rust: `aifina` → зависит от 39 крейтов `erp-sdk` (плюс новый `polyglot-kit`); отдельно `billium-rust`, `agenthub`.
  - PHP: `portal-kit` → зависит от `packman`, `azguard`, `tenant`, `tariffler`, `controllm`, `billium-laravel`, `polyglot-php` (в `packman` уже есть прецедент `resources/distribution/packages.json`).
  - TS: `apps/aifina-web`, `portal-kit-ui` → зависят от `themeon` (`Themeply`).

## 2. Незыблемые законы безопасности и доставки (L0)
1. **Нулевой риск «битого обновления» в разгар сдачи отчётности:** автообновление Desktop и LAN Hub обязано работать по схеме **`Slot A / Slot B` с криптографической проверкой TUF Ed25519** и автоматическим откатом на предыдущий слот при сбое старта (`health-check` fail за `<= 15с`), без трогания пользовательской БД `.aifina` до явной резервной копии (`VACUUM INTO`)!
2. **Офлайн/Air-Gap доставка обновлений:** корпоративный админ может скачать подписанный `.aup` (AiFina Update Package) + `.atcp-bundle` на флешку и обновить закрытый контур без доступа к интернету.
3. **Запрет запуска БД из облачных папок (OneDrive/Dropbox/Яндекс.Диск) и SMB-шар (`StorageSafetyGate`):** инсталлятор обязан по умолчанию класть данные строго в безопасный локальный системный каталог ОС (`%LOCALAPPDATA%\AiFina`, `~/Library/Application Support/AiFina`, `~/.local/share/aifina`).
4. **Воспроизводимость сборок (`--locked`):** никаких «плавающих» зависимостей в релизных сборках; CI и Docker обязаны собираться детерминированно без зависимости от локального дерева папок на машине разработчика!

## 3. Границы с соседними промптами серии (НЕ дублировать!)
- Протокол контроля N мест в LAN (`SeatLeasePort`) и анти-клонирование `.axlic` — в **`DR-02`**.
- Облачный multi-tenant Docker Provisioning и `Host Deployer Agent` — в **`DR-15`**.
- Кросс-языковой формат миграций и примитивов `polyglot-kit` — в **`DR-05` / `DR-06`**.

---

# ОБЯЗАТЕЛЬНЫЙ КОНКУРЕНТНЫЙ, ТЕХНОЛОГИЧЕСКИЙ И SOTA-БЕНЧМАРК (2026)

Провести глубокий инженерный разбор (актуальность на **конец 2026**!):
1. **Упаковка Flutter Desktop + Rust Native Library (2025–2026):**
   - **Windows:** **WiX Toolset v5/v6 (`.msi`)** vs **Inno Setup 6 (`.exe`)** vs **MSIX** vs **Velopack** (сравнить с нашим собственным `aifina-launcher` TUF `Slot A/B`, установкой без прав администратора `Per-User` в `%LOCALAPPDATA%` vs `Per-Machine` для терминальных серверов, обходом Windows SmartScreen в 2026 — актуальные ограничения для РФ-компаний при получении OV/EV Code Signing и Azure Trusted Signing!).
   - **macOS:** Universal Binary (`lipo` arm64 + x86_64 для Rust `.dylib` + `aifina-parser-worker` + Flutter `.app`), `create-dmg` / `.pkg`, Apple Developer ID + `notarytool` (и поведение macOS Sequoia/Tahoe Gatekeeper при обновлении `Slot A/B` — почему мутация внутри `.app` ломает code signature, и как правильно размещать `Slot A/B` в `Application Support` или обновлять целый `.app` бандл!).
   - **Linux & Astra Linux ЗПС:** `.AppImage` vs `.deb` / `.rpm` vs Flatpak, интеграция с **Astra Linux (Замкнутая программная среда ЗПС — ГОСТ-подпись ELF-бинарников)**, проверка наличия `/usr/bin/bwrap` и AppArmor-профилей Ubuntu 24.04/26.04 (где unprivileged user namespaces для `bwrap` ограничены AppArmor без явного профиля!).
2. **Упаковка «1-клик Офисного LAN Hub» (5–50 пользователей без DevOps):**
   - Сравнить **3 способа упаковки БД внутри LAN Hub**:
     1. **Управляемый Portable PostgreSQL 19** (официальные бинарники PG19 + `initdb` + автоматическая настройка `postgresql.conf`/`pg_hba.conf` + Windows Service / `systemd` внутри единого установщика `AiFina Office Hub`);
     2. **Встроенный `aifina-server` поверх `SQLite3MC` (WAL + single-writer actor)** для мини-офисов `2..10` человек + автоматическая миграция на PG19 для `11..500` человек (реальные лимиты конкурентности и блокировок SQLite WAL при 10 vs 50 бухгалтерах!);
     3. **Docker Desktop / Podman / Linux Appliance OVA-образ** (плюсы/минусы в реальных российских офисах, где у бухгалтерии стоит обычный Windows 10/11 ПК).
3. **Multi-Repo Build & Dependency Engineering (2025–2026):**
   - **Rust:** Cargo `[patch]` local dev overrides vs Git pinned rev/tag (с SSH/deploy token в Docker BuildKit `--mount=type=secret`) vs Private Sparse Cargo Registry (**Kellnr / Cloudsmith / Forgejo Package Registry**) vs Cargo Vendor tarball для офлайн/Docker сборок.
   - **PHP:** Private Composer Repository (`Satis` / `Forgejo` / `Packman` static `packages.json` + signed dist zip) vs `path` repositories в dev.

---

# КОНКРЕТНЫЕ ВОПРОСЫ И ОБЯЗАТЕЛЬНЫЕ ВЫХОДНЫЕ АРТЕФАКТЫ

## Блок 1. Кроссплатформенная упаковка Desktop, подпись ОС и TUF `Slot A/B` (`DF-25`)
- Спроектировать **точную файловую раскладку установленного приложения** на Windows, macOS и Linux (включая то, как `aifina-launcher` переключает `Slot A / Slot B`, **не ломая Apple Notarization/Code Signature на macOS** и **Astra Linux ЗПС на Linux**, и где лежит пользовательская БД `.aifina` + `seal.jcs`).
- Дать **честный, актуальный на конец 2026 года план подписи кода** для Windows, macOS и Linux (включая обходные/доступные юридические и технические пути для РФ-команды, и что делать с AppArmor для `bwrap` на Ubuntu 24.04/26.04!).
- Прописать **полный пайплайн сборки 1 клиента из CI** (GitHub Actions / self-hosted runners: сборка `aifina-client-bridge` + `aifina-parser-worker` + `aifina-launcher` + `flutter build` + `packs/ru` → упаковка инсталлятора → TUF-подпись метаданных → публикация на портале `portal.aifina.ru/downloads`).
- **Обязательный артефакт:** Сравнительная таблица форматов инсталляторов (`Win / macOS / Linux / Astra ZPS × Формат × Подпись × TUF Slot A/B совместимость × Ограничения 2026`) + дерево файлов установленного пакета на 3 ОС + Mermaid `flowchart` атомарного TUF-обновления с авто-откатом.

## Блок 2. Архитектура «1-клик Офисного LAN Hub» (для 2–50+ пользователей без DevOps) (`DF-25`)
- Сравнить **3 архитектуры упаковки LAN Hub** (`Embedded Portable PG19 Service`, `SQLite3MC WAL для <=10 + PG19 для >10`, `Docker/VM Appliance`) строго по **7 осям**: простота установки не-айтишником на Windows-ПК в офисе, надёжность при 50 конкурентных бухгалтерах, скорость и надёжность локальных бэкапов (вкл. на флешку/NAS/облако), работа без прав админа vs служба ОС, потребление RAM, совместимость с `Paired FORCE RLS` и `SeatLeasePort`, стоимость сопровождения.
- Спроектировать **3-минутный мастер установки LAN Hub**: установка службы → авто-инициализация БД и TLS-ключа → ввод ключа `ACT-...` → выдача кода/QR подключения для остальных 49 ПК офиса + встроенный планировщик ежедневных шифрованных бэкапов (`pg_dump`/`pg_basebackup` или `VACUUM INTO`).
- **Обязательный артефакт:** Сравнительная таблица 3 вариантов LAN Hub + формальный вердикт + пошаговая схема установки и авто-бэкапов LAN Hub.

## Блок 3. Мульти-репозиторный CI/Docker и починка `deploy/oci/` (`OQ-04`)
- Спроектировать **единую систему управления зависимостями across 10+ приватных репозиториев** (Rust: `aifina`, `erp-sdk`, `polyglot-kit`, `billium-rust`, `agenthub`; PHP: `portal-kit`, `packman`, `tariffler`, `tenant`, `azguard`, `controllm`; TS: `themeon`, `aifina-web`):
  - Как разработчик на локальной машине работает с живыми соседними папками (`../packages/erp-sdk` через `.cargo/config.toml` / `composer.local.json`), но **git-коммиты `Cargo.toml`/`composer.json` и Dockerfiles НИКОГДА не зависят от `../`**!
  - Сравнить **Private Sparse Registry (Forgejo/Kellnr/Satis)** vs **Git pinned tags + BuildKit SSH secrets** vs **Vendored release bundles** (вкл. Air-Gap совместимость!).
  - Дать точный план починки `deploy/oci/Containerfile.{aifina-server,aifina-parser-sandbox,aifina-web}` (`AIFINA_BIND_ADDR`, контекст `erp-sdk`, отвязка `account_card.json`).
- **Обязательный артефакт:** Сравнительная матрица multi-repo стратегий (Rust + PHP + TS) + готовый шаблон воспроизводимого `Containerfile.aifina-server` (концептуальный с BuildKit) + матрица `[EXISTING] / [EXTEND] / [NEW/PROPOSED]` (Волна 1 vs Волна 2).

---

# ОБЯЗАТЕЛЬНЫЙ ЧЕКЛИСТ ГРАНИЧНЫХ СЦЕНАРИЕВ, РЕЖИМОВ ОТКАЗА И СЛЕПЫХ ЗОН

Для каждого сценария дай **детерминированное инженерное решение**:
1. **Обрыв электричества или битый бинарник при автообновлении `Slot A → Slot B`:** новый слот `Slot B` падает при запуске (`exit != 0` или не проходит self-test `aifina-client-bridge`) — как `aifina-launcher` за `< 15с` откатывается на `Slot A` и не трогает БД (или откатывает БД из пред-миграционного `VACUUM INTO` снапшота!).
2. **Антивирус Windows Defender / Касперский на ПК бухгалтера заблокировал `aifina-parser-worker.exe` или `.dll`:** как диагностика `StartupPreflight` даёт пользователю понятное сообщение, а не загадочный краш «Failed to load dynamic library».
3. **Ubuntu 24.04 / 26.04 с ограничением AppArmor на unprivileged user namespaces (`kernel.apparmor_restrict_unprivileged_userns = 1`):** `bwrap` в `aifina-parser-sandbox` возвращает `EPERM` — как `.deb`-пакет (через официальный AppArmor-профиль) и `.AppImage` решают это безопасно.
4. **Пользователь скопировал файл `.aifina` в папку `OneDrive` / `Яндекс.Диск` или на сетевую папку `\\SERVER\Share`:** как инсталлятор и `StorageSafetyGate` блокируют повреждение WAL и предлагают перенести файл в безопасную локальную папку (или включить режим LAN Hub).
5. **Обновление схемы БД на 50-местном LAN Hub (`v1.1 → v1.2`):** на сервере обновился Hub, а 20 из 50 ПК в офисе ещё запущены на старом клиенте `v1.1` — как TUF-обновлятор раздаёт новый клиент **локально прямо с LAN Hub** (0 нагрузки на внешний интернет офиса и работа в Air-Gap!) и контролирует совместимость `N-1`.
6. **Конфликт версий `erp-sdk` при сборке Docker-образа `aifina-server` в CI:** разработчик запушил коммит в `aifina`, требующий новый крейт из `erp-sdk`, не обновив пин — как CI ловит это за `< 10с` на preflight.
7. **Удаление программы (Uninstall) пользователем:** как гарантировать, что деинсталлятор **никогда не удалит без тройного явного подтверждения бухгалтерские базы `.aifina` и локальные бэкапы**!

**Слепые зоны (What we didn't even think to ask):**
Назови **5 самых болезненных неочевидных рисков** в кроссплатформенной дистрибуции Flutter+Rust, подписи ОС для РФ-продукта, упаковке LAN Hub и multi-repo CI, с приоритизацией `P0 / P1 / P2`.

---

# ПОЛИТИКА ИСТОЧНИКОВ, ТОЧНОСТИ И НЕИЗВЕСТНОГО

1. **Опора на первоисточники:** документация Flutter Desktop packaging & Native Assets (`hook/build.dart`), TUF Specification / `tough`, WiX v5/v6 / Inno Setup / Apple `notarytool` / macOS Code Signing, Ubuntu 24.04–26.04 AppArmor + `bubblewrap`, Astra Linux ЗПС, Cargo Sparse Registries & `[patch]`, Composer Satis, Docker BuildKit secrets, актуальность на **2026-12-14**.
2. **Эпистемическая маркировка:** `[VERIFIED: <источник, версия/дата>]`, `[ASSUMPTION: <обоснование>]`, `[UNKNOWN / NEEDS EMPIRICAL TEST: <как проверить на чистой ВМ Win/macOS/Ubuntu>]`.
3. **Точность идентификаторов:** сохранять `apps/aifina-client`, `aifina-client-bridge`, `aifina-parser-worker`, `aifina-launcher`, `Slot A/B`, `StorageSafetyGate`, `aifina-server`, `Containerfile.aifina-server`, `AIFINA_BIND_ADDR`, `erp-sdk`, `packs/ru`, `portal-kit`, `polyglot-kit` с тегами `[EXISTING]` / `[EXTEND]` / `[NEW/PROPOSED]`.

---

# ЖЁСТКИЕ ТРЕБОВАНИЯ К ФОРМАТУ ОТЧЁТА (СТРОГО ДЛЯ ИИ-АГЕНТА)

1. **Читатель отчёта — следующий ИИ-агент (архитектор/разработчик)**, реализующий `ADR-PL-08`, multi-repo CI (`W1-M1`), LAN Hub (`W1-M3`) и Desktop-инсталляторы (`W1-M4`).
2. **СТРОГО ТОЛЬКО чистый GitHub-Flavored Markdown (GFM)** + валидный Mermaid (подписи со спецсимволами строго в двойных кавычках, **0 HTML-тегов**).
3. **АБСОЛЮТНЫЙ ЗАПРЕТ на интерактивную графику:** 0 HTML/JS-виджетов, SVG, Canvas, дашбордов и растровых картинок.
4. **НОЛЬ ВОДЫ с первой строки:** начинать сразу с `## 1. ...`.
5. **Обязательное фиксированное оглавление:**
   - `## 1. SOTA-бенчмарк упаковки Flutter+Rust Desktop, подписи ОС (2026) и multi-repo CI`
   - `## 2. Вердикты по развилке DF-25 и OQ-04`
   - `## 3. Архитектура Desktop-инсталляторов, TUF `Slot A/B` и раскладка на Win/macOS/Linux/Astra`
   - `## 4. Архитектура «1-клик Офисного LAN Hub» и стратегия Multi-Repo Cargo/Composer/Docker CI`
   - `## 5. Детерминированные решения 7 граничных сценариев`
   - `## 6. Слепые зоны (P0/P1/P2) и матрица [EXISTING] / [EXTEND] / [NEW/PROPOSED] (Волна 1 vs Волна 2)`
   - `## 7. Реестр первоисточников, допущений и открытых проверок`
