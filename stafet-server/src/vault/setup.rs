//! What the store is told. The first start gives it only enough to let the
//! board in (`first_start`); everything else is written again at every
//! start (`apply`), so a new release or a new master key needs no hands.

use serde_json::{Value, json};
use stafet_crypto::{keyring::Keyring, pass::Signer};
use stafet_kernel::{Error, Result};

use super::{AUDIENCE, ISSUER, Op, signed};

const SETUP_POLICY: &str = r#"
path "sys/auth/stafet" { capabilities = ["read", "sudo"] }
path "auth/stafet/config" { capabilities = ["create", "update"] }
path "auth/stafet/role/*" { capabilities = ["create", "update"] }
path "sys/policies/acl/stafet-*" { capabilities = ["create", "update"] }
path "credentials/config" { capabilities = ["create", "update"] }
path "sys/rotate/root" { capabilities = ["update", "sudo"] }
"#;

fn role(op: Op) -> Value {
    json!({
        "role_type": "jwt", "user_claim": "credential", "bound_audiences": [AUDIENCE],
        "bound_claims": { "op": op.as_str() },
        // For the store's own audit log.
        "claim_mappings": { "sub": "who", "task": "task" },
        "token_policies": [format!("stafet-{}", op.as_str())], "token_no_default_policy": true,
        "token_type": "batch", "token_ttl": "60s", "token_max_ttl": "60s",
    })
}

fn keys(ring: &Keyring) -> Result<Value> {
    let pems = ring
        .all()
        .iter()
        .map(|k| Signer::new(k).map(|s| s.public_pem()))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| Error::internal(e.to_string()))?;
    Ok(json!({
        "jwt_validation_pubkeys": pems, "jwt_supported_algs": ["EdDSA"], "bound_issuer": ISSUER,
    }))
}

/// The requests the store makes of itself, once, at its first start.
pub(super) fn first_start(ring: &Keyring) -> Result<Vec<(&'static str, Value)>> {
    let r = |name, path: &str, data| {
        (
            name,
            json!({ "operation": "update", "path": path, "data": data }),
        )
    };
    Ok(vec![
        r(
            "kv",
            "sys/mounts/credentials",
            json!({ "type": "kv", "options": { "version": "2" } }),
        ),
        r("auth", "sys/auth/stafet", json!({ "type": "jwt" })),
        r("keys", "auth/stafet/config", keys(ring)?),
        r(
            "policy",
            "sys/policies/acl/stafet-setup",
            json!({ "policy": SETUP_POLICY }),
        ),
        r("role", "auth/stafet/role/setup", role(Op::Setup)),
    ])
}

/// The store at `url`, as the board calls it.
pub(super) struct Store<'a> {
    pub http: &'a reqwest::Client,
    pub url: &'a str,
}

impl Store<'_> {
    async fn call(&self, token: Option<&str>, path: &str, body: Option<Value>) -> Result<Value> {
        let url = format!("{}/v1/{path}", self.url);
        let mut r = match body {
            Some(b) => self.http.post(url).json(&b),
            None => self.http.get(url),
        };
        if let Some(t) = token {
            r = r.header("X-Vault-Token", t);
        }
        let bad = |e: String| Error::internal(format!("the credential store, {path}: {e}"));
        let r = r
            .send()
            .await
            .map_err(|e| bad(e.without_url().to_string()))?;
        let status = r.status();
        let text = r
            .text()
            .await
            .map_err(|e| bad(e.without_url().to_string()))?;
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            Ok(v)
        } else {
            Err(bad(format!("{status} {}", v["errors"])))
        }
    }

    /// Whether it answers, unlocked.
    pub(super) async fn up(&self) -> bool {
        self.http
            .get(format!("{}/v1/sys/health?standbyok=true", self.url))
            .send()
            .await
            .is_ok_and(|r| r.status().is_success())
    }

    async fn login(&self, ring: &Keyring) -> Result<String> {
        let mut last = Error::internal("no master key");
        // The store may still know only an older key: it is told the new
        // one below, with a pass the old one signed.
        for key in ring.all() {
            let jwt = signed(key, Op::Setup, "-setup", "stafet", "")?;
            let body = json!({ "role": "setup", "jwt": jwt.expose() });
            match self.call(None, "auth/stafet/login", Some(body)).await {
                Ok(v) => {
                    return v["auth"]["client_token"]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| Error::internal("the credential store gave no token"));
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Removes the value of the credential `id`.
    pub(super) async fn forget(&self, ring: &Keyring, id: uuid::Uuid) -> Result<()> {
        let bad = |e: reqwest::Error| Error::internal(e.without_url().to_string());
        let jwt = signed(ring.current(), Op::Write, &id.to_string(), "stafet", "")?;
        let body = json!({ "role": "write", "jwt": jwt.expose() });
        let v = self.call(None, "auth/stafet/login", Some(body)).await?;
        let token = v["auth"]["client_token"].as_str().unwrap_or_default();
        self.http
            .delete(format!("{}/v1/credentials/metadata/{id}", self.url))
            .header("X-Vault-Token", token)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(bad)?;
        Ok(())
    }

    /// Tells the store the keys it takes passes from and what each kind of
    /// pass opens. Safe to repeat.
    pub(super) async fn apply(&self, ring: &Keyring) -> Result<()> {
        let token = self.login(ring).await?;
        let t = Some(token.as_str());
        let mount = self.call(t, "sys/auth/stafet", None).await?;
        let accessor = mount["data"]["accessor"]
            .as_str()
            .or_else(|| mount["accessor"].as_str())
            .ok_or_else(|| Error::internal("the credential store named no accessor"))?;
        let own = format!("{{{{identity.entity.aliases.{accessor}.name}}}}");
        let read = format!("path \"credentials/data/{own}\" {{ capabilities = [\"read\"] }}");
        let write = format!(
            "path \"credentials/data/{own}\" {{ capabilities = [\"create\", \"update\"] }}\n\
             path \"credentials/metadata/{own}\" {{ capabilities = [\"delete\"] }}"
        );
        for (path, body) in [
            (
                "sys/policies/acl/stafet-setup",
                json!({ "policy": SETUP_POLICY }),
            ),
            ("sys/policies/acl/stafet-read", json!({ "policy": read })),
            ("sys/policies/acl/stafet-write", json!({ "policy": write })),
            ("auth/stafet/role/setup", role(Op::Setup)),
            ("auth/stafet/role/read", role(Op::Read)),
            ("auth/stafet/role/write", role(Op::Write)),
            // A replaced value is gone, not kept as an old version.
            ("credentials/config", json!({ "max_versions": 1 })),
            ("auth/stafet/config", keys(ring)?),
        ] {
            self.call(t, path, Some(body)).await?;
        }
        // While an old master key is still listed, what unlocks the store is
        // sealed again under the current one, so the old one can go.
        if ring.all().len() > 1 {
            self.call(t, "sys/rotate/root", Some(json!({}))).await?;
        }
        Ok(())
    }
}
