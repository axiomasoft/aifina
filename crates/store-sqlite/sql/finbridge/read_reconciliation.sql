SELECT r.id, CASE WHEN EXISTS (SELECT 1 FROM org_setting k WHERE k.org_id=r.org_id
    AND k.key='finbridge.checkpoint.' || r.id AND k.value='true') THEN '1' ELSE '0' END AS authenticated,
    (SELECT k.value FROM org_setting k WHERE k.org_id=r.org_id
    AND k.key='finbridge.three_way.' || r.id) AS three_way_jcs,
    signed_checkpoint_jcs, currency, CAST(subledger_exposure_minor AS TEXT) AS exposure,
    CAST(subledger_open_ar_minor AS TEXT) AS open_ar,
    CAST(subledger_unapplied_cash_minor AS TEXT) AS unapplied_cash,
    CAST(gl_saldo_dt_6201_minor AS TEXT) AS gl_ar, CAST(gl_net_fx_reval_6201_minor AS TEXT) AS net_fx,
    CAST(gl_saldo_kt_6202_minor AS TEXT) AS gl_cash, CAST(quarantine_ar_delta_minor AS TEXT) AS quarantine_ar,
    CAST(quarantine_cash_delta_minor AS TEXT) AS quarantine_cash,
    CAST(delta_6201_minor AS TEXT) AS delta_6201, CAST(delta_6202_minor AS TEXT) AS delta_6202,
    CAST(checked_at_utc_ms AS TEXT) AS checked_ms
FROM finbridge_acc62_recon r
WHERE tenant_id=$1
  AND org_id=$2
  AND stream_id=$3
  AND currency=$4
  AND cursor_seq=$5
  AND effect_version=$6
