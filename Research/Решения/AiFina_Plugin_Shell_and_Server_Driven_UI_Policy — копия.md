---
type: analysis
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "05-Projects/03-Packages/AxiomaErpSdk/docs/contracts/AiFina_Plugin_Shell_and_Server_Driven_UI_Policy.md"
archive_git_blob: f6d966ccc9c25cf96bbb9d4a62bffce81105329f
---

# AiFina plugin shell and server-driven UI

Version: `it7-shell/1`. Owner: AiFina plugin host. Producer: verified manifest,
UI contributions; consumers: shell registry/router. Норматив этого контура — этот
файл; основания v2 §7.3, [03](../../plans/erp/03_Developer_SDK_and_Module_Platform.md),
[04](../../plans/erp/04_UI_Shell_and_Interface.md), ADR-025/030/034.

## Activation and denial

Discovered → verified → compatible → entitled → active → unloading → inactive;
security-revoked не проходит grace activation. Каждая стадия gate отдельно:
signature/provenance, manifest lane, sdk/schema deps, declared permissions,
capability и org entitlement. Invalid/unknown requirement → disabled вклад с
диагностикой; shell остальных модулей жив. PDP проверяется и при прямом action,
скрытие меню не является security boundary. D47 manifest owner follow-up в P7.2
остаётся входом executable schema, этот контракт не выдумывает новые поля.

## UI policy

v1 battery-included features + flags/manifest activation. Server-driven UI
использует только заранее встроенные typed primitives/targets и validated data;
remote text не исполняемый Dart, script или privileged tool instruction.
Mobile/AOT не обещает загрузку произвольного нового кода. Расширенный desktop/web
shell допускается лишь отдельной compatible product реализацией, не этим файлом.
Host курирует nav и typed targets, contribution не может объявить себя root layout.
Unload снимает routes/listeners/tools; org switch сбрасывает scope. Security revoke
запрещает новые действия, durable данные сохраняются для authorized recovery.

## Acceptance

Plugin host: несовместимый manifest отключает один plugin; permutation contributions
не меняет curated layout; typed target mismatch denied; direct hidden action снова
проверяет PDP; unload не оставляет tools. Реализация/consumer receipt — P7.2/P7.8.
