//! The scorer: a decision model behind a fixed interface. It answers
//! probabilities, never text, and the ranker compares them with
//! thresholds. Gemini Decision 2 is the one built
//! (<https://ai.google.dev/gemini-api/docs/decisions>).

use std::{collections::HashMap, path::PathBuf, time::Duration};

use futures::future::BoxFuture;
use serde_json::{Value, json};

/// What one call answered, and what it cost.
#[derive(Debug, Clone, PartialEq)]
pub struct Scored {
    /// A choice: each option's probability. Yes/no: each question's P(yes).
    pub p: HashMap<String, f64>,
    /// Input tokens billed; the model writes none.
    pub tokens: u64,
}

pub trait Scorer: Send + Sync + 'static {
    /// The model and the calibration its thresholds came from.
    fn name(&self) -> String;
    /// One `choice` question over `options` (key, description).
    fn choice<'a>(
        &'a self,
        input: &'a str,
        instructions: &'a str,
        options: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Scored, String>>;
    /// One `noul` question per (key, instructions), in one call.
    fn yes_no<'a>(
        &'a self,
        input: &'a str,
        questions: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Scored, String>>;
}

/// About how many tokens a call will bill: the API counts the shared
/// input once and each question's text. Used to take from the budget
/// before the call; the answer's real count settles it after.
pub fn estimate(input: &str, questions: &[(String, String)], instructions: &str) -> u64 {
    let chars = input.chars().count()
        + instructions.chars().count()
        + questions
            .iter()
            .map(|(k, v)| k.chars().count() + v.chars().count() + 8)
            .sum::<usize>();
    (chars as u64).div_ceil(4) + 30
}

/// `POST https://generativelanguage.googleapis.com/v1beta/decisions`.
pub struct Gemini {
    http: reqwest::Client,
    url: String,
    model: String,
    key_file: PathBuf,
    calibration: String,
}

impl Gemini {
    pub fn new(
        key_file: PathBuf,
        model: String,
        timeout: Duration,
        url: Option<String>,
        calibration: String,
    ) -> Result<Self, String> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        let tls =
            stafet_crypto::tls::webhook_client_config(roots).map_err(|e| format!("TLS: {e}"))?;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .timeout(timeout)
            .user_agent(concat!("stafet-ranker/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("the scorer's client: {e}"))?;
        Ok(Self {
            http,
            url: url.unwrap_or_else(|| {
                "https://generativelanguage.googleapis.com/v1beta/decisions".into()
            }),
            model,
            key_file,
            calibration,
        })
    }

    /// Read on each call, so a rotated key is picked up, and never kept
    /// in a struct that could be printed.
    fn key(&self) -> Result<String, String> {
        let k = std::fs::read_to_string(&self.key_file)
            .map_err(|e| format!("the scorer's key file {}: {e}", self.key_file.display()))?;
        let k = k.trim().to_owned();
        if k.is_empty() {
            return Err(format!(
                "the scorer's key file {} is empty",
                self.key_file.display()
            ));
        }
        Ok(k)
    }

    async fn call(&self, body: Value) -> Result<Value, String> {
        let key = self.key()?;
        let r = self
            .http
            .post(&self.url)
            .header("x-goog-api-key", key)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("the scorer: {}", e.without_url()))?;
        let status = r.status();
        let v: Value = r
            .json()
            .await
            .map_err(|e| format!("the scorer's answer: {}", e.without_url()))?;
        if !status.is_success() {
            let msg = v["error"]["message"].as_str().unwrap_or("no message");
            return Err(format!("the scorer answered {status}: {msg}"));
        }
        Ok(v)
    }

    fn tokens(v: &Value) -> u64 {
        v["usage"]["total_input_tokens"].as_u64().unwrap_or(0)
    }
}

impl Scorer for Gemini {
    fn name(&self) -> String {
        format!("{}@{}", self.model, self.calibration)
    }

    fn choice<'a>(
        &'a self,
        input: &'a str,
        instructions: &'a str,
        options: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Scored, String>> {
        Box::pin(async move {
            let criteria: serde_json::Map<String, Value> = options
                .iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect();
            let body = json!({
                "model": self.model,
                "input": input,
                "questions": { "owner": {
                    "type": "choice", "instructions": instructions, "criteria": criteria,
                } },
            });
            let v = self.call(body).await?;
            let probs = v["answers"]["owner"]["probabilities"]
                .as_object()
                .ok_or("the scorer's answer has no probabilities")?;
            let mut p = HashMap::new();
            for (k, x) in probs {
                if options.iter().any(|(o, _)| o == k) {
                    p.insert(k.clone(), x.as_f64().unwrap_or(0.0));
                }
            }
            Ok(Scored {
                p,
                tokens: Self::tokens(&v),
            })
        })
    }

    fn yes_no<'a>(
        &'a self,
        input: &'a str,
        questions: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Scored, String>> {
        Box::pin(async move {
            let qs: serde_json::Map<String, Value> = questions
                .iter()
                .map(|(k, v)| (k.clone(), json!({ "type": "noul", "instructions": v })))
                .collect();
            let body = json!({ "model": self.model, "input": input, "questions": qs });
            let v = self.call(body).await?;
            let mut p = HashMap::new();
            for (k, _) in questions {
                if let Some(x) = v["answers"][k]["noul"].as_f64() {
                    p.insert(k.clone(), x);
                }
            }
            if p.len() != questions.len() {
                return Err("the scorer did not answer every question".into());
            }
            Ok(Scored {
                p,
                tokens: Self::tokens(&v),
            })
        })
    }
}
