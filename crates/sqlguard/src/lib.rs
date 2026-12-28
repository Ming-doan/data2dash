//! Checks that SQL only reads.
//!
//! `sqlguard` is an allow-list AST validator built on `sqlparser-rs`. It accepts
//! exactly one `SELECT` (or `WITH ... SELECT`) query and rejects every unknown
//! statement, table function, locking clause, comment hint, or dangerous function.

mod dialect;
mod error;
mod functions;
mod walker;

use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};

pub use dialect::Dialect;
pub use error::{ErrorCode, GuardError};

use dialect::{with_comment_scan_dialect, with_parser_dialect};
use error::eof_location;
use walker::check_statement;

/// Result of a passing SQL guard check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// Whether the outer query specifies a row limit (`LIMIT` or `FETCH`).
    pub has_limit: bool,
    /// Deduplicated external table names referenced by the query (CTEs excluded).
    pub tables: Vec<String>,
}

/// Validates that `sql` is a single read-only `SELECT` query in `dialect`.
///
/// Performs no I/O and returns a [`GuardError`] with code, translation key,
/// and 1-based line/column on rejection.
pub fn check(sql: &str, dialect: Dialect) -> Result<Checked, GuardError> {
    let eof_loc = eof_location(sql);

    // Scan with comment-preserving dialect wrappers first so MySQL `/*! ... */`
    // conditional comments and SQLite unterminated `/*` comments are caught
    // before passing the native dialect (required by `sqlparser`'s `dialect_of!`).
    if matches!(dialect, Dialect::MySql | Dialect::Sqlite) {
        with_comment_scan_dialect(dialect, |scan_dialect| {
            let scan_tokens = Tokenizer::new(scan_dialect, sql)
                .tokenize_with_location()
                .map_err(|err| {
                    GuardError::at_location(ErrorCode::TokenizeError, err.location, err.message)
                })?;
            check_comment_tokens(&scan_tokens, dialect, eof_loc)
        })?;
    }

    with_parser_dialect(dialect, |sql_dialect| {
        let tokens = Tokenizer::new(sql_dialect, sql)
            .tokenize_with_location()
            .map_err(|err| {
                GuardError::at_location(ErrorCode::TokenizeError, err.location, err.message)
            })?;

        check_comment_tokens(&tokens, dialect, eof_loc)?;

        let mut has_code_token = false;
        for tok in &tokens {
            match &tok.token {
                Token::Whitespace(_) | Token::SemiColon | Token::EOF => {}
                Token::CopyData { .. } => {
                    return Err(GuardError::at_span(
                        ErrorCode::DisallowedStatement,
                        tok.span,
                        eof_loc,
                        "COPY payload data is not allowed",
                    ));
                }
                _ => {
                    has_code_token = true;
                }
            }
        }

        if !has_code_token {
            return Err(GuardError::at_location(
                ErrorCode::EmptyQuery,
                eof_loc,
                "SQL query is empty",
            ));
        }

        let statements = Parser::new(sql_dialect)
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

fn check_comment_tokens(
    tokens: &[sqlparser::tokenizer::TokenWithSpan],
    dialect: Dialect,
    eof_loc: sqlparser::tokenizer::Location,
) -> Result<(), GuardError> {
    for tok in tokens {
        if let Token::Whitespace(Whitespace::MultiLineComment(comment)) = &tok.token {
            if dialect == Dialect::MySql && comment.starts_with('!') {
                return Err(GuardError::at_span(
                    ErrorCode::DisallowedComment,
                    tok.span,
                    eof_loc,
                    "MySQL conditional version comments are not allowed",
                ));
            }
            if comment.starts_with('+') {
                return Err(GuardError::at_span(
                    ErrorCode::DisallowedComment,
                    tok.span,
                    eof_loc,
                    "optimizer hint comments are not allowed",
                ));
            }
        }
    }
    Ok(())
}
