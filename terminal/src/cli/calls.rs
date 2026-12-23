//! The shell's calls as the API answers them: which request each one is, and how its answer reads
//! to the shell (`shell/data.rs`). The web app's pane answers the same calls from its page.

use serde_json::{json, Map, Value};

use super::api::{encoded, Api, Ask, Refusal};
use crate::shell::Failure;

/// A call the API answers.
#[derive(Debug, PartialEq)]
pub struct Call {
    pub ask: Ask,
    answer: Answer,
}

/// How an answer reads to the shell.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Answer {
    /// As it is.
    Data,
    /// One field of it (`overview` keeps the teams).
    Field(&'static str),
    /// Null when the API knows of nothing (a player with no stats).
    OrNull,
    /// A team's week, which says why when there is none. `true` wants its free agents.
    Week(bool),
    /// How a send went: an answer that refuses it means nothing was sent.
    Sent,
}

/// The request a call makes. None for a call the API has no part in (the terminal's own).
pub fn call(kind: &str, a: &Value, zone: &str) -> Option<Call> {
    let team = a["teamId"].as_i64();
    let terminal = |rest: String| match team {
        Some(id) => format!("/v1/internal/terminal/{id}/{rest}"),
        None => format!("/v1/terminal/{rest}"),
    };
    let (ask, answer) = match kind {
        "week" => (
            Ask::get(terminal("week".into())).query("tz", zone),
            Answer::Week(false),
        ),
        "market" => (
            Ask::get(terminal("week".into()))
                .query("market", true)
                .query("tz", zone),
            Answer::Week(true),
        ),
        "macro" => {
            let name = encoded(a["name"].as_str()?, "");
            let mut ask = Ask::get(terminal(format!("macros/{name}"))).query("tz", zone);
            for k in ["day", "n"] {
                if let Some(v) = a[k].as_i64() {
                    ask = ask.query(k, v);
                }
            }
            (ask, Answer::Data)
        }
        "plan" => (
            Ask::post(
                terminal("plans".into()),
                json!({ "day": a["day"], "op": a["op"], "tz": zone }),
            ),
            Answer::Data,
        ),
        "send" => (
            Ask::post(
                terminal(format!("plans/{}/send", a["id"].as_i64()?)),
                json!({}),
            ),
            Answer::Sent,
        ),
        "forget" => (
            Ask::delete(terminal(format!("plans/{}", a["id"].as_i64()?))),
            Answer::Data,
        ),
        // The everyday commands (`matchup`, `fa`, `roster`, `games`, …) name their own route.
        "terminal" => {
            let what = a["what"].as_str()?;
            let none = Map::new();
            let query = a["query"].as_object().unwrap_or(&none);
            let mut ask = Ask::get(terminal(what.into()));
            for (k, v) in query {
                ask = match v {
                    Value::Null => continue,
                    Value::String(s) => ask.query(k, s),
                    v => ask.query(k, v),
                };
            }
            // The clocks an answer writes are yours, a team's or not.
            if !query.contains_key("tz") {
                ask = ask.query("tz", zone);
            }
            (ask, Answer::Data)
        }
        "overview" => (
            Ask::get("/v1/internal/teams/overview"),
            Answer::Field("teams"),
        ),
        "stats" => {
            let ask = Ask::get("/v1/players/stats");
            let ask = match a["nbaId"].as_i64() {
                Some(id) => ask.query("player_id", id),
                None => ask.query("espn_id", a["espnId"].as_i64()?),
            };
            (ask, Answer::OrNull)
        }
        "search" => (
            Ask::get("/v1/players/search")
                .query("q", a["q"].as_str()?)
                .query("limit", a["limit"].as_i64().unwrap_or(12)),
            Answer::Field("players"),
        ),
        "games" => {
            let night = a["date"].as_str().map_or_else(tonight, str::to_string);
            (Ask::get(format!("/v1/games/{night}")), Answer::Data)
        }
        "team_games" => (
            Ask::get(format!("/v1/teams/{}/schedule", a["team"].as_str()?))
                .query("limit", WHOLE_SEASON),
            Answer::OrNull,
        ),
        "game_plays" => {
            let (night, id) = (a["date"].as_str()?, a["gameId"].as_str()?);
            (
                Ask::get(format!("/v1/games/{night}/{id}/plays")),
                Answer::OrNull,
            )
        }
        "game_detail" => {
            let (night, id) = (a["date"].as_str()?, a["gameId"].as_str()?);
            (Ask::get(format!("/v1/games/{night}/{id}")), Answer::OrNull)
        }
        "team_live" => (
            Ask::get(format!("/v1/teams/{}/live-game", a["team"].as_str()?)),
            Answer::OrNull,
        ),
        "dime_new" => {
            let body = team.map_or(json!({}), |id| json!({ "team_id": id }));
            (
                Ask::post("/v1/internal/ai/conversations", body),
                Answer::Data,
            )
        }
        "whoami" => (Ask::get("/v1/internal/cv/me"), Answer::Data),
        _ => return None,
    };
    let signed = ask.path.starts_with("/v1/internal/");
    Some(Call {
        ask: Ask { signed, ..ask },
        answer,
    })
}

