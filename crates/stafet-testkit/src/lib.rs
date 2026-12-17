//! What tests need: an empty, migrated database per test, and a running
//! server per test with callers to drive it. Both are real: a Postgres
//! from `scripts/db.sh start` and the server's own assembly.

mod db;
mod server;

pub use db::{TestDb, admin_url};
pub use server::{Resp, TestCaller, TestServer, settled};
