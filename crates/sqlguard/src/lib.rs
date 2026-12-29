//! Checks that SQL only reads.
//!
//! `sqlguard` is a zero-I/O, allow-list SQL validator for PostgreSQL,
//! MySQL/MariaDB, SQLite, and DuckDB:
//!
//! 1. A dialect-aware pre-lexer runs first, enforces input length, token count,
//!    nesting depth, operator-chain, and set-operation limits, refuses control
//!    characters, non-ASCII whitespace/characters outside literals, executable
//!    comments (`/*!`, `/*M!`, `/*+`), `U&` escapes, unterminated tokens, and
//!    ambiguous boundaries, and strips every comment to ASCII spaces while
//!    preserving exact line and column positions.
//! 2. `sqlparser-rs` tokenizes and parses **only** that cleaned text.
//! 3. An exhaustive AST walker verifies a single `SELECT` / `WITH ... SELECT`
//!    statement, plain table identifiers (refusing DuckDB file/URL replacement
//!    scans and SQLite `pragma_*` tables), per-dialect allow-lists for scalar,
//!    aggregate, window, and table functions, and PostgreSQL qualified names
//!    (`alias.name`), which can call a function.
//! 4. [`Checked`] exposes [`Checked::sql`], the **only** SQL text that downstream
//!    executors (such as the runner in `#26`) may send to the database.
//!
//! # Parameters
//!
//! [`check_with_params`] takes SQL with `:name` parameters. The lexer of step 1
//! turns each into the placeholder of the dialect, and steps 1 to 3 then check
//! the new text as a whole. So a parameter never widens what is allowed. Values
//! are bound by the caller and are never part of the text.
//!
//! # Required connection and engine settings (`#26` and `#27`)
//!
//! `sqlguard` is one of four defence-in-depth layers and relies on the runner
//! enforcing the following connection and engine settings:
//!
//! - **MySQL / MariaDB (`#26`):** Connections **must** use `utf8mb4` (never
//!   stateful or multi-byte charsets with `0x5C` trailing bytes such as `gbk` or
//!   `big5`, which can swallow a backslash before a quote and break string
//!   boundaries) and must not run in `sql_mode=ORACLE` (where `seq.nextval`
//!   syntax can advance a sequence outside a read-only transaction). Always run
//!   with a `SELECT`-only user inside `START TRANSACTION READ ONLY`.
//! - **PostgreSQL (`#26`):** Connections **must** use `UTF8` client encoding
//!   with `standard_conforming_strings = on`, a `SELECT`-only role, and
//!   `SET TRANSACTION READ ONLY`.
//! - **DuckDB (`#27`):** `sqlguard` refuses non-plain or dotted table names that
//!   trigger file/URL replacement scans. `#27` **must** additionally set
//!   `enable_external_access=false`, `allow_community_extensions=false`,
//!   `autoinstall_known_extensions=false`, `autoload_known_extensions=false`
//!   (otherwise even a type cast such as `'1'::INET` triggers extension
//!   autoloading), `lock_configuration=true`, and run as the OS `sandbox` user.
//!
//! # What the guard cannot know
//!
//! The guard never asks the database which objects exist. A `SELECT`-only user
//! and a read-only transaction cover these cases:
//!
//! - **User-defined functions on a PostgreSQL row.** `t.name` calls `name(t)`
//!   when `t` has no column `name`. The guard refuses built-ins that are not
//!   allow-listed, and limits table function names to their columns, but it
//!   cannot tell a column of a table from a user function of its row type.
//! - **User-defined overloads in PostgreSQL.** A user can define `lower(integer)`,
//!   an operator, a cast or a domain that runs a function, and an allow-listed
//!   name or plain syntax then reaches it.
//! - **Views**, which run whatever their definition calls.
//! - **Other server versions.** The PostgreSQL names were checked against
//!   version 18. The MySQL names are built into MySQL 8.0, 8.4 and 9.7 and
//!   `MariaDB` 10.6, 11.8 and 12.3. A version that lacks an allowed name, because
//!   it is older or has dropped it, runs a user function of that name.
//!
//! # Queries that are refused on purpose
//!
//! - MySQL and `MariaDB`: space between a function name or `CAST` and `(`,
//!   quoted function names, and `TRY_CAST`. Each can call a stored function
//!   instead of the built-in.
//! - PostgreSQL: quoted function names, and `alias.name` where `name` is a
//!   built-in that is not allowed. A column with such a name must be written
//!   without the alias. `alias.lexeme`, `.positions` and `.weights` need an
//!   `unnest` whose argument is written as a `tsvector`.
//! - SQLite: `::`, and `(` directly after a `$`, `:` or `@` name.

mod dialect;
mod error;
mod functions;
mod lexer;
mod mysql_calls;
mod params;
mod pg_names;
mod walker;

use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};

pub use dialect::Dialect;
pub use error::{ErrorCode, GuardError};
pub use lexer::{
    MAX_EXPR_DEPTH, MAX_NESTING_DEPTH, MAX_OPERATOR_CHAIN, MAX_PARAMETER_NAME_BYTES,
    MAX_PARAMETERS, MAX_SET_OPERATIONS, MAX_SQL_BYTES, MAX_TOKENS,
};
pub use params::{CheckedQuery, check_with_params};

