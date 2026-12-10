INSERT INTO finbridge_acc62_recon(tenant_id, org_id, id, stream_id, cursor_seq, effect_version, currency,
    signed_checkpoint_jcs, subledger_exposure_minor, subledger_open_ar_minor, gl_saldo_dt_6201_minor,
    gl_net_fx_reval_6201_minor, quarantine_ar_delta_minor, delta_6201_minor, subledger_unapplied_cash_minor,
    gl_saldo_kt_6202_minor, quarantine_cash_delta_minor, delta_6202_minor, is_zero_delta_verified,
    checked_at_utc_ms)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20)
