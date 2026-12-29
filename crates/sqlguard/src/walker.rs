use std::collections::HashSet;

use sqlparser::ast::{
    AccessExpr, Array, ArrayElemTypeDef, BinaryOperator, CaseWhen, CastFormat, CastKind,
    CeilFloorKind, Cte, DataType, DictionaryField, Distinct, EnumMember, Expr, Fetch, Function,
    FunctionArg, FunctionArgExpr, FunctionArgumentClause, FunctionArgumentList, FunctionArguments,
    GroupByExpr, GroupByWithModifier, Ident, InTarget, Interval, Join, JoinConstraint,
    JoinOperator, JsonTableColumn, JsonTableColumnErrorHandling, JsonTableNamedColumn,
    JsonTableNestedColumn, LambdaFunction, LimitClause, Map, MapEntry, MemberOf,
    NamedWindowDefinition, NamedWindowExpr, ObjectName, ObjectNamePart, Offset, OrderBy,
    OrderByExpr, OrderByKind, OrderByOptions, OrderBySort, Query, Select, SelectFlavor, SelectItem,
    SelectItemQualifiedWildcardKind, SetExpr, SetOperator, SetQuantifier, Spanned, Statement,
    StructField, Subscript, TableFactor, TableIndexDirective, TableSample, TableSampleKind,
    TableSampleMethod, TableSampleQuantity, TableSampleSeed, TableWithJoins, TypedString,
    UnaryOperator, UnionField, Value, ValueWithSpan, WildcardAdditionalOptions, WindowFrame,
    WindowFrameBound, WindowSpec, WindowType, With,
};
use sqlparser::tokenizer::{Location, Span};

use crate::dialect::Dialect;
use crate::error::{ErrorCode, GuardError};
use crate::functions::{
    display_object_name, is_allowed_scalar_function, is_allowed_table_function,
    normalized_function_parts, way_out,
};
use crate::pg_names::{PgNames, fold as pg_fold_ident};

#[derive(Debug, Default)]
pub(crate) struct WalkState {
    pub(crate) has_limit: bool,
    pub(crate) tables: Vec<String>,
    seen_tables: HashSet<String>,
    cte_scopes: Vec<Vec<CteName>>,
    pg: PgNames,
}

#[derive(Debug, Clone)]
struct CteName {
    raw: String,
    pg_folded: String,
}

impl CteName {
    fn from_ident(ident: &Ident) -> Self {
        Self {
            raw: ident.value.clone(),
            pg_folded: pg_fold_ident(ident),
        }
    }

    fn matches(&self, ident: &Ident, dialect: Dialect) -> bool {
        match dialect {
            Dialect::PostgreSql => self.pg_folded == pg_fold_ident(ident),
            // MySQL matches CTE names case-sensitively. MariaDB does not, so a
            // CTE can be listed as a table there, never the other way round.
            Dialect::MySql => self.raw == ident.value,
            Dialect::Sqlite | Dialect::DuckDb => self.raw.eq_ignore_ascii_case(&ident.value),
        }
    }
}

impl WalkState {
    fn is_cte_in_scope(&self, name: &ObjectName, dialect: Dialect) -> bool {
        if name.0.len() != 1 {
            return false;
        }
        let Some(ObjectNamePart::Identifier(ident)) = name.0.first() else {
            return false;
        };
        self.cte_scopes
            .iter()
            .rev()
            .any(|scope| scope.iter().any(|cte| cte.matches(ident, dialect)))
    }

    fn record_table(&mut self, name: &ObjectName, dialect: Dialect) {
        if self.is_cte_in_scope(name, dialect) {
            return;
        }
        let formatted = name
            .0
            .iter()
            .filter_map(|part| match part {
                ObjectNamePart::Identifier(ident) => Some(table_name_part(&ident.value)),
                ObjectNamePart::Function(_) => None,
            })
            .collect::<Vec<_>>()
            .join(".");
        let dedup_key = if dialect == Dialect::PostgreSql {
            name.0
                .iter()
                .filter_map(|part| match part {
                    ObjectNamePart::Identifier(ident) => {
                        Some(table_name_part(&pg_fold_ident(ident)))
                    }
                    ObjectNamePart::Function(_) => None,
                })
                .collect::<Vec<_>>()
                .join(".")
        } else {
            formatted.clone()
        };
        if !formatted.is_empty() && self.seen_tables.insert(dedup_key) {
            self.tables.push(formatted);
        }
    }
}

/// Quotes a part that would otherwise read as two parts.
fn table_name_part(value: &str) -> String {
    if value.contains(['.', '"']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

pub(crate) fn check_statement(
    stmt: &Statement,
    dialect: Dialect,
    fallback: Location,
) -> Result<WalkState, GuardError> {
    let mut state = WalkState::default();
    match stmt {
        Statement::Query(query) => {
            state.has_limit = query_has_limit(query);
            walk_query(query, dialect, fallback, true, &mut state)?;
            Ok(state)
        }
        other => Err(GuardError::at_span(
            ErrorCode::DisallowedStatement,
            other.span(),
            fallback,
            "only SELECT queries are allowed",
        )),
    }
}

fn is_non_negative_int_literal(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Value(ValueWithSpan {
            value: Value::Number(raw, false),
            ..
        }) if raw.parse::<u64>().is_ok()
    )
}

fn query_has_limit(query: &Query) -> bool {
    let has_limit_clause = match &query.limit_clause {
        Some(LimitClause::LimitOffset {
            limit: Some(expr),
            offset: _,
            limit_by: _,
        }) => is_non_negative_int_literal(expr),
        Some(LimitClause::LimitOffset {
            limit: None,
            offset: _,
            limit_by: _,
        }) => false,
        Some(LimitClause::OffsetCommaLimit { offset: _, limit }) => {
            is_non_negative_int_literal(limit)
        }
        None => false,
    };

    let has_fetch = match &query.fetch {
        Some(Fetch {
            with_ties,
            percent,
            quantity,
        }) => {
            !*with_ties
                && !*percent
                && match quantity {
                    Some(expr) => is_non_negative_int_literal(expr),
                    // `FETCH FIRST ROW ONLY` without a number means 1 row.
                    None => true,
                }
        }
        None => false,
    };

    has_limit_clause || has_fetch
}

fn walk_query(
    query: &Query,
    dialect: Dialect,
    fallback: Location,
    is_top_level: bool,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let Query {
        with,
        body,
        order_by,
        limit_clause,
        fetch,
        locks,
        for_clause,
        settings,
        format_clause,
        pipe_operators,
    } = query;

    let q_loc = fallback;

    if !locks.is_empty() {
        return Err(GuardError::at_location(
            ErrorCode::LockingClause,
            span_start_or(query.span(), q_loc),
            "row locking clauses such as FOR UPDATE or FOR SHARE are not allowed",
        ));
    }
    if for_clause.is_some()
        || settings.is_some()
        || format_clause.is_some()
        || !pipe_operators.is_empty()
    {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            span_start_or(query.span(), q_loc),
            "query clause is not allowed",
        ));
    }

    let pushed_cte_scope = if let Some(with) = with {
        walk_with(with, dialect, q_loc, state)?;
        true
    } else {
        false
    };

    // PostgreSQL resolves `ORDER BY` of a `SELECT` against its `FROM`. After a
    // parenthesized or set query it may reach a `FROM` that is out of scope here.
    let mark = state.pg.enter();
    let direct_select = matches!(body.as_ref(), SetExpr::Select(_));
    let res = if let SetExpr::Select(select) = body.as_ref() {
        walk_select(select, dialect, q_loc, state)
    } else {
        walk_set_expr(body, dialect, q_loc, is_top_level, state)
    };

    let res = res.and_then(|()| {
        let outer = state.pg.set_unresolvable(!direct_select);
        if let Some(order_by) = order_by {
            walk_order_by(order_by, dialect, q_loc, state)?;
        }
        if let Some(limit_clause) = limit_clause {
            walk_limit_clause(limit_clause, dialect, q_loc, state)?;
        }
        if let Some(fetch) = fetch {
            walk_fetch(fetch, dialect, q_loc, state)?;
        }
        state.pg.set_unresolvable(outer);
        Ok(())
    });

    state.pg.leave(mark);
    if pushed_cte_scope {
        state.cte_scopes.pop();
    }

    res
}

fn walk_with(
    with: &With,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let With {
        with_token,
        recursive,
        cte_tables,
    } = with;
    let with_loc = span_start_or(with_token.0.span, fallback);
    if cte_tables.is_empty() {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedCte,
            with_loc,
            "empty WITH clause is not allowed",
        ));
    }

    state.cte_scopes.push(Vec::new());
    for cte in cte_tables {
        let Cte {
            alias,
            query,
            from,
            materialized: _,
            closing_paren_token: _,
        } = cte;
        let cte_loc = span_start_or(alias.name.span, with_loc);
        if from.is_some() {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedCte,
                cte_loc,
                "CTE FROM clause is not allowed",
            ));
        }
        let cte_name = CteName::from_ident(&alias.name);
        if *recursive && let Some(top_scope) = state.cte_scopes.last_mut() {
            top_scope.push(cte_name.clone());
        }
        walk_query(query, dialect, cte_loc, false, state)?;
        if !*recursive && let Some(top_scope) = state.cte_scopes.last_mut() {
            top_scope.push(cte_name);
        }
    }
    Ok(())
}

