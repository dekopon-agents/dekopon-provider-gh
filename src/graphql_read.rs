use std::collections::HashSet;
use std::io::Read;

use apollo_parser::{Parser, cst::Definition};
use clap::ArgMatches;
use dekopon_provider_sdk::provider::{self, endpoint::Base, method};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{HttpError, ProviderError, Request, Response, invalid_input};

const MAX_BODY: usize = 64 * 1024;
pub(crate) const DESCRIPTION: &str = "Read-only GraphQL across the bound credential's visibility. Bypasses per-feature read grants. Org/repo scope is ungoverned pending IDEA-0254.";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GraphqlRequest {
    query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_name: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    variables: Map<String, Value>,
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
            "_stdinGraphql":{"type":"boolean","const":true,"description":"Read a piped GitHub GraphQL JSON body for --input -."}
        }),
        &[],
    );
    schema["oneOf"] =
        json!([{"required":["query"]},{"required":["_stdinGraphql"],"maxProperties":1}]);
    schema
}

pub(crate) fn cli(matches: &ArgMatches, piped: bool) -> Result<Value, ProviderError> {
    if let Some(file) = matches.get_one::<String>("input") {
        if file == "-" && piped {
            return Ok(json!({"_stdinGraphql":true}));
        }
        return Err(usage("--input requires a JSON body piped to --input -"));
    }
    let mut fields = Map::new();
    for kind in ["raw-field", "field"] {
        for field in matches.get_many::<String>(kind).into_iter().flatten() {
            let (name, text) = field
                .split_once('=')
                .ok_or_else(|| usage("expected KEY=VALUE"))?;
            if !is_name(name) {
                return Err(usage("use --input - for structured variables"));
            }
            let value = if kind == "field" {
                match text {
                    "true" => json!(true),
                    "false" => json!(false),
                    "null" => Value::Null,
                    _ if text.starts_with('@')
                        || ["{owner}", "{repo}", "{branch}"].contains(&text) =>
                    {
                        return Err(usage("file and repository expansion are unavailable"));
                    }
                    _ => text
                        .parse::<i64>()
                        .map_or_else(|_| json!(text), |n| json!(n)),
                }
            } else {
                json!(text)
            };
            if fields.insert(name.to_owned(), value).is_some() {
                return Err(usage("duplicate field"));
            }
        }
    }
    let mut body = json!({"query":fields.remove("query").ok_or_else(|| usage("supply -f query=DOCUMENT or --input -"))?});
    if let Some(name) = fields.remove("operationName") {
        body["operationName"] = name;
    }
    if !fields.is_empty() {
        body["variablesJson"] = json!(Value::Object(fields).to_string());
    }
    Ok(body)
}

fn is_name(value: &str) -> bool {
    let mut name = value.bytes();
    name.next()
        .is_some_and(|b| b == b'_' || b.is_ascii_alphabetic())
        && name.all(|b| b == b'_' || b.is_ascii_alphanumeric())
}

impl GraphqlRequest {
    fn require_query(&self) -> Result<(), ProviderError> {
        let tree = Parser::new(&self.query).recursion_limit(64).parse();
        if tree.errors().next().is_some() {
            return Err(usage("invalid GraphQL document or nesting limit exceeded"));
        }
        let mut names = HashSet::new();
        let mut selected = None;
        for definition in tree.document().definitions() {
            let op = match definition {
                Definition::OperationDefinition(op) => op,
                Definition::FragmentDefinition(_) => continue,
                _ => return Err(usage("expected an executable GraphQL document")),
            };
            let name = op.name().map(|name| name.text().to_string());
            if !names.insert(name.clone()) {
                return Err(usage("duplicate GraphQL operation name"));
            }
            if self.operation_name.is_none() || self.operation_name == name {
                selected = Some(op);
            }
        }
        if names.len() > 1 && (self.operation_name.is_none() || names.contains(&None)) {
            return Err(usage(
                "multiple operations require distinct names and operationName",
            ));
        }
        let op = selected.ok_or_else(|| usage("no matching GraphQL operation"))?;
        if op
            .operation_type()
            .is_some_and(|ty| ty.query_token().is_none())
        {
            return Err(usage("this grant allows only GraphQL query operations"));
        }
        Ok(())
    }
}

pub(crate) fn run(
    mut input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    let payload: GraphqlRequest = if input == json!({"_stdinGraphql":true}) {
        let mut bytes = Vec::new();
        provider::stdin()
            .ok_or_else(|| usage("missing piped JSON body"))?
            .take(MAX_BODY as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid_input())?;
        if bytes.len() > MAX_BODY {
            return Err(usage("request exceeds 64 KiB"));
        }
        serde_json::from_slice(&bytes).map_err(|_| invalid_input())?
    } else {
        let fields = input.as_object_mut().ok_or_else(invalid_input)?;
        if fields.contains_key("variables") {
            return Err(invalid_input());
        }
        if let Some(encoded) = fields.remove("variablesJson") {
            let text = encoded
                .as_str()
                .filter(|s| s.len() <= MAX_BODY)
                .ok_or_else(invalid_input)?;
            fields.insert(
                "variables".into(),
                serde_json::from_str(text).map_err(|_| invalid_input())?,
            );
        }
        serde_json::from_value(input).map_err(|_| invalid_input())?
    };
    let request = crate::github_json_request(
        method::POST,
        crate::url(base, "/graphql")?,
        &serde_json::to_value(&payload).map_err(|_| invalid_input())?,
    )?;
    if request.body.len() > MAX_BODY {
        return Err(usage("request exceeds 64 KiB"));
    }
    payload.require_query()?;
    let response = send(request).map_err(|_| crate::http_failed())?;
    if response.status != 200 {
        return Err(crate::status_error(&response));
    }
    let envelope: Value = crate::decode(&response.body)?;
    serde_json::from_value::<crate::graphql::Envelope>(envelope.clone())
        .map_err(|_| crate::invalid_response())?
        .complete()?;
    Ok(envelope)
}
