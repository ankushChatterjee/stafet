use stafet_proto::api::{
    routes,
    secrets::{
        Audit, PutSecret, ReleaseRequest, Released, SecretInfo, Secrets as SecretList, UsesRequest,
    },
};

use crate::{
    Client,
    client::{Call, route},
    error::Result,
};

/// The secret store. Values go in and come out only through `release`.
pub struct Secrets<'a>(pub(crate) &'a Client);

impl Secrets<'_> {
    pub async fn put(&self, name: &str, s: &PutSecret) -> Result<SecretInfo> {
        let path = route(routes::SECRET, &[name]);
        self.0.json(Call::put(path).json(s)?).await
    }

    pub async fn delete(&self, name: &str) -> Result<()> {
        self.0
            .empty(Call::delete(route(routes::SECRET, &[name])))
            .await
    }

    pub async fn list(&self) -> Result<SecretList> {
        self.0.json(Call::get(routes::SECRETS)).await
    }

    /// For the runner holding a claim, signed by its key.
    pub async fn release(&self, name: &str, r: &ReleaseRequest) -> Result<Released> {
        let path = route(routes::SECRET_RELEASE, &[name]);
        self.0.json(Call::post(path).json(r)?).await
    }

    /// Reports requests the runner's proxy made with a kept secret.
    pub async fn uses(&self, name: &str, r: &UsesRequest) -> Result<()> {
        let path = route(routes::SECRET_USES, &[name]);
        self.0.empty(Call::post(path).json(r)?).await
    }

    pub async fn audit(&self, name: &str) -> Result<Audit> {
        self.0
            .json(Call::get(route(routes::SECRET_AUDIT, &[name])))
            .await
    }
}
