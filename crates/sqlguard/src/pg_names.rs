//! PostgreSQL reads `a.b` as `b(a)` when `a` has no column `b`.
//!
//! So a built-in function outside the allow-list is refused as the last part of
//! any qualified name, however the qualifier resolves. A scope mistake cannot
//! let one through. A table function can also yield a bare value, which user
//! functions accept, so its name only reaches its own columns.

use std::collections::HashSet;

use sqlparser::ast::{Ident, TableAlias};
use sqlparser::tokenizer::Location;

use crate::error::{ErrorCode, GuardError};
use crate::functions::{
    PG_TSVECTOR_COLUMNS as TSVECTOR_COLUMNS, is_pg_unsafe_field_name, pg_table_function_columns,
};

/// PostgreSQL cuts longer identifiers, so two different texts name one thing.
const MAX_IDENTIFIER_BYTES: usize = 63;

/// The table functions visible to the expression being checked.
#[derive(Debug, Default)]
pub(crate) struct PgNames {
    /// Qualifier and readable columns, innermost last.
    table_functions: Vec<(String, HashSet<String>)>,
    /// Set where PostgreSQL resolves qualifiers against a `FROM` not seen here.
    unresolvable: bool,
}

impl PgNames {
    /// Marks the current scope; [`Self::leave`] drops what was bound after it.
    pub(crate) fn enter(&self) -> usize {
        self.table_functions.len()
    }

    pub(crate) fn leave(&mut self, mark: usize) {
        self.table_functions.truncate(mark);
    }

    /// Refuses every qualified name until reset to the returned value.
    pub(crate) fn set_unresolvable(&mut self, unresolvable: bool) -> bool {
        std::mem::replace(&mut self.unresolvable, unresolvable)
    }

    pub(crate) fn bind_table_function(
        &mut self,
        function: &str,
        alias: Option<&TableAlias>,
        with_ordinality: bool,
        tsvector: bool,
        location: Location,
    ) -> Result<(), GuardError> {
        let declared: Vec<&Ident> = alias
            .map(|a| a.columns.iter().map(|c| &c.name).collect())
            .unwrap_or_default();
        for ident in alias.map(|a| &a.name).into_iter().chain(declared.clone()) {
            check_length(ident, location)?;
        }
        let qualifier = alias.map_or_else(|| function.to_string(), |a| fold(&a.name));

        let mut columns: HashSet<String> = if declared.is_empty() {
            match pg_table_function_columns(function, &qualifier, tsvector) {
                Some(columns) => columns,
                // A composite row: only the built-in rule applies.
                None => return Ok(()),
            }
        } else {
            declared.into_iter().map(fold).collect()
        };
        if with_ordinality {
            columns.insert("ordinality".to_string());
        }
        self.table_functions.push((qualifier, columns));
        Ok(())
    }

    /// Checks `qualifier.name`, `schema.table.name` and longer forms.
    pub(crate) fn check(&self, idents: &[Ident], location: Location) -> Result<(), GuardError> {
        let [.., qualifier, last] = idents else {
            return Ok(());
        };
        let location = if last.span.start.line > 0 {
            last.span.start
        } else {
            location
        };
        for ident in idents {
            check_length(ident, location)?;
        }
        let refuse = |why: &str| {
            Err(GuardError::at_location(
                ErrorCode::DisallowedFunction,
                location,
                format!("'{}' {why}", last.value),
            ))
        };

        let name = fold(last);
        if self.unresolvable {
            return refuse("cannot be a qualified name here");
        }
        if is_pg_unsafe_field_name(&name) {
            return refuse("is a function that is not allowed, also as a qualified name");
        }
        if idents.len() == 2 {
            let qualifier = fold(qualifier);
            // Every binding counts: a wrong choice of scope must not widen access.
            let foreign = self
                .table_functions
                .iter()
                .find(|(bound, columns)| *bound == qualifier && !columns.contains(&name));
            if let Some((_, columns)) = foreign {
                return refuse(&not_a_column(&name, columns));
            }
        }
        Ok(())
    }
}

/// Says which names work, so that the query can be written again.
fn not_a_column(name: &str, columns: &HashSet<String>) -> String {
    let mut columns: Vec<&str> = columns.iter().map(String::as_str).collect();
    columns.sort_unstable();
    let way_out = if TSVECTOR_COLUMNS.contains(&name) {
        "unnest has it only for a tsvector: add ::tsvector to the argument of unnest"
    } else {
        "A column list in the alias must name every column that is used, as in AS t(key, value)"
    };
    format!(
        "is not a column of the table function, so it would be a call. Its columns here: {}. {way_out}",
        columns.join(", ")
    )
}

/// Unquoted names fold to lowercase in PostgreSQL; quoted names keep their case.
pub(crate) fn fold(ident: &Ident) -> String {
    if ident.quote_style.is_some() {
        ident.value.clone()
    } else {
        ident.value.to_ascii_lowercase()
    }
}

fn check_length(ident: &Ident, location: Location) -> Result<(), GuardError> {
    if ident.value.len() > MAX_IDENTIFIER_BYTES {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            location,
            format!("identifier is longer than {MAX_IDENTIFIER_BYTES} bytes"),
        ));
    }
    Ok(())
}
