INSERT INTO accum_movement_clock(org_id,last_seq) VALUES(?1,1) ON CONFLICT(org_id) DO UPDATE SET last_seq=accum_movement_clock.last_seq+1 RETURNING last_seq;
