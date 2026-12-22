use std::str::FromStr;

use cedar_policy::{Entities, PolicySet};
use proptest::prelude::*;
use stafet_proto::{
    ChannelPath, Id, IdKind, Principal,
    api::{
        authzen,
        policies::{PolicyAction, Words as ProtoWords},
    },
};

use crate::*;

fn p(s: &str) -> Principal {
    s.parse().unwrap()
}
fn path(s: &str) -> ChannelPath {
    s.parse().unwrap()
}

/// Fixed teams, so the same account always has the same ones.
fn account(name: &str) -> Account {
    let teams: &[&str] = match name {
        "user:ada" => &["team:payments"],
        "user:bob" => &["team:data"],
        "svc:ci" => &["team:payments", "team:data"],
        _ => &[],
    };
    Account {
        principal: p(name),
        teams: teams.iter().map(|t| p(t)).collect(),
    }
}

const AGENT: &str = "agent:web/bot";

#[derive(Debug)]
struct Case {
    owner: &'static str,
    channel: &'static str,
    opener: &'static str,
    author: Author,
    origin: &'static str,
}

impl Case {
    /// Everything is ada's, in `payments/refunds/q4`.
    fn ada() -> Self {
        Case {
            owner: "user:ada",
            channel: "payments/refunds/q4",
            opener: "user:ada",
            author: Author::Account(account("user:ada")),
            origin: "user:ada",
        }
    }
    fn facts(&self) -> Facts {
        Facts {
            agent: AgentFacts {
                name: p(AGENT),
                owner: account(self.owner),
            },
            task: TaskFacts {
                id: Id::new(IdKind::Message),
                channel: path(self.channel),
                opener: Some(account(self.opener)),
                author: self.author.clone(),
                origin: Some(account(self.origin)),
            },
        }
    }
    fn decide(&self, policies: &[&str]) -> Decision {
        decide(&self.facts(), &stored(policies)).unwrap()
    }
}

fn stored(sources: &[&str]) -> Vec<StoredPolicy> {
    sources
        .iter()
        .enumerate()
        .map(|(i, s)| StoredPolicy {
            id: format!("p{i}"),
            version: 1,
            source: (*s).to_owned(),
        })
        .collect()
}

fn ids(v: &[PolicyRef]) -> Vec<&str> {
    v.iter().map(|r| r.id.as_str()).collect()
}

const FORBID_ALL: &str = r#"forbid (principal, action == Action::"take", resource);"#;
const PERMIT_ALL: &str = r#"permit (principal, action == Action::"take", resource);"#;

// ---- the default

#[test]
fn default_takes_own_owners_tasks() {
    let d = Case::ada().decide(&[]);
    assert!(d.allowed());
    assert_eq!(ids(&d.deciding), [OWN_ID]);
    assert_eq!(d.words, Words::Instructions);
}

#[test]
fn default_refuses_another_author_or_origin() {
    let mut c = Case::ada();
    c.author = Author::Account(account("user:bob"));
    assert_eq!(c.decide(&[]).verdict, Verdict::NoPermitMatched);
    let mut c = Case::ada();
    c.origin = "user:bob";
    assert_eq!(c.decide(&[]).verdict, Verdict::NoPermitMatched);
    let mut c = Case::ada();
    c.author = Author::Hook(p("hook:gh"));
    assert!(!c.decide(&[]).allowed());
}

#[test]
fn default_refuses_an_agent_author_even_of_the_same_owner() {
    let mut c = Case::ada();
    c.author = Author::Agent {
        name: p("agent:other"),
        owner: Some(account("user:ada")),
    };
    assert!(!c.decide(&[]).allowed());
}

// ---- facts nobody recorded

#[test]
fn an_unknown_opener_or_origin_is_nobody_and_never_an_error() {
    let mut f = Case::ada().facts();
    f.task.opener = None;
    f.task.origin = None;
    let run = |src: &str| decide(&f, &stored(&[src])).unwrap();
    // The default needs a known origin.
    assert_eq!(run(PERMIT_ALL).deciding.len(), 1);
    assert_eq!(decide(&f, &[]).unwrap().verdict, Verdict::NoPermitMatched);
    // Two unknowns are not the same one, and neither is in a team.
    for when in [
        "resource.opener == resource.origin",
        "resource.opener in Team::\"payments\"",
        "resource.origin == principal.owner",
    ] {
        let d = run(&format!(
            "permit (principal, action == Action::\"take\", resource) when {{ {when} }};"
        ));
        assert_eq!(d.verdict, Verdict::NoPermitMatched, "{when}");
    }
    // A `forbid` that reads one does not match, and does not fail.
    let src = "forbid (principal, action == Action::\"take\", resource) \
               when { resource.opener == Actor::\"user:bob\" };";
    let d = decide(&f, &stored(&[PERMIT_ALL, src])).unwrap();
    assert!(d.allowed(), "{d:?}");
    assert!(d.problems.is_empty());
}

#[test]
fn an_author_no_account_owns_is_only_itself() {
    let mut c = Case::ada();
    c.author = Author::Agent {
        name: p("agent:stray"),
        owner: None,
    };
    let named = takes_from_policy(&p(AGENT), &[p("agent:stray")]).unwrap();
    assert!(c.decide(&[&named]).allowed());
    let team = takes_from_policy(&p(AGENT), &[p("team:payments")]).unwrap();
    assert!(!c.decide(&[&team]).allowed());
}