/// More games than a team plays: the schedule route's most.
const WHOLE_SEASON: u32 = 200;

/// Tonight's date as the NBA's games have it: until 6 AM Eastern it is still last night's (the
/// API's `nba_date_et`).
fn tonight() -> String {
    night_of(jiff::Timestamp::now())
}

fn night_of(at: jiff::Timestamp) -> String {
    // A computer without the world's time zones is an hour off half the year.
    let eastern = jiff::tz::TimeZone::get("America/New_York")
        .unwrap_or_else(|_| jiff::tz::TimeZone::fixed(jiff::tz::offset(-5)));
    let there = at.to_zoned_datetime(eastern);
    let day = there.date();
    let night = if there.hour() < 6 {
        day.yesterday().unwrap_or(day)
    } else {
        day
    };
    night.to_string()
}

/// The live wire's stream of some games' plays, and with `sheet` the night's scores and lines.
pub fn plays(a: &Value) -> Option<Ask> {
    let games = a["games"].as_array()?.iter();
    let topics: Option<Vec<String>> = games
        .map(|id| Some(format!("plays:{}", id.as_str()?)))
        .collect();
    let mut topics = topics.filter(|t| !t.is_empty())?;
    if a["sheet"] == true {
        topics.insert(0, "sheet".into());
    }
    Some(Ask::get("/v1/live/stream").query("topics", topics.join(",")))
}

/// The live wire's stream of the night's box scores.
pub fn live() -> Ask {
    Ask::get("/v1/live/stream")
}

/// One of Dime's turns: the question, and where it was asked from.
pub fn turn(a: &Value) -> Option<Ask> {
    let chat = a["conversationId"].as_i64()?;
    let body = json!({ "message": a["question"], "place": a["place"] });
    Some(Ask::post(format!("/v1/internal/ai/conversations/{chat}/turns"), body).signed())
}

impl Call {
    /// Asks the API, and reads the answer the way the shell does.
    pub fn run(&self, api: &Api) -> Result<Value, Failure> {
        self.read(api.ask(&self.ask))
    }

    fn read(&self, answered: Result<(Value, String), Refusal>) -> Result<Value, Failure> {
        let (data, said) = match answered {
            Ok(a) => a,
            Err(r) => return self.refused(r),
        };
        match self.answer {
            Answer::Field(f) => Ok(data.get(f).cloned().unwrap_or_else(|| json!([]))),
            Answer::OrNull => Ok(data),
            Answer::Week(_) if data.is_null() => Ok(json!({ "failed": said })),
            Answer::Week(true) if data["marketReady"] != true => Err(not_yet(
                "free agents aren't in cv yet: the Week desk has them",
            )),
            // What was asked can't be answered (`@out` with nobody out, a lineup ESPN won't read), in
            // words for the person.
            Answer::Data if data["error"].is_string() => {
                Err(Failure::new(data["error"].as_str().unwrap_or_default()))
            }
            // A send, or a plan let go, has nothing more to say than that it is done.
            Answer::Data if data.is_null() && self.ask.method == "GET" => Err(Failure::new(said)),
            _ => Ok(data),
        }
    }

    fn refused(&self, r: Refusal) -> Result<Value, Failure> {
        if self.answer == Answer::OrNull && r.status == 404 && !r.no_route() {
            return Ok(Value::Null);
        }
        if r.signed_out() {
            return Err(Failure {
                message: SIGNED_OUT.into(),
                ..r.into()
            });
        }
        // The app learns to answer a call before or after the cv you have does.
        if r.no_route() && self.ask.path.contains("/terminal/") {
            return Err(not_yet(
                "Court Vision can't do that for cv yet: the Week desk does",
            ));
        }
        // Refused before it reached ESPN. With no answer, or one that broke, nobody knows.
        if self.answer == Answer::Sent && (400..500).contains(&r.status) {
            return Ok(json!({ "ok": false, "message": r.message }));
        }
        Err(r.into())
    }
}

