//! Dialect-aware pre-lexer and pre-parse resource limiter.
//!
//! Runs before `sqlparser` on raw SQL text to guarantee that the guard and the
//! target database read the exact same token boundaries:
//!
//! - Replaces every comment (`--`, `#`, `/* ... */`) with ASCII spaces while
//!   preserving line breaks and character counts so 1-based line and column
//!   numbers stay identical.
//! - Rejects executable/hint comments (`/*!`, `/*M!`, `/*+`), bare `\r` inside
//!   comments, unterminated tokens, `U&` Unicode-escaped identifiers/strings,
//!   ambiguous backslash-quote sequences, and dialect-incompatible token forms
//!   (such as `$$` in MySQL, `$1$` tags, `E'...'` in DuckDB, or non-hex `X'...'`).
//! - Ends an operator where `--` or `/*` begins, as the databases do.
//! - Rejects SQLite's `::` and `$name(...)` forms, which SQLite reads as one
//!   variable, quotes and comment openers included.
//! - Rejects NUL bytes everywhere, and outside literals/quoted names rejects
//!   control characters (except `\t`, `\n`, `\r`), all non-ASCII whitespace, and
//!   all non-ASCII characters.
//! - Enforces hard limits on input byte length, token count, bracket/`CASE`
//!   nesting depth, operator chain length, and set-operation count before
//!   `sqlparser` ever allocates an AST.
//! - On request, turns `:name` into placeholders. See [`parameters`].

mod parameters;

use sqlparser::tokenizer::Location;

use crate::dialect::Dialect;
use crate::error::{ErrorCode, GuardError};

pub(crate) use parameters::Parameters;
pub use parameters::{MAX_PARAMETER_NAME_BYTES, MAX_PARAMETERS};

/// Maximum input SQL size in bytes (64 KiB).
pub const MAX_SQL_BYTES: usize = 65_536;
/// Maximum number of non-whitespace SQL tokens.
pub const MAX_TOKENS: usize = 4_096;
/// Maximum nesting depth of parentheses, brackets, braces, and `CASE ... END`.
pub const MAX_NESTING_DEPTH: usize = 24;
/// Maximum length of an expression operator chain within a scope.
pub const MAX_OPERATOR_CHAIN: usize = 48;
/// Maximum combined expression/nesting depth (bounds AST and `Drop` stack depth).
pub const MAX_EXPR_DEPTH: usize = 48;
/// Maximum number of set-operation branches (`UNION`, `INTERSECT`, `EXCEPT`).
pub const MAX_SET_OPERATIONS: usize = 32;

/// Cleaned SQL output produced by [`clean_and_limit`].
pub(crate) struct CleanedSql {
    pub(crate) sql: String,
    pub(crate) has_code_token: bool,
    pub(crate) eof_loc: Location,
    /// Empty unless the parameters were rewritten.
    pub(crate) parameters: Parameters,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    Root,
    Paren,
    Bracket,
    Brace,
    Case,
}

#[derive(Debug, Clone, Copy)]
struct ScopeFrame {
    kind: FrameKind,
    /// Height contributed by enclosing ancestor scopes before entering this frame.
    ancestors_height: usize,
    /// Expression height accumulated in the current comma/clause segment (includes
    /// both operator chains and popped child subtrees).
    current_height: usize,
    /// Maximum height among completed sibling segments in this scope.
    max_sibling_height: usize,
    /// Operator chain count within the current segment.
    op_chain: usize,
    /// Set operations (`UNION` / `INTERSECT` / `EXCEPT`) within this scope.
    set_ops: usize,
}

impl ScopeFrame {
    const fn effective_depth(self) -> usize {
        self.ancestors_height + self.current_height + self.set_ops
    }

    const fn subtree_height(self) -> usize {
        let seg = if self.max_sibling_height > self.current_height {
            self.max_sibling_height
        } else {
            self.current_height
        };
        seg + self.set_ops
    }
}

struct Scanner<'a> {
    src: &'a str,
    pos: usize,
    line: u64,
    col: u64,
    dialect: Dialect,
    out: String,
    tokens: usize,
    total_set_ops: usize,
    has_code_token: bool,
    frames: Vec<ScopeFrame>,
    prev_into_loc: Option<Location>,
    /// Set when `:name` is to be rewritten.
    parameters: Option<Parameters>,
}

/// Scans `sql` under `dialect`, strips comments to spaces preserving positions,
/// refuses ambiguous/disallowed lexical constructs, and enforces pre-parse limits.
pub(crate) fn clean_and_limit(sql: &str, dialect: Dialect) -> Result<CleanedSql, GuardError> {
    scan(sql, dialect, None)
}

/// As [`clean_and_limit`], and turns `:name` into the placeholders of `dialect`.
/// The result has passed no check of the statement yet.
pub(crate) fn rewrite_parameters(sql: &str, dialect: Dialect) -> Result<CleanedSql, GuardError> {
    scan(sql, dialect, Some(Parameters::default()))
}