/// Iterative walk over `SetExpr` so long `UNION` / `INTERSECT` / `EXCEPT` chains
/// never consume call stack.
fn walk_set_expr(
    root: &SetExpr,
    dialect: Dialect,
    fallback: Location,
    is_top_level: bool,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let mut stack = vec![(root, fallback, is_top_level)];
    while let Some((set_expr, loc_fallback, top_level)) = stack.pop() {
        match set_expr {
            SetExpr::Select(select) => {
                let mark = state.pg.enter();
                let res = walk_select(select, dialect, loc_fallback, state);
                state.pg.leave(mark);
                res?;
            }
            SetExpr::Query(subquery) => {
                walk_query(subquery, dialect, loc_fallback, top_level, state)?;
            }
            SetExpr::SetOperation {
                op,
                set_quantifier,
                left,
                right,
            } => {
                match op {
                    SetOperator::Union | SetOperator::Except | SetOperator::Intersect => {}
                    SetOperator::Minus => {
                        return Err(GuardError::at_location(
                            ErrorCode::UnsupportedSyntax,
                            span_start_or(set_expr.span(), loc_fallback),
                            "MINUS set operator is not supported in this dialect",
                        ));
                    }
                }
                match set_quantifier {
                    SetQuantifier::All | SetQuantifier::Distinct | SetQuantifier::None => {}
                    SetQuantifier::ByName
                    | SetQuantifier::AllByName
                    | SetQuantifier::DistinctByName
                        if dialect == Dialect::DuckDb => {}
                    _ => {
                        return Err(GuardError::at_location(
                            ErrorCode::UnsupportedSyntax,
                            span_start_or(set_expr.span(), loc_fallback),
                            "set quantifier is not supported in this dialect",
                        ));
                    }
                }
                // Push right first so left is processed first (preserves table discovery order).
                stack.push((right, loc_fallback, top_level));
                stack.push((left, loc_fallback, top_level));
            }
            SetExpr::Values(values) => {
                if top_level {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedSetExpr,
                        span_start_or(set_expr.span(), loc_fallback),
                        "top-level VALUES statement is not allowed; use SELECT",
                    ));
                }
                for row in &values.rows {
                    for expr in row.iter() {
                        walk_expr(expr, dialect, loc_fallback, state)?;
                    }
                }
            }
            SetExpr::Insert(_) | SetExpr::Update(_) | SetExpr::Delete(_) | SetExpr::Merge(_) => {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedSetExpr,
                    span_start_or(set_expr.span(), loc_fallback),
                    "write statements inside queries or CTEs are not allowed",
                ));
            }
            SetExpr::Table(_) => {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedSetExpr,
                    span_start_or(set_expr.span(), loc_fallback),
                    "bare TABLE statements are not allowed; use SELECT",
                ));
            }
        }
    }
    Ok(())
}

/// Walks a `Select`. The caller leaves the PostgreSQL scope that it binds.
fn walk_select(
    select: &Select,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let Select {
        select_token,
        optimizer_hints,
        distinct,
        select_modifiers,
        top,
        top_before_distinct: _,
        projection,
        exclude,
        into,
        from,
        lateral_views,
        prewhere,
        selection,
        connect_by,
        group_by,
        cluster_by,
        distribute_by,
        sort_by,
        having,
        named_window,
        qualify,
        window_before_qualify: _,
        value_table_mode,
        flavor,
    } = select;

    let sel_loc = span_start_or(select_token.0.span, fallback);

    if !optimizer_hints.is_empty() {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedComment,
            sel_loc,
            "optimizer hint comments are not allowed",
        ));
    }

    if let Some(into) = into {
        let into_loc = span_start_or(into.span(), sel_loc);
        return Err(GuardError::at_location(
            ErrorCode::SelectInto,
            into_loc,
            "SELECT INTO is not allowed",
        ));
    }

    if top.is_some()
        || exclude.is_some()
        || !lateral_views.is_empty()
        || prewhere.is_some()
        || !connect_by.is_empty()
        || !cluster_by.is_empty()
        || !distribute_by.is_empty()
        || !sort_by.is_empty()
        || value_table_mode.is_some()
    {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            sel_loc,
            "SELECT clause is not allowed in this dialect",
        ));
    }

    match flavor {
        SelectFlavor::Standard => {}
        SelectFlavor::FromFirst | SelectFlavor::FromFirstNoSelect if dialect == Dialect::DuckDb => {
        }
        _ => {
            return Err(GuardError::at_location(
                ErrorCode::UnsupportedSyntax,
                sel_loc,
                "FROM-first SELECT syntax is only supported in DuckDB",
            ));
        }
    }

    if let Some(modifiers) = select_modifiers
        && modifiers.is_any_set()
        && dialect != Dialect::MySql
    {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            sel_loc,
            "MySQL SELECT modifiers are not supported in this dialect",
        ));
    }

    // FROM comes first: it binds the names that every other clause may qualify.
    for twj in from {
        walk_table_with_joins(twj, dialect, sel_loc, state)?;
    }

    if let Some(distinct) = distinct {
        match distinct {
            Distinct::All | Distinct::Distinct => {}
            Distinct::On(exprs) => {
                if !matches!(dialect, Dialect::PostgreSql | Dialect::DuckDb) {
                    return Err(GuardError::at_location(
                        ErrorCode::UnsupportedSyntax,
                        sel_loc,
                        "DISTINCT ON is only supported in PostgreSQL and DuckDB",
                    ));
                }
                for expr in exprs {
                    walk_expr(expr, dialect, sel_loc, state)?;
                }
            }
        }
    }

    for item in projection {
        walk_select_item(item, dialect, sel_loc, state)?;
    }

    if let Some(selection) = selection {
        walk_expr(selection, dialect, sel_loc, state)?;
    }

    walk_group_by(group_by, dialect, sel_loc, state)?;

    if let Some(having) = having {
        walk_expr(having, dialect, sel_loc, state)?;
    }

    for win in named_window {
        walk_named_window(win, dialect, sel_loc, state)?;
    }

    if let Some(qualify) = qualify {
        if dialect != Dialect::DuckDb {
            return Err(GuardError::at_location(
                ErrorCode::UnsupportedSyntax,
                span_start_or(qualify.span(), sel_loc),
                "QUALIFY is only supported in DuckDB",
            ));
        }
        walk_expr(qualify, dialect, sel_loc, state)?;
    }

    Ok(())
}

fn walk_select_item(
    item: &SelectItem,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    match item {
        SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
            walk_expr(expr, dialect, fallback, state)
        }
        SelectItem::Wildcard(opts) => walk_wildcard_options(opts, dialect, fallback, state),
        SelectItem::QualifiedWildcard(kind, opts) => {
            match kind {
                SelectItemQualifiedWildcardKind::ObjectName(obj_name) => {
                    check_qualified_wildcard_object(obj_name, dialect, fallback, state)?;
                }
                SelectItemQualifiedWildcardKind::Expr(expr) => {
                    walk_expr(expr, dialect, fallback, state)?;
                }
            }
            walk_wildcard_options(opts, dialect, fallback, state)
        }
        SelectItem::ExprWithAliases { .. } => Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            span_start_or(item.span(), fallback),
            "multi-alias projection is not supported",
        )),
    }
}

fn check_qualified_wildcard_object(
    obj_name: &ObjectName,
    dialect: Dialect,
    fallback: Location,
    state: &WalkState,
) -> Result<(), GuardError> {
    let idents: Option<Vec<Ident>> = obj_name
        .0
        .iter()
        .map(|part| match part {
            ObjectNamePart::Identifier(id) => Some(id.clone()),
            ObjectNamePart::Function(_) => None,
        })
        .collect();
    let Some(idents) = idents else {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedExpr,
            span_start_or(obj_name.span(), fallback),
            "function-style qualified wildcard is not allowed",
        ));
    };
    if dialect == Dialect::PostgreSql {
        state.pg.check(&idents, fallback)?;
    }
    Ok(())
}

fn walk_wildcard_options(
    opts: &WildcardAdditionalOptions,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let WildcardAdditionalOptions {
        wildcard_token,
        opt_ilike,
        opt_exclude,
        opt_except,
        opt_replace,
        opt_rename,
        opt_alias,
    } = opts;
    let loc = span_start_or(wildcard_token.0.span, fallback);

    if opt_ilike.is_some() || opt_except.is_some() || opt_rename.is_some() || opt_alias.is_some() {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            loc,
            "wildcard modifier is not supported",
        ));
    }
    if opt_exclude.is_some() && dialect != Dialect::DuckDb {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            loc,
            "EXCLUDE wildcard modifier is only supported in DuckDB",
        ));
    }
    if let Some(replace) = opt_replace {
        if dialect != Dialect::DuckDb {
            return Err(GuardError::at_location(
                ErrorCode::UnsupportedSyntax,
                loc,
                "REPLACE wildcard modifier is only supported in DuckDB",
            ));
        }
        for elem in &replace.items {
            walk_expr(&elem.expr, dialect, loc, state)?;
        }
    }
    Ok(())
}

