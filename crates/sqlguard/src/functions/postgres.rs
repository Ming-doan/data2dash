//! PostgreSQL allow-lists for table-valued and scalar/aggregate/window
//! functions, the output columns of the table functions, and the built-ins that
//! a qualified name could call.

use std::collections::HashSet;
use std::sync::LazyLock;

/// Sorted by bytes; `#` lines are comments.
static CATALOG: LazyLock<Vec<&str>> = LazyLock::new(|| {
    include_str!("pg_catalog_functions.txt")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect()
});

/// Built-ins that only convert or measure a value and are common column names.
/// `alias.name` stays usable for them; a direct call is still refused.
const COLUMN_NAMES: &[&str] = &[
    "area",
    "center",
    "circle",
    "date",
    "diameter",
    "height",
    "interval",
    "money",
    "name",
    "numeric",
    "oid",
    "path",
    "point",
    "box",
    "radius",
    "time",
    "timestamp",
    "uuid",
    "width",
];

/// Returns `true` when `alias.name` could call a built-in that is not allowed.
pub(crate) fn is_unsafe_field_name(name: &str) -> bool {
    CATALOG.binary_search(&name).is_ok()
        && !is_allowed_scalar_function(name)
        && !COLUMN_NAMES.contains(&name)
}

/// What `unnest` returns for a `tsvector`.
pub(crate) const TSVECTOR_COLUMNS: &[&str] = &["lexeme", "positions", "weights"];

/// The columns of an allow-listed table function called without a column list,
/// or `None` when its row is a composite type that only the database knows.
pub(crate) fn table_function_columns(
    name: &str,
    qualifier: &str,
    tsvector: bool,
) -> Option<HashSet<String>> {
    let columns: &[&str] = match name {
        "json_populate_record"
        | "json_populate_recordset"
        | "jsonb_populate_record"
        | "jsonb_populate_recordset" => return None,
        // These need a column list.
        "json_to_record" | "json_to_recordset" | "jsonb_to_record" | "jsonb_to_recordset" => &[],
        "json_array_elements"
        | "json_array_elements_text"
        | "jsonb_array_elements"
        | "jsonb_array_elements_text" => &["value"],
        "json_each" | "json_each_text" | "jsonb_each" | "jsonb_each_text" => &["key", "value"],
        // Three columns for a `tsvector`, else one named like the alias. On
        // that one value `alias.lexeme` would call a user function.
        "unnest" if tsvector => TSVECTOR_COLUMNS,
        _ => &[qualifier],
    };
    Some(columns.iter().map(ToString::to_string).collect())
}

pub(super) fn is_allowed_table_function(name: &str) -> bool {
    matches!(
        name,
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
    )
}

