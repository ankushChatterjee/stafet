//! docs/02 and docs/03: channels, messages, threads, labels, settings.

use reqwest::Method;
use serde_json::json;
use stafet_proto::{
    ErrorCode, Verb,
    api::log::{
        ChannelsQuery, LabelRequest, MessagesQuery, PostMessage, PutChannelSettings, ThreadQuery,
    },
    resources::Patch,
};

use crate::{
    Body, Need, Scenario,
    check::{Check, ensure, eq, fail, ok, refused},
    world::World,
};

pub(super) fn post(text: &str) -> PostMessage {
    PostMessage {
        text: text.into(),
        ..PostMessage::default()
    }
}

fn reply(text: &str, thread: stafet_proto::Id) -> PostMessage {
    PostMessage {
        text: text.into(),
        thread: Some(thread),
        ..PostMessage::default()
    }
}

async fn meta(w: World) -> Check {
    let anon = w.admin().client.anonymous();
    let wk = ok(anon.meta().well_known().await, "/.well-known/stafet")?;
    eq(
        wk.protocol.as_str(),
        stafet_proto::PROTOCOL_VERSION,
        "protocol",
    )?;
    ok(anon.meta().healthz().await, "/healthz")?;
    ok(anon.meta().readyz().await, "/readyz")
}

async fn post_and_read(w: World) -> Check {
    let a = w.admin();
    let c = w.channel("a");
    let m = ok(a.client.log().post(&c, &post("hello")).await, "a post")?;
    eq(m.thread, m.id, "a root's thread is its own id:")?;
    eq(&m.author, &a.principal, "author")?;
    let got = ok(a.client.log().message(&m.id).await, "reading it")?;
    eq(got.text.as_str(), "hello", "text")?;
    eq(got.seq, m.seq, "seq")?;
    eq(got.trusted, None, "trusted for a person reading")
}

async fn shares_by_name(w: World) -> Check {
    let a = &w.admin().client;
    let (top, c) = (w.channel("a"), w.channel("a/b"));
    let reader = w.user("reader").await?;
    w.grant(&reader.principal, Verb::Read, format!("channel:{top}"))
        .await?;
    let patch = |v: serde_json::Value| -> Patch { serde_json::from_value(v).expect("a patch") };
    let none = std::collections::BTreeMap::new();
    let docs = json!({"docs": {"url": "https://a.com", "n": 1}});
    ok(
        a.log().share(&top, &patch(docs), &none).await,
        "sharing by name",
    )?;
    let below = json!({"docs": {"n": 2}, "ci": {"ok": true}});
    ok(a.log().share(&c, &patch(below), &none).await, "below")?;
    let got = ok(
        reader.client.log().resources(&c).await,
        "a reader reading it",
    )?;
    eq(
        json!(got.resources),
        json!({"docs": {"n": 2}, "ci": {"ok": true}}),
        "the nearest channel's object stands for the name, whole:",
    )?;
    let merged = json!({"docs": {"n": null, "about": "x"}});
    let got = ok(a.log().share(&top, &patch(merged), &none).await, "a merge")?;
    eq(
        json!(got.resources),
        json!({"docs": {"url": "https://a.com", "about": "x"}}),
        "a field is merged, and null removes it:",
    )?;
    let gone = json!({"docs": null});
    let got = ok(a.log().share(&c, &patch(gone), &none).await, "removing")?;
    eq(
        json!(got.resources["docs"]),
        json!({"url": "https://a.com", "about": "x"}),
        "with its own gone, the one above applies:",
    )?;
    let x = patch(json!({"x": {"a": 1}}));
    refused(
        reader.client.log().share(&top, &x, &none).await,
        ErrorCode::Forbidden,
        "a reader sharing",
    )?;
    let value = patch(json!({"x": {"url": "https://a.com", "secret": "fake"}}));
    refused(
        a.log().share(&top, &value, &none).await,
        ErrorCode::Invalid,
        "a secret's value sent to the board",
    )
}

