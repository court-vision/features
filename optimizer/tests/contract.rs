//! The contract the type registry publishes (`optimizer::contract`): what is in it. Whether the routes
//! keep to it is held by every call the other tests make (`held`).

use std::collections::BTreeSet;

use optimizer::server::routes;
use serde_json::Value;

fn document() -> Value {
    routes().document().unwrap()
}

/// Every route that another service calls. One more goes here, and one that nothing
/// calls is `unlisted`.
#[test]
fn the_contract_holds_the_routes_other_services_call() {
    let expected = [
        "/v1/boards/daily",
        "/v1/boards/standard",
        "/v1/day/plan",
        "/v1/desk",
        "/v1/desk/pool",
        "/v1/draft/board",
        "/v1/draft/mock",
        "/v1/draft/recap",
        "/v1/experiments",
        "/v1/games/chance",
        "/v1/league/line",
        "/v1/league/move",
        "/v1/league/projection",
        "/v1/league/trades",
        "/v1/league/values",
        "/v1/ledger/score",
        "/v1/lines",
        "/v1/matchup/whatif",
        "/v1/morning",
        "/v1/morning/score",
        "/v1/morning/try",
        "/v1/notes/standing",
        "/v1/players/season",
        "/v1/preseason",
        "/v1/refit",
        "/v1/refit/trial",
        "/v1/rerun",
        "/v1/stats/categories",
        "/v1/status/fit",
        "/v1/stream/plan",
        "/v1/streamers/rank",
        "/v1/terminal/macro",
        "/v1/terminal/plan",
        "/v1/terminal/read",
        "/v1/week",
    ];
    let document = document();
    let paths = document["paths"].as_object().unwrap();
    assert_eq!(paths.keys().map(String::as_str).collect::<BTreeSet<_>>(), expected.into_iter().collect());
    let names: BTreeSet<_> = paths.values().map(|p| p["post"]["operationId"].as_str().unwrap()).collect();
    assert_eq!(names.len(), expected.len());
}

/// A reader's types take their words from here, so each says what it is.
#[test]
fn every_message_says_what_it_is() {
    let document = document();
    let schemas = document["components"]["schemas"].as_object().unwrap();
    let silent: Vec<_> = schemas.iter().filter(|(_, s)| s.get("description").is_none()).map(|(name, _)| name).collect();
    assert!(silent.is_empty(), "no doc comment on {silent:?}");
}
