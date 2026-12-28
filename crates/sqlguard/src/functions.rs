use sqlparser::ast::{ObjectName, ObjectNamePart};

use crate::dialect::Dialect;

/// Returns normalized lowercase path parts if every `ObjectNamePart` is an identifier.
pub(crate) fn normalized_object_parts(name: &ObjectName) -> Option<Vec<String>> {
    name.0
        .iter()
        .map(|part| match part {
            ObjectNamePart::Identifier(ident) => Some(ident.value.trim().to_ascii_lowercase()),
            ObjectNamePart::Function(_) => None,
        })
        .collect()
}

/// Returns true when the table-valued function is explicitly known to be harmless
/// in the given dialect.
pub(crate) fn is_allowed_table_function(dialect: Dialect, parts: &[String]) -> bool {
    let Some(func_name) = parts.last().map(String::as_str) else {
        return false;
    };

    // Only allow unqualified calls or built-in catalog schema where applicable.
    let schema_ok = match (dialect, parts.len()) {
        (_, 1) => true,
        (Dialect::PostgreSql, 2) => parts[0] == "pg_catalog",
        _ => false,
    };
    if !schema_ok {
        return false;
    }

    match dialect {
        Dialect::PostgreSql => matches!(
            func_name,
            "generate_series"
                | "generate_subscripts"
                | "unnest"
                | "json_array_elements"
                | "json_array_elements_text"
                | "jsonb_array_elements"
                | "jsonb_array_elements_text"
                | "json_each"
                | "json_each_text"
                | "jsonb_each"
                | "jsonb_each_text"
                | "json_object_keys"
                | "jsonb_object_keys"
                | "json_to_record"
                | "json_to_recordset"
                | "jsonb_to_record"
                | "jsonb_to_recordset"
                | "json_populate_record"
                | "json_populate_recordset"
                | "jsonb_populate_record"
                | "jsonb_populate_recordset"
                | "jsonb_path_query"
                | "jsonb_path_query_tz"
                | "string_to_table"
                | "regexp_split_to_table"
                | "regexp_matches"
        ),
        Dialect::MySql => false,
        Dialect::Sqlite => matches!(func_name, "json_each" | "json_tree" | "generate_series"),
        Dialect::DuckDb => matches!(
            func_name,
            "generate_series" | "range" | "unnest" | "json_each" | "json_tree"
        ),
    }
}

/// Returns true if a function name (checking both unqualified name and prefix rules)
/// is dangerous in the given dialect.
pub(crate) fn is_denied_function(dialect: Dialect, parts: &[String]) -> bool {
    let Some(func_name) = parts.last().map(String::as_str) else {
        return true;
    };

    if is_common_denied_function(func_name) {
        return true;
    }

    match dialect {
        Dialect::PostgreSql => is_postgres_denied_function(func_name),
        Dialect::MySql => is_mysql_denied_function(func_name),
        Dialect::Sqlite => is_sqlite_denied_function(func_name),
        Dialect::DuckDb => is_duckdb_denied_function(func_name),
    }
}

fn is_common_denied_function(name: &str) -> bool {
    matches!(
        name,
        "sleep"
            | "benchmark"
            | "load_file"
            | "load_extension"
            | "writefile"
            | "readfile"
            | "getenv"
            | "set_config"
            | "eval"
            | "exec"
            | "execute"
            | "execute_prepared_stmt"
    )
}

fn is_postgres_denied_function(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "pg_read_",
        "pg_ls_",
        "lo_",
        "dblink",
        "pg_sleep",
        "query_to_xml",
        "table_to_xml",
        "schema_to_xml",
        "database_to_xml",
        "cursor_to_xml",
        "pg_advisory_",
        "pg_try_advisory_",
        "pg_stat_reset",
        "pg_replication_origin_",
        "pg_copy_",
        "pg_import_",
        "pg_export_",
    ];
    if PREFIXES.iter().any(|p| name.starts_with(p)) {
        return true;
    }

    matches!(
        name,
        "pg_stat_file"
            | "currval"
            | "nextval"
            | "setval"
            | "lastval"
            | "set_config"
            | "pg_notify"
            | "pg_cancel_backend"
            | "pg_terminate_backend"
            | "pg_reload_conf"
            | "pg_rotate_logfile"
            | "pg_create_restore_point"
            | "pg_switch_wal"
            | "pg_switch_xlog"
            | "pg_create_physical_replication_slot"
            | "pg_create_logical_replication_slot"
            | "pg_drop_replication_slot"
            | "pg_logical_emit_message"
            | "pg_stat_clear_snapshot"
            | "pg_log_backend_memory_contexts"
            | "pg_extension_update_paths"
            | "pg_current_xact_id"
            | "txid_current"
            | "pg_export_snapshot"
            | "postgres_fdw_get_connections"
            | "postgres_fdw_disconnect"
            | "postgres_fdw_disconnect_all"
            | "brin_summarize_new_values"
            | "brin_summarize_range"
            | "brin_desummarize_range"
            | "gin_clean_pending_list"
    )
}

fn is_mysql_denied_function(name: &str) -> bool {
    matches!(
        name,
        "load_file"
            | "sleep"
            | "benchmark"
            | "get_lock"
            | "release_lock"
            | "release_all_locks"
            | "is_free_lock"
            | "is_used_lock"
            | "execute_prepared_stmt"
            | "master_pos_wait"
            | "source_pos_wait"
            | "wait_for_executed_gtid_set"
            | "wait_until_sql_thread_after_gtids"
            | "gtid_subset"
            | "gtid_subtract"
            | "sys_exec"
            | "sys_eval"
            | "last_insert_id"
            | "kill"
    )
}

fn is_sqlite_denied_function(name: &str) -> bool {
    matches!(
        name,
        "load_extension"
            | "writefile"
            | "readfile"
            | "edit"
            | "fts3_tokenizer"
            | "zipfile"
            | "sqlar_compress"
            | "sqlar_uncompress"
            | "sqlite_compileoption_get"
            | "sqlite_compileoption_used"
    )
}

fn is_duckdb_denied_function(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "read_",
        "write_",
        "copy_",
        "duckdb_",
        "pragma_",
        "http_",
        "s3_",
        "azure_",
        "gcs_",
        "iceberg_",
        "delta_",
        "parquet_",
        "csv_",
        "sqlite_",
        "postgres_",
        "mysql_",
        "excel_",
    ];
    if PREFIXES.iter().any(|p| name.starts_with(p)) {
        return true;
    }

    matches!(
        name,
        "glob"
            | "sniff_csv"
            | "query"
            | "query_table"
            | "sql_auto_complete"
            | "load_extension"
            | "install_extension"
            | "checkpoint"
            | "json_execute_serialized_sql"
    )
}
