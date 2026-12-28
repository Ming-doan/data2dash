use std::collections::HashSet;

use sqlparser::ast::{
    AccessExpr, Array, BinaryOperator, CaseWhen, CastFormat, CastKind, CeilFloorKind, DataType,
    DictionaryField, Distinct, Expr, Fetch, Function, FunctionArg, FunctionArgExpr,
    FunctionArgumentClause, FunctionArgumentList, FunctionArguments, GroupByExpr,
    GroupByWithModifier, Ident, InTarget, Interval, Join, JoinConstraint, JoinOperator, JsonPath,
    JsonPathElem, LambdaFunction, LimitClause, Map, MapEntry, MemberOf, NamedWindowDefinition,
    NamedWindowExpr, ObjectName, ObjectNamePart, Offset, OrderBy, OrderByExpr, OrderByKind, Query,
    Select, SelectFlavor, SelectItem, SelectItemQualifiedWildcardKind, SetExpr, SetOperator,
    SetQuantifier, Spanned, Statement, StructField, Subscript, TableFactor, TableIndexDirective,
    TableSample, TableSampleKind, TableSampleQuantity, TableSampleSeed, TableWithJoins,
    TypedString, UnaryOperator, Value, ValueWithSpan, WildcardAdditionalOptions, WindowFrame,
    WindowFrameBound, WindowSpec, WindowType, With,
};
use sqlparser::tokenizer::{Location, Span};

use crate::dialect::Dialect;
use crate::error::{ErrorCode, GuardError};
use crate::functions::{is_allowed_table_function, is_denied_function, normalized_object_parts};

#[derive(Debug, Default)]
pub(crate) struct WalkState {
    pub(crate) has_limit: bool,
    pub(crate) tables: Vec<String>,
    seen_tables: HashSet<String>,
    cte_scopes: Vec<Vec<CteName>>,
}

#[derive(Debug, Clone)]
struct CteName {
    value: String,
    quoted: bool,
}

impl CteName {
    fn from_ident(ident: &Ident) -> Self {
        Self {
            value: ident.value.clone(),
            quoted: ident.quote_style.is_some(),
        }
    }

    fn matches(&self, ident: &Ident) -> bool {
        if !self.quoted && ident.quote_style.is_none() {
            self.value.eq_ignore_ascii_case(&ident.value)
        } else {
            self.value == ident.value
        }
    }
}

impl WalkState {
    fn is_cte_in_scope(&self, name: &ObjectName) -> bool {
        if name.0.len() != 1 {
            return false;
        }
        let Some(ObjectNamePart::Identifier(ident)) = name.0.first() else {
            return false;
        };
        self.cte_scopes
            .iter()
            .rev()
            .any(|scope| scope.iter().any(|cte| cte.matches(ident)))
    }

    fn record_table(&mut self, name: &ObjectName) {
        if self.is_cte_in_scope(name) {
            return;
        }
        let formatted = name
            .0
            .iter()
            .filter_map(|part| match part {
                ObjectNamePart::Identifier(ident) => Some(ident.value.as_str()),
                ObjectNamePart::Function(_) => None,
            })
            .collect::<Vec<_>>()
            .join(".");
        if !formatted.is_empty() && self.seen_tables.insert(formatted.clone()) {
            self.tables.push(formatted);
        }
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

fn query_has_limit(query: &Query) -> bool {
    let has_limit_clause = match &query.limit_clause {
        Some(LimitClause::LimitOffset { limit, .. }) => limit.is_some(),
        Some(LimitClause::OffsetCommaLimit { .. }) => true,
        None => false,
    };
    has_limit_clause || query.fetch.is_some()
}

fn walk_query(
    query: &Query,
    dialect: Dialect,
    fallback: Location,
    is_top_level: bool,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let q_loc = span_start_or(query.span(), fallback);

    if !query.locks.is_empty() {
        return Err(GuardError::at_location(
            ErrorCode::LockingClause,
            q_loc,
            "row locking clauses such as FOR UPDATE or FOR SHARE are not allowed",
        ));
    }
    if query.for_clause.is_some()
        || query.settings.is_some()
        || query.format_clause.is_some()
        || !query.pipe_operators.is_empty()
    {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            q_loc,
            "query clause is not allowed",
        ));
    }

