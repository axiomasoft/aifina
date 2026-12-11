/// Preserve installed columns and their constraints under the migration transaction's table lock.
/// Both identifiers are constants supplied by the schema migration.
pub(crate) fn rename_prefixed_column(table: &'static str, target: &'static str) -> String {
    let suffix = target.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    // PostgreSQL has `starts_with` but no `ends_with`; `right()` keeps `_` literal, unlike LIKE.
    let len = suffix.len();
    format!(
        "DO $$ DECLARE predecessor name; BEGIN
        LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE;
        SELECT attname INTO STRICT predecessor FROM pg_attribute
        WHERE attrelid='{table}'::regclass AND attnum>0 AND NOT attisdropped
          AND right(attname::text, {len}) = '{suffix}';
        IF predecessor <> '{target}' THEN
            EXECUTE format('ALTER TABLE {table} RENAME COLUMN %I TO {target}', predecessor);
        END IF;
    END $$;"
    )
}
