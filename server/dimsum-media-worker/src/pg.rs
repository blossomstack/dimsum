//! Native Postgres [`PgBackend`] for `dimsum-media-worker` backed by `tokio-postgres`
//! running on a dedicated OS thread so [`dimsum_core::db::Store`] calls remain synchronous
//! and safe to call from inside or outside a Tokio runtime.

use std::error::Error as StdError;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use dimsum_core::pg::{PgBackend, PgExec, PgStore, SqlRow, SqlValue};
use tokio_postgres::types::{IsNull, ToSql, Type, to_sql_checked};
use tokio_postgres::{NoTls, Row};

enum ActorReq {
    Query {
        sql: String,
        params: Vec<SqlValue>,
        reply: mpsc::SyncSender<Result<Vec<SqlRow>>>,
    },
    Execute {
        sql: String,
        params: Vec<SqlValue>,
        reply: mpsc::SyncSender<Result<u64>>,
    },
    Begin {
        reply: mpsc::SyncSender<Result<()>>,
    },
    Commit {
        reply: mpsc::SyncSender<Result<()>>,
    },
    Rollback {
        reply: mpsc::SyncSender<Result<()>>,
    },
}

struct PgActor {
    tx: mpsc::SyncSender<ActorReq>,
}

impl PgActor {
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorReq::Query {
                sql: sql.to_string(),
                params: params.to_vec(),
                reply,
            })
            .map_err(|_| anyhow!("postgres worker thread stopped"))?;
        rx.recv().map_err(|_| anyhow!("postgres worker thread dropped reply"))?
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorReq::Execute {
                sql: sql.to_string(),
                params: params.to_vec(),
                reply,
            })
            .map_err(|_| anyhow!("postgres worker thread stopped"))?;
        rx.recv().map_err(|_| anyhow!("postgres worker thread dropped reply"))?
    }

    fn begin(&self) -> Result<()> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorReq::Begin { reply })
            .map_err(|_| anyhow!("postgres worker thread stopped"))?;
        rx.recv().map_err(|_| anyhow!("postgres worker thread dropped reply"))?
    }

    fn commit(&self) -> Result<()> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorReq::Commit { reply })
            .map_err(|_| anyhow!("postgres worker thread stopped"))?;
        rx.recv().map_err(|_| anyhow!("postgres worker thread dropped reply"))?
    }

    fn rollback(&self) -> Result<()> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(ActorReq::Rollback { reply })
            .map_err(|_| anyhow!("postgres worker thread stopped"))?;
        rx.recv().map_err(|_| anyhow!("postgres worker thread dropped reply"))?
    }
}

/// Synchronous native Postgres backend implementing [`PgBackend`].
#[derive(Clone)]
pub struct NativePg {
    actor: Arc<Mutex<PgActor>>,
}

impl NativePg {
    pub fn connect(url: &str) -> Result<Self> {
        let url_owned = url.to_string();
        let (req_tx, req_rx) = mpsc::sync_channel::<ActorReq>(64);
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<()>>(1);

        std::thread::Builder::new()
            .name("dimsum-pg".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = init_tx.send(Err(anyhow!("building postgres runtime: {e}")));
                        return;
                    }
                };
                rt.block_on(actor_loop(url_owned, req_rx, init_tx));
            })
            .context("spawning postgres worker thread")?;

        init_rx
            .recv()
            .map_err(|_| anyhow!("postgres worker thread exited during connect"))??;

        Ok(Self {
            actor: Arc::new(Mutex::new(PgActor { tx: req_tx })),
        })
    }
}

/// Connect to Postgres and run idempotent schema migrations.
pub fn open(url: &str) -> Result<PgStore<NativePg>> {
    let backend = NativePg::connect(url)?;
    let store = PgStore::new(backend);
    store.migrate()?;
    Ok(store)
}

impl PgExec for NativePg {
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>> {
        let actor = self.actor.lock().unwrap_or_else(|e| e.into_inner());
        actor.query(sql, params)
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64> {
        let actor = self.actor.lock().unwrap_or_else(|e| e.into_inner());
        actor.execute(sql, params)
    }
}

struct TxExec<'a>(&'a PgActor);

