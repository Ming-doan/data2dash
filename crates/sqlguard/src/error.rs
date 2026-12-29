use sqlparser::parser::ParserError;
use sqlparser::tokenizer::{Location, Span};
use thiserror::Error;

/// Machine-readable error code for a refused SQL query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// Input was empty or contained only whitespace/comments/semicolons.
    EmptyQuery,
    /// Input exceeded byte length, token count, nesting depth, or operator chain limits.
    LimitExceeded,
    /// Disallowed character (control char, NUL, non-ASCII whitespace, or non-ASCII outside literals).
    DisallowedCharacter,
    /// SQL tokenizer failed or encountered ambiguous/unterminated lexical syntax.
    TokenizeError,
    /// SQL parser failed.
    ParseError,
    /// More than one SQL statement was supplied.
    MultipleStatements,
    /// Disallowed comment syntax such as executable comments, optimizer hints, or ambiguous comments.
    DisallowedComment,
    /// Top-level statement was not a `SELECT` / `WITH ... SELECT` query.
    DisallowedStatement,
    /// Query contained a disallowed clause such as `SETTINGS`, `FORMAT`, `FOR XML`, or pipes.
    DisallowedQueryClause,
    /// Set expression was not an allowed query body (e.g. DML inside a CTE).
    DisallowedSetExpr,
    /// Disallowed CTE option or structure.
    DisallowedCte,
    /// `SELECT ... INTO ...` is disallowed.
    SelectInto,
    /// `INTO OUTFILE` / `INTO DUMPFILE` is disallowed.
    IntoOutfile,
    /// Row locking clause (`FOR UPDATE`, `FOR SHARE`) is disallowed.
    LockingClause,
    /// Disallowed table factor, non-plain table source, or file/URL replacement scan.
    DisallowedTableFactor,
    /// Table-valued function is not on the dialect allow-list.
    DisallowedTableFunction,
    /// Function is not on the dialect allow-list (or used via disallowed field-call syntax).
    DisallowedFunction,
    /// Disallowed expression kind.
    DisallowedExpr,
    /// Disallowed operator.
    DisallowedOperator,
    /// Variable assignment or session/user variable access (`:=`, `@var`).
    VariableAssignment,
    /// Syntax node is not supported for this dialect.
    UnsupportedSyntax,
    /// A parameter without a name, such as `?` or `$1`.
    PositionalParameter,
    /// `:name` could also separate two values, as in a slice.
    AmbiguousParameter,
    /// More than [`MAX_PARAMETERS`](crate::MAX_PARAMETERS) different names.
    TooManyParameters,
}

