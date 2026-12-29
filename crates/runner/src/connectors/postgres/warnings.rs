//! PostgreSQL privilege and ownership checks used by connection tests and discovery.

use data2dash_protocol::sources::{SourceWarning, WarningCode, WarningSeverity};
use tokio_postgres::Transaction;

use super::tls::map_driver_error;
use crate::connectors::ConnectorError;

const SUPERUSER_QUERY: &str = "
SELECT EXISTS (
    SELECT 1
    FROM pg_roles
    WHERE rolsuper
      AND (rolname = current_user OR pg_has_role(current_user, oid, 'MEMBER'))
)
";

const WRITE_RIGHTS_QUERY: &str = "
WITH member_roles AS (
    SELECT oid
    FROM pg_roles
    WHERE rolname = current_user OR pg_has_role(current_user, oid, 'MEMBER')
),
user_schemas AS (
    SELECT oid
    FROM pg_namespace
    WHERE nspname NOT IN ('pg_catalog', 'information_schema')
      AND nspname NOT LIKE 'pg_toast%'
      AND nspname NOT LIKE 'pg_temp%'
)
SELECT (
    EXISTS (
        SELECT 1
        FROM pg_class c
        JOIN user_schemas n ON n.oid = c.relnamespace
        CROSS JOIN member_roles r
        WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f')
          AND (
              has_table_privilege(r.oid, c.oid, 'INSERT, UPDATE, DELETE, TRUNCATE')
              OR has_any_column_privilege(r.oid, c.oid, 'INSERT, UPDATE')
          )
    )
    OR EXISTS (
        SELECT 1
        FROM pg_class c
        JOIN user_schemas n ON n.oid = c.relnamespace
        CROSS JOIN member_roles r
        WHERE c.relkind = 'S'
          AND has_sequence_privilege(r.oid, c.oid, 'USAGE, UPDATE')
    )
    OR EXISTS (
        SELECT 1
        FROM user_schemas n
        CROSS JOIN member_roles r
        WHERE has_schema_privilege(r.oid, n.oid, 'CREATE')
    )
    OR EXISTS (
        SELECT 1
        FROM member_roles r
        WHERE has_database_privilege(r.oid, current_database(), 'CREATE')
    )
    OR EXISTS (
        SELECT 1
        FROM pg_default_acl d
        CROSS JOIN LATERAL aclexplode(d.defaclacl) AS acl
        WHERE d.defaclobjtype IN ('r', 'S')
          AND (d.defaclnamespace = 0 OR d.defaclnamespace IN (SELECT oid FROM user_schemas))
          AND (acl.grantee = 0 OR acl.grantee IN (SELECT oid FROM member_roles))
          AND (
              (d.defaclobjtype = 'r' AND acl.privilege_type IN ('INSERT', 'UPDATE', 'DELETE', 'TRUNCATE', 'ALL'))
              OR (d.defaclobjtype = 'S' AND acl.privilege_type IN ('USAGE', 'UPDATE', 'ALL'))
          )
    )
)
";

const TABLE_OWNER_QUERY: &str = "
WITH member_roles AS (
    SELECT oid
    FROM pg_roles
    WHERE rolname = current_user OR pg_has_role(current_user, oid, 'MEMBER')
)
SELECT EXISTS (
    SELECT 1
    FROM pg_class c
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema')
      AND n.nspname NOT LIKE 'pg_toast%'
      AND n.nspname NOT LIKE 'pg_temp%'
      AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
      AND c.relowner IN (SELECT oid FROM member_roles)
)
";

/// Checks for superuser privileges, write rights (direct, via role membership, via `PUBLIC`, or
/// via `ALTER DEFAULT PRIVILEGES`), and table ownership.
pub async fn collect_warnings(tx: &Transaction<'_>) -> Result<Vec<SourceWarning>, ConnectorError> {
    let mut warnings = Vec::new();

    let is_superuser: bool = tx
        .query_one(SUPERUSER_QUERY, &[])
        .await
        .map_err(|err| map_driver_error(&err))?
        .get(0);
    if is_superuser {
        warnings.push(SourceWarning {
            code: WarningCode::Superuser,
            severity: WarningSeverity::Critical,
            message_key: "warnings.superuser".to_owned(),
            details: None,
        });
    }

    let has_write_rights: bool = tx
        .query_one(WRITE_RIGHTS_QUERY, &[])
        .await
        .map_err(|err| map_driver_error(&err))?
        .get(0);
    if has_write_rights {
        warnings.push(SourceWarning {
            code: WarningCode::WriteRights,
            severity: WarningSeverity::Warning,
            message_key: "warnings.write_rights".to_owned(),
            details: None,
        });
    }

    let owns_tables: bool = tx
        .query_one(TABLE_OWNER_QUERY, &[])
        .await
        .map_err(|err| map_driver_error(&err))?
        .get(0);
    if owns_tables {
        warnings.push(SourceWarning {
            code: WarningCode::TableOwner,
            severity: WarningSeverity::Warning,
            message_key: "warnings.table_owner".to_owned(),
            details: None,
        });
    }

    Ok(warnings)
}
