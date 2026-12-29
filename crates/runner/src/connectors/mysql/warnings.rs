use std::collections::{BTreeSet, HashSet};

use data2dash_protocol::sources::{SourceWarning, WarningCode, WarningSeverity};
use mysql_async::{Conn, prelude::Queryable};
use serde_json::json;

use super::session::{ServerKind, map_driver_error};
use crate::connectors::ConnectorError;

const SYSTEM_SCHEMAS: [&str; 4] = ["information_schema", "mysql", "performance_schema", "sys"];

#[derive(Default)]
pub struct PrivilegeFindings {
    pub write_privileges: BTreeSet<String>,
    pub superuser_privileges: BTreeSet<String>,
    pub role_names: BTreeSet<String>,
}

pub async fn collect_warnings(
    conn: &mut Conn,
    kind: ServerKind,
    target_db: Option<&str>,
    mut warnings: Vec<SourceWarning>,
) -> Result<Vec<SourceWarning>, ConnectorError> {
    let mut findings = PrivilegeFindings::default();

    let base_grants: Vec<String> = conn
        .query("SHOW GRANTS FOR CURRENT_USER()")
        .await
        .map_err(|e| map_driver_error(e, false))?;
    for line in &base_grants {
        inspect_grant_line(line, target_db, None, &mut findings);
    }

    match kind {
        ServerKind::MySql => collect_mysql_role_grants(conn, target_db, &mut findings).await?,
        ServerKind::MariaDb => collect_mariadb_role_grants(conn, target_db, &mut findings).await?,
    }

    collect_info_schema_grants(conn, target_db, &mut findings).await;

    if !findings.superuser_privileges.is_empty() {
        let privs: Vec<String> = findings.superuser_privileges.iter().cloned().collect();
        let roles: Vec<String> = findings.role_names.iter().cloned().collect();
        warnings.push(SourceWarning {
            code: WarningCode::Superuser,
            severity: WarningSeverity::Warning,
            message_key: "warnings.superuser".to_owned(),
            details: Some(json!({ "privileges": privs, "roles": roles })),
        });
    }

    if !findings.write_privileges.is_empty() {
        let privs: Vec<String> = findings.write_privileges.iter().cloned().collect();
        let roles: Vec<String> = findings.role_names.iter().cloned().collect();
        warnings.push(SourceWarning {
            code: WarningCode::WriteRights,
            severity: WarningSeverity::Warning,
            message_key: "warnings.write_rights".to_owned(),
            details: Some(json!({ "privileges": privs, "roles": roles })),
        });
    }

    Ok(warnings)
}

async fn collect_mysql_role_grants(
    conn: &mut Conn,
    target_db: Option<&str>,
    findings: &mut PrivilegeFindings,
) -> Result<(), ConnectorError> {
    let roles_res: Result<Vec<(String, String)>, _> = conn
        .query("SELECT ROLE_NAME, ROLE_HOST FROM information_schema.APPLICABLE_ROLES")
        .await;
    let Ok(roles) = roles_res else {
        return Ok(());
    };

    for (role_name, role_host) in roles {
        if role_name.is_empty() {
            continue;
        }
        let quoted_role = format!(
            "{}@{}",
            quote_single_literal(&role_name),
            quote_single_literal(&role_host)
        );
        let sql = format!("SHOW GRANTS FOR CURRENT_USER() USING {quoted_role}");
        if let Ok(lines) = conn.query::<String, _>(sql).await {
            for line in &lines {
                inspect_grant_line(line, target_db, Some(&role_name), findings);
            }
        }
    }
    Ok(())
}

async fn collect_mariadb_role_grants(
    conn: &mut Conn,
    target_db: Option<&str>,
    findings: &mut PrivilegeFindings,
) -> Result<(), ConnectorError> {
    let original_role: Option<String> = conn
        .query_first::<Option<String>, _>("SELECT CURRENT_ROLE()")
        .await
        .ok()
        .flatten()
        .flatten();

    let roles: Vec<String> = conn
        .query("SELECT ROLE_NAME FROM information_schema.APPLICABLE_ROLES")
        .await
        .unwrap_or_default();

    let mut seen = HashSet::new();
    for role in roles {
        if role.is_empty() || !seen.insert(role.clone()) {
            continue;
        }
        let set_sql = format!("SET ROLE {}", quote_backtick_ident(&role));
        if conn.query_drop(&set_sql).await.is_ok()
            && let Ok(lines) = conn.query::<String, _>("SHOW GRANTS").await
        {
            for line in &lines {
                inspect_grant_line(line, target_db, Some(&role), findings);
            }
        }
    }

    match original_role.as_deref() {
        Some(role) if !role.is_empty() && !role.eq_ignore_ascii_case("NONE") => {
            let restore = format!("SET ROLE {}", quote_backtick_ident(role));
            let _ = conn.query_drop(restore).await;
        }
        _ => {
            let _ = conn.query_drop("SET ROLE NONE").await;
        }
    }
    Ok(())
}