impl ErrorCode {
    /// Returns the snake_case code string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EmptyQuery => "empty_query",
            Self::LimitExceeded => "limit_exceeded",
            Self::DisallowedCharacter => "disallowed_character",
            Self::TokenizeError => "tokenize_error",
            Self::ParseError => "parse_error",
            Self::MultipleStatements => "multiple_statements",
            Self::DisallowedComment => "disallowed_comment",
            Self::DisallowedStatement => "disallowed_statement",
            Self::DisallowedQueryClause => "disallowed_query_clause",
            Self::DisallowedSetExpr => "disallowed_set_expr",
            Self::DisallowedCte => "disallowed_cte",
            Self::SelectInto => "select_into",
            Self::IntoOutfile => "into_outfile",
            Self::LockingClause => "locking_clause",
            Self::DisallowedTableFactor => "disallowed_table_factor",
            Self::DisallowedTableFunction => "disallowed_table_function",
            Self::DisallowedFunction => "disallowed_function",
            Self::DisallowedExpr => "disallowed_expr",
            Self::DisallowedOperator => "disallowed_operator",
            Self::VariableAssignment => "variable_assignment",
            Self::UnsupportedSyntax => "unsupported_syntax",
            Self::PositionalParameter => "positional_parameter",
            Self::AmbiguousParameter => "ambiguous_parameter",
            Self::TooManyParameters => "too_many_parameters",
        }
    }

    /// Returns the translation message key for UI display.
    #[must_use]
    pub const fn message_key(self) -> &'static str {
        match self {
            Self::EmptyQuery => "sqlguard.error.empty_query",
            Self::LimitExceeded => "sqlguard.error.limit_exceeded",
            Self::DisallowedCharacter => "sqlguard.error.disallowed_character",
            Self::TokenizeError => "sqlguard.error.tokenize_error",
            Self::ParseError => "sqlguard.error.parse_error",
            Self::MultipleStatements => "sqlguard.error.multiple_statements",
            Self::DisallowedComment => "sqlguard.error.disallowed_comment",
            Self::DisallowedStatement => "sqlguard.error.disallowed_statement",
            Self::DisallowedQueryClause => "sqlguard.error.disallowed_query_clause",
            Self::DisallowedSetExpr => "sqlguard.error.disallowed_set_expr",
            Self::DisallowedCte => "sqlguard.error.disallowed_cte",
            Self::SelectInto => "sqlguard.error.select_into",
            Self::IntoOutfile => "sqlguard.error.into_outfile",
            Self::LockingClause => "sqlguard.error.locking_clause",
            Self::DisallowedTableFactor => "sqlguard.error.disallowed_table_factor",
            Self::DisallowedTableFunction => "sqlguard.error.disallowed_table_function",
            Self::DisallowedFunction => "sqlguard.error.disallowed_function",
            Self::DisallowedExpr => "sqlguard.error.disallowed_expr",
            Self::DisallowedOperator => "sqlguard.error.disallowed_operator",
            Self::VariableAssignment => "sqlguard.error.variable_assignment",
            Self::UnsupportedSyntax => "sqlguard.error.unsupported_syntax",
            Self::PositionalParameter => "sqlguard.error.positional_parameter",
            Self::AmbiguousParameter => "sqlguard.error.ambiguous_parameter",
            Self::TooManyParameters => "sqlguard.error.too_many_parameters",
        }
    }
}

/// Error returned when a SQL query is rejected by the guard.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{} at line {line}, column {column}: {detail}", code.as_str())]
pub struct GuardError {
    /// Machine-readable rejection code.
    pub code: ErrorCode,
    /// Translation key for user-facing error messages.
    pub message_key: &'static str,
    /// 1-based line number where the issue was found.
    pub line: u64,
    /// 1-based column number where the issue was found.
    pub column: u64,
    /// Non-sensitive diagnostic detail.
    pub detail: String,
}

impl GuardError {
    pub(crate) fn at_location(
        code: ErrorCode,
        location: Location,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            code,
            message_key: code.message_key(),
            line: location.line.max(1),
            column: location.column.max(1),
            detail: detail.into(),
        }
    }

    pub(crate) fn at_span(
        code: ErrorCode,
        span: Span,
        fallback: Location,
        detail: impl Into<String>,
    ) -> Self {
        let loc = if span.start.line > 0 && span.start.column > 0 {
            span.start
        } else {
            fallback
        };
        Self::at_location(code, loc, detail)
    }

    pub(crate) fn from_parser_error(err: &ParserError, eof_location: Location) -> Self {
        match err {
            ParserError::TokenizerError(msg) => {
                let loc = parse_location_suffix(msg).unwrap_or(eof_location);
                Self::at_location(ErrorCode::TokenizeError, loc, msg.clone())
            }
            ParserError::ParserError(msg) => {
                let loc = parse_location_suffix(msg).unwrap_or(eof_location);
                Self::at_location(ErrorCode::ParseError, loc, msg.clone())
            }
            ParserError::RecursionLimitExceeded => Self::at_location(
                ErrorCode::LimitExceeded,
                Location::new(1, 1),
                "SQL nesting depth exceeds limit",
            ),
        }
    }
}

/// Extracts `Line: X, Column: Y` from sqlparser's `Location::Display` suffix.
fn parse_location_suffix(msg: &str) -> Option<Location> {
    let marker = " at Line: ";
    let idx = msg.rfind(marker)?;
    let rest = &msg[idx + marker.len()..];
    let (line_str, col_part) = rest.split_once(", Column: ")?;
    let col_digits: String = col_part.chars().take_while(char::is_ascii_digit).collect();
    let line = line_str.trim().parse::<u64>().ok()?;
    let column = col_digits.parse::<u64>().ok()?;
    if line > 0 && column > 0 {
        Some(Location::new(line, column))
    } else {
        None
    }
}