    let pushed_scope = if let Some(with) = &query.with {
        walk_with(with, dialect, q_loc, state)?;
        true
    } else {
        false
    };

    let body_res = walk_set_expr(&query.body, dialect, q_loc, is_top_level, state);
    if body_res.is_ok() {
        if let Some(order_by) = &query.order_by {
            walk_order_by(order_by, dialect, q_loc, state)?;
        }
        if let Some(limit_clause) = &query.limit_clause {
            walk_limit_clause(limit_clause, dialect, q_loc, state)?;
        }
        if let Some(fetch) = &query.fetch {
            walk_fetch(fetch, dialect, q_loc, state)?;
        }
    }

    if pushed_scope {
        state.cte_scopes.pop();
    }

    body_res
}

fn walk_with(
    with: &With,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let with_loc = span_start_or(with.span(), fallback);
    if with.cte_tables.is_empty() {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedCte,
            with_loc,
            "empty WITH clause is not allowed",
        ));
    }

    state.cte_scopes.push(Vec::new());
    for cte in &with.cte_tables {
        let cte_loc = span_start_or(cte.span(), with_loc);
        if cte.from.is_some() {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedCte,
                cte_loc,
                "CTE FROM clause is not allowed",
            ));
        }
        let cte_name = CteName::from_ident(&cte.alias.name);
        if with.recursive
            && let Some(top_scope) = state.cte_scopes.last_mut()
        {
            top_scope.push(cte_name.clone());
        }
        walk_query(&cte.query, dialect, cte_loc, false, state)?;
        if !with.recursive
            && let Some(top_scope) = state.cte_scopes.last_mut()
        {
            top_scope.push(cte_name);
        }
    }
    Ok(())
}

fn walk_set_expr(
    set_expr: &SetExpr,
    dialect: Dialect,
    fallback: Location,
    is_top_level: bool,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let loc = span_start_or(set_expr.span(), fallback);
    match set_expr {
        SetExpr::Select(select) => walk_select(select, dialect, loc, state),
        SetExpr::Query(subquery) => walk_query(subquery, dialect, loc, is_top_level, state),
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
                        loc,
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
                        loc,
                        "set quantifier is not supported in this dialect",
                    ));
                }
            }
            walk_set_expr(left, dialect, loc, is_top_level, state)?;
            walk_set_expr(right, dialect, loc, is_top_level, state)
        }
        SetExpr::Values(values) => {
            if is_top_level {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedSetExpr,
                    loc,
                    "top-level VALUES statement is not allowed; use SELECT",
                ));
            }
            for row in &values.rows {
                for expr in row.iter() {
                    walk_expr(expr, dialect, loc, state)?;
                }
            }
            Ok(())
        }
        SetExpr::Insert(_) | SetExpr::Update(_) | SetExpr::Delete(_) | SetExpr::Merge(_) => {
            Err(GuardError::at_location(
                ErrorCode::DisallowedSetExpr,
                loc,
                "write statements inside queries or CTEs are not allowed",
            ))
        }
        SetExpr::Table(_) => Err(GuardError::at_location(
            ErrorCode::DisallowedSetExpr,
            loc,
            "bare TABLE statements are not allowed; use SELECT",
        )),
    }
}

