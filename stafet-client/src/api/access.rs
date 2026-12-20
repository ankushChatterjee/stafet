use stafet_proto::api::{
    access::{
        CanRequest, CanResponse, DeleteGrant, Grant, Grants, GrantsQuery, PutGrant, PutTeam,
        PutTrustRule, Team, TrustRule,
    },
    routes,
};

use crate::{
    Client,
    client::{Call, route},
    error::Result,
};

/// Grants, teams and trust rules.
pub struct Access<'a>(pub(crate) &'a Client);

impl Access<'_> {
    pub async fn put_grant(&self, g: &PutGrant) -> Result<Grant> {
        self.0.json(Call::put(routes::GRANTS).json(g)?).await
    }

    pub async fn delete_grant(&self, g: &DeleteGrant) -> Result<()> {
        self.0.empty(Call::delete(routes::GRANTS).json(g)?).await
    }

    pub async fn grants(&self, q: &GrantsQuery) -> Result<Grants> {
        self.0.json(Call::get(routes::GRANTS).query(q)?).await
    }

    /// What the caller may do.
    pub async fn can(&self, c: &CanRequest) -> Result<CanResponse> {
        // A question, not a change: no Idempotency-Key needed to repeat it.
        self.0.json(Call::post(routes::CAN).json(c)?).await
    }

    pub async fn put_team(&self, name: &str, t: &PutTeam) -> Result<Team> {
        let path = route(routes::TEAM, &[name]);
        self.0.json(Call::put(path).json(t)?).await
    }

    pub async fn team(&self, name: &str) -> Result<Team> {
        self.0.json(Call::get(route(routes::TEAM, &[name]))).await
    }

    pub async fn put_trust_rule(&self, name: &str, r: &PutTrustRule) -> Result<TrustRule> {
        let path = route(routes::TRUST_RULE, &[name]);
        self.0.json(Call::put(path).json(r)?).await
    }

    pub async fn trust_rule(&self, name: &str) -> Result<TrustRule> {
        self.0
            .json(Call::get(route(routes::TRUST_RULE, &[name])))
            .await
    }

    pub async fn delete_trust_rule(&self, name: &str) -> Result<()> {
        self.0
            .empty(Call::delete(route(routes::TRUST_RULE, &[name])))
            .await
    }
}
