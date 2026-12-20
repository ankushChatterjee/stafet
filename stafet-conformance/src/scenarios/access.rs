//! docs/09 and docs/02, route by route, from the table in `routes.rs`: no
//! token is 401, a stranger gets what the table says, and no method the
//! table does not list answers.

use reqwest::Method;
use stafet_proto::{
    Verb,
    api::{access::CanRequest, log::PostMessage},
};

use super::log::post;
use crate::{
    Body, Scenario,
    check::{Check, Failure, eq, fail, ok, refused},
    routes::{Fixture, Stranger, concrete, matches, table},
    world::World,
};
use stafet_proto::ErrorCode;
use stafet_proto::api::log::LabelRequest;

/// Things that exist, none of which the stranger may see.
async fn fixture(w: &World) -> Check<Fixture> {
    let a = &w.admin().client;
    let channel = w.channel("private");
    let m = a
        .log()
        .post(
            &channel,
            &PostMessage {
                text: "private".into(),
                ..PostMessage::default()
            },
        )
        .await?;
    let boss = w.user("owner").await?;
    w.grant(&boss.principal, Verb::Manage, format!("channel:{channel}"))
        .await?;
    let agent = w.agent("private-agent", &[&boss.principal]).await?;
    let mut nt = super::tasks::new_task(w, None);
    nt.channel = channel.clone();
    let t = boss.client.tasks().create(&nt).await?;
    let other = w.user("key-holder").await?;
    let (_, key) = w.key_with_id(&other.principal).await?;
    let name = agent.principal.to_string();
    Ok(Fixture {
        channel: channel.to_string(),
        message: m.id.to_string(),
        task: t.id.to_string(),
        agent: name.trim_start_matches("agent:").to_owned(),
        agent_principal: name,
        key: key.to_string(),
        admin: w.admin().principal.to_string(),
    })
}

/// Runs `f` on every route and reports every miss at once, so one run
/// shows the whole table's state.
fn all_misses(misses: Vec<String>, expected: &str) -> Check {
    if misses.is_empty() {
        return Ok(());
    }
    Err(Failure {
        expected: expected.into(),
        got: misses.join("; "),
    })
}

async fn every_route_needs_a_token(w: World) -> Check {
    let f = fixture(&w).await?;
    let mut misses = vec![];
    for r in table().iter().filter(|r| r.stranger != Stranger::Anyone) {
        let (path, body) = concrete(r, &f);
        let resp = w
            .raw()
            .send(r.method.clone(), &path, None, &[], Body::Json(body))
            .await
            .map_err(|e| fail("an answer", e))?;
        if resp.status != 401 {
            misses.push(format!("{} {} {}", r.method, r.path, resp.status));
        }
    }
    all_misses(
        misses,
        "401 from every route but the open ones without a token",
    )
}

async fn strangers_get_what_the_table_says(w: World) -> Check {
    let f = fixture(&w).await?;
    let stranger = w.user("stranger").await?;
    let mut misses = vec![];
    // Revoking signs the stranger out, so it goes last.
    let mut routes = table();
    routes.sort_by_key(|r| r.path == "/auth/revoke");
    for r in routes {
        let (path, body) = concrete(&r, &f);
        let resp = w
            .raw()
            .send(
                r.method.clone(),
                &path,
                Some(stranger.token()),
                &[],
                Body::Json(body),
            )
            .await
            .map_err(|e| fail("an answer", e))?;
        // A server with no keyring refuses secret writes and releases with
        // 409 before it looks at who asks; that tells nobody anything.
        let no_keyring = r.path.starts_with("/secrets/") && resp.status == 409;
        let fine = no_keyring
            || match r.stranger {
                // Open routes answer whatever their body earns.
                Stranger::Anyone => resp.status < 500,
                Stranger::Ok => (200..300).contains(&resp.status),
                Stranger::Hidden => resp.status == 404,
                Stranger::Forbidden => resp.status == 403,
                Stranger::BadBody => resp.status == 400,
            };
        if !fine {
            misses.push(format!(
                "{} {} {:?} got {} {}",
                r.method,
                r.path,
                r.stranger,
                resp.status,
                resp.code()
            ));
        }
    }
    all_misses(misses, "each route to answer a stranger as the table says")
}

