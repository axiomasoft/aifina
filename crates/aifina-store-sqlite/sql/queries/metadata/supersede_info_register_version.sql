UPDATE info_register_version SET superseded_at=?4,superseded_by_id=?5 WHERE org_id=?1 AND resource_id=?2 AND id=?3 AND superseded_at IS NULL AND recorded_at < ?4;
