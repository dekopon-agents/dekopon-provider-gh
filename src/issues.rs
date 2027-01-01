use crate::error::ProviderError;
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{HttpError, Request, Response, method};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    ACCEPT_JSON, MAX_LABELS, MAX_LIST_ITEMS, MAX_PR_BODY_OUT_BYTES, MAX_TITLE_OUT_BYTES, RawUser,
    bounded_optional, decode, github_json_request, has_next_link, invalid_input, invalid_response,
    login_out, marked_optional, marked_text, percent_encode, send_get, status_error, timestamp,
    truncate_text, url, validate_body, validate_login, validate_number, validate_page,
    validate_repo,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ReadInput {
    owner: String,
    repo: String,
    number: u32,
    #[serde(default, rename = "_cli")]
    cli: Option<String>,
    #[serde(default)]
    comments: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListInput {
    owner: String,
    repo: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    per_page: Option<u32>,
    #[serde(default, rename = "_cli")]
    cli: Option<String>,
    #[serde(default, rename = "_cliLimit")]
    cli_limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateInput {
    owner: String,
    repo: String,
    title: String,
    body: String,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    assignees: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CommentInput {
    owner: String,
    repo: String,
    number: u32,
    body: String,
}

#[derive(Debug, Deserialize)]
struct RawLabel {
    name: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawIssue {
    number: u32,
    title: String,
    state: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    user: Option<RawUser>,
    #[serde(default)]
    labels: Vec<RawLabel>,
    #[serde(default)]
    comments: Option<u64>,
    #[serde(default)]
    pull_request: Option<Value>,
    created_at: String,
    updated_at: String,
}

#[derive(Debug, Deserialize)]
struct RawComment {
    id: u64,
    #[serde(default)]
    user: Option<RawUser>,
    created_at: String,
}

fn validate_state(state: Option<&str>) -> Result<&'static str, ProviderError> {
    match state {
        None | Some("open") => Ok("open"),
        Some("closed") => Ok("closed"),
        Some("all") => Ok("all"),
        Some(_) => Err(invalid_input()),
    }
}

pub(crate) fn read(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let input = serde_json::from_value::<ReadInput>(input).map_err(|_| invalid_input())?;
    let fields = input.cli.as_deref();
    if input.comments {
        crate::pulls::validate_comments(fields.unwrap_or(""))?;
    }
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    validate_number(input.number)?;

    let uri = url(
        base,
        &format!(
            "/repos/{}/{}/issues/{}",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
            input.number,
        ),
    )?;
    let response = send_get(send, uri, ACCEPT_JSON)?;
    let raw = decode::<Value>(&response.body)?;
    let issue = serde_json::from_value::<RawIssue>(raw.clone()).map_err(|_| invalid_response())?;
    if issue.number != input.number {
        return Err(invalid_response());
    }
    if input.comments || fields.is_some() {
        let mut report =
            crate::Report::bounded_row(cli_issue(&issue, &raw, fields.unwrap_or(""))?, fields);
        if fields == Some("") && issue.pull_request.is_some() {
            report.value["isDraft"] = raw["draft"].clone();
        }
        if input.comments || fields.is_some_and(|s| s.split(',').any(|field| field == "comments")) {
            let path = format!(
                "/repos/{}/{}/issues/{}/comments?per_page=100",
                percent_encode(&input.owner),
                percent_encode(&input.repo),
                input.number
            );
            crate::view_comments(send, base, &path, &mut report)?;
        }
        return Ok(report);
    }

    let (title, _) = truncate_text(&issue.title, MAX_TITLE_OUT_BYTES);
    let (body, body_truncated) = bounded_optional(issue.body.as_deref(), MAX_PR_BODY_OUT_BYTES);
    let labels = issue
        .labels
        .iter()
        .take(MAX_LABELS)
        .map(|label| truncate_text(&label.name, MAX_TITLE_OUT_BYTES).0)
        .collect::<Vec<_>>();
    let mut report = crate::Report::from(json!({
        "number": issue.number,
        "title": title,
        "state": issue.state,
        "author": login_out(issue.user.as_ref()),
        "body": body,
        "bodyTruncated": body_truncated,
        "labels": labels,
        "comments": issue.comments,
        "isPullRequest": issue.pull_request.is_some(),
        "createdAt": timestamp(&issue.created_at)?,
        "updatedAt": timestamp(&issue.updated_at)?,
    }));
    report.shown("labels", labels.len(), issue.labels.len());
    Ok(report)
}

pub(crate) fn is_merged(raw: &Value) -> bool {
    !raw["pull_request"]["merged_at"].is_null()
}

pub(crate) fn cli_issue(
    issue: &RawIssue,
    raw: &Value,
    fields: &str,
) -> Result<Value, ProviderError> {
    let title = marked_text(&issue.title, MAX_TITLE_OUT_BYTES);
    let body = marked_optional(issue.body.as_deref(), MAX_PR_BODY_OUT_BYTES);
    let state = if is_merged(raw) {
        "MERGED"
    } else if issue.state == "closed" {
        "CLOSED"
    } else {
        "OPEN"
    };
    Ok(json!({
        "number": issue.number, "title": title, "body": body,
        "state": state,
        "author": crate::pr_view::rest_author(&raw["user"], fields),
        "assignees": raw["assignees"].as_array().map(|users| users.iter()
            .filter_map(|user| user["login"].as_str().map(|login| json!({"login": login})))
            .collect::<Vec<_>>()).unwrap_or_default(),
        "labels": crate::pr_view::rest_labels(&raw["labels"], fields),
        "closedAt": raw["closed_at"], "createdAt": timestamp(&issue.created_at)?,
        "updatedAt": timestamp(&issue.updated_at)?, "url": raw["html_url"],
    }))
}

pub(crate) fn list(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let mut input = input;
    crate::qualifiers::remove_nulls("issue list", &mut input);
    if crate::qualifiers::has_values("issue list", &input) {
        return crate::list_filters::run("issue list", input, base, send);
    }
    let input = serde_json::from_value::<ListInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    let state = validate_state(input.state.as_deref())?;
    if let Some(fields) = input.cli.as_deref() {
        if input.page.is_some() || input.per_page.is_some() {
            return Err(invalid_input());
        }
        let path = format!(
            "/repos/{}/{}/issues?state={state}",
            percent_encode(&input.owner),
            percent_encode(&input.repo)
        );
        let items = crate::collect_pages(
            send,
            base,
            &path,
            input.cli_limit.unwrap_or(30),
            crate::Projection::MayDropRows,
            |raw| raw["pull_request"].is_null(),
            |raw| {
                let issue = serde_json::from_value::<RawIssue>(raw.clone())
                    .map_err(|_| invalid_response())?;
                cli_issue(&issue, &raw, fields)
            },
        )?;
        return Ok(items.repository(
            crate::RepositoryList::Issues,
            &input.owner,
            &input.repo,
            crate::RepositoryOutput::Cli(fields),
        ));
    }
    if input.cli_limit.is_some() {
        return Err(invalid_input());
    }
    let (page, per_page) = validate_page(input.page, input.per_page)?;
    let per_page = per_page.unwrap_or(20);

    let uri = url(
        base,
        &format!(
            "/repos/{}/{}/issues?state={state}&page={page}&per_page={per_page}",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
        ),
    )?;
    let response = send_get(send, uri, ACCEPT_JSON)?;
    let has_more = has_next_link(&response);
    let issues = decode::<Vec<Value>>(&response.body)?;

    let items = issues
        .into_iter()
        .take(MAX_LIST_ITEMS)
        .map(|raw| {
            let issue =
                serde_json::from_value::<RawIssue>(raw.clone()).map_err(|_| invalid_response())?;
            let (title, _) = truncate_text(&issue.title, MAX_TITLE_OUT_BYTES);
            Ok(json!({
                "number": issue.number,
                "title": title,
                "state": issue.state,
                "author": login_out(issue.user.as_ref()),
                "comments": issue.comments,
                "isPullRequest": issue.pull_request.is_some(),
                "createdAt": timestamp(&issue.created_at)?.to_owned(),
                "updatedAt": timestamp(&issue.updated_at)?.to_owned(),
            }))
        })
        .collect::<Result<Vec<_>, ProviderError>>()?;

    Ok(crate::Pages {
        rows: items,
        more: crate::Projection::KeepsEveryRow.remaining(false, has_more, None),
    }
    .repository(
        crate::RepositoryList::Issues,
        &input.owner,
        &input.repo,
        crate::RepositoryOutput::Direct {
            page,
            next: has_more,
        },
    ))
}

fn post<T>(
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    uri: String,
    body: &Value,
    confirm: impl FnOnce(&[u8]) -> Result<T, ProviderError>,
) -> Result<T, ProviderError> {
    let response = send(github_json_request(method::POST, uri, body)?)
        .map_err(|error| crate::write_failed(error.code))?;
    if response.status != 201 {
        return Err(status_error(&response, crate::Access::Write, None));
    }
    crate::Access::Write.reply(|| confirm(&response.body))
}

pub(crate) fn create(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let input: CreateInput = serde_json::from_value(input)
        .map_err(|error| ProviderError::new("invalid-input", format!("invalid issue: {error}")))?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    if input.title.trim().is_empty() || input.title.len() > crate::MAX_BODY_IN_BYTES {
        return Err(ProviderError::new(
            "invalid-input",
            format!(
                "supply a nonblank --title of up to {} bytes",
                crate::MAX_BODY_IN_BYTES
            ),
        ));
    }
    if input.body.trim().is_empty() {
        return Err(ProviderError::new(
            "invalid-input",
            "supply nonempty text with --body or --body-file -",
        ));
    }
    crate::validate_body_size(&input.body)?;
    let mut body = json!({"title": input.title, "body": input.body});
    if !input.labels.is_empty() {
        crate::labels::validate_names(&input.labels)?;
        body["labels"] = json!(input.labels);
    }
    if !input.assignees.is_empty() {
        if input.assignees.len() > MAX_LIST_ITEMS {
            return Err(ProviderError::new(
                "invalid-input",
                format!("supply at most {MAX_LIST_ITEMS} assignees"),
            ));
        }
        for login in &input.assignees {
            validate_login(login)
                .map_err(|error| error.with_context(format!("invalid --assignee {login:?}")))?;
        }
        body["assignees"] = json!(input.assignees);
    }
    let repo = format!(
        "{}/{}",
        percent_encode(&input.owner),
        percent_encode(&input.repo)
    );
    let uri = url(base, &format!("/repos/{repo}/issues"))?;
    post(send, uri, &body, |bytes| {
        let issue = decode::<Value>(bytes)?;
        let link = issue["html_url"].as_str().filter(|url| {
            url.starts_with("https://") && !url.chars().any(|c| c.is_whitespace() || c.is_control())
        }).ok_or_else(invalid_response)?;
        let mut report = crate::Report::from(json!({"url":link}));
        for (requested, field, key, kind) in [
            (input.labels, "labels", "name", "label"),
            (input.assignees, "assignees", "login", "assignee"),
        ] {
            let present = issue[field].as_array().into_iter().flatten()
                .filter_map(|item| item[key].as_str().map(str::to_lowercase))
                .collect::<std::collections::BTreeSet<_>>();
            for name in requested {
                if !present.contains(&name.to_lowercase()) {
                    report.add(&format!("GitHub omitted {kind} {name:?}"));
                }
            }
        }
        Ok(report)
    })
    .map_err(|error| {
        if error.outcome_unknown() {
            error.with_context(format!("the issue may already exist. Check gh issue list -R {repo} --state all before trying again"))
        } else {
            error
        }
    })
}

pub(crate) fn comment(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    let input = serde_json::from_value::<CommentInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    validate_number(input.number)?;
    validate_body(&input.body)?;

    let uri = url(
        base,
        &format!(
            "/repos/{}/{}/issues/{}/comments",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
            input.number,
        ),
    )?;
    let body = json!({"body": &input.body});
    post(send, uri, &body, |bytes| {
        let comment = decode::<RawComment>(bytes)?;
        if comment.id == 0 {
            return Err(invalid_response());
        }
        Ok(json!({
            "commentId": comment.id,
            "issueNumber": input.number,
            "author": login_out(comment.user.as_ref()),
            "createdAt": timestamp(&comment.created_at)?,
        }))
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::invoke_with;
    use crate::testutil::{capability, json_response, scripted, step};

    fn issue(number: u32, pull: bool) -> Value {
        let mut value = json!({
            "number": number,
            "title": "Something is broken",
            "state": "open",
            "body": "details",
            "user": {"login": "reporter"},
            "labels": [{"name": "bug"}, {"name": "p1"}],
            "comments": 3,
            "created_at": "2026-08-01T00:00:00Z",
            "updated_at": "2026-08-02T00:00:00Z",
        });
        if pull {
            value["pull_request"] = json!({"url": "https://api.github.com/..."});
        }
        value
    }

    #[test]
    fn native_issue_view_comments_keep_the_first_page_and_propagate_refusals() {
        for (status, next) in [(200, false), (200, true), (500, false)] {
            let mut calls = 0;
            let result = invoke_with(
                &capability("gh.issue.read"),
                json!({"owner":"octo","repo":"hello","number":5,"comments":true}),
                |request| {
                    calls += 1;
                    crate::testutil::assert_standard_headers(&request);
                    if calls == 1 {
                        assert_eq!(
                            request.uri,
                            "https://api.github.com/repos/octo/hello/issues/5"
                        );
                        return json_response(200, &issue(5, false));
                    }
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/issues/5/comments?per_page=100"
                    );
                    let link = if next {
                        "<next>; rel=\"next\""
                    } else {
                        "<first>; rel=\"first\""
                    };
                    let row = json!({"user":{"login":"dev"},"body":"done","created_at":"2026-01-03T00:00:00Z"});
                    crate::testutil::response_with_headers(
                        status,
                        &[("link", link)],
                        &json!(vec![row; 100]),
                    )
                },
            );
            assert_eq!(calls, 2);
            if status == 200 {
                let output = result.unwrap();
                assert_eq!(output["comments"][99]["author"]["login"], "dev");
                assert_eq!(
                    output.get("note").and_then(Value::as_str),
                    next.then_some("showing the first 100 comments; there are more")
                );
            } else {
                assert_eq!(result.unwrap_err().code(), "unexpected-status");
            }
        }
    }

    #[test]
    fn read_projects_labels_and_the_pull_flag() {
        let output = invoke_with(
            &capability("gh.issue.read"),
            json!({"owner": "octo", "repo": "hello", "number": 5}),
            scripted(vec![step(
                |request| {
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/issues/5"
                    );
                },
                json_response(200, &issue(5, false)),
            )]),
        )
        .expect("issue read succeeds");

        assert_eq!(output["number"], 5);
        assert_eq!(output["labels"], json!(["bug", "p1"]));
        assert_eq!(output["isPullRequest"], false);
        assert_eq!(output["author"], "reporter");
    }

    #[test]
    fn native_cli_issue_list_excludes_pull_requests_and_succeeds_on_short_exhaustion() {
        let result = invoke_with(&capability("gh.issue.list"),
            json!({"owner":"octo","repo":"hello","_cli":"number","_cliLimit":100}),
            scripted(vec![step(|request| assert_eq!(request.uri,
                "https://api.github.com/repos/octo/hello/issues?state=open&page=1&per_page=100"),
                json_response(200, &json!([issue(1,true), issue(2,false)])))]))
            .expect("genuine exhaustion is success");
        assert_eq!(result["issues"].as_array().expect("issues").len(), 1);
        assert_eq!(result["issues"][0]["number"], 2);
    }

    #[test]
    fn list_flags_pull_requests_hiding_among_issues() {
        let output = invoke_with(
            &capability("gh.issue.list"),
            json!({"owner": "octo", "repo": "hello", "state": "all"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/issues?state=all&page=1&per_page=20"
                    );
                },
                json_response(200, &json!([issue(1, false), issue(2, true)])),
            )]),
        )
        .expect("issue list succeeds");

        let items = output["issues"].as_array().expect("items");
        assert_eq!(items[0]["isPullRequest"], false);
        assert_eq!(items[1]["isPullRequest"], true);
    }

    #[test]
    fn comment_posts_the_body_and_projects_the_echo() {
        let output = invoke_with(
            &capability("gh.issue.comment"),
            json!({"owner": "octo", "repo": "hello", "number": 5, "body": "on it"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(request.method, "POST");
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/issues/5/comments"
                    );
                    let body: Value = serde_json::from_slice(&request.body).expect("body is JSON");
                    assert_eq!(body, json!({"body": "on it"}));
                },
                json_response(
                    201,
                    &json!({"id": 77, "user": {"login": "octocat"}, "created_at": "2026-08-16T00:00:00Z"}),
                ),
            )]),
        )
        .expect("comment succeeds");

        assert_eq!(output["commentId"], 77);
        assert_eq!(output["issueNumber"], 5);
        assert_eq!(output["author"], "octocat");
    }

    #[test]
    fn comment_requires_a_nonempty_bounded_body() {
        for body in ["", &"x".repeat(crate::MAX_BODY_IN_BYTES + 1)] {
            let error = invoke_with(
                &capability("gh.issue.comment"),
                json!({"owner": "octo", "repo": "hello", "number": 5, "body": body}),
                |_| unreachable!("invalid body must not call HTTP"),
            )
            .expect_err("invalid body fails");
            assert_eq!(error.code(), "invalid-input");
        }
    }
}