async fn replies_join_the_root(w: World) -> Check {
    let a = &w.admin().client;
    let c = w.channel("a");
    let root = a.log().post(&c, &post("root")).await?;
    let r1 = a.log().post(&c, &reply("one", root.id)).await?;
    eq(r1.thread, root.id, "a reply's thread")?;
    // A reply to a reply lands in the root's thread.
    let r2 = a.log().post(&c, &reply("two", r1.id)).await?;
    eq(r2.thread, root.id, "a reply to a reply's thread")?;
    let t = a.log().thread(&root.id, &ThreadQuery::default()).await?;
    let ids: Vec<_> = t.messages.iter().map(|m| m.id).collect();
    eq(ids, vec![root.id, r1.id, r2.id], "the thread, root first:")?;
    let after = ThreadQuery {
        after_seq: Some(r1.seq),
        limit: None,
    };
    let t = a.log().thread(&root.id, &after).await?;
    eq(
        t.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![root.id, r2.id],
        "after_seq keeps the root and what is after",
    )
    .or_else(|_| {
        eq(
            t.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![r2.id],
            "after_seq",
        )
    })
}

async fn reply_refusals(w: World) -> Check {
    let a = &w.admin().client;
    let root = a.log().post(&w.channel("a"), &post("root")).await?;
    refused(
        a.log().post(&w.channel("b"), &reply("x", root.id)).await,
        ErrorCode::Invalid,
        "a reply in another channel",
    )?;
    let nothing = stafet_proto::Id::new(stafet_proto::IdKind::Message);
    refused(
        a.log().post(&w.channel("a"), &reply("x", nothing)).await,
        ErrorCode::NotFound,
        "a reply to no message",
    )
}

async fn roots_newest_first(w: World) -> Check {
    let a = &w.admin().client;
    let c = w.channel("a");
    let m1 = a.log().post(&c, &post("1")).await?;
    let m2 = a.log().post(&c, &post("2")).await?;
    a.log().post(&c, &reply("r", m1.id)).await?;
    let m3 = a.log().post(&c, &post("3")).await?;
    let all = a.log().messages(&c, &MessagesQuery::default()).await?;
    let ids: Vec<_> = all.messages.iter().map(|m| m.id).collect();
    eq(ids, vec![m3.id, m2.id, m1.id], "roots, newest first:")?;
    let q = MessagesQuery {
        before: Some(m3.seq),
        limit: Some(1),
    };
    let page = a.log().messages(&c, &q).await?;
    eq(
        page.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        vec![m2.id],
        "before and limit",
    )
}

async fn channels_listed_for_readers(w: World) -> Check {
    let a = &w.admin().client;
    a.log().post(&w.channel("x"), &post("1")).await?;
    a.log().post(&w.channel("y"), &post("1")).await?;
    let u = w.user("reader").await?;
    w.grant(
        &u.principal,
        Verb::Read,
        format!("channel:{}", w.channel("x")),
    )
    .await?;
    let q = ChannelsQuery {
        under: Some(w.root()),
        ..Default::default()
    };
    let seen = u.client.log().channels(&q).await?;
    let names: Vec<String> = seen
        .channels
        .iter()
        .map(|c| c.channel.to_string())
        .collect();
    eq(
        names,
        vec![w.channel("x").to_string()],
        "channels the reader may read:",
    )?;
    let all = a.log().channels(&q).await?;
    ensure(
        all.channels.len() >= 2 && all.channels.iter().all(|c| c.last_seq > 0),
        "every channel with its last seq",
        &all,
    )
}

async fn a_closed_channel_takes_nothing_new(w: World) -> Check {
    let a = &w.admin().client;
    let (gone, other) = (w.channel("gone"), w.channel("other"));
    for c in [&gone, &other] {
        a.log().post(c, &post("1")).await?;
    }
    let below = w.channel("gone/deep");
    a.log().post(&below, &post("1")).await?;
    refused(
        a.log().close(&gone, false).await,
        ErrorCode::Conflict,
        "closing a channel with an open one under it",
    )?;
    a.log().close(&gone, true).await?;
    a.log().post(&other, &post("2")).await?;
    for c in [&gone, &below] {
        refused(
            a.log().post(c, &post("2")).await,
            ErrorCode::Conflict,
            "a post in a closed channel",
        )?;
    }
    let list = |closed| ChannelsQuery {
        under: Some(w.root()),
        closed,
    };
    let names = |c: stafet_proto::api::log::Channels| -> Vec<_> {
        c.channels.into_iter().map(|c| c.channel).collect()
    };
    let open = names(a.log().channels(&list(false)).await?);
    let closed = names(a.log().channels(&list(true)).await?);
    ensure(
        open.contains(&other) && !open.contains(&gone) && closed.contains(&below),
        "closed channels are listed apart",
        &(open, closed),
    )?;
    a.log()
        .put_settings(&gone, &PutChannelSettings::default())
        .await?;
    a.log().post(&below, &post("3")).await?;
    Ok(())
}

