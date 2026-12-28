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
//!    scans and SQLite `pragma_*` tables), and per-dialect allow-lists for
//!    scalar, aggregate, window, and table functions.
//! 4. [`Checked`] exposes [`Checked::sql`], the **only** SQL text that downstream
//!    executors (such as the runner in `#26`) may send to the database.
//!
//! For DuckDB (`#27`), `sqlguard` refuses non-plain or dotted table names that
//! trigger file/URL replacement scans; `#27` must additionally lock DuckDB down
//! with `enable_external_access=false`, extension install/autoload and
//! community extensions disabled, `lock_configuration=true`, and the OS
//! `sandbox` user.

mod dialect;
mod error;
mod functions;
mod lexer;
mod walker;

use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};

pub use dialect::Dialect;
pub use error::{ErrorCode, GuardError};
pub use lexer::{
    MAX_EXPR_DEPTH, MAX_NESTING_DEPTH, MAX_OPERATOR_CHAIN, MAX_SET_OPERATIONS, MAX_SQL_BYTES,
    MAX_TOKENS,
};

use dialect::with_parser_dialect;
use walker::check_statement;

/// Result of a passing SQL guard check.
///
/// Can only be constructed by [`check`]. Downstream query executors should
/// accept `&Checked` (never raw user SQL) and send only [`Checked::sql`] to
/// the database matching [`Checked::dialect`].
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
    /// This is the ONLY SQL text that may be sent to the database.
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
    /// `FETCH FIRST [<n>] ROW(S) ONLY` without `PERCENT`).
    #[must_use]
    pub const fn has_limit(&self) -> bool {
        self.has_limit
    }

    /// Returns deduplicated external table names referenced by the query
    /// (CTEs excluded).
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
