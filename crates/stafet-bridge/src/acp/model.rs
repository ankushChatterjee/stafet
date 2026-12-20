//! Which model the harness runs, by ACP's session config options: the option
//! in the `model` category says what is set, what there is, and how to change
//! it. A harness that offers none runs whatever it runs, and we do not guess.

use std::time::Duration;

use serde_json::{Value, json};
use stafet_proto::api::tasks::RenewRequest;
use tokio::sync::watch;

use super::{BoardSide, Timing};
use crate::rpc::Peer;

/// How long the last report may hold up the end of a run.
const LAST_REPORT: Duration = Duration::from_secs(5);

/// The model option in `configOptions`. The category is a hint the protocol
/// lets a harness leave out, so its usual ID counts too.
fn option(options: &Value) -> Option<&Value> {
    let all = options.as_array()?;
    all.iter()
        .find(|o| o["category"] == "model")
        .or_else(|| all.iter().find(|o| o["id"] == "model"))
}

/// The model set now.
pub fn current(options: &Value) -> Option<String> {
    option(options)?["currentValue"].as_str().map(str::to_owned)
}

/// Every value offered with its name, groups flattened.
fn offered(option: &Value) -> Vec<(&str, &str)> {
    let Some(list) = option["options"].as_array() else {
        return vec![];
    };
    list.iter()
        .flat_map(|o| match o["options"].as_array() {
            Some(group) => group.iter().collect(),
            None => vec![o],
        })
        .filter_map(|o| {
            let v = o["value"].as_str()?;
            Some((v, o["name"].as_str().unwrap_or(v)))
        })
        .collect()
}

/// Sets `want`, the model the agent declares, and answers the one set then.
/// Refused when the harness has models but not that one: running another in
/// its place is not what was asked for.
pub async fn choose(
    peer: &Peer,
    sid: &str,
    options: &Value,
    want: Option<&str>,
    t: Timing,
) -> Result<Option<String>, String> {
    let Some(want) = want else {
        return Ok(current(options));
    };
    let Some(opt) = option(options) else {
        tracing::warn!(model = want, "the harness does not let its model be chosen");
        return Ok(None);
    };
    let all = offered(opt);
    let Some((value, _)) = all
        .iter()
        .find(|(v, _)| *v == want)
        .or_else(|| all.iter().find(|(_, n)| *n == want))
    else {
        let known: Vec<_> = all.iter().map(|(v, _)| *v).collect();
        return Err(format!(
            "the harness has no model {want:?}; it has: {}",
            known.join(", ")
        ));
    };
    if opt["currentValue"] == *value {
        return Ok(Some((*value).to_owned()));
    }
    let set = json!({"sessionId": sid, "configId": opt["id"], "value": value});
    let r = peer
        .request_timeout("session/set_config_option", set, t.start)
        .await
        .map_err(|e| format!("setting the model to {value}: {e}"))?;
    // The answer is what is set now. Trust it over what we asked for.
    Ok(current(&r["configOptions"]).or_else(|| Some((*value).to_owned())))
}

/// Tells the board what runs the attempt, now and whenever the harness says
/// its model changed. The record is for people: failing to keep it never
/// fails the work.
pub struct Reporter {
    end: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Reporter {
    pub fn start(
        b: BoardSide,
        harness: String,
        mut model: watch::Receiver<Option<String>>,
    ) -> Self {
        let (end, mut ended) = watch::channel(false);
        let task = tokio::spawn(async move {
            loop {
                let req = RenewRequest {
                    harness: Some(harness.clone()),
                    model: model.borrow_and_update().clone(),
                    ..Default::default()
                };
                if let Err(e) = b.client.tasks().renew(&b.task, &req).await {
                    tracing::warn!(error = %e, "reporting the model");
                }
                tokio::select! {
                    biased;
                    r = model.changed() => if r.is_err() { return },
                    _ = ended.wait_for(|e| *e) => return,
                }
            }
        });
        Self { end, task }
    }

    /// Waits a moment for what is still to be said.
    pub async fn finish(self) {
        let _ = self.end.send(true);
        let stop = self.task.abort_handle();
        if tokio::time::timeout(LAST_REPORT, self.task).await.is_err() {
            stop.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_model_option_is_found_by_category_then_by_id() {
        let o = json!([{"id": "mode", "category": "mode", "currentValue": "ask"},
                       {"id": "model", "currentValue": "by-id"},
                       {"id": "llm", "category": "model", "currentValue": "by-category"}]);
        assert_eq!(current(&o).as_deref(), Some("by-category"));
        assert_eq!(current(&json!([o[1]])).as_deref(), Some("by-id"));
        assert_eq!(current(&json!([o[0]])), None);
        assert_eq!(current(&Value::Null), None);
    }

    #[test]
    fn groups_of_models_are_one_list() {
        let o = json!({"options": [{"group": "g", "name": "G", "options": [{"value": "a", "name": "A"}]},
                                   {"value": "b"}]});
        assert_eq!(offered(&o), [("a", "A"), ("b", "b")]);
    }
}
