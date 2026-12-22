# 10 Cryptography

All of it is in `stafet-crypto`, on `aws-lc-rs`, with `rustls` on top
for TLS. No other crate does cryptography. The reasoning behind the choices
is in [reference/design-plan.md](reference/design-plan.md), section 6.

## What is used where

| Where | What | Module |
| --- | --- | --- |
| The board's tokens | 256 random bits, stored as SHA-256 | `token` |
| Service account and agent keys | ML-DSA-65 (FIPS 204), stored as the 32-byte seed | `mldsa` |
| What those keys sign | a domain, then fields, newline-joined | `mldsa::Payload` |
| Secrets at rest | AES-256-GCM per value, its key wrapped by a master key | `envelope`, `keyring` |
| Passes to the credential store, and what unlocks it | EdDSA (Ed25519) and AES-256-GCM in the store; both keys by HKDF-SHA-256 from the master key | `pass` |
| ID tokens and workload tokens | JWS verification: RS, PS, ES and EdDSA | `jws` |
| Webhooks out, and in from senders that use it | Standard Webhooks, HMAC-SHA-256 | `webhook` |
| Webhooks in from GitHub and PagerDuty | their own HMAC-SHA-256 headers | `webhook` |
| An agent package's pin | SHA-256 of the folder's contents | `tree` |
| Connections | TLS 1.3 with X25519MLKEM768 only | `tls` |
| The hooks listener | TLS 1.3 or 1.2, hybrid preferred, classical allowed | `tls` |

## Tokens

A token is `stf_`, a letter for its kind, and 43 characters of base64url:
`a` access, `r` refresh, `t` attempt, `k` API key, `i` invite, `h` hook URL
key, `n` challenge nonce. The letter lets a token used in the wrong place be
refused before a lookup, and makes one found in a log easy to recognise.

The store keeps only the SHA-256 of the text and looks tokens up by it. A
plain hash is enough: there are 256 bits to guess, so a salt or a slow hash
adds nothing. Revoking a token deletes its row.

Tokens are not signed. Only the board checks them, so a signature would
prove nothing, and an ML-DSA signature would add about 4.4 KB to every
request. The cost is that a copied token works until it expires. An access
token lasts 15 minutes for that reason.

## Signatures

ML-DSA-65 is NIST's middle level, about as strong as AES-192. A public key is
1,952 bytes and a signature 3,309. That is too big for every request, and
fine for the one request that needs one: logging in with a key.

A key is stored as its seed, `ml-dsa-65.seed.<base64url>`. The seed is all
FIPS 204 needs to rebuild the key, and the prefix names the algorithm. A
public key travels in its JOSE form, `{"kty": "AKP", "alg": "ML-DSA-65",
"pub": …}`.

A signed payload is a domain such as `stafet-release-v1`, then each field,
joined by newlines. The domain stops a signature made for one purpose being
used for another. A field that contains a newline is refused, so two
different lists of fields can never join to the same bytes. We do this
ourselves rather than use ML-DSA's context string, because `aws-lc-rs` keeps
that behind an unstable feature.

## Secrets at rest

Each value has its own AES-256-GCM key. The master key, read from
`STAFET_MASTER_KEY_FILE`, encrypts that key. The stored form is

```
aes-256-gcm.v1.<master key id>.<wrapped key>.<value>
```

where each of the last two is base64url of a random nonce, the ciphertext
and the tag. The master key ID is the first 8 bytes of a SHA-256 of the key,
so a value says which key opens it and the database holds nothing about the
key itself.

The caller gives a context, such as the hook's name, which is bound
into both encryptions as additional data. A row copied over another one
fails to open. `rewrap` decrypts only the small per-value key and encrypts
it under the new master key. The values are not touched, so changing the
master key is cheap and cannot corrupt a value.

The master key file holds one base64url 32-byte key per line, `#` for
comments. The first line seals; every line opens. To change keys, put a new
one first, keep the old ones below it, run the rewrap, then drop them.
`keyring::Keyring` reads the file and shows key IDs only in `Debug`. The
server reads it at start; without one, hooks and subscriptions
answer 409. Only an explicit call (`stafet_kernel::keyring::generate`), or
`STAFET_DEV`, writes one, with mode 0600; the server warns if others can
read it. Hook and subscription signing secrets are sealed the same way,
under their own names.

There is no public-key step, so there is nothing here for a quantum computer
to break. AES-256 keeps a wide margin against Grover's algorithm.

## Outside tokens

