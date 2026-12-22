# How other systems join members to new rooms/topics by declared rules

Research date: 2026-12-21. Feeds the design of "autojoin" for stafet (nested channel
paths like `swarms/acme-v2`; an orchestrator opens a channel per swarm; worker agents
run by runners logged in as a user/service account; joining = poster can give the agent
work, so a wrong join is a security problem).

Legend: **[F]** documented fact (page opened; URL given). **[S]** only from a search
snippet (page not opened). **[I]** my inference. Pages were fetched through a
summarising fetcher, so wording is paraphrase, not verbatim; the fetcher truncated
very long pages (Matrix client-server spec, Synapse config), noted where it matters.

## 0. Summary table

| System | Rule lives on | Both sides agree? | Matches on | Evaluated | Rule/attr change later |
|---|---|---|---|---|---|
| Matrix `restricted` | the room (join_rules `allow`) | room declares; the joiner just needs to be in the named room; joiner opts in by calling /join | membership of another room (space) only | at each join attempt | existing members **not** removed |
| Synapse `auto_join_rooms` | server config (admin) | no | list of room aliases; applies to every new local user | at registration | n/a (one-shot) |
| NATS permissions / wildcard | the server/account config (admin) or auth-callout reply | subscriber must still `SUB`; admin grants | subject tokens `*` `>` | each pub/sub op; a new subject needs no step | `deny` change: see 2 |
| Kafka `subscribe(Pattern)` + PREFIXED ACL | consumer (regex) + admin (ACL) | **both** (regex AND ACL) | topic name | metadata refresh (default 5 min) | ACL change applies on next request |
| MQTT Mosquitto `pattern` / EMQX | admin (broker) | no (client subscribes; ACL gates) | username/clientid substituted into topic | per subscribe (EMQX: cached 1 min) | existing subs may persist |
| Redis PSUBSCRIBE | client; ACL by admin | both | glob on channel name | per command | `resetchannels` disconnects |
| Slack default channels | workspace admin | no | "everyone new" (+ user-group default channels) | at member join | existing members not added |
| Entra dynamic groups (Teams) | group (rule on user attributes) | no; members can't be added by hand | user/device attributes | continuously, async | members added/removed automatically |
| Mattermost group sync | admin links group→team/channel | no | LDAP group membership | at sync | removal only if channel is group-managed |
| Zulip default channels | org admin / inviter | invitee accepts invite | "new user" | at invite acceptance | existing users unaffected |
| Discord onboarding | server admin + the member's answers | partly (member picks) | answers → roles → channel visibility | at join | not covered |
| XMPP bookmarks `autojoin` | the user (own PEP node) | the user | per-bookmark flag | at login / bookmark push | retract → leave |
| IRC NickServ AJOIN | the user | the user | channel list | at identify | n/a |

## 1. Matrix

### 1.1 Join rules — spec
- **[F]** `m.room.join_rules` content has `join_rule` ∈ `public`, `invite`, `knock`,
  `restricted`, `knock_restricted` (+ `private`, reserved). `restricted`: "anyone able
  to satisfy at least one of the allow conditions is able to join the room without
  prior action." `knock_restricted`: may knock like `knock`, or join by satisfying an
  allow condition. Source: https://spec.matrix.org/latest/client-server-api/ (snippet at
  the m.room.join_rules event; opened, 2026-12-21). Room v10 introduced
  `knock_restricted` (v1.3, 2022) [S, search snippet of spec.matrix.org/v1.x/rooms/v10].
- **[F]** Syntax:
  ```json
  {"type":"m.room.join_rules","state_key":"",
   "content":{"join_rule":"restricted",
     "allow":[{"type":"m.room_membership","room_id":"!space:example.org"}]}}
  ```
  Only condition type: `m.room_membership` (satisfied if the user is *joined* to the
  referenced room). Any one condition suffices. Missing/improper `allow` ⇒ effectively
  invite-only. (spec above)
