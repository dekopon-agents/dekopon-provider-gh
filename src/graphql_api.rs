use std::collections::HashSet;
use std::io::{Read, Write};

use clap::ArgMatches;
use dekopon_provider_sdk::provider::{self, endpoint::Base, method};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{HttpError, ProviderError, Request, Response, invalid_input, invalid_response};

const MAX_BODY: usize = 64 * 1024;
pub(crate) const DESCRIPTION: &str = "Arbitrary GraphQL queries and mutations with full credential permissions. Bypasses per-feature read and write grants. Operation and repository checks pending IDEA-0254.";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GraphqlRequest {
    query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_name: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    variables: Map<String, Value>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    query: Option<String>,
    operation_name: Option<String>,
    variables_json: Option<String>,
    #[serde(rename = "_stdinGraphql")]
    stdin_graphql: bool,
    #[serde(rename = "_stdinQuery")]
    stdin_query: bool,
    paginate: bool,
    slurp: bool,
    silent: bool,
    #[serde(rename = "_cliJq")]
    jq: Option<String>,
}

fn usage(message: &str) -> ProviderError {
    ProviderError::new("usage", format!("gh api graphql: {message}"))
}

pub(crate) fn schema() -> Value {
    let mut schema = crate::object_schema(
        json!({
            "query":{"type":"string","maxLength":MAX_BODY},
            "operationName":{"type":"string"},
            "variablesJson":{"type":"string","description":"JSON object of GraphQL variable values","maxLength":MAX_BODY},
            "_stdinGraphql":{"type":"boolean","const":true},
            "_stdinQuery":{"type":"boolean","const":true},
            "paginate":{"type":"boolean"},
            "slurp":{"type":"boolean"},
            "silent":{"type":"boolean"},
            "_cliJq":{"type":"string"}
        }),
        &[],
    );
    schema["oneOf"] =
        json!([{"required":["query"]},{"required":["_stdinGraphql"]},{"required":["_stdinQuery"]}]);
    schema
}

pub(crate) fn cli(matches: &ArgMatches, piped: bool) -> Result<Value, ProviderError> {
    let mut body = json!({});
    for flag in ["paginate", "slurp", "silent"] {
        if matches.get_flag(flag) {
            body[flag] = json!(true);
        }
    }
    if let Some(file) = matches.get_one::<String>("input") {
        if file != "-" || !piped {
            return Err(usage("--input requires a JSON body piped to --input -"));
        }
        body["_stdinGraphql"] = json!(true);
        return Ok(body);
    }
    let mut fields = json!({});
    for kind in ["raw-field", "field"] {
        for field in matches.get_many::<String>(kind).into_iter().flatten() {
            if kind == "field" && field == "query=@-" {
                if !piped || body.get("_stdinQuery").is_some() {
                    return Err(usage("expected one piped document"));
                }
                body["_stdinQuery"] = json!(true);
                continue;
            }
            let (key, value) = match field.split_once('=') {
                Some((key, text)) => (key, Some(field_value(text, kind == "field")?)),
                None if field.ends_with("[]") => (field.as_str(), None),
                None => return Err(usage("expected KEY=VALUE")),
            };
            insert_field(&mut fields, key, value)?;
        }
    }
    let fields = fields.as_object_mut().ok_or_else(invalid_input)?;
    if let Some(query) = fields.remove("query") {
        if !query.is_string() || body.get("_stdinQuery").is_some() {
            return Err(usage("expected one GraphQL document"));
        }
        body["query"] = query;
    } else if body.get("_stdinQuery").is_none() {
        return Err(usage("supply -f query=DOCUMENT or --input -"));
    }
    if let Some(name) = fields.remove("operationName") {
        body["operationName"] = name;
    }
    if !fields.is_empty() {
        body["variablesJson"] = json!(serde_json::to_string(fields).map_err(|_| invalid_input())?);
    }
    Ok(body)
}

fn field_value(text: &str, typed: bool) -> Result<Value, ProviderError> {
    if !typed {
        return Ok(json!(text));
    }
    match text {
        "true" => Ok(json!(true)),
        "false" => Ok(json!(false)),
        "null" => Ok(Value::Null),
        _ if text.starts_with('@') || ["{owner}", "{repo}", "{branch}"].contains(&text) => Err(
            usage("use explicit values or pipe a JSON body with --input -"),
        ),
        _ => Ok(text
            .parse::<i64>()
            .map_or_else(|_| json!(text), |n| json!(n))),
    }
}