async fn no_route_outside_the_table(w: World) -> Check {
    let f = fixture(&w).await?;
    let routes = table();
    let methods = [
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::DELETE,
        Method::PATCH,
    ];
    let mut misses = vec![];
    for r in &routes {
        let (path, _) = concrete(r, &f);
        let bare = path.split('?').next().unwrap_or(&path).to_owned();
        for m in &methods {
            // Some template serves this path with this method.
            let listed = routes
                .iter()
                .any(|o| o.method == *m && matches(o.path, &bare));
            if listed {
                continue;
            }
            let resp = w
                .raw()
                .send(m.clone(), &bare, Some(w.admin().token()), &[], Body::None)
                .await
                .map_err(|e| fail("an answer", e))?;
            // Under the channel wildcard, one handler per method reads its
            // body before it knows the route: an empty one is 400.
            let wildcard = bare.starts_with("/channels/") && resp.status == 400;
            if resp.status != 405 && resp.status != 404 && !wildcard {
                misses.push(format!("{m} {bare} {}", resp.status));
            }
        }
    }
    misses.sort();
    misses.dedup();
    all_misses(
        misses,
        "405 or 404 for every method the table does not list",
    )
}

async fn can_explains(w: World) -> Check {
    let u = w.user("someone").await?;
    let c = w.channel("x");
    w.grant(&u.principal, Verb::Read, format!("channel:{c}"))
        .await?;
    let ask = |verb| CanRequest {
        verb,
        resource: format!("channel:{}", c.child("deeper").expect("a channel"))
            .parse()
            .expect("r"),
        principal: None,
    };
    let yes = u.client.access().can(&ask(Verb::Read)).await?;
    eq(yes.allowed, true, "read under a granted channel")?;
    let no = u.client.access().can(&ask(Verb::Post)).await?;
    eq(no.allowed, false, "post with only read")
}

async fn trusted_follows_takes_from(w: World) -> Check {
    let boss = w.user("boss").await?;
    let other = w.user("other").await?;
    let agent = w.agent("reader", &[&boss.principal]).await?;
    let c = w.channel("a");
    for u in [&boss, &other] {
        w.grant(&u.principal, Verb::Post, format!("channel:{c}"))
            .await?;
        w.grant(&u.principal, Verb::Read, format!("channel:{c}"))
            .await?;
    }
    w.grant(&agent.principal, Verb::Read, format!("channel:{c}"))
        .await?;
    let m1 = boss.client.log().post(&c, &post("do it")).await?;
    let m2 = other
        .client
        .log()
        .post(&c, &post("do something else"))
        .await?;
    eq(
        agent.client.log().message(&m1.id).await?.trusted,
        Some(true),
        "trusted, its takes_from's words:",
    )?;
    eq(
        agent.client.log().message(&m2.id).await?.trusted,
        Some(false),
        "trusted, a stranger's words:",
    )?;
    eq(
        boss.client.log().message(&m2.id).await?.trusted,
        None,
        "trusted for a person:",
    )
}

async fn grants_cover_subchannels(w: World) -> Check {
    let a = &w.admin().client;
    let web = w.channel("web");
    let under = web.child("reviews").expect("a channel");
    let beside = w.channel("webhooks");
    for c in [&under, &beside] {
        a.log().post(c, &post("x")).await?;
    }
    let u = w.user("manager").await?;
    w.grant(&u.principal, Verb::Manage, format!("channel:{web}"))
        .await?;
    ok(
        u.client.log().post(&under, &post("y")).await,
        "manage on web posting in web/reviews",
    )?;
    let m = u.client.log().post(&web, &post("z")).await?;
    let set = LabelRequest {
        set: [("k".into(), "v".into())].into(),
        ..LabelRequest::default()
    };
    ok(
        u.client.log().label(&m.id, &set).await,
        "manage implies label",
    )?;
    refused(
        u.client.log().post(&beside, &post("x")).await,
        ErrorCode::NotFound,
        "web reaching webhooks",
    )?;
    Ok(())
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "trusted_follows_takes_from",
            "docs/03 and docs/09: trusted is whether the author may instruct the reading agent",
            &[],
            trusted_follows_takes_from,
        ),
        Scenario::new(
            "grants_cover_subchannels",
            "docs/09: manage on web covers web/reviews and implies post and label; not webhooks",
            &[],
            grants_cover_subchannels,
        ),
        Scenario::new(
            "every_route_needs_a_token",
            "docs/02 Conventions: every route but the open ones answers 401 without a token",
            &[],
            every_route_needs_a_token,
        ),
        Scenario::new(
            "strangers_by_route",
            "docs/09: a caller with no grants gets 404 for what it may not read, 403 for what it may read but not do",
            &[],
            strangers_get_what_the_table_says,
        ),
        Scenario::new(
            "no_route_outside_the_table",
            "docs/02: the routes are the table; any other method answers 405 or 404",
            &[],
            no_route_outside_the_table,
        ),
        Scenario::new(
            "can_explains",
            "docs/09 POST /can: grants on a channel cover what is under it",
            &[],
            can_explains,
        ),
    ]
}
