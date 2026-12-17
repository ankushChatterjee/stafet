use stafet_proto::{
    Agent, Principal,
    api::{
        directory::{Agents as AgentList, PutAgent},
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

    pub async fn delete(&self, name: &Principal) -> Result<()> {
        self.0
            .empty(Call::delete(route(routes::AGENT, &[&name.to_string()])))
            .await
    }
}