/// The words for a terminal whose token is gone, in the shell and out of it.
pub const SIGNED_OUT: &str = "this terminal is signed out: cv login signs it in";

fn not_yet(message: &str) -> Failure {
    Failure {
        code: "NOT_IN_CV_YET".into(),
        ..Failure::new(message)
    }
}

/// The page a `nav` opens, or why it opens none.
pub fn page(app: &str, a: &Value) -> Result<String, Failure> {
    if let Some(href) = a["href"].as_str() {
        return Ok(format!("{app}{href}"));
    }
    let Some(team) = a["teamId"].as_i64() else {
        let at_root = a["path"].as_array().is_none_or(Vec::is_empty);
        return if at_root {
            Err(Failure::new(
                "nav opens a page: /week, a team, a day of its week, or a desk",
            ))
        } else {
            Ok(format!("{app}/week"))
        };
    };
    let day = a["day"]
        .as_str()
        .map(|d| format!("&day={}", encoded(d, "")));
    Ok(format!("{app}/week?team={team}{}", day.unwrap_or_default()))
}

/// A player's page on Scout, which knows him by his NBA id.
pub fn sheet(app: &str, a: &Value) -> Result<String, Failure> {
    let Some(nba) = a["nbaId"].as_i64() else {
        let name = a["name"].as_str().unwrap_or("he");
        return Err(Failure::new(format!("{name} has no page to open")));
    };
    let espn = a["espnId"].as_i64().map(|e| format!("&espn={e}"));
    Ok(format!("{app}/scout?p={nba}{}", espn.unwrap_or_default()))
}

