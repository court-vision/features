//! The HTTP side: the token, the answers, and the Go generator's route.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tower::ServiceExt;

use optimizer::server::{router, Config};

fn app(token: Option<&str>) -> axum::Router {
    router(Config { token: token.map(String::from), permits: Arc::new(Semaphore::new(2)) })
}

async fn call(app: axum::Router, method: &str, path: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
    if let Some(t) = token {
        req = req.header("authorization", format!("Bearer {t}"));
    }
    let res = app.oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// One spot over two days: the free agent beats the holder on both.
fn plan_request() -> Value {
    json!({
        "holders": [{"player_id": 1, "values": [5.0, 5.0], "eligible": [11]}],
        "candidates": [{"player_id": 2, "values": [20.0, 20.0], "eligible": [11]}],
        "rest_by_day": [[], []],
        "slot_counts": [[11, 1]],
        "adds": 1,
    })
}

#[tokio::test]
async fn health_answers_without_a_token() {
    let (status, body) = call(app(None), "GET", "/health", None, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
}

#[tokio::test]
async fn the_lineup_generator_is_gone() {
    let (status, body) = call(app(Some("t")), "POST", "/generate-lineup", None, json!({})).await;
    assert_eq!(status, StatusCode::GONE);
    assert!(body["error"].as_str().unwrap().contains("retired"));
}

#[tokio::test]
async fn a_plan_needs_the_token() {
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", None, plan_request()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", Some("t0ke"), plan_request()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // the token is checked before the body is read
    let (status, _) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", None, json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // without its own token the service never runs open
    let (status, _) = call(app(None), "POST", "/v1/stream/plan", Some(""), plan_request()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn a_plan_comes_back_as_the_backend_reads_it() {
    let (status, plan) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", Some("t0ken"), plan_request()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(plan["spots"], json!([[2, 2]]));
    assert_eq!(plan["switches"], json!([{"day": 0, "spot": 0, "drop_id": 1, "add_id": 2}]));
    assert_eq!((plan["value"].as_f64(), plan["hold_value"].as_f64()), (Some(40.0), Some(10.0)));
    assert_eq!((plan["adds"].as_u64(), plan["optimal"].as_bool()), (Some(1), Some(true)));
    assert_eq!(plan["considered"], json!([2]));
}

#[tokio::test]
async fn a_bad_request_is_refused_with_the_planners_reason() {
    let mut req = plan_request();
    req["holders"] = json!([]);
    let (status, body) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", Some("t0ken"), req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "there must be at least one spot");
    // inputs the backend never sends, refused before any work
    for (field, value, reason) in [
        ("slot_counts", json!([[11, 1], [11, 1]]), "a slot can be listed only once"),
        ("slot_counts", json!([[11, 1_000_000_000_000_i64]]), "a lineup can have at most 64 seats"),
        ("time_limit", json!(-1.0), "time_limit can't be negative"),
        (
            "candidates",
            json!([{"player_id": 2, "values": [1e307, 20.0], "eligible": [11]}]),
            "a value must be a number of points no bigger than 1000000",
        ),
        (
            "rest_by_day",
            json!([[{"player_id": 3, "value": -1e9, "eligible": [11]}], []]),
            "a value must be a number of points no bigger than 1000000",
        ),
    ] {
        let mut req = plan_request();
        req[field] = value;
        let (status, body) = call(app(Some("t0ken")), "POST", "/v1/stream/plan", Some("t0ken"), req).await;
        assert_eq!((status, body["error"].as_str()), (StatusCode::BAD_REQUEST, Some(reason)));
    }
}