fn walk_group_by(
    group_by: &GroupByExpr,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    match group_by {
        GroupByExpr::All(modifiers) => {
            if dialect != Dialect::DuckDb || !modifiers.is_empty() {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    span_start_or(group_by.span(), fallback),
                    "GROUP BY ALL is only supported in DuckDB",
                ));
            }
            Ok(())
        }
        GroupByExpr::Expressions(exprs, modifiers) => {
            for modifier in modifiers {
                match modifier {
                    GroupByWithModifier::Rollup if dialect == Dialect::MySql => {}
                    GroupByWithModifier::Rollup
                    | GroupByWithModifier::Cube
                    | GroupByWithModifier::Totals
                    | GroupByWithModifier::GroupingSets(_) => {
                        return Err(GuardError::at_location(
                            ErrorCode::UnsupportedSyntax,
                            span_start_or(group_by.span(), fallback),
                            "GROUP BY modifier is not supported",
                        ));
                    }
                }
            }
            for expr in exprs {
                walk_expr(expr, dialect, fallback, state)?;
            }
            Ok(())
        }
    }
}

fn walk_order_by(
    order_by: &OrderBy,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let OrderBy { kind, interpolate } = order_by;
    if interpolate.is_some() {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            span_start_or(order_by.span(), fallback),
            "INTERPOLATE clause is not allowed",
        ));
    }
    match kind {
        OrderByKind::All(_) => {
            if dialect != Dialect::DuckDb {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    span_start_or(order_by.span(), fallback),
                    "ORDER BY ALL is only supported in DuckDB",
                ));
            }
            Ok(())
        }
        OrderByKind::Expressions(exprs) => {
            for ob_expr in exprs {
                walk_order_by_expr(ob_expr, dialect, fallback, state)?;
            }
            Ok(())
        }
    }
}

fn walk_order_by_expr(
    ob_expr: &OrderByExpr,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let OrderByExpr {
        expr,
        options: OrderByOptions {
            sort,
            nulls_first: _,
        },
        with_fill,
    } = ob_expr;
    if with_fill.is_some() {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            span_start_or(ob_expr.span(), fallback),
            "WITH FILL is not allowed",
        ));
    }
    if let Some(OrderBySort::Using(op_name)) = sort {
        let allowed = op_name.0.len() == 1
            && matches!(
                op_name.0.first(),
                Some(ObjectNamePart::Identifier(id)) if matches!(id.value.as_str(), "<" | ">")
            );
        if !allowed {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedOperator,
                span_start_or(op_name.span(), fallback),
                "ORDER BY ... USING only allows '<' or '>'",
            ));
        }
    }
    walk_expr(expr, dialect, fallback, state)
}

fn walk_limit_clause(
    limit_clause: &LimitClause,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    match limit_clause {
        LimitClause::LimitOffset {
            limit,
            offset,
            limit_by,
        } => {
            if !limit_by.is_empty() {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedQueryClause,
                    span_start_or(limit_clause.span(), fallback),
                    "LIMIT ... BY is not allowed",
                ));
            }
            if let Some(limit_expr) = limit {
                walk_expr(limit_expr, dialect, fallback, state)?;
            }
            if let Some(Offset { value, .. }) = offset {
                walk_expr(value, dialect, fallback, state)?;
            }
            Ok(())
        }
        LimitClause::OffsetCommaLimit { offset, limit } => {
            walk_expr(offset, dialect, fallback, state)?;
            walk_expr(limit, dialect, fallback, state)
        }
    }
}

fn walk_fetch(
    fetch: &Fetch,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let Fetch {
        with_ties: _,
        percent: _,
        quantity,
    } = fetch;
    if let Some(quantity) = quantity {
        walk_expr(quantity, dialect, fallback, state)?;
    }
    Ok(())
}

fn walk_named_window(
    def: &NamedWindowDefinition,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    match &def.1 {
        NamedWindowExpr::NamedWindow(_) => Ok(()),
        NamedWindowExpr::WindowSpec(spec) => walk_window_spec(spec, dialect, fallback, state),
    }
}

fn walk_window_spec(
    spec: &WindowSpec,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let WindowSpec {
        window_name: _,
        partition_by,
        order_by,
        window_frame,
    } = spec;
    for expr in partition_by {
        walk_expr(expr, dialect, fallback, state)?;
    }
    for ob in order_by {
        walk_order_by_expr(ob, dialect, fallback, state)?;
    }
    if let Some(WindowFrame {
        units: _,
        start_bound,
        end_bound,
    }) = window_frame
    {
        walk_window_bound(start_bound, dialect, fallback, state)?;
        if let Some(end) = end_bound {
            walk_window_bound(end, dialect, fallback, state)?;
        }
    }
    Ok(())
}

fn walk_window_bound(
    bound: &WindowFrameBound,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    match bound {
        WindowFrameBound::CurrentRow
        | WindowFrameBound::Preceding(None)
        | WindowFrameBound::Following(None) => Ok(()),
        WindowFrameBound::Preceding(Some(expr)) | WindowFrameBound::Following(Some(expr)) => {
            walk_expr(expr, dialect, fallback, state)
        }
    }
}

fn walk_table_with_joins(
    twj: &TableWithJoins,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    walk_table_factor(&twj.relation, dialect, fallback, state)?;
    for join in &twj.joins {
        walk_join(join, dialect, fallback, state)?;
    }
    Ok(())
}

fn walk_join(
    join: &Join,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let Join {
        relation,
        global,
        join_operator,
    } = join;
    let loc = span_start_or(join.span(), fallback);
    if *global {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            loc,
            "GLOBAL JOIN is not allowed",
        ));
    }
    walk_table_factor(relation, dialect, loc, state)?;
    let constraint = match join_operator {
        JoinOperator::Join(c)
        | JoinOperator::Inner(c)
        | JoinOperator::Left(c)
        | JoinOperator::LeftOuter(c)
        | JoinOperator::Right(c)
        | JoinOperator::RightOuter(c)
        | JoinOperator::FullOuter(c)
        | JoinOperator::CrossJoin(c) => c,
        JoinOperator::Semi(c)
        | JoinOperator::LeftSemi(c)
        | JoinOperator::RightSemi(c)
        | JoinOperator::Anti(c)
        | JoinOperator::LeftAnti(c)
        | JoinOperator::RightAnti(c)
            if dialect == Dialect::DuckDb =>
        {
            c
        }
        JoinOperator::StraightJoin(c) if dialect == Dialect::MySql => c,
        JoinOperator::AsOf {
            match_condition,
            constraint,
        } if dialect == Dialect::DuckDb => {
            walk_expr(match_condition, dialect, loc, state)?;
            constraint
        }
        JoinOperator::CrossApply | JoinOperator::OuterApply => {
            return Err(GuardError::at_location(
                ErrorCode::UnsupportedSyntax,
                loc,
                "APPLY join is not supported in this dialect",
            ));
        }
        _ => {
            return Err(GuardError::at_location(
                ErrorCode::UnsupportedSyntax,
                loc,
                "join operator is not supported in this dialect",
            ));
        }
    };

    match constraint {
        JoinConstraint::On(expr) => walk_expr(expr, dialect, loc, state),
        JoinConstraint::Using(cols) => {
            for col in cols {
                if col.0.len() != 1 || !matches!(col.0.first(), Some(ObjectNamePart::Identifier(_)))
                {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedExpr,
                        span_start_or(col.span(), loc),
                        "JOIN USING requires unqualified plain column identifiers",
                    ));
                }
            }
            Ok(())
        }
        JoinConstraint::Natural | JoinConstraint::None => Ok(()),
        JoinConstraint::UsingAlias(_, _) => Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            loc,
            "JOIN USING ... AS alias is not supported",
        )),
    }
}