- **Who declares:** the room's admins, via a state event (needs power level). The
  space/parent room does **not** have to consent: any room can name any room_id in
  `allow`. [I] That is safe because the named room only *grants* a join path to its own
  members; it cannot be forced to admit anyone.
- **Matches on:** only "is joined to room X" (space membership is how this is used for
  a space; spaces are just rooms). No name pattern, creator, labels, or user attributes.
  MSC3083 lists MXID/server/password conditions and inheriting rules into child rooms
  as *future work* **[F]** https://raw.githubusercontent.com/matrix-org/matrix-spec-proposals/main/proposals/3083-restricted-rooms.md
- **Evaluated:** at each join attempt (`/join`, `/make_join`, `/send_join`). Resident
  server permits it if user is invited or joined to an allowed room; else 403
  `M_FORBIDDEN`; if it cannot tell, 400 `M_UNABLE_TO_AUTHORISE_JOIN` and the joiner
  tries another server. A server that can issue invites signs the join
  (`join_authorised_via_users_server`). **[F]** MSC3083.
- **Later changes:** **[F]** MSC3083: users who leave the allowed room are **not**
  removed; join rules govern joins, not current membership (like public→invite).
  Removal semantics left to a future MSC; open questions listed (what if the room is
  swapped out of `allow` after someone joined through it).
- **Failure modes (documented):** servers that can issue invites take on trust
  (they must enforce `allow`); if no server in the allowed room is also in the
  restricted room, the check cannot be made; client candidate-server list vs
  authorised-server list can diverge and block joins **[F]** MSC3083.
- **Abuse/security searched:** **no published advisory for a restricted-room/space
  bypass found** (search snippets only) **[S]**. Related, not the same: Synapse 0.31.2
  (2018) fixed joining before `power_levels` existed **[S]**
  https://matrix.org/blog/2018/06/14/security-update-synapse-0-31-2/ ; room v12 (2025)
  addressed state resets and create-event uniqueness **[S]**; matrix-sdk-base
  CVE-2025-66622 (Dec 2025): an invite to a room with non-standard join rules stalled
  sync — DoS via an attacker-chosen join_rule **[S]**.
  [I] The structural risk is the one MSC3083 admits: join rights follow membership of
  another room, and removing someone from that room doesn't evict them.

### 1.2 Spaces, "suggested", auto_join
- **[F]** `m.space.child` (sent in the space; state_key = child room id): `via`
  (required), `order`, `suggested` (display hint: show prominently); empty content
  removes the child. `m.space.parent` (sent in the child): `via`, `canonical`. Clients
  may ignore a parent claim unless the parent has a matching `m.space.child` or the
  claimant has power in the parent. Either side can declare; typical use has both
  agree; one-way links allowed. Source: MSC1772
  https://raw.githubusercontent.com/matrix-org/matrix-spec-proposals/main/proposals/1772-groups-as-rooms.md
  (opened; the final spec's Spaces section was not reachable through the truncating
  fetcher, so confirm against spec.matrix.org before quoting).
- **[F]** MSC1772 says `auto_join` is **not** in the proposal; mentioned only as a
  possible future flag that would make the *client* join listed children, leavable,
  and "more than 100 children" auto-joined is called antisocial / a DoS vector.
- **[I]** Matrix has no spec'd server-side "join everyone in space S to child room C
  automatically". `suggested` is UI only. Auto-join in practice is Synapse config
  (below) or client behaviour (Element: joins suggested rooms in onboarding — **not
  verified**, not opened).

### 1.3 Synapse `auto_join_rooms`
- **[F]** (https://element-hq.github.io/synapse/latest/usage/configuration/config_documentation.html,
  opened 2026-12-21)
  ```yaml
  auto_join_rooms:
    - '#exampleroom:example.com'
  autocreate_auto_join_rooms: true            # default true; creates missing aliases; not spaces
  autocreate_auto_join_rooms_federated: false # default true; fixed at creation
  autocreate_auto_join_room_preset: private_chat   # public_chat | private_chat | trusted_private_chat
  auto_join_mxid_localpart: system            # creator/inviter; required for private presets
  ```
  Joins **newly registered** users only, at registration. Existing rooms must be
  `public`, unless `auto_join_mxid_localpart` is joined and can invite (then invite-only
  rooms work: the server invites then joins). Created by first registrant if no
  localpart set. Declared by server admin only; no per-user/attribute rule; static list.
