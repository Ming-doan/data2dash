use sqlparser::dialect::{
    Dialect as SqlParserDialect, DuckDbDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect,
};

/// SQL dialect supported by `sqlguard`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dialect {
    /// PostgreSQL dialect.
    PostgreSql,
    /// MySQL / MariaDB dialect.
    MySql,
    /// SQLite dialect.
    Sqlite,
    /// DuckDB dialect.
    DuckDb,
}

impl Dialect {
    /// Returns a stable lowercase identifier for the dialect.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PostgreSql => "postgresql",
            Self::MySql => "mysql",
            Self::Sqlite => "sqlite",
            Self::DuckDb => "duckdb",
        }
    }
}

pub(crate) fn with_parser_dialect<T>(
    dialect: Dialect,
    f: impl FnOnce(&dyn SqlParserDialect) -> T,
) -> T {
    match dialect {
        Dialect::PostgreSql => f(&PostgreSqlDialect {}),
        Dialect::MySql => f(&MySqlDialect {}),
        Dialect::Sqlite => f(&SQLiteDialect {}),
        Dialect::DuckDb => f(&DuckDbDialect {}),
    }
}