fn insert_field(root: &mut Value, key: &str, value: Option<Value>) -> Result<(), ProviderError> {
    let mut parts = key.split('[');
    let first = parts.next().ok_or_else(invalid_input)?;
    let mut path = vec![first];
    for part in parts {
        path.push(
            part.strip_suffix(']')
                .ok_or_else(|| usage("invalid field path"))?,
        );
    }
    if first.is_empty() || path.len() > 64 || path.iter().any(|p| p.contains(']')) {
        return Err(usage("invalid field path"));
    }
    let mut dest = root;
    for (index, part) in path.iter().enumerate() {
        let next = path.get(index + 1);
        if part.is_empty() {
            let array = dest
                .as_array_mut()
                .ok_or_else(|| usage("expected an array"))?;
            let Some(key) = next else {
                if let Some(item) = value {
                    array.push(item);
                } else {
                    array.clear();
                }
                return Ok(());
            };
            if array
                .last()
                .is_none_or(|v| v.get(*key).is_some_and(|old| !old.is_array()))
            {
                array.push(json!({}));
            }
            dest = array.last_mut().ok_or_else(invalid_input)?;
        } else {
            let map = dest
                .as_object_mut()
                .ok_or_else(|| usage("expected an object"))?;
            let Some(next) = next else {
                if map
                    .insert((*part).into(), value.ok_or_else(invalid_input)?)
                    .is_some()
                {
                    return Err(usage("duplicate field"));
                }
                return Ok(());
            };
            dest = map.entry(*part).or_insert_with(|| {
                if next.is_empty() {
                    json!([])
                } else {
                    json!({})
                }
            });
        }
    }
    Err(invalid_input())
}

fn read_stdin() -> Result<Vec<u8>, ProviderError> {
    let mut bytes = Vec::new();
    provider::stdin()
        .ok_or_else(|| usage("missing stdin"))?
        .take(MAX_BODY as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid_input())?;
    if bytes.len() > MAX_BODY {
        return Err(usage("request exceeds 64 KiB"));
    }
    Ok(bytes)
}

impl Input {
    fn payload(&mut self) -> Result<GraphqlRequest, ProviderError> {
        if self.slurp && !self.paginate {
            return Err(usage("--slurp requires --paginate"));
        }
        if self.stdin_graphql {
            if self.paginate
                || self.stdin_query
                || self.query.is_some()
                || self.operation_name.is_some()
                || self.variables_json.is_some()
            {
                return Err(invalid_input());
            }
            return serde_json::from_slice(&read_stdin()?).map_err(|_| invalid_input());
        }
        let query = match (self.stdin_query, self.query.take()) {
            (true, None) => String::from_utf8(read_stdin()?).map_err(|_| invalid_input())?,
            (false, Some(text)) => text,
            _ => return Err(invalid_input()),
        };
        let variables = match self.variables_json.as_deref() {
            None => Map::new(),
            Some(text) => serde_json::from_str(text).map_err(|_| invalid_input())?,
        };
        Ok(GraphqlRequest {
            query,
            variables,
            operation_name: self.operation_name.take(),
        })
    }
}

fn page_info(data: &Value) -> Option<&Value> {
    match data {
        Value::Object(fields) => fields
            .get("pageInfo")
            .or_else(|| fields.values().find_map(page_info)),
        Value::Array(items) => items.iter().find_map(page_info),
        _ => None,
    }
}

fn pagination_hint() -> ProviderError {
    ProviderError::new(
        "incomplete-results",
        "--paginate needs a query that takes $endCursor: String, passes it as after:, and selects pageInfo { hasNextPage endCursor }",
    )
}

fn next_cursor<'a>(
    data: &'a Value,
    seen: &mut HashSet<String>,
) -> Result<Option<&'a str>, ProviderError> {
    let Some(info) = page_info(data) else {
        return Ok(None);
    };
    let info = info.as_object().ok_or_else(invalid_response)?;
    let more = info.get("hasNextPage").ok_or_else(pagination_hint)?;
    if !more.as_bool().ok_or_else(invalid_response)? {
        return Ok(None);
    }
    let cursor = info.get("endCursor").ok_or_else(pagination_hint)?;
    let cursor = cursor
        .as_str()
        .filter(|c| !c.is_empty())
        .ok_or_else(invalid_response)?;
    if !seen.insert(cursor.to_owned()) {
        return Err(pagination_hint());
    }
    Ok(Some(cursor))
}

impl GraphqlRequest {
    fn request(&self, base: &Base) -> Result<Request, ProviderError> {
        let body = serde_json::to_value(self).map_err(|_| invalid_input())?;
        let request =
            crate::github_json_request(method::POST, crate::url(base, "/graphql")?, &body)?;
        if request.body.len() > MAX_BODY {
            return Err(usage("request exceeds 64 KiB"));
        }
        Ok(request)
    }
}

