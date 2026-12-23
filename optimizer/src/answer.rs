//! What every handler answers with: the answer's own fields with the few the service adds beside them
//! (how long it took, the engine state it was priced from), or a `Refusal`.

use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{NaiveDate, NaiveDateTime};
use engine::contract::State;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;

/// A handler's answer.
pub type Answer<A> = Result<Json<A>, Refusal>;

/// The response to a question that was refused or failed: its status, with why in `error`. Boxed,
/// since a response is large and most questions have none.
pub struct Refusal(Box<Response>);

impl Refusal {
    pub fn new(status: StatusCode, message: &str) -> Self {
        Refusal(Box::new((status, Json(json!({"error": message}))).into_response()))
    }

    /// One whose body has a `code` too: null, or the code the backend acts on.
    pub fn coded(status: StatusCode, message: &str, code: Option<&str>) -> Self {
        Refusal(Box::new((status, Json(json!({"error": message, "code": code}))).into_response()))
    }

    /// For a body that isn't the request: a 400 with `code`, like any other request no caller sends.
    /// (axum's own rejection would be a plain-text 422, which reads as a question refused.)
    pub fn unreadable(code: &'static str) -> impl FnOnce(JsonRejection) -> Self {
        move |rejection| Refusal::coded(StatusCode::BAD_REQUEST, &rejection.body_text(), Some(code))
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        *self.0
    }
}

// Each struct below adds fields to an answer. A reader sees one message, so in the contract it goes by
// the answer's own name, and by its doc comment since it has none.

// An answer and how long it took.
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[schemars(rename = "{A}")]
pub struct WithMs<A> {
    #[serde(flatten)]
    pub answer: A,
    /// How long it took to work out, in milliseconds.
    pub ms: f64,
}

// An answer, the engine state it was priced from, and how long it took. `E` is an `Option` where the
// question can be answered without the engine.
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[schemars(rename = "{A}")]
pub struct WithEngine<A, E = EngineState> {
    #[serde(flatten)]
    pub answer: A,
    /// The engine state it was priced from.
    pub engine: E,
    /// How long it took to work out, in milliseconds.
    pub ms: f64,
}

// An answer built from the tables, how long the reads took and how long the build.
#[derive(Clone, Debug, Serialize, JsonSchema)]
#[schemars(rename = "{A}")]
pub struct WithBuild<A> {
    #[serde(flatten)]
    pub answer: A,
    /// How long reading the tables took, in milliseconds.
    pub read_ms: f64,
    /// How long the build took, in milliseconds.
    pub build_ms: f64,
}

/// The engine state an answer was priced from.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct EngineState {
    pub version: u64,
    /// The fantasy day it prices from.
    pub as_of: NaiveDate,
    /// When it was built, in UTC.
    pub built_at: NaiveDateTime,
    /// The stored snapshot it sat beside.
    pub stored_run: Option<String>,
}

impl From<&State> for EngineState {
    fn from(state: &State) -> Self {
        EngineState {
            version: state.version,
            as_of: state.as_of,
            built_at: state.built_at,
            stored_run: state.stored_run.clone(),
        }
    }
}
