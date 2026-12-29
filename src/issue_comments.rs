use crate::error::ProviderError;
use crate::{invalid_input, invalid_response};
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{HttpError, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Input {
    owner: String,
    repo: String,
    number: u32,
    body: Option<String>,
}

#[derive(Serialize)]
struct Lookup<'a> {
    owner: &'a str,
    name: &'a str,
    number: u32,
    before: Option<String>,
}

#[derive(Serialize)]
struct Edit<'a> {
    id: &'a str,
    body: &'a str,
}
#[derive(Serialize)]
struct Delete<'a> {
    id: &'a str,
}

#[derive(Deserialize)]
struct Author {
    login: String,
}
#[derive(Deserialize)]
struct Comment {
    id: String,
    author: Option<Author>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_previous_page: bool,
    start_cursor: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comments {
    nodes: Vec<Comment>,
    page_info: PageInfo,
}
#[derive(Deserialize)]
struct Subject {
    id: String,
    comments: Comments,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    issue_or_pull_request: Subject,
}
#[derive(Deserialize)]
struct Data {
    viewer: Author,
    repository: Repository,
}

const LOOKUP: &str = "query LastIssueComment($owner: String!, $name: String!, $number: Int!, $before: String) { viewer { login } repository(owner: $owner, name: $name) { issueOrPullRequest(number: $number) { ... on Issue { id comments(last: 100, before: $before) { nodes { id author { login } } pageInfo { hasPreviousPage startCursor } } } ... on PullRequest { id comments(last: 100, before: $before) { nodes { id author { login } } pageInfo { hasPreviousPage startCursor } } } } } }";
const EDIT: &str = "mutation EditIssueComment($id: ID!, $body: String!) { updateIssueComment(input: {id: $id, body: $body}) { issueComment { id url } } }";
const DELETE: &str = "mutation DeleteIssueComment($id: ID!) { deleteIssueComment(input: {id: $id}) { clientMutationId } }";
const CREATE: &str = "mutation CreateIssueComment($id: ID!, $body: String!) { addComment(input: {subjectId: $id, body: $body}) { commentEdge { node { id url } } } }";

#[derive(Clone, Copy)]
enum Action {
    Edit,
    Delete,
    EditOrCreate,
}

pub(crate) fn edit(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    run(Action::Edit, input, base, send)
}
pub(crate) fn delete(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    run(Action::Delete, input, base, send)
}
pub(crate) fn edit_or_create(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    run(Action::EditOrCreate, input, base, send)
}

fn node_id(value: &str) -> Result<(), ProviderError> {
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(invalid_response());
    }
    Ok(())
}

fn run(
    action: Action,
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    match action {
        Action::Delete => {
            if input.get("body").is_some() {
                return Err(invalid_input());
            }
        }
        Action::Edit | Action::EditOrCreate => {}
    }
    let input: Input = serde_json::from_value(input).map_err(|_| invalid_input())?;
    crate::validate_login(&input.owner)?;
    crate::validate_repo(&input.repo)?;
    crate::validate_number(input.number)?;
    match action {
        Action::Delete => {
            if input.body.is_some() {
                return Err(invalid_input());
            }
        }
        Action::Edit | Action::EditOrCreate => {
            crate::validate_body(input.body.as_deref().ok_or_else(invalid_input)?)?
        }
    }
    let mut lookup = Lookup {
        owner: &input.owner,
        name: &input.repo,
        number: input.number,
        before: None,
    };
    let mut cursors = std::collections::HashSet::new();
    for _ in 0..10 {
        let data: Data = crate::graphql::execute(LOOKUP, &lookup, base, send, Ok)?;
        if data.viewer.login.is_empty()
            || data.viewer.login.len() > 64
            || data.viewer.login.chars().any(char::is_control)
        {
            return Err(invalid_response());
        }
        let subject = data.repository.issue_or_pull_request;
        node_id(&subject.id)?;
        if subject.comments.nodes.len() > 100 {
            return Err(invalid_response());
        }
        let viewer = data.viewer.login.as_str();
        let app = viewer.strip_suffix("[bot]").unwrap_or(viewer);
        let comment = subject.comments.nodes.into_iter().rev().find(|comment| {
            comment.author.as_ref().is_some_and(|author| {
                author.login.eq_ignore_ascii_case(viewer) || author.login.eq_ignore_ascii_case(app)
            })
        });
        if let Some(comment) = comment {
            node_id(&comment.id)?;
            return match action {
                Action::Delete => crate::graphql::execute(
                    DELETE,
                    &Delete { id: &comment.id },
                    base,
                    send,
                    |result: Value| {
                        if !result["deleteIssueComment"].is_object() {
                            return Err(invalid_response());
                        }
                        Ok(
                            json!({"commentId":comment.id,"issueNumber":input.number,"deleted":true}),
                        )
                    },
                ),
                Action::Edit | Action::EditOrCreate => crate::graphql::execute(
                    EDIT,
                    &Edit {
                        id: &comment.id,
                        body: input.body.as_deref().ok_or_else(invalid_input)?,
                    },
                    base,
                    send,
                    |result: Value| {
                        let node = &result["updateIssueComment"]["issueComment"];
                        if node["id"] != comment.id {
                            return Err(invalid_response());
                        }
                        let mut receipt = json!({"commentId":comment.id,"issueNumber":input.number,"url":node["url"]});
                        if let Action::EditOrCreate = action {
                            receipt["action"] = json!("edited");
                        }
                        Ok(receipt)
                    },
                ),
            };
        }
        if !subject.comments.page_info.has_previous_page {
            return match action {
                Action::Edit | Action::Delete => Err(ProviderError::new(
                    "not-found",
                    "no comment by the current user was found",
                )),
                Action::EditOrCreate => crate::graphql::execute(
                    CREATE,
                    &Edit {
                        id: &subject.id,
                        body: input.body.as_deref().ok_or_else(invalid_input)?,
                    },
                    base,
                    send,
                    |result: Value| {
                        let node = &result["addComment"]["commentEdge"]["node"];
                        node_id(node["id"].as_str().ok_or_else(invalid_response)?)?;
                        Ok(
                            json!({"commentId":node["id"],"issueNumber":input.number,"url":node["url"],"action":"created"}),
                        )
                    },
                ),
            };
        }
        let cursor = subject
            .comments
            .page_info
            .start_cursor
            .ok_or_else(invalid_response)?;
        node_id(&cursor)?;
        if !cursors.insert(cursor.clone()) {
            return Err(invalid_response());
        }
        lookup.before = Some(cursor);
    }
    Err(ProviderError::new(
        "request-ceiling",
        "comment lookup exceeded ten requests",
    ))
}

