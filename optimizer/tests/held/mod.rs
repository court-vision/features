//! Holds what the routes take and answer to the contract their types make (`optimizer::contract`).
//! The tests' own calls come through here, so a type whose schema says one thing and whose JSON says
//! another fails the first test that meets it.

use std::sync::LazyLock;

use serde_json::{Map, Value};

static CONTRACT: LazyLock<Value> = LazyLock::new(|| optimizer::server::routes().document().unwrap());

/// Check a request that was answered, and its answer, against the route's types. A route the contract
/// leaves out has none.
pub fn to_the_contract(path: &str, request: &Value, answer: &Value) {
    let route = &CONTRACT["paths"][path]["post"];
    if route.is_null() {
        return;
    }
    let takes = &route["requestBody"]["content"]["application/json"]["schema"];
    let answers = &route["responses"]["200"]["content"]["application/json"]["schema"];
    let held = fits(takes, request, "the request").and_then(|()| fits(answers, answer, "the answer"));
    if let Err(why) = held {
        panic!("{path} is not what the contract says: {why}");
    }
}

/// Whether a value, `at` somewhere in a request or an answer, is what a schema says, by the keywords
/// schemars writes. Stricter than JSON Schema about an answer: a field its schema doesn't have is an
/// error, since no reader would know of it.
fn fits(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let Some(schema) = schema.as_object() else {
        return if *schema == Value::Bool(false) { Err(format!("{at} should not be there")) } else { Ok(()) };
    };
    let whole = in_one_piece(schema);
    let schema = &whole;
    if let Some(address) = schema.get("$ref") {
        let to = address.as_str().unwrap().trim_start_matches('#');
        fits(CONTRACT.pointer(to).unwrap_or_else(|| panic!("no {to} in the contract")), value, at)?;
    }
    if let Some(kinds) = schema.get("type") {
        let one = std::slice::from_ref(kinds);
        if !kinds.as_array().map_or(one, Vec::as_slice).iter().any(|kind| is_a(kind.as_str().unwrap(), value)) {
            return Err(format!("{at} is {value}, not {kinds}"));
        }
    }
    let word = |allowed: &Value| if allowed == value { Ok(()) } else { Err(format!("{at} is {value}, not {allowed}")) };
    schema.get("const").map_or(Ok(()), word)?;
    if schema.get("enum").is_some_and(|words| !words.as_array().unwrap().contains(value)) {
        return Err(format!("{at} is {value}, not one of {}", schema["enum"]));
    }
    for key in ["anyOf", "oneOf"] {
        let Some(choices) = schema.get(key) else { continue };
        let refused: Vec<String> =
            choices.as_array().unwrap().iter().filter_map(|choice| fits(choice, value, at).err()).collect();
        if refused.len() == choices.as_array().unwrap().len() {
            return Err(refused.join("; or "));
        }
    }
    match value {
        Value::Array(items) => {
            let first = schema.get("prefixItems").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
            for (i, item) in items.iter().enumerate() {
                if let Some(of) = first.get(i).or_else(|| schema.get("items")) {
                    fits(of, item, &format!("{at}[{i}]"))?;
                }
            }
            let count = |key: &str| schema.get(key).and_then(Value::as_u64).map(|n| n as usize);
            if count("minItems").is_some_and(|n| items.len() < n) || count("maxItems").is_some_and(|n| items.len() > n)
            {
                return Err(format!("{at} holds {} items", items.len()));
            }
        }
        // one that says nothing of its fields is a value passed on as it is
        Value::Object(fields) if schema.contains_key("properties") || schema.contains_key("additionalProperties") => {
            object(schema, fields, at)?;
        }
        _ => {}
    }
    Ok(())
}

/// An object can be said in parts: the message a case holds beside the case's own tag, and what an answer
/// has beside a choice (`ms`). Each part would refuse the others' fields as unknown, so they are put
/// together first.
fn in_one_piece(schema: &Map<String, Value>) -> Map<String, Value> {
    if !schema.contains_key("properties") {
        return schema.clone();
    }
    let mut whole = schema.clone();
    if let Some(address) = whole.remove("$ref") {
        let to = address.as_str().unwrap().trim_start_matches('#');
        add(&mut whole, CONTRACT.pointer(to).unwrap().as_object().unwrap());
    }
    if let Some(Value::Array(mut cases)) = whole.remove("oneOf") {
        for case in &mut cases {
            let mut fields = in_one_piece(case.as_object().unwrap());
            add(&mut fields, &whole);
            *case = Value::Object(fields);
        }
        return Map::from_iter([("oneOf".to_string(), Value::Array(cases))]);
    }
    whole
}

/// Give a message another part's fields.
fn add(message: &mut Map<String, Value>, part: &Map<String, Value>) {
    let fields = message.entry("properties").or_insert_with(|| Value::Object(Map::new())).as_object_mut().unwrap();
    fields.extend(part.get("properties").and_then(Value::as_object).cloned().unwrap_or_default());
    let required = message.entry("required").or_insert_with(|| Value::Array(Vec::new())).as_array_mut().unwrap();
    required.extend(part.get("required").and_then(Value::as_array).cloned().unwrap_or_default());
}

fn object(schema: &Map<String, Value>, fields: &Map<String, Value>, at: &str) -> Result<(), String> {
    let properties = schema.get("properties").and_then(Value::as_object);
    for name in schema.get("required").and_then(Value::as_array).into_iter().flatten() {
        if !fields.contains_key(name.as_str().unwrap()) {
            return Err(format!("{at} has no {name}"));
        }
    }
    for (name, value) in fields {
        let at = format!("{at}.{name}");
        // a map's keys are its own; a pattern over them (whole numbers) comes with `additionalProperties: false`
        let patterns = schema.get("patternProperties").and_then(Value::as_object);
        let of = properties.and_then(|p| p.get(name)).or_else(|| patterns.and_then(|p| p.values().next()));
        match of.or_else(|| schema.get("additionalProperties")) {
            Some(of) => fits(of, value, &at)?,
            None if at.starts_with("the answer") => return Err(format!("{at} is not in the contract")),
            None => {}
        }
    }
    Ok(())
}

fn is_a(kind: &str, value: &Value) -> bool {
    match kind {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => panic!("a type the checker doesn't know: {kind}"),
    }
}