`jws` checks a compact JWS against a JWK. The algorithm comes from an
allow-list: RS256/384/512, PS256/384/512, ES256/384 and EdDSA. `none` and
HMAC are refused when the header is parsed, before any key is looked at, and
a key is used only with its own family, so an RSA public key can never be
taken as an HMAC secret. RSA keys are 2048 bits or more. A header with
`crit` is refused. We do this on `aws-lc-rs` rather than with a JWT crate so
that one library does all the cryptography.

## Webhooks

What Stafet sends is signed with [Standard Webhooks](https://www.standardwebhooks.com/):
`webhook-id`, `webhook-timestamp`, and `webhook-signature` holding
`v1,<base64 HMAC-SHA-256 of id.timestamp.body>`. Receivers can check it with
existing libraries. A hook whose sender uses the same scheme is checked the
same way: the timestamp must be within 5 minutes, and any of several
space-separated signatures may match, so a sender can rotate its secret.

GitHub sends `X-Hub-Signature-256: sha256=<hex>`. PagerDuty sends
`X-PagerDuty-Signature: v1=<hex>`, comma-separated while it rotates. Neither
signs a timestamp or a delivery ID, so a replayed delivery is caught by the
hash of its body, kept 30 days, and not by the signature.

Every comparison is constant time, and every candidate signature is checked,
so the time taken does not say which one matched. Secrets are 256 bits.
A hook with scheme `token` compares the secret itself, sent in
`X-Hook-Token` or as a bearer token, in constant time (`verify_token`).
GitHub and PagerDuty key the HMAC with the secret's text, so a hook of theirs
gets a base64url secret; a Standard Webhooks hook gets a `whsec_` one.

## Package pins

A git commit is usually SHA-1. So an agent's pinned source also carries a
SHA-256 of its folder. Each file and link is a line, in byte order of its
path: `f` or `x` (executable), the path, and the SHA-256 of the contents; or
`l`, the path, and the link's target, not followed. The digest is of
`stafet-tree-v1` and those lines. Folders count only through what they hold,
as in git, and `.git` is left out, so a checkout and an export agree.

## TLS

`tls::client_config` and `tls::server_config` allow only TLS 1.3 and only the
X25519MLKEM768 key exchange: ML-KEM-768 (FIPS 203) combined with X25519, so a
connection stays private if either holds. A client that cannot do it is
refused during the handshake. The tests make a real loopback handshake of
each kind.

`tls::hooks_server_config` is for the hooks listener only. It prefers the
hybrid exchange and also takes X25519, the NIST curves and TLS 1.2, because
we do not control who sends webhooks. TLS is agreed before the route is
known, so hooks need a port or host name of their own. Behind a load
balancer that ends TLS, enforcing this is the load balancer's job.

`tls::webhook_client_config` is for the sender in `stafet helper` only.
Receivers are other people's servers, so it makes the same allowance going
out.

## What stays classical

- **Certificates.** Public CAs do not issue ML-DSA certificates yet. Someone
  with a quantum computer could pretend to be the server during a live
  connection, but could not read a recorded one.
- **Identity providers and workload tokens.** They sign with what the issuer
  uses, usually RSA or ECDSA. We check what they send.
- **The database connection.** Post-quantum needs Postgres built with
  OpenSSL 3.5 or later and `ssl_groups` set. It is not the default yet.
- **Webhook senders, the hooks listener, and outside APIs.** They use what
  the other side supports.

## Replacing an algorithm

Every stored form names its algorithm and version: `stf_` tokens,
`ml-dsa-65.seed.`, `aes-256-gcm.v1.`, `stafet-tree-v1`, the JOSE `alg`, and
each signing domain ends in `-v1`. To replace one:

1. Add the new one beside the old, with a new name or version.
2. Write the new form. Read both.
3. Convert what is stored (`stafet keys rewrap` for sealed signing secrets; new keys
   for service accounts and agents), or let it expire (tokens).
4. Stop reading the old form.

TLS groups and suites are a list in `tls.rs`. Changing them is one line,
and the loopback tests say whether the result still refuses what it should.

## What is not checked here

- The ML-DSA tests sign, verify and tamper, and check that a seed always
  rebuilds the same key. They do not run NIST's known-answer vectors; those
  are `aws-lc`'s own tests.
- AES-GCM is tested by round trips and tampering, not against NIST vectors,
  for the same reason.
- The Standard Webhooks and GitHub tests use the published examples. There
  is no published PagerDuty example; its test signs and checks its own.
