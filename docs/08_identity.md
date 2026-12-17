# 08 Identity

The server accepts proof of identity from outside, then issues its own
short-lived random token. One token shape, revoked at once by marking its row, and no
dependence on any vendor.

| Who | Proof | Gets |
| --- | --- | --- |
| Person | an ID token from the configured OIDC provider; or an invite, where there is none | 15 minutes, and a rotating refresh token for 30 days |
| Runner | its ML-DSA-65 key, over a fresh challenge | 5 minutes |
| Agent on its own | a workload token matched by a trust rule; or a key; or an API key | 15 minutes; 15 minutes; until it expires |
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

**Invites** are single use, for a person, agent or runner that has nothing
yet. The first start writes one for the first admin to a file only its owner
can read (`STAFET_BOOTSTRAP_FILE`); see [09_access.md](09_access.md).

**Trust rules** map a workload token to an agent: an https issuer, audience,
an exact or prefix subject, and claims that must equal the token's exactly, as
JSON (`1` is not `"1"`). A rule without an audience is refused, and so is a
bare `*` subject. A prefix ends in `:` or `/` and must be followed by
something, so `repo:acme/web:*` matches neither `repo:acme/web-evil:x` nor
`repo:acme/web:`. A token that more than one rule maps to different agents is
refused. Admins write the rules.

**Failures are limited.** `/auth/token` answers 429 to an address after 20
refusals in a minute; IPv6 addresses count by their /64. The count is kept in
each copy's memory.

**API keys** are the last resort: named, expiring, listed, revocable.

## Runners

A runner belongs to the person who enrolled it, with `POST /runners` and its
public key, or by redeeming a runner invite an admin made. It hosts that
person's own agents, and agents of a pool that granted it `host` on
`pool:NAME`; the pools it lists itself are labels, not rights. Its owner and
admins list and remove it. Removing it, or enrolling a new key under its
name, revokes its tokens. `identity::runner_owner` says whose it is.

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
