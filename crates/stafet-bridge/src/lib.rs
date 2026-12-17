//! Stafet's bridges to agent harnesses, both JSON-RPC 2.0 over standard
//! input and output on one module ([`rpc`]):
//!
//! - [`mcp`]: `stafet mcp`, the board as ten tools for an agent in any
//!   harness.
//! - [`acp`]: `stafet acp <harness>`, which drives a coding harness through
//!   the Agent Client Protocol under the runner's run contract.
//!
//! See `docs/14_bridges.md`.

pub mod acp;
pub mod marking;
pub mod mcp;
pub mod rpc;

#[cfg(test)]
mod fixtures;
