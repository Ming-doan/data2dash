//! Turns `:name` into the placeholder of the dialect while the lexer scans, and
//! remembers where the text changed.
//!
//! In PostgreSQL and DuckDB a colon can also separate, as in `x[1:n]` and
//! `{'k': v}`. A space is written between such a colon and a name, because
//! `sqlparser` reads a name that stands directly after a colon as a placeholder.

use sqlparser::tokenizer::Location;

use super::{FrameKind, Scanner};
use crate::dialect::Dialect;
use crate::error::{ErrorCode, GuardError};

/// Maximum number of different parameter names in one query.
pub const MAX_PARAMETERS: usize = 100;
/// Maximum length of a parameter name.
pub const MAX_PARAMETER_NAME_BYTES: usize = 63;

/// What the lexer collects while it rewrites parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Parameters {
    /// Different names, in order of first use.
    names: Vec<String>,
    /// One name for each value to bind, in order.
    pub(crate) placeholders: Vec<String>,
    /// Where each placeholder starts in the new text.
    pub(crate) spots: Vec<Location>,
    /// Changed places, in the order of the text. No edit adds or removes a line.
    edits: Vec<Edit>,
}

/// `removed` characters of the user were replaced by `added` characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Edit {
    line: u64,
    column: u64,
    new_column: u64,
    removed: u64,
    added: u64,
}

impl Parameters {
    /// Leads a position in the new text back to the text of the user.
    pub(crate) fn user_position(&self, line: u64, column: u64) -> (u64, u64) {
        let before = self
            .edits
            .partition_point(|edit| (edit.line, edit.new_column) <= (line, column));
        match self.edits[..before].last() {
            Some(edit) if edit.line == line => {
                let end = edit.new_column + edit.added;
                if column < end {
                    (line, edit.column)
                } else {
                    (line, edit.column + edit.removed + (column - end))
                }
            }
            _ => (line, column),
        }
    }