/// The API's teams as the shell reads them: an id, a name, and a tag for the league.
pub fn teams(data: &Value) -> Vec<Value> {
    let none = vec![];
    let list = data.as_array().unwrap_or(&none).iter();
    list.filter_map(|t| {
        let id = t["team_id"].as_i64()?;
        let name = t["league_info"]["team_name"].as_str().unwrap_or("").trim();
        let name = if name.is_empty() {
            format!("Team {id}")
        } else {
            name.to_string()
        };
        let provider = match t["league_info"]["provider"].as_str() {
            Some("yahoo") => "YAHOO",
            _ => "ESPN",
        };
        let league = &t["league"];
        let scoring = match league["scoring_type"].as_str() {
            _ if league["settings_synced"] != true => "PTS?",
            Some("categories") => "CATS",
            Some("roto") => "ROTO",
            _ => "PTS",
        };
        Some(json!({ "id": id, "name": name, "note": format!("{provider} · {scoring}") }))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TZ: &str = "America/Los_Angeles";

    fn refusal(status: u16, code: &str, message: &str) -> Refusal {
        Refusal {
            status,
            code: code.into(),
            message: message.into(),
        }
    }

    fn asked(kind: &str, args: Value) -> (String, bool) {
        let Ask {
            method,
            path,
            query,
            signed,
            ..
        } = call(kind, &args, TZ).expect("a call").ask;
        let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
        (format!("{method} {path}?{}", query.join("&")), signed)
    }

    #[test]
    fn a_team_is_asked_with_the_token() {
        let is = |kind, args, line: &str| assert_eq!(asked(kind, args), (line.into(), true));
        is(
            "week",
            json!({ "teamId": 21 }),
            "GET /v1/internal/terminal/21/week?tz=America/Los_Angeles",
        );
        is(
            "market",
            json!({ "teamId": 21 }),
            "GET /v1/internal/terminal/21/week?market=true&tz=America/Los_Angeles",
        );
        is(
            "macro",
            json!({ "teamId": 21, "name": "fa", "n": 5, "word": "@fa:5", "day": null }),
            "GET /v1/internal/terminal/21/macros/fa?tz=America/Los_Angeles&n=5",
        );
        is(
            "send",
            json!({ "id": 77, "teamId": 21 }),
            "POST /v1/internal/terminal/21/plans/77/send?",
        );
        is(
            "forget",
            json!({ "id": 77, "teamId": 21 }),
            "DELETE /v1/internal/terminal/21/plans/77?",
        );
        is(
            "terminal",
            json!({ "teamId": 21, "what": "fa", "query": { "day": "tue", "pos": null, "n": 5 } }),
            "GET /v1/internal/terminal/21/fa?day=tue&n=5&tz=America/Los_Angeles",
        );
        is("overview", json!({}), "GET /v1/internal/teams/overview?");
    }

    #[test]
    fn what_anyone_can_read_is_asked_without_it() {
        let is = |kind, args, line: &str| assert_eq!(asked(kind, args), (line.into(), false));
        is(
            "stats",
            json!({ "nbaId": 1641705 }),
            "GET /v1/players/stats?player_id=1641705",
        );
        is(
            "stats",
            json!({ "espnId": 5104157 }),
            "GET /v1/players/stats?espn_id=5104157",
        );
        is(
            "games",
            json!({ "date": "2026-12-22" }),
            "GET /v1/games/2026-12-22?",
        );
        is(
            "team_games",
            json!({ "team": "SAS" }),
            "GET /v1/teams/SAS/schedule?limit=200",
        );
        is(
            "game_plays",
            json!({ "date": "2026-12-22", "gameId": "0022600400" }),
            "GET /v1/games/2026-12-22/0022600400/plays?",
        );
        is(
            "game_detail",
            json!({ "date": "2026-12-22", "gameId": "0022600400" }),
            "GET /v1/games/2026-12-22/0022600400?",
        );
        is(
            "team_live",
            json!({ "team": "SAS" }),
            "GET /v1/teams/SAS/live-game?",
        );
        is(
            "search",
            json!({ "q": "wemb" }),
            "GET /v1/players/search?q=wemb&limit=12",
        );
        is(
            "search",
            json!({ "q": "wemb", "limit": 50 }),
            "GET /v1/players/search?q=wemb&limit=50",
        );
        is(
            "terminal",
            json!({ "teamId": null, "what": "games", "query": { "date": "2026-12-23" } }),
            "GET /v1/terminal/games?date=2026-12-23&tz=America/Los_Angeles",
        );
    }

    #[test]
    fn a_stream_is_of_some_games_and_the_sheet_when_asked() {
        let topics = |a: Value| plays(&a).map(|ask| ask.query);
        let of = |t: &str| Some(vec![("topics".to_string(), t.to_string())]);
        assert_eq!(
            topics(json!({ "games": ["1", "2"] })),
            of("plays:1,plays:2")
        );
        assert_eq!(
            topics(json!({ "games": ["1"], "sheet": true })),
            of("sheet,plays:1")
        );
        assert_eq!(topics(json!({ "games": [] })), None);
    }

    #[test]
    fn a_plan_says_its_day_and_zone() {
        let op = json!({ "kind": "drop", "p": 4431678 });
        let c = call("plan", &json!({ "teamId": 21, "day": 2, "op": op }), TZ).unwrap();
        assert_eq!(c.ask.path, "/v1/internal/terminal/21/plans");
        assert_eq!(
            c.ask.body,
            Some(json!({ "day": 2, "op": op, "tz": "America/Los_Angeles" }))
        );
    }

    #[test]
    fn a_macro_says_why_it_names_nobody() {
        let c = call("macro", &json!({ "teamId": 21, "name": "out" }), TZ).unwrap();
        let picks = json!({ "about": "out for good", "picks": [] });
        assert_eq!(c.read(Ok((picks.clone(), String::new()))), Ok(picks));
        let why = json!({ "error": "today's lineup can't be read from ESPN just now" });
        assert_eq!(
            c.read(Ok((why, "@out".into()))),
            Err(Failure::new(
                "today's lineup can't be read from ESPN just now"
            ))
        );
    }

    #[test]
    fn a_send_refused_was_not_made_and_one_unanswered_is_not_known() {
        let c = call("send", &json!({ "id": 7, "teamId": 21 }), TZ).unwrap();
        let no = c.read(Err(refusal(
            409,
            "PLAN_GONE",
            "that plan is gone: run it again",
        )));
        assert_eq!(
            no,
            Ok(json!({ "ok": false, "message": "that plan is gone: run it again" }))
        );
        assert!(c.read(Err(refusal(0, "", "no answer"))).is_err());
        assert!(c.read(Err(refusal(502, "", "bad gateway"))).is_err());
        let sent = json!({ "ok": true, "message": "Wemby starts", "ms": 812 });
        assert_eq!(c.read(Ok((sent.clone(), "ok".into()))), Ok(sent));
    }

    #[test]
    fn answers_as_the_shell_reads_them() {
        let read = |kind, args: Value, a| call(kind, &args, TZ).unwrap().read(a);
        // No week under way: the week says so itself.
        let team = json!({ "teamId": 21 });
        assert_eq!(
            read(
                "week",
                team.clone(),
                Ok((Value::Null, "No matchup now".into()))
            ),
            Ok(json!({ "failed": "No matchup now" }))
        );
        // A server that doesn't read the free agents yet answers the week without them.
        let week = json!({ "teamId": 21, "marketReady": false });
        assert_eq!(
            read("week", team.clone(), Ok((week.clone(), String::new()))),
            Ok(week.clone())
        );
        let e = read("market", team.clone(), Ok((week, String::new()))).unwrap_err();
        assert_eq!(e.code, "NOT_IN_CV_YET");
        let e = read("plan", team, Err(refusal(404, "", "Not Found"))).unwrap_err();
        assert_eq!(e.code, "NOT_IN_CV_YET");
        // A player with no stats is nothing; a read that failed is a failure.
        let who = json!({ "nbaId": 1 });
        let none = refusal(404, "PLAYER_NOT_FOUND", "No stats");
        assert_eq!(read("stats", who.clone(), Err(none)), Ok(Value::Null));
        assert!(read("stats", who, Err(refusal(500, "", "boom"))).is_err());
        let e = read(
            "overview",
            json!({}),
            Err(refusal(401, "CV_TOKEN_INVALID", "x")),
        );
        assert_eq!(e.unwrap_err().message, SIGNED_OUT);
    }

    #[test]
    fn places_have_addresses() {
        let app = "https://www.courtvision.dev";
        let at = |a: Value| page(app, &a).map_err(|f| f.message);
        assert_eq!(
            at(json!({ "path": ["week", "finest", "tue"], "teamId": 21, "day": "tue" })),
            Ok(format!("{app}/week?team=21&day=tue"))
        );
        assert_eq!(
            at(json!({ "path": ["week"], "teamId": null })),
            Ok(format!("{app}/week"))
        );
        assert_eq!(
            at(json!({ "path": ["draft"], "href": "/draft" })),
            Ok(format!("{app}/draft"))
        );
        assert!(at(json!({ "path": [] })).is_err());
        let wemby = json!({ "name": "Victor Wembanyama", "nbaId": 1641705, "espnId": 5104157 });
        assert_eq!(
            sheet(app, &wemby).unwrap(),
            format!("{app}/scout?p=1641705&espn=5104157")
        );
        assert!(sheet(app, &json!({ "name": "Someone", "espnId": 1 })).is_err());
    }

    #[test]
    fn teams_as_folders() {
        let data = json!([
            { "team_id": 21, "league_info": { "team_name": " James's Finest Team ", "provider": "espn" },
              "league": { "settings_synced": true, "scoring_type": "categories" } },
            { "team_id": 40, "league_info": { "provider": "yahoo" }, "league": null },
        ]);
        assert_eq!(
            teams(&data),
            vec![
                json!({ "id": 21, "name": "James's Finest Team", "note": "ESPN · CATS" }),
                json!({ "id": 40, "name": "Team 40", "note": "YAHOO · PTS?" }),
            ]
        );
    }

    #[test]
    fn a_night_lasts_until_six_in_the_east() {
        let at = |t: &str| night_of(t.parse().unwrap());
        assert_eq!(at("2026-12-23T03:30:00Z"), "2026-12-22");
        assert_eq!(at("2026-12-23T10:59:00Z"), "2026-12-22");
        assert_eq!(at("2026-12-23T11:00:00Z"), "2026-12-23");
        // Summer time.
        assert_eq!(at("2027-04-01T10:00:00Z"), "2027-04-01");
    }

    #[test]
    fn plays_are_asked_of_the_wire_by_game() {
        let ask = plays(&json!({ "games": ["0022600400", "0022600401"], "stream": 3 })).unwrap();
        assert_eq!(
            (ask.path.as_str(), ask.query[0].1.as_str(), ask.signed),
            (
                "/v1/live/stream",
                "plays:0022600400,plays:0022600401",
                false
            )
        );
        assert_eq!(plays(&json!({ "games": [], "stream": 3 })), None);
        assert_eq!(plays(&json!({ "games": [null], "stream": 3 })), None);
    }
}
