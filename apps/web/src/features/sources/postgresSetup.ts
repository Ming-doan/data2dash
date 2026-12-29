/**
 * SQL snippet shown in the Add a Source form (#23) to create a PostgreSQL role with only `SELECT`
 * rights.
 *
 * Note: `REVOKE CREATE ON SCHEMA public FROM PUBLIC` is needed on PostgreSQL 14 and earlier so the
 * read-only role does not inherit `CREATE` in `public` from `PUBLIC`; it also affects other
 * non-owner roles on PostgreSQL 14 (already the default on PostgreSQL 15+).
 */
export const POSTGRES_READ_ONLY_ROLE_SQL = [
  '-- Note: on PostgreSQL 14, revoking CREATE from PUBLIC also affects other non-owner roles.',
  "CREATE ROLE data2dash_reader WITH LOGIN PASSWORD 'change-me';",
  'REVOKE CREATE ON SCHEMA public FROM PUBLIC;',
  'GRANT CONNECT ON DATABASE your_database TO data2dash_reader;',
  'GRANT USAGE ON SCHEMA public TO data2dash_reader;',
  'GRANT SELECT ON ALL TABLES IN SCHEMA public TO data2dash_reader;',
  'ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT ON TABLES TO data2dash_reader;',
].join('\n')