    /// Records an edit at a position of the user and returns its new column.
    fn record(&mut self, at: Location, removed: u64, added: u64) -> u64 {
        let new_column = match self.edits.last() {
            Some(last) if last.line == at.line => {
                last.new_column + last.added + (at.column - last.column - last.removed)
            }
            _ => at.column,
        };
        self.edits.push(Edit {
            line: at.line,
            column: at.column,
            new_column,
            removed,
            added,
        });
        new_column
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Colon {
    Parameter,
    Separator,
    Ambiguous,
}

impl Scanner<'_> {
    /// Handles the parameter syntax at the current position. Returns `false`
    /// when there is none, so the lexer reads the text as usual.
    pub(super) fn scan_parameter(&mut self, loc: Location) -> Result<bool, GuardError> {
        match self.peek() {
            Some(':') => self.scan_colon(loc),
            // In PostgreSQL `?` is a JSON operator, see `check_with_params`.
            Some('?') if self.dialect != Dialect::PostgreSql => Err(positional(loc)),
            Some('$') if self.is_positional_dollar() => Err(positional(loc)),
            Some('@') if self.dialect == Dialect::Sqlite => Err(positional(loc)),
            _ => Ok(false),
        }
    }

    fn is_positional_dollar(&self) -> bool {
        match self.dialect {
            Dialect::Sqlite => true,
            // Anything but `$$` and `$tag$`, which quote a string.
            Dialect::PostgreSql | Dialect::DuckDb => !self.rest()[1..]
                .trim_start_matches(is_name_char)
                .starts_with('$'),
            Dialect::MySql => false,
        }
    }

    fn scan_colon(&mut self, loc: Location) -> Result<bool, GuardError> {
        let rest = self.rest();
        if rest.starts_with("::") || rest.starts_with(":=") {
            return Ok(false);
        }
        let after = &rest[1..];
        let tail = after.trim_start_matches(is_name_char);
        let name = &after[..after.len() - tail.len()];
        let Some(first) = name.chars().next() else {
            return Ok(false);
        };
        let colon = self.colon_meaning();

        if first.is_ascii_digit() {
            // Never a name. In brackets it is a slice bound, as in `x[:2]`.
            return if colon == Colon::Separator || self.is_in_brackets() {
                Ok(false)
            } else {
                Err(positional(loc))
            };
        }
        match colon {
            Colon::Separator => self.emit_separator(loc)?,
            Colon::Ambiguous => {
                return Err(GuardError::at_location(
                    ErrorCode::AmbiguousParameter,
                    loc,
                    format!(
                        "':{name}' can be a parameter or a separator here; write (:{name}) \
                         inside brackets or braces, as in x[(:{name}):3]"
                    ),
                ));
            }
            Colon::Parameter => {
                if tail.starts_with('$') {
                    return Err(GuardError::at_location(
                        ErrorCode::TokenizeError,
                        loc,
                        "'$' directly after a parameter name is not allowed",
                    ));
                }
                self.emit_parameter(loc, name)?;
            }
        }
        Ok(true)
    }

    fn colon_meaning(&self) -> Colon {
        if !matches!(self.dialect, Dialect::PostgreSql | Dialect::DuckDb) {
            return Colon::Parameter;
        }
        let before = self.out.trim_end();
        if self.dialect == Dialect::DuckDb && ends_with_lambda_names(before) {
            return Colon::Separator;
        }
        match before.chars().next_back() {
            // A parameter cannot follow a string, a quoted name or a closed
            // bracket, as in `JSON_OBJECT('k':v)`.
            Some('\'' | '"' | '$' | ')' | ']' | '}') => Colon::Separator,
            _ if !self.is_in_brackets() => Colon::Parameter,
            Some('[' | '{') => Colon::Ambiguous,
            // `lo:hi` is a slice. `THEN :a` may be meant as a parameter.
            Some(last) if is_name_char(last) => {
                if before.len() == self.out.len() {
                    Colon::Separator
                } else {
                    Colon::Ambiguous
                }
            }
            _ => Colon::Parameter,
        }
    }

    fn is_in_brackets(&self) -> bool {
        matches!(self.dialect, Dialect::PostgreSql | Dialect::DuckDb)
            && self
                .frames
                .iter()
                .rev()
                .find(|frame| frame.kind != FrameKind::Case)
                .is_some_and(|frame| matches!(frame.kind, FrameKind::Bracket | FrameKind::Brace))
    }

    fn emit_separator(&mut self, loc: Location) -> Result<(), GuardError> {
        self.count_token(loc, false)?;
        self.prev_into_loc = None;
        self.bump_emit();
        let after = self.loc();
        self.parameters.get_or_insert_default().record(after, 0, 1);
        self.out.push(' ');
        Ok(())
    }

    fn emit_parameter(&mut self, loc: Location, name: &str) -> Result<(), GuardError> {
        self.count_token(loc, false)?;
        self.prev_into_loc = None;
        if name.len() > MAX_PARAMETER_NAME_BYTES {
            return Err(GuardError::at_location(
                ErrorCode::LimitExceeded,
                loc,
                format!("parameter name is longer than {MAX_PARAMETER_NAME_BYTES} characters"),
            ));
        }
        // Spaces keep the placeholder apart from its neighbours: `x$1` is a
        // name in PostgreSQL, and `?|` is an operator.
        let space_before = !self
            .out
            .chars()
            .next_back()
            .is_none_or(|c| c.is_ascii_whitespace() || "([{,".contains(c));
        let space_after = !self.rest()[name.len() + 1..]
            .chars()
            .next()
            .is_none_or(|c| c.is_ascii_whitespace() || ")]},;:".contains(c));

        let parameters = self.parameters.get_or_insert_default();
        let known = parameters.names.iter().position(|known| known == name);
        if known.is_none() {
            if parameters.names.len() == MAX_PARAMETERS {
                return Err(GuardError::at_location(
                    ErrorCode::TooManyParameters,
                    loc,
                    format!("a query may have at most {MAX_PARAMETERS} parameters"),
                ));
            }
            parameters.names.push(name.to_string());
        }
        let number = known.unwrap_or(parameters.names.len() - 1) + 1;
        let placeholder = match self.dialect {
            Dialect::PostgreSql | Dialect::DuckDb => format!("${number}"),
            Dialect::Sqlite => format!("?{number}"),
            Dialect::MySql => "?".to_string(),
        };
        // MySQL binds by position, so each use needs its own value.
        if known.is_none() || self.dialect == Dialect::MySql {
            parameters.placeholders.push(name.to_string());
        }

        let removed = name.len() as u64 + 1;
        let added = u64::from(space_before) + placeholder.len() as u64 + u64::from(space_after);
        let new_column = parameters.record(loc, removed, added);
        parameters.spots.push(Location::new(
            loc.line,
            new_column + u64::from(space_before),
        ));
        if space_before {
            self.out.push(' ');
        }
        self.out.push_str(&placeholder);
        if space_after {
            self.out.push(' ');
        }
        for _ in 0..removed {
            self.bump();
        }
        Ok(())
    }
}

const fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether `text` ends like `f(lambda x, y`, after which a colon starts the
/// body of a DuckDB lambda. `lambda` is a reserved word there.
fn ends_with_lambda_names(text: &str) -> bool {
    let mut rest = text;
    loop {
        let head = rest.trim_end_matches(is_name_char);
        if head.len() == rest.len() {
            return false;
        }
        let head = head.trim_end();
        if let Some(names) = head.strip_suffix(',') {
            rest = names.trim_end();
            continue;
        }
        let earlier = head.trim_end_matches(is_name_char);
        // Only where an argument starts, so `AS lambda LIMIT:n` is not one.
        return head[earlier.len()..].eq_ignore_ascii_case("lambda")
            && earlier.trim_end().ends_with(['(', ',', '=', '>']);
    }
}

fn positional(loc: Location) -> GuardError {
    GuardError::at_location(
        ErrorCode::PositionalParameter,
        loc,
        "positional parameters are not allowed; use a named parameter such as :name",
    )
}