#[test]
fn a_vetted_policy_says_every_principal_it_names() {
    let v = vet(&takes_from_policy(
        &p(AGENT),
        &[p("agent:lead"), p("hook:gh"), p("team:data"), p("user:bob")],
    )
    .unwrap())
    .unwrap();
    let mut want: Vec<Principal> = [AGENT, "agent:lead", "hook:gh", "team:data", "user:bob"]
        .iter()
        .map(|s| p(s))
        .collect();
    want.sort();
    assert_eq!(v.mentions.into_iter().collect::<Vec<_>>(), want);
    // In a set, and through the typed entity.
    let v = vet(
        "forbid (principal, action == Action::\"take\", resource in Channel::\"web\") \
         when { [Actor::\"svc:ci\", Actor::\"agent:x/y\"].contains(resource.author) \
                || resource.author in Hook::\"pd\" };",
    )
    .unwrap();
    let got: Vec<String> = v.mentions.iter().map(ToString::to_string).collect();
    for w in ["svc:ci", "agent:x/y", "hook:pd"] {
        assert!(got.iter().any(|g| g == w), "{w} in {got:?}");
    }
}

// ---- deny

#[test]
fn no_permit_matched_names_what_was_considered() {
    let mut c = Case::ada();
    c.origin = "user:bob";
    let join = join_policy(&p(AGENT), &path("data")).unwrap();
    let d = c.decide(&[&join]);
    assert_eq!(d.verdict, Verdict::NoPermitMatched);
    assert!(d.deciding.is_empty());
    assert_eq!(ids(&d.in_scope), [OWN_ID, "p0"]);
    assert_eq!(d.reason(), "no permit matched; considered builtin:own, p0");
}

#[test]
fn forbid_beats_permit() {
    let join = join_policy(&p(AGENT), &path("payments")).unwrap();
    let forbid = r#"forbid (principal == Agent::"web/bot", action == Action::"take", resource in Channel::"payments/refunds");"#;
    let d = Case::ada().decide(&[&join, forbid]);
    assert_eq!(d.verdict, Verdict::Forbidden);
    assert_eq!(ids(&d.deciding), ["p1"]);
}

#[test]
fn forbid_beats_the_default_too() {
    let d = Case::ada().decide(&[FORBID_ALL]);
    assert_eq!(d.verdict, Verdict::Forbidden);
    assert_eq!(ids(&d.deciding), ["p0"]);
}

#[test]
fn a_forbid_that_does_not_apply_changes_nothing() {
    let forbid = r#"forbid (principal == Agent::"web/bot", action == Action::"take", resource in Channel::"data");"#;
    assert!(Case::ada().decide(&[forbid]).allowed());
}

#[test]
fn allow_names_every_satisfied_permit() {
    let d = Case::ada().decide(&[PERMIT_ALL]);
    assert_eq!(ids(&d.deciding), ["builtin:own", "p0"]);
}

// ---- policies that fail

const OVERFLOWS: &str = r#"when { 9223372036854775807 + 1 > 0 }"#;