- **[I]** For an "agent joins new channels" use case it is the wrong shape: a fixed list
  evaluated once per account, no pattern, no creator filter.

## 2. NATS (no join step at all)

- **[F]** Subjects are dot-delimited tokens; `*` matches exactly one token, `>` one or
  more trailing tokens (must be last). A subscriber on `orders.>` receives messages on
  subjects that did not exist when it subscribed; subjects need no creation; interest is
  dynamic, in-memory. https://docs.nats.io/nats-concepts/subjects (opened)
- **[F]** Server-side permissions (https://docs.nats.io/running-a-nats-service/configuration/securing_nats/authorization, opened):
  ```
  authorization { users: [ { user: worker, password: x,
    permissions: { publish:   { allow: ["swarms.*.results"] },
                   subscribe: { allow: ["swarms.>"], deny: ["swarms.secret.>"] } } } ] }
  ```
  An `allow` list denies everything else; `deny` wins on conflict; a user with **no**
  `permissions` block is **unrestricted**; `default_permissions` is never merged with a
  user's own block; subscribe `deny: [">"]` breaks `_INBOX` request-reply;
  a *wildcard* subscription overlapping a deny is **accepted** and denied subjects are
  silently filtered at delivery (no error/log); granting `>` exposes `$JS.API.>` when
  JetStream is on.
- **Which side:** admin config declares what each user may sub/pub; the client still
  sends `SUB`. So "membership" = (pattern the client subscribed) ∩ (admin allow list).
  **A new subject matching an allowed pattern is reachable immediately, with no
  per-subject decision.**
- **Accounts:** isolated subject namespaces; exports/imports are "the one deliberate
  way" to cross; an export with no account list is public to any account; listing
  accounts restricts; stream (one-way pub/sub) vs service (request/reply); an import
  without a matching export fails startup; `account_token_position` keys a wildcard
  export so each importer only gets the subject carrying its own account token
  **[S]** (search snippets of docs.nats.io reference/config/accounts/exports and JWT
  library; cross-account page not opened).
- **Auth callout (NATS ≥2.10):** server publishes each connect attempt to
  `$SYS.REQ.USER.AUTH`; an external service replies with a signed user JWT that
  carries identity, target account **and permissions** — so permissions can be
  computed per connection from external attributes. Requests are readable by any
  subscriber to that subject (isolate in own account; `xkey` encrypts); service is a
  SPOF (2 s default timeout); `auth_users` skip the callout. **[F]**
  https://docs.nats.io/running-a-nats-service/configuration/securing_nats/auth_callout
- **Evaluation / change:** per operation, at connect for JWT-embedded permissions.
  Effect on live connections after a permission change: **not verified** (not found in
  opened pages).
- **[I]** NATS is the purest "pattern + ACL" model: nothing to join; the security
  property is entirely "who may subscribe to this prefix" and "who may publish into it".

## 3. Kafka, MQTT, Redis

### Kafka
- **[F]** `KafkaConsumer.subscribe(Pattern)`: matching "done periodically against all
  topics existing at the time of check"; shorten by lowering `metadata.max.age.ms`
  (default 300000 ms = 5 min); a change in matched topics triggers a group rebalance,
  which only happens inside `poll()`. https://kafka.apache.org/40/javadoc/org/apache/kafka/clients/consumer/KafkaConsumer.html and
  https://kafka.apache.org/40/configuration/consumer-configs/ (opened)
- **[F]** ACLs: resource pattern types `LITERAL` (default), `PREFIXED`, and `*`
  (all). Example: `kafka-acls.sh --add --allow-principal User:Jane --producer --topic Test- --resource-pattern-type prefixed`
  https://kafka.apache.org/40/security/authorization-and-acls/ (opened). The page does
  **not** say outright that a prefixed ACL covers topics created later; **[I]** it
  does, since ACLs are matched by name at request time (verify on a test cluster).
- **Sides:** consumer declares regex; admin declares ACL; access needs **both**.
  `poll()` throws `AuthorizationException` without Read on the subscribed topics or on
  the group. [I] A regex consumer only effectively "sees" topics it may Describe/Read;
  not verified in opened docs.
- `allow.auto.create.topics` (default true client-side; broker must also allow): a
  producer or consumer can create a topic whose name matches somebody's pattern **[F]**
  consumer-configs page. [I] With regex-subscribe + PREFIXED ACL + auto-create, whoever
  can *create* a matching topic and *produce* into it injects into the pattern
  consumers; the defence is the Create ACL, not the consumer regex. Found no incident
  write-up for this; search returned none **[S]**.
- Regex engine differs by client/protocol (KIP-848 moves regex evaluation to the broker)
  **[S]**.

### MQTT
- **Mosquitto [F]** (https://mosquitto.org/man/mosquitto-conf-5.html, opened):
  ```
  user alice
  topic read swarms/#
  pattern write sensor/%u/data     # %u username, %c clientid; must be a whole topic level
  ```
  `deny` evaluated before grants; pattern rules apply to every user; ACL reloaded on
  SIGHUP and "existing subscriptions are affected after reload". `acl_file` is
  suggested to be replaced by the `mosquitto_acl_file` plugin.
  Maintainers note (mailing list, **[S]**): ACL must be checked on every publish since
  both subscriptions and ACLs may contain wildcards.
- **EMQX [F]** (docs.emqx.com authz/file.html, authz.html, mqtt-auto-subscription.html,
  opened): rule `{allow, {username, "x"}, subscribe, ["t/${username}/#"]}.`; also
  `{client_attr, ...}`, `{re, "regex"}` for who; `eq` for exact topic; first match wins;
  `no_match` default deny from 6.0; `deny_action` ignore|disconnect. Per-client authz
  cache (default 1 min TTL). **Rule changes do not revoke existing subscriptions**; a
  persistent session restores stored subs without re-checking; revoke by deleting the
  session.
- **EMQX "Auto Subscribe" [F]:** the *broker* subscribes a client to topics with
  `${clientid}`/`${username}`/`${host}` after connect, no SUBSCRIBE sent; rule is
  declared in Dashboard by admin; applies to clients connecting after rule creation; the
  page says nothing about ACL interaction (unverified whether ACL is applied to auto
  subscriptions).
- **[I]** MQTT `${username}`-templated topics are the closest to "worker X may read
  `swarms/<its-own-id>/#`": identity substituted into the pattern; no per-room list.

### Redis
- **[F]** `PSUBSCRIBE` glob patterns (`h*llo`, `h[ae]llo`); ACL `&pattern` channel
  permissions; "`PSUBSCRIBE` requires a **literal** match between its channel patterns
  and those allowed for the user" (while PUBLISH/SUBSCRIBE are pattern-matched);
  `resetchannels` disconnects Pub/Sub clients that lose access; from 7.0
  `acl-pubsub-default` is `resetchannels`. https://redis.io/docs/latest/operate/oss_and_stack/management/security/acl/ (opened).
  [I] A good design hint: require the subscriber's pattern to be *covered by* an allowed
  pattern, and enforce on revocation.

## 4. Slack, Teams/Entra, Mattermost, Zulip, Discord

### Slack
- **[F]** Default channels (https://slack.com/help/articles/201898998-Set-default-channels-for-new-members, opened):
  admins list **public** channels; **new members** are added at join; existing members
  are **not**; guests are not; #general always; at org level required vs optional, max
  25; creating a new org-wide default adds all org members. Page silent on whether
  members can leave.
- **[F/S]** User groups can have "up to 100 default channels to automatically add
  group members to" (opened create-a-user-group page confirms the number; whether
  already-members and later additions are covered, and what removal does, is not stated).
- Channel management rules / Slack Connect approval: **not opened** (not covered).
- Declared by workspace admin only; matches "is a new member" or "member of user group".
  No name-pattern rule. Evaluated once, at join.
- Incident search: **no documented incident** of default-channel leaks found. Nearest
  items [S]: Slack AI prompt-injection exposing private channel data (2024, patched);
  public channels readable by every member (any default channel is public by design).

### Entra ID dynamic membership (backs Teams)
- **[F]** https://learn.microsoft.com/en-us/entra/identity/users/groups-dynamic-membership
  (opened; page dated 2026-11-17):
  ```
  user.department -eq "Sales"
  (user.country -eq "US") -and (user.department -in ["Marketing","Sales"])
  user.mailNickName -endsWith "-vendor"
  (user.extension_<appGuid>_OfficeNumber -eq "123")
  ```
  Operators `-eq -ne -startsWith -contains -match(regex) -in -any -all`, `-and -or -not`;
  rule body ≤3,072 chars; ≤15,000 dynamic groups per tenant (troubleshooting page says
  5,000 — **conflicting pages**; the 15,000 one is newer). Matches on **user/device
  attributes** including extension attributes and `memberOf` (preview, deprecated).
- **Declared by** the group (owner/admin). Members cannot be added/removed by hand.
- **Evaluated** continuously: when attributes change the system re-evaluates all rules;
  satisfy → added, stop satisfying → **removed**. Rule edit removes members who no longer
  match. Processing is asynchronous: small tenants "less than a few minutes", large
  "30 minutes or longer", first population up to 24 h
  (https://learn.microsoft.com/en-us/entra/identity/users/groups-troubleshooting, opened,
  2026-03-25). Teams may take up to ~2 h to show changes [S].
- **[F] Security guidance, directly on point:** group security "depends on who can
  modify the attributes referenced in the rule"; on-prem AD attributes may allow SELF
  write; role-assignable groups forbid dynamic membership for this reason.
- **[F] New:** an *agent's user account* is a user in Entra and is evaluated by
  user-based rules, so an agent account can fall into a dynamic group by matching a rule
  unless the rule excludes agents; agent *identities* (service principals) are not
  supported as dynamic members.
- Teams: a team backed by a dynamic M365 group — owners cannot add/remove members;
  converting a static group to dynamic removes all existing members first
  (https://learn.microsoft.com/en-us/microsoftteams/dynamic-memberships, **[S]** snippet).

### Mattermost
- **[F]** (https://docs.mattermost.com/administration-guide/onboard/ad-ldap-groups-synchronization.html, opened):
  admin links an LDAP group to a team/channel as default. New users get it at first
  login; existing users at next sync. Leaving the LDAP group does **not** remove from
  team/channel unless "Sync Group Members" is enabled (private team/channel only), in
  which case removal is at next sync and users who left manually aren't re-added
  (unless "Re-add Removed Members on Sync", v10.9+, off by default). Public channels
  can't be group-managed; guests can't be added.
  → two modes: *grant-once* vs *membership follows the rule*.

### Zulip
- **[F]** (https://zulip.com/help/set-default-channels-for-new-users, opened): org
  admins set default channels (public/web-public only); applied when the invitee
  **accepts** the invite, using defaults at that moment; inviter can choose a different
  channel set per invite or invite link; "anyone who can send invitations can subscribe
  invitees to any combination of default channels"; existing-user effect and
  unsubscribing not stated on that page.

### Discord
- **[S]** (search snippets; support.discord.com page returned 403): Onboarding —
  admin sets Default Channels visible to all new members; Customization Questions whose
  answers assign **roles** and channels; needs Manage Server + Manage Roles.
  [I] Channel access in Discord is role-based permission overwrites, so "auto-role"
  is the join mechanism; roles can also be granted by bots on member join (not opened).

## 5. IRC / XMPP (brief)
- **XMPP XEP-0402 [F]** (https://xmpp.org/extensions/xep-0402.html, opened):
  `<conference jid="room@muc.example" autojoin="true"/>` stored in the *user's own*
  private PEP node `urn:xmpp:bookmarks:1`. Clients join all `autojoin` rooms at
  login and on bookmark push; autojoin→false or retraction ⇒ leave (v1.2.0). The user
  declares; the room isn't consulted (room still enforces its own affiliation/invite).
  [I] Bookmarks sync across a user's clients, so a compromised client can plant an
  autojoin on all of them; spec doesn't discuss it.
- **IRC services [S]:** NickServ `AJOIN ADD|DEL|LIST` (Anope; source ns_ajoin.cpp);
  user-declared per account, applied at identify; channel's own mode/ban/invite still
  applies; services admins can list another nick's list. No official Anope manual page
  opened.

## 6. Pattern+ACL vs explicit membership list

No dedicated academic/industry write-up found that compares the two for security.
What exists, all **[S]** (search snippets, not opened):
- Solace ACL docs: wildcard subscription that includes an excepted subject is still
  allowed (`animals/c*` allowed when `animals/cats` is excepted) — exceptions don't
  compose with wildcards.
- IBM MQ: topic authorization applies whether or not the topic is defined.
- Eclipse Amlen: structure the topic string so wildcard matching is bounded.
- Privacy paper (arXiv 2110.15150): a wildcard can span permitted and forbidden topics;
  rewrite as multiple concrete subscriptions.
- Confirmed by opened NATS docs **[F]**: wildcard sub overlapping a deny is accepted
  and filtered silently.

**Incidents:** none found in which pattern-based auto-subscription or a default-channel
rule leaked data or let someone inject into automated consumers. I did not find (and
did not exhaustively search CVE/HackerOne databases for) one; absence of evidence only.
The only vendor-documented *class* of problem is Entra's "attribute write permission"
warning (above).

## 7. Inferences for stafet (not documented anywhere)
1. Every system separates **eligibility** (who/what could join) from **act of joining**;
   the safest ones need both sides: Kafka (regex AND ACL), Redis (literal cover),
   NATS (SUB ∩ allow), Matrix (room's `allow` ∩ user's own /join), Entra (rule only
   — no second consent, hence its warning).
2. Rules keyed on **mutable, user-writable attributes** are the documented hazard
   (Entra). A channel's *name* and *opener* in stafet are written by whoever can
   create channels — the analogue. Rule on the opener's identity is only as strong as
   who may create under that path.
3. **Revocation semantics diverge:** Matrix/Slack/Mattermost-default: grant once, never
   revoke; Entra: continuous reconcile; EMQX: not revoked until session deleted; Redis:
   `resetchannels` disconnects. For "posters can give work", grant-once is the risky
   choice; reconcile-on-change is safer but needs an owner-visible delay window
   (Entra up to hours).
4. Auto-create + wildcard grant (Kafka/NATS) = the creator of any matching name reaches
   all subscribers; the Create/path-prefix permission is the real control.
5. Cap on fan-out: MSC1772 calls >100 auto-joins antisocial; Slack caps user-group
   defaults at 100 and org defaults at 25.

## 8. Not covered / not verified
- Matrix spec's own Spaces and Restricted-rooms sections (fetcher truncated; relied on
  MSC3083/MSC1772 and snippets); Element's handling of suggested rooms; Matrix knock
  details beyond the join-rule enum; any restricted-room CVE (none found by search only).
- NATS: cross-account page, JWT/operator mode permission changes on live connections,
  scoped signing keys; Kafka: whether a PREFIXED ACL covers later topics (inferred),
  Describe-ACL effect on regex visibility, KIP-848 regex details.
- Slack channel-management rules, Slack Connect approval; Teams primary docs (only
  snippets); Discord primary docs (403); Mattermost/Zulip auto-add of existing users
  on rule change beyond what's stated; IRC services primary manual; HiveMQ/Solace/IBM
  primary docs.
- No incident reports found; no search of CVE databases beyond one query.
