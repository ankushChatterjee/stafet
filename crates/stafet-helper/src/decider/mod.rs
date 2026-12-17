//! The decider: a model is a command the operator configures. It gets one
//! JSON document on standard input, `{instructions, schema, input}`, and
//! must print one JSON document. The answer is parsed strictly and checked
//! against the input; a bad one is asked for once more, with the error.
//! Nothing here calls a vendor's API: the command does whatever it does.

mod command;
pub mod rules;

use std::time::Duration;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub use command::CommandModel;

use crate::config::DeciderConfig;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecideError {
    #[error("the decider did not answer within {0:?}")]
    Timeout(Duration),
    #[error("the decider printed more than {0} bytes")]
    TooLarge(usize),
    #[error("the decider exited with {0:?}: {1}")]
    Exit(Option<i32>, String),
    #[error("the decider could not start: {0}")]
    Spawn(String),
    /// Its answer, asked twice, was not what the schema and input allow.
    #[error("the decider's answer was invalid: {0}")]
    Invalid(String),
}

/// An answer type: its JSON Schema, shown to the model, and the checks
/// against the input that a schema cannot say.
pub trait Answer<In>: DeserializeOwned {
    fn schema() -> Value;
    fn check(&self, _input: &In) -> Result<(), String> {
        Ok(())
    }
}

/// Calls a model command with typed input and output.
pub struct Decider {
    model: CommandModel,
}

impl Decider {
    pub fn new(c: &DeciderConfig) -> Option<Self> {
        c.command.as_ref().map(|argv| Self {
            model: CommandModel::new(argv.clone(), c),
        })
    }

    /// Asks the model `prompt` about `input`; answers its checked answer.
    pub async fn decide<In: Serialize, Out: Answer<In>>(
        &self,
        prompt: &str,
        input: &In,
    ) -> Result<Out, DecideError> {
        let input_json =
            serde_json::to_value(input).map_err(|e| DecideError::Spawn(e.to_string()))?;
        let mut doc = json!({
            "instructions": prompt,
            "schema": Out::schema(),
            "input": input_json,
        });
        let first = self.once::<In, Out>(&doc, input).await?;
        let error = match first {
            Ok(out) => return Ok(out),
            Err(e) => e,
        };
        tracing::debug!(%error, "asking the decider again");
        doc["error"] = json!(format!(
            "Your last answer was refused: {error}. Answer again with one JSON document \
             that matches the schema."
        ));
        self.once::<In, Out>(&doc, input)
            .await?
            .map_err(DecideError::Invalid)
    }

    /// One call: `Err` if the call failed, `Ok(Err)` if its answer was bad.
    async fn once<In, Out: Answer<In>>(
        &self,
        doc: &Value,
        input: &In,
    ) -> Result<Result<Out, String>, DecideError> {
        let raw = self.model.call(doc).await?;
        Ok(parse::<In, Out>(&raw, input))
    }
}

fn parse<In, Out: Answer<In>>(raw: &[u8], input: &In) -> Result<Out, String> {
    let text = std::str::from_utf8(raw).map_err(|_| "it is not UTF-8".to_owned())?;
    let out: Out = serde_json::from_str(text.trim()).map_err(|e| format!("{e}"))?;
    out.check(input)?;
    Ok(out)
}

#[cfg(test)]
mod tests;
