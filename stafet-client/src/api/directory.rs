use stafet_proto::{
    Agent, Principal,
    api::{
        directory::{AgentVersions, Agents as AgentList, PutAgent, RollbackAgent},
        routes,
    },
};

use crate::{
    Client,
    client::{Call, route},
    error::Result,
};

/// The agent directory. An agent is named by its whole principal,
/// `agent:web/fixer`.
pub struct Agents<'a>(pub(crate) &'a Client);

impl Agents<'_> {
    /// Registers or replaces a declaration.
    pub async fn put(&self, name: &Principal, a: &PutAgent) -> Result<Agent> {
        let path = route(routes::AGENT, &[&name.to_string()]);
        self.0.json(Call::put(path).json(a)?).await
    }

    pub async fn list(&self) -> Result<AgentList> {
        self.0.json(Call::get(routes::AGENTS)).await
    }

    pub async fn get(&self, name: &Principal) -> Result<Agent> {
        self.0
            .json(Call::get(route(routes::AGENT, &[&name.to_string()])))
            .await
    }

    /// Every version applied, newest first.
    pub async fn versions(&self, name: &Principal) -> Result<AgentVersions> {
        self.0
            .json(Call::get(route(
                routes::AGENT_VERSIONS,
                &[&name.to_string()],
            )))
            .await
    }

    /// Applies version `to` again as a new version; without `to`, the one
    /// before the current. The agent unchanged if that is what it is.
    pub async fn rollback(&self, name: &Principal, to: Option<u64>) -> Result<Agent> {
        let path = route(routes::AGENT_ROLLBACK, &[&name.to_string()]);
        self.0
            .json(Call::post(path).json(&RollbackAgent { to })?)
            .await
    }

    pub async fn delete(&self, name: &Principal) -> Result<()> {
        self.0
            .empty(Call::delete(route(routes::AGENT, &[&name.to_string()])))
            .await
    }
}
