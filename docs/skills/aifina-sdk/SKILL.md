# AiFina extension SDK

| Task | Entry point |
| --- | --- |
| Add a managed form | aifina add page |
| Add a deterministic posting hook | aifina add hook |
| Inspect SDK contracts or validate source | aifina mcp dev |
| Review and approve a business write | Authenticated /mcp/v1 |

For a migration, run aifina upgrade OLD NEW --explain on the old and new SDK bundles. Validate form changes with aifina check --json and run the dual-database checks before creating the package.

## Primary-document approval

The service reads the immutable document projection referenced by `vaulter_blob_ref`. The JSON envelope contains `source` and a hex Ed25519 `signature` over the RFC 8785 bytes of `source`. The source includes the organization, grant and epochs, draft revision, gross and VAT money, rational rate, explicit rounding, and authorized journals keyed by expense account. Configure the issuer public key in `AIFINA_HITL_SOURCE_VERIFY_KEY_HEX` and a stable 32-byte state encryption key in `AIFINA_HITL_STATE_KEY_HEX`.

Use the prepared result in the review drawer. Changing the account requires a fresh challenge. The HTTP transport accepts the proof token issued for the independent reviewer's session and challenge. For native use, configure the separate agent identity in `AIFINA_HITL_AGENT_ACTOR_ID` and the enrolled public-key file in `AIFINA_HITL_HUMAN_KEYS`. The native drawer takes a signed command envelope with the challenge and `approvalIssuedAt` in its payload. The verifier checks the hardware signature against the unlocked actor and organization.