#[cfg(test)]
mod tests {
    use crate::testutil::{json_response, scripted, step};
    use dekopon_provider_sdk::provider::Request;
    use serde_json::{Value, json};

    fn graphql(request: &Request) -> Value {
        assert_eq!(request.method, "POST");
        assert_eq!(request.uri, "https://api.github.com/graphql");
        serde_json::from_slice(&request.body).expect("graphql body")
    }

    fn lookup(authors: &[(&str, &str)]) -> Value {
        let nodes: Vec<Value> = authors
            .iter()
            .map(|(id, login)| json!({"id": id, "author": {"login": login}}))
            .collect();
        json!({"data": {"viewer": {"login": "ville[bot]"}, "repository": {"issueOrPullRequest": {
            "id": "I_subject",
            "comments": {"nodes": nodes, "pageInfo": {"hasPreviousPage": false, "startCursor": null}}
        }}}})
    }

    fn expect_lookup(request: &Request) {
        let body = graphql(request);
        assert!(
            body["query"]
                .as_str()
                .expect("query")
                .starts_with("query LastIssueComment(")
        );
        assert_eq!(
            body["variables"],
            json!({"owner":"octo","name":"hello","number":7,"before":null})
        );
    }

    #[test]
    fn an_app_viewer_edits_its_own_last_comment_instead_of_creating() {
        let output = crate::invoke_with(
            &crate::ids::ISSUE_COMMENT_EDIT_OR_CREATE.parse().expect("capability"),
            json!({"owner":"octo","repo":"hello","number":7,"body":"status: green"}),
            scripted(vec![
                step(expect_lookup, json_response(200, &lookup(&[("A", "ville"), ("B", "someone")]))),
                step(
                    |request| {
                        let body = graphql(request);
                        assert!(body["query"].as_str().expect("query").starts_with("mutation EditIssueComment("));
                        assert_eq!(body["variables"], json!({"id":"A","body":"status: green"}));
                    },
                    json_response(200, &json!({"data": {"updateIssueComment": {"issueComment": {"id": "A", "url": "https://github.com/octo/hello/issues/7#issuecomment-1"}}}})),
                ),
            ]),
        )
        .expect("edits the app's comment");
        assert_eq!(output["commentId"], "A");
    }

    #[test]
    fn an_app_viewer_never_edits_another_authors_comment() {
        let output = crate::invoke_with(
            &crate::ids::ISSUE_COMMENT_EDIT_OR_CREATE.parse().expect("capability"),
            json!({"owner":"octo","repo":"hello","number":7,"body":"status: green"}),
            scripted(vec![
                step(expect_lookup, json_response(200, &lookup(&[("A", "someone"), ("B", "ville-fan")]))),
                step(
                    |request| {
                        let body = graphql(request);
                        assert!(body["query"].as_str().expect("query").starts_with("mutation CreateIssueComment("));
                        assert_eq!(body["variables"], json!({"id":"I_subject","body":"status: green"}));
                    },
                    json_response(200, &json!({"data": {"addComment": {"commentEdge": {"node": {"id": "C", "url": "https://github.com/octo/hello/issues/7#issuecomment-3"}}}}})),
                ),
            ]),
        )
        .expect("creates a new comment");
        assert_eq!(output["commentId"], "C");
    }

    #[test]
    fn delete_last_deletes_the_apps_own_comment() {
        let output = crate::invoke_with(
            &crate::ids::ISSUE_COMMENT_DELETE
                .parse()
                .expect("capability"),
            json!({"owner":"octo","repo":"hello","number":7}),
            scripted(vec![
                step(
                    expect_lookup,
                    json_response(200, &lookup(&[("A", "ville"), ("B", "someone")])),
                ),
                step(
                    |request| {
                        let body = graphql(request);
                        assert!(
                            body["query"]
                                .as_str()
                                .expect("query")
                                .starts_with("mutation DeleteIssueComment(")
                        );
                        assert_eq!(body["variables"], json!({"id":"A"}));
                    },
                    json_response(
                        200,
                        &json!({"data": {"deleteIssueComment": {"clientMutationId": null}}}),
                    ),
                ),
            ]),
        )
        .expect("deletes the app's comment");
        assert_eq!(
            output,
            json!({"commentId":"A","issueNumber":7,"deleted":true})
        );
    }
}