pub(crate) fn execute(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    out: &mut dyn Write,
) -> Result<(), ProviderError> {
    let mut options: Input = serde_json::from_value(input).map_err(|_| invalid_input())?;
    if options.jq.is_some() && (options.silent || options.slurp) {
        return Err(usage("--jq cannot be used with --silent or --slurp"));
    }
    let filter = options
        .jq
        .as_deref()
        .map(crate::jq::Filter::compile)
        .transpose()?;
    let mut payload = options.payload()?;
    let mut seen = HashSet::new();
    if let Some(Value::String(cursor)) = payload.variables.get("endCursor") {
        seen.insert(cursor.clone());
    }
    let mut array_open = false;
    loop {
        let read = |response: &Response| {
            let envelope: Value = crate::decode(&response.body)?;
            let reported = envelope["errors"].as_array().map_or(&[][..], Vec::as_slice);
            let errors = envelope
                .get("errors")
                .is_some_and(|e| !e.as_array().is_some_and(Vec::is_empty));
            crate::graphql::check_rate_limit(response, reported)?;
            let cursor = if errors {
                None
            } else if !envelope["data"].is_object() {
                return Err(invalid_response());
            } else if options.paginate {
                next_cursor(&envelope["data"], &mut seen)?
            } else {
                None
            };
            let failure = errors.then(|| crate::graphql::reported(reported));
            if let Some(filter) = filter.as_ref().filter(|_| failure.is_none()) {
                filter.apply(
                    &response.body,
                    crate::graphql::mentions_mutation(&payload.query),
                    out,
                )?;
            } else if !options.silent {
                if options.slurp {
                    out.write_all(if array_open { b"," } else { b"[" })
                        .map_err(|_| invalid_response())?;
                    array_open = true;
                }
                out.write_all(&response.body)
                    .map_err(|_| invalid_response())?;
                if !array_open || cursor.is_some() {
                    out.write_all(b"\n").map_err(|_| invalid_response())?;
                }
            }
            if let Some(error) = failure {
                return Err(error);
            }
            if array_open && cursor.is_none() {
                array_open = false;
                out.write_all(b"]\n").map_err(|_| invalid_response())?;
            }
            Ok(cursor.map(str::to_owned))
        };
        let cursor = payload
            .request(base)
            .and_then(|request| crate::graphql::post(&payload.query, request, send, read))
            .map_err(|error| {
                if array_open && let Err(cause) = out.write_all(b"]\n") {
                    return error.with_context(format!("could not close page array: {cause}"));
                }
                error
            })?;
        let Some(cursor) = cursor else { return Ok(()) };
        payload.variables.insert("endCursor".into(), json!(cursor));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::json_response;
    use dekopon_provider_sdk::provider::Failure;

    #[test]
    fn native_slurp_streams_before_the_next_request_and_keeps_the_limit_if_the_pipe_breaks() {
        let base = Base::parse("https://example.invalid/api").unwrap();
        let page = json!({"data":{"pageInfo":{"hasNextPage":true,"endCursor":"next"}}});
        let (mut out, mut reader) = std::os::unix::net::UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let mut calls = 0;
        let error = execute(
            json!({"query":"{ pageInfo { hasNextPage endCursor } }","paginate":true,"slurp":true}),
            &base,
            &mut |request| {
                calls += 1;
                crate::testutil::assert_standard_headers(&request);
                assert_eq!(request.uri, "https://example.invalid/api/graphql");
                assert_eq!(request.method, "POST");
                if calls == 1 {
                    return json_response(200, &page);
                }
                let expected = format!("[{page}\n");
                let mut bytes = vec![0; expected.len()];
                reader.read_exact(&mut bytes).unwrap();
                assert_eq!(bytes, expected.as_bytes());
                reader.shutdown(std::net::Shutdown::Both).unwrap();
                crate::testutil::response_with_headers(429, &[("Retry-After", "9")], &Value::Null)
            },
            &mut out,
        )
        .expect_err("rate limit");
        assert_eq!(calls, 2);
        assert_eq!(Failure::code(&error).status().get(), 75);
        assert!(error.message().starts_with(
            "HTTP 429: GitHub is throttling this login. Wait 9 s before the next request. Every agent on this login shares it. (could not close page array: "
        ), "{error}");
    }

    #[test]
    fn errors_that_are_not_a_list_of_messages_keep_the_fixed_sentence() {
        for errors in [
            Value::Null,
            json!({"message":"not a list"}),
            json!("text"),
            json!([{}]),
        ] {
            let mut calls = 0;
            let error = execute(
                json!({"query":"{ viewer { login } }","silent":true}),
                &crate::GITHUB_API,
                &mut |request| {
                    calls += 1;
                    crate::testutil::assert_standard_headers(&request);
                    assert_eq!(request.uri, "https://api.github.com/graphql");
                    json_response(200, &json!({"data":null,"errors":errors}))
                },
                &mut Vec::new(),
            )
            .expect_err("reported errors fail");
            assert_eq!(calls, 1);
            assert_eq!(error.message(), "GitHub GraphQL reported an error");
            assert_eq!(Failure::code(&error).as_str(), "graphql-error");
        }
    }
}