impl PgExec for TxExec<'_> {
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<SqlRow>> {
        self.0.query(sql, params)
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<u64> {
        self.0.execute(sql, params)
    }
}

impl PgBackend for NativePg {
    fn in_tx<T>(&self, f: impl FnOnce(&dyn PgExec) -> Result<T>) -> Result<T> {
        let actor = self.actor.lock().unwrap_or_else(|e| e.into_inner());
        actor.begin()?;
        let tx = TxExec(&actor);
        match f(&tx) {
            Ok(val) => {
                actor.commit()?;
                Ok(val)
            }
            Err(err) => {
                let _ = actor.rollback();
                Err(err)
            }
        }
    }
}

async fn connect_client(url: &str) -> Result<tokio_postgres::Client> {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .with_context(|| "connecting to Postgres")?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            tracing::warn!("postgres connection closed: {e}");
        }
    });
    Ok(client)
}

async fn actor_loop(
    url: String,
    rx: mpsc::Receiver<ActorReq>,
    init_tx: mpsc::SyncSender<Result<()>>,
) {
    let mut client = match connect_client(&url).await {
        Ok(c) => {
            let _ = init_tx.send(Ok(()));
            c
        }
        Err(e) => {
            let _ = init_tx.send(Err(e));
            return;
        }
    };

    let mut in_tx = false;

    while let Ok(req) = rx.recv() {
        // Reconnect outside a transaction if the connection dropped.
        if !in_tx && client.is_closed() {
            match connect_client(&url).await {
                Ok(c) => client = c,
                Err(e) => {
                    reply_err(req, e);
                    continue;
                }
            }
        }

        match req {
            ActorReq::Query { sql, params, reply } => {
                let res = run_query(&client, &sql, params).await;
                let _ = reply.send(res);
            }
            ActorReq::Execute { sql, params, reply } => {
                let res = run_execute(&client, &sql, params).await;
                let _ = reply.send(res);
            }
            ActorReq::Begin { reply } => {
                let res = client
                    .batch_execute("BEGIN")
                    .await
                    .context("BEGIN transaction");
                if res.is_ok() {
                    in_tx = true;
                }
                let _ = reply.send(res);
            }
            ActorReq::Commit { reply } => {
                in_tx = false;
                let res = client
                    .batch_execute("COMMIT")
                    .await
                    .context("COMMIT transaction");
                let _ = reply.send(res);
            }
            ActorReq::Rollback { reply } => {
                in_tx = false;
                let res = client
                    .batch_execute("ROLLBACK")
                    .await
                    .context("ROLLBACK transaction");
                let _ = reply.send(res);
            }
        }
    }
}

fn reply_err(req: ActorReq, err: anyhow::Error) {
    match req {
        ActorReq::Query { reply, .. } => {
            let _ = reply.send(Err(err));
        }
        ActorReq::Execute { reply, .. } => {
            let _ = reply.send(Err(err));
        }
        ActorReq::Begin { reply } | ActorReq::Commit { reply } | ActorReq::Rollback { reply } => {
            let _ = reply.send(Err(err));
        }
    }
}

async fn run_query(
    client: &tokio_postgres::Client,
    sql: &str,
    params: Vec<SqlValue>,
) -> Result<Vec<SqlRow>> {
    let wrapped: Vec<PgParam> = params.into_iter().map(PgParam).collect();
    let refs: Vec<&(dyn ToSql + Sync)> = wrapped.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
    let rows = client
        .query(sql, &refs)
        .await
        .with_context(|| format!("postgres query failed: {sql}"))?;
    rows.iter().map(convert_row).collect()
}

async fn run_execute(
    client: &tokio_postgres::Client,
    sql: &str,
    params: Vec<SqlValue>,
) -> Result<u64> {
    let wrapped: Vec<PgParam> = params.into_iter().map(PgParam).collect();
    let refs: Vec<&(dyn ToSql + Sync)> = wrapped.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
    client
        .execute(sql, &refs)
        .await
        .with_context(|| format!("postgres execute failed: {sql}"))
}