fn walk_select(
    select: &Select,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let sel_loc = span_start_or(select.span(), fallback);

    if !select.optimizer_hints.is_empty() {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedComment,
            sel_loc,
            "optimizer hint comments are not allowed",
        ));
    }

    if let Some(into) = &select.into {
        let into_loc = span_start_or(into.span(), sel_loc);
        return Err(GuardError::at_location(
            ErrorCode::SelectInto,
            into_loc,
            "SELECT INTO is not allowed",
        ));
    }

    if select.top.is_some()
        || select.exclude.is_some()
        || !select.lateral_views.is_empty()
        || select.prewhere.is_some()
        || !select.connect_by.is_empty()
        || !select.cluster_by.is_empty()
        || !select.distribute_by.is_empty()
        || !select.sort_by.is_empty()
        || select.value_table_mode.is_some()
    {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            sel_loc,
            "SELECT clause is not allowed in this dialect",
        ));
    }

    match select.flavor {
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

    if let Some(modifiers) = &select.select_modifiers
        && modifiers.is_any_set()
        && dialect != Dialect::MySql
    {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            sel_loc,
            "MySQL SELECT modifiers are not supported in this dialect",
        ));
    }

    if let Some(distinct) = &select.distinct {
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

    for item in &select.projection {
        walk_select_item(item, dialect, sel_loc, state)?;
    }

    for twj in &select.from {
        walk_table_with_joins(twj, dialect, sel_loc, state)?;
    }

    if let Some(selection) = &select.selection {
        walk_expr(selection, dialect, sel_loc, state)?;
    }

    walk_group_by(&select.group_by, dialect, sel_loc, state)?;

    if let Some(having) = &select.having {
        walk_expr(having, dialect, sel_loc, state)?;
    }

    for win in &select.named_window {
        walk_named_window(win, dialect, sel_loc, state)?;
    }

    if let Some(qualify) = &select.qualify {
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
    let loc = span_start_or(item.span(), fallback);
    match item {
        SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
            walk_expr(expr, dialect, loc, state)
        }
        SelectItem::Wildcard(opts) => walk_wildcard_options(opts, dialect, loc, state),
        SelectItem::QualifiedWildcard(kind, opts) => {
            match kind {
                SelectItemQualifiedWildcardKind::ObjectName(_) => {}
                SelectItemQualifiedWildcardKind::Expr(expr) => {
                    walk_expr(expr, dialect, loc, state)?;
                }
            }
            walk_wildcard_options(opts, dialect, loc, state)
        }
        SelectItem::ExprWithAliases { .. } => Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            loc,
            "multi-alias projection is not supported",
        )),
    }
}

fn walk_wildcard_options(
    opts: &WildcardAdditionalOptions,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    if opts.opt_ilike.is_some()
        || opts.opt_except.is_some()
        || opts.opt_rename.is_some()
        || opts.opt_alias.is_some()
    {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            fallback,
            "wildcard modifier is not supported",
        ));
    }
    if opts.opt_exclude.is_some() && dialect != Dialect::DuckDb {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            fallback,
            "EXCLUDE wildcard modifier is only supported in DuckDB",
        ));
    }
    if let Some(replace) = &opts.opt_replace {
        if dialect != Dialect::DuckDb {
            return Err(GuardError::at_location(
                ErrorCode::UnsupportedSyntax,
                fallback,
                "REPLACE wildcard modifier is only supported in DuckDB",
            ));
        }
        for elem in &replace.items {
            walk_expr(&elem.expr, dialect, fallback, state)?;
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
    let loc = span_start_or(group_by.span(), fallback);
    match group_by {
        GroupByExpr::All(modifiers) => {
            if dialect != Dialect::DuckDb || !modifiers.is_empty() {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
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
                            loc,
                            "GROUP BY modifier is not supported",
                        ));
                    }
                }
            }
            for expr in exprs {
                walk_expr(expr, dialect, loc, state)?;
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
    let loc = span_start_or(order_by.span(), fallback);
    if order_by.interpolate.is_some() {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            loc,
            "INTERPOLATE clause is not allowed",
        ));
    }
    match &order_by.kind {
        OrderByKind::All(_) => {
            if dialect != Dialect::DuckDb {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "ORDER BY ALL is only supported in DuckDB",
                ));
            }
            Ok(())
        }
        OrderByKind::Expressions(exprs) => {
            for ob_expr in exprs {
                walk_order_by_expr(ob_expr, dialect, loc, state)?;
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
    let loc = span_start_or(ob_expr.span(), fallback);
    if ob_expr.with_fill.is_some() {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            loc,
            "WITH FILL is not allowed",
        ));
    }
    walk_expr(&ob_expr.expr, dialect, loc, state)
}

