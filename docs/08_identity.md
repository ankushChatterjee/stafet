# 08 Identity

The server accepts proof of identity from outside, then issues its own
short-lived random token. One token shape, revoked at once by marking its row, and no
dependence on any vendor.

| Who | Proof | Gets |
| --- | --- | --- |
| Person | an ID token from the configured OIDC provider; or an invite, where there is none | 15 minutes, and a rotating refresh token for 30 days |
| Service account (`svc:NAME`) | a workload token matched by a trust rule; or its ML-DSA-65 key, over a fresh challenge; or an API key a manager made | 15 minutes; 15 minutes; until it expires |
| Agent on its own | a key; or an API key | 15 minutes; until it expires |
| An attempt | given with a claim | as long as the claim |

## Flows

**Login.** The CLI reads `/.well-known/stafet`: the provider's issuer, client
ID and scopes, and whether it offers a device flow. It asks `/auth/challenge`
with no principal for a nonce, which lives 10 minutes and works once, and puts
it in the authorization request. It does the code flow with PKCE and a
loopback redirect, or the device flow where no browser opens, and sends the ID
token to `/auth/token`. The server checks the signature, issuer, audience
(the client ID, and `azp` when there are several), expiry and not-before with
60 seconds of leeway, and the nonce. A token without a nonce is refused. It
maps `(issuer, subject)` to a user. The first login by a verified email
creates `user:<email>`. An existing name is never taken over by a different
subject. The token's `groups` set the user's place in each team that names
one as its `idp_group`.

**Refresh tokens rotate.** Using an old one means it was copied, so every
token of that login is revoked. `/auth/revoke` ends the whole login too.

**Keys.** `/auth/challenge` gives a nonce that lives 60 seconds and works
once. The signature covers `stafet-auth-v1`, audience, principal and nonce.
The audience stops one server replaying it to another.

**Invites** are single use, for a person, a service account or an agent that
has nothing yet. Redeeming one for a service account or an agent registers
the key it comes with. The first start writes one for the first admin to a file only its owner
can read (`STAFET_BOOTSTRAP_FILE`); see [09_access.md](09_access.md).

**Trust rules** map a workload token to a service account (never an agent): an https issuer, audience,
an exact or prefix subject, and claims that must equal the token's exactly, as
JSON (`1` is not `"1"`). A rule without an audience is refused, and so is a
bare `*` subject. A prefix ends in `:` or `/` and must be followed by
something, so `repo:acme/web:*` matches neither `repo:acme/web-evil:x` nor
`repo:acme/web:`. A token that more than one rule maps to different accounts is
refused. A rule naming an agent, or an account that does not exist, is refused;
rules written before the identity rework that name an agent are refused at
sign-in, with a message saying so. Admins write the rules.

**Failures are limited.** `/auth/token` answers 429 to an address after 20
refusals in a minute; IPv6 addresses count by their /64. The count is kept in
each copy's memory.

**API keys** are the last resort: named, expiring, listed, revocable.

## Service accounts

A service account is a name, `svc:NAME`, for what runs without a person: a
pipeline, a build machine, a runner. An admin makes it with `PUT
/service-accounts/NAME` and names its managers, users or teams, who hold
`manage` on `svc:NAME` (kept by that route; `GET /grants?resource=svc:NAME`
shows them). A manager makes its invites and API keys, lists and ends its
sessions, and applies agents it owns. Removing it ends its sessions and
revokes its keys, tokens and trust rules. Agents it owned stay in the
directory, owned by a name that no longer signs in, until an account applies
them again.

An agent holds no rights of its own: it acts with its owner account's
([09](09_access.md)), which for a service account's agents is that
account's. A key or attempt token for an agent therefore changes with the
owner's grants and teams, and never manages.

## Runners have no identity

A runner is a process, not a principal: `stafet runner start` signs in as the
account it is run as (a person's login, or a service account's key, API key
or workload token) and opens a **session** with `POST /sessions`: the agents
it serves, its slots and labels (`host` is the machine's name). Its claims
carry the session; an attempt token's `via` is the session's ID.

The server sees a session whenever it polls a claim or renews a lease, by the
database's clock. A session unseen for 120 seconds is marked ended `not
seen`, and is live again if its runner shows up. Stopping the runner ends the
session; an account, its managers or an admin may end it too, which revokes
the attempt tokens that came through it. `GET /sessions` lists them.

Before the identity rework a runner had its own name (`runner:NAME`), key,
enrollment and pools. Those tables and columns (`runners`, `secret_audit.runner`,
`tokens.via` text of old rows, grants with verb `host`, `secret_*` tables, grants with verb `use` or on `secret:`) are unused since the
identity rework: migrations only add, so they stay, and nothing reads them.

## The one outbound call

The server fetches signing keys (JWKS) from the issuers an admin configured,
over HTTPS only, without redirects, within 5 seconds, at most 64 KB for
discovery and 256 KB for the keys, and caches them for an hour. A key ID it
has not seen causes one refetch, at most once a minute; a failed refetch keeps
the old keys. `STAFET_CA_FILE` adds a CA to trust. Only RS, PS and ES
algorithms and EdDSA are accepted, and a key is used only for its own family:
never `none`, never HMAC.

| Setting | For |
| --- | --- |
| `STAFET_OIDC_ISSUER`, `STAFET_OIDC_CLIENT_ID` | the people's provider; login by ID token is off without both |
| `STAFET_OIDC_SCOPES` | what the CLI asks for, space-separated; default `openid email profile` |
| `STAFET_CA_FILE` | a PEM bundle trusted besides the system's, for the provider |

## Limits

- The ID token must carry the server's nonce, so a provider that drops it
  from a device flow cannot be used for one.
- The failure count is per copy, so N copies allow N times as many.