fn scan(
    sql: &str,
    dialect: Dialect,
    parameters: Option<Parameters>,
) -> Result<CleanedSql, GuardError> {
    if sql.len() > MAX_SQL_BYTES {
        return Err(GuardError::at_location(
            ErrorCode::LimitExceeded,
            Location::new(1, 1),
            format!("SQL query exceeds maximum length of {MAX_SQL_BYTES} bytes"),
        ));
    }

    let mut scanner = Scanner {
        src: sql,
        pos: 0,
        line: 1,
        col: 1,
        dialect,
        out: String::with_capacity(sql.len()),
        tokens: 0,
        total_set_ops: 0,
        has_code_token: false,
        frames: vec![ScopeFrame {
            kind: FrameKind::Root,
            ancestors_height: 0,
            current_height: 0,
            max_sibling_height: 0,
            op_chain: 0,
            set_ops: 0,
        }],
        prev_into_loc: None,
        parameters,
    };

    scanner.scan_all()?;

    let eof_loc = scanner.loc();
    Ok(CleanedSql {
        sql: scanner.out,
        has_code_token: scanner.has_code_token,
        eof_loc,
        parameters: scanner.parameters.unwrap_or_default(),
    })
}

impl<'a> Scanner<'a> {
    const fn loc(&self) -> Location {
        Location {
            line: self.line,
            column: self.col,
        }
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn peek_second(&self) -> Option<char> {
        let mut iter = self.rest().chars();
        iter.next()?;
        iter.next()
    }

    fn peek_third(&self) -> Option<char> {
        let mut iter = self.rest().chars();
        iter.next()?;
        iter.next()?;
        iter.next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn bump_emit(&mut self) -> Option<char> {
        let ch = self.bump()?;
        self.out.push(ch);
        Some(ch)
    }

    fn bump_space(&mut self) -> Option<char> {
        let ch = self.bump()?;
        self.out.push(if ch == '\n' { '\n' } else { ' ' });
        Some(ch)
    }

    fn count_token(&mut self, loc: Location, is_semicolon: bool) -> Result<(), GuardError> {
        self.tokens += 1;
        if self.tokens > MAX_TOKENS {
            return Err(GuardError::at_location(
                ErrorCode::LimitExceeded,
                loc,
                format!("SQL query exceeds maximum token count of {MAX_TOKENS}"),
            ));
        }
        if !is_semicolon {
            self.has_code_token = true;
        }
        Ok(())
    }

    fn push_frame(&mut self, kind: FrameKind, loc: Location) -> Result<(), GuardError> {
        let nesting = self.frames.len(); // includes Root, so len() == new nesting depth
        if nesting > MAX_NESTING_DEPTH {
            return Err(GuardError::at_location(
                ErrorCode::LimitExceeded,
                loc,
                format!("SQL nesting depth exceeds limit of {MAX_NESTING_DEPTH}"),
            ));
        }
        let ancestors_height = self
            .frames
            .last()
            .map_or(0, |f| f.effective_depth())
            .saturating_add(1);
        if ancestors_height > MAX_EXPR_DEPTH {
            return Err(GuardError::at_location(
                ErrorCode::LimitExceeded,
                loc,
                format!("SQL expression depth exceeds limit of {MAX_EXPR_DEPTH}"),
            ));
        }
        self.frames.push(ScopeFrame {
            kind,
            ancestors_height,
            current_height: 0,
            max_sibling_height: 0,
            op_chain: 0,
            set_ops: 0,
        });
        Ok(())
    }

    fn pop_frame(&mut self, kind: FrameKind, loc: Location) -> Result<(), GuardError> {
        if self.frames.len() > 1 && self.frames.last().is_some_and(|f| f.kind == kind) {
            let child = self.frames.pop().expect("len > 1");
            let child_height = child.subtree_height().saturating_add(1);
            if let Some(parent) = self.frames.last_mut() {
                parent.current_height = parent.current_height.max(child_height);
                if parent.effective_depth() > MAX_EXPR_DEPTH {
                    return Err(GuardError::at_location(
                        ErrorCode::LimitExceeded,
                        loc,
                        format!("SQL expression depth exceeds limit of {MAX_EXPR_DEPTH}"),
                    ));
                }
            }
        }
        Ok(())
    }

    fn record_operator(&mut self, loc: Location) -> Result<(), GuardError> {
        let Some(frame) = self.frames.last_mut() else {
            return Ok(());
        };
        frame.op_chain += 1;
        frame.current_height += 1;
        if frame.op_chain > MAX_OPERATOR_CHAIN || frame.effective_depth() > MAX_EXPR_DEPTH {
            return Err(GuardError::at_location(
                ErrorCode::LimitExceeded,
                loc,
                format!("SQL operator chain length exceeds limit of {MAX_OPERATOR_CHAIN}"),
            ));
        }
        Ok(())
    }

    fn record_set_op(&mut self, loc: Location) -> Result<(), GuardError> {
        self.total_set_ops += 1;
        if self.total_set_ops > MAX_SET_OPERATIONS {
            return Err(GuardError::at_location(
                ErrorCode::LimitExceeded,
                loc,
                format!("SQL set operation count exceeds limit of {MAX_SET_OPERATIONS}"),
            ));
        }
        if let Some(frame) = self.frames.last_mut() {
            frame.max_sibling_height = frame.max_sibling_height.max(frame.current_height);
            frame.current_height = 0;
            frame.op_chain = 0;
            frame.set_ops += 1;
            if frame.effective_depth() > MAX_EXPR_DEPTH {
                return Err(GuardError::at_location(
                    ErrorCode::LimitExceeded,
                    loc,
                    format!("SQL set operation depth exceeds limit of {MAX_EXPR_DEPTH}"),
                ));
            }
        }
        Ok(())
    }

    fn reset_chain(&mut self) {
        if let Some(frame) = self.frames.last_mut() {
            frame.max_sibling_height = frame.max_sibling_height.max(frame.current_height);
            frame.current_height = 0;
            frame.op_chain = 0;
        }
    }

    fn scan_all(&mut self) -> Result<(), GuardError> {
        while let Some(ch) = self.peek() {
            let loc = self.loc();

            if ch == '\0' {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedCharacter,
                    loc,
                    "NUL byte is not allowed in SQL",
                ));
            }

            // Allowed ASCII whitespace.
            if matches!(ch, ' ' | '\t' | '\n' | '\r') {
                self.bump_emit();
                continue;
            }

            // Single-line comment `--`
            if ch == '-' && self.peek_second() == Some('-') {
                self.scan_dash_comment(loc)?;
                continue;
            }

            // MySQL `#` single-line comment
            if ch == '#' && self.dialect == Dialect::MySql {
                self.scan_hash_comment(loc)?;
                continue;
            }

            // Block comment `/* ... */`
            if ch == '/' && self.peek_second() == Some('*') {
                self.scan_block_comment(loc)?;
                continue;
            }

            // Any non-comment token other than whitespace invalidates `INTO <next>` unless
            // handled directly inside `scan_word`.
            if !ch.is_ascii() {
                if is_non_ascii_whitespace(ch) {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedCharacter,
                        loc,
                        "non-ASCII whitespace is not allowed outside literals",
                    ));
                }
                if ch.is_control() {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedCharacter,
                        loc,
                        "control character is not allowed outside literals",
                    ));
                }
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedCharacter,
                    loc,
                    "non-ASCII character is not allowed outside literals and quoted identifiers",
                ));
            }

            if ch.is_ascii_control() {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedCharacter,
                    loc,
                    "control character is not allowed outside literals",
                ));
            }

            if self.parameters.is_some() && self.scan_parameter(loc)? {
                continue;
            }

            match ch {
                '\'' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    let reject_ambiguous_bs =
                        matches!(self.dialect, Dialect::MySql | Dialect::PostgreSql);
                    self.scan_single_quoted(loc, false, reject_ambiguous_bs)?;
                }
                '"' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.scan_double_quoted(loc)?;
                }
                ':' | '@' if self.dialect == Dialect::Sqlite => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    if self.rest().starts_with("::") {
                        return Err(GuardError::at_location(
                            ErrorCode::TokenizeError,
                            loc,
                            "'::' is not allowed in SQLite",
                        ));
                    }
                    self.bump_emit();
                    self.scan_sqlite_variable_name(loc)?;
                }
                '`' => {
                    self.prev_into_loc = None;
                    if matches!(self.dialect, Dialect::MySql | Dialect::Sqlite) {
                        self.count_token(loc, false)?;
                        self.scan_backtick_quoted(loc)?;
                    } else {
                        return Err(GuardError::at_location(
                            ErrorCode::DisallowedCharacter,
                            loc,
                            "backtick identifiers are not allowed in this dialect",
                        ));
                    }
                }
                '[' if self.dialect == Dialect::Sqlite => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.scan_sqlite_bracket_ident(loc)?;
                }
                '$' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.scan_dollar_token(loc)?;
                }
                '\\' => {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedCharacter,
                        loc,
                        "backslash is not allowed outside literals",
                    ));
                }
                '#' if self.dialect == Dialect::Sqlite => {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedCharacter,
                        loc,
                        "'#' is not allowed in SQLite",
                    ));
                }
                'a'..='z' | 'A'..='Z' | '_' => {
                    self.scan_word_or_prefixed_literal(loc)?;
                }
                '0'..='9' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.scan_number();
                }
                '(' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.bump_emit();
                    self.push_frame(FrameKind::Paren, loc)?;
                }
                ')' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.bump_emit();
                    self.pop_frame(FrameKind::Paren, loc)?;
                }
                '[' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.bump_emit();
                    self.push_frame(FrameKind::Bracket, loc)?;
                }
                ']' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.bump_emit();
                    self.pop_frame(FrameKind::Bracket, loc)?;
                }
                '{' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.bump_emit();
                    self.push_frame(FrameKind::Brace, loc)?;
                }
                '}' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.bump_emit();
                    self.pop_frame(FrameKind::Brace, loc)?;
                }
                ',' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.bump_emit();
                    self.reset_chain();
                }
                ';' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, true)?;
                    self.bump_emit();
                    self.reset_chain();
                }
                '.' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.bump_emit();
                }
                ':' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    match self.peek_second() {
                        Some(':') => {
                            self.bump_emit();
                            self.bump_emit();
                            self.record_operator(loc)?;
                        }
                        Some('=') => {
                            self.bump_emit();
                            self.bump_emit();
                            self.record_operator(loc)?;
                        }
                        _ => {
                            self.bump_emit();
                        }
                    }
                }
                // Only PostgreSQL has operators with `?`. The others read a
                // placeholder, which must not count towards the chain limit.
                '?' if self.dialect != Dialect::PostgreSql => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.bump_emit();
                    while self.peek().is_some_and(|c| c.is_ascii_digit()) {
                        self.bump_emit();
                    }
                }
                '+' | '-' | '*' | '/' | '%' | '=' | '<' | '>' | '!' | '~' | '&' | '|' | '^'
                | '#' | '?' | '@' => {
                    self.prev_into_loc = None;
                    self.count_token(loc, false)?;
                    self.scan_operator(loc)?;
                }
                _ => {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedCharacter,
                        loc,
                        format!("unexpected character '{ch}' outside literals"),
                    ));
                }
            }
        }
        Ok(())
    }

    fn scan_dash_comment(&mut self, start_loc: Location) -> Result<(), GuardError> {
        // In MySQL/MariaDB, `--` starts a comment ONLY when followed by ASCII whitespace
        // or EOF. Reject anything else after `--` (including non-ASCII whitespace or `--1`)
        // so MySQL, MariaDB, and sqlparser can never disagree.
        if self.dialect == Dialect::MySql {
            match self.peek_third() {
                None | Some(' ' | '\t' | '\n') => {}
                Some('\r') => {
                    let after_cr = self.rest().chars().nth(3);
                    if after_cr != Some('\n') {
                        return Err(GuardError::at_location(
                            ErrorCode::DisallowedComment,
                            start_loc,
                            "bare carriage return in single-line comment is not allowed",
                        ));
                    }
                }
                Some(ch) if is_non_ascii_whitespace(ch) || ch.is_control() => {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedCharacter,
                        Location::new(start_loc.line, start_loc.column + 2),
                        "disallowed whitespace or control character after '--'",
                    ));
                }
                Some(_) => {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedComment,
                        start_loc,
                        "MySQL '--' comment must be followed by ASCII whitespace",
                    ));
                }
            }
        }

        // Consume `--` as two spaces.
        self.bump_space();
        self.bump_space();
        self.finish_line_comment()
    }

    fn scan_hash_comment(&mut self, _start_loc: Location) -> Result<(), GuardError> {
        self.bump_space();
        self.finish_line_comment()
    }

    fn finish_line_comment(&mut self) -> Result<(), GuardError> {
        while let Some(ch) = self.peek() {
            let loc = self.loc();
            match ch {
                '\0' => {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedCharacter,
                        loc,
                        "NUL byte is not allowed in SQL",
                    ));
                }
                '\n' => {
                    self.bump_emit();
                    break;
                }
                '\r' => {
                    if self.peek_second() == Some('\n') {
                        self.bump_emit();
                        self.bump_emit();
                        break;
                    }
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedComment,
                        loc,
                        "bare carriage return in single-line comment is not allowed",
                    ));
                }
                _ => {
                    self.bump_space();
                }
            }
        }
        Ok(())
    }

    fn scan_block_comment(&mut self, start_loc: Location) -> Result<(), GuardError> {
        self.check_block_comment_prefix(start_loc)?;
        // Consume `/*` as two spaces.
        self.bump_space();
        self.bump_space();

        let mut depth: usize = 1;
        while depth > 0 {
            let Some(ch) = self.peek() else {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedComment,
                    start_loc,
                    "unterminated block comment",
                ));
            };
            let loc = self.loc();
            match ch {
                '\0' => {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedCharacter,
                        loc,
                        "NUL byte is not allowed in SQL",
                    ));
                }
                '\n' => {
                    self.bump_emit();
                }
                '\r' => {
                    if self.peek_second() == Some('\n') {
                        self.bump_emit();
                        self.bump_emit();
                    } else {
                        return Err(GuardError::at_location(
                            ErrorCode::DisallowedComment,
                            loc,
                            "bare carriage return in block comment is not allowed",
                        ));
                    }
                }
                '*' if self.peek_second() == Some('/') => {
                    self.bump_space();
                    self.bump_space();
                    depth -= 1;
                }
                '/' if self.peek_second() == Some('*') => {
                    self.check_block_comment_prefix(loc)?;
                    if matches!(self.dialect, Dialect::PostgreSql | Dialect::DuckDb) {
                        depth += 1;
                        if depth > MAX_NESTING_DEPTH {
                            return Err(GuardError::at_location(
                                ErrorCode::LimitExceeded,
                                loc,
                                format!(
                                    "block comment nesting exceeds limit of {MAX_NESTING_DEPTH}"
                                ),
                            ));
                        }
                        self.bump_space();
                        self.bump_space();
                    } else {
                        return Err(GuardError::at_location(
                            ErrorCode::DisallowedComment,
                            loc,
                            "nested '/*' inside block comment is not allowed in this dialect",
                        ));
                    }
                }
                _ => {
                    self.bump_space();
                }
            }
        }
        Ok(())
    }

    fn check_block_comment_prefix(&self, loc: Location) -> Result<(), GuardError> {
        let rest = self.rest();
        if rest.starts_with("/*!") {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedComment,
                loc,
                "MySQL conditional executable comments ('/*!') are not allowed",
            ));
        }
        if rest.starts_with("/*M!") || rest.starts_with("/*m!") {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedComment,
                loc,
                "MariaDB executable comments ('/*M!') are not allowed",
            ));
        }
        if rest.starts_with("/*+") {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedComment,
                loc,
                "optimizer hint comments ('/*+') are not allowed",
            ));
        }
        Ok(())
    }

    fn scan_single_quoted(
        &mut self,
        start_loc: Location,
        allow_backslash_escape: bool,
        reject_ambiguous_backslash: bool,
    ) -> Result<(), GuardError> {
        // Emit opening `'`.
        self.bump_emit();
        let mut trailing_backslashes: usize = 0;

        loop {
            let Some(ch) = self.peek() else {
                return Err(GuardError::at_location(
                    ErrorCode::TokenizeError,
                    start_loc,
                    "unterminated string literal",
                ));
            };
            let loc = self.loc();
            if ch == '\0' {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedCharacter,
                    loc,
                    "NUL byte is not allowed in SQL",
                ));
            }
            if allow_backslash_escape {
                if ch == '\\' {
                    self.bump_emit();
                    let Some(escaped) = self.peek() else {
                        return Err(GuardError::at_location(
                            ErrorCode::TokenizeError,
                            start_loc,
                            "unterminated escaped string literal",
                        ));
                    };
                    if escaped == '\0' {
                        return Err(GuardError::at_location(
                            ErrorCode::DisallowedCharacter,
                            self.loc(),
                            "NUL byte is not allowed in SQL",
                        ));
                    }
                    self.bump_emit();
                    continue;
                }
                if ch == '\'' {
                    self.bump_emit();
                    if self.peek() == Some('\'') {
                        self.bump_emit();
                        continue;
                    }
                    break;
                }
                self.bump_emit();
            } else {
                if ch == '\\' {
                    trailing_backslashes += 1;
                    self.bump_emit();
                } else if ch == '\'' {
                    if reject_ambiguous_backslash && trailing_backslashes % 2 == 1 {
                        return Err(GuardError::at_location(
                            ErrorCode::TokenizeError,
                            loc,
                            "ambiguous backslash before quote in string literal is not allowed",
                        ));
                    }
                    self.bump_emit();
                    if self.peek() == Some('\'') {
                        self.bump_emit();
                        trailing_backslashes = 0;
                        continue;
                    }
                    break;
                } else {
                    trailing_backslashes = 0;
                    self.bump_emit();
                }
            }
        }
        Ok(())
    }

    fn scan_double_quoted(&mut self, start_loc: Location) -> Result<(), GuardError> {
        let reject_ambiguous_bs = self.dialect == Dialect::MySql;
        self.bump_emit();
        let mut trailing_backslashes: usize = 0;

        loop {
            let Some(ch) = self.peek() else {
                return Err(GuardError::at_location(
                    ErrorCode::TokenizeError,
                    start_loc,
                    "unterminated double-quoted identifier or string",
                ));
            };
            let loc = self.loc();
            if ch == '\0' {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedCharacter,
                    loc,
                    "NUL byte is not allowed in SQL",
                ));
            }
            if ch == '\\' {
                trailing_backslashes += 1;
                self.bump_emit();
            } else if ch == '"' {
                if reject_ambiguous_bs && trailing_backslashes % 2 == 1 {
                    return Err(GuardError::at_location(
                        ErrorCode::TokenizeError,
                        loc,
                        "ambiguous backslash before double quote is not allowed",
                    ));
                }
                self.bump_emit();
                if self.peek() == Some('"') {
                    self.bump_emit();
                    trailing_backslashes = 0;
                    continue;
                }
                break;
            } else {
                trailing_backslashes = 0;
                self.bump_emit();
            }
        }
        Ok(())
    }

    fn scan_backtick_quoted(&mut self, start_loc: Location) -> Result<(), GuardError> {
        self.bump_emit();
        loop {
            let Some(ch) = self.peek() else {
                return Err(GuardError::at_location(
                    ErrorCode::TokenizeError,
                    start_loc,
                    "unterminated backtick-quoted identifier",
                ));
            };
            let loc = self.loc();
            if ch == '\0' {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedCharacter,
                    loc,
                    "NUL byte is not allowed in SQL",
                ));
            }
            self.bump_emit();
            if ch == '`' {
                if self.peek() == Some('`') {
                    self.bump_emit();
                    continue;
                }
                break;
            }
        }
        Ok(())
    }

    fn scan_sqlite_bracket_ident(&mut self, start_loc: Location) -> Result<(), GuardError> {
        self.bump_emit();
        loop {
            let Some(ch) = self.peek() else {
                return Err(GuardError::at_location(
                    ErrorCode::TokenizeError,
                    start_loc,
                    "unterminated bracket-quoted identifier",
                ));
            };
            let loc = self.loc();
            if ch == '\0' {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedCharacter,
                    loc,
                    "NUL byte is not allowed in SQL",
                ));
            }
            self.bump_emit();
            if ch == ']' {
                break;
            }
        }
        Ok(())
    }

    fn scan_dollar_token(&mut self, start_loc: Location) -> Result<(), GuardError> {
        match self.dialect {
            Dialect::MySql => Err(GuardError::at_location(
                ErrorCode::TokenizeError,
                start_loc,
                "dollar-prefixed tokens are not allowed in MySQL",
            )),
            Dialect::Sqlite => {
                self.bump_emit(); // `$`
                if !self.scan_sqlite_variable_name(start_loc)? {
                    return Err(GuardError::at_location(
                        ErrorCode::TokenizeError,
                        start_loc,
                        "invalid '$' token in SQLite",
                    ));
                }
                Ok(())
            }
            Dialect::PostgreSql | Dialect::DuckDb => {
                self.bump_emit(); // opening `$`
                match self.peek() {
                    Some('$') => {
                        // `$$ ... $$`
                        self.bump_emit();
                        self.scan_dollar_quoted_body(start_loc, "$$")
                    }
                    Some(ch) if ch.is_ascii_digit() => {
                        // Positional parameter `$1`, `$2`, ...
                        while let Some(d) = self.peek() {
                            if d.is_ascii_digit() {
                                self.bump_emit();
                            } else {
                                break;
                            }
                        }
                        if self.peek() == Some('$') {
                            return Err(GuardError::at_location(
                                ErrorCode::TokenizeError,
                                start_loc,
                                "dollar-quote tag cannot start with a digit",
                            ));
                        }
                        Ok(())
                    }
                    Some(ch) if ch.is_ascii_alphabetic() || ch == '_' => {
                        let mut tag = String::from("$");
                        while let Some(c) = self.peek() {
                            if c.is_ascii_alphanumeric() || c == '_' {
                                tag.push(c);
                                self.bump_emit();
                            } else {
                                break;
                            }
                        }
                        if self.peek() == Some('$') {
                            tag.push('$');
                            self.bump_emit();
                            self.scan_dollar_quoted_body(start_loc, &tag)
                        } else if self.dialect == Dialect::DuckDb {
                            // DuckDB supports `$name` named bind parameters.
                            Ok(())
                        } else {
                            Err(GuardError::at_location(
                                ErrorCode::TokenizeError,
                                start_loc,
                                "unterminated dollar-quote tag or invalid '$' token",
                            ))
                        }
                    }
                    _ => Err(GuardError::at_location(
                        ErrorCode::TokenizeError,
                        start_loc,
                        "unexpected '$' token",
                    )),
                }
            }
        }
    }

    /// Consumes the name after `$`, `:` or `@` and reports whether there was one.
    fn scan_sqlite_variable_name(&mut self, start_loc: Location) -> Result<bool, GuardError> {
        let mut has_name = false;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            has_name = true;
            self.bump_emit();
        }
        // `$` also continues the name, so `:a$(` and `$a$b$` are one variable.
        if self.peek() == Some('$') {
            return Err(GuardError::at_location(
                ErrorCode::TokenizeError,
                start_loc,
                "dollar-quoted strings and '$' in parameter names are not allowed in SQLite",
            ));
        }
        if has_name && self.peek() == Some('(') {
            return Err(GuardError::at_location(
                ErrorCode::TokenizeError,
                start_loc,
                "'(' directly after a SQLite parameter name is not allowed",
            ));
        }
        Ok(has_name)
    }

    fn scan_dollar_quoted_body(
        &mut self,
        start_loc: Location,
        end_delim: &str,
    ) -> Result<(), GuardError> {
        while !self.rest().is_empty() {
            if self.rest().starts_with(end_delim) {
                for _ in end_delim.chars() {
                    self.bump_emit();
                }
                return Ok(());
            }
            let loc = self.loc();
            let ch = self.bump_emit().expect("rest is non-empty");
            if ch == '\0' {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedCharacter,
                    loc,
                    "NUL byte is not allowed in SQL",
                ));
            }
        }
        Err(GuardError::at_location(
            ErrorCode::TokenizeError,
            start_loc,
            "unterminated dollar-quoted string",
        ))
    }

    fn scan_word_or_prefixed_literal(&mut self, start_loc: Location) -> Result<(), GuardError> {
        let ch = self.peek().expect("word start");

        // Refuse Unicode-escaped identifiers and strings `U&"..."` and `U&'...'` everywhere.
        if matches!(ch, 'u' | 'U')
            && self.peek_second() == Some('&')
            && matches!(self.peek_third(), Some('"' | '\''))
        {
            return Err(GuardError::at_location(
                ErrorCode::TokenizeError,
                start_loc,
                "Unicode-escaped literals and identifiers ('U&') are not allowed",
            ));
        }

        // `E'...'` / `e'...'` escaped string literals: supported ONLY in PostgreSQL because
        // `sqlparser`'s `DuckDbDialect` does not treat `E'...'` as backslash-escaped.
        if matches!(ch, 'e' | 'E') && self.peek_second() == Some('\'') {
            self.prev_into_loc = None;
            if self.dialect != Dialect::PostgreSql {
                return Err(GuardError::at_location(
                    ErrorCode::TokenizeError,
                    start_loc,
                    "E'...' escaped string literals are only supported in PostgreSQL",
                ));
            }
            self.count_token(start_loc, false)?;
            self.bump_emit();
            return self.scan_single_quoted(start_loc, true, false);
        }

        // `X'...'` / `x'...'` hex string literals: require strictly ASCII hex digits so
        // `sqlparser`'s backslash-escape handling on `X'...'` can never diverge from any DB.
        if matches!(ch, 'x' | 'X') && self.peek_second() == Some('\'') {
            self.prev_into_loc = None;
            self.count_token(start_loc, false)?;
            self.bump_emit();
            return self.scan_restricted_single_quoted(
                start_loc,
                |c| c.is_ascii_hexdigit(),
                "hex string literal may contain only ASCII hex digits",
            );
        }

        // `B'...'` / `b'...'` bit string literals (and refuse `B"..."`).
        if matches!(ch, 'b' | 'B') && matches!(self.peek_second(), Some('\'' | '"')) {
            self.prev_into_loc = None;
            if self.peek_second() == Some('"') {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    start_loc,
                    "double-quoted byte string literal is not allowed",
                ));
            }
            self.count_token(start_loc, false)?;
            self.bump_emit();
            return self.scan_restricted_single_quoted(
                start_loc,
                |c| matches!(c, '0' | '1'),
                "bit string literal may contain only '0' and '1'",
            );
        }

        // `N'...'` / `n'...'` national string literals.
        if matches!(ch, 'n' | 'N') && self.peek_second() == Some('\'') {
            self.prev_into_loc = None;
            self.count_token(start_loc, false)?;
            self.bump_emit();
            let reject_ambiguous_bs = matches!(self.dialect, Dialect::MySql | Dialect::PostgreSql);
            return self.scan_single_quoted(start_loc, false, reject_ambiguous_bs);
        }

        self.count_token(start_loc, false)?;
        let word_start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
                self.bump_emit();
            } else {
                break;
            }
        }
        let word = &self.src[word_start..self.pos];

        // Detect `INTO OUTFILE` / `INTO DUMPFILE` explicitly even when `sqlparser` does not
        // parse the MySQL clause yet.
        if let Some(into_loc) = self.prev_into_loc.take()
            && (word.eq_ignore_ascii_case("OUTFILE") || word.eq_ignore_ascii_case("DUMPFILE"))
        {
            return Err(GuardError::at_location(
                ErrorCode::IntoOutfile,
                into_loc,
                "INTO OUTFILE / INTO DUMPFILE is not allowed",
            ));
        }
        if word.eq_ignore_ascii_case("INTO") {
            self.prev_into_loc = Some(start_loc);
        }

        self.update_keyword_scope(word, start_loc)
    }

    fn scan_restricted_single_quoted(
        &mut self,
        start_loc: Location,
        allowed: fn(char) -> bool,
        err_msg: &'static str,
    ) -> Result<(), GuardError> {
        self.bump_emit(); // opening `'`
        loop {
            let Some(ch) = self.peek() else {
                return Err(GuardError::at_location(
                    ErrorCode::TokenizeError,
                    start_loc,
                    "unterminated string literal",
                ));
            };
            let loc = self.loc();
            if ch == '\'' {
                self.bump_emit();
                break;
            }
            if !allowed(ch) {
                return Err(GuardError::at_location(
                    ErrorCode::TokenizeError,
                    loc,
                    err_msg,
                ));
            }
            self.bump_emit();
        }
        Ok(())
    }

    fn update_keyword_scope(&mut self, word: &str, loc: Location) -> Result<(), GuardError> {
        if word.eq_ignore_ascii_case("CASE") {
            return self.push_frame(FrameKind::Case, loc);
        }
        if word.eq_ignore_ascii_case("END") {
            return self.pop_frame(FrameKind::Case, loc);
        }
        if word.eq_ignore_ascii_case("UNION")
            || word.eq_ignore_ascii_case("INTERSECT")
            || word.eq_ignore_ascii_case("EXCEPT")
            || word.eq_ignore_ascii_case("MINUS")
        {
            return self.record_set_op(loc);
        }
        if word.eq_ignore_ascii_case("AND")
            || word.eq_ignore_ascii_case("OR")
            || word.eq_ignore_ascii_case("XOR")
            || word.eq_ignore_ascii_case("NOT")
            || word.eq_ignore_ascii_case("LIKE")
            || word.eq_ignore_ascii_case("ILIKE")
            || word.eq_ignore_ascii_case("SIMILAR")
            || word.eq_ignore_ascii_case("REGEXP")
            || word.eq_ignore_ascii_case("RLIKE")
            || word.eq_ignore_ascii_case("GLOB")
            || word.eq_ignore_ascii_case("MATCH")
            || word.eq_ignore_ascii_case("IN")
            || word.eq_ignore_ascii_case("BETWEEN")
            || word.eq_ignore_ascii_case("IS")
            || word.eq_ignore_ascii_case("COLLATE")
            || word.eq_ignore_ascii_case("AT")
            || word.eq_ignore_ascii_case("DIV")
            || word.eq_ignore_ascii_case("MOD")
            || word.eq_ignore_ascii_case("OVERLAPS")
            || word.eq_ignore_ascii_case("MEMBER")
        {
            return self.record_operator(loc);
        }
        if word.eq_ignore_ascii_case("SELECT")
            || word.eq_ignore_ascii_case("FROM")
            || word.eq_ignore_ascii_case("WHERE")
            || word.eq_ignore_ascii_case("GROUP")
            || word.eq_ignore_ascii_case("HAVING")
            || word.eq_ignore_ascii_case("ORDER")
            || word.eq_ignore_ascii_case("LIMIT")
            || word.eq_ignore_ascii_case("OFFSET")
            || word.eq_ignore_ascii_case("FETCH")
            || word.eq_ignore_ascii_case("WINDOW")
            || word.eq_ignore_ascii_case("QUALIFY")
            || word.eq_ignore_ascii_case("JOIN")
            || word.eq_ignore_ascii_case("ON")
            || word.eq_ignore_ascii_case("USING")
            || word.eq_ignore_ascii_case("VALUES")
            || word.eq_ignore_ascii_case("WITH")
            || word.eq_ignore_ascii_case("WHEN")
            || word.eq_ignore_ascii_case("THEN")
            || word.eq_ignore_ascii_case("ELSE")
        {
            self.reset_chain();
        }
        Ok(())
    }

    fn scan_number(&mut self) {
        // Consume leading digits / hex `0x...` / underscores.
        if self.peek() == Some('0') && matches!(self.peek_second(), Some('x' | 'X' | 'b' | 'B')) {
            self.bump_emit();
            self.bump_emit();
            while let Some(c) = self.peek() {
                if c.is_ascii_hexdigit() || c == '_' {
                    self.bump_emit();
                } else {
                    break;
                }
            }
            return;
        }
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == '_' {
                self.bump_emit();
            } else {
                break;
            }
        }
        if self.peek() == Some('.') && self.peek_second().is_some_and(|c| c.is_ascii_digit()) {
            self.bump_emit();
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() || c == '_' {
                    self.bump_emit();
                } else {
                    break;
                }
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            let mut look = self.rest().chars();
            look.next();
            let mut has_sign = false;
            let next_after_e = look.next();
            let digit_ch = if matches!(next_after_e, Some('+' | '-')) {
                has_sign = true;
                look.next()
            } else {
                next_after_e
            };
            if digit_ch.is_some_and(|c| c.is_ascii_digit()) {
                self.bump_emit(); // e/E
                if has_sign {
                    self.bump_emit(); // +/-
                }
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() || c == '_' {
                        self.bump_emit();
                    } else {
                        break;
                    }
                }
            }
        }
    }

    fn scan_operator(&mut self, loc: Location) -> Result<(), GuardError> {
        let rest = self.rest();
        let multi_len = if rest.starts_with("->>")
            || rest.starts_with("#>>")
            || rest.starts_with("<=>")
            || rest.starts_with("!~*")
        {
            3
        } else if rest.starts_with("||")
            || rest.starts_with("->")
            || rest.starts_with("#>")
            || rest.starts_with("#-")
            || rest.starts_with("<>")
            || rest.starts_with("!=")
            || rest.starts_with("<=")
            || rest.starts_with(">=")
            || rest.starts_with("<<")
            || rest.starts_with(">>")
            || rest.starts_with("!~")
            || rest.starts_with("~*")
            || rest.starts_with("@>")
            || rest.starts_with("<@")
            || rest.starts_with("@@")
            || rest.starts_with("@?")
            || rest.starts_with("?|")
            || rest.starts_with("?&")
            || rest.starts_with("//")
        {
            2
        } else {
            1
        };
        // A comment starts wherever `--` or `/*` does, even inside `#-` or `//`.
        // SQLite has no operator with `@`, which starts a parameter there, and
        // only PostgreSQL has `?` in an operator: DuckDB reads `@?` as `@ ?`.
        let len = (1..multi_len)
            .find(|&i| {
                let tail = &rest[i..];
                tail.starts_with("--")
                    || tail.starts_with("/*")
                    || (self.dialect == Dialect::Sqlite && tail.starts_with('@'))
                    || (self.dialect != Dialect::PostgreSql && tail.starts_with('?'))
            })
            .unwrap_or(multi_len);
        for _ in 0..len {
            self.bump_emit();
        }
        self.record_operator(loc)
    }
}

fn is_non_ascii_whitespace(ch: char) -> bool {
    !ch.is_ascii()
        && (ch.is_whitespace()
            || matches!(
                ch,
                '\u{0085}' | '\u{00A0}' | '\u{1680}' | '\u{180E}' | '\u{2000}'
                    ..='\u{200D}'
                        | '\u{2028}'
                        | '\u{2029}'
                        | '\u{202F}'
                        | '\u{205F}'
                        | '\u{2060}'
                        | '\u{3000}'
                        | '\u{FEFF}'
            ))
}
