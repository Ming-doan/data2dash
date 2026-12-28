//! SQLite allow-lists for table-valued and scalar/aggregate/window functions.
//!
//! Only functions present in standard bundled SQLite (without optional
//! `-DSQLITE_ENABLE_MATH_FUNCTIONS` or loadable `generate_series` extensions)
//! are listed so accepted queries match the bundled engine.

pub(super) fn is_allowed_table_function(name: &str) -> bool {
    matches!(name, "json_each" | "json_tree")
}

pub(super) fn is_allowed_scalar_function(name: &str) -> bool {
    matches!(
        name,
        // Aggregates
        "count"
            | "sum"
            | "total"
            | "avg"
            | "min"
            | "max"
            | "group_concat"
            | "string_agg"
            | "json_group_array"
            | "json_group_object"
            | "jsonb_group_array"
            | "jsonb_group_object"
            // Window functions
            | "row_number"
            | "rank"
            | "dense_rank"
            | "percent_rank"
            | "cume_dist"
            | "ntile"
            | "lag"
            | "lead"
            | "first_value"
            | "last_value"
            | "nth_value"
            // Core & conditional
            | "coalesce"
            | "ifnull"
            | "nullif"
            | "iif"
            | "typeof"
            | "likely"
            | "unlikely"
            | "likelihood"
            // Core numeric (built into bundled SQLite without SQLITE_ENABLE_MATH_FUNCTIONS)
            | "abs"
            | "random"
            | "round"
            | "sign"
            // String & text
            | "char"
            | "concat"
            | "concat_ws"
            | "format"
            | "glob"
            | "hex"
            | "instr"
            | "length"
            | "like"
            | "lower"
            | "ltrim"
            | "octet_length"
            | "printf"
            | "quote"
            | "replace"
            | "rtrim"
            | "substr"
            | "substring"
            | "trim"
            | "unhex"
            | "unicode"
            | "unistr"
            | "unistr_quote"
            | "upper"
            // Date & time
            | "date"
            | "time"
            | "datetime"
            | "julianday"
            | "unixepoch"
            | "strftime"
            | "timediff"
            // JSON & JSONB
            | "json"
            | "jsonb"
            | "json_array"
            | "jsonb_array"
            | "json_array_length"
            | "json_error_position"
            | "json_extract"
            | "jsonb_extract"
            | "json_insert"
            | "jsonb_insert"
            | "json_object"
            | "jsonb_object"
            | "json_patch"
            | "jsonb_patch"
            | "json_pretty"
            | "json_quote"
            | "json_remove"
            | "jsonb_remove"
            | "json_replace"
            | "jsonb_replace"
            | "json_set"
            | "jsonb_set"
            | "json_type"
            | "json_valid"
    )
}
