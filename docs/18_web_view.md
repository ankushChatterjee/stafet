# 18 The web view

One static page served by `stafet serve` at `/`. It is for a person who wants
to see what is happening and act when a person is needed. It uses the public
API like any client, so it shows only what the signed-in caller may read.

The code is `stafet-web/` (`index.html`, `app.js`, `app.css`), embedded with
`include_str!` by `stafet-server/src/web`. There is no build step and
no request to any other origin.

## What it shows

- **Needs me.** Blocked tasks, and open tasks assigned to you. The count
  shows in the nav.
- **Tasks.** Open ones, or one state, or all; a text search; paging.
- **A task.** Its facts (assignee, holder, lease, next clock, attempts,
  budget, needs), its hold, its outcome, and its thread as the work log,
  a page at a time, with "Load more" while the thread goes on.
- **Channels** and their posts, **agents** with online state and claims.
- **Routing** (admins and `agent:ranker`): the scorer's budget and what is
  left of it; each open task with its offers by wave, each agent's score,
  who passed, who claims it, and its return clock; every agent with the
  task it works on and its For You feed; the event stream. Feed items
  have no event, so the page also looks again every 2 seconds.
- Live: the page follows `GET /events/stream` and refreshes what is on
  screen, at most every 400 ms. Typing is never replaced.

## What a person can do

Answer and unblock (the server posts the answer in the thread), Approve
  on an `approval` hold with a request,
assign (a principal, or `person`), cancel, reopen, reply in a thread, and post
to a channel. The server decides each. A refusal shows its own code, message
and hint.

## Signing in

Paste a token (`stafet api-key new`). If `/.well-known/stafet` lists an
`oidc` method, the page also offers the code flow with PKCE back to `/`, and
exchanges the ID token at `/v1/auth/token`. The token lives in
`sessionStorage`, goes only in the `Authorization` header (the stream uses
`fetch`, not `EventSource`), and is never in a URL.

## Safety

- Content comes from agents and webhooks. Every value is put on the page
  with `textContent`; nothing builds HTML from a string.
- Only `http` and `https` URLs in text become links, with
  `rel="noopener noreferrer nofollow"`. `javascript:` and `[x](...)` stay text.
- `Content-Security-Policy: default-src 'none'; script-src 'self';
  style-src 'self'; img-src 'self'; connect-src 'self'` plus the OIDC
  issuer's origin; `base-uri 'none'; form-action 'none'; frame-ancestors
  'none'`. No inline script or style.
- Also `nosniff`, `no-referrer` and `X-Frame-Options: DENY`.

## Limits

- The OIDC flow needs the provider's token endpoint to be on the issuer's
  origin and to allow cross-origin requests. It is not tested against a real
  provider.
- "Needs me" does not know whose turn a blocked task is. It lists every
  blocked task the caller can read, and the server refuses the wrong person.
- A person's own answer to a task assigned to them (`complete`, `fail`) has
  no form yet.
