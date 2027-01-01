//! [`PgBackend`] over wisp's host-mediated Postgres, `wisp:sql@1.0.0` (contract v1 §5).

use anyhow::{Result, anyhow};
use dimsum_core::pg::{PgBackend, PgExec, SqlRow, SqlValue};

wit_bindgen::generate!({
    path: "wit/wisp-sql",
    world: "sql-guest",
});

use wisp::sql::sql::{Connection, Transaction, open};
use wisp::sql::types::{Error, QueryResult, Value};

/// A `capabilities.databases` connection name. Each call opens it (a host-side lookup);
/// the host pools the sessions.
pub struct WispPg {
    name: String,
}

impl WispPg {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }

    fn conn(&self) -> Result<Connection> {
        open(&self.name).map_err(|e| err(&e, "open"))
    }
}

fn err(e: &Error, what: &str) -> anyhow::Error {
    match &e.sqlstate {
        Some(state) => anyhow!("wisp:sql {what}: {:?} (SQLSTATE {state})", e.code),
        None => anyhow!("wisp:sql {what}: {:?}", e.code),
    }
}

fn to_wit(v: &SqlValue) -> Value {
    match v {
        SqlValue::Null => Value::Null,
        SqlValue::Bool(b) => Value::Boolean(*b),
        SqlValue::Int32(n) => Value::Int32(*n),
        SqlValue::Int64(n) => Value::Int64(*n),
        SqlValue::Float64(f) => Value::Float64(*f),
        SqlValue::Text(s) => Value::Text(s.clone()),
        SqlValue::Bytes(b) => Value::Bytes(b.clone()),
        SqlValue::Timestamp(us) => Value::Timestamp(*us),
    }
}

fn from_wit(v: Value) -> SqlValue {
    match v {
        Value::Null => SqlValue::Null,
        Value::Boolean(b) => SqlValue::Bool(b),
        Value::Int32(n) => SqlValue::Int32(n),
        Value::Int64(n) => SqlValue::Int64(n),
        Value::Float64(f) => SqlValue::Float64(f),
        Value::Text(s) => SqlValue::Text(s),
        Value::Bytes(b) => SqlValue::Bytes(b),
        Value::Timestamp(us) => SqlValue::Timestamp(us),
    }
}

fn params(p: &[SqlValue]) -> Vec<Value> {
    p.iter().map(to_wit).collect()
}

fn rows(r: QueryResult) -> Vec<SqlRow> {
    r.rows.into_iter().map(|row| row.into_iter().map(from_wit).collect()).collect()
}

impl PgExec for WispPg {
    fn query(&self, sql: &str, p: &[SqlValue]) -> Result<Vec<SqlRow>> {
        Ok(rows(self.conn()?.query(sql, &params(p)).map_err(|e| err(&e, "query"))?))
    }

    fn execute(&self, sql: &str, p: &[SqlValue]) -> Result<u64> {
        self.conn()?.execute(sql, &params(p)).map_err(|e| err(&e, "execute"))
    }
}

struct Tx<'a>(&'a Transaction);

impl PgExec for Tx<'_> {
    fn query(&self, sql: &str, p: &[SqlValue]) -> Result<Vec<SqlRow>> {
        Ok(rows(self.0.query(sql, &params(p)).map_err(|e| err(&e, "query"))?))
    }

    fn execute(&self, sql: &str, p: &[SqlValue]) -> Result<u64> {
        self.0.execute(sql, &params(p)).map_err(|e| err(&e, "execute"))
    }
}

impl PgBackend for WispPg {
    fn in_tx<T>(&self, f: impl FnOnce(&dyn PgExec) -> Result<T>) -> Result<T> {
        let tx = self.conn()?.begin().map_err(|e| err(&e, "begin"))?;
        match f(&Tx(&tx)) {
            Ok(v) => {
                Transaction::commit(tx).map_err(|e| err(&e, "commit"))?;
                Ok(v)
            }
            Err(e) => {
                let _ = Transaction::rollback(tx);
                Err(e)
            }
        }
    }
}
