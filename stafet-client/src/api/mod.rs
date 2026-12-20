//! One method per route of `docs/02_protocol.md`, grouped by area:
//! `client.tasks().claim(..)`.

mod access;
mod directory;
mod edges;
mod identity;
mod log;
mod meta;
mod route;
mod secrets;
mod tasks;

pub use access::Access;
pub use directory::Agents;
pub use edges::{Cursors, Files, Hooks, Subscriptions};
pub use identity::{ApiKeys, Auth, Invites, Runners};
pub use log::{Events, Log, ThreadTail};
pub use meta::Meta;
pub use route::Route;
pub use secrets::Secrets;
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
    pub fn runners(&self) -> Runners<'_> {
        Runners(self)
    }
    pub fn secrets(&self) -> Secrets<'_> {
        Secrets(self)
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
}
