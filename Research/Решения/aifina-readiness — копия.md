---
type: analysis
tags: [aifina, research-archive]
created: 2026-12-02
parent: "[[AiFina]]"
archive_source: "05-Projects/03-Packages/AxiomaErpSdk/docs/contracts/aifina-readiness.md"
archive_git_blob: b2bb0d722d74bc3e16d712040402093c4781d4bf
---

# AiFina readiness — SDK P7.6 / D68

Version: p76-sdk-receipt/v1. SDK owner: axioma_regcontent / axioma_data.
Product consumer: AiFina plan 2026.07.27-AIFINA; this contract does not close
product milestones. External acceptance is deferred/unaccepted in
[backlog](../backlog/p76-external-acceptance.md).

P7.6 GREEN covers local synthetic fixtures on actual SQLite/PostgreSQL and SDK
code, including four-role Ed25519 TUF, bounded ZIP, schema/parser, dry-run,
transactional supersede + tax golden + registry/floors, tenant subscriptions,
staleness and source-fenced snapshot/staging/copy/verify/rebuild/cutover ETL.
Synthetic signing keys are test-only; no production key/entitlement is granted.

The host injects the pinned bootstrap for each jurisdiction/channel, an idle
coordinator, billing entitlement policy and a post-commit notification callback.
`RegulatorySubscriptions` projects billing into unique federal/region subscriptions;
expiry stops updates and preserves historical content. `urgentOverdue` and
`staleness` return advisory diagnostics. Notification delivery failure does not
reverse a committed content transaction. The host must retry delivery separately.
Old content corrections are new superseding versions, never deletion. Four-role
state is reconstructed from immutable successful apply receipts; rejected metadata
is not authoritative. A whole-database restore restores the receipts as well: online
reconciliation and the documented air-gap limit remain product requirements.

TUF profile: root/targets/snapshot/timestamp, Ed25519, sequential old AND new root
threshold; signed canonical JSON, target custom identity/schema, SHA-256/length
bindings and durable rollback/equivocation/expiry guards. Delegations are rejected.
Archive pin 4.3.0 and cryptography_plus 3.0.0 reuse resolved dependencies. Reader uses
archive's public pure-Dart inflater because its native streaming decoder accumulates
output until close. No filesystem extraction; limits apply during actual expansion.
Primary format reference: [TUF specification](https://theupdateframework.github.io/specification/latest/).

Mode ETL requires `ModeMigrationSchemaModule` and a dedicated deployment connection
(`manageSchema=true`, no end-user runtime role). Export drains concurrent writers and
persists a whole-installation source fence, even when exporting one organization.
The snapshot includes that tenant and shared references, schema/SDK/installation,
UTC cutoff, counts and canonical per-table SHA-256. Unrelated tenants are excluded, including unreferenced global users. Password
credentials, installation license and node authority are provisioned independently
and excluded from the snapshot.
Historical temporal transport preserves original version IDs/timestamps/retirements;
it does not create new business temporal versions or call Ledger.post. New content
continues to use supersede(). Target bootstrap must be an exact snapshot subset,
without tenant business rows. IDs, groups, tax facts/traces, exact emissions, audit,
idempotency/inbox/outbox and content trust receipts are copied intact.

Copy is one transaction across the logical snapshot to preserve financial child
insert guards and cyclic/forward FKs. A crash during copy rolls back that copy and
resumes from the persisted staging checkpoint; after copy, a restart skips copying.
This implementation does not promise row-granular incremental ETL. FKs are deferred
only for the copy transaction and restored afterward; financial/audit guards stay
active. Verification compares every authoritative table and financial balance/group
completeness, then rebuilds disposable projections under the fence and compares again.
Telemetry, report rollups, payer accumulators and financial projections are excluded.
Rebuild failure, hash mismatch or revoked cutover authority keeps staging not-ready.
The ready marker is atomic; source remains fenced. No external intent is executed by
ETL. Product routing, delivery/reconciliation of copied intents, attachment transport,
key provisioning, rollback after target writes and measured RPO/RTO drills remain
operator/product responsibilities. Keep target application workers stopped until
external reconciliation authorizes them; the SDK marker alone is insufficient.

Adopting the evolved regc layout over populated P7.1 scaffolds requires an explicit
host forward migration; fresh-fixture tests do not authorize silent deployment.
OQ-3 at-rest encryption is unresolved here.

Readiness separation:

| Gate | SDK receipt | External/product receipt |
|---|---|---|
| M3.7 Regulatory Cloud | synthetic SDK verified/apply/golden | actual SP-21, X5 expert/publisher SQLite+PG pending |
| M3.10 Mode Migration | SDK snapshot/history/parity/restart | product source routing, keys/attachments and RPO/RTO drill pending |
| M3.1–M3.6, M3.8–M3.9, M3.11–M3.12 | no product acceptance claimed | AiFina donor builds/acceptance pending |
| SP-24/25/26/30 | separate from SDK mode ETL | actual 1C import/reconciliation/delivery pending |
| OQ-3 | unchanged | owner decision/evidence pending |

`tool/regcontent_acceptance.dart` checks the SDK receipt's exact scope, contract pin,
SDK build, mandatory raw evidence hashes and explicit external pending gates.
`--require-production` returns exit 1 for these SDK receipts, including SDK GREEN.
The P7.5 production receipt validator remains strict and separate. Production,
product release and regulatory acceptance cannot be inferred from this document.
