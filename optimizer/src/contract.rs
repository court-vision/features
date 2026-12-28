//! The routes other services call, and the contract they make.
//!
//! A route is added once, with `Routes::post`: that serves the handler and puts it in the contract
//! under what its own types say it takes and answers, so the two can't disagree. `document` writes the
//! contract as OpenAPI (`examples/contract.rs`), CI publishes it to the type registry (typestry), and the
//! services that call this one read types generated from it.
//!
//! What a route takes is read off `Deserialize` and what it answers off `Serialize`: a field with a
//! default may be left out of the one and is always there in the other. A type on both sides that
//! reads two ways for it is `Name` in the answers and `NameIn` in the requests. Otherwise a name is one
//! type's across the whole service, given with `#[schemars(rename)]` where the Rust one is its module's.

use std::collections::BTreeSet;
use std::future::Future;

use axum::body::Bytes;
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, Request, State};
use axum::handler::Handler;
use axum::http::StatusCode;
use axum::routing::{self, MethodRouter};
use axum::{Json, Router};
use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, SchemaGenerator};
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use crate::answer::{Answer, Refusal};
use crate::server::Config;

/// The router with the contract of what it serves.
#[derive(Default)]
pub struct Routes {
    router: Router<Config>,
    listed: Vec<Route>,
}

/// A route in the contract.
struct Route {
    path: &'static str,
    name: &'static str,
    takes: fn(&mut SchemaGenerator) -> Value,
    answers: fn(&mut SchemaGenerator) -> Value,
}

impl Routes {
    /// Serve `handler` at `path`, and list it in the contract as `name`.
    pub fn post<H, T, E>(mut self, path: &'static str, name: &'static str, handler: H) -> Self
    where
        H: Handler<T, Config> + Ends<E>,
        T: 'static,
    {
        self.listed.push(Route {
            path,
            name,
            takes: |types| types.subschema_for::<H::Takes>().to_value(),
            answers: |types| types.subschema_for::<H::Answers>().to_value(),
        });
        self.router = self.router.route(path, routing::post(handler));
        self
    }

    /// Serve a route that no service's code reads the answer of, so the contract leaves it out.
    pub fn unlisted(mut self, path: &str, route: MethodRouter<Config>) -> Self {
        self.router = self.router.route(path, route);
        self
    }

    pub fn router(self) -> Router<Config> {
        self.router
    }

    /// The contract, an OpenAPI 3.1 document; or the names that two types go by.
    pub fn document(&self) -> Result<Value, String> {
        let settings = || SchemaSettings::draft2020_12().with(|s| s.definitions_path = IN_DOCUMENT.into());
        let mut takes = SchemaGenerator::new(settings().for_deserialize());
        let mut answers = SchemaGenerator::new(settings().for_serialize());
        let mut both = SchemaGenerator::new(settings());
        for route in &self.listed {
            for (end, types) in [(route.takes, &mut takes), (route.answers, &mut answers)] {
                end(types);
                end(&mut both);
            }
        }
        one_name_each(&both.take_definitions(false))?;
        let mut asked = takes.definitions().clone();
        let mut schemas = answers.definitions().clone();
        let two_ways = read_two_ways(&asked, &schemas);
        asked.values_mut().for_each(|schema| name_the_requests(schema, &two_ways));
        for (name, schema) in asked {
            let name = if two_ways.contains(&name) { format!("{name}In") } else { name };
            if schemas.get(&name).is_some_and(|other| *other != schema) {
                return Err(format!("{name} is the request's side of a type, and another type's name"));
            }
            schemas.insert(name, schema);
        }
        let mut paths = Map::new();
        for route in &self.listed {
            let body = |schema: Value| json!({"application/json": {"schema": schema}});
            let mut takes = (route.takes)(&mut takes);
            name_the_requests(&mut takes, &two_ways);
            let operation = json!({
                "operationId": route.name,
                "requestBody": {"required": true, "content": body(takes)},
                "responses": {"200": {"description": "The answer", "content": body((route.answers)(&mut answers))}},
            });
            paths.insert(route.path.into(), json!({"post": operation}));
        }
        Ok(json!({
            "openapi": "3.1.0",
            "info": {
                "title": "features service",
                "version": "1",
                "description": "The league math, the optimizers and the pricing engine.",
            },
            "paths": paths,
            "components": {"schemas": schemas},
        }))
    }
}