fn walk_json_table_columns(
    columns: &[JsonTableColumn],
    dialect: Dialect,
    fallback: Location,
) -> Result<(), GuardError> {
    for col in columns {
        match col {
            JsonTableColumn::Named(JsonTableNamedColumn {
                name: _,
                r#type,
                path,
                exists: _,
                on_empty,
                on_error,
            }) => {
                check_data_type(r#type, fallback)?;
                walk_value(path, dialect, fallback)?;
                for handling in [on_empty, on_error].into_iter().flatten() {
                    if let JsonTableColumnErrorHandling::Default(val) = handling {
                        walk_value(val, dialect, fallback)?;
                    }
                }
            }
            JsonTableColumn::ForOrdinality(_) => {}
            JsonTableColumn::Nested(JsonTableNestedColumn {
                path,
                columns: nested_cols,
            }) => {
                walk_value(path, dialect, fallback)?;
                walk_json_table_columns(nested_cols, dialect, fallback)?;
            }
        }
    }
    Ok(())
}

fn walk_table_factor(
    factor: &TableFactor,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let loc = span_start_or(factor.span(), fallback);
    match factor {
        TableFactor::Table {
            name,
            alias,
            args,
            with_hints,
            version,
            with_ordinality,
            partitions,
            json_path,
            sample,
            index_directives,
            inheritance,
        } => {
            if !with_hints.is_empty() || version.is_some() || json_path.is_some() {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedTableFactor,
                    loc,
                    "table hint, version, or JSON path modifier is not allowed",
                ));
            }
            if !partitions.is_empty() && dialect != Dialect::MySql {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "PARTITION clause is only supported in MySQL",
                ));
            }
            if inheritance.is_some() && dialect != Dialect::PostgreSql {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "table inheritance modifier is only supported in PostgreSQL",
                ));
            }
            for directive in index_directives {
                match (directive, dialect) {
                    (TableIndexDirective::MySql(_), Dialect::MySql)
                    | (
                        TableIndexDirective::IndexedBy(_) | TableIndexDirective::NotIndexed,
                        Dialect::Sqlite,
                    ) => {}
                    _ => {
                        return Err(GuardError::at_location(
                            ErrorCode::UnsupportedSyntax,
                            loc,
                            "index directive is not supported in this dialect",
                        ));
                    }
                }
            }
            if let Some(sample_kind) = sample {
                walk_table_sample(sample_kind, dialect, loc, state)?;
            }

            if let Some(tf_args) = args {
                if tf_args.settings.is_some() {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedTableFunction,
                        loc,
                        "table function SETTINGS clause is not allowed",
                    ));
                }
                let func_name = check_table_function(name, &tf_args.args, dialect, loc, state)?;
                if dialect == Dialect::PostgreSql {
                    state.pg.bind_table_function(
                        &func_name,
                        alias.as_ref(),
                        *with_ordinality,
                        has_tsvector_argument(&tf_args.args),
                        loc,
                    )?;
                }
            } else {
                check_table_name(name, dialect, loc)?;
                state.record_table(name, dialect);
            }
            Ok(())
        }
        TableFactor::Function {
            lateral: _,
            name,
            args,
            with_ordinality,
            alias,
        } => {
            let func_name = check_table_function(name, args, dialect, loc, state)?;
            if dialect == Dialect::PostgreSql {
                state.pg.bind_table_function(
                    &func_name,
                    alias.as_ref(),
                    *with_ordinality,
                    has_tsvector_argument(args),
                    loc,
                )?;
            }
            Ok(())
        }
        TableFactor::Derived {
            lateral: _,
            subquery,
            alias: _,
            sample,
        } => {
            if let Some(sample_kind) = sample {
                walk_table_sample(sample_kind, dialect, loc, state)?;
            }
            walk_query(subquery, dialect, loc, false, state)
        }
        TableFactor::UNNEST {
            alias,
            array_exprs,
            with_offset: _,
            with_offset_alias: _,
            with_ordinality,
        } => {
            for expr in array_exprs {
                walk_expr(expr, dialect, loc, state)?;
            }
            if dialect == Dialect::PostgreSql {
                let tsvector = matches!(array_exprs.as_slice(), [only] if is_tsvector(only));
                state.pg.bind_table_function(
                    "unnest",
                    alias.as_ref(),
                    *with_ordinality,
                    tsvector,
                    loc,
                )?;
            }
            Ok(())
        }
        TableFactor::NestedJoin {
            table_with_joins,
            alias: _,
        } => walk_table_with_joins(table_with_joins, dialect, loc, state),
        TableFactor::JsonTable {
            json_expr,
            json_path,
            columns,
            alias: _,
        } => {
            if !matches!(dialect, Dialect::MySql | Dialect::PostgreSql) {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "JSON_TABLE is only supported in MySQL and PostgreSQL",
                ));
            }
            walk_expr(json_expr, dialect, loc, state)?;
            walk_value(json_path, dialect, loc)?;
            walk_json_table_columns(columns, dialect, loc)
        }
        TableFactor::Pivot {
            table,
            aggregate_functions,
            value_column,
            value_source,
            default_on_null,
            alias: _,
        } => {
            if dialect != Dialect::DuckDb {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "PIVOT is only supported in DuckDB",
                ));
            }
            walk_table_factor(table, dialect, loc, state)?;
            for item in aggregate_functions {
                walk_expr(&item.expr, dialect, loc, state)?;
            }
            for col in value_column {
                walk_expr(col, dialect, loc, state)?;
            }
            match value_source {
                sqlparser::ast::PivotValueSource::List(items) => {
                    for item in items {
                        walk_expr(&item.expr, dialect, loc, state)?;
                    }
                }
                sqlparser::ast::PivotValueSource::Any(order_by) => {
                    for ob in order_by {
                        walk_order_by_expr(ob, dialect, loc, state)?;
                    }
                }
                sqlparser::ast::PivotValueSource::Subquery(q) => {
                    walk_query(q, dialect, loc, false, state)?;
                }
            }
            if let Some(default_expr) = default_on_null {
                walk_expr(default_expr, dialect, loc, state)?;
            }
            Ok(())
        }
        TableFactor::Unpivot {
            table,
            value,
            name: _,
            columns,
            null_inclusion: _,
            alias: _,
        } => {
            if dialect != Dialect::DuckDb {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "UNPIVOT is only supported in DuckDB",
                ));
            }
            walk_table_factor(table, dialect, loc, state)?;
            walk_expr(value, dialect, loc, state)?;
            for item in columns {
                walk_expr(&item.expr, dialect, loc, state)?;
            }
            Ok(())
        }
        TableFactor::TableFunction { .. }
        | TableFactor::OpenJsonTable { .. }
        | TableFactor::UnpivotExpr { .. }
        | TableFactor::MatchRecognize { .. }
        | TableFactor::XmlTable { .. }
        | TableFactor::SemanticView { .. } => Err(GuardError::at_location(
            ErrorCode::DisallowedTableFactor,
            loc,
            "table factor is not allowed",
        )),
    }
}

fn walk_table_sample(
    sample: &TableSampleKind,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    if !matches!(dialect, Dialect::PostgreSql | Dialect::DuckDb) {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            fallback,
            "TABLESAMPLE is only supported in PostgreSQL and DuckDB",
        ));
    }
    let inner = match sample {
        TableSampleKind::BeforeTableAlias(s) | TableSampleKind::AfterTableAlias(s) => s,
    };
    let TableSample {
        modifier: _,
        name,
        quantity,
        seed,
        bucket,
        offset,
    } = inner.as_ref();
    if let Some(method) = name {
        let allowed = matches!(
            (dialect, method),
            (
                Dialect::PostgreSql | Dialect::DuckDb,
                TableSampleMethod::Bernoulli | TableSampleMethod::System
            ) | (
                Dialect::DuckDb,
                TableSampleMethod::Row | TableSampleMethod::Block
            )
        );
        if !allowed {
            return Err(GuardError::at_location(
                ErrorCode::UnsupportedSyntax,
                fallback,
                "TABLESAMPLE method is not supported in this dialect",
            ));
        }
    }
    if let Some(TableSampleQuantity { value, .. }) = quantity {
        walk_expr(value, dialect, fallback, state)?;
    }
    if let Some(TableSampleSeed { value, .. }) = seed {
        walk_value(value, dialect, fallback)?;
    }
    if let Some(b) = bucket {
        walk_value(&b.bucket, dialect, fallback)?;
        walk_value(&b.total, dialect, fallback)?;
        if let Some(on) = &b.on {
            walk_expr(on, dialect, fallback, state)?;
        }
    }
    if let Some(off) = offset {
        walk_expr(off, dialect, fallback, state)?;
    }
    Ok(())
}

fn check_table_function(
    name: &ObjectName,
    args: &[FunctionArg],
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<String, GuardError> {
    let loc = span_start_or(name.span(), fallback);
    let Some(parts) = normalized_function_parts(name, dialect) else {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedTableFunction,
            loc,
            format!(
                "table function '{}' is not allowed",
                display_object_name(name)
            ),
        ));
    };

    if !is_allowed_table_function(dialect, &parts) {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedTableFunction,
            loc,
            format!("table function '{}' is not allowed", parts.join(".")),
        ));
    }

    for arg in args {
        walk_function_arg(arg, dialect, loc, state)?;
    }
    Ok(parts.last().cloned().unwrap_or_default())
}

fn has_tsvector_argument(args: &[FunctionArg]) -> bool {
    matches!(args, [FunctionArg::Unnamed(FunctionArgExpr::Expr(only))] if is_tsvector(only))
}

