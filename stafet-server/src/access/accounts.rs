//! The account behind a principal: who is responsible for what it does.
//! A person or a service account is its own; an agent's is its owner; a
//! hook's is whoever made it (or last changed it). Used for the rights an
//! agent acts with ([`stafet_core::decide_acting`]), for the opener of a
//! channel and for a task's origin.

use sqlx::PgConnection;
use stafet_kernel::{Accounts, BoxFuture, Result};
use stafet_proto::{Principal, PrincipalKind};

/// `principal`'s account, if it has one: a team-owned agent (one applied
/// before the rework), an unknown agent and the board's own helpers have
/// none.
pub async fn account_of(
    conn: &mut PgConnection,
    principal: &Principal,
) -> Result<Option<Principal>> {
    let mut who = principal.clone();
    // A hook's maker may itself be a legacy agent, whose owner then stands in.
    for _ in 0..2 {
        match who.kind() {
            PrincipalKind::User | PrincipalKind::Svc => return Ok(Some(who)),
            PrincipalKind::Agent if stafet_core::is_board_helper(&who) || who.is_open() => {
                return Ok(None);
            }
            PrincipalKind::Agent => {
                let owner: Option<String> =
                    sqlx::query_scalar("select owner from agents where name = $1")
                        .bind(who.to_string())
                        .fetch_optional(&mut *conn)
                        .await?;
                return Ok(owner
                    .and_then(|o| o.parse::<Principal>().ok())
                    .filter(Principal::is_account));
            }
            PrincipalKind::Hook => {
                let maker: Option<String> =
                    sqlx::query_scalar("select created_by from hooks where name = $1")
                        .bind(who.name())
                        .fetch_optional(&mut *conn)
                        .await?;
                match maker.and_then(|m| m.parse::<Principal>().ok()) {
                    Some(m) => who = m,
                    None => return Ok(None),
                }
            }
            PrincipalKind::Team | PrincipalKind::Everyone => return Ok(None),
        }
    }
    Ok(None)
}

pub(super) struct Finder;

impl Accounts for Finder {
    fn account_of<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        principal: &'a Principal,
    ) -> BoxFuture<'a, Result<Option<Principal>>> {
        Box::pin(account_of(conn, principal))
    }
}

/// What `principal` may do as it acts: an agent or a hook with the rights of
/// its account. For what is about the principal itself (whether it may be
/// instructed, its teams), [`stafet_kernel::Policy::load_own`].
pub async fn acting(
    conn: &mut PgConnection,
    principal: &Principal,
) -> Result<stafet_kernel::Policy> {
    let account = account_of(conn, principal).await?;
    stafet_kernel::Policy::load_acting(conn, principal, account).await
}
