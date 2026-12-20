//! Files: streamed in, attached only by their uploader, readable by whoever
//! can read a message that has one, served as downloads, swept when left
//! unattached.

use std::{path::PathBuf, time::Duration};

use reqwest::Method;
use serde_json::json;
use stafet_proto::Verb;
use stafet_testkit::{TestCaller, TestServer};

async fn server() -> (TestServer, PathBuf) {
    let dir = std::env::temp_dir().join(format!("stafet-files-{}", uuid::Uuid::now_v7()));
    let d = dir.clone();
    let s = TestServer::start_with(move |c| c.files = d.to_string_lossy().into_owned()).await;
    (s, dir)
}

async fn upload(
    c: &TestCaller,
    channel: &str,
    name: &str,
    ty: &str,
    body: &[u8],
) -> stafet_testkit::Resp {
    let rb = c
        .request(
            Method::POST,
            &format!("/files?channel={channel}&name={name}"),
        )
        .header("content-type", ty)
        .body(body.to_vec());
    c.send(rb).await
}

async fn fetch(c: &TestCaller, id: &str) -> reqwest::Response {
    c.request(Method::GET, &format!("/files/{id}"))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_file_is_read_by_who_can_read_a_message_with_it() {
    let (s, _dir) = server().await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    s.grant("user:bob", Verb::Read, "channel:web").await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    let eve = s.caller("user:eve").await;
    let page = b"<script>alert(1)</script>";
    let r = upload(&ada, "web", "x.html", "text/html", page).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("file_"));
    assert_eq!(r.body["size"], json!(page.len()));
    assert_eq!(
        r.body["sha256"],
        json!(stafet_crypto::hex(&stafet_crypto::sha256(page)))
    );
    assert_eq!(fetch(&bob, &id).await.status(), 404, "not attached yet");
    assert_eq!(fetch(&ada, &id).await.status(), 200, "its uploader");

    let m = ada
        .post(
            "/channels/web/messages",
            &json!({"text": "see", "files": [id]}),
        )
        .await;
    assert_eq!(m.status, 201, "{:?}", m.body);
    assert_eq!(m.body["files"], json!([id]));
    let got = bob
        .get(&format!("/messages/{}", m.body["id"].as_str().unwrap()))
        .await;
    assert_eq!(got.body["files"], json!([id]));

    let res = fetch(&bob, &id).await;
    assert_eq!(res.status(), 200);
    let h = res.headers().clone();
    assert_eq!(
        h["content-type"], "application/octet-stream",
        "html is not served as html"
    );
    assert!(
        h["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(res.bytes().await.unwrap().as_ref(), page);
    assert_eq!(
        fetch(&eve, &id).await.status(),
        404,
        "eve reads no message with it"
    );
}

#[tokio::test]
async fn only_the_uploader_attaches_and_only_in_its_channel() {
    let (s, _dir) = server().await;
    for who in ["user:ada", "user:bob"] {
        s.grant(who, Verb::Manage, "channel:web").await;
        s.grant(who, Verb::Manage, "channel:ops").await;
    }
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    let id = upload(&ada, "web", "a.txt", "text/plain", b"hi").await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = bob
        .post(
            "/channels/web/messages",
            &json!({"text": "mine", "files": [id]}),
        )
        .await;
    assert_eq!(r.status, 400, "bob did not upload it");
    let r = ada
        .post(
            "/channels/ops/messages",
            &json!({"text": "x", "files": [id]}),
        )
        .await;
    assert_eq!(r.status, 400, "uploaded to web, not ops");
    let r = ada
        .post(
            "/channels/web/messages",
            &json!({"text": "x", "files": [id, id]}),
        )
        .await;
    assert_eq!(r.status, 400, "twice");
    let r = ada
        .post(
            "/channels/web/messages",
            &json!({"text": "x", "files": [id]}),
        )
        .await;
    assert_eq!(r.status, 201);
    let r = upload(
        &s.caller("user:eve").await,
        "web",
        "a.txt",
        "text/plain",
        b"x",
    )
    .await;
    assert_eq!(r.status, 404, "eve cannot post in web");
}

#[tokio::test]
async fn ids_cannot_reach_outside_the_store() {
    let (s, dir) = server().await;
    s.grant("user:ada", Verb::Manage, "channel:*").await;
    let ada = s.caller("user:ada").await;
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("secret.txt"), b"not yours").unwrap();
    let up = upload(&ada, "web", "..%2F..%2Fsecret.txt", "text/plain", b"ok").await;
    assert_eq!(up.status, 201, "a name is only a name");
    for bad in [
        "..%2Fsecret.txt",
        "..%2F..%2Fetc%2Fpasswd",
        "file_..%2F..%2Fsecret.txt",
        "file_00000000000000000000000000000000",
        "msg_0193b2c0f0a07000800000000000000a",
        "file_0193B2C0F0A07000800000000000000A",
        "%2E%2E",
    ] {
        let res = fetch(&ada, bad).await;
        let status = res.status().as_u16();
        let body = res.bytes().await.unwrap();
        assert!(matches!(status, 400 | 404), "{bad}: {status}");
        assert!(
            !String::from_utf8_lossy(&body).contains("not yours"),
            "{bad}"
        );
    }
    let r = ada
        .send(ada.request(Method::POST, "/files?channel=../web").body("x"))
        .await;
    assert_eq!(r.status, 400);
}

#[tokio::test]
async fn a_file_over_25_mb_is_refused_even_without_a_length() {
    let (s, _dir) = server().await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    let ada = s.caller("user:ada").await;
    let chunk = bytes::Bytes::from(vec![7u8; 1 << 20]);
    let chunks: Vec<Result<bytes::Bytes, std::io::Error>> =
        (0..26).map(|_| Ok(chunk.clone())).collect();
    let body = reqwest::Body::wrap_stream(futures::stream::iter(chunks));
    let r = ada
        .send(ada.request(Method::POST, "/files?channel=web").body(body))
        .await;
    assert_eq!((r.status, r.code()), (413, "too_large"));
    let n: i64 = sqlx::query_scalar("select count(*) from files")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn unattached_files_are_swept_after_a_day() {
    let dir = std::env::temp_dir().join(format!("stafet-files-{}", uuid::Uuid::now_v7()));
    let d = dir.clone();
    let s = TestServer::start_with(move |c| c.files = d.to_string_lossy().into_owned()).await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    let ada = s.caller("user:ada").await;
    let kept = upload(&ada, "web", "k", "text/plain", b"k").await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let gone = upload(&ada, "web", "g", "text/plain", b"g").await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let fresh = upload(&ada, "web", "f", "text/plain", b"f").await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ada.post(
        "/channels/web/messages",
        &json!({"text": "x", "files": [kept]}),
    )
    .await;
    sqlx::query("update files set created_at = now() - interval '2 days' where id <> $1")
        .bind(uuid::Uuid::parse_str(&fresh[5..]).unwrap())
        .execute(s.ctx().pool())
        .await
        .unwrap();
    let mut left = vec![];
    for _ in 0..100 {
        s.ctx().kick_sweeps();
        left = sqlx::query_scalar::<_, uuid::Uuid>("select id from files order by id")
            .fetch_all(s.ctx().pool())
            .await
            .unwrap();
        if left.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let left: Vec<String> = left
        .iter()
        .map(|u| format!("file_{}", u.simple()))
        .collect();
    assert!(
        left.contains(&kept) && left.contains(&fresh) && !left.contains(&gone),
        "{left:?}"
    );
    assert_eq!(fetch(&ada, &gone).await.status(), 404);
    assert!(!dir.join("files").join(&gone[5..]).exists());
    assert_eq!(fetch(&ada, &kept).await.status(), 200);
}
