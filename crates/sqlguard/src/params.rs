//! SQL with `:name` parameters.

use sqlparser::tokenizer::{Location, Token, Tokenizer};

use crate::dialect::{Dialect, with_parser_dialect};
use crate::error::{ErrorCode, GuardError};
use crate::lexer::{self, Parameters};
use crate::{Checked, check};

/// SQL with parameters that passed the guard.
///
/// Can only be constructed by [`check_with_params`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedQuery {
    checked: Checked,
    parameters: Parameters,
}

impl CheckedQuery {
    /// The checked query with placeholders in place of the names. Its
    /// [`Checked::sql`] is the only text to send to the database.
    #[must_use]
    pub const fn checked(&self) -> &Checked {
        &self.checked
    }

    /// One name for each value to bind, in the order of binding. A name used
    /// twice is listed once, except for MySQL, which binds by position.
    #[must_use]
    pub fn placeholders(&self) -> &[String] {
        &self.parameters.placeholders
    }

    /// Leads a 1-based line and column in [`Checked::sql`], such as the place of
    /// a database error, back to the text of the user.
    #[must_use]
    pub fn user_position(&self, line: u64, column: u64) -> (u64, u64) {
        self.parameters.user_position(line, column)
    }
}

/// As [`check`], for SQL with `:name` parameters.
///
/// Positional parameters such as `?` and `$1` are refused. Positions in errors
/// are those of `sql`.
#[must_use = "use CheckedQuery::checked() to execute the validated query"]
pub fn check_with_params(sql: &str, dialect: Dialect) -> Result<CheckedQuery, GuardError> {
    let rewritten = lexer::rewrite_parameters(sql, dialect)?;
    let parameters = rewritten.parameters;
    let checked = check(&rewritten.sql, dialect)
        .map_err(|error| name_positional(error, &rewritten.sql, dialect))
        .and_then(|checked| {
            check_placeholders(checked.sql(), dialect, &parameters.spots)?;
            Ok(checked)
        })
        .map_err(|error| in_user_text(error, &parameters))?;
    Ok(CheckedQuery {
        checked,
        parameters,
    })
}

/// Refuses a text in which `sqlparser` sees other placeholders than the ones
/// written for the names, so that each value goes where its name stood.
fn check_placeholders(
    sql: &str,
    dialect: Dialect,
    expected: &[Location],
) -> Result<(), GuardError> {
    let tokens = with_parser_dialect(dialect, |sql_dialect| {
        Tokenizer::new(sql_dialect, sql).tokenize_with_location()
    })
    .map_err(|err| GuardError::at_location(ErrorCode::TokenizeError, err.location, err.message))?;

    let mut found = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        // The forms that the parser reads as a placeholder. It reads `@name`
        // as one too, which the walker refuses.
        let is_placeholder = match token.token {
            Token::Placeholder(_) => true,
            Token::Colon => matches!(
                tokens.get(index + 1),
                Some(next) if matches!(&next.token, Token::Word(word) if word.quote_style.is_none())
            ),
            _ => false,
        };
        if is_placeholder {
            found.push(token.span.start);
        }
    }

    if found == expected {
        return Ok(());
    }
    let first_difference = found
        .iter()
        .zip(expected)
        .position(|(found, expected)| found != expected)
        .unwrap_or(found.len().min(expected.len()));
    let location = found
        .get(first_difference)
        .or_else(|| expected.get(first_difference))
        .copied()
        .unwrap_or(Location::new(1, 1));
    Err(GuardError::at_location(
        ErrorCode::PositionalParameter,
        location,
        "only named parameters such as :name are allowed",
    ))
}

/// PostgreSQL has no `?` parameter, only operators with `?`. Where the parser
/// expects a value and finds one, the user meant a parameter. In the other
/// dialects the lexer refuses `?`, and one in the new text is a placeholder.
fn name_positional(error: GuardError, sql: &str, dialect: Dialect) -> GuardError {
    let found = usize::try_from(error.line - 1)
        .ok()
        .and_then(|line| sql.split('\n').nth(line))
        .zip(usize::try_from(error.column - 1).ok())
        .and_then(|(line, column)| line.chars().nth(column));
    if dialect != Dialect::PostgreSql || error.code != ErrorCode::ParseError || found != Some('?') {
        return error;
    }
    GuardError::at_location(
        ErrorCode::PositionalParameter,
        Location::new(error.line, error.column),
        "positional parameters are not allowed; use a named parameter such as :name",
    )
}

fn in_user_text(mut error: GuardError, parameters: &Parameters) -> GuardError {
    (error.line, error.column) = parameters.user_position(error.line, error.column);
    // `sqlparser` repeats the position in the new text at the end of its message.
    if let Some(end) = error.detail.rfind(" at Line: ") {
        error.detail.truncate(end);
    }
    error
}
