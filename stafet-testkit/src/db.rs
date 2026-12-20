//! A database per test, copied from a template that is migrated once per
//! set of migrations. Copying a template takes tens of milliseconds;
//! migrating from scratch would take far longer.

use std::sync::atomic::{AtomicU32, Ordering};

use sqlx::{AssertSqlSafe, Connection, PgConnection, PgPool, postgres::PgPoolOptions};
use tokio::sync::OnceCell;

/// The server to make databases on: `STAFET_TEST_DATABASE_URL`, else the
/// one `scripts/db.sh start` runs.
pub fn admin_url() -> String {
    std::env::var("STAFET_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://stafet@127.0.0.1:54329/postgres".into())
}

/// The same server, another database.
fn url_for(db: &str) -> String {
    let admin = admin_url();
    let (base, query) = admin
        .split_once('?')
        .map_or((admin.as_str(), None), |(b, q)| (b, Some(q)));
    let (server, _) = base.rsplit_once('/').expect("a database URL has a path");
    match query {
        Some(q) => format!("{server}/{db}?{q}"),
        None => format!("{server}/{db}"),
    }
}

async fn admin() -> PgConnection {
    PgConnection::connect(&admin_url())
        .await
        .unwrap_or_else(|e| {
            panic!(
                "cannot reach the test Postgres at {}: {e}; run scripts/db.sh start",
                admin_url()
            )
        })
}

/// An empty database with every feature's migrations applied, dropped
/// when this is dropped.
pub struct TestDb {
    name: String,
    url: String,
}

static TEMPLATE: OnceCell<String> = OnceCell::const_new();
static NEXT: AtomicU32 = AtomicU32::new(0);

impl TestDb {
    pub async fn new() -> Self {
        let template = TEMPLATE.get_or_init(make_template).await;
        let name = format!(
            "stafet_t_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let mut conn = admin().await;
        sqlx::query(AssertSqlSafe(format!(
            r#"create database "{name}" template "{template}""#
        )))
        .execute(&mut conn)
        .await
        .unwrap_or_else(|e| panic!("create {name}: {e}"));
        conn.close().await.ok();
        let url = url_for(&name);
        Self { name, url }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// A pool on this database, for tests that use the kernel directly.
    pub async fn pool(&self, size: u32) -> PgPool {
        PgPoolOptions::new()
            .max_connections(size)
            .connect(&self.url)
            .await
            .expect("connect to the test database")
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let name = std::mem::take(&mut self.name);
        // Drop runs outside async; a thread of its own can block.
        let done = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            if let Ok(rt) = rt {
                rt.block_on(async {
                    let mut conn = admin().await;
                    let sql = format!(r#"drop database if exists "{name}" with (force)"#);
                    if let Err(e) = sqlx::query(AssertSqlSafe(sql)).execute(&mut conn).await {
                        eprintln!("could not drop {name}: {e}");
                    }
                });
            }
        });
        let _ = done.join();
    }
}

/// Makes the template for the current migrations, once across every test
/// process running at the same time (an advisory lock), and drops older
/// ones nobody is using.
async fn make_template() -> String {
    let features = stafet_server::features();
    let refs: Vec<&dyn stafet_kernel::Feature> = features.iter().map(|f| f.as_ref()).collect();
    let name = format!("stafet_tpl_{:016x}", stafet_kernel::fingerprint(&refs));
    let mut conn = admin().await;
    sqlx::query("select pg_advisory_lock(1, 1000)")
        .execute(&mut conn)
        .await
        .expect("lock");
    let exists: bool =
        sqlx::query_scalar("select exists (select from pg_database where datname = $1)")
            .bind(&name)
            .fetch_one(&mut conn)
            .await
            .expect("look for the template");
    if !exists {
        let building = format!("{name}_building");
        for sql in [
            format!(r#"drop database if exists "{building}" with (force)"#),
            format!(r#"create database "{building}""#),
        ] {
            sqlx::query(AssertSqlSafe(sql))
                .execute(&mut conn)
                .await
                .expect("make the template");
        }
        {
            let mut t = PgConnection::connect(&url_for(&building))
                .await
                .expect("connect to the template");
            stafet_kernel::migrate(&mut t, &refs)
                .await
                .expect("migrate the template");
            t.close().await.ok();
        }
        // Renamed only once complete, so a half-made template is never used.
        let sql = format!(r#"alter database "{building}" rename to "{name}""#);
        sqlx::query(AssertSqlSafe(sql))
            .execute(&mut conn)
            .await
            .expect("name the template");
    }
    let old: Vec<String> = sqlx::query_scalar(
        "select datname from pg_database where datname like 'stafet\\_tpl\\_%' and datname <> $1",
    )
    .bind(&name)
    .fetch_all(&mut conn)
    .await
    .unwrap_or_default();
    for o in old {
        // Fails harmlessly if another build's tests are copying it now.
        let _ = sqlx::query(AssertSqlSafe(format!(r#"drop database "{o}""#)))
            .execute(&mut conn)
            .await;
    }
    sqlx::query("select pg_advisory_unlock(1, 1000)")
        .execute(&mut conn)
        .await
        .ok();
    conn.close().await.ok();
    name
}
