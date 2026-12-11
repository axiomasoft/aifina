INSERT INTO agt_taint_envelope(org_id, id, session_id, pii_surrogate_vault_cipher)
SELECT $1, $2, $3, $4 WHERE length($5) = 0 OR EXISTS (
    SELECT 1 FROM agt_taint_envelope
    WHERE org_id = $1 AND session_id = $3 AND pii_surrogate_vault_cipher = $5
)
ON CONFLICT(org_id, session_id) DO UPDATE
SET pii_surrogate_vault_cipher = excluded.pii_surrogate_vault_cipher
WHERE agt_taint_envelope.pii_surrogate_vault_cipher = $5