use dialect::with_parser_dialect;
use walker::check_statement;

/// Result of a passing SQL guard check.
///
/// Can only be constructed by [`check`]. Downstream query executors (`#26`)
/// should accept `&Checked` (never raw user SQL) and send only [`Checked::sql`]
/// to a database matching [`Checked::dialect`].
///
/// # Connection requirements
///
/// - **MySQL / MariaDB:** The connection **must** use `utf8mb4` (non-UTF-8
///   charsets such as `gbk` or `big5` break string-literal boundary parity) and
///   must not enable `sql_mode=ORACLE`.
/// - **PostgreSQL:** The connection **must** use `UTF8` client encoding with
///   `standard_conforming_strings = on`.
/// - **DuckDB:** Run with `enable_external_access=false`, extension install
///   and autoload disabled, `lock_configuration=true`, and OS sandboxing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    sql: String,
    dialect: Dialect,
    has_limit: bool,
    tables: Vec<String>,
}

impl Checked {
    /// Returns the cleaned, comment-free SQL text that passed validation.
    ///
    /// This is the ONLY SQL text that may be sent to the database, and only on
    /// a connection enforcing the required encoding and settings (`utf8mb4` for
    /// MySQL/MariaDB; `UTF8` with `standard_conforming_strings = on` for
    /// PostgreSQL; external access and extension autoload disabled for DuckDB).
    #[must_use]
    pub fn sql(&self) -> &str {
        &self.sql
    }

    /// Returns the SQL dialect this query was validated against.
    #[must_use]
    pub const fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// Returns `true` only when the outer query specifies a literal,
    /// non-negative row limit (`LIMIT <n>`, `LIMIT <off>, <n>`, or
    /// `FETCH FIRST [<n>] ROW(S) ONLY` without `PERCENT` or `WITH TIES`).
    #[must_use]
    pub const fn has_limit(&self) -> bool {
        self.has_limit
    }

    /// Returns deduplicated external table names referenced by the query
    /// (CTEs excluded). A part that holds `.` or `"` is quoted. Do not use the
    /// list for access control: views and functions read tables too.
    #[must_use]
    pub fn tables(&self) -> &[String] {
        &self.tables
    }
}

/// Validates that `sql` is a single read-only `SELECT` query in `dialect`.
///
/// Performs no I/O and returns [`Checked`] carrying the cleaned, comment-free
/// SQL text on success, or a [`GuardError`] with code, translation key, and
/// 1-based line/column on rejection.
#[must_use = "use Checked::sql() to execute the validated query"]
pub fn check(sql: &str, dialect: Dialect) -> Result<Checked, GuardError> {
    let cleaned = lexer::clean_and_limit(sql, dialect)?;
    let eof_loc = cleaned.eof_loc;

    if !cleaned.has_code_token {
        return Err(GuardError::at_location(
            ErrorCode::EmptyQuery,
            eof_loc,
            "SQL query is empty",
        ));
    }

    with_parser_dialect(dialect, |sql_dialect| {
        let tokens = Tokenizer::new(sql_dialect, &cleaned.sql)
            .tokenize_with_location()
            .map_err(|err| {
                GuardError::at_location(ErrorCode::TokenizeError, err.location, err.message)
            })?;

        for tok in &tokens {
            match &tok.token {
                Token::Whitespace(
                    Whitespace::SingleLineComment { .. } | Whitespace::MultiLineComment(_),
                ) => {
                    return Err(GuardError::at_span(
                        ErrorCode::DisallowedComment,
                        tok.span,
                        eof_loc,
                        "unexpected comment token survived pre-lexer",
                    ));
                }
                Token::CopyData { .. } => {
                    return Err(GuardError::at_span(
                        ErrorCode::DisallowedStatement,
                        tok.span,
                        eof_loc,
                        "COPY payload data is not allowed",
                    ));
                }
                _ => {}
            }
        }

        if dialect == Dialect::MySql {
            mysql_calls::check_call_spacing(&tokens)?;
        }

        let statements = Parser::new(sql_dialect)
            .with_recursion_limit(MAX_NESTING_DEPTH + 16)
            .with_tokens_with_locations(tokens)
            .parse_statements()
            .map_err(|err| GuardError::from_parser_error(&err, eof_loc))?;

        match statements.as_slice() {
            [] => Err(GuardError::at_location(
                ErrorCode::EmptyQuery,
                eof_loc,
                "SQL query is empty",
            )),
            [stmt] => {
                let state = check_statement(stmt, dialect, eof_loc)?;
                Ok(Checked {
                    sql: cleaned.sql,
                    dialect,
                    has_limit: state.has_limit,
                    tables: state.tables,
                })
            }
            [_, second, ..] => Err(GuardError::at_span(
                ErrorCode::MultipleStatements,
                sqlparser::ast::Spanned::span(second),
                eof_loc,
                "multiple SQL statements are not allowed",
            )),
        }
    })
}
