//! The channel transaction: the only way to write. It takes its advisory
//! locks before its first write, so the transaction has no ID while it
//! waits. Within a channel, lock order, transaction ID order and commit
//! order are then the same, which is what lets the log cursor never skip.

use std::ops::{Deref, DerefMut};

use sqlx::{PgConnection, Postgres, Transaction};
use stafet_proto::{ChannelPath, Principal};

use crate::{
    Ctx, Error, Result,
    locks::{self},
    log::{self, LogEvent, NewEvent},
};

/// A transaction holding locks on some agents and channels. Use it as a
/// connection (`&mut *tx`) for a feature's own rows, and `append` for events.
/// Dropping it without `commit` rolls back.
pub struct Tx {
    inner: Transaction<'static, Postgres>,
    ctx: Ctx,
    channels: Vec<ChannelPath>,
    agents: Vec<Principal>,
    appended: bool,
    kick_sweeps: bool,
    /// The `Idempotency-Key` this write claimed, to store its answer under.
    pub(crate) idempotency: Option<(String, String)>,
}

impl Ctx {
    /// A transaction that holds these channels' locks.
    pub async fn begin<'a>(
        &self,
        channels: impl IntoIterator<Item = &'a ChannelPath>,
    ) -> Result<Tx> {
        self.begin_for(std::iter::empty(), channels).await
    }

    /// A transaction that locks nothing, for rows outside every channel
    /// (grants, teams). It cannot append events.
    pub async fn begin_unlocked(&self) -> Result<Tx> {
        self.open(std::iter::empty(), std::iter::empty()).await
    }

    /// A transaction that holds these agents' locks and then these
    /// channels', each sorted: the one lock order, so writes cannot deadlock.
    pub async fn begin_for<'a>(
        &self,
        agents: impl IntoIterator<Item = &'a Principal>,
        channels: impl IntoIterator<Item = &'a ChannelPath>,
    ) -> Result<Tx> {
        let mut tx = self.open(agents, channels).await?;
        for (ns, key) in tx.lock_keys() {
            sqlx::query("select pg_advisory_xact_lock($1, $2)")
                .bind(ns)
                .bind(key)
                .execute(&mut *tx.inner)
                .await?;
        }
        Ok(tx)
    }

    /// Like `begin`, but gives up at once, with `None`, if another
    /// transaction holds any of the locks. For sweeps, which come back later.
    pub async fn try_begin<'a>(
        &self,
        channels: impl IntoIterator<Item = &'a ChannelPath>,
    ) -> Result<Option<Tx>> {
        let mut tx = self.open(std::iter::empty(), channels).await?;
        for (ns, key) in tx.lock_keys() {
            let got: bool = sqlx::query_scalar("select pg_try_advisory_xact_lock($1, $2)")
                .bind(ns)
                .bind(key)
                .fetch_one(&mut *tx.inner)
                .await?;
            if !got {
                return Ok(None);
            }
        }
        Ok(Some(tx))
    }

    async fn open<'a>(
        &self,
        agents: impl IntoIterator<Item = &'a Principal>,
        channels: impl IntoIterator<Item = &'a ChannelPath>,
    ) -> Result<Tx> {
        Ok(Tx {
            inner: self.pool().begin().await?,
            ctx: self.clone(),
            channels: channels.into_iter().cloned().collect(),
            agents: agents.into_iter().cloned().collect(),
            appended: false,
            kick_sweeps: false,
            idempotency: None,
        })
    }
}

impl Tx {
    fn lock_keys(&self) -> Vec<(i32, i32)> {
        let agents: Vec<String> = self.agents.iter().map(ToString::to_string).collect();
        locks::ordered(
            agents.iter().map(String::as_str),
            self.channels.iter().map(ChannelPath::as_str),
        )
    }

    /// Appends an event to a channel this transaction locked. Refuses any
    /// other channel: an unlocked append could commit out of order.
    pub async fn append(&mut self, event: NewEvent<'_>) -> Result<LogEvent> {
        if !self.channels.contains(event.channel) {
            return Err(Error::internal(format!(
                "append to {} in a transaction that did not lock it",
                event.channel
            )));
        }
        let e = log::append(&mut self.inner, event).await?;
        self.appended = true;
        Ok(e)
    }

    /// Whether this transaction locked `channel`.
    pub fn holds(&self, channel: &ChannelPath) -> bool {
        self.channels.contains(channel)
    }

    /// Whether this transaction locked `agent`.
    pub fn holds_agent(&self, agent: &Principal) -> bool {
        self.agents.contains(agent)
    }

    /// Run the sweeps as soon as this commits: it set a clock to now.
    pub fn kick_sweeps(&mut self) {
        self.kick_sweeps = true;
    }

    pub fn ctx(&self) -> &Ctx {
        &self.ctx
    }

    /// Commits, then wakes this copy's waiters, so a local reader does not
    /// wait for the next poll.
    pub async fn commit(self) -> Result<()> {
        let Self {
            inner,
            ctx,
            appended,
            kick_sweeps,
            ..
        } = self;
        inner.commit().await?;
        if appended {
            ctx.waker().kick();
        }
        if kick_sweeps {
            ctx.kick_sweeps();
        }
        Ok(())
    }

    pub async fn rollback(self) -> Result<()> {
        self.inner.rollback().await?;
        Ok(())
    }
}

impl Deref for Tx {
    type Target = PgConnection;
    fn deref(&self) -> &PgConnection {
        &self.inner
    }
}

impl DerefMut for Tx {
    fn deref_mut(&mut self) -> &mut PgConnection {
        &mut self.inner
    }
}
