//! The server: its features, and their assembly into `stafet serve`.
//! A feature is a module with a `Feature`; to add one, write the module and
//! list it in [`features`]. See `docs/01_architecture.md`.

pub mod access;
pub mod credentials;
pub mod cursors;
pub mod directory;
pub mod files;
mod hooks;
pub mod identity;
pub mod listen;
pub mod log;
mod meta;
pub mod policies;
pub mod resources;
pub mod route;
pub mod secrets;
pub mod sessions;
pub mod subscriptions;
pub mod tasks;
pub mod vault;
mod web;

pub use stafet_kernel::{App, Config};

/// Every feature, in the order their migrations apply: a feature's tables
/// may refer only to tables of features above it.
pub fn features() -> Vec<Box<dyn stafet_kernel::Feature>> {
    vec![
        Box::new(meta::Meta),
        Box::new(access::Access),
        Box::new(log::Log),
        Box::new(directory::Directory),
        Box::new(sessions::Sessions),
        Box::new(tasks::Tasks::default()),
        Box::new(route::Route),
        Box::new(identity::Identity),
        Box::new(files::Files::default()),
        Box::new(cursors::Cursors),
        Box::new(subscriptions::Subscriptions),
        Box::new(hooks::Hooks),
        Box::new(secrets::Secrets),
        Box::new(credentials::Credentials),
        Box::new(resources::Resources),
        Box::new(policies::Policies),
        Box::new(web::Web),
    ]
}

/// Starts a copy and serves until Ctrl-C, with `beside` running next to it.
pub async fn serve(config: Config, beside: Option<listen::Beside>) -> stafet_kernel::Result<()> {
    listen::serve(config, features(), beside).await
}

/// Writes a new master key file at `path`, readable only by its owner.
/// Refuses to overwrite one. For `stafet` commands that make one.
pub fn generate_master_key(path: &std::path::Path) -> stafet_kernel::Result<()> {
    stafet_kernel::keyring::generate(path)
}

/// Seals every stored secret, hook secret and subscription key under the
/// first key of `STAFET_MASTER_KEY_FILE`, which must still list the old
/// keys below it. Starts a copy without serving to do it.
pub async fn rewrap_secrets(config: Config) -> stafet_kernel::Result<secrets::Rewrapped> {
    let app = App::start(config, features()).await?;
    let out = secrets::rewrap(app.ctx()).await;
    app.stopper().stop();
    out
}
