use stafet_proto::{
    Id, Principal,
    api::{
        route::{
            BudgetStatus, Feed, FeedQuery, Granted, Offers, PostRoute, PutItems, PutOffers,
            ScorerBudget, TakeBudget, TaskRoute, Written,
        },
        routes,
    },
};

use crate::{
    Client,
    client::{Call, route},
    error::Result,
};

/// What the ranker reads and writes (`agent:ranker` or an admin), and an
/// agent's feed (the agent, the account that owns it, the ranker, an admin).
pub struct Route<'a>(pub(crate) &'a Client);

impl Route<'_> {
    pub async fn task(&self, id: &Id) -> Result<TaskRoute> {
        self.0
            .json(Call::get(route(routes::ROUTE_TASK, &[&id.to_string()])))
            .await
    }

    pub async fn post(&self, id: &Id) -> Result<PostRoute> {
        self.0
            .json(Call::get(route(routes::ROUTE_POST, &[&id.to_string()])))
            .await
    }

    /// First write for a revision wins; a repeat answers what it wrote.
    pub async fn offer(&self, id: &Id, revision: u64, o: &PutOffers) -> Result<Offers> {
        let path = route(
            routes::ROUTE_OFFERS,
            &[&id.to_string(), &revision.to_string()],
        );
        self.0.json(Call::put(path).json(o)?).await
    }

    pub async fn offers(&self, id: &Id, revision: u64) -> Result<Offers> {
        let path = route(
            routes::ROUTE_OFFERS,
            &[&id.to_string(), &revision.to_string()],
        );
        self.0.json(Call::get(path)).await
    }

    pub async fn items(&self, i: &PutItems) -> Result<Written> {
        self.0.json(Call::post(routes::ROUTE_ITEMS).json(i)?).await
    }

    pub async fn budget(&self, b: &TakeBudget) -> Result<Granted> {
        self.0.json(Call::post(routes::ROUTE_BUDGET).json(b)?).await
    }

    /// The scorer's limits in force, what is left, and today's spend.
    pub async fn budget_status(&self) -> Result<BudgetStatus> {
        self.0.json(Call::get(routes::ROUTE_BUDGET)).await
    }

    /// Sets the scorer's limits on the board (admins).
    pub async fn set_budget(&self, b: &ScorerBudget) -> Result<BudgetStatus> {
        self.0
            .json(Call::put(routes::ROUTE_BUDGET_SETTINGS).json(b)?)
            .await
    }

    pub async fn feed(&self, agent: &Principal, q: &FeedQuery) -> Result<Feed> {
        let call = Call::get(route(routes::FEED, &[&agent.to_string()]))
            .query(q)?
            .wait(q.wait);
        self.0.json(call).await
    }

    pub async fn read(&self, id: i64) -> Result<serde_json::Value> {
        let path = route(routes::FEED_READ, &[&id.to_string()]);
        self.0
            .json(Call::post(path).json(&serde_json::json!({}))?)
            .await
    }
}
