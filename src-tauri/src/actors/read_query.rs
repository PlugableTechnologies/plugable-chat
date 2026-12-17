use serde_json::Value;
use sqlparser::{
    ast::{Expr, Query, SetExpr, Statement, TableFactor, Visit, Visitor},
    dialect::GenericDialect,
    parser::Parser,
};
use std::ops::ControlFlow;

const BLOCKED: &str = "Only a single read-only SELECT with supported analysis functions is allowed.";

fn reads_rows(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(select) => select.into.is_none(),
        SetExpr::Query(_) | SetExpr::Values(_) => true,
        SetExpr::SetOperation { left, right, .. } => reads_rows(left) && reads_rows(right),
        _ => false,
    }
}

struct ReadQuery;

impl Visitor for ReadQuery {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if !reads_rows(&query.body) || !query.locks.is_empty() || query.settings.is_some()
            || !query.pipe_operators.is_empty() || query.for_clause.is_some() || query.format_clause.is_some()
        {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, table: &TableFactor) -> ControlFlow<()> {
        match table {
            TableFactor::Table { args: None, .. } | TableFactor::Derived { .. } |
            TableFactor::NestedJoin { .. } | TableFactor::UNNEST { .. } => ControlFlow::Continue(()),
            _ => ControlFlow::Break(()),
        }
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if let Expr::Function(f) = expr {
            // A SELECT can still invoke a stored procedure or write a file.
            match f.name.to_string().to_ascii_lowercase().as_str() {
                "abs" | "avg" | "ceil" | "ceiling" | "coalesce" | "concat" | "count" | "countif"
                | "date" | "datetime" | "date_trunc" | "date_part" | "date_diff" | "date_add"
                | "date_sub" | "dense_rank" | "floor" | "format_date" | "group_concat" | "if"
                | "ifnull" | "instr" | "julianday" | "lag" | "lead" | "length" | "lower" | "max"
                | "min" | "month" | "monthname" | "now" | "nullif" | "rank" | "replace" | "round"
                | "row_number" | "safe_divide" | "strftime" | "string_agg" | "substr" | "substring"
                | "sum" | "time" | "to_char" | "trim" | "typeof" | "upper" | "year" => (),
                _ => return ControlFlow::Break(()),
            }
        }
        ControlFlow::Continue(())
    }
}

pub(super) fn check(sql: &str) -> Result<(), String> {
    // Executable MySQL comments can be discarded by a generic parser.
    if sql.contains("/*") || sql.contains('\\') || sql.len() > 65_536 {
        return Err(BLOCKED.into());
    }
    let statements = Parser::parse_sql(&GenericDialect {}, sql).map_err(|_| BLOCKED.to_owned())?;
    if let [Statement::Query(q)] = statements.as_slice() {
        if q.visit(&mut ReadQuery).is_continue() {
            return Ok(());
        }
    }
    Err(BLOCKED.into())
}

pub(super) fn check_tool(tool: &str, args: &Value) -> Result<(), String> {
    match tool {
        "list_dataset_ids" | "bigquery-list-datasets" | "bigquery-list-dataset-ids"
        | "list_table_ids" | "bigquery-list-table-ids" | "bigquery-list-tables"
        | "spanner-list-tables" | "spanner-list-databases" | "get_table_info" | "bigquery-get-table-info" => Ok(()),
        "sqlite-sql" | "mysql-sql" | "spanner-sql" | "postgres-sql" | "sql_select"
        | "execute_sql" | "bigquery-execute-sql" if args.as_object().is_some_and(|a| a.len() == 1) => {
            let sql = args.get("sql").and_then(Value::as_str).ok_or(BLOCKED)?;
            if tool == "sqlite-sql" && sql.strip_prefix("PRAGMA table_info('")
                .and_then(|v| v.strip_suffix("')")).is_some_and(|name| !name.replace("''", "").contains('\'')) {
                return Ok(());
            }
            check(sql)
        }
        _ => Err(BLOCKED.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_analysis_and_schema_discovery() {
        for sql in ["SELECT COUNT(*) FROM chicago_crimes;", "SELECT 'delete' AS label",
            "WITH t AS (SELECT 1 AS value) SELECT SUM(value) FROM t",
            "SELECT strftime('%m', date), count(*) FROM chicago_crimes GROUP BY 1",
            "SELECT COUNT(*) FROM `project.dataset.table`"] {
            assert!(check(sql).is_ok(), "{sql}");
        }
        assert!(check_tool("sqlite-sql", &json!({"sql":"PRAGMA table_info('books')"})).is_ok());
    }

    #[test]
    fn rejects_mutation_even_inside_queries_or_alternate_tool_calls() {
        for sql in ["DELETE FROM data", "SELECT 1; DROP TABLE data", "SELECT * INTO copy FROM data",
            "WITH t AS (DELETE FROM data RETURNING *) SELECT * FROM t", "SELECT * FROM data FOR UPDATE",
            "SELECT nextval('counter')", "SELECT load_extension('library')", "SELECT 1 /*! INTO OUTFILE 'x' */",
            "SELECT * FROM dangerous()", "PRAGMA writable_schema=ON", "ATTACH DATABASE 'x' AS x"] {
            assert!(check(sql).is_err(), "{sql}");
        }
        assert!(check_tool("delete-row", &json!({})).is_err());
        assert!(check_tool("sqlite-sql", &json!({"sql":"SELECT 1", "query":"DELETE FROM data"})).is_err());
        assert!(check_tool("sqlite-sql", &json!({"sql":"PRAGMA table_info('a'); DROP TABLE t; --')"})).is_err());
    }
}
