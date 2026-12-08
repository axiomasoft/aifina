# AiFina

План разработки охватывает 13 фаз и 89 карточек. Для запуска откройте [ростер и промпт оркестратора](plan/EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md). Архитектура и индексы фаз собраны в [оглавлении плана](plan/README.md).

## Сборка Rust на Linux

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

Все исполнители и процесс уборки должны использовать один и тот же файл блокировки. Если супервизор уже использует свой файл, задайте `AIFINA_BUILD_LOCK` равным его абсолютному пути. `aifina_cargo` берёт общую блокировку `flock` из util-linux. Уборка берёт эксклюзивную блокировку после мержа и удаляет истёкшие артефакты, сохраняя активные сборки. Профили workspace отключают incremental и отладочные символы для dev/test. Общий прогон тестов с rustdoc запускайте после завершения правок и адресных Cargo-сборок. Параллельная пересборка изменившегося крейта может заменить его метаданные между запуском тестов и rustdoc. [Правила оркестратора](plan/EXECUTION-ROSTER-AND-ORCHESTRATOR-PROMPT.md)

Для закреплённой сборки установите `cmake`, C-компилятор, `make`, `patch`, `tar` и `xz-utils`. Поместите официальный релиз GNOME в общий vendor-cache, сверьте SHA-256 и соберите XSD. При ограничении записи каталогом проекта предварительно установите `export AIFINA_LIBXML2_VENDOR_CACHE="$CARGO_TARGET_DIR/vendor-cache"`. Build script применяет изменения исходников из файлов `01` и `04` в `aifina-xml-xsd/vendor/patches`, затем проверяет отключённые возможности препроцессором. Файлы `02`, `03` и `05` документируют меры защиты. При изменении архива, набора патчей или рецепта сборки Cargo пересобирает vendor-код в своём `OUT_DIR`. [Контрольная сумма GNOME](https://download.gnome.org/sources/libxml2/2.15/libxml2-2.15.4.sha256sum)

```bash
vendor_cache="${AIFINA_LIBXML2_VENDOR_CACHE:-$AIFINA_SUPERVISOR_STATE_DIR/vendor-cache}"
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

Для локальной разработки с системной libxml2 сборка поддерживает `pkg-config`. В Ubuntu установите `pkg-config` и `libxml2-dev` или распакуйте пакеты в общий кеш без прав администратора. Для распаковки нужны `apt`, `dpkg-deb`, `dpkg-architecture` (пакет `dpkg-dev`) и доступ к репозиторию Ubuntu. Для второго варианта выполните из корня репозитория:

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

При системной сборке действует версия и профиль поставщика ОС. Подтверждение проектного профиля XSD требует сборки из закреплённого архива. Для проверки налоговых пакетов на чистом кеше заранее соберите worker в том же профиле. Дочерний процесс запускается рядом с тестовым бинарём или по явному пути.

```bash
aifina_cargo build --manifest-path crates/aifina-rs/Cargo.toml -p aifina-parser-sandbox --bin aifina-parser-worker
export AIFINA_PARSER_WORKER_BIN="$CARGO_TARGET_DIR/debug/aifina-parser-worker"
```

PG19 restart-тесты запускают Docker и поднимают собственные временные базы. SQLite3MC использует файловую БД в тестовом каталоге. При проверке лимита CEL в 100 мкс учитывается время вытеснения процесса планировщиком. Если нагруженный Linux-хост возвращает `aifina.tax.cel_dos_limit_exceeded`, для диагностики выберите свободное ядро из доступных процессу (`taskset -pc $`) и закрепите на нём целевой restart-тест через `taskset -c <CPU>`. Сравнивайте прогоны с одним профилем Cargo и одинаковым лимитом.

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
