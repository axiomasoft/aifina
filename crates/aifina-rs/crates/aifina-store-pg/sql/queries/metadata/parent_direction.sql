SELECT name,name_sort_key,hierarchy_path,parent_id,kpp,oktmo,is_active,created_at FROM ref_direction WHERE org_id=$1 AND id=$2 FOR KEY SHARE;
