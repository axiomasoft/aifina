---
type: analysis
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "05-Projects/03-Packages/AxiomaErpSdk/docs/contracts/AiFina_OnPrem_Bootstrap_and_License_Model.md"
archive_git_blob: 7dc607c3dcf256531d809ca112ff4b9914091436
---

# AiFina on-prem bootstrap and license

Version: `it7-bootstrap/1`. Owner: AiFina installation host. Producers: installer,
local auth host, offline license verifier. Consumers: org shell/runtime. Норматив:
этот файл для bootstrap; license outcomes —
[13 §2](../../plans/erp/13_Licensing_Billing.md), не новая license policy.

## Bootstrap

Empty → verified installation → verified country bootstrap content → first owner
→ first org → storage/backup configured → restore-smoke → ready. Bootstrap pack
(country/currency/identity/status schemas) обязателен до первого org по 10 §3.3.
First-admin operation одноразовая, доступна только installation owner через
защищённый local bootstrap path; после фиксации первого owner endpoint закрывается.
Retry по bootstrap key не создаёт ещё одну org/owner; partial state продолжает
checkpoint, не выдаёт ready. Нельзя bootstrap с неподписанным содержимым.

Cloud multi-tenant/on-prem single-tenant/multi-org используют одну модель с org_id;
single-tenant не отключает tenant checks. Deployment profile фиксирует supported
PG lane, MinIO/no-MinIO, TLS termination, secrets store, local file retention,
backup rotation и monitoring endpoint; missing profile → install denied.
No-SMTP допускает local admin-assisted invitation/reset по H3 без обещания email.
Air-gap plugin bundle проходит trusted verification и compatibility, не обход gate.
Health page scoped installation admin; секреты/финансовые payload туда не выводятся.

## License lifecycle

Verify signed offline lease + machine binding + deadlines locally, без обязательного
phone-home. Valid → grace → read-only для expiry/lapse; read/export/print остаются,
новые проводки denied. Grace/TTL берутся из принятой license policy, не из этого
документа. Proven clone/stubbed crypto → fail-closed; legitimate fingerprint drift
→ read-only + signed offline reactivation. Integrity self-check fail → read-only +
diagnostics. Emergency extension — подписанный токен от license authority,
не manager PIN. A license / B content / C module entitlements независимы;
valid license не означает fresh content. Offline revocation имеет предел до
получения актуальной подписанной информации; нельзя заявить instant cloud revoke.

## Acceptance

AiFina host: repeated bootstrap создаёт одного owner/org; no-SMTP reset требует
local recovery authority; lapse сохраняет read/export, post denied после grace;
failed restore остаётся not-ready. Внешняя license issuance и production receipt
принадлежат donor, в SDK здесь не реализованы.