/// Whether the text itself shows that PostgreSQL gets a `tsvector`.
fn is_tsvector(mut expr: &Expr) -> bool {
    while let Expr::Nested(inner) = expr {
        expr = inner;
    }
    match expr {
        Expr::Cast {
            kind,
            expr: operand,
            data_type,
            format: _,
        } => {
            *data_type == DataType::TsVector
                && (*kind != CastKind::DoubleColon || is_single_operand(operand))
        }
        Expr::TypedString(TypedString { data_type, .. }) => *data_type == DataType::TsVector,
        Expr::Function(func) => normalized_function_parts(&func.name, Dialect::PostgreSql)
            .is_some_and(|parts| parts.last().is_some_and(|name| name == "to_tsvector")),
        _ => false,
    }
}

/// `a || b::tsvector` casts `b` alone, and the whole is then an array. Only an
/// operand that no operator can split is sure to be the thing that is cast.
fn is_single_operand(mut expr: &Expr) -> bool {
    while let Expr::Cast {
        kind: CastKind::DoubleColon,
        expr: inner,
        ..
    } = expr
    {
        expr = inner;
    }
    matches!(
        expr,
        Expr::Value(_)
            | Expr::Identifier(_)
            | Expr::CompoundIdentifier(_)
            | Expr::Nested(_)
            | Expr::Function(_)
    )
}

/// Keywords that PostgreSQL evaluates as a function when they stand in `FROM`.
const PG_VALUE_KEYWORDS: &[&str] = &[
    "current_catalog",
    "current_date",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "localtime",
    "localtimestamp",
    "session_user",
    "system_user",
    "user",
];

fn check_table_name(name: &ObjectName, dialect: Dialect, loc: Location) -> Result<(), GuardError> {
    if name.0.is_empty() {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedTableFactor,
            loc,
            "empty table name is not allowed",
        ));
    }

    for part in &name.0 {
        let ObjectNamePart::Identifier(ident) = part else {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedTableFactor,
                loc,
                "function-style object names are not allowed in FROM",
            ));
        };
        if ident.quote_style == Some('\'') {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedTableFactor,
                span_start_or(ident.span, loc),
                "string literals are not allowed as table names",
            ));
        }
        if ident.value.is_empty() {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedTableFactor,
                span_start_or(ident.span, loc),
                "empty identifier is not allowed as a table name",
            ));
        }
    }

    if dialect == Dialect::PostgreSql
        && let [ObjectNamePart::Identifier(ident)] = name.0.as_slice()
        && ident.quote_style.is_none()
        && PG_VALUE_KEYWORDS
            .iter()
            .any(|keyword| ident.value.eq_ignore_ascii_case(keyword))
    {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedTableFactor,
            loc,
            format!("'{}' is a function in PostgreSQL, not a table", ident.value),
        ));
    }

    match dialect {
        Dialect::DuckDb => {
            // DuckDB joins multi-part names (`a.csv`, `a.json`, `main.csv`) and
            // passes them to replacement scans. Combined queries in #27 only
            // address registered Arrow tables by plain unqualified name.
            if name.0.len() != 1 {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedTableFactor,
                    loc,
                    "dotted table names are not allowed in DuckDB because they can trigger file replacement scans",
                ));
            }
            let ObjectNamePart::Identifier(ident) = &name.0[0] else {
                unreachable!("validated above");
            };
            let ident_loc = span_start_or(ident.span, loc);
            if looks_like_duckdb_replacement_scan(&ident.value) {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedTableFactor,
                    ident_loc,
                    "table name looks like a DuckDB file, URL, or system replacement scan",
                ));
            }
        }
        Dialect::Sqlite => {
            if name.0.len() > 2 {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedTableFactor,
                    loc,
                    "table names in SQLite may have at most two identifier parts",
                ));
            }
            if let Some(ObjectNamePart::Identifier(table_ident)) = name.0.last() {
                let lower = table_ident.value.to_ascii_lowercase();
                if lower.starts_with("pragma_") {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedTableFactor,
                        span_start_or(table_ident.span, loc),
                        format!(
                            "SQLite virtual table '{}' is not allowed",
                            table_ident.value
                        ),
                    ));
                }
            }
        }
        Dialect::PostgreSql | Dialect::MySql => {
            if name.0.len() > 3 {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedTableFactor,
                    loc,
                    "table names may have at most three identifier parts",
                ));
            }
        }
    }
    Ok(())
}

/// Returns `true` for any single identifier that DuckDB's replacement scans could
/// interpret as a file path, glob, URL, extension suffix, or internal table.
fn looks_like_duckdb_replacement_scan(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed != raw {
        return true;
    }
    if raw.chars().any(|ch| {
        matches!(
            ch,
            '.' | '/' | '\\' | ':' | '*' | '?' | '[' | ']' | '~' | '\0'
        ) || ch.is_control()
    }) {
        return true;
    }
    let lower = raw.to_ascii_lowercase();
    lower.starts_with("pragma_") || lower.starts_with("duckdb_")
}