pub(super) fn is_allowed_scalar_function(name: &str) -> bool {
    matches!(
        name,
        // Aggregates & statistics
        "count"
            | "sum"
            | "avg"
            | "min"
            | "max"
            | "any_value"
            | "bool_and"
            | "bool_or"
            | "every"
            | "bit_and"
            | "bit_or"
            | "bit_xor"
            | "string_agg"
            | "array_agg"
            | "json_agg"
            | "jsonb_agg"
            | "json_agg_strict"
            | "jsonb_agg_strict"
            | "json_object_agg"
            | "jsonb_object_agg"
            | "json_object_agg_strict"
            | "jsonb_object_agg_strict"
            | "json_object_agg_unique"
            | "jsonb_object_agg_unique"
            | "json_object_agg_unique_strict"
            | "jsonb_object_agg_unique_strict"
            | "range_agg"
            | "range_intersect_agg"
            | "stddev"
            | "stddev_pop"
            | "stddev_samp"
            | "variance"
            | "var_pop"
            | "var_samp"
            | "corr"
            | "covar_pop"
            | "covar_samp"
            | "regr_avgx"
            | "regr_avgy"
            | "regr_count"
            | "regr_intercept"
            | "regr_r2"
            | "regr_slope"
            | "regr_sxx"
            | "regr_sxy"
            | "regr_syy"
            | "mode"
            | "percentile_cont"
            | "percentile_disc"
            | "grouping"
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
            // Conditional & null handling
            | "coalesce"
            | "nullif"
            | "greatest"
            | "least"
            | "num_nonnulls"
            | "num_nulls"
            // Math & numeric
            | "abs"
            | "cbrt"
            | "ceil"
            | "ceiling"
            | "degrees"
            | "div"
            | "erf"
            | "erfc"
            | "exp"
            | "factorial"
            | "floor"
            | "gcd"
            | "lcm"
            | "ln"
            | "log"
            | "log10"
            | "min_scale"
            | "mod"
            | "pi"
            | "pow"
            | "power"
            | "radians"
            | "random"
            | "random_normal"
            | "round"
            | "scale"
            | "sign"
            | "sqrt"
            | "trim_scale"
            | "trunc"
            | "width_bucket"
            | "acos"
            | "acosd"
            | "acosh"
            | "asin"
            | "asind"
            | "asinh"
            | "atan"
            | "atand"
            | "atan2"
            | "atan2d"
            | "atanh"
            | "cos"
            | "cosd"
            | "cosh"
            | "cot"
            | "cotd"
            | "sin"
            | "sind"
            | "sinh"
            | "tan"
            | "tand"
            | "tanh"
            | "isfinite"
            // String, text & binary
            | "ascii"
            | "bit_length"
            | "btrim"
            | "char_length"
            | "character_length"
            | "chr"
            | "concat"
            | "concat_ws"
            | "convert_from"
            | "convert_to"
            | "decode"
            | "encode"
            | "format"
            | "get_bit"
            | "get_byte"
            | "initcap"
            | "left"
            | "length"
            | "lower"
            | "lpad"
            | "ltrim"
            | "md5"
            | "normalize"
            | "octet_length"
            | "overlay"
            | "parse_ident"
            | "position"
            | "quote_ident"
            | "quote_literal"
            | "quote_nullable"
            | "repeat"
            | "replace"
            | "reverse"
            | "right"
            | "rpad"
            | "rtrim"
            | "sha224"
            | "sha256"
            | "sha384"
            | "sha512"
            | "split_part"
            | "starts_with"
            | "strpos"
            | "substr"
            | "substring"
            | "text"
            | "to_ascii"
            | "to_bin"
            | "to_hex"
            | "to_oct"
            | "translate"
            | "trim"
            | "unistr"
            | "upper"
            // Regex
            | "regexp_count"
            | "regexp_instr"
            | "regexp_like"
            | "regexp_match"
            | "regexp_matches"
            | "regexp_replace"
            | "regexp_split_to_array"
            | "regexp_split_to_table"
            | "regexp_substr"
            // Date, time & interval
            | "age"
            | "clock_timestamp"
            | "current_date"
            | "current_time"
            | "current_timestamp"
            | "date_add"
            | "date_bin"
            | "date_part"
            | "date_subtract"
            | "date_trunc"
            | "extract"
            | "justify_days"
            | "justify_hours"
            | "justify_interval"
            | "localtime"
            | "localtimestamp"
            | "make_date"
            | "make_interval"
            | "make_time"
            | "make_timestamp"
            | "make_timestamptz"
            | "now"
            | "statement_timestamp"
            | "timeofday"
            | "timezone"
            | "to_char"
            | "to_date"
            | "to_number"
            | "to_timestamp"
            | "transaction_timestamp"
            // JSON & JSONB
            | "to_json"
            | "to_jsonb"
            | "array_to_json"
            | "row_to_json"
            | "json_array"
            | "json_array_length"
            | "jsonb_array_length"
            | "json_build_array"
            | "jsonb_build_array"
            | "json_build_object"
            | "jsonb_build_object"
            | "json_object"
            | "jsonb_object"
            | "json_extract_path"
            | "jsonb_extract_path"
            | "json_extract_path_text"
            | "jsonb_extract_path_text"
            | "json_typeof"
            | "jsonb_typeof"
            | "json_strip_nulls"
            | "jsonb_strip_nulls"
            | "jsonb_set"
            | "jsonb_set_lax"
            | "jsonb_insert"
            | "jsonb_pretty"
            | "jsonb_path_exists"
            | "jsonb_path_exists_tz"
            | "jsonb_path_match"
            | "jsonb_path_match_tz"
            | "jsonb_path_query"
            | "jsonb_path_query_tz"
            | "jsonb_path_query_array"
            | "jsonb_path_query_array_tz"
            | "jsonb_path_query_first"
            | "jsonb_path_query_first_tz"
            | "json_scalar"
            | "json_serialize"
            | "json_exists"
            | "json_query"
            | "json_value"
            // Arrays
            | "array_append"
            | "array_cat"
            | "array_dims"
            | "array_fill"
            | "array_length"
            | "array_lower"
            | "array_ndims"
            | "array_position"
            | "array_positions"
            | "array_prepend"
            | "array_remove"
            | "array_replace"
            | "array_sample"
            | "array_shuffle"
            | "array_to_string"
            | "array_upper"
            | "cardinality"
            | "string_to_array"
            | "trim_array"
            | "unnest"
            | "generate_series"
            | "generate_subscripts"
            // Ranges
            | "isempty"
            | "lower_inc"
            | "upper_inc"
            | "lower_inf"
            | "upper_inf"
            | "range_merge"
            | "int4range"
            | "int8range"
            | "numrange"
            | "tsrange"
            | "tstzrange"
            | "daterange"
            // Network & UUID (pure)
            | "abbrev"
            | "broadcast"
            | "family"
            | "host"
            | "hostmask"
            | "masklen"
            | "netmask"
            | "network"
            | "set_masklen"
            | "inet_same_family"
            | "inet_merge"
            | "gen_random_uuid"
            | "uuid_extract_timestamp"
            | "uuid_extract_version"
            // Full-text search (pure only; ts_stat and ts_rewrite execute SQL and are excluded)
            | "to_tsvector"
            | "to_tsquery"
            | "plainto_tsquery"
            | "phraseto_tsquery"
            | "websearch_to_tsquery"
            | "ts_headline"
            | "ts_rank"
            | "ts_rank_cd"
            | "setweight"
            | "strip"
            | "numnode"
            | "querytree"
            | "tsvector_to_array"
            | "array_to_tsvector"
            | "json_to_tsvector"
            | "jsonb_to_tsvector"
    )
}

#[cfg(test)]
mod tests {
    use super::CATALOG;

    #[test]
    fn catalog_is_sorted_for_binary_search() {
        assert!(CATALOG.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
