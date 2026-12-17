//! The claim, due and list queries on 100,000 tasks use indexes, not a
//! scan of the table. The SQL here has the shapes `tasks/claim.rs`,
//! `tasks/sweep.rs` and `tasks/routes.rs` build, with values filled in.

use serde_json::Value;
use stafet_testkit::TestDb;

/// 100,000 tasks over 200 channels and 50 agents: most finished, some
/// ready, claimed, waiting or blocked, as a board that has run a while.
const FILL: &str = r#"
insert into messages (id, channel, seq, thread, author, text, at)
select u, 'proj/c' || (i % 200), i, u, 'user:ada', 'task number ' || i || ' flaky test', now()
from (select i, uuid_in(md5(i::text)::cstring) as u from generate_series(1, 100000) i) x;

insert into tasks (id, channel, state, owner, assignee, holder, epoch, lease_until, due_at,
                   created_at, updated_at, search, body)
select m.id, m.channel, st,
       'user:ada', 'agent:w' || (m.seq % 50),
       case when st = 'claimed' then 'agent:w' || (m.seq % 50) end,
       1,
       case when st = 'claimed' then now() + interval '5 minutes' end,
       case when st = 'ready' then now() + interval '2 minutes'
            when st = 'claimed' then now() + interval '5 minutes' end,
       now() - make_interval(secs => 100000 - m.seq), now(),
       to_tsvector('simple', m.text), '{}'
from messages m,
     lateral (select case when m.seq % 100 < 90 then 'completed'
                          when m.seq % 100 < 95 then 'ready'
                          when m.seq % 100 < 98 then 'claimed'
                          when m.seq % 100 < 99 then 'waiting'
                          else 'blocked' end as st) s;
analyze tasks;
"#;

const QUERIES: &[(&str, &str)] = &[
    (
        "claim, one agent",
        "select t.id, t.channel, t.assignee from tasks t where t.state = 'ready'
           and t.assignee = any('{agent:w7}') order by t.created_at, t.id limit 16",
    ),
    (
        "claim, a runner's five agents under a channel",
        "select t.id, t.channel, t.assignee from tasks t where t.state = 'ready'
           and t.assignee = any('{agent:w1,agent:w2,agent:w3,agent:w4,agent:w5}')
           and (t.channel = 'proj/c1' or (t.channel > 'proj/c1/' and t.channel < 'proj/c10'))
           order by t.created_at, t.id limit 16",
    ),
    (
        "due",
        "select id, channel from tasks where due_at <= now() + interval '3 minutes'
           order by due_at limit 100",
    ),
    (
        "attempt check",
        "select exists (select from tasks where id = '5c0b4e5b-0a2e-6b6d-1a0e-6b6c0e5f1a2b'
           and state = 'claimed' and epoch = 1 and (lease_until is null or lease_until > now()))",
    ),
    (
        "live claims of an agent",
        "select holder, count(*) from tasks where state = 'claimed' and holder = any('{agent:w7}')
           and (lease_until is null or lease_until > now()) group by holder",
    ),
    (
        "list, open",
        "select body from tasks t where true
           and t.state in ('waiting', 'ready', 'claimed', 'blocked')
           order by t.id desc limit 50",
    ),
    (
        "list, by assignee",
        "select body from tasks t where true and t.state in ('waiting', 'ready', 'claimed', 'blocked')
           and t.assignee = 'agent:w7' order by t.id desc limit 50",
    ),
    (
        "list, under a channel, all states",
        "select body from tasks t where true and (t.channel = 'proj/c7'
           or (t.channel > 'proj/c7/' and t.channel < 'proj/c70')) order by t.id desc limit 50",
    ),
    (
        "list, text",
        "select body from tasks t where true and t.search @@ plainto_tsquery('simple', 'number4242')
           order by t.id desc limit 50",
    ),
];

/// Node types in a plan, with the relation each reads.
fn nodes(plan: &Value, out: &mut Vec<String>) {
    let kind = plan["Node Type"].as_str().unwrap_or("");
    let rel = plan["Relation Name"].as_str().unwrap_or("");
    let index = plan["Index Name"].as_str().unwrap_or("");
    out.push(format!("{kind} {rel} {index}").trim().to_owned());
    for p in plan["Plans"].as_array().into_iter().flatten() {
        nodes(p, out);
    }
}

#[tokio::test]
async fn task_queries_use_indexes_on_100k_tasks() {
    let db = TestDb::new().await;
    let pool = db.pool(1).await;
    sqlx::raw_sql(FILL).execute(&pool).await.unwrap();
    for (what, sql) in QUERIES {
        let explain = format!("explain (analyze, format json) {sql}");
        let plan: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(explain))
            .fetch_one(&pool)
            .await
            .unwrap();
        let mut seen = vec![];
        nodes(&plan[0]["Plan"], &mut seen);
        let ms = plan[0]["Execution Time"].as_f64().unwrap();
        eprintln!("{what}: {ms:.3} ms; {}", seen.join(" > "));
        assert!(
            !seen.iter().any(|n| n.starts_with("Seq Scan tasks")),
            "{what} scans the table: {seen:?}"
        );
    }
}