fn walk_limit_clause(
    limit_clause: &LimitClause,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let loc = span_start_or(limit_clause.span(), fallback);
    match limit_clause {
        LimitClause::LimitOffset {
            limit,
            offset,
            limit_by,
        } => {
            if !limit_by.is_empty() {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedQueryClause,
                    loc,
                    "LIMIT ... BY is not allowed",
                ));
            }
            if let Some(limit_expr) = limit {
                walk_expr(limit_expr, dialect, loc, state)?;
            }
            if let Some(Offset { value, .. }) = offset {
                walk_expr(value, dialect, loc, state)?;
            }
            Ok(())
        }
        LimitClause::OffsetCommaLimit { offset, limit } => {
            walk_expr(offset, dialect, loc, state)?;
            walk_expr(limit, dialect, loc, state)
        }
    }
}

fn walk_fetch(
    fetch: &Fetch,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let loc = span_start_or(fetch.span(), fallback);
    if let Some(quantity) = &fetch.quantity {
        walk_expr(quantity, dialect, loc, state)?;
    }
    Ok(())
}

fn walk_named_window(
    def: &NamedWindowDefinition,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let loc = span_start_or(def.span(), fallback);
    match &def.1 {
        NamedWindowExpr::NamedWindow(_) => Ok(()),
        NamedWindowExpr::WindowSpec(spec) => walk_window_spec(spec, dialect, loc, state),
    }
}

fn walk_window_spec(
    spec: &WindowSpec,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    for expr in &spec.partition_by {
        walk_expr(expr, dialect, fallback, state)?;
    }
    for ob in &spec.order_by {
        walk_order_by_expr(ob, dialect, fallback, state)?;
    }
    if let Some(WindowFrame {
        start_bound,
        end_bound,
        ..
    }) = &spec.window_frame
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
        WindowFrameBound::CurrentRow => Ok(()),
        WindowFrameBound::Preceding(Some(expr)) | WindowFrameBound::Following(Some(expr)) => {
            walk_expr(expr, dialect, fallback, state)
        }
        WindowFrameBound::Preceding(None) | WindowFrameBound::Following(None) => Ok(()),
    }
}

fn walk_table_with_joins(
    twj: &TableWithJoins,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let loc = span_start_or(twj.span(), fallback);
    walk_table_factor(&twj.relation, dialect, loc, state)?;
    for join in &twj.joins {
        walk_join(join, dialect, loc, state)?;
    }
    Ok(())
}

fn walk_join(
    join: &Join,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let loc = span_start_or(join.span(), fallback);
    if join.global {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedQueryClause,
            loc,
            "GLOBAL JOIN is not allowed",
        ));
    }
    walk_table_factor(&join.relation, dialect, loc, state)?;
    let constraint = match &join.join_operator {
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
        JoinConstraint::Using(_) | JoinConstraint::Natural | JoinConstraint::None => Ok(()),
        JoinConstraint::UsingAlias(_, _) => Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            loc,
            "JOIN USING ... AS alias is not supported",
        )),
    }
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
            with_ordinality: _,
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
                check_table_function(name, &tf_args.args, dialect, loc, state)?;
            } else {
                check_table_name(name, dialect, loc)?;
                state.record_table(name);
            }
            let _ = alias;
            Ok(())
        }
        TableFactor::Function {
            lateral: _,
            name,
            args,
            with_ordinality: _,
            alias: _,
        } => check_table_function(name, args, dialect, loc, state),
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
            alias: _,
            array_exprs,
            with_offset: _,
            with_offset_alias: _,
            with_ordinality: _,
        } => {
            for expr in array_exprs {
                walk_expr(expr, dialect, loc, state)?;
            }
            Ok(())
        }
        TableFactor::NestedJoin {
            table_with_joins,
            alias: _,
        } => walk_table_with_joins(table_with_joins, dialect, loc, state),
        TableFactor::JsonTable {
            json_expr,
            json_path: _,
            columns: _,
            alias: _,
        } => {
            if !matches!(dialect, Dialect::MySql | Dialect::PostgreSql) {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "JSON_TABLE is only supported in MySQL and PostgreSQL",
                ));
            }
            walk_expr(json_expr, dialect, loc, state)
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
        name: _,
        quantity,
        seed,
        bucket,
        offset,
    } = inner.as_ref();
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
) -> Result<(), GuardError> {
    let loc = span_start_or(name.span(), fallback);
    let Some(parts) = normalized_object_parts(name) else {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedTableFunction,
            loc,
            "unsupported table function name",
        ));
    };

    if is_denied_function(dialect, &parts) {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedFunction,
            loc,
            format!("function '{}' is not allowed", parts.join(".")),
        ));
    }

    if !is_allowed_table_function(dialect, &parts) {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedTableFunction,
            loc,
            format!(
                "table function '{}' is not on the allow-list",
                parts.join(".")
            ),
        ));
    }

    for arg in args {
        walk_function_arg(arg, dialect, loc, state)?;
    }
    Ok(())
}