/// Where the document keeps its types, as schemars takes it; a `$ref` says it with a `#` in front.
const IN_DOCUMENT: &str = "/components/schemas";

/// An error naming every type that shares its name. schemars numbers the second one it meets, so what
/// it is called would hang on the order of the routes.
fn one_name_each(types: &Map<String, Value>) -> Result<(), String> {
    let base = |name: &str| name.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
    let shared: BTreeSet<String> = types
        .keys()
        .filter(|name| base(name) != **name)
        .map(|name| base(name))
        .filter(|b| types.contains_key(b))
        .collect();
    if shared.is_empty() {
        return Ok(());
    }
    let shared = shared.into_iter().collect::<Vec<_>>().join(", ");
    Err(format!("more than one type is called this: {shared}. Give each a name with #[schemars(rename = \"...\")]"))
}

/// The types on both sides that a request may leave more out of than an answer does, and those that
/// hold one.
fn read_two_ways(asked: &Map<String, Value>, answered: &Map<String, Value>) -> BTreeSet<String> {
    let shared = || asked.iter().filter(|(name, _)| answered.contains_key(*name));
    let mut two: BTreeSet<String> =
        shared().filter(|(name, schema)| answered[*name] != **schema).map(|(name, _)| name.clone()).collect();
    loop {
        let holders: Vec<String> = shared()
            .filter(|(name, schema)| !two.contains(*name) && names(schema, &two))
            .map(|(name, _)| name.clone())
            .collect();
        if holders.is_empty() {
            return two;
        }
        two.extend(holders);
    }
}

/// The type a `$ref` names, if `value` is one's address.
fn named(value: &Value) -> Option<&str> {
    value.as_str()?.strip_prefix('#')?.strip_prefix(IN_DOCUMENT)?.strip_prefix('/')
}

/// Whether a schema names one of `types`, at any depth.
fn names(schema: &Value, types: &BTreeSet<String>) -> bool {
    match schema {
        Value::Object(map) => map.iter().any(|(key, value)| match key.as_str() {
            "$ref" => named(value).is_some_and(|name| types.contains(name)),
            _ => names(value, types),
        }),
        Value::Array(list) => list.iter().any(|value| names(value, types)),
        _ => false,
    }
}

/// Have a request's schema name its own side of `types`.
fn name_the_requests(schema: &mut Value, types: &BTreeSet<String>) {
    match schema {
        Value::Object(map) => map.iter_mut().for_each(|(key, value)| match named(value) {
            Some(name) if key == "$ref" && types.contains(name) => *value = format!("#{IN_DOCUMENT}/{name}In").into(),
            _ => name_the_requests(value, types),
        }),
        Value::Array(list) => list.iter_mut().for_each(|value| name_the_requests(value, types)),
        _ => {}
    }
}

/// What a handler takes and answers, read off its signature: `State` or not, then the JSON body, and
/// an `Answer`.
pub trait Ends<E> {
    type Takes: JsonSchema;
    type Answers: JsonSchema;
}

impl<F, Fut, B, A> Ends<(B,)> for F
where
    F: Fn(B) -> Fut,
    Fut: Future<Output = Answer<A>>,
    B: Body,
    A: JsonSchema,
{
    type Takes = B::Of;
    type Answers = A;
}

impl<F, Fut, B, A> Ends<(State<Config>, B)> for F
where
    F: Fn(State<Config>, B) -> Fut,
    Fut: Future<Output = Answer<A>>,
    B: Body,
    A: JsonSchema,
{
    type Takes = B::Of;
    type Answers = A;
}

/// A JSON body as a handler takes it: read, or with why it couldn't be.
pub trait Body {
    type Of: JsonSchema;
}