/// Iterative walker over `Expr` trees so deep operator chains never consume
/// Rust call stack frames.
fn walk_expr(
    root: &Expr,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let mut stack: Vec<(&Expr, Location)> = vec![(root, fallback)];

    while let Some((expr, cur_fallback)) = stack.pop() {
        match expr {
            Expr::Identifier(ident) => {
                check_identifier(ident, dialect, span_start_or(ident.span, cur_fallback))?;
            }
            Expr::CompoundIdentifier(idents) => {
                if let Some(first) = idents.first() {
                    check_identifier(first, dialect, span_start_or(first.span, cur_fallback))?;
                }
                if dialect == Dialect::PostgreSql {
                    state.pg.check(idents, cur_fallback)?;
                }
            }
            Expr::CompoundFieldAccess { root, access_chain } => {
                stack.push((root, cur_fallback));
                for access in access_chain.iter().rev() {
                    match access {
                        AccessExpr::Dot(inner) => match dialect {
                            Dialect::PostgreSql => {
                                let loc = span_start_or(inner.span(), cur_fallback);
                                let detail = match inner {
                                    Expr::Identifier(ident) => format!(
                                        "field-style function call '.{}' is not allowed in PostgreSQL",
                                        ident.value
                                    ),
                                    Expr::Function(func) => format!(
                                        "field-style function call '.{}' is not allowed in PostgreSQL",
                                        display_object_name(&func.name)
                                    ),
                                    _ => {
                                        "field-style access on expressions is not allowed in PostgreSQL"
                                            .to_string()
                                    }
                                };
                                return Err(GuardError::at_location(
                                    ErrorCode::DisallowedFunction,
                                    loc,
                                    detail,
                                ));
                            }
                            Dialect::MySql | Dialect::Sqlite => {
                                return Err(GuardError::at_location(
                                    ErrorCode::DisallowedExpr,
                                    span_start_or(inner.span(), cur_fallback),
                                    "field-style dot access on expressions is not allowed in this dialect",
                                ));
                            }
                            Dialect::DuckDb => match inner {
                                // Bare `.field` without `()` in DuckDB is plain struct field
                                // access and cannot invoke a function.
                                Expr::Identifier(ident) => {
                                    check_identifier(
                                        ident,
                                        dialect,
                                        span_start_or(ident.span, cur_fallback),
                                    )?;
                                }
                                // Dot method chaining `x.func(...)` is validated by the function
                                // allow-list.
                                Expr::Function(_) => {
                                    stack.push((inner, cur_fallback));
                                }
                                _ => {
                                    return Err(GuardError::at_location(
                                        ErrorCode::DisallowedExpr,
                                        span_start_or(inner.span(), cur_fallback),
                                        "unsupported field-style dot access in DuckDB",
                                    ));
                                }
                            },
                        },
                        AccessExpr::Subscript(Subscript::Index { index }) => {
                            stack.push((index, cur_fallback));
                        }
                        AccessExpr::Subscript(Subscript::Slice {
                            lower_bound,
                            upper_bound,
                            stride,
                        }) => {
                            if let Some(e) = stride {
                                stack.push((e, cur_fallback));
                            }
                            if let Some(e) = upper_bound {
                                stack.push((e, cur_fallback));
                            }
                            if let Some(e) = lower_bound {
                                stack.push((e, cur_fallback));
                            }
                        }
                    }
                }
            }
            Expr::JsonAccess { .. } => {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    span_start_or(expr.span(), cur_fallback),
                    "colon JSON path syntax is not supported in this dialect",
                ));
            }
            Expr::IsFalse(e)
            | Expr::IsNotFalse(e)
            | Expr::IsTrue(e)
            | Expr::IsNotTrue(e)
            | Expr::IsNull(e)
            | Expr::IsNotNull(e)
            | Expr::IsUnknown(e)
            | Expr::IsNotUnknown(e)
            | Expr::Nested(e)
            | Expr::IsJson { expr: e, .. }
            | Expr::IsNormalized { expr: e, .. }
            | Expr::Extract { expr: e, .. }
            | Expr::Collate { expr: e, .. }
            | Expr::Prefixed { value: e, .. }
            | Expr::Named { expr: e, .. }
            | Expr::Interval(Interval { value: e, .. }) => {
                stack.push((e, cur_fallback));
            }
            Expr::IsDistinctFrom(l, r) | Expr::IsNotDistinctFrom(l, r) => {
                stack.push((r, cur_fallback));
                stack.push((l, cur_fallback));
            }
            Expr::In {
                expr: inner,
                target,
                negated: _,
                global,
            } => {
                if *global {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedExpr,
                        span_start_or(expr.span(), cur_fallback),
                        "GLOBAL IN is not allowed",
                    ));
                }
                match target {
                    InTarget::List(list) => {
                        for item in list.iter().rev() {
                            stack.push((item, cur_fallback));
                        }
                    }
                    InTarget::Subquery(subquery) => {
                        walk_query(subquery, dialect, cur_fallback, false, state)?;
                    }
                    InTarget::Unnest(u) => {
                        stack.push((u, cur_fallback));
                    }
                    InTarget::Table { name, args } => {
                        let loc = span_start_or(name.span(), cur_fallback);
                        if dialect != Dialect::Sqlite {
                            return Err(GuardError::at_location(
                                ErrorCode::UnsupportedSyntax,
                                loc,
                                "table name in IN target is only supported in SQLite",
                            ));
                        }
                        if let Some(tf_args) = args {
                            check_table_function(name, tf_args, dialect, loc, state)?;
                        } else {
                            check_table_name(name, dialect, loc)?;
                            state.record_table(name, dialect);
                        }
                    }
                }
                stack.push((inner, cur_fallback));
            }
            Expr::Between {
                expr: inner,
                negated: _,
                low,
                high,
            } => {
                stack.push((high, cur_fallback));
                stack.push((low, cur_fallback));
                stack.push((inner, cur_fallback));
            }
            Expr::BinaryOp { left, op, right } => {
                check_binary_operator(op, dialect, cur_fallback, expr)?;
                stack.push((right, cur_fallback));
                stack.push((left, cur_fallback));
            }
            Expr::Like {
                expr: inner,
                pattern,
                escape_char,
                any,
                ..
            }
            | Expr::ILike {
                expr: inner,
                pattern,
                escape_char,
                any,
                ..
            } => {
                if *any && dialect != Dialect::PostgreSql {
                    return Err(GuardError::at_location(
                        ErrorCode::UnsupportedSyntax,
                        span_start_or(expr.span(), cur_fallback),
                        "LIKE ANY is only supported in PostgreSQL",
                    ));
                }
                if let Some(esc) = escape_char {
                    stack.push((esc, cur_fallback));
                }
                stack.push((pattern, cur_fallback));
                stack.push((inner, cur_fallback));
            }
            Expr::SimilarTo {
                expr: inner,
                pattern,
                escape_char,
                ..
            } => {
                if let Some(esc) = escape_char {
                    stack.push((esc, cur_fallback));
                }
                stack.push((pattern, cur_fallback));
                stack.push((inner, cur_fallback));
            }
            Expr::RLike {
                expr: inner,
                pattern,
                ..
            } => {
                stack.push((pattern, cur_fallback));
                stack.push((inner, cur_fallback));
            }
            Expr::AnyOp {
                left,
                compare_op,
                right,
                ..
            }
            | Expr::AllOp {
                left,
                compare_op,
                right,
            } => {
                check_binary_operator(compare_op, dialect, cur_fallback, expr)?;
                stack.push((right, cur_fallback));
                stack.push((left, cur_fallback));
            }
            Expr::UnaryOp { op, expr: inner } => {
                check_unary_operator(*op, cur_fallback, expr)?;
                stack.push((inner, cur_fallback));
            }
            Expr::Convert {
                is_try: _,
                expr: inner,
                data_type,
                charset: _,
                target_before_value: _,
                styles,
            } => {
                if let Some(dt) = data_type {
                    check_data_type(dt, cur_fallback)?;
                }
                for style in styles.iter().rev() {
                    stack.push((style, cur_fallback));
                }
                stack.push((inner, cur_fallback));
            }
            Expr::Cast {
                kind,
                expr: inner,
                data_type,
                format,
            } => {
                if *kind == CastKind::TryCast && dialect == Dialect::MySql {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedFunction,
                        span_start_or(expr.span(), cur_fallback),
                        "function 'try_cast' is not allowed; write CAST(value AS type)",
                    ));
                }
                match kind {
                    CastKind::Cast | CastKind::TryCast | CastKind::DoubleColon => {}
                    CastKind::SafeCast => {
                        return Err(GuardError::at_location(
                            ErrorCode::UnsupportedSyntax,
                            span_start_or(expr.span(), cur_fallback),
                            "SAFE_CAST is not supported in this dialect",
                        ));
                    }
                }
                if let Some(CastFormat::Value(v)) = format {
                    walk_value(v, dialect, cur_fallback)?;
                }
                check_data_type(data_type, cur_fallback)?;
                stack.push((inner, cur_fallback));
            }
            Expr::AtTimeZone {
                timestamp,
                time_zone,
            } => {
                stack.push((time_zone, cur_fallback));
                stack.push((timestamp, cur_fallback));
            }
            Expr::Ceil { expr: inner, field } => {
                if dialect == Dialect::Sqlite {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedFunction,
                        span_start_or(expr.span(), cur_fallback),
                        "function 'ceil' is not allowed in SQLite",
                    ));
                }
                if let CeilFloorKind::Scale(scale) = field {
                    walk_value(scale, dialect, cur_fallback)?;
                }
                stack.push((inner, cur_fallback));
            }
            Expr::Floor { expr: inner, field } => {
                if dialect == Dialect::Sqlite {
                    return Err(GuardError::at_location(
                        ErrorCode::DisallowedFunction,
                        span_start_or(expr.span(), cur_fallback),
                        "function 'floor' is not allowed in SQLite",
                    ));
                }
                if let CeilFloorKind::Scale(scale) = field {
                    walk_value(scale, dialect, cur_fallback)?;
                }
                stack.push((inner, cur_fallback));
            }
            Expr::Position { expr: inner, r#in } => {
                stack.push((r#in, cur_fallback));
                stack.push((inner, cur_fallback));
            }
            Expr::Substring {
                expr: inner,
                substring_from,
                substring_for,
                ..
            } => {
                if let Some(for_len) = substring_for {
                    stack.push((for_len, cur_fallback));
                }
                if let Some(from) = substring_from {
                    stack.push((from, cur_fallback));
                }
                stack.push((inner, cur_fallback));
            }
            Expr::Trim {
                trim_what,
                expr: inner,
                trim_characters,
                ..
            } => {
                if let Some(chars) = trim_characters {
                    for ch in chars.iter().rev() {
                        stack.push((ch, cur_fallback));
                    }
                }
                if let Some(what) = trim_what {
                    stack.push((what, cur_fallback));
                }
                stack.push((inner, cur_fallback));
            }
            Expr::Overlay {
                expr: inner,
                overlay_what,
                overlay_from,
                overlay_for,
            } => {
                if let Some(for_len) = overlay_for {
                    stack.push((for_len, cur_fallback));
                }
                stack.push((overlay_from, cur_fallback));
                stack.push((overlay_what, cur_fallback));
                stack.push((inner, cur_fallback));
            }
            Expr::Value(val) => {
                walk_value(val, dialect, cur_fallback)?;
            }
            Expr::TypedString(TypedString {
                data_type,
                value,
                uses_odbc_syntax,
            }) => {
                if *uses_odbc_syntax {
                    return Err(GuardError::at_location(
                        ErrorCode::UnsupportedSyntax,
                        span_start_or(value.span, cur_fallback),
                        "ODBC typed string syntax is not allowed",
                    ));
                }
                check_data_type(data_type, cur_fallback)?;
                walk_value(value, dialect, cur_fallback)?;
            }
            Expr::Function(func) => {
                walk_function(func, dialect, cur_fallback, state)?;
            }
            Expr::Case {
                operand,
                conditions,
                else_result,
                ..
            } => {
                if let Some(else_expr) = else_result {
                    stack.push((else_expr, cur_fallback));
                }
                for CaseWhen { condition, result } in conditions.iter().rev() {
                    stack.push((result, cur_fallback));
                    stack.push((condition, cur_fallback));
                }
                if let Some(op) = operand {
                    stack.push((op, cur_fallback));
                }
            }
            Expr::Exists { subquery, .. } | Expr::Subquery(subquery) => {
                walk_query(subquery, dialect, cur_fallback, false, state)?;
            }
            Expr::GroupingSets(sets) | Expr::Cube(sets) | Expr::Rollup(sets) => {
                for set in sets.iter().rev() {
                    for item in set.iter().rev() {
                        stack.push((item, cur_fallback));
                    }
                }
            }
            Expr::Tuple(exprs) => {
                for item in exprs.iter().rev() {
                    stack.push((item, cur_fallback));
                }
            }
            Expr::Struct { values, fields } => {
                for StructField { field_type, .. } in fields {
                    check_data_type(field_type, cur_fallback)?;
                }
                for val in values.iter().rev() {
                    stack.push((val, cur_fallback));
                }
            }
            Expr::Dictionary(fields) => {
                if dialect != Dialect::DuckDb {
                    return Err(GuardError::at_location(
                        ErrorCode::UnsupportedSyntax,
                        span_start_or(expr.span(), cur_fallback),
                        "dictionary struct literal is only supported in DuckDB",
                    ));
                }
                for DictionaryField { value, .. } in fields.iter().rev() {
                    stack.push((value, cur_fallback));
                }
            }
            Expr::Map(Map { entries }) => {
                if dialect != Dialect::DuckDb {
                    return Err(GuardError::at_location(
                        ErrorCode::UnsupportedSyntax,
                        span_start_or(expr.span(), cur_fallback),
                        "MAP literal is only supported in DuckDB",
                    ));
                }
                for MapEntry { key, value } in entries.iter().rev() {
                    stack.push((value, cur_fallback));
                    stack.push((key, cur_fallback));
                }
            }
            Expr::Array(Array { elem, .. }) => {
                for item in elem.iter().rev() {
                    stack.push((item, cur_fallback));
                }
            }
            Expr::MatchAgainst { match_value, .. } => {
                if dialect != Dialect::MySql {
                    return Err(GuardError::at_location(
                        ErrorCode::UnsupportedSyntax,
                        span_start_or(expr.span(), cur_fallback),
                        "MATCH ... AGAINST is only supported in MySQL",
                    ));
                }
                walk_value(match_value, dialect, cur_fallback)?;
            }
            Expr::Wildcard(_) => {}
            Expr::QualifiedWildcard(obj_name, _) => {
                check_qualified_wildcard_object(obj_name, dialect, cur_fallback, state)?;
            }
            Expr::Lambda(LambdaFunction { body, .. }) => {
                if dialect != Dialect::DuckDb {
                    return Err(GuardError::at_location(
                        ErrorCode::UnsupportedSyntax,
                        span_start_or(expr.span(), cur_fallback),
                        "lambda expressions are only supported in DuckDB",
                    ));
                }
                stack.push((body, cur_fallback));
            }
            Expr::MemberOf(MemberOf { value, array }) => {
                if dialect != Dialect::MySql {
                    return Err(GuardError::at_location(
                        ErrorCode::UnsupportedSyntax,
                        span_start_or(expr.span(), cur_fallback),
                        "MEMBER OF is only supported in MySQL",
                    ));
                }
                stack.push((array, cur_fallback));
                stack.push((value, cur_fallback));
            }
            Expr::OuterJoin(_) | Expr::Prior(_) => {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedExpr,
                    span_start_or(expr.span(), cur_fallback),
                    "expression syntax is not allowed",
                ));
            }
        }
    }
    Ok(())
}