async fn settings_are_inherited(w: World) -> Check {
    let a = &w.admin().client;
    let person = w.user("person").await?;
    let parent = w.root();
    let child = w.channel("deep");
    let s = PutChannelSettings {
        person: Some(person.principal.clone()),
        start_deadline: Some(77),
        ..Default::default()
    };
    a.log().put_settings(&parent, &s).await?;
    let got = a.log().settings(&child).await?;
    eq(
        got.person.as_ref(),
        Some(&person.principal),
        "the child's person",
    )?;
    eq(got.start_deadline, 77, "the child's start_deadline")?;
    // An orchestrator may be a service account, so one can be a poster.
    let lead = stafet_proto::Principal::svc(&w.unique("lead"))
        .map_err(|e| fail("a service account's name", e.0))?;
    let own = PutChannelSettings {
        person: None,
        start_deadline: Some(5),
        posters: Some(vec![lead.clone()]),
        ..Default::default()
    };
    a.log().put_settings(&child, &own).await?;
    let got = a.log().settings(&child).await?;
    eq(got.posters.clone(), vec![lead], "the child's posters")?;
    eq(
        (got.person.as_ref(), got.start_deadline),
        (Some(&person.principal), 5),
        "a field left out is inherited:",
    )?;
    refused(
        a.log()
            .put_settings(
                &child,
                &PutChannelSettings {
                    person: None,
                    start_deadline: Some(0),
                    ..Default::default()
                },
            )
            .await,
        ErrorCode::Invalid,
        "start_deadline 0",
    )?;
    let reader = w.user("reader").await?;
    w.grant(&reader.principal, Verb::Read, format!("channel:{parent}"))
        .await?;
    refused(
        reader.client.log().put_settings(&child, &own).await,
        ErrorCode::Forbidden,
        "settings by a reader",
    )?;
    let stranger = w.user("stranger").await?;
    refused(
        stranger.client.log().put_settings(&child, &own).await,
        ErrorCode::NotFound,
        "settings by a stranger",
    )
}

async fn labels_all_or_nothing(w: World) -> Check {
    let a = &w.admin().client;
    let m = a.log().post(&w.channel("a"), &post("m")).await?;
    let set = |pairs: &[(&str, &str)], remove: &[&str], if_absent| LabelRequest {
        set: pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect(),
        remove: remove.iter().map(|s| (*s).into()).collect(),
        if_absent,
    };
    a.log()
        .label(&m.id, &set(&[("a", "1"), ("b", "2")], &[], false))
        .await?;
    a.log()
        .label(&m.id, &set(&[("c", "3")], &["a"], false))
        .await?;
    let got = a.log().message(&m.id).await?;
    let keys: Vec<&str> = got.labels.keys().map(String::as_str).collect();
    eq(keys, vec!["b", "c"], "labels after a set and a remove:")?;
    refused(
        a.log()
            .label(&m.id, &set(&[("b", "9"), ("d", "4")], &[], true))
            .await,
        ErrorCode::Conflict,
        "if_absent with a key that is set",
    )?;
    let got = a.log().message(&m.id).await?;
    ensure(
        !got.labels.contains_key("d") && got.labels["b"] == "2",
        "a refused if_absent to change nothing",
        &got.labels,
    )?;
    a.log().label(&m.id, &set(&[("d", "4")], &[], true)).await?;
    let many: Vec<(String, String)> = (0..65).map(|i| (format!("k{i}"), "v".into())).collect();
    let req = LabelRequest {
        set: many.into_iter().collect(),
        ..LabelRequest::default()
    };
    refused(
        a.log().label(&m.id, &req).await,
        ErrorCode::Invalid,
        "65 labels",
    )?;
    refused(
        a.log().label(&m.id, &set(&[("", "v")], &[], false)).await,
        ErrorCode::Invalid,
        "an empty key",
    )?;
    let long = "k".repeat(101);
    refused(
        a.log()
            .label(&m.id, &set(&[(&long, "v")], &[], false))
            .await,
        ErrorCode::Invalid,
        "a 101-character key",
    )?;
    let value = "v".repeat(1001);
    refused(
        a.log()
            .label(&m.id, &set(&[("k", &value)], &[], false))
            .await,
        ErrorCode::Invalid,
        "a 1001-byte value",
    )
}

