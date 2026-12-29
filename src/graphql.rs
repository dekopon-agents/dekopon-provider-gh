use crate::error::ProviderError;
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{HttpError, Request, Response, method};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub(crate) const MAX_ERROR_BYTES: usize = 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryVariables {
    pub owner: String,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
pub struct RepositoryNode {
    pub id: String,
}

#[derive(Deserialize)]
struct RepositoryData {
    repository: RepositoryNode,
}

#[derive(Deserialize)]
pub(crate) struct Envelope {
    pub(crate) data: Option<serde_json::Value>,
    #[serde(default)]
    pub(crate) errors: Vec<serde_json::Value>,
}

pub fn repository_node(
    variables: RepositoryVariables,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<RepositoryNode, ProviderError> {
    crate::validate_login(&variables.owner)?;
    crate::validate_repo(&variables.name)?;
    let data: RepositoryData = execute(
        "query RepositoryNode($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { id } }",
        &variables,
        base,
        send,
        Ok,
    )?;
    let node = data.repository;
    if node.id.is_empty() || node.id.len() > 256 || node.id.chars().any(char::is_control) {
        return Err(crate::invalid_response());
    }
    Ok(node)
}

pub(crate) fn execute<V: Serialize, T: serde::de::DeserializeOwned, R>(
    document: &str,
    variables: &V,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    confirm: impl FnOnce(T) -> Result<R, ProviderError>,
) -> Result<R, ProviderError> {
    request(document, variables, base, send, |envelope| {
        let data =
            serde_json::from_value(envelope.complete()?).map_err(|_| crate::invalid_response())?;
        confirm(data)
    })
}

pub(crate) fn request<V: Serialize, T>(
    document: &str,
    variables: &V,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    read: impl FnOnce(Envelope) -> Result<T, ProviderError>,
) -> Result<T, ProviderError> {
    let body = json!({"query":document,"variables":variables});
    let request = crate::github_json_request(method::POST, crate::url(base, "/graphql")?, &body)?;
    post(document, request, send, |response| {
        read(Envelope::decode(response)?)
    })
}

pub(crate) fn api_base(base: &Base) -> Result<Base, ProviderError> {
    match base.as_str().strip_suffix("/api/v3") {
        Some(prefix) => {
            Base::parse(&format!("{prefix}/api")).map_err(|_| crate::invalid_response())
        }
        None => Ok(base.clone()),
    }
}

pub(crate) fn post<T>(
    document: &str,
    request: Request,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    read: impl FnOnce(&Response) -> Result<T, ProviderError>,
) -> Result<T, ProviderError> {
    let access = if mentions_mutation(document) {
        crate::Access::Write
    } else {
        crate::Access::Read
    };
    let response = send(request).map_err(|error| {
        if access == crate::Access::Write {
            crate::write_failed(error.code)
        } else {
            crate::http_failed(error.code)
        }
    })?;
    if response.status != 200 {
        return Err(crate::status_error(&response, access, None));
    }
    access.reply(|| read(&response))
}

pub(crate) fn mentions_mutation(document: &str) -> bool {
    document
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| word == "mutation")
}

pub(crate) fn line(from: &serde_json::Value, key: &str, max: usize) -> Option<String> {
    let text = from.get(key)?.as_str()?;
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = crate::actions::clean(&words, max).replace('\n', " ");
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

pub(crate) fn reported(errors: &[serde_json::Value]) -> ProviderError {
    let line = |key: &str, max| line(errors.first()?, key, max);
    let mut message = match (line("type", 64), line("message", MAX_ERROR_BYTES)) {
        (Some(kind), Some(text)) => format!("GitHub GraphQL: {kind}: {text}"),
        (None, Some(text)) => format!("GitHub GraphQL: {text}"),
        (_, None) => {
            return ProviderError::new("graphql-error", "GitHub GraphQL reported an error");
        }
    };
    if errors.len() > 1 {
        message.push_str(&format!(" ({} more)", errors.len() - 1));
    }
    ProviderError::new("graphql-error", message)
}

pub(crate) fn check_rate_limit(
    response: &Response,
    errors: &[serde_json::Value],
) -> Result<(), ProviderError> {
    if errors
        .iter()
        .any(|error| matches!(error["type"].as_str(), Some("RATE_LIMIT" | "RATE_LIMITED")))
    {
        return Err(crate::rate_limited(response));
    }
    Ok(())
}

impl Envelope {
    pub(crate) fn decode(response: &Response) -> Result<Self, ProviderError> {
        let envelope: Self = crate::decode(&response.body)?;
        check_rate_limit(response, &envelope.errors)?;
        Ok(envelope)
    }

    pub(crate) fn complete(self) -> Result<serde_json::Value, ProviderError> {
        if !self.errors.is_empty() {
            return Err(reported(&self.errors));
        }
        self.data.ok_or_else(crate::invalid_response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dekopon_provider_sdk::provider::Failure;

    #[test]
    fn native_graphql_errors_have_a_typed_code_even_with_partial_data() {
        for data in [
            serde_json::Value::Null,
            json!({"repository":null}),
            json!({"repository":{"id":"R_fixed"}}),
        ] {
            let mut requests = Vec::new();
            let error = repository_node(
                RepositoryVariables {
                    owner: "octo".into(),
                    name: "hello".into(),
                },
                &crate::GITHUB_API,
                &mut |request| {
                    requests.push(request);
                    Ok(Response {
                        status: 200,
                        headers: vec![],
                        body: json!({"data":data,"errors":[{"message":"partial failure"}]})
                            .to_string()
                            .into_bytes(),
                    })
                },
            )
            .err()
            .expect("GraphQL error");
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].method, "POST");
            assert_eq!(requests[0].uri, "https://api.github.com/graphql");
            assert!(
                !requests[0]
                    .headers
                    .iter()
                    .any(|header| header.name.eq_ignore_ascii_case("authorization"))
            );
            assert_eq!(Failure::code(&error).as_str(), "graphql-error");
            assert_eq!(error.message(), "GitHub GraphQL: partial failure");
        }
    }

    #[test]
    fn the_first_error_becomes_one_bounded_line_that_counts_the_rest() {
        let missing = json!({"type":"NOT_FOUND","path":["repository"],"message":"Could not resolve to a Repository with the name 'example/none'."});
        let long = format!("first\nsecond\u{1b}[31m{}", "x".repeat(10 * 1024));
        for (errors, expected) in [
            (
                json!([missing, {"message":"second"}, {"type":"FORBIDDEN"}]),
                "GitHub GraphQL: NOT_FOUND: Could not resolve to a Repository with the name 'example/none'. (2 more)".to_owned(),
            ),
            (
                json!([{"message":"Field 'nme' doesn't exist on type 'Repository'"}]),
                "GitHub GraphQL: Field 'nme' doesn't exist on type 'Repository'".to_owned(),
            ),
            (
                json!([{"type":"NOT\u{7}_FOUND\n","message":"gone"}]),
                "GitHub GraphQL: NOT_FOUND: gone".to_owned(),
            ),
            (
                json!([{"message":long}, {}]),
                format!(
                    "GitHub GraphQL: first second[31m{} [dekopon: truncated to 1024 bytes of 10256] (1 more)",
                    "x".repeat(1024 - "first second[31m".len())
                ),
            ),
            (
                json!([{"path":["repository"]}]),
                "GitHub GraphQL reported an error".to_owned(),
            ),
            (
                json!([{"type":"NOT_FOUND","message":" \n\u{1b}"}, missing]),
                "GitHub GraphQL reported an error".to_owned(),
            ),
            (json!(["text"]), "GitHub GraphQL reported an error".to_owned()),
        ] {
            let error = reported(errors.as_array().expect("list"));
            assert_eq!(error.message(), expected);
            assert_eq!(Failure::code(&error).as_str(), "graphql-error");
            assert_eq!(Failure::code(&error).status().get(), 3);
        }
    }

    #[test]
    fn a_document_counts_as_a_write_wherever_the_word_mutation_stands() {
        for (document, write) in [
            ("mutation{ a }", true),
            (
                "# note\nfragment F on User { id } query Q { a } mutation M { b }",
                true,
            ),
            ("{ viewer { login } }", false),
            ("{ __schema { mutationType { name } } }", false),
        ] {
            assert_eq!(mentions_mutation(document), write, "{document}");
        }
    }
}