fn check_identifier(ident: &Ident, dialect: Dialect, loc: Location) -> Result<(), GuardError> {
    if dialect == Dialect::MySql && ident.quote_style.is_none() && ident.value.starts_with('@') {
        return Err(GuardError::at_location(
            ErrorCode::VariableAssignment,
            span_start_or(ident.span, loc),
            "MySQL user and system variables are not allowed",
        ));
    }
    Ok(())
}

fn walk_value(val: &ValueWithSpan, dialect: Dialect, fallback: Location) -> Result<(), GuardError> {
    let loc = span_start_or(val.span, fallback);
    match &val.value {
        Value::Number(_, _)
        | Value::SingleQuotedString(_)
        | Value::SingleQuotedByteStringLiteral(_)
        | Value::HexStringLiteral(_)
        | Value::NationalStringLiteral(_)
        | Value::Boolean(_)
        | Value::Null => Ok(()),
        Value::DollarQuotedString(_) => {
            if matches!(dialect, Dialect::PostgreSql | Dialect::DuckDb) {
                Ok(())
            } else {
                Err(GuardError::at_location(
                    ErrorCode::TokenizeError,
                    loc,
                    "dollar-quoted strings are only supported in PostgreSQL and DuckDB",
                ))
            }
        }
        Value::EscapedStringLiteral(_) => {
            if dialect == Dialect::PostgreSql {
                Ok(())
            } else {
                Err(GuardError::at_location(
                    ErrorCode::TokenizeError,
                    loc,
                    "E'...' escaped string literals are only supported in PostgreSQL",
                ))
            }
        }
        Value::UnicodeStringLiteral(_) => Err(GuardError::at_location(
            ErrorCode::TokenizeError,
            loc,
            "Unicode-escaped string literals ('U&') are not allowed",
        )),
        Value::DoubleQuotedString(_) => {
            if matches!(dialect, Dialect::MySql | Dialect::Sqlite) {
                Ok(())
            } else {
                Err(GuardError::at_location(
                    ErrorCode::DisallowedExpr,
                    loc,
                    "double-quoted string literal is not allowed in this dialect",
                ))
            }
        }
        Value::Placeholder(p) => {
            if p.starts_with('@') {
                return Err(GuardError::at_location(
                    ErrorCode::VariableAssignment,
                    loc,
                    "user variable placeholders are not allowed",
                ));
            }
            Ok(())
        }
        Value::TripleSingleQuotedString(_)
        | Value::TripleDoubleQuotedString(_)
        | Value::DoubleQuotedByteStringLiteral(_)
        | Value::TripleSingleQuotedByteStringLiteral(_)
        | Value::TripleDoubleQuotedByteStringLiteral(_)
        | Value::SingleQuotedRawStringLiteral(_)
        | Value::DoubleQuotedRawStringLiteral(_)
        | Value::TripleSingleQuotedRawStringLiteral(_)
        | Value::TripleDoubleQuotedRawStringLiteral(_)
        | Value::QuoteDelimitedStringLiteral(_)
        | Value::NationalQuoteDelimitedStringLiteral(_) => Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            loc,
            "string literal syntax is not supported in this dialect",
        )),
    }
}

fn walk_function(
    func: &Function,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let Function {
        name,
        uses_odbc_syntax,
        parameters,
        args,
        within_group,
        filter,
        null_treatment: _,
        over,
    } = func;
    let loc = span_start_or(name.span(), fallback);

    if *uses_odbc_syntax {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            loc,
            "ODBC function syntax is not allowed",
        ));
    }

    let Some(parts) = normalized_function_parts(name, dialect) else {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedFunction,
            loc,
            format!("function '{}' is not allowed", display_object_name(name)),
        ));
    };

    if !is_allowed_scalar_function(dialect, &parts) {
        let detail = if parts == ["array"]
            && matches!(args, FunctionArguments::Subquery(_))
            && matches!(dialect, Dialect::PostgreSql | Dialect::DuckDb)
        {
            "ARRAY(SELECT ..) is not allowed; write (SELECT array_agg(column) FROM ..)".to_string()
        } else {
            let name = parts.join(".");
            match way_out(dialect, &name) {
                Some(way_out) => format!("function '{name}' is not allowed; {way_out}"),
                None => format!("function '{name}' is not allowed"),
            }
        };
        return Err(GuardError::at_location(
            ErrorCode::DisallowedFunction,
            loc,
            detail,
        ));
    }

    walk_function_arguments(parameters, dialect, loc, state)?;
    walk_function_arguments(args, dialect, loc, state)?;

    for ob in within_group {
        walk_order_by_expr(ob, dialect, loc, state)?;
    }
    if let Some(filter) = filter {
        walk_expr(filter, dialect, loc, state)?;
    }
    if let Some(WindowType::WindowSpec(spec)) = over {
        walk_window_spec(spec, dialect, loc, state)?;
    }
    Ok(())
}

fn walk_function_arguments(
    args: &FunctionArguments,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    match args {
        FunctionArguments::None => Ok(()),
        FunctionArguments::Subquery(q) => walk_query(q, dialect, fallback, false, state),
        FunctionArguments::List(FunctionArgumentList {
            duplicate_treatment: _,
            args,
            clauses,
        }) => {
            for arg in args {
                walk_function_arg(arg, dialect, fallback, state)?;
            }
            for clause in clauses {
                match clause {
                    FunctionArgumentClause::IgnoreOrRespectNulls(_) => {}
                    FunctionArgumentClause::Where(expr) | FunctionArgumentClause::Limit(expr) => {
                        walk_expr(expr, dialect, fallback, state)?;
                    }
                    FunctionArgumentClause::OrderBy(obs) => {
                        for ob in obs {
                            walk_order_by_expr(ob, dialect, fallback, state)?;
                        }
                    }
                    FunctionArgumentClause::Having(bound) => {
                        walk_expr(&bound.1, dialect, fallback, state)?;
                    }
                    FunctionArgumentClause::OnOverflow(_) => {
                        return Err(GuardError::at_location(
                            ErrorCode::DisallowedQueryClause,
                            fallback,
                            "ON OVERFLOW is not allowed",
                        ));
                    }
                    FunctionArgumentClause::Separator(_)
                    | FunctionArgumentClause::JsonNullClause(_)
                    | FunctionArgumentClause::JsonReturningClause(_) => {}
                }
            }
            Ok(())
        }
    }
}