fn convert_row(row: &Row) -> Result<SqlRow> {
    let mut out = Vec::with_capacity(row.len());
    for i in 0..row.len() {
        out.push(convert_col(row, i)?);
    }
    Ok(out)
}

fn convert_col(row: &Row, i: usize) -> Result<SqlValue> {
    let ty = row.columns()[i].type_();
    fn get<'a, T: tokio_postgres::types::FromSql<'a>>(
        row: &'a Row,
        i: usize,
        f: impl FnOnce(T) -> SqlValue,
    ) -> Result<SqlValue> {
        Ok(row
            .try_get::<_, Option<T>>(i)
            .with_context(|| format!("decoding postgres column {i}"))?
            .map(f)
            .unwrap_or(SqlValue::Null))
    }

    if *ty == Type::BOOL {
        get(row, i, SqlValue::Bool)
    } else if *ty == Type::INT2 {
        get(row, i, |v: i16| SqlValue::Int32(v.into()))
    } else if *ty == Type::INT4 {
        get(row, i, SqlValue::Int32)
    } else if *ty == Type::INT8 {
        get(row, i, SqlValue::Int64)
    } else if *ty == Type::OID {
        get(row, i, |v: u32| SqlValue::Int64(v.into()))
    } else if *ty == Type::FLOAT4 {
        get(row, i, |v: f32| SqlValue::Float64(v.into()))
    } else if *ty == Type::FLOAT8 {
        get(row, i, SqlValue::Float64)
    } else if [Type::TEXT, Type::VARCHAR, Type::BPCHAR, Type::NAME].contains(ty) {
        get(row, i, SqlValue::Text)
    } else if *ty == Type::BYTEA {
        get(row, i, SqlValue::Bytes)
    } else if *ty == Type::TIMESTAMPTZ || *ty == Type::TIMESTAMP {
        get(row, i, |t: SystemTime| SqlValue::Timestamp(micros(t)))
    } else {
        Err(anyhow!("unsupported postgres column type: {ty}"))
    }
}

fn micros(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_micros() as i64,
        Err(e) => -(e.duration().as_micros() as i64),
    }
}

fn from_micros(us: i64) -> SystemTime {
    if us >= 0 {
        UNIX_EPOCH + Duration::from_micros(us as u64)
    } else {
        UNIX_EPOCH - Duration::from_micros(us.unsigned_abs())
    }
}

#[derive(Debug)]
struct PgParam(SqlValue);

type ToSqlResult = std::result::Result<IsNull, Box<dyn StdError + Sync + Send>>;

impl ToSql for PgParam {
    fn to_sql(&self, ty: &Type, out: &mut tokio_postgres::types::private::BytesMut) -> ToSqlResult {
        match &self.0 {
            SqlValue::Null => Ok(IsNull::Yes),
            SqlValue::Bool(b) => b.to_sql_checked(ty, out),
            SqlValue::Int32(v) => encode_int(i64::from(*v), ty, out),
            SqlValue::Int64(v) => encode_int(*v, ty, out),
            SqlValue::Float64(v) if *ty == Type::FLOAT4 => (*v as f32).to_sql_checked(ty, out),
            SqlValue::Float64(v) => v.to_sql_checked(ty, out),
            SqlValue::Text(s) => s.to_sql_checked(ty, out),
            SqlValue::Bytes(b) => b.to_sql_checked(ty, out),
            SqlValue::Timestamp(us) => from_micros(*us).to_sql_checked(ty, out),
        }
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    to_sql_checked!();
}

fn encode_int(
    v: i64,
    ty: &Type,
    out: &mut tokio_postgres::types::private::BytesMut,
) -> ToSqlResult {
    if *ty == Type::INT2 {
        i16::try_from(v)?.to_sql_checked(ty, out)
    } else if *ty == Type::INT4 {
        i32::try_from(v)?.to_sql_checked(ty, out)
    } else if *ty == Type::FLOAT8 {
        (v as f64).to_sql_checked(ty, out)
    } else {
        v.to_sql_checked(ty, out)
    }
}