async fn collect_info_schema_grants(
    conn: &mut Conn,
    target_db: Option<&str>,
    findings: &mut PrivilegeFindings,
) {
    if let Ok(privs) = conn
        .query::<String, _>("SELECT PRIVILEGE_TYPE FROM information_schema.USER_PRIVILEGES")
        .await
    {
        for priv_name in privs {
            classify_privilege(&priv_name, "*", true, None, findings);
        }
    }

    if let Ok(rows) = conn
        .query::<(String, String), _>(
            "SELECT TABLE_SCHEMA, PRIVILEGE_TYPE FROM information_schema.SCHEMA_PRIVILEGES",
        )
        .await
    {
        for (schema_pat, priv_name) in rows {
            if target_matches_schema(&schema_pat, target_db) {
                classify_privilege(&priv_name, &schema_pat, false, None, findings);
            }
        }
    }

    if let Ok(rows) = conn
        .query::<(String, String), _>(
            "SELECT TABLE_SCHEMA, PRIVILEGE_TYPE FROM information_schema.TABLE_PRIVILEGES",
        )
        .await
    {
        for (schema_name, priv_name) in rows {
            if target_matches_schema(&schema_name, target_db) {
                classify_privilege(&priv_name, &schema_name, false, None, findings);
            }
        }
    }

    if let Ok(rows) = conn
        .query::<(String, String), _>(
            "SELECT TABLE_SCHEMA, PRIVILEGE_TYPE FROM information_schema.COLUMN_PRIVILEGES",
        )
        .await
    {
        for (schema_name, priv_name) in rows {
            if target_matches_schema(&schema_name, target_db) {
                classify_privilege(&priv_name, &schema_name, false, None, findings);
            }
        }
    }
}

pub fn inspect_grant_line(
    line: &str,
    target_db: Option<&str>,
    role_hint: Option<&str>,
    findings: &mut PrivilegeFindings,
) {
    let trimmed = line.trim();
    let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "GRANT ") else {
        return;
    };
    let Some((privs_part, target_and_grantee)) = split_once_keyword_ci(rest, " ON ") else {
        return;
    };
    let Some((target_part, _grantee_part)) = split_once_keyword_ci(target_and_grantee, " TO ")
    else {
        return;
    };

    let target_clean = target_part.trim();
    if target_clean.eq_ignore_ascii_case("PROCEDURE")
        || target_clean.to_ascii_uppercase().starts_with("PROCEDURE ")
        || target_clean.to_ascii_uppercase().starts_with("FUNCTION ")
    {
        // Routine grant still grants EXECUTE
        for priv_name in split_privileges(privs_part) {
            classify_privilege(&priv_name, target_clean, false, role_hint, findings);
        }
        return;
    }

    let Some((schema_pat, table_pat)) = parse_grant_target(target_clean) else {
        return;
    };
    let is_global = schema_pat == "*" && table_pat == "*";
    if !is_global && !target_matches_schema(&schema_pat, target_db) {
        return;
    }

    for priv_name in split_privileges(privs_part) {
        classify_privilege(&priv_name, &schema_pat, is_global, role_hint, findings);
    }

    if has_grant_option(trimmed) {
        if is_global {
            findings
                .superuser_privileges
                .insert("GRANT OPTION".to_owned());
        }
        findings.write_privileges.insert("GRANT OPTION".to_owned());
        if let Some(role) = role_hint {
            findings.role_names.insert(role.to_owned());
        }
    }
}

fn has_grant_option(line: &str) -> bool {
    line.to_ascii_uppercase().ends_with("WITH GRANT OPTION")
}

fn classify_privilege(
    raw_priv: &str,
    _schema: &str,
    is_global: bool,
    role_hint: Option<&str>,
    findings: &mut PrivilegeFindings,
) {
    // Strip column list like `INSERT (col1, col2)` -> `INSERT`
    let base = raw_priv
        .split('(')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if base.is_empty() {
        return;
    }

    if matches!(
        base.as_str(),
        "USAGE" | "SELECT" | "SHOW VIEW" | "SHOW DATABASES" | "PROXY"
    ) {
        return;
    }

    let is_super = matches!(
        base.as_str(),
        "SUPER"
            | "SYSTEM_USER"
            | "ROLE_ADMIN"
            | "CREATE USER"
            | "FILE"
            | "SHUTDOWN"
            | "RELOAD"
            | "GRANT OPTION"
            | "CONNECTION_ADMIN"
            | "SET_USER_ID"
            | "BINLOG_ADMIN"
            | "APPLICATION_PASSWORD_ADMIN"
    ) || (is_global && matches!(base.as_str(), "ALL" | "ALL PRIVILEGES"));

    if is_super {
        findings.superuser_privileges.insert(base.clone());
    }
    findings.write_privileges.insert(base);
    if let Some(role) = role_hint {
        findings.role_names.insert(role.to_owned());
    }
}