async fn text_and_body_limits(w: World) -> Check {
    let a = &w.admin().client;
    let c = w.channel("a");
    a.log().post(&c, &post(&"x".repeat(256 * 1024))).await?;
    refused(
        a.log().post(&c, &post(&"x".repeat(256 * 1024 + 1))).await,
        ErrorCode::TooLarge,
        "text over 256 KB",
    )?;
    // The server may answer 413 and close before the body is all sent; the
    // client then sees the connection drop, so it gets three tries.
    let path = format!("/channels/{c}/messages");
    let big = || Body::Json(json!({"text": "x".repeat(2 << 20)}));
    let mut r = Err(String::new());
    for _ in 0..3 {
        r = w
            .raw()
            .send(Method::POST, &path, Some(w.admin().token()), &[], big())
            .await;
        if r.is_ok() {
            break;
        }
    }
    let r = r.map_err(|e| fail("a 413 within three tries", e))?;
    eq(r.status, 413, "a 2 MB body's status")
}

async fn hidden_is_404(w: World) -> Check {
    let a = &w.admin().client;
    let c = w.channel("a");
    let m = a.log().post(&c, &post("secret")).await?;
    let s = w.user("stranger").await?;
    refused(
        s.client.log().message(&m.id).await,
        ErrorCode::NotFound,
        "a stranger reading a message",
    )?;
    refused(
        s.client.log().thread(&m.id, &ThreadQuery::default()).await,
        ErrorCode::NotFound,
        "a stranger reading a thread",
    )?;
    refused(
        s.client.log().label(&m.id, &LabelRequest::default()).await,
        ErrorCode::NotFound,
        "a stranger labelling",
    )?;
    refused(
        s.client.log().post(&c, &post("x")).await,
        ErrorCode::NotFound,
        "a stranger posting",
    )?;
    refused(
        s.client.log().messages(&c, &MessagesQuery::default()).await,
        ErrorCode::NotFound,
        "a stranger listing",
    )?;
    let r = w.user("reader").await?;
    w.grant(&r.principal, Verb::Read, format!("channel:{c}"))
        .await?;
    ok(r.client.log().message(&m.id).await, "a reader reading")?;
    refused(
        r.client.log().post(&c, &post("x")).await,
        ErrorCode::Forbidden,
        "a reader posting",
    )?;
    let set = LabelRequest {
        set: [("k".into(), "v".into())].into(),
        ..LabelRequest::default()
    };
    refused(
        r.client.log().label(&m.id, &set).await,
        ErrorCode::Forbidden,
        "a reader labelling",
    )
}

async fn idempotent_writes(w: World) -> Check {
    let raw = w.raw();
    let tok = w.admin().token();
    let c = w.channel("a");
    let path = format!("/channels/{c}/messages");
    let path = path.as_str();
    let send = |key: String, text: &'static str| async move {
        raw.send(
            Method::POST,
            path,
            Some(tok),
            &[("idempotency-key", &key)],
            Body::Json(json!({"text": text})),
        )
        .await
    };
    let k1 = format!("cf-{}", fastrand::u64(..));
    let a = send(k1.clone(), "once")
        .await
        .map_err(|e| fail("an answer", e))?;
    let b = send(k1.clone(), "once")
        .await
        .map_err(|e| fail("an answer", e))?;
    eq(a.status, 201, "the first post")?;
    eq(
        (b.status, &b.body["id"]),
        (201, &a.body["id"]),
        "a repeat answers the first answer:",
    )?;
    let m = send(k1, "different")
        .await
        .map_err(|e| fail("an answer", e))?;
    eq(
        (m.status, m.code()),
        (409, "idempotency_mismatch"),
        "the same key with another body:",
    )?;
    let l = send("k".repeat(201), "x")
        .await
        .map_err(|e| fail("an answer", e))?;
    eq(
        (l.status, l.code()),
        (400, "invalid"),
        "a 201-character key:",
    )?;
    // Concurrent repeats: all get one answer, and one message exists.
    let k2 = format!("cf-{}", fastrand::u64(..));
    let all = futures::future::join_all((0..10).map(|_| send(k2.clone(), "race"))).await;
    let ids: std::collections::BTreeSet<String> = all
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .map(|r| r.body["id"].to_string())
        .collect();
    eq(ids.len(), 1, "distinct ids among ten concurrent repeats")?;
    let roots = w
        .admin()
        .client
        .log()
        .messages(&c, &MessagesQuery::default())
        .await?;
    eq(
        roots.messages.iter().filter(|m| m.text == "race").count(),
        1,
        "messages made by ten repeats",
    )
}

