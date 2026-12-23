//! The stats rankings' route end to end: a small pool scored from its request alone, with the
//! engine off.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use optimizer::server::{router, Config};

mod held;

const PATH: &str = "/v1/stats/categories";

fn app() -> axum::Router {
    router(Config::new(Some("t".into()), 2, None))
}

async fn post(token: Option<&str>, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method("POST").uri(PATH).header("content-type", "application/json");
    if let Some(token) = token {
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let res = app().oneshot(req.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if status == StatusCode::OK {
        held::to_the_contract(PATH, &body, &answer);
    }
    (status, answer)
}

/// Wemby (1), a scoring guard (2) and a deep-bench big who never gets to the line (3).
fn pool() -> Value {
    json!({
        "categories": [
            {"key": "pts", "higher_is_better": true, "numerator": null, "denominator": null},
            {"key": "blk", "higher_is_better": true, "numerator": null, "denominator": null},
            {"key": "tov", "higher_is_better": false, "numerator": null, "denominator": null},
            {"key": "ft_pct", "higher_is_better": true, "numerator": "ftm", "denominator": "fta"},
        ],
        "rows": [
            {"id": 2, "line": {"pts": 27.0, "blk": 0.3, "tov": 3.5, "ftm": 6.0, "fta": 7.0}, "tiebreak": 44.0},
            {"id": 3, "line": {"pts": 4.0, "blk": 0.8, "tov": 0.5, "ftm": 0.0, "fta": 0.0}, "tiebreak": 11.0},
            {"id": 1, "line": {"pts": 26.0, "blk": 3.6, "tov": 3.0, "ftm": 5.0, "fta": 6.0}, "tiebreak": 58.0},
        ],
    })
}

#[tokio::test]
async fn a_pool_is_scored_and_ranked_with_no_engine() {
    let (status, answer) = post(Some("t"), pool()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // best first, each with every category's figures
    let ids: Vec<i64> = answer["rows"].as_array().unwrap().iter().map(|r| r["id"].as_i64().unwrap()).collect();
    assert_eq!(ids[0], 1, "{answer}");
    let wemby = &answer["rows"][0];
    assert_eq!(wemby["values"]["blk"], json!(3.6));
    assert_eq!(wemby["values"]["ft_pct"], json!(0.8333));
    assert!(wemby["z"]["blk"].as_f64().unwrap() > 1.0 && wemby["value"].as_f64().unwrap() > 25.0);
    // nobody's rate is made up from no attempts, and fewer turnovers score higher
    let big = answer["rows"].as_array().unwrap().iter().find(|r| r["id"] == json!(3)).unwrap();
    assert!(big["values"]["ft_pct"].is_null());
    assert!(big["z"]["tov"].as_f64().unwrap() > 0.0);
    // no matchup, no weights; the answer is timed and reads no engine
    assert!(answer["weights"].is_null() && wemby["matchup_value"].is_null());
    assert!(answer["ms"].as_f64().is_some() && answer.get("engine").is_none());
}

#[tokio::test]
async fn a_matchup_weighs_the_counting_categories() {
    let mut body = pool();
    body["categories"].as_array_mut().unwrap().pop();
    body["matchup"] = json!({
        "margins": [{"key": "pts", "you": 480.0, "opp": 481.0}, {"key": "blk", "you": 12.0, "opp": 60.0},
                    {"key": "tov", "you": 40.0, "opp": 41.0}],
        "games": 3.0,
    });
    let (status, answer) = post(Some("t"), body).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let weights = answer["weights"].as_array().unwrap();
    assert_eq!(weights.iter().map(|w| w["key"].as_str().unwrap()).collect::<Vec<_>>(), ["pts", "blk", "tov"]);
    // behind by a point, far behind in blocks, ahead by one turnover (fewer is better)
    assert_eq!((weights[0]["margin"].clone(), weights[1]["margin"].clone()), (json!(-1.0), json!(-48.0)));
    assert_eq!(weights[2]["margin"], json!(1.0));
    assert!(weights[0]["weight"].as_f64().unwrap() > 0.9 && weights[1]["weight"].as_f64().unwrap() < 0.2);
    assert!(answer["rows"].as_array().unwrap().iter().all(|r| r["matchup_value"].as_f64().is_some()));
}

#[tokio::test]
async fn a_pool_the_backend_never_sends_is_refused() {
    let (status, _) = post(None, pool()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // a rate without its makes and attempts
    let mut body = pool();
    body["categories"][3] = json!({"key": "ft_pct"});
    let (status, answer) = post(Some("t"), body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["code"], json!("STATS_BAD_REQUEST"));

    // not a pool at all
    let (status, answer) = post(Some("t"), json!({"rows": "everyone"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["code"], json!("STATS_BAD_REQUEST"));
}