fn check_table_name(name: &ObjectName, dialect: Dialect, loc: Location) -> Result<(), GuardError> {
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
        if dialect == Dialect::DuckDb && looks_like_file_or_url(&ident.value) {
            return Err(GuardError::at_location(
                ErrorCode::DisallowedTableFactor,
                span_start_or(ident.span, loc),
                "file or URL replacement scans are not allowed",
            ));
        }
    }
    Ok(())
}

fn looks_like_file_or_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains('/')
        || lower.contains('\\')
        || lower.contains('*')
        || lower.contains('?')
        || lower.contains("://")
    {
        return true;
    }
    const EXTENSIONS: &[&str] = &[
        ".csv", ".tsv", ".parquet", ".pq", ".json", ".jsonl", ".ndjson", ".arrow", ".ipc", ".xlsx",
        ".xls", ".db", ".duckdb", ".sqlite", ".sqlite3", ".gz", ".zst", ".bz2", ".xz",
    ];
    EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

fn walk_expr(
    expr: &Expr,
    dialect: Dialect,
    fallback: Location,
    state: &mut WalkState,
) -> Result<(), GuardError> {
    let loc = span_start_or(expr.span(), fallback);
    match expr {
        Expr::Identifier(ident) => check_identifier(ident, dialect, loc),
        Expr::CompoundIdentifier(idents) => {
            if let Some(first) = idents.first() {
                check_identifier(first, dialect, loc)?;
            }
            Ok(())
        }
        Expr::CompoundFieldAccess { root, access_chain } => {
            walk_expr(root, dialect, loc, state)?;
            for access in access_chain {
                match access {
                    AccessExpr::Dot(inner) => walk_expr(inner, dialect, loc, state)?,
                    AccessExpr::Subscript(Subscript::Index { index }) => {
                        walk_expr(index, dialect, loc, state)?;
                    }
                    AccessExpr::Subscript(Subscript::Slice {
                        lower_bound,
                        upper_bound,
                        stride,
                    }) => {
                        if let Some(e) = lower_bound {
                            walk_expr(e, dialect, loc, state)?;
                        }
                        if let Some(e) = upper_bound {
                            walk_expr(e, dialect, loc, state)?;
                        }
                        if let Some(e) = stride {
                            walk_expr(e, dialect, loc, state)?;
                        }
                    }
                }
            }
            Ok(())
        }
        Expr::JsonAccess {
            value,
            path: JsonPath { path },
        } => {
            walk_expr(value, dialect, loc, state)?;
            for elem in path {
                match elem {
                    JsonPathElem::Dot { .. } => {}
                    JsonPathElem::Bracket { key } | JsonPathElem::ColonBracket { key } => {
                        walk_expr(key, dialect, loc, state)?;
                    }
                }
            }
            Ok(())
        }
        Expr::IsFalse(e)
        | Expr::IsNotFalse(e)
        | Expr::IsTrue(e)
        | Expr::IsNotTrue(e)
        | Expr::IsNull(e)
        | Expr::IsNotNull(e)
        | Expr::IsUnknown(e)
        | Expr::IsNotUnknown(e)
        | Expr::Nested(e) => walk_expr(e, dialect, loc, state),
        Expr::IsDistinctFrom(l, r) | Expr::IsNotDistinctFrom(l, r) => {
            walk_expr(l, dialect, loc, state)?;
            walk_expr(r, dialect, loc, state)
        }
        Expr::IsJson { expr, .. } | Expr::IsNormalized { expr, .. } => {
            walk_expr(expr, dialect, loc, state)
        }
        Expr::In {
            expr,
            target,
            negated: _,
            global,
        } => {
            if *global {
                return Err(GuardError::at_location(
                    ErrorCode::DisallowedExpr,
                    loc,
                    "GLOBAL IN is not allowed",
                ));
            }
            walk_expr(expr, dialect, loc, state)?;
            match target {
                InTarget::List(list) => {
                    for item in list {
                        walk_expr(item, dialect, loc, state)?;
                    }
                    Ok(())
                }
                InTarget::Subquery(subquery) => walk_query(subquery, dialect, loc, false, state),
                InTarget::Unnest(expr) => walk_expr(expr, dialect, loc, state),
                InTarget::Table { name, args } => {
                    if dialect != Dialect::Sqlite {
                        return Err(GuardError::at_location(
                            ErrorCode::UnsupportedSyntax,
                            loc,
                            "table name in IN target is only supported in SQLite",
                        ));
                    }
                    if let Some(tf_args) = args {
                        check_table_function(name, tf_args, dialect, loc, state)
                    } else {
                        check_table_name(name, dialect, loc)?;
                        state.record_table(name);
                        Ok(())
                    }
                }
            }
        }
        Expr::Between {
            expr,
            negated: _,
            low,
            high,
        } => {
            walk_expr(expr, dialect, loc, state)?;
            walk_expr(low, dialect, loc, state)?;
            walk_expr(high, dialect, loc, state)
        }
        Expr::BinaryOp { left, op, right } => {
            check_binary_operator(op, dialect, loc)?;
            walk_expr(left, dialect, loc, state)?;
            walk_expr(right, dialect, loc, state)
        }
        Expr::Like {
            expr,
            pattern,
            escape_char,
            any,
            ..
        }
        | Expr::ILike {
            expr,
            pattern,
            escape_char,
            any,
            ..
        } => {
            if *any {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "LIKE ANY is not supported in this dialect",
                ));
            }
            walk_expr(expr, dialect, loc, state)?;
            walk_expr(pattern, dialect, loc, state)?;
            if let Some(esc) = escape_char {
                walk_expr(esc, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::SimilarTo {
            expr,
            pattern,
            escape_char,
            ..
        } => {
            walk_expr(expr, dialect, loc, state)?;
            walk_expr(pattern, dialect, loc, state)?;
            if let Some(esc) = escape_char {
                walk_expr(esc, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::RLike { expr, pattern, .. } => {
            walk_expr(expr, dialect, loc, state)?;
            walk_expr(pattern, dialect, loc, state)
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
            check_binary_operator(compare_op, dialect, loc)?;
            walk_expr(left, dialect, loc, state)?;
            walk_expr(right, dialect, loc, state)
        }
        Expr::UnaryOp { op, expr } => {
            check_unary_operator(*op, loc)?;
            walk_expr(expr, dialect, loc, state)
        }
        Expr::Convert {
            is_try: _,
            expr,
            data_type,
            charset: _,
            target_before_value: _,
            styles,
        } => {
            walk_expr(expr, dialect, loc, state)?;
            if let Some(dt) = data_type {
                check_data_type(dt, loc)?;
            }
            for style in styles {
                walk_expr(style, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::Cast {
            kind,
            expr,
            data_type,
            format,
        } => {
            match kind {
                CastKind::Cast | CastKind::TryCast | CastKind::DoubleColon => {}
                CastKind::SafeCast => {
                    return Err(GuardError::at_location(
                        ErrorCode::UnsupportedSyntax,
                        loc,
                        "SAFE_CAST is not supported in this dialect",
                    ));
                }
            }
            if let Some(CastFormat::Value(v)) = format {
                walk_value(v, dialect, loc)?;
            }
            check_data_type(data_type, loc)?;
            walk_expr(expr, dialect, loc, state)
        }
        Expr::AtTimeZone {
            timestamp,
            time_zone,
        } => {
            walk_expr(timestamp, dialect, loc, state)?;
            walk_expr(time_zone, dialect, loc, state)
        }
        Expr::Extract { expr, .. } => walk_expr(expr, dialect, loc, state),
        Expr::Ceil { expr, field } | Expr::Floor { expr, field } => {
            if let CeilFloorKind::Scale(scale) = field {
                walk_value(scale, dialect, loc)?;
            }
            walk_expr(expr, dialect, loc, state)
        }
        Expr::Position { expr, r#in } => {
            walk_expr(expr, dialect, loc, state)?;
            walk_expr(r#in, dialect, loc, state)
        }
        Expr::Substring {
            expr,
            substring_from,
            substring_for,
            ..
        } => {
            walk_expr(expr, dialect, loc, state)?;
            if let Some(from) = substring_from {
                walk_expr(from, dialect, loc, state)?;
            }
            if let Some(for_len) = substring_for {
                walk_expr(for_len, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::Trim {
            trim_what,
            expr,
            trim_characters,
            ..
        } => {
            walk_expr(expr, dialect, loc, state)?;
            if let Some(what) = trim_what {
                walk_expr(what, dialect, loc, state)?;
            }
            if let Some(chars) = trim_characters {
                for ch in chars {
                    walk_expr(ch, dialect, loc, state)?;
                }
            }
            Ok(())
        }
        Expr::Overlay {
            expr,
            overlay_what,
            overlay_from,
            overlay_for,
        } => {
            walk_expr(expr, dialect, loc, state)?;
            walk_expr(overlay_what, dialect, loc, state)?;
            walk_expr(overlay_from, dialect, loc, state)?;
            if let Some(for_len) = overlay_for {
                walk_expr(for_len, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::Collate { expr, .. } => walk_expr(expr, dialect, loc, state),
        Expr::Value(val) => walk_value(val, dialect, loc),
        Expr::Prefixed { value, .. } => walk_expr(value, dialect, loc, state),
        Expr::TypedString(TypedString {
            data_type, value, ..
        }) => {
            check_data_type(data_type, loc)?;
            walk_value(value, dialect, loc)
        }
        Expr::Function(func) => walk_function(func, dialect, loc, state),
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            if let Some(op) = operand {
                walk_expr(op, dialect, loc, state)?;
            }
            for CaseWhen { condition, result } in conditions {
                walk_expr(condition, dialect, loc, state)?;
                walk_expr(result, dialect, loc, state)?;
            }
            if let Some(else_expr) = else_result {
                walk_expr(else_expr, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::Exists { subquery, .. } | Expr::Subquery(subquery) => {
            walk_query(subquery, dialect, loc, false, state)
        }
        Expr::GroupingSets(sets) | Expr::Cube(sets) | Expr::Rollup(sets) => {
            for set in sets {
                for item in set {
                    walk_expr(item, dialect, loc, state)?;
                }
            }
            Ok(())
        }
        Expr::Tuple(exprs) => {
            for item in exprs {
                walk_expr(item, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::Struct { values, fields } => {
            for StructField { field_type, .. } in fields {
                check_data_type(field_type, loc)?;
            }
            for val in values {
                walk_expr(val, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::Named { expr, .. } => walk_expr(expr, dialect, loc, state),
        Expr::Dictionary(fields) => {
            if dialect != Dialect::DuckDb {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "dictionary struct literal is only supported in DuckDB",
                ));
            }
            for DictionaryField { value, .. } in fields {
                walk_expr(value, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::Map(Map { entries }) => {
            if dialect != Dialect::DuckDb {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "MAP literal is only supported in DuckDB",
                ));
            }
            for MapEntry { key, value } in entries {
                walk_expr(key, dialect, loc, state)?;
                walk_expr(value, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::Array(Array { elem, .. }) => {
            for item in elem {
                walk_expr(item, dialect, loc, state)?;
            }
            Ok(())
        }
        Expr::Interval(Interval { value, .. }) => walk_expr(value, dialect, loc, state),
        Expr::MatchAgainst { match_value, .. } => {
            if dialect != Dialect::MySql {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "MATCH ... AGAINST is only supported in MySQL",
                ));
            }
            walk_value(match_value, dialect, loc)
        }
        Expr::Wildcard(_) | Expr::QualifiedWildcard(_, _) => Ok(()),
        Expr::Lambda(LambdaFunction { body, .. }) => {
            if dialect != Dialect::DuckDb {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "lambda expressions are only supported in DuckDB",
                ));
            }
            walk_expr(body, dialect, loc, state)
        }
        Expr::MemberOf(MemberOf { value, array }) => {
            if dialect != Dialect::MySql {
                return Err(GuardError::at_location(
                    ErrorCode::UnsupportedSyntax,
                    loc,
                    "MEMBER OF is only supported in MySQL",
                ));
            }
            walk_expr(value, dialect, loc, state)?;
            walk_expr(array, dialect, loc, state)
        }
        Expr::OuterJoin(_) | Expr::Prior(_) => Err(GuardError::at_location(
            ErrorCode::DisallowedExpr,
            loc,
            "expression syntax is not allowed",
        )),
    }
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
        | Value::DollarQuotedString(_)
        | Value::EscapedStringLiteral(_)
        | Value::UnicodeStringLiteral(_)
        | Value::SingleQuotedByteStringLiteral(_)
        | Value::HexStringLiteral(_)
        | Value::NationalStringLiteral(_)
        | Value::Boolean(_)
        | Value::Null => Ok(()),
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
    let loc = span_start_or(func.span(), fallback);
    let Some(parts) = normalized_object_parts(&func.name) else {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedFunction,
            loc,
            "unsupported function name",
        ));
    };

    if is_denied_function(dialect, &parts) {
        return Err(GuardError::at_location(
            ErrorCode::DisallowedFunction,
            loc,
            format!("function '{}' is not allowed", parts.join(".")),
        ));
    }

    if func.uses_odbc_syntax {
        return Err(GuardError::at_location(
            ErrorCode::UnsupportedSyntax,
            loc,
            "ODBC function syntax is not allowed",
        ));
    }

    walk_function_arguments(&func.parameters, dialect, loc, state)?;
    walk_function_arguments(&func.args, dialect, loc, state)?;

    for ob in &func.within_group {
        walk_order_by_expr(ob, dialect, loc, state)?;
    }
    if let Some(filter) = &func.filter {
        walk_expr(filter, dialect, loc, state)?;
    }
    if let Some(WindowType::WindowSpec(spec)) = &func.over {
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
        FunctionArguments::List(FunctionArgumentList { args, clauses, .. }) => {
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
                    FunctionArgumentClause::OnOverflow(_)
                    | FunctionArgumentClause::Separator(_)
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
        FunctionArgExpr::QualifiedWildcard(_) | FunctionArgExpr::Wildcard => Ok(()),
        FunctionArgExpr::WildcardWithOptions(opts) => {
            walk_wildcard_options(opts, dialect, fallback, state)
        }
    }
}

fn check_binary_operator(
    op: &BinaryOperator,
    dialect: Dialect,
    loc: Location,
) -> Result<(), GuardError> {
    match op {
        BinaryOperator::Assignment => Err(GuardError::at_location(
            ErrorCode::VariableAssignment,
            loc,
            "assignment operator ':=' is not allowed",
        )),
        BinaryOperator::Custom(_) | BinaryOperator::PGCustomBinaryOperator(_) => {
            Err(GuardError::at_location(
                ErrorCode::DisallowedOperator,
                loc,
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
        BinaryOperator::Match | BinaryOperator::Regexp | BinaryOperator::Glob
            if dialect == Dialect::Sqlite =>
        {
            Ok(())
        }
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
            if matches!(dialect, Dialect::PostgreSql | Dialect::DuckDb) {
                Ok(())
            } else {
                Err(GuardError::at_location(
                    ErrorCode::DisallowedOperator,
                    loc,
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
            loc,
            "operator is not allowed",
        )),
    }
}

fn check_unary_operator(op: UnaryOperator, loc: Location) -> Result<(), GuardError> {
    match op {
        UnaryOperator::Plus
        | UnaryOperator::Minus
        | UnaryOperator::Not
        | UnaryOperator::BitwiseNot
        | UnaryOperator::BangNot => Ok(()),
        UnaryOperator::PGAbs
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
            loc,
            "geometric unary operator is not allowed",
        )),
    }
}

fn check_data_type(_dt: &DataType, _loc: Location) -> Result<(), GuardError> {
    // DataType nodes appear in CAST/TypedString and contain no executable expressions.
    Ok(())
}

fn span_start_or(span: Span, fallback: Location) -> Location {
    if span.start.line > 0 && span.start.column > 0 {
        span.start
    } else {
        fallback
    }
}
