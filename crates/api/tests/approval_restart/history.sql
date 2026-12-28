SELECT count(*) FROM agt_session s JOIN agt_run r ON (r.org_id,r.session_id)=(s.org_id,s.id)
  JOIN agt_events e ON (e.org_id,e.run_id)=(r.org_id,r.id)
  WHERE s.org_id=$1 AND s.actor_id=$2 AND s.id=$3 AND s.created_at_ms=11 AND s.is_tainted=$4
  AND r.id=$5 AND r.started_at_ms=12 AND r.disclosed_tools_count=0 AND r.reserved_microcredits=0 AND r.captured_microcredits=0
  AND e.id=$5 AND e.tool_name='journal' AND e.created_at_ms=13 AND e.arguments='{"key":1}' AND e.result='{"count":3}' AND e.metadata='{}'
  AND e.confirmation_id IS NULL AND e.hitl_decision IS NULL
