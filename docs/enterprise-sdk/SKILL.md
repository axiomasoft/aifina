---
name: aifina-enterprise-addon
description: Build and verify a single-document Enterprise add-on using the Tourism starter.
---

Run `aifina init --template=enterprise-addon journey` in the parent directory. Change into `journey`. Use a fresh project name each time.

Edit `addon.json` to define the catalog, voucher, CEL visibility and the `doc.sales_invoice.tabs` contribution. Keep UUIDv7 identities stable in the IR key ledger. The starter derives physical names from those identities and permits zero-DDL storage only. Use decimal strings for money in `fixture.json`. Replace the demo account IDs before using a real chart.

Run `aifina check --json` after each edit. Read RFC 9457 failures from stderr and review `suggested_patch`. The voucher must post equal debits and credits in the document currency and cover the total. Check the one-kopeck case at fixtures[1].

Run `aifina dev` for local reloads or `aifina dev --once` for one preview. Open `dist/preview.pdf`. The SQLite overlay is disposable. The Rust component runs in Wasmtime. No database server is needed.

After changing hooks/src/lib.rs, run `cargo build --manifest-path hooks/Cargo.toml --release --locked --target wasm32-wasip2`. Copy voucher.wasm from the target directory under wasm32-wasip2/release into hooks/hook.wasm and update sha256Wasm in addon.json. The CLI uses the pinned component and never runs project build scripts.

Run `aifina mcp dev` in the project or its parent. Pass projectPath to select a child. Use aifina_introspect_enterprise for declarations, aifina_simulate_sandbox for posting fixtures and aifina_preview_artifact for a base64 PDF.

Run `aifina pack` to write the signed .afpkg into dist. Files including release-compatibility.json are base64 in payload.files. Verify signatureEd25519 over RFC 8785 payload bytes against an independently trusted public key. Local builds use an ephemeral key unless AIFINA_ADDON_SIGNING_KEY supplies a 32-byte hex Ed25519 seed. Never put signing keys in project files or MCP arguments.