fn walk_function_arg(
    arg: &FunctionArg,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    match arg {
        FunctionArg::Unnamed(arg_expr) => {
            walk_function_arg_expr(arg_expr, dialect, fallback, state)
        }
        FunctionArg::Named { arg, .. } => walk_function_arg_expr(arg, dialect, fallback, state),
        FunctionArg::ExprNamed { name, arg, .. } => {
            walk_expr(name, dialect, fallback, state)?;
            walk_function_arg_expr(arg, dialect, fallback, state)
        }
    }
}

fn walk_function_arg_expr(
    arg_expr: &FunctionArgExpr,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    match arg_expr {
        FunctionArgExpr::Expr(expr) => walk_expr(expr, dialect, fallback, state),
        FunctionArgExpr::Wildcard => Ok(()),
        FunctionArgExpr::QualifiedWildcard(obj_name) => {
            check_qualified_wildcard_object(obj_name, dialect, fallback, state)
        }
        FunctionArgExpr::WildcardWithOptions(opts) => {
            walk_wildcard_options(opts, dialect, fallback, state)
        }
    }
}

fn check_binary_operator(
    op: &BinaryOperator,
    dialect: Dialect,
    fallback: Location,
    expr: &Expr,
) -> Result<(), GuardError> {
    match op {
        BinaryOperator::Assignment => Err(GuardError::at_location(
            ErrorCode::VariableAssignment,
            span_start_or(expr.span(), fallback),
            "assignment operator ':=' is not allowed",
        )),
        BinaryOperator::Custom(_) | BinaryOperator::PGCustomBinaryOperator(_) => {
            Err(GuardError::at_location(
                ErrorCode::DisallowedOperator,
                span_start_or(expr.span(), fallback),
                "custom operators are not allowed",
            ))
        }
        BinaryOperator::Plus
        | BinaryOperator::Minus
        | BinaryOperator::Multiply
        | BinaryOperator::Divide
        | BinaryOperator::Modulo
        | BinaryOperator::StringConcat
        | BinaryOperator::Gt
        | BinaryOperator::Lt
        | BinaryOperator::GtEq
        | BinaryOperator::LtEq
        | BinaryOperator::Spaceship
        | BinaryOperator::Eq
        | BinaryOperator::NotEq
        | BinaryOperator::And
        | BinaryOperator::Or
        | BinaryOperator::Xor
        | BinaryOperator::BitwiseOr
        | BinaryOperator::BitwiseAnd
        | BinaryOperator::BitwiseXor
        | BinaryOperator::Overlaps
        | BinaryOperator::Is
        | BinaryOperator::IsNot
        | BinaryOperator::Arrow
        | BinaryOperator::LongArrow
        | BinaryOperator::PGBitwiseShiftLeft
        | BinaryOperator::PGBitwiseShiftRight => Ok(()),
        BinaryOperator::DuckIntegerDivide if dialect == Dialect::DuckDb => Ok(()),
        BinaryOperator::MyIntegerDivide if dialect == Dialect::MySql => Ok(()),
        BinaryOperator::Match | BinaryOperator::Regexp if dialect == Dialect::Sqlite => Ok(()),
        BinaryOperator::Glob if matches!(dialect, Dialect::Sqlite | Dialect::DuckDb) => Ok(()),
        BinaryOperator::PGBitwiseXor
        | BinaryOperator::PGExp
        | BinaryOperator::PGOverlap
        | BinaryOperator::PGRegexMatch
        | BinaryOperator::PGRegexIMatch
        | BinaryOperator::PGRegexNotMatch
        | BinaryOperator::PGRegexNotIMatch
        | BinaryOperator::PGLikeMatch
        | BinaryOperator::PGILikeMatch
        | BinaryOperator::PGNotLikeMatch
        | BinaryOperator::PGNotILikeMatch
        | BinaryOperator::PGStartsWith
        | BinaryOperator::HashArrow
        | BinaryOperator::HashLongArrow
        | BinaryOperator::AtAt
        | BinaryOperator::AtArrow
        | BinaryOperator::ArrowAt
        | BinaryOperator::HashMinus
        | BinaryOperator::AtQuestion
        | BinaryOperator::Question
        | BinaryOperator::QuestionAnd
        | BinaryOperator::QuestionPipe => {
            // DuckDB reads a placeholder where an operator has `?`.
            let has_question = matches!(
                op,
                BinaryOperator::AtQuestion
                    | BinaryOperator::Question
                    | BinaryOperator::QuestionAnd
                    | BinaryOperator::QuestionPipe
            );
            if dialect == Dialect::PostgreSql || (dialect == Dialect::DuckDb && !has_question) {
                Ok(())
            } else {
                Err(GuardError::at_location(
                    ErrorCode::DisallowedOperator,
                    span_start_or(expr.span(), fallback),
                    "operator is not supported in this dialect",
                ))
            }
        }
        BinaryOperator::DoubleHash
        | BinaryOperator::LtDashGt
        | BinaryOperator::AndLt
        | BinaryOperator::AndGt
        | BinaryOperator::LtLtPipe
        | BinaryOperator::PipeGtGt
        | BinaryOperator::AndLtPipe
        | BinaryOperator::PipeAndGt
        | BinaryOperator::LtCaret
        | BinaryOperator::GtCaret
        | BinaryOperator::QuestionHash
        | BinaryOperator::QuestionDash
        | BinaryOperator::QuestionDashPipe
        | BinaryOperator::QuestionDoublePipe
        | BinaryOperator::At
        | BinaryOperator::TildeEq
        | BinaryOperator::DuckIntegerDivide
        | BinaryOperator::MyIntegerDivide
        | BinaryOperator::Match
        | BinaryOperator::Regexp
        | BinaryOperator::Glob => Err(GuardError::at_location(
            ErrorCode::DisallowedOperator,
            span_start_or(expr.span(), fallback),
            "operator is not allowed",
        )),
    }
}

fn check_unary_operator(
    op: UnaryOperator,
    fallback: Location,
    expr: &Expr,
) -> Result<(), GuardError> {
    match op {
        UnaryOperator::Plus
        | UnaryOperator::Minus
        | UnaryOperator::Not
        | UnaryOperator::BitwiseNot
        | UnaryOperator::BangNot
        | UnaryOperator::PGAbs
        | UnaryOperator::PGCubeRoot
        | UnaryOperator::PGPostfixFactorial
        | UnaryOperator::PGPrefixFactorial
        | UnaryOperator::PGSquareRoot => Ok(()),
        UnaryOperator::AtDashAt
        | UnaryOperator::DoubleAt
        | UnaryOperator::Hash
        | UnaryOperator::QuestionDash
        | UnaryOperator::QuestionPipe => Err(GuardError::at_location(
            ErrorCode::DisallowedOperator,
            span_start_or(expr.span(), fallback),
            "geometric unary operator is not allowed",
        )),
    }
}

/// Walks nested `DataType` definitions and refuses dialect-foreign constructs
/// that can embed arbitrary expressions or column definitions.
fn check_data_type(root: &DataType, loc: Location) -> Result<(), GuardError> {
    let mut stack = vec![root];
    while let Some(dt) = stack.pop() {
        match dt {
            DataType::Table(_)
            | DataType::NamedTable { .. }
            | DataType::Nested(_)
            | DataType::Object(_) => {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "table/nested/object data type with column definitions is not supported",
                ));
            }
            DataType::Enum(members, _) => {
                for member in members {
                    if matches!(member, EnumMember::NamedValue(_, _)) {
                        return Err(GuardError::at_location(
                            ErrorCode::UnsupportedSyntax,
                            loc,
                            "ENUM values with expressions are not supported",
                        ));
                    }
                }
            }
            DataType::Zerofill(inner)
            | DataType::Collate(inner, _)
            | DataType::Nullable(inner)
            | DataType::LowCardinality(inner) => {
                stack.push(inner);
            }
            DataType::Array(elem) => match elem {
                ArrayElemTypeDef::None => {}
                ArrayElemTypeDef::AngleBracket(inner)
                | ArrayElemTypeDef::SquareBracket(inner, _)
                | ArrayElemTypeDef::Parenthesis(inner)
                | ArrayElemTypeDef::ParenthesisNotNull(inner)
                | ArrayElemTypeDef::Qualified(inner, _) => stack.push(inner),
            },
            DataType::Map(k, v, _) => {
                stack.push(k);
                stack.push(v);
            }
            DataType::Tuple(fields) | DataType::Struct(fields, _) => {
                for StructField { field_type, .. } in fields {
                    stack.push(field_type);
                }
            }
            DataType::Union(fields) => {
                for UnionField { field_type, .. } in fields {
                    stack.push(field_type);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn span_start_or(span: Span, fallback: Location) -> Location {
    if span.start.line > 0 && span.start.column > 0 {
        span.start
    } else {
        fallback
    }
}
