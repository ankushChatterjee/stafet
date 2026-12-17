//! `agent:sender`: posts subscribed events to webhooks. See the "Out"
//! section of `docs/11_edges.md`.
//!
//! Each subscription is its own follower with its own cursor
//! (`sender/<name>`), so a slow receiver holds back only itself. Within a
//! subscription, events go in log order: the cursor moves past an event
//! only once it and everything before it has landed. Deliveries are at
//! least once; receivers drop repeats by `webhook-id`, the event's ID.

pub mod deliver;
pub mod ssrf;
pub mod state;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures::future::BoxFuture;
use serde_json::json;
use stafet_client::{Client, Retry};
use stafet_crypto::webhook::WebhookSecret;
use stafet_proto::{
    ChannelPath, Event, EventKind, Id, Timestamp,
    api::{edges::Subscription, log::PostMessage},
};
use tokio_util::sync::CancellationToken;

pub use deliver::Http;
use state::{State, Store};

use crate::{
    Error, board,
    config::{HelperConfig, SenderConfig},
    follower::{self, Failure, Follow, Follower, Start},
};

/// How long a receiver may fail before its subscription is paused.
pub const PAUSE_AFTER: Duration = Duration::from_secs(3 * 24 * 3600);

pub struct Sender {
    client: Client,
    http: Arc<Http>,
    store: Store,
    notices: ChannelPath,
    refresh: Duration,
    pub pause_after: Duration,
    pub backoff: Retry,
}

impl Sender {
    pub fn new(client: Client, c: &SenderConfig, h: &HelperConfig) -> Result<Self, Error> {
        let http = Http::new(c.allow_private, Duration::from_secs(c.timeout), None)
            .map_err(Error::Config)?;
        Ok(Self::with(
            client,
            http,
            Store::new(h.state_dir.as_deref()),
            h.notices.clone(),
        )
        .refresh(Duration::from_secs(c.refresh)))
    }

    pub fn with(client: Client, http: Http, store: Store, notices: ChannelPath) -> Self {
        Self {
            client,
            http: Arc::new(http),
            store,
            notices,
            refresh: Duration::from_secs(30),
            pause_after: PAUSE_AFTER,
            backoff: Retry {
                attempts: u32::MAX,
                base: Duration::from_secs(1),
                max_delay: Duration::from_secs(3600),
                ..Retry::default()
            },
        }
    }

    pub fn refresh(mut self, d: Duration) -> Self {
        self.refresh = d;
        self
    }

    /// Follows every subscription until `stop` fires. Looks at the list
    /// every `refresh`: a new one starts, a removed one stops, a changed
    /// one restarts, and a paused one resumes once someone changes it.
    pub async fn run(self, stop: CancellationToken) {
        let mut running: HashMap<String, (Timestamp, CancellationToken)> = HashMap::new();
        let mut tasks = tokio::task::JoinSet::new();
        while !stop.is_cancelled() {
            match self.client.subscriptions().list().await {
                Ok(list) => {
                    let names: HashSet<_> =
                        list.subscriptions.iter().map(|s| s.name.clone()).collect();
                    running.retain(|n, (_, t)| {
                        let keep = names.contains(n);
                        if !keep {
                            t.cancel();
                        }
                        keep
                    });
                    for s in list.subscriptions {
                        match running.get(&s.name) {
                            Some((at, _)) if *at == s.updated_at => continue,
                            Some((_, t)) => t.cancel(),
                            None => {}
                        }
                        let token = stop.child_token();
                        running.insert(s.name.clone(), (s.updated_at, token.clone()));
                        let sub = self.sub(s);
                        tasks.spawn(sub.run(token));
                    }
                }
                Err(e) => tracing::warn!(error = %e, "listing subscriptions"),
            }
            while tasks.try_join_next().is_some() {}
            tokio::select! {
                () = tokio::time::sleep(self.refresh) => {}
                () = stop.cancelled() => {}
            }
        }
        while tasks.join_next().await.is_some() {}
    }

    fn sub(&self, s: Subscription) -> Sub {
        Sub {
            client: self.client.clone(),
            http: self.http.clone(),
            store: self.store.clone(),
            notices: self.notices.clone(),
            pause_after: self.pause_after,
            backoff: self.backoff.clone(),
            state: Mutex::new(self.store.load(&s.name)),
            done: Mutex::default(),
            secret: std::sync::OnceLock::new(),
            sub: s,
        }
    }
}

/// One subscription's follower.
pub struct Sub {
    client: Client,
    http: Arc<Http>,
    store: Store,
    notices: ChannelPath,
    pause_after: Duration,
    backoff: Retry,
    sub: Subscription,
    state: Mutex<State>,
    /// Delivered in the batch being retried, so a retry does not repeat them.
    done: Mutex<HashSet<Id>>,
    secret: std::sync::OnceLock<WebhookSecret>,
}

