//! Files: uploaded once, attached to messages, and readable by whoever can
//! read a message that has one. Kept in an object store (a folder by
//! default, S3 by URL); the database holds what they are and where.

mod routes;

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use axum::{Extension, Router, routing::get};
use object_store::{ObjectStore, ObjectStoreExt, local::LocalFileSystem, path::Path};
use stafet_kernel::{Actor, BoxFuture, Config, Ctx, Error, Feature, Migration, Result, Sweep, Tx};
use stafet_proto::{ChannelPath, Id, IdKind};
use uuid::Uuid;

/// The store `STAFET_FILES` names, opened at first use, so a copy that
/// never sees a file makes no folder.
type Store = Arc<OnceLock<Arc<dyn ObjectStore>>>;

#[derive(Default)]
pub struct Files {
    store: Store,
}

static MIGRATIONS: &[Migration] = &[Migration {
    number: 1,
    name: "files, and which messages have them",
    sql: "
create table files (
    id           uuid primary key,
    channel      text not null,
    uploader     text not null,
    name         text,
    size         bigint not null,
    content_type text,
    sha256       bytea not null,
    created_at   timestamptz not null default now()
);
create index files_by_age on files (created_at);

create table message_files (
    message  uuid not null references messages (id),
    file     uuid not null references files (id),
    position int not null,
    primary key (message, file)
);
create index message_files_by_file on message_files (file);
",
}];

impl Feature for Files {
    fn name(&self) -> &'static str {
        "files"
    }

    fn migrations(&self) -> &'static [Migration] {
        MIGRATIONS
    }

    fn routes(&self) -> Router<Ctx> {
        Router::new()
            .route("/files", axum::routing::post(routes::upload))
            .route("/files/{id}", get(routes::download))
            .layer(Extension(self.store.clone()))
    }

    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> {
        vec![Arc::new(Unattached(self.store.clone()))]
    }
}

/// The store `STAFET_FILES` names: `s3://bucket/prefix`, with credentials
/// from the usual AWS variables, or else a folder, made if missing.
fn open(config: &Config) -> Result<Arc<dyn ObjectStore>> {
    let bad = |e: object_store::Error| Error::invalid(format!("STAFET_FILES: {e}"));
    if config.files.starts_with("s3://") {
        let s3 = object_store::aws::AmazonS3Builder::from_env()
            .with_url(&config.files)
            .build()
            .map_err(bad)?;
        return Ok(Arc::new(s3));
    }
    let dir = config
        .files
        .strip_prefix("file://")
        .unwrap_or(&config.files);
    std::fs::create_dir_all(dir).map_err(|e| Error::invalid(format!("STAFET_FILES {dir}: {e}")))?;
    Ok(Arc::new(
        LocalFileSystem::new_with_prefix(dir).map_err(bad)?,
    ))
}

fn store<'a>(config: &Config, s: &'a Store) -> Result<&'a Arc<dyn ObjectStore>> {
    if let Some(store) = s.get() {
        return Ok(store);
    }
    let opened = open(config)?;
    Ok(s.get_or_init(|| opened))
}

/// Where a file's bytes are: named by its ID alone, never by anything a
/// caller wrote.
fn path(id: Uuid) -> Path {
    Path::from(format!("files/{}", id.simple()))
}

/// Attaches files to a message being posted in `tx`. Each must have been
/// uploaded by the message's author, to the message's channel.
pub async fn attach(
    tx: &mut Tx,
    actor: &Actor,
    channel: &ChannelPath,
    message: Id,
    files: &[Id],
) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    if files.len() > 20 {
        return Err(Error::invalid("a message has at most 20 files"));
    }
    let ids: Vec<Uuid> = files.iter().map(Id::uuid).collect();
    if (1..ids.len()).any(|i| ids[..i].contains(&ids[i])) {
        return Err(Error::invalid("a file is attached once per message"));
    }
    // Locked so the sweep cannot delete one while it is being attached.
    let found: Vec<(Uuid, String, String)> =
        sqlx::query_as("select id, uploader, channel from files where id = any($1) for key share")
            .bind(&ids)
            .fetch_all(&mut **tx)
            .await?;
    for f in files {
        let ok = found.iter().any(|(id, by, ch)| {
            *id == f.uuid() && *by == actor.principal.to_string() && ch == channel.as_str()
        });
        if f.kind() != IdKind::File || !ok {
            return Err(Error::invalid(format!(
                "{f} is not a file {} uploaded to {channel}",
                actor.principal
            ))
            .with_hint("upload it with POST /v1/files?channel=, then post"));
        }
    }
    sqlx::query(
        "insert into message_files (message, file, position)
         select $1, f, p::int - 1 from unnest($2::uuid[]) with ordinality as u(f, p)
         on conflict do nothing",
    )
    .bind(message.uuid())
    .bind(&ids)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Deletes files nobody attached within a day of their upload.
struct Unattached(Store);

impl Sweep for Unattached {
    fn name(&self) -> &'static str {
        "files.unattached"
    }

    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            // Rows first, in their own transaction: an attach that holds a
            // row's lock is skipped, and one that comes after finds no row.
            let gone: Vec<Uuid> = sqlx::query_scalar(
                "delete from files where id in (
                     select id from files f
                     where created_at < now() - interval '1 day'
                       and not exists (select 1 from message_files m where m.file = f.id)
                     limit 100 for update skip locked)
                 returning id",
            )
            .fetch_all(ctx.pool())
            .await?;
            if gone.is_empty() {
                return Ok(0);
            }
            let store = store(ctx.config(), &self.0)?;
            for id in &gone {
                match store.delete(&path(*id)).await {
                    Ok(()) | Err(object_store::Error::NotFound { .. }) => {}
                    Err(e) => {
                        tracing::warn!(file = %id, error = %e, "could not delete a file's bytes")
                    }
                }
            }
            Ok(gone.len())
        })
    }

    fn every(&self) -> Option<Duration> {
        Some(Duration::from_secs(300))
    }
}
