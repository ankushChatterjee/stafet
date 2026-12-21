//! One method per route of `docs/02_protocol.md`, grouped by area:
//! `client.tasks().claim(..)`.

mod access;
mod credentials;
mod directory;
mod edges;
mod identity;
mod log;
mod meta;
mod policies;
mod route;
mod tasks;

pub use access::Access;
pub use credentials::Credentials;
pub use directory::Agents;
pub use edges::{Cursors, Files, Hooks, Subscriptions};
pub use identity::{ApiKeys, Auth, Invites, ServiceAccounts, Sessions};
pub use log::{Events, Log, ThreadTail};
pub use meta::Meta;
pub use policies::Policies;
pub use route::Route;
pub use tasks::Tasks;

use crate::Client;

impl Client {
    pub fn meta(&self) -> Meta<'_> {
        Meta(self)
    }
    pub fn log(&self) -> Log<'_> {
        Log(self)
    }
    pub fn events(&self) -> Events<'_> {
        Events(self)
    }
    pub fn tasks(&self) -> Tasks<'_> {
        Tasks(self)
    }
    pub fn agents(&self) -> Agents<'_> {
        Agents(self)
    }
    pub fn access(&self) -> Access<'_> {
        Access(self)
    }
    pub fn auth(&self) -> Auth<'_> {
        Auth(self)
    }
    pub fn invites(&self) -> Invites<'_> {
        Invites(self)
    }
    pub fn api_keys(&self) -> ApiKeys<'_> {
        ApiKeys(self)
    }
    pub fn service_accounts(&self) -> ServiceAccounts<'_> {
        ServiceAccounts(self)
    }
    pub fn sessions(&self) -> Sessions<'_> {
        Sessions(self)
    }
    pub fn credentials(&self) -> Credentials<'_> {
        Credentials(self)
    }
    pub fn hooks(&self) -> Hooks<'_> {
        Hooks(self)
    }
    pub fn subscriptions(&self) -> Subscriptions<'_> {
        Subscriptions(self)
    }
    pub fn cursors(&self) -> Cursors<'_> {
        Cursors(self)
    }
    pub fn files(&self) -> Files<'_> {
        Files(self)
    }
    pub fn route(&self) -> Route<'_> {
        Route(self)
    }
    pub fn policies(&self) -> Policies<'_> {
        Policies(self)
    }
}
