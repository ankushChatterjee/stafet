//! What a scenario answers, and the small checks it is written with. A
//! failure says what was expected and what came back, nothing more.

use std::{fmt::Debug, future::Future, time::Duration};

use stafet_client::Error;
use stafet_proto::ErrorCode;

/// A promise not kept: what the docs say, and what the server did.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Failure {
    pub expected: String,
    pub got: String,
}

pub type Check<T = ()> = Result<T, Failure>;

pub fn fail(expected: impl Into<String>, got: impl Into<String>) -> Failure {
    Failure {
        expected: expected.into(),
        got: got.into(),
    }
}

/// An error where success was expected: `?` on a client call.
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        fail("success", e.to_string())
    }
}

/// `what` must hold.
pub fn ensure(ok: bool, expected: impl Into<String>, got: impl Debug) -> Check {
    if ok {
        Ok(())
    } else {
        Err(fail(expected, format!("{got:?}")))
    }
}

pub fn eq<T: PartialEq + Debug>(got: T, want: T, what: &str) -> Check {
    if got == want {
        Ok(())
    } else {
        Err(fail(format!("{what} {want:?}"), format!("{got:?}")))
    }
}

/// A success, named, so a failure says which step it was.
pub fn ok<T>(r: Result<T, Error>, what: &str) -> Check<T> {
    r.map_err(|e| fail(format!("{what} to succeed"), e.to_string()))
}

/// The server must refuse with `code` and its status.
pub fn refused<T: Debug>(r: Result<T, Error>, code: ErrorCode, what: &str) -> Check {
    let want = format!("{what}: {} {}", code.status(), code.as_str());
    match r {
        Err(e) if e.code() == Some(code) && e.status() == Some(code.status()) => Ok(()),
        Err(e) => Err(fail(want, e.to_string())),
        Ok(v) => Err(fail(want, format!("success: {}", short(&v)))),
    }
}

/// Polls `f` every 100 ms until it answers `Some`, or fails after `within`.
/// Events reach readers late while any transaction is open on the database
/// server, so nothing that depends on them is read once.
pub async fn eventually<T, F, Fut>(what: &str, within: Duration, mut f: F) -> Check<T>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Check<Option<T>>>,
{
    let deadline = tokio::time::Instant::now() + within;
    let mut last = String::from("nothing yet");
    loop {
        match f().await {
            Ok(Some(v)) => return Ok(v),
            Ok(None) => {}
            Err(e) => last = e.got,
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(fail(format!("{what} within {within:?}"), last));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The first 300 characters of a value's debug form.
pub fn short(v: &impl Debug) -> String {
    let s = format!("{v:?}");
    match s.char_indices().nth(300) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s,
    }
}