async fn if_absent_race(w: World) -> Check {
    let a = w.admin().client.clone();
    let m = a.log().post(&w.channel("a"), &post("claim me")).await?;
    let tries = (0..12).map(|i| {
        let a = a.clone();
        async move {
            let req = LabelRequest {
                set: [("owner".into(), format!("w{i}"))].into(),
                if_absent: true,
                ..LabelRequest::default()
            };
            (i, a.log().label(&m.id, &req).await)
        }
    });
    let all = futures::future::join_all(tries).await;
    let won: Vec<_> = all
        .iter()
        .filter(|(_, r)| r.is_ok())
        .map(|(i, _)| *i)
        .collect();
    eq(won.len(), 1, "winners of an if_absent race")?;
    let lost_right = all
        .iter()
        .filter(|(_, r)| r.as_ref().err().and_then(|e| e.code()) == Some(ErrorCode::Conflict))
        .count();
    eq(lost_right, 11, "losers answered 409 conflict")?;
    let got = a.log().message(&m.id).await?;
    eq(
        got.labels["owner"].clone(),
        format!("w{}", won[0]),
        "the label",
    )
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "meta",
            "docs/02 routes: /.well-known/stafet, /healthz and /readyz answer anyone",
            &[],
            meta,
        ),
        Scenario::new(
            "post_and_read",
            "docs/02 Message: a root's thread is its id; trusted is null for a person",
            &[],
            post_and_read,
        ),
        Scenario::new(
            "replies_join_the_root",
            "docs/03: a reply names its root in thread; GET /threads is root first, after_seq",
            &[],
            replies_join_the_root,
        ),
        Scenario::new(
            "reply_refusals",
            "docs/03: a reply stays in the root's channel (400); no root is 404",
            &[],
            reply_refusals,
        ),
        Scenario::new(
            "roots_newest_first",
            "docs/02: GET /channels/{path}/messages lists roots newest first, before and limit",
            &[],
            roots_newest_first,
        ),
        Scenario::new(
            "channels_listed_for_readers",
            "docs/02: GET /channels?under= shows only what the caller may read",
            &[],
            channels_listed_for_readers,
        ),
        Scenario::new(
            "a_closed_channel_takes_nothing_new",
            "docs/03: closing a channel closes all under it, until its settings are put again",
            &[],
            a_closed_channel_takes_nothing_new,
        ),
        Scenario::new(
            "settings_are_inherited",
            "docs/03: settings come from the nearest channel up the tree; manage to change",
            &[],
            settings_are_inherited,
        ),
        Scenario::new(
            "labels_all_or_nothing",
            "docs/03: labels set and removed all or nothing; if_absent 409; 64 labels, key 100, value 1000",
            &[],
            labels_all_or_nothing,
        ),
        Scenario::new(
            "shares_by_name",
            "docs/02 POST /channels/{path}/resources: a merge patch, inherited by name, by whoever may post, never a value",
            &[],
            shares_by_name,
        ),
        Scenario::new(
            "text_and_body_limits",
            "docs/03 Limits: text at most 256 KB (413); a body over 1 MB is 413",
            &[],
            text_and_body_limits,
        ),
        Scenario::new(
            "hidden_is_404",
            "docs/02 Conventions and docs/09: what the caller may not read answers 404, not 403",
            &[],
            hidden_is_404,
        ),
        Scenario::new(
            "idempotent_writes",
            "docs/02 and docs/01 Idempotency: a repeat gets the first answer, a different body 409, key at most 200",
            &[],
            idempotent_writes,
        ),
        Scenario::new(
            "if_absent_race",
            "docs/03: of many callers racing an if_absent label, exactly one wins, the rest 409",
            &[],
            if_absent_race,
        ),
        Scenario::new(
            "stream_resumes",
            "docs/03: a stream sends each event's cursor as its id; Last-Event-ID resumes",
            &[],
            super::events::stream_resumes,
        ),
        Scenario::new(
            "cursor_complete_under_concurrent_writers",
            "docs/03: a follower sees every committed event once, in each channel's order",
            &[Need::Alone],
            super::events::cursor_complete,
        ),
    ]
}