#[test]
fn a_permit_that_errors_is_reported_and_permits_nothing() {
    let mut c = Case::ada();
    c.origin = "user:bob";
    let bad = format!(r#"permit (principal, action == Action::"take", resource) {OVERFLOWS};"#);
    let d = c.decide(&[&bad]);
    assert_eq!(d.verdict, Verdict::NoPermitMatched);
    assert_eq!(d.problems.len(), 1);
    assert_eq!(d.problems[0].policy.id, "p0");
}

#[test]
fn a_forbid_that_errors_denies() {
    let bad = format!(r#"forbid (principal, action == Action::"take", resource) {OVERFLOWS};"#);
    let d = Case::ada().decide(&[&bad]);
    assert_eq!(d.verdict, Verdict::PolicyError);
    assert!(!d.allowed());
    assert_eq!(d.problems[0].policy.id, "p0");
}

#[test]
fn an_unreadable_policy_denies() {
    let d = Case::ada().decide(&["permit (principal"]);
    assert_eq!(d.verdict, Verdict::PolicyError);
    assert_eq!(d.problems[0].policy.id, "p0");
}

#[test]
fn a_repeated_id_is_refused() {
    let two = vec![
        StoredPolicy {
            id: "x".into(),
            version: 1,
            source: PERMIT_ALL.into(),
        },
        StoredPolicy {
            id: "x".into(),
            version: 2,
            source: PERMIT_ALL.into(),
        },
    ];
    assert!(decide(&Case::ada().facts(), &two).is_err());
}

// ---- whole segments

#[test]
fn a_path_covers_whole_segments_only() {
    let team = team_policy(&p("team:payments"), &path("payments")).unwrap();
    for (channel, expect) in [
        ("payments", true),
        ("payments/refunds", true),
        ("payments/refunds/q4", true),
        ("payments-eu", false),
        ("payments.eu", false),
        ("pay", false),
        ("data", false),
    ] {
        let mut c = Case::ada();
        c.channel = channel;
        // Not the default's case: make it need the team policy.
        c.author = Author::Account(account("svc:ci"));
        c.opener = "svc:ci";
        c.origin = "svc:ci";
        assert_eq!(c.decide(&[&team]).allowed(), expect, "{channel}");
    }
}

#[test]
fn a_join_covers_whole_segments_only() {
    let join = join_policy(&p(AGENT), &path("payments/refunds")).unwrap();
    let mut c = Case::ada();
    c.origin = "user:bob";
    for (channel, expect) in [
        ("payments/refunds", true),
        ("payments/refunds/q4", true),
        ("payments", false),
        ("payments/refunds-eu", false),
    ] {
        c.channel = channel;
        assert_eq!(c.decide(&[&join]).allowed(), expect, "{channel}");
    }
}

// ---- the team template

fn team_case() -> Case {
    Case {
        owner: "svc:ci",
        channel: "payments/refunds",
        opener: "user:ada",
        author: Author::Account(account("user:ada")),
        origin: "user:ada",
    }
}

#[test]
fn team_template_allows_agents_of_team_accounts() {
    let team = team_policy(&p("team:payments"), &path("payments")).unwrap();
    let d = team_case().decide(&[&team]);
    assert!(d.allowed(), "{d:?}");
    assert_eq!(ids(&d.deciding), ["p0"]);
}

#[test]
fn team_template_counts_an_agent_of_a_member_as_the_member() {
    let team = team_policy(&p("team:payments"), &path("payments")).unwrap();
    let mut c = team_case();
    c.author = Author::Agent {
        name: p("agent:helper"),
        owner: Some(account("user:ada")),
    };
    assert!(c.decide(&[&team]).allowed());
    c.author = Author::Agent {
        name: p("agent:helper"),
        owner: Some(account("user:bob")),
    };
    assert!(!c.decide(&[&team]).allowed());
}

#[test]
fn team_template_needs_opener_author_and_origin_in_the_team() {
    let team = team_policy(&p("team:payments"), &path("payments")).unwrap();
    let mut c = team_case();
    c.opener = "user:bob";
    assert!(!c.decide(&[&team]).allowed(), "opener outside");
    let mut c = team_case();
    c.author = Author::Account(account("user:bob"));
    assert!(!c.decide(&[&team]).allowed(), "author outside");
    let mut c = team_case();
    c.origin = "user:bob";
    assert!(!c.decide(&[&team]).allowed(), "origin outside");
    let mut c = team_case();
    c.author = Author::Hook(p("hook:gh"));
    assert!(!c.decide(&[&team]).allowed(), "a hook is no team member");
}

#[test]
fn team_template_is_for_the_teams_agents_only() {
    let team = team_policy(&p("team:payments"), &path("payments")).unwrap();
    let mut c = team_case();
    c.owner = "user:bob";
    assert!(!c.decide(&[&team]).allowed());
}

// ---- takes_from

#[test]
fn takes_from_lists_authors() {
    let tf = takes_from_policy(&p(AGENT), &[p("user:bob"), p("hook:gh")]).unwrap();
    let mut c = Case::ada();
    c.origin = "user:ada";
    c.author = Author::Account(account("user:bob"));
    assert!(c.decide(&[&tf]).allowed());
    c.author = Author::Hook(p("hook:gh"));
    assert!(c.decide(&[&tf]).allowed());
    c.author = Author::Hook(p("hook:other"));
    assert!(!c.decide(&[&tf]).allowed());
    c.author = Author::Account(account("svc:ci"));
    assert!(!c.decide(&[&tf]).allowed());
}

#[test]
fn takes_from_a_user_is_exact_and_a_team_is_everyone_in_it() {
    let user = takes_from_policy(&p(AGENT), &[p("user:bob")]).unwrap();
    let team = takes_from_policy(&p(AGENT), &[p("team:data")]).unwrap();
    let mut c = Case::ada();
    c.owner = "user:bob";
    // bob's agent posted it: not bob.
    c.author = Author::Agent {
        name: p("agent:b"),
        owner: Some(account("user:bob")),
    };
    assert!(!c.decide(&[&user]).allowed());
    assert!(c.decide(&[&team]).allowed());
    c.author = Author::Account(account("svc:ci"));
    assert!(c.decide(&[&team]).allowed(), "ci is in data");
    c.author = Author::Account(account("user:ada"));
    assert!(!c.decide(&[&team]).allowed());
}

#[test]
fn takes_from_is_for_its_agent_only() {
    let tf = takes_from_policy(&p("agent:someone/else"), &[p("user:bob")]).unwrap();
    let mut c = Case::ada();
    c.author = Author::Account(account("user:bob"));
    assert!(!c.decide(&[&tf]).allowed());
}

#[test]
fn takes_from_refuses_nobody_everyone_and_non_agents() {
    assert!(takes_from_policy(&p(AGENT), &[]).is_err());
    assert!(takes_from_policy(&p(AGENT), &[Principal::EVERYONE]).is_err());
    assert!(takes_from_policy(&p("user:ada"), &[p("user:bob")]).is_err());
}

// ---- join

#[test]
fn join_is_for_its_agent_and_path() {
    let join = join_policy(&p(AGENT), &path("data")).unwrap();
    let mut c = Case::ada();
    c.channel = "data/x";
    c.author = Author::Account(account("user:bob"));
    c.origin = "user:bob";
    assert!(c.decide(&[&join]).allowed());
    let other = join_policy(&p("agent:other"), &path("data")).unwrap();
    assert!(!c.decide(&[&other]).allowed());
}

// ---- webhooks

fn hook_case() -> Case {
    let mut c = Case::ada();
    c.channel = "alerts/prod";
    c.author = Author::Hook(p("hook:gh"));
    c
}

#[test]
fn a_hook_trigger_makes_its_words_data() {
    let t = webhook_policies(&p(AGENT), &p("hook:gh"), &path("alerts"), false).unwrap();
    assert_eq!(t.len(), 1);
    let d = hook_case().decide(&[&t[0]]);
    assert!(d.allowed());
    assert_eq!(d.words, Words::Data);
}

#[test]
fn a_hook_trigger_with_instructions_says_so() {
    let t = webhook_policies(&p(AGENT), &p("hook:gh"), &path("alerts"), true).unwrap();
    assert_eq!(t.len(), 2);
    let both: Vec<&str> = t.iter().map(String::as_str).collect();
    let d = hook_case().decide(&both);
    assert!(d.allowed());
    assert_eq!(d.words, Words::Instructions);
    assert_eq!(ids(&d.obeyed_by), ["p1"]);
}

#[test]
fn obey_alone_takes_nothing() {
    let t = webhook_policies(&p(AGENT), &p("hook:gh"), &path("alerts"), true).unwrap();
    let d = hook_case().decide(&[&t[1]]);
    assert!(!d.allowed());
}

#[test]
fn a_forbid_on_obey_keeps_the_task_but_not_the_instructions() {
    let t = webhook_policies(&p(AGENT), &p("hook:gh"), &path("alerts"), true).unwrap();
    let f = r#"forbid (principal, action == Action::"obey", resource);"#;
    let d = hook_case().decide(&[&t[0], &t[1], f]);
    assert!(d.allowed());
    assert_eq!(d.words, Words::Data);
}

#[test]
fn a_forbid_on_obey_that_errors_keeps_the_words_data() {
    let t = webhook_policies(&p(AGENT), &p("hook:gh"), &path("alerts"), true).unwrap();
    let bad = format!(r#"forbid (principal, action == Action::"obey", resource) {OVERFLOWS};"#);
    let d = hook_case().decide(&[&t[0], &t[1], &bad]);
    assert!(d.allowed());
    assert_eq!(d.words, Words::Data);
}

#[test]
fn a_hook_trigger_is_for_that_hook_and_path() {
    let t = webhook_policies(&p(AGENT), &p("hook:gh"), &path("alerts"), false).unwrap();
    let mut c = hook_case();
    c.author = Author::Hook(p("hook:other"));
    assert!(!c.decide(&[&t[0]]).allowed());
    let mut c = hook_case();
    c.channel = "elsewhere";
    assert!(!c.decide(&[&t[0]]).allowed());
}

#[test]
fn only_hook_tasks_are_ever_data() {
    let d = Case::ada().decide(&[]);
    assert_eq!(d.words, Words::Instructions);
}

// ---- hostile names

const HOSTILE: &[&str] = &[
    r#"a"b"#,
    r"a\b",
    "a\nb",
    "a\"; permit(principal,action,resource); //",
    r#""; permit(principal,action,resource);"#,
    "a\\\"",
    "é\u{0}\u{202e}x",
    "}; forbid (principal, action, resource); {",
];

#[test]
fn a_hostile_name_stays_one_string_in_one_policy() {
    for h in HOSTILE {
        let src = format!(
            "permit (principal == {}, action == Action::\"take\", resource is Task) when {{ resource.author == {} }};",
            schema::uid("Agent", h),
            schema::uid("Actor", h),
        );
        let set = PolicySet::from_str(&src).unwrap_or_else(|e| panic!("{h:?}: {e}"));
        assert_eq!(set.policies().count(), 1, "{h:?}");
        let json = set.policies().next().unwrap().to_json().unwrap();
        assert_eq!(json["principal"]["entity"]["id"], *h, "{h:?}");
        assert_eq!(
            json["conditions"][0]["body"]["=="]["right"]["Value"]["__entity"]["id"], *h,
            "{h:?}"
        );
    }
}

#[test]
fn hostile_names_never_get_as_far_as_a_policy() {
    for h in HOSTILE {
        assert!(
            Principal::new(stafet_proto::PrincipalKind::Agent, h).is_err(),
            "{h:?}"
        );
        assert!(h.parse::<ChannelPath>().is_err(), "{h:?}");
        // And a hand-written one is vetted as a scope, not trusted.
        let src = format!(
            "permit (principal == {}, action == Action::\"take\", resource);",
            schema::uid("Agent", h)
        );
        assert!(vet(&src).is_err(), "{h:?}");
    }
}

// ---- vetting

#[test]
fn vet_reads_the_scope() {
    let v = vet(r#"permit (principal == Agent::"web/bot", action == Action::"take", resource in Channel::"payments");"#).unwrap();
    assert_eq!(v.effect, Effect::Permit);
    assert_eq!(v.principal, PrincipalScope::Agent(p("agent:web/bot")));
    assert_eq!(v.path, Some(path("payments")));
    assert_eq!(v.index_key(), "payments");

    let v =
        vet(r#"forbid (principal in Team::"data", action == Action::"take", resource);"#).unwrap();
    assert_eq!(v.effect, Effect::Forbid);
    assert_eq!(v.principal, PrincipalScope::Team(p("team:data")));
    assert_eq!(v.path, None);
    assert_eq!(v.index_key(), "");

    let v =
        vet(r#"permit (principal in User::"ada", action == Action::"obey", resource);"#).unwrap();
    assert_eq!(v.principal, PrincipalScope::Account(p("user:ada")));
    assert_eq!(v.action, Act::Obey);
    let v = vet(r#"permit (principal in Svc::"ci", action == Action::"take", resource);"#).unwrap();
    assert_eq!(v.principal, PrincipalScope::Account(p("svc:ci")));
    let v = vet(PERMIT_ALL).unwrap();
    assert_eq!(v.principal, PrincipalScope::Any);
}

#[test]
fn vet_refuses() {
    let refused = [
        ("two policies", format!("{PERMIT_ALL}\n{PERMIT_ALL}")),
        ("none", "// nothing".to_owned()),
        ("a static policy beside a template", format!("{PERMIT_ALL}\npermit (principal == ?principal, action == Action::\"take\", resource);")),
        ("a slot", r#"permit (principal == ?principal, action == Action::"take", resource);"#.to_owned()),
        ("a resource slot", r#"permit (principal, action == Action::"take", resource in ?resource);"#.to_owned()),
        ("another action", r#"permit (principal, action == Action::"read", resource);"#.to_owned()),
        ("any action", "permit (principal, action, resource);".to_owned()),
        ("an action set", r#"permit (principal, action in [Action::"take", Action::"obey"], resource);"#.to_owned()),
        ("like on a path", r#"permit (principal, action == Action::"take", resource) when { principal.owner == resource.author && "abc" like "a*" };"#.to_owned()),
        ("like in forbid", r#"forbid (principal, action == Action::"take", resource) unless { context.x like "p*" };"#.to_owned()),
        ("an extension", r#"permit (principal, action == Action::"take", resource) when { ip("1.2.3.4").isIpv4() };"#.to_owned()),
        ("an unknown attribute", r#"permit (principal, action == Action::"take", resource) when { resource.nope == principal.owner };"#.to_owned()),
        ("a type error", r#"permit (principal, action == Action::"take", resource) when { resource.author };"#.to_owned()),
        ("an unknown entity type", r#"permit (principal == Robot::"x", action == Action::"take", resource);"#.to_owned()),
        ("a user as the principal", r#"permit (principal == User::"ada", action == Action::"take", resource);"#.to_owned()),
        ("an is-scope on another type", r#"permit (principal is User, action == Action::"take", resource);"#.to_owned()),
        ("a resource that is a task", r#"permit (principal, action == Action::"take", resource == Task::"t");"#.to_owned()),
        ("a bad path", r#"permit (principal, action == Action::"take", resource in Channel::"A/b");"#.to_owned()),
        ("a bad agent name", r#"permit (principal == Agent::"a b", action == Action::"take", resource);"#.to_owned()),
        ("too long", format!("{PERMIT_ALL}{}", " ".repeat(MAX_SOURCE))),
        ("an injected second policy", r#"permit (principal == Agent::"x", action == Action::"take", resource); permit (principal, action, resource);"#.to_owned()),
    ];
    for (what, src) in refused {
        assert!(vet(&src).is_err(), "{what} was accepted");
    }
}

#[test]
fn the_schema_validates_every_built_in() {
    let me = p(AGENT);
    let mut all = vec![
        own_policy(),
        team_policy(&p("team:payments"), &path("payments/refunds")).unwrap(),
        takes_from_policy(
            &me,
            &[
                p("user:ada"),
                p("svc:ci"),
                p("agent:x/y"),
                p("hook:gh"),
                p("team:data"),
            ],
        )
        .unwrap(),
        join_policy(&me, &path("a/b")).unwrap(),
    ];
    all.extend(webhook_policies(&me, &p("hook:gh"), &path("alerts"), true).unwrap());
    for src in &all {
        vet(src).unwrap_or_else(|e| panic!("{src}\n{e}"));
    }
}

#[test]
fn built_ins_vet_to_the_scope_they_were_built_for() {
    let v = vet(&team_policy(&p("team:payments"), &path("payments")).unwrap()).unwrap();
    assert_eq!(v.principal, PrincipalScope::Team(p("team:payments")));
    assert_eq!(v.path, Some(path("payments")));
    let v = vet(&join_policy(&p(AGENT), &path("a")).unwrap()).unwrap();
    assert_eq!(v.principal, PrincipalScope::Agent(p(AGENT)));
    let v = vet(&takes_from_policy(&p(AGENT), &[p("user:ada")]).unwrap()).unwrap();
    assert_eq!(v.path, None);
}

#[test]
fn builders_refuse_the_wrong_kind() {
    assert!(team_policy(&p("user:ada"), &path("a")).is_err());
    assert!(join_policy(&p("user:ada"), &path("a")).is_err());
    assert!(webhook_policies(&p(AGENT), &p("user:ada"), &path("a"), false).is_err());
    assert!(webhook_policies(&p("user:ada"), &p("hook:gh"), &path("a"), false).is_err());
}

#[test]
fn the_entities_fit_the_schema() {
    let mut c = Case::ada();
    c.author = Author::Agent {
        name: p("agent:helper"),
        owner: Some(account("svc:ci")),
    };
    let es = entities(&c.facts()).unwrap();
    Entities::from_entities(es.iter().cloned(), Some(schema())).unwrap();
    let mut c = Case::ada();
    c.author = Author::Hook(p("hook:gh"));
    let es = entities(&c.facts()).unwrap();
    Entities::from_entities(es.iter().cloned(), Some(schema())).unwrap();
}

#[test]
fn facts_of_the_wrong_kind_are_refused() {
    let mut c = Case::ada();
    c.author = Author::Hook(p("user:bob"));
    assert!(decide(&c.facts(), &[]).is_err());
    let mut f = Case::ada().facts();
    f.agent.name = p("user:ada");
    assert!(decide(&f, &[]).is_err());
    let mut f = Case::ada().facts();
    f.task.opener.as_mut().unwrap().teams = vec![p("user:bob")];
    assert!(decide(&f, &[]).is_err());
}

// ---- may_write

fn writer() -> Writer {
    Writer {
        admin: false,
        accounts: vec![p("user:ada"), p("svc:ci")],
        teams: vec![p("team:payments")],
        manages: vec![path("payments")],
    }
}
fn v(src: &str) -> Vetted {
    vet(src).unwrap()
}

#[test]
fn a_permit_for_my_agents() {
    let w = writer();
    let mine = v(
        r#"permit (principal == Agent::"web/bot", action == Action::"take", resource in Channel::"data");"#,
    );
    assert!(may_write(&mine, &w, Some(&p("user:ada"))).is_ok());
    assert!(may_write(&mine, &w, Some(&p("user:bob"))).is_err());
    assert!(may_write(&mine, &w, None).is_err());
    let acct = v(r#"permit (principal in Svc::"ci", action == Action::"take", resource);"#);
    assert!(may_write(&acct, &w, None).is_ok());
    let other = v(r#"permit (principal in User::"bob", action == Action::"take", resource);"#);
    assert!(may_write(&other, &w, None).is_err());
}

#[test]
fn a_team_permit_needs_the_team_and_the_path() {
    let w = writer();
    let ok = v(
        r#"permit (principal in Team::"payments", action == Action::"take", resource in Channel::"payments/refunds");"#,
    );
    assert!(may_write(&ok, &w, None).is_ok());
    let wrong_path = v(
        r#"permit (principal in Team::"payments", action == Action::"take", resource in Channel::"data");"#,
    );
    assert!(may_write(&wrong_path, &w, None).is_err());
    let wrong_team = v(
        r#"permit (principal in Team::"data", action == Action::"take", resource in Channel::"payments");"#,
    );
    assert!(may_write(&wrong_team, &w, None).is_err());
    let everywhere =
        v(r#"permit (principal in Team::"payments", action == Action::"take", resource);"#);
    assert!(may_write(&everywhere, &w, None).is_err());
    let sibling = v(
        r#"permit (principal in Team::"payments", action == Action::"take", resource in Channel::"payments-eu");"#,
    );
    assert!(
        may_write(&sibling, &w, None).is_err(),
        "payments does not cover payments-eu"
    );
}

#[test]
fn an_unscoped_permit_is_never_written() {
    let mut w = writer();
    w.admin = true;
    assert!(may_write(&v(PERMIT_ALL), &w, None).is_err());
}

#[test]
fn a_forbid_by_an_admin_or_a_path_manager() {
    let mut w = writer();
    let anywhere = v(FORBID_ALL);
    assert!(may_write(&anywhere, &w, None).is_err());
    let here = v(
        r#"forbid (principal, action == Action::"take", resource in Channel::"payments/refunds");"#,
    );
    assert!(may_write(&here, &w, None).is_ok());
    let there = v(r#"forbid (principal, action == Action::"take", resource in Channel::"data");"#);
    assert!(may_write(&there, &w, None).is_err());
    w.admin = true;
    assert!(may_write(&anywhere, &w, None).is_ok());
    assert!(may_write(&there, &w, None).is_ok());
}

// ---- the index

#[test]
fn keys_are_everywhere_and_each_ancestor() {
    assert_eq!(
        keys_in_scope(&path("payments/refunds/q4")),
        ["", "payments", "payments/refunds", "payments/refunds/q4"]
    );
    assert_eq!(keys_in_scope(&path("payments")), ["", "payments"]);
    assert!(!keys_in_scope(&path("payments-eu")).contains(&"payments".to_owned()));
    assert_eq!(index_key(None), "");
    assert_eq!(index_key(Some(&path("a/b"))), "a/b");
}

// ---- AuthZEN

#[test]
fn an_answer_names_what_decided_and_on_a_refusal_what_applied() {
    let r = Case::ada().decide(&[]).answer(PolicyAction::Take, |_| true);
    assert!(r.decision);
    assert_eq!(r.context.verdict, authzen::Verdict::Allow);
    assert_eq!(ids(&r.context.deciding), [OWN_ID]);
    assert!(r.context.applied.is_empty());
    assert_eq!(r.context.words, Some(ProtoWords::Instructions));

    let mut c = Case::ada();
    c.origin = "user:bob";
    let r = c
        .decide(&[PERMIT_ALL
            .replace("principal,", "principal == Agent::\"x\",")
            .as_str()])
        .answer(PolicyAction::Take, |_| true);
    assert!(!r.decision);
    assert_eq!(r.context.applied.len(), 2);
    assert_eq!(r.context.words, None);
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(json["decision"], false);
    assert_eq!(json["context"]["verdict"], "no_permit_matched");
    assert_eq!(
        json["context"]["reason"],
        "no permit matched; considered builtin:own, p0"
    );
}

#[test]
fn an_answer_leaves_out_what_its_reader_may_not_read() {
    let d = Case::ada().decide(&[FORBID_ALL]);
    let r = d.answer(PolicyAction::Take, |p| p.id != "p0");
    assert!(!r.decision);
    assert!(!serde_json::to_string(&r).unwrap().contains("p0"));
    assert_eq!(
        r.context.reason, "forbidden by policies you may not read",
        "it still says the lists are not all"
    );
    assert_eq!(ids(&r.context.applied), [OWN_ID]);
}

#[test]
fn an_answer_about_obey_is_whether_the_words_are_instructions() {
    let t = webhook_policies(&p(AGENT), &p("hook:gh"), &path("alerts"), true).unwrap();
    let obey = |policies: &[&str]| {
        hook_case()
            .decide(policies)
            .answer(PolicyAction::Obey, |_| true)
    };
    let yes = obey(&[&t[0], &t[1]]);
    assert!(yes.decision);
    assert_eq!(ids(&yes.context.deciding), ["p1"]);

    // It may take the task, and the words are data: no permit to obey.
    let data = obey(&[&t[0]]);
    assert!(!data.decision);
    assert_eq!(data.context.verdict, authzen::Verdict::NoPermitMatched);
    assert_eq!(data.context.words, Some(ProtoWords::Data));

    // Forbidden, by a forbid that matched or by one that failed.
    let bad = format!(r#"forbid (principal, action == Action::"obey", resource) {OVERFLOWS};"#);
    for f in [
        r#"forbid (principal, action == Action::"obey", resource);"#,
        &bad,
    ] {
        let no = obey(&[&t[0], &t[1], f]);
        assert!(!no.decision);
        assert_eq!(no.context.verdict, authzen::Verdict::Forbidden);
        assert_eq!(ids(&no.context.deciding), ["p2"], "{f}");
    }

    // A person's words are instructions to whoever may take the task.
    let own = Case::ada().decide(&[]).answer(PolicyAction::Obey, |_| true);
    assert!(own.decision);
    // What may not be taken is not obeyed.
    assert!(!obey(&[&t[1]]).decision);
}

// ---- properties

const OWNERS: [&str; 3] = ["user:ada", "user:bob", "svc:ci"];
const CHANNELS: [&str; 5] = [
    "payments",
    "payments/refunds/q4",
    "payments-eu",
    "data",
    "data/x",
];

fn author_of(i: usize) -> Author {
    match i {
        0..=2 => Author::Account(account(OWNERS[i])),
        3..=5 => Author::Agent {
            name: p("agent:helper"),
            owner: Some(account(OWNERS[i - 3])),
        },
        _ => Author::Hook(p("hook:gh")),
    }
}

fn case_strategy() -> impl Strategy<Value = Case> {
    (0..3usize, 0..5usize, 0..3usize, 0..7usize, 0..3usize).prop_map(|(o, c, op, a, or)| Case {
        owner: OWNERS[o],
        channel: CHANNELS[c],
        opener: OWNERS[op],
        author: author_of(a),
        origin: OWNERS[or],
    })
}

fn pool() -> Vec<(bool, String)> {
    let me = p(AGENT);
    let mut v = vec![
        (true, join_policy(&me, &path("payments")).unwrap()),
        (true, join_policy(&me, &path("data/x")).unwrap()),
        (true, takes_from_policy(&me, &[p("user:bob")]).unwrap()),
        (true, takes_from_policy(&me, &[p("team:data"), p("hook:gh")]).unwrap()),
        (true, team_policy(&p("team:payments"), &path("payments")).unwrap()),
        (true, team_policy(&p("team:data"), &path("data")).unwrap()),
        (true, PERMIT_ALL.to_owned()),
        (false, FORBID_ALL.to_owned()),
        (false, r#"forbid (principal == Agent::"web/bot", action == Action::"take", resource in Channel::"payments");"#.to_owned()),
        (false, r#"forbid (principal, action == Action::"take", resource) when { resource.author == Actor::"user:bob" };"#.to_owned()),
        (false, r#"forbid (principal in Team::"payments", action == Action::"take", resource in Channel::"data");"#.to_owned()),
    ];
    v.extend(
        webhook_policies(&me, &p("hook:gh"), &path("payments"), false)
            .unwrap()
            .into_iter()
            .map(|s| (true, s)),
    );
    v
}

fn pick(mask: u32, want_permit: Option<bool>) -> Vec<String> {
    pool()
        .into_iter()
        .enumerate()
        .filter(|(i, (permit, _))| mask >> i & 1 == 1 && want_permit.is_none_or(|w| w == *permit))
        .map(|(_, (_, s))| s)
        .collect()
}

fn allowed(c: &Case, srcs: &[String]) -> bool {
    let refs: Vec<&str> = srcs.iter().map(String::as_str).collect();
    c.decide(&refs).allowed()
}

proptest! {
    #[test]
    fn a_forbid_in_scope_always_wins(c in case_strategy(), pm in 0u32..4096, fi in 0usize..4) {
        let forbids: Vec<String> = pool().into_iter().filter(|(p, _)| !p).map(|(_, s)| s).collect();
        let f = forbids[fi].clone();
        let alone = [f.clone()];
        let refs: Vec<&str> = alone.iter().map(String::as_str).collect();
        // Only where that forbid applies on its own.
        prop_assume!(c.decide(&refs).verdict == Verdict::Forbidden);
        let mut set = pick(pm, Some(true));
        set.push(f);
        let refs: Vec<&str> = set.iter().map(String::as_str).collect();
        let d = c.decide(&refs);
        prop_assert_eq!(d.verdict, Verdict::Forbidden);
    }

    #[test]
    fn adding_a_permit_never_turns_allow_into_deny(c in case_strategy(), m in 0u32..4096, pi in 0usize..8) {
        let base = pick(m, None);
        let extra: Vec<String> = pool().into_iter().filter(|(p, _)| *p).map(|(_, s)| s).collect();
        let mut more = base.clone();
        more.push(extra[pi].clone());
        prop_assert!(!allowed(&c, &base) || allowed(&c, &more));
    }

    #[test]
    fn adding_a_forbid_never_turns_deny_into_allow(c in case_strategy(), m in 0u32..4096, fi in 0usize..4) {
        let base = pick(m, None);
        let forbids: Vec<String> = pool().into_iter().filter(|(p, _)| !p).map(|(_, s)| s).collect();
        let mut more = base.clone();
        more.push(forbids[fi].clone());
        prop_assert!(allowed(&c, &base) || !allowed(&c, &more));
    }

    #[test]
    fn the_default_allows_exactly_own_author_and_origin(c in case_strategy()) {
        let own = account(c.owner).principal;
        let expect = matches!(&c.author, Author::Account(a) if a.principal == own)
            && account(c.origin).principal == own;
        prop_assert_eq!(c.decide(&[]).allowed(), expect);
    }

    #[test]
    fn the_decision_does_not_depend_on_policy_order(c in case_strategy(), m in 0u32..4096) {
        let mut a = pick(m, None);
        let fwd = allowed(&c, &a);
        a.reverse();
        prop_assert_eq!(fwd, allowed(&c, &a));
    }
}

fn principal_of(kind: usize, i: usize) -> Principal {
    let names = [
        ["user:ada", "user:bob", "svc:ci"],
        ["team:payments", "team:data", "team:ops"],
        ["agent:a", "agent:b", "agent:c"],
    ];
    p(names[kind][i])
}

fn vetted_strategy() -> impl Strategy<Value = Vetted> {
    (
        any::<bool>(),
        0..4usize,
        0..3usize,
        proptest::option::of(0..4usize),
    )
        .prop_map(|(permit, scope, i, pth)| Vetted {
            mentions: Default::default(),
            effect: if permit {
                Effect::Permit
            } else {
                Effect::Forbid
            },
            action: Act::Take,
            principal: match scope {
                0 => PrincipalScope::Any,
                1 => PrincipalScope::Agent(principal_of(2, i)),
                2 => PrincipalScope::Account(principal_of(0, i)),
                _ => PrincipalScope::Team(principal_of(1, i)),
            },
            path: pth.map(|j| path(["payments", "payments/refunds", "data", "payments-eu"][j])),
        })
}

fn writer_strategy() -> impl Strategy<Value = Writer> {
    (
        any::<bool>(),
        proptest::sample::subsequence(vec![0usize, 1, 2], 0..=3),
        proptest::sample::subsequence(vec![0usize, 1, 2], 0..=3),
        proptest::sample::subsequence(vec![0usize, 1, 2, 3], 0..=4),
    )
        .prop_map(|(admin, acc, teams, manages)| Writer {
            admin,
            accounts: acc.into_iter().map(|i| principal_of(0, i)).collect(),
            teams: teams.into_iter().map(|i| principal_of(1, i)).collect(),
            manages: manages
                .into_iter()
                .map(|j| path(["payments", "payments/refunds", "data", "payments-eu"][j]))
                .collect(),
        })
}

proptest! {
    #[test]
    fn a_non_manager_never_permits_for_someone_elses_agent(
        v in vetted_strategy(), w in writer_strategy(), owner in 0..3usize,
    ) {
        prop_assume!(v.effect == Effect::Permit);
        let owner = principal_of(0, owner);
        let r = may_write(&v, &w, Some(&owner));
        match &v.principal {
            PrincipalScope::Any => prop_assert!(r.is_err()),
            PrincipalScope::Agent(_) => prop_assert_eq!(r.is_ok(), w.accounts.contains(&owner)),
            PrincipalScope::Account(a) => prop_assert_eq!(r.is_ok(), w.accounts.contains(a)),
            PrincipalScope::Team(t) => {
                let manages = v.path.as_ref().is_some_and(|p| w.manages.iter().any(|m| m.covers(p)));
                prop_assert_eq!(r.is_ok(), w.teams.contains(t) && manages);
            }
        }
    }

    #[test]
    fn a_forbid_is_written_by_admins_and_path_managers_only(
        v in vetted_strategy(), w in writer_strategy(),
    ) {
        prop_assume!(v.effect == Effect::Forbid);
        let covered = v.path.as_ref().is_some_and(|p| w.manages.iter().any(|m| m.covers(p)));
        prop_assert_eq!(may_write(&v, &w, None).is_ok(), w.admin || covered);
    }

    #[test]
    fn keys_are_exactly_the_segment_wise_ancestors(
        segs in proptest::collection::vec("[a-c][a-c.-]{0,2}", 1..5),
        other in proptest::collection::vec("[a-c][a-c.-]{0,2}", 1..5),
    ) {
        let full = path(&segs.join("/"));
        let keys = keys_in_scope(&full);
        let mut expect = vec![String::new()];
        for i in 1..=segs.len() {
            expect.push(segs[..i].join("/"));
        }
        prop_assert_eq!(&keys, &expect);
        // A stored key is in scope for the task exactly when it covers it.
        let k = path(&other.join("/"));
        prop_assert_eq!(keys.contains(&index_key(Some(&k))), k.covers(&full));
    }
}

// ---- cost

/// `cargo test -p stafet-policy --release -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, not a check"]
fn decisions_per_second() {
    use std::time::Instant;
    let facts = Case::ada().facts();
    for n in [1usize, 10, 100] {
        let policies: Vec<StoredPolicy> = (0..n)
            .map(|i| StoredPolicy {
                id: format!("p{i}"),
                version: 1,
                source: join_policy(&p(&format!("agent:other-{i}")), &path("payments")).unwrap(),
            })
            .collect();
        let rounds = 2000;
        let t = Instant::now();
        for _ in 0..rounds {
            assert!(decide(&facts, &policies).unwrap().allowed());
        }
        let parsing = t.elapsed() / rounds;
        let bundle = Bundle::new(&policies).unwrap();
        let t = Instant::now();
        for _ in 0..rounds {
            assert!(decide_with(&facts, &bundle).unwrap().allowed());
        }
        let cached = t.elapsed() / rounds;
        println!(
            "{n:>4} in scope: {:>9.0}/s parsing each time ({parsing:?}); {:>9.0}/s with a Bundle ({cached:?})",
            1.0 / parsing.as_secs_f64(),
            1.0 / cached.as_secs_f64()
        );
    }
}

#[test]
fn a_reason_names_a_few_policies_and_counts_the_rest() {
    let many: Vec<StoredPolicy> = (0..30)
        .map(|i| StoredPolicy {
            id: format!("pol_{i:02}"),
            version: 1,
            source: join_policy(&p("agent:other"), &path("payments")).unwrap(),
        })
        .collect();
    let mut c = Case::ada();
    c.author = Author::Account(account("user:bob"));
    let d = decide(&c.facts(), &many).unwrap();
    assert_eq!(d.in_scope.len(), 31);
    let r = d.reason();
    assert!(
        r.contains("builtin:own") && r.contains("and 21 more"),
        "{r}"
    );
    assert!(!r.contains("pol_29"), "{r}");
}
