# AiFina

План разработки охватывает 13 фаз и 89 карточек. Для запуска откройте [ростер и промпт оркестратора](plan/EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md). Архитектура и индексы фаз собраны в [оглавлении плана](plan/README.md).

## Сборка Rust на Linux

На чистой Ubuntu 24.04 с административным доступом для сборки и запуска worker подготовьте инструменты системы. Для системного профиля XSD установите также `libxml2-dev` через APT вместе с его зависимостями. Подготовьте `rustup` и добавьте `$HOME/.cargo/bin` в `PATH`. [Официальная установка Rust](https://rust-lang.org/tools/install/)

```bash
sudo apt-get update
sudo apt-get install build-essential cmake patch tar xz-utils curl ca-certificates pkg-config util-linux bubblewrap
```

Из корня репозитория закрепите версию Rust и общий кеш. В сессии супервизора используйте уже экспортированные значения. Если среда разрешает запись только в checkout, перед следующим блоком выполните `export CARGO_TARGET_DIR="$(pwd -P)/crates/aifina-rs/target"` в основном дереве и передайте полученный абсолютный путь каждому worktree.

```bash
export RUSTUP_TOOLCHAIN=1.99.1
rustup toolchain install "$RUSTUP_TOOLCHAIN" --component clippy --component rustfmt
export AIFINA_SUPERVISOR_STATE_DIR="${AIFINA_SUPERVISOR_STATE_DIR:-${XDG_STATE_HOME:-$HOME/.local/state}/aifina-supervisor}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$AIFINA_SUPERVISOR_STATE_DIR/cargo-target}"
mkdir -p "$CARGO_TARGET_DIR"
export AIFINA_BUILD_LOCK="${AIFINA_BUILD_LOCK:-$CARGO_TARGET_DIR/.audit-build.lock}"
aifina_cargo() { flock -s "$AIFINA_BUILD_LOCK" cargo "$@"; }
```

Все исполнители и процесс уборки должны использовать один и тот же файл блокировки. Если супервизор уже использует свой файл, задайте `AIFINA_BUILD_LOCK` равным его абсолютному пути. `aifina_cargo` берёт общую блокировку `flock` из util-linux. При настроенном кеше `tools/bin/card-gate.sh` и `tools/bin/aifina-gate.sh` сами удерживают ту же блокировку в течение всего запуска. Уборка берёт эксклюзивную блокировку после мержа и удаляет истёкшие артефакты, сохраняя активные сборки. Профили dev/test включают инкрементальную сборку и отключают отладочные символы (`debug = 0`). Общий прогон тестов с rustdoc запускайте после завершения правок и адресных Cargo-сборок. Параллельная пересборка изменившегося крейта может заменить его метаданные между запуском тестов и rustdoc. [Правила оркестратора](plan/EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md)

Перед параллельной работой сравните `realpath "$CARGO_TARGET_DIR"`, `realpath "$AIFINA_BUILD_LOCK"` и `rustc -Vv` у всех исполнителей на одной машине. Cargo переиспользует артефакты совместимых сборок. При смене графа зависимостей, features или профиля в `debug/deps` могут появиться несколько бинарников одного теста с разными хешами. Например, добавление зависимости в build script библиотеки требует новой линковки тестов её потребителей. Для повторного прогона используйте ту же команду с теми же пакетами и features. После мержа супервизор под эксклюзивной блокировкой убирает ранее использованные артефакты старше 120 минут, учитывая активные worktree. На отдельной машине кэш ведётся локально.

Если на Ubuntu 24.04 нет прав для установки CMake, его можно подготовить один раз в том же кеше. На проверенной машине из зависимостей CMake дополнительно понадобились `libjsoncpp25` и `librhash0`. Для другой установки проверьте `apt-cache depends cmake`. Для распаковки используется `dpkg-deb`, а для определения архитектуры — `dpkg-architecture` из `dpkg-dev`. Выполните их до сборки XSD.

```bash
cmake_dir="$CARGO_TARGET_DIR/cmake-tool"
mkdir -p "$cmake_dir"
(cd "$cmake_dir" && apt download cmake cmake-data libjsoncpp25 librhash0)
for package in "$cmake_dir"/*.deb; do
    dpkg-deb -x "$package" "$cmake_dir"
done
export PATH="$cmake_dir/usr/bin:$PATH"
multiarch=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
export LD_LIBRARY_PATH="$cmake_dir/usr/lib/$multiarch${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
cmake --version
```

Для закреплённой сборки установите `cmake`, C-компилятор, `make`, `patch`, `tar` и `xz-utils`. Поместите официальный релиз GNOME в общий vendor-cache, сверьте SHA-256 и соберите XSD. По умолчанию архив расположен в `$CARGO_TARGET_DIR/vendor-cache`, доступном всем изолированным исполнителям через штатное монтирование. Если супервизор уже хранит архив в другом общем каталоге, задайте `AIFINA_LIBXML2_VENDOR_CACHE` и смонтируйте этот каталог по тому же абсолютному пути каждому исполнителю. Передайте им экспортированный `AIFINA_LIBXML2_TARBALL`. Build script применяет изменения исходников из файлов `01` и `04` в `aifina-xml-xsd/vendor/patches`, затем проверяет отключённые возможности препроцессором. Файлы `02`, `03` и `05` документируют меры защиты. При изменении архива, набора патчей или рецепта сборки Cargo пересобирает vendor-код в своём `OUT_DIR`. [Контрольная сумма GNOME](https://download.gnome.org/sources/libxml2/2.15/libxml2-2.15.4.sha256sum)

```bash
vendor_cache="${AIFINA_LIBXML2_VENDOR_CACHE:-$CARGO_TARGET_DIR/vendor-cache}"
mkdir -p "$vendor_cache"
export AIFINA_LIBXML2_TARBALL="$vendor_cache/libxml2-2.15.4.tar.xz"
(
    set -eu
    cd "$vendor_cache"
    flock -x 9
    archive=libxml2-2.15.4.tar.xz
    digest=98087fd181d9070724f3fbc65c7377db03038eb92bd882374daff44940138821
    if ! echo "$digest  $archive" | sha256sum --check --status; then
        curl -fL -o "$archive.part" "https://download.gnome.org/sources/libxml2/2.15/$archive"
        echo "$digest  $archive.part" | sha256sum --check
        mv "$archive.part" "$archive"
    fi
) 9>"$vendor_cache/.libxml2.lock" && aifina_cargo build --manifest-path crates/aifina-rs/Cargo.toml -p aifina-xml-xsd
```

В изолированной среде тот же проверенный архив можно передать с машины супервизора. Для существующего gzip-архива укажите его абсолютный путь в `AIFINA_LIBXML2_TARBALL` и сверьте контрольную сумму именно этого файла с поставщиком.

Если `AIFINA_LIBXML2_TARBALL` не задан, сборщик ищет закреплённый архив в `$AIFINA_SUPERVISOR_STATE_DIR/vendor-cache`. При его отсутствии для локальной разработки используется системная libxml2 через `pkg-config`. Для перехода на скачанный архив после системной сборки задайте явный путь в `AIFINA_LIBXML2_TARBALL`, как в примере выше. В Ubuntu установите `pkg-config` и `libxml2-dev` или распакуйте пакеты в общий кеш без прав администратора. Для распаковки нужны работающий `pkg-config`, `apt`, `dpkg-deb`, `dpkg-architecture` (пакет `dpkg-dev`) и доступ к репозиторию Ubuntu. Команда `apt download` скачивает только перечисленные пакеты. Системные зависимости должны быть доступны на хосте. Для второго варианта выполните из корня репозитория:

```bash
unset AIFINA_LIBXML2_TARBALL
mkdir -p "$CARGO_TARGET_DIR/libxml-dev"
(cd "$CARGO_TARGET_DIR/libxml-dev" && apt download libxml2-dev libxml2)
for package in "$CARGO_TARGET_DIR"/libxml-dev/*.deb; do
    dpkg-deb -x "$package" "$CARGO_TARGET_DIR/libxml-dev"
done
multiarch=$(dpkg-architecture -qDEB_HOST_MULTIARCH)
libdir="$CARGO_TARGET_DIR/libxml-dev/usr/lib/$multiarch"
export PKG_CONFIG_PATH="$libdir/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
export LIBRARY_PATH="$libdir${LIBRARY_PATH:+:$LIBRARY_PATH}"
export LD_LIBRARY_PATH="$libdir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
pkg-config --modversion libxml-2.0
aifina_cargo check --manifest-path crates/aifina-rs/Cargo.toml -p aifina-api -p aifina-client-bridge
```

В системной сборке `XsdValidationReport.engine` возвращает `libxml2-system`. Для проверки версии динамической библиотеки сопоставьте вывод `ldd "$AIFINA_PARSER_WORKER_BIN"` с пакетом поставщика ОС. Сборка из закреплённого архива проверяет версию C-заголовка `21504`, включение XSD и отключение запрещённых возможностей. После успешной проверки worker возвращает `libxml2-2.15.4-patched`. Для проверки налоговых пакетов на чистом кеше заранее соберите worker в том же профиле. Дочерний процесс запускается рядом с тестовым бинарём или по явному пути. На Linux нужны `/usr/bin/bwrap` либо `/bin/bwrap` и делегированный процессу каталог cgroup v2 с доступом на запись и включёнными контроллерами `pids` и `memory`. Worker ищет такой каталог по `/proc/self/cgroup`. Для подготовленного администратором каталога можно задать его абсолютный путь в `AIFINA_CGROUP_LEAF_BASE`. Worker видит системные `/usr` и `/lib` и запускается с очищенным окружением. Для системного профиля в этих каталогах нужны runtime libxml2 и его зависимости. Распаковка dev-пакета в кеш обеспечивает линковку на машине, где этот runtime уже установлен.

```bash
aifina_cargo build --manifest-path crates/aifina-rs/Cargo.toml -p aifina-parser-sandbox --bin aifina-parser-worker
export AIFINA_PARSER_WORKER_BIN="$CARGO_TARGET_DIR/debug/aifina-parser-worker"
aifina_cargo test --manifest-path crates/aifina-rs/Cargo.toml -p aifina-parser-sandbox --test sandbox_isolation_test test_sandbox_preflight_xsd_and_tabular_calamine_live -- --exact
```

PG19 restart-тесты запускают Docker и поднимают собственные временные базы. Для теста партнёрского радара Docker-стенд сам подключает `pg_stat_statements`. На внешнем стенде `AIFINA_RLS_*` установите это расширение для PG19, добавьте его в `shared_preload_libraries` и перезапустите тестовый PostgreSQL. Нужны `compute_query_id=auto` или `on`, `pg_stat_statements.track=top` или `all` и `pg_stat_statements.track_utility=on`. Тестовый суперпользователь создаёт расширение в управляющей БД, заданной `AIFINA_RLS_PG19_DB`. SQLite3MC использует файловую БД в тестовом каталоге. При проверке лимита CEL в 100 мкс учитывается время вытеснения процесса планировщиком. Если нагруженный Linux-хост возвращает `aifina.tax.cel_dos_limit_exceeded`, для диагностики выберите свободное ядро из доступных процессу (`taskset -pc $$`) и закрепите на нём целевой restart-тест через `taskset -c <CPU>`. Сравнивайте прогоны с одним профилем Cargo и одинаковым лимитом.

## Подключение payroll к шлюзу ФНС и СФР

Для команд `payroll.npd.confirm_receipt` и `hr.efs1.submit_signed` серверу нужен управляемый egress-шлюз организации. В HTTP API обе команды доступны через `POST /api/v1/metadata/commands/{key}` с активной персоной `hr_payroll` (встроенная роль `builtin.payroll_specialist`) и заголовком `Idempotency-Key`. Свежий запрос подтверждения НПД требует серверного MFA-доказательства для `payroll.run.post` в `X-Human-Actor-Proof` либо `humanProofToken`. Для отправки ЕФС-1 доверенный Rust-модуль аутентификации хоста после успешного MFA вызывает `issue_efs1_step_up_proof` для конкретного события, ссылки на контейнер и сессии. Клиент передаёт полученное доказательство в `humanActorProof`. До запуска `aifina-server` получите у администратора HTTPS-адрес шлюза, PEM его отдельного доверенного CA, клиентский сертификат с приватным ключом в одном PEM и действующие SHA-256 pins конечных провайдеров. Шлюз должен авторизовать клиентский сертификат для нужных организаций. Ограничьте доступ к файлу с приватным ключом учётной записью сервиса.

Задайте `AIFINA_PAYROLL_EGRESS_CONFIG=/etc/aifina/payroll-gateway.json`. Ниже шаблон. Оба значения в угловых скобках нужно заменить 64 шестнадцатеричными цифрами. Относительные пути PEM отсчитываются от каталога JSON.

```json
{
  "gatewayUrl": "https://egress.example.test/v1/payroll",
  "gatewayCaPem": "gateway-ca.pem",
  "identityPem": "payroll-client.pem",
  "fnsNpdPinSha256": "<SHA-256 pin ФНС>",
  "sfrEfs1PinSha256": "<SHA-256 pin СФР>",
  "timeoutMs": 5000,
  "maxResponseBytes": 262144
}
```

Без этой переменной сервер запускается, а команды внешней проверки и отправки возвращают `503`. При заданном пути загрузка и проверка конфигурации происходят во время запуска. API принимает HTTPS-адрес без логина, пароля, query и fragment, таймаут от 1 до 120 000 мс и размер ответа от 1 до 4 194 304 байт. При ротации установите новые PEM или pins до следующего запуска процесса. Native SQLite получает экземпляр `EgressPort` через `with_local_egress_port`; серверная переменная применяется к PostgreSQL-хосту.

API отправляет на `gatewayUrl` HTTPS POST с канонической RFC 8785 JCS-записью `EgressRequest`. Шлюз проверяет `orgId`, точное сочетание `connectorKey`, метода и целевого ресурса, обычную цепочку TLS и переданный `tlsPinSha256`. Для `fns_npd` разрешено чтение одного чека, для `sfr_efs1` — отправка подписанного контейнера по `xmlVaulterRef` из хранилища этой организации. Внешний шлюз должен проверять IP фактического соединения с провайдером, блокировать внутренние и link-local адреса и редиректы. API подключается исключительно к настроенному шлюзу по mTLS, отключает системный прокси, редиректы и автоматические повторы.

При успехе шлюз возвращает HTTP 2xx и каноническую JCS-запись `EgressResponse` с полями `bodyBytes` (массив байт), `headers` и `statusCode` (код самого провайдера). JSON внутри `bodyBytes` для ФНС содержит `receiptUuid`, `payeeInn`, `issuedOn`, `amount` с десятичной строкой `minor` и `status: "VALID"`. Для СФР он содержит `delivered: true` и непустой `deliveryReceiptId`. Фиксируйте квитанцию СФР в долговременном журнале шлюза по переданному `Idempotency-Key` (`<org_id>/<efs1_id>`) до ответа процессу API.

При потере ответа запросите `hr.efs1.outbox`. Статус `DELIVERY_CLAIMED` означает, что право на отправку уже использовано. Повторите исходную команду с тем же ключом идемпотентности, актором и ссылкой на контейнер и с действующим связанным `HumanActorProof`. API выполняет только HTTPS GET на тот же `gatewayUrl` с параметрами `orgId` и `deliveryKey`. Для сохранённой квитанции шлюз возвращает HTTP 200 и исходный `EgressResponse`. При HTTP 404 API возвращает `409` и сохраняет блокировку. Для закрытия такого случая оператор сверяет журнал с квитанциями СФР, восстанавливает подтверждённый результат в журнале шлюза под исходным ключом и повторяет команду. Если СФР не подтверждает приём, событие остаётся на разборе у оператора. При статусе `DELIVERY_CONFIRMED` повтор той же команды завершает локальную транзакцию по уже сохранённой квитанции. Завершённая команда возвращает первоначальный результат по своему ключу.
