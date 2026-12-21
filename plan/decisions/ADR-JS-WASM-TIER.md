# ADR · JS/TS WASM-тир для расширений

**Статус:** принято для планирования W2-02

**Дата:** 2026-12-20

## Решение

Для JS/TS хуков выбрать Javy dynamic linking с узким JSON-over-stdio адаптером внутри уже существующего `aifina-wasm-host`. Каноническим ABI ядра остаётся `aifina:docs/doc-posting-hook@1.0.0`. JS-тир не добавляет второй WIT runtime и не получает прямой доступ к SQL, сети, часам или файловой системе.

## Обязательные ограничения

- Суммы и количества в TypeScript идут через строковые обёртки и `bigint`. Тип `number` запрещён в hook source и на ABI.
- `Date.now`, `Math.random`, динамический `import`, `tsconfig extends` и сборочные плагины блокируются до компиляции.
- Сборка проходит внутри `aifina-parser-sandbox` с `--network=none`, фиксированным vendor allowlist и CycloneDX SBOM.
- Wasmtime limits и `0` I/O остаются теми же, что у Rust hooks. Float opcodes и недетерминированные host calls проверяются до публикации пакета.
- `jco componentize` и StarlingMonkey не входят в W2-02. Их можно пересмотреть отдельным ADR только при наличии WIT-native conformance, равной или лучшей изоляции и измеримого выигрыша на целевых hook fixtures.

## Проверка решения

Срез 02f обязан приложить два clean-host cold builds, идентичный JCS digest результата, SBOM digest, отрицательные проверки float, `number` и network, а также измерения fuel, RAM и epoch. До этого JS runtime не подключается к production маршрутам.