fn now() -> i64 {
    Timestamp::new(time::OffsetDateTime::now_utc()).unix_seconds()
}

impl Sub {
    async fn run(self, stop: CancellationToken) {
        let name = self.sub.name.clone();
        {
            let mut st = self.lock();
            match st.paused_at {
                Some(at) if at == self.sub.updated_at => {
                    tracing::info!(subscription = %name, "paused; change it to resume");
                    return;
                }
                Some(_) => {
                    // Changed since it was paused: resume with a fresh clock.
                    *st = State::default();
                    self.store.save(&name, &st);
                }
                None => {}
            }
        }
        let fw = Follow {
            backoff: self.backoff.clone(),
            ..Follow::new(self.client.clone(), self.notices.clone())
        };
        if let Err(e) = follower::run(fw, Arc::new(self), stop).await {
            tracing::error!(subscription = %name, error = %e, "sender stopped");
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    async fn secret(&self) -> Result<&WebhookSecret, Failure> {
        if let Some(s) = self.secret.get() {
            return Ok(s);
        }
        let k = self
            .client
            .subscriptions()
            .key(&self.sub.name)
            .await
            // Without the key nothing can be signed, so even a refusal is
            // waited out rather than counted toward dropping events.
            .map_err(|e| Failure::Transient(format!("the signing key: {e}")))?;
        let s = WebhookSecret::from_whsec(k.key.expose())
            .map_err(|_| Failure::Transient("the signing key is not a whsec_ key".into()))?;
        Ok(self.secret.get_or_init(|| s))
    }

    /// Records a failure; answers whether the subscription is now paused.
    async fn failed(&self, error: &str) -> bool {
        let since = {
            let mut st = self.lock();
            match st.failing_since {
                Some(s) => s,
                None => {
                    let n = now();
                    st.failing_since = Some(n);
                    self.store.save(&self.sub.name, &st);
                    n
                }
            }
        };
        let failing = u64::try_from(now() - since).unwrap_or(0);
        if failing < self.pause_after.as_secs() {
            return false;
        }
        {
            let mut st = self.lock();
            st.paused_at = Some(self.sub.updated_at);
            self.store.save(&self.sub.name, &st);
        }
        let host = url_host(&self.sub.url);
        let m = PostMessage {
            text: format!(
                "The subscription {} is paused: deliveries to {host} have failed since {}. \
                 The last error: {error}. Change the subscription to resume it; events since \
                 then are delivered.",
                self.sub.name,
                Timestamp::from_unix_seconds(since)
                    .map_or_else(|_| since.to_string(), |t| t.to_string()),
            ),
            data: Some(json!({"subscription": self.sub.name, "paused": true})),
            ..PostMessage::default()
        };
        let ch = self
            .sub
            .under
            .clone()
            .unwrap_or_else(|| self.notices.clone());
        let key = format!(
            "sender/paused/{}/{}",
            self.sub.name,
            self.sub.updated_at.unix_seconds()
        );
        if let Err(e) = board::post_once(&self.client, &ch, &m, &key).await {
            tracing::error!(subscription = %self.sub.name, error = %e, "posting the pause");
        }
        tracing::warn!(subscription = %self.sub.name, "paused after failing too long");
        true
    }

    fn recovered(&self) {
        let mut st = self.lock();
        if st.failing_since.take().is_some() {
            self.store.save(&self.sub.name, &st);
        }
    }
}

/// Only the host: a URL's path or query may hold a receiver's token.
fn url_host(u: &str) -> String {
    reqwest::Url::parse(u)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| "the receiver".into())
}

impl Follower for Sub {
    fn name(&self) -> String {
        format!("sender/{}", self.sub.name)
    }
    fn under(&self) -> Option<ChannelPath> {
        self.sub.under.clone()
    }
    fn kinds(&self) -> Vec<EventKind> {
        self.sub.kinds.clone()
    }
    fn start(&self) -> Start {
        self.sub.start.map_or(Start::End, Start::At)
    }

    fn handle<'a>(&'a self, events: &'a [Event]) -> BoxFuture<'a, Result<(), Failure>> {
        Box::pin(async move {
            let secret = self.secret().await?;
            for ev in events {
                if self
                    .done
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .contains(&ev.id)
                {
                    continue;
                }
                if let Err(e) = self.http.deliver(&self.sub.url, secret, ev).await {
                    tracing::debug!(subscription = %self.sub.name, event = %ev.id, error = %e, "delivery failed");
                    if self.failed(&e).await {
                        return Err(Failure::Stop(format!("paused: {e}")));
                    }
                    return Err(Failure::Transient(e));
                }
                self.recovered();
                self.done
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(ev.id);
            }
            self.done.lock().unwrap_or_else(|p| p.into_inner()).clear();
            Ok(())
        })
    }
}