fn split_privileges(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    for ch in raw.chars() {
        match ch {
            '(' => {
                depth += 1;
                current.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if depth == 0 => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
    out
}

fn parse_grant_target(target: &str) -> Option<(String, String)> {
    let mut chars = target.chars().peekable();
    let schema = read_target_part(&mut chars)?;
    while chars.peek().is_some_and(|c| c.is_whitespace()) {
        chars.next();
    }
    if chars.next() != Some('.') {
        return Some((schema, "*".to_owned()));
    }
    while chars.peek().is_some_and(|c| c.is_whitespace()) {
        chars.next();
    }
    let table = read_target_part(&mut chars).unwrap_or_else(|| "*".to_owned());
    Some((schema, table))
}

fn read_target_part(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    while chars.peek().is_some_and(|c| c.is_whitespace()) {
        chars.next();
    }
    match chars.peek().copied()? {
        '`' => {
            chars.next();
            let mut out = String::new();
            while let Some(ch) = chars.next() {
                if ch == '`' {
                    if chars.peek() == Some(&'`') {
                        chars.next();
                        out.push('`');
                    } else {
                        break;
                    }
                } else {
                    out.push(ch);
                }
            }
            Some(out)
        }
        '*' => {
            chars.next();
            Some("*".to_owned())
        }
        _ => {
            let mut out = String::new();
            while let Some(&ch) = chars.peek() {
                if ch == '.' || ch.is_whitespace() {
                    break;
                }
                out.push(ch);
                chars.next();
            }
            (!out.is_empty()).then_some(out)
        }
    }
}

/// Matches a MySQL privilege schema pattern (supporting SQL LIKE wildcards `%`, `_` and `\`
/// escapes, plus `*`) against either a configured target database or any non-system schema.
#[must_use]
pub fn target_matches_schema(schema_pattern: &str, target_db: Option<&str>) -> bool {
    if schema_pattern == "*" {
        return true;
    }
    match target_db {
        Some(db) => mysql_like_match(schema_pattern, db),
        None => !SYSTEM_SCHEMAS
            .iter()
            .any(|sys| schema_pattern.eq_ignore_ascii_case(sys)),
    }
}

#[must_use]
pub fn mysql_like_match(pattern: &str, value: &str) -> bool {
    #[derive(Clone, Copy)]
    enum PatToken {
        AnySeq,
        AnyOne,
        Literal(char),
    }

    let mut tokens = Vec::new();
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(escaped) = chars.next() {
                    tokens.push(PatToken::Literal(escaped));
                } else {
                    tokens.push(PatToken::Literal('\\'));
                }
            }
            '%' => tokens.push(PatToken::AnySeq),
            '_' => tokens.push(PatToken::AnyOne),
            other => tokens.push(PatToken::Literal(other)),
        }
    }

    let text: Vec<char> = value.chars().collect();
    let (mut p_idx, mut t_idx) = (0usize, 0usize);
    let mut star_p: Option<usize> = None;
    let mut star_t = 0usize;

    while t_idx < text.len() {
        if p_idx < tokens.len() {
            match tokens[p_idx] {
                PatToken::AnySeq => {
                    star_p = Some(p_idx);
                    star_t = t_idx;
                    p_idx += 1;
                    continue;
                }
                PatToken::AnyOne => {
                    p_idx += 1;
                    t_idx += 1;
                    continue;
                }
                PatToken::Literal(c) if c == text[t_idx] => {
                    p_idx += 1;
                    t_idx += 1;
                    continue;
                }
                PatToken::Literal(_) => {}
            }
        }
        if let Some(sp) = star_p {
            p_idx = sp + 1;
            star_t += 1;
            t_idx = star_t;
        } else {
            return false;
        }
    }

    while p_idx < tokens.len() && matches!(tokens[p_idx], PatToken::AnySeq) {
        p_idx += 1;
    }
    p_idx == tokens.len()
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn split_once_keyword_ci<'a>(haystack: &'a str, needle: &str) -> Option<(&'a str, &'a str)> {
    let upper = haystack.to_ascii_uppercase();
    let needle_upper = needle.to_ascii_uppercase();
    let pos = upper.find(&needle_upper)?;
    Some((&haystack[..pos], &haystack[pos + needle.len()..]))
}

fn quote_single_literal(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{escaped}'")
}

fn quote_backtick_ident(value: &str) -> String {
    let escaped = value.replace('`', "``");
    format!("`{escaped}`")
}
