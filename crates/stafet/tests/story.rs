//! A whole story through commands only: a person signs in by invite,
//! registers an agent from its folder, posts a task for it; the agent
//! claims it, replies and completes it; the person reads what happened.

mod common;

use common::*;
use stafet_testkit::TestServer;

#[tokio::test(flavor = "multi_thread")]
async fn a_task_from_post_to_done_through_commands_only() {
    let s = TestServer::start().await;
    let person = admin(&s).await;
    let me = person.run(&["whoami"]).await.ok();
    assert!(me.stdout.contains("principal  user:admin"), "{}", me.stdout);
    assert!(me.stdout.contains("team:admin"));

    let agent = agent_machine(&person, &s, "echo").await;
    let made = person
        .run(&[
            "--json",
            "task",
            "new",
            "demo",
            "say hello",
            "--for",
            "agent:demo/echo",
        ])
        .await
        .ok();
    let id = id_of(&made);
    assert_eq!(made.json()["state"], "ready");

    let claimed = agent.run(&["task", "claim"]).await.ok();
    assert!(
        claimed
            .stdout
            .starts_with(&format!("claimed  {id}  for agent:demo/echo")),
        "{}",
        claimed.stdout
    );
    // The attempt token is kept privately for the holder commands that follow.
    let kept = agent.state().join("claims").join(format!("{id}.json"));
    assert!(kept.exists());

    agent.run(&["reply", &id, "working on it"]).await.ok();
    agent
        .run(&["task", "renew", &id, "--spent", "0.01"])
        .await
        .ok();
    let done = agent.run(&["task", "done", &id, "hello back"]).await.ok();
    assert_eq!(done.stdout.trim(), format!("completed  {id}  completed"));
    assert!(!kept.exists(), "a settled claim's token is forgotten");

    let shown = person
        .run(&["--json", "task", "show", &id])
        .await
        .ok()
        .json();
    assert_eq!(shown["state"], "completed");
    assert_eq!(shown["outcome"]["text"], "hello back");
    assert_eq!(shown["outcome"]["by"], "agent:demo/echo");

    let thread = person.run(&["read", &id]).await.ok();
    assert!(thread.stdout.contains("user:admin"));
    assert!(thread.stdout.contains("  say hello"));
    // The reply was the attempt's: the agent, through no runner.
    assert!(
        thread.stdout.contains("agent:demo/echo  "),
        "{}",
        thread.stdout
    );
    assert!(thread.stdout.contains("  working on it"));

    let listed = person.run(&["task", "list", "--state", "all"]).await.ok();
    assert!(listed.stdout.contains(&id) && listed.stdout.contains("completed"));
    let wait = person.run(&["task", "wait", &id]).await;
    assert_eq!(wait.code, 0, "{}", wait.all());
}

#[tokio::test(flavor = "multi_thread")]
async fn posts_channels_and_settings() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let posted = p
        .run(&["post", "web/reviews", "the deploy is red"])
        .await
        .ok();
    assert!(posted.stdout.starts_with("posted  msg_"));
    p.run_in(
        &["post", "web", "-", "--label", "kind=alert"],
        "from stdin\n",
    )
    .await
    .ok();
    let read = p.run(&["--json", "read", "web"]).await.ok().json();
    assert_eq!(read["messages"][0]["text"], "from stdin");
    assert_eq!(read["messages"][0]["labels"]["kind"], "alert");
    let ch = p.run(&["channels", "--under", "web"]).await.ok();
    assert!(ch.stdout.contains("web/reviews  just now"), "{}", ch.stdout);
    let set = p
        .run(&[
            "channel",
            "set",
            "web",
            "--person",
            "user:admin",
            "--start-deadline",
            "5m",
        ])
        .await
        .ok();
    assert!(set.stdout.contains("start deadline  5m"), "{}", set.stdout);
}

#[tokio::test(flavor = "multi_thread")]
async fn access_commands_grant_and_answer() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let agent = agent_machine(&p, &s, "echo").await;
    let no = agent.run(&["can", "post", "channel:ops"]).await;
    assert_eq!(no.code, 1, "{}", no.all());
    p.run(&["grant", "agent:demo/echo", "post", "channel:ops"])
        .await
        .ok();
    let yes = agent.run(&["can", "post", "channel:ops"]).await.ok();
    assert_eq!(yes.stdout.trim(), "yes");
    let gs = p.run(&["grants", "--resource", "channel:ops"]).await.ok();
    assert!(
        gs.stdout.contains("agent:demo/echo  post  channel:ops"),
        "{}",
        gs.stdout
    );
    p.run(&["revoke", "agent:demo/echo", "post", "channel:ops"])
        .await
        .ok();
    assert_eq!(agent.run(&["can", "post", "channel:ops"]).await.code, 1);
    let shown = p.run(&["agent", "show", "agent:demo/echo"]).await.ok();
    assert!(
        shown.stdout.contains("owner       team:demo"),
        "{}",
        shown.stdout
    );
}
