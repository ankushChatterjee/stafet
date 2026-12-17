//! Each feature's numbered SQL, applied once, in order, by whichever copy
//! gets the lock first. Migrations only add, because the last release
//! still runs while one is applied.

use sqlx::{Connection, PgConnection, Row};

use crate::{Error, Feature, Result, locks};

/// One step of a feature's schema. `number` starts at 1 and has no gaps.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub number: i32,
    pub name: &'static str,
    pub sql: &'static str,
}

const LEDGER: &str = "
    create table if not exists schema_migrations (
        feature    text not null,
        number     int not null,
        name       text not null,
        checksum   bytea not null,
        applied_at timestamptz not null default clock_timestamp(),
        primary key (feature, number)
    )";

/// Applies what is missing, feature by feature, under a session advisory
/// lock so that copies starting together take turns. Then, still under the
/// lock, makes sure new transaction IDs are above the log's
/// (`log::fix_xid_offset`). Refuses to start if
/// an applied migration's SQL has changed since: that is a bug to fix in
/// the code, never in the database.
/// The kernel's own migrations come first.
pub async fn migrate(conn: &mut PgConnection, features: &[&dyn Feature]) -> Result<usize> {
    let kernel = crate::schema::Kernel;
    let mut all: Vec<&dyn Feature> = vec![&kernel];
    all.extend_from_slice(features);
    let features = &all[..];
    sqlx::query("select pg_advisory_lock($1, $2)")
        .bind(locks::KERNEL)
        .bind(locks::MIGRATIONS)
        .execute(&mut *conn)
        .await?;
    let mut out = apply_all(conn, features).await;
    if out.is_ok()
        && let Err(e) = restore_check(conn).await
    {
        out = Err(e);
    }
    // Unlock even on failure; the connection may be reused by a pool.
    sqlx::query("select pg_advisory_unlock($1, $2)")
        .bind(locks::KERNEL)
        .bind(locks::MIGRATIONS)
        .execute(&mut *conn)
        .await?;
    out
}

/// Run where only one copy runs it: after a restore, shift transaction IDs.
async fn restore_check(conn: &mut PgConnection) -> Result<()> {
    if let Some(offset) = crate::log::fix_xid_offset(conn).await? {
        tracing::warn!(
            offset,
            "transaction IDs were behind the log's, as after a restore; shifted them"
        );
    }
    Ok(())
}

async fn apply_all(conn: &mut PgConnection, features: &[&dyn Feature]) -> Result<usize> {
    sqlx::raw_sql(LEDGER).execute(&mut *conn).await?;
    let mut applied = 0;
    let mut names = std::collections::HashSet::new();
    for f in features {
        if !names.insert(f.name()) {
            return Err(Error::internal(format!(
                "two features are named {}",
                f.name()
            )));
        }
        for (i, m) in f.migrations().iter().enumerate() {
            if usize::try_from(m.number).ok() != Some(i + 1) {
                return Err(Error::internal(format!(
                    "{} migration {} ({}) is out of order; numbers start at 1 with no gaps",
                    f.name(),
                    m.number,
                    m.name
                )));
            }
            if apply_one(conn, f.name(), m).await? {
                applied += 1;
                tracing::info!(
                    feature = f.name(),
                    number = m.number,
                    name = m.name,
                    "migrated"
                );
            }
        }
    }
    Ok(applied)
}

/// True if it ran now, false if it had run before with the same SQL.
async fn apply_one(conn: &mut PgConnection, feature: &str, m: &Migration) -> Result<bool> {
    let row = sqlx::query(
        "select checksum = sha256(convert_to($3, 'UTF8')) as same
         from schema_migrations where feature = $1 and number = $2",
    )
    .bind(feature)
    .bind(m.number)
    .bind(m.sql)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(row) = row {
        if row.get::<bool, _>("same") {
            return Ok(false);
        }
        return Err(Error::internal(format!(
            "{feature} migration {} ({}) was changed after it was applied; \
             add a new migration instead of editing one",
            m.number, m.name
        )));
    }
    let mut tx = conn.begin().await?;
    sqlx::raw_sql(m.sql).execute(&mut *tx).await.map_err(|e| {
        Error::internal(format!(
            "{feature} migration {} ({}): {e}",
            m.number, m.name
        ))
    })?;
    sqlx::query(
        "insert into schema_migrations (feature, number, name, checksum)
         values ($1, $2, $3, sha256(convert_to($4, 'UTF8')))",
    )
    .bind(feature)
    .bind(m.number)
    .bind(m.name)
    .bind(m.sql)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// A fingerprint of every migration, the kernel's included, so a test
/// template database can be reused until any of them changes.
pub fn fingerprint(features: &[&dyn Feature]) -> u64 {
    let kernel = crate::schema::Kernel;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for x in b {
            h ^= u64::from(*x);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for f in std::iter::once(&kernel as &dyn Feature).chain(features.iter().copied()) {
        eat(f.name().as_bytes());
        for m in f.migrations() {
            eat(&m.number.to_le_bytes());
            eat(m.sql.as_bytes());
        }
    }
    h
}
