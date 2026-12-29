//! Limits and rules for a discovered catalog. The runner holds them while it sends, and the
//! server checks them again, because anybody can run a changed runner.

use std::collections::HashSet;

use crate::sources::{ConnectorErrorCode, DiscoveredForeignKey, DiscoveredTable};

/// One table as a line of JSON.
pub const MAX_CATALOG_RECORD_BYTES: usize = 4 * 1024 * 1024;
/// All lines of one discovery.
pub const MAX_CATALOG_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_CATALOG_TABLES: usize = 20_000;
pub const MAX_CATALOG_COLUMNS: usize = 500_000;
pub const MAX_CATALOG_FOREIGN_KEYS: usize = 100_000;
/// One name of a database, schema, table, column or foreign key. Two of them fit in one entry of a
/// PostgreSQL index.
pub const MAX_CATALOG_NAME_BYTES: usize = 1_024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CatalogError {
    #[error("the catalog is too large")]
    TooLarge,
    #[error("the catalog is not valid: {0}")]
    Invalid(&'static str),
}

impl CatalogError {
    #[must_use]
    pub const fn code(self) -> ConnectorErrorCode {
        match self {
            Self::TooLarge => ConnectorErrorCode::CatalogTooLarge,
            Self::Invalid(_) => ConnectorErrorCode::InvalidCatalog,
        }
    }
}

/// Checks the tables of one discovery, one after the other.
#[derive(Default)]
pub struct CatalogCheck {
    tables: HashSet<(String, String, String)>,
    columns: usize,
    foreign_keys: usize,
}

impl CatalogCheck {
    pub fn add(&mut self, table: &DiscoveredTable) -> Result<(), CatalogError> {
        self.columns += table.columns.len();
        self.foreign_keys += table.foreign_keys.len();
        if self.tables.len() >= MAX_CATALOG_TABLES
            || self.columns > MAX_CATALOG_COLUMNS
            || self.foreign_keys > MAX_CATALOG_FOREIGN_KEYS
        {
            return Err(CatalogError::TooLarge);
        }

        check_optional_name(&table.database_name)?;
        check_optional_name(&table.schema_name)?;
        check_name(&table.name)?;
        check_text(table.comment.as_deref())?;
        check_columns(table)?;
        check_foreign_keys(table)?;

        let key = (
            table.database_name.clone(),
            table.schema_name.clone(),
            table.name.clone(),
        );
        if !self.tables.insert(key) {
            return Err(CatalogError::Invalid("two tables have the same name"));
        }
        Ok(())
    }
}

fn check_columns(table: &DiscoveredTable) -> Result<(), CatalogError> {
    let mut names = HashSet::with_capacity(table.columns.len());
    for column in &table.columns {
        check_name(&column.name)?;
        check_text(Some(&column.data_type))?;
        check_text(column.comment.as_deref())?;
        if !names.insert(&column.name) {
            return Err(CatalogError::Invalid(
                "two columns of a table have the same name",
            ));
        }
    }
    Ok(())
}

fn check_foreign_keys(table: &DiscoveredTable) -> Result<(), CatalogError> {
    let mut names = HashSet::with_capacity(table.foreign_keys.len());
    for key in &table.foreign_keys {
        check_name(&key.constraint_name)?;
        check_optional_name(&key.to_database)?;
        check_optional_name(&key.to_schema)?;
        check_name(&key.to_table)?;
        check_key_columns(key, table.columns.len())?;
        if !names.insert(&key.constraint_name) {
            return Err(CatalogError::Invalid(
                "two foreign keys of a table have the same name",
            ));
        }
    }
    Ok(())
}

fn check_key_columns(key: &DiscoveredForeignKey, columns: usize) -> Result<(), CatalogError> {
    let from = key.from_columns.len();
    if from == 0 || from > columns || key.to_columns.len() != from {
        return Err(CatalogError::Invalid(
            "the columns of a foreign key do not match",
        ));
    }
    key.from_columns
        .iter()
        .chain(&key.to_columns)
        .try_for_each(|name| check_name(name))
}

fn check_name(name: &str) -> Result<(), CatalogError> {
    if name.is_empty() {
        return Err(CatalogError::Invalid("a name is empty"));
    }
    check_optional_name(name)
}

fn check_optional_name(name: &str) -> Result<(), CatalogError> {
    if name.len() > MAX_CATALOG_NAME_BYTES {
        return Err(CatalogError::Invalid("a name is too long"));
    }
    check_text(Some(name))
}

/// PostgreSQL cannot store the character NUL.
fn check_text(text: Option<&str>) -> Result<(), CatalogError> {
    if text.is_some_and(|text| text.contains('\0')) {
        return Err(CatalogError::Invalid("a text contains the character NUL"));
    }
    Ok(())
}