impl<Q: JsonSchema> Body for Json<Q> {
    type Of = Q;
}

impl<Q: JsonSchema> Body for Result<Json<Q>, JsonRejection> {
    type Of = Q;
}

/// A JSON body, or none at all, which is the type's default. The contract asks for one all the same: a
/// call by its types always has one, and the route is only kinder to one by hand than it says.
pub struct OrNone<Q>(pub Q);

impl<Q: JsonSchema> Body for OrNone<Q> {
    type Of = Q;
}

impl<Q: DeserializeOwned + Default, S: Send + Sync> FromRequest<S> for OrNone<Q> {
    type Rejection = Refusal;

    async fn from_request(req: Request, state: &S) -> Result<Self, Refusal> {
        let body = Bytes::from_request(req, state).await.map_err(|e| Refusal::new(e.status(), &e.body_text()))?;
        if body.iter().all(u8::is_ascii_whitespace) {
            return Ok(OrNone(Q::default()));
        }
        let refused = |e| Refusal::new(StatusCode::BAD_REQUEST, &format!("not the request this route takes: {e}"));
        serde_json::from_slice(&body).map(OrNone).map_err(refused)
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::*;

    /// A choice kept by the caller: `drops` may be left out of what it sends, and always comes back.
    #[derive(Deserialize, Serialize, JsonSchema)]
    struct Kept {
        #[serde(default)]
        drops: Vec<i64>,
    }

    #[derive(Deserialize, JsonSchema)]
    struct Press {
        day: i64,
        kept: Kept,
    }

    #[derive(Serialize, JsonSchema)]
    struct Desk {
        kept: Kept,
        next: Vec<Kept>,
    }

    async fn press(Json(press): Json<Press>) -> Answer<Desk> {
        Ok(Json(Desk { kept: press.kept, next: vec![Kept { drops: vec![press.day] }] }))
    }

    #[test]
    fn a_route_takes_and_answers_what_its_handler_does() {
        let document = Routes::default().post("/v1/press", "press", press).document().unwrap();
        let route = &document["paths"]["/v1/press"]["post"];
        assert_eq!(route["operationId"], "press");
        let of = |end: &Value| end["content"]["application/json"]["schema"]["$ref"].clone();
        assert_eq!(of(&route["requestBody"]), "#/components/schemas/Press");
        assert_eq!(of(&route["responses"]["200"]), "#/components/schemas/Desk");
    }

    #[test]
    fn a_type_that_reads_two_ways_has_a_name_for_each() {
        let document = Routes::default().post("/v1/press", "press", press).document().unwrap();
        let schemas = &document["components"]["schemas"];
        assert_eq!(schemas["Press"]["properties"]["kept"]["$ref"], "#/components/schemas/KeptIn");
        assert_eq!(schemas["Desk"]["properties"]["kept"]["$ref"], "#/components/schemas/Kept");
        assert_eq!(schemas["Desk"]["properties"]["next"]["items"]["$ref"], "#/components/schemas/Kept");
        assert_eq!(schemas["KeptIn"].get("required"), None);
        assert_eq!(schemas["Kept"]["required"], json!(["drops"]));
    }

    #[test]
    fn two_types_of_one_name_are_refused() {
        mod elsewhere {
            #[derive(serde::Serialize, schemars::JsonSchema)]
            pub struct Desk {
                pub seats: i64,
            }
        }
        async fn seats(Json(press): Json<Press>) -> Answer<elsewhere::Desk> {
            Ok(Json(elsewhere::Desk { seats: press.day }))
        }
        let routes = Routes::default().post("/v1/press", "press", press).post("/v1/seats", "seats", seats);
        assert!(routes.document().unwrap_err().contains("called this: Desk."));
    }

    #[test]
    fn a_route_left_out_is_served_and_not_listed() {
        let routes = Routes::default().unlisted("/v1/state", routing::get(|| async { "up" }));
        assert_eq!(routes.document().unwrap()["paths"], json!({}));
    }
}
