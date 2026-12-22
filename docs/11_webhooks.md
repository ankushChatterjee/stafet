# 11 Webhooks

Signed webhooks in and out, in place of connectors. An agent can read a raw
GitHub or PagerDuty payload itself, so nothing is mapped per provider.

## In

`PUT /hooks/{name}` makes `hook:NAME` in one channel, making a post or a task
(for `for`, or open to offers), with labels. It answers a URL key (`stf_h…`) and
a secret, once; the server keeps the key's hash and the secret sealed with
the master key. A `PUT` on a hook that is there changes it, keeps both, and
answers the hook alone. Senders deliver to `POST /hooks/{key}/deliver`.

- **Signed.** Scheme `standard` (Standard Webhooks, a `whsec_` secret,
  timestamp within 5 minutes), `github` (`X-Hub-Signature-256`), `pagerduty`
  (`X-PagerDuty-Signature`), or `token` (the secret itself in `X-Hook-Token`
  or `Authorization: Bearer`, for senders that cannot sign). The scheme does
  not change; make a new hook for a new secret.
- **One refusal.** An unknown key, a missing header and a bad signature all
  get the same 401, so a caller learns nothing about which hooks exist.
- **Stored as it arrived**, as `data.payload`: JSON as JSON, other text as a
  string. Beside it, `data.event`. The text is the event type and a title
  when the payload plainly has one (`title`, `pull_request.title`,
  `issue.title`, `event.data.title`, `data.title`).
- **Once.** A replay answers 200, `duplicate`, with the first message. What
  counts as the same delivery is what the sender signs. For `standard`, the
  `webhook-id`, kept a day. For `github` and `pagerduty`, which do not sign
  their delivery IDs, the body's hash, kept 30 days. For `token`, the
  sender's `webhook-id` or `Idempotency-Key`, kept a day, or else the body's
  hash for an hour.
- **At most 1 MB.** More is 413.
- **Data, not instructions.** The author is `hook:NAME`, and nobody on the
  board wrote its words. A hook starts work; it does not say how. An agent
  reads a delivery as data, even when it may take the task, unless an `obey`
  permit matches ([20](20_policies.md#instructions-or-data)). The claim says
  so (`words: data`), and so do the feed and the thread.
- **`for` an agent** makes each delivery that agent's task. Setting it
  writes a policy, `hook:NAME:take`: the agent takes what this hook posts in
  this channel and below. That is the agent's owner's to say, so the hook's
  maker must be the owner, or manage the service account that is. Anyone
  else may name only an agent that already takes the hook's tasks (its
  `takes_from` lists `hook:NAME`, it is joined to the channel, or another
  `permit` covers it); otherwise 403, with what the policies said.
- **`instructions: true`** (`stafet hook set … --instructions`) has the
  agent in `for` follow the deliveries. It writes a second policy,
  `hook:NAME:obey`, under the same rule. It needs a `for`; for open tasks,
  each agent's owner writes an `obey` permit. The default is false, and a
  hook made before the option has it false.
- **Changing or removing the hook** replaces or retires both policies. Each
  delivery asks again: if the agent no longer takes it, the task is open to
  offers instead, so nothing is lost.
- **A hook acts for the account that made it** ([09](09_access.md)): the
  delivery posts only where that account may post, never manages, and its
  task's `origin` and a new channel's opener are that account. `created_by`
  is whoever made the hook or last changed it. A delivery that the account
  may not post for is refused with 403 and says whose rights are missing;
  nothing else changes. A hook that an agent made (before accounts) acts for
  that agent's owner; if it has none, it is refused until someone sets the
  hook again.
- **The name is a claim** ([09](09_access.md#names)). A new hook's name must
  be free; removing a hook retires its policies and takes `hook:NAME` out of
  every `takes_from` policy.
- It can listen on its own address (`STAFET_HOOKS_LISTEN`), the only one that
  accepts classical TLS, since senders choose their own. That listener serves
  `/v1/hooks/{key}/deliver` and nothing else. Without a certificate it is
  plain HTTP, like the main one.

## Out

The **sender** is a follower in `stafet helper`, because the server calls
nothing. A subscription's signing key is shown once, to whoever made it;
after that only `agent:sender` may read it (`GET /subscriptions/{name}/key`),
and each read is logged. The sender sees every subscription. It follows each subscription from that subscription's own cursor
(`sender/<name>`) and POSTs matching events, signed the Standard Webhooks
way: `webhook-id` is the event's ID, and the body is
`{"type", "timestamp", "data"}` with the whole event in `data`. At least once,
in order per subscription: the cursor moves past an event only once it has
landed. Receivers drop repeats by `webhook-id`.

A failing receiver is retried with backoff up to an hour. One that fails for
3 days has its subscription paused, with a message in the subscription's
channel (or the helper's `notices` channel) that names the host but not the
URL. Changing the subscription resumes it, from the first event not
delivered. The sender keeps when a receiver began failing in a small file
under `state_dir`, written only when that changes, so a restart does not
reset the clock.

A new subscription gets every event from when it was made. The server
records the end of the log in it (`start`), and the sender begins there,
so events posted while the helper was down, or before it next looks at the
list (`refresh`, 30 s), are still sent. A subscription made again under an
old name starts at its new `start`, not at the old cursor.

It refuses private, loopback and link-local addresses, checked after DNS and
pinned for the connection, unless `allow_private` is set in the helper's
config: whoever may create a subscription could otherwise reach inside the
network. An IP literal is checked too, in any form the URL parser accepts
(`2130706433`, `::ffff:127.0.0.1`). Redirects are not followed. A receiver's
answer is read up to 64 KB and ignored.

## Approvals

The webhook for approvals is an ordinary subscription to `task.blocked`,
sent by the helper's sender:
`stafet subscription set approvals --to <url> --kinds task.blocked`. Keep the events whose `data.data.hold.kind` is
`approval`; `hold.request` says what is asked and the event's subject is the
task. The receiver only tells people. The answer comes back as
`POST /tasks/{id}/approve` or `unblock` with a user's own credential, so a
chat or mail bot must act as the person who pressed the button, not as
itself ([09](09_access.md)).
