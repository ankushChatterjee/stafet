use stafet_proto::{
    Id,
    api::{
        Reason,
        policies::{Policies as PolicyList, PoliciesQuery, Policy, PolicyQuery, PutPolicy},
        routes,
    },
};

use crate::{
    Client,
    client::{Call, route},
    error::Result,
};

/// Cedar policies that say which agents may take which tasks.
pub struct Policies<'a>(pub(crate) &'a Client);

impl Policies<'_> {
    /// Stores a new policy at version 1.
    pub async fn create(&self, source: &str) -> Result<Policy> {
        let body = PutPolicy {
            source: source.to_owned(),
        };
        self.0.json(Call::post(routes::POLICIES).json(&body)?).await
    }

    /// Stores `source` as the next version.
    pub async fn replace(&self, id: &Id, source: &str) -> Result<Policy> {
        let body = PutPolicy {
            source: source.to_owned(),
        };
        let path = route(routes::POLICY, &[&id.to_string()]);
        self.0.json(Call::put(path).json(&body)?).await
    }

    /// Retires it; its versions stay.
    pub async fn retire(&self, id: &Id, reason: Option<&str>) -> Result<Policy> {
        let body = Reason {
            reason: reason.map(str::to_owned),
        };
        let path = route(routes::POLICY, &[&id.to_string()]);
        self.0.json(Call::delete(path).json(&body)?).await
    }

    pub async fn get(&self, id: &Id, history: bool) -> Result<Policy> {
        let path = route(routes::POLICY, &[&id.to_string()]);
        self.0
            .json(Call::get(path).query(&PolicyQuery { history })?)
            .await
    }

    pub async fn list(&self, q: &PoliciesQuery) -> Result<PolicyList> {
        self.0.json(Call::get(routes::POLICIES).query(q)?).await
    }
}
