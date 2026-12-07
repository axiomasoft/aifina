SELECT av.id FROM fin_account_version av
WHERE av.account_kind NOT IN ('active', 'passive', 'active_passive', 'suspense', 'off_balance', 'off_balance_bridge')
   OR NOT (
        (av.account_kind = 'off_balance_bridge' AND av.code = '000.OB' AND av.account_class = 'off_balance' AND av.is_postable = 1)
     OR (av.account_kind <> 'off_balance_bridge' AND av.code <> '000.OB')
   )
LIMIT 1;
