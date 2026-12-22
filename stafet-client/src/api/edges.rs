use bytes::Bytes;
use reqwest::header::{HeaderName, HeaderValue};
use stafet_proto::{
    ChannelPath, Id,
    api::{
        edges::{
            Delivered, FileInfo, FileUpload, HookSet, Hooks as HookList, PutCursor, PutHook,
            PutSubscription, SavedCursor, SubscriptionCreated, SubscriptionKey,
            Subscriptions as SubscriptionList,
        },
        routes,
    },
};

use crate::{
    Client,
    client::{Call, route},
    error::Result,
};

/// Inbound hooks.
pub struct Hooks<'a>(pub(crate) &'a Client);

impl Hooks<'_> {
    /// Makes or changes a hook. The URL key and signing secret come once,
    /// with a new one.
    pub async fn put(&self, name: &str, h: &PutHook) -> Result<HookSet> {
        self.0
            .json(Call::put(route(routes::HOOK, &[name])).json(h)?)
            .await
    }

    pub async fn list(&self) -> Result<HookList> {
        self.0.json(Call::get(routes::HOOKS)).await
    }

    pub async fn delete(&self, name: &str) -> Result<()> {
        self.0
            .empty(Call::delete(route(routes::HOOK, &[name])))
            .await
    }

    /// Delivers a body as a sender would, signed by its `headers`.
    pub async fn deliver(
        &self,
        key: &str,
        headers: Vec<(HeaderName, HeaderValue)>,
        body: Bytes,
    ) -> Result<Delivered> {
        let mut call = Call::post(route(routes::HOOK_DELIVER, &[key]))
            .anonymous()
            .raw(body, "application/json");
        for (n, v) in headers {
            call = call.header(n, v);
        }
        self.0.json(call).await
    }
}

/// Outbound webhook subscriptions.
pub struct Subscriptions<'a>(pub(crate) &'a Client);

impl Subscriptions<'_> {
    /// A new one answers its signing secret, once.
    pub async fn put(&self, name: &str, s: &PutSubscription) -> Result<SubscriptionCreated> {
        let path = route(routes::SUBSCRIPTION, &[name]);
        self.0.json(Call::put(path).json(s)?).await
    }

    pub async fn list(&self) -> Result<SubscriptionList> {
        self.0.json(Call::get(routes::SUBSCRIPTIONS)).await
    }

    pub async fn delete(&self, name: &str) -> Result<()> {
        self.0
            .empty(Call::delete(route(routes::SUBSCRIPTION, &[name])))
            .await
    }

    /// The signing key, for `agent:sender`. Recorded by the server.
    pub async fn key(&self, name: &str) -> Result<SubscriptionKey> {
        self.0
            .json(Call::get(route(routes::SUBSCRIPTION_KEY, &[name])))
            .await
    }
}

/// Saved cursors, compare and set.
pub struct Cursors<'a>(pub(crate) &'a Client);

impl Cursors<'_> {
    pub async fn get(&self, name: &str) -> Result<SavedCursor> {
        self.0.json(Call::get(route(routes::CURSOR, &[name]))).await
    }

    pub async fn put(&self, name: &str, c: &PutCursor) -> Result<SavedCursor> {
        self.0
            .json(Call::put(route(routes::CURSOR, &[name])).json(c)?)
            .await
    }
}

/// Files, up to 25 MB.
pub struct Files<'a>(pub(crate) &'a Client);

impl Files<'_> {
    /// Into `channel`, where its uploader may then attach it. `channel` and
    /// `name` go in the query, the type in `Content-Type`.
    pub async fn upload(
        &self,
        channel: &ChannelPath,
        body: Bytes,
        name: Option<&str>,
        content_type: &'static str,
    ) -> Result<FileInfo> {
        let q = FileUpload {
            channel: channel.clone(),
            name: name.map(str::to_owned),
        };
        let call = Call::post(routes::FILES).query(&q)?.raw(body, content_type);
        self.0.json(call).await
    }

    pub async fn download(&self, id: &Id) -> Result<Bytes> {
        let call = Call::get(route(routes::FILE, &[&id.to_string()]));
        Ok(self.0.send(call).await?.body)
    }
}
