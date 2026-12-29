//! Repository, branch, commit, and user read capabilities.

use crate::error::ProviderError;
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{HttpError, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ACCEPT_JSON, MAX_DESCRIPTION_OUT_BYTES, MAX_MESSAGE_OUT_BYTES, MAX_REST_PAGE, RawUser,
    bounded_optional, decode, encode_path, has_next_link, invalid_input, invalid_response, is_sha,
    login_out, marked_optional, percent_encode, send_get, timestamp, truncate_text, url,
    validate_login, validate_ref, validate_repo,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RepoInput {
    owner: String,
    repo: String,
    #[serde(default, rename = "_cli")]
    cli: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RepoListInput {
    owner: String,
    #[serde(default, rename = "_cli")]
    cli: Option<String>,
    #[serde(default, rename = "_cliLimit")]
    cli_limit: Option<usize>,
    source: Option<bool>,
    fork: Option<bool>,
    language: Option<String>,
    topic: Option<Vec<String>>,
    visibility: Option<String>,
    archived: Option<bool>,
    no_archived: Option<bool>,
    private: Option<bool>,
    public: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseListInput {
    owner: String,
    repo: String,
    #[serde(default = "default_release_limit")]
    limit: usize,
    _cli: Option<String>,
}

const MAX_RELEASE_PAGE_BYTES: usize = 2 * 1024 * 1024;

pub(crate) fn default_release_limit() -> usize {
    30
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(serialize = "camelCase"))]
struct Release {
    tag_name: String,
    #[serde(deserialize_with = "Option::deserialize")]
    published_at: Option<String>,
    #[serde(rename(serialize = "isDraft"))]
    draft: bool,
    #[serde(rename(serialize = "isPrerelease"))]
    prerelease: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct BranchInput {
    owner: String,
    repo: String,
    branch: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct BranchListInput {
    owner: String,
    repo: String,
    page: Option<u32>,
    per_page: Option<u32>,
}

#[derive(Debug, Deserialize, Serialize)]
struct BranchRow {
    name: String,
    commit: BranchTip,
    protected: bool,
}

#[derive(Debug, Deserialize, Serialize)]
struct BranchTip {
    sha: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CommitInput {
    owner: String,
    repo: String,
    #[serde(rename = "ref")]
    reference: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct UserInput {
    login: String,
}

#[derive(Debug, Deserialize)]
struct RawRepo {
    name: String,
    #[serde(default)]
    owner: Option<RawUser>,
    private: bool,
    #[serde(default)]
    visibility: Option<String>,
    default_branch: String,
    fork: bool,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    pushed_at: Option<String>,
    updated_at: String,
}

pub(crate) fn repo(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    let input = serde_json::from_value::<RepoInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;

    let uri = url(
        base,
        &format!(
            "/repos/{}/{}",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
        ),
    )?;
    let response = send_get(send, uri, ACCEPT_JSON)?;
    let raw = decode::<Value>(&response.body)?;
    let repo = serde_json::from_value::<RawRepo>(raw.clone()).map_err(|_| invalid_response())?;
    // The name echo binds the response to the request without being case-brittle: GitHub
    // canonicalizes repository casing.
    if !repo.name.eq_ignore_ascii_case(&input.repo) {
        return Err(invalid_response());
    }

    let (description, description_truncated) =
        bounded_optional(repo.description.as_deref(), MAX_DESCRIPTION_OUT_BYTES);
    if !input.cli {
        return Ok(json!({
            "name": repo.name,
            "owner": login_out(repo.owner.as_ref()),
            "private": repo.private,
            "visibility": repo.visibility,
            "defaultBranch": repo.default_branch,
            "fork": repo.fork,
            "archived": repo.archived,
            "description": description,
            "descriptionTruncated": description_truncated,
            "pushedAt": repo.pushed_at,
            "updatedAt": timestamp(&repo.updated_at)?,
        }));
    }
    let owner = login_out(repo.owner.as_ref());
    let full_name = raw["full_name"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}/{}", owner.as_str().unwrap_or(&input.owner), repo.name));
    Ok(json!({
        "name": repo.name,
        "owner": owner,
        "nameWithOwner": full_name,
        "url": raw["html_url"],
        "createdAt": raw["created_at"],
        "isPrivate": repo.private,
        "isFork": repo.fork,
        "isArchived": repo.archived,
        "defaultBranchRef": {"name": repo.default_branch},
        "private": repo.private,
        "visibility": repo.visibility,
        "fork": repo.fork,
        "archived": repo.archived,
        "defaultBranch": repo.default_branch,
        "description": marked_optional(repo.description.as_deref(), MAX_DESCRIPTION_OUT_BYTES),
        "descriptionTruncated": description_truncated,
        "pushedAt": repo.pushed_at,
        "updatedAt": timestamp(&repo.updated_at)?,
    }))
}

pub(crate) fn list(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let input = serde_json::from_value::<RepoListInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    if input.cli.is_none() && input.cli_limit.is_some() {
        return Err(invalid_input());
    }
    if (input.source == Some(true) && input.fork == Some(true))
        || (input.archived == Some(true) && input.no_archived == Some(true))
        || (input.private == Some(true) && input.public == Some(true))
        || (input.visibility.is_some()
            && (input.private == Some(true) || input.public == Some(true)))
        || input
            .visibility
            .as_deref()
            .is_some_and(|v| !["public", "private", "internal"].contains(&v))
    {
        return Err(invalid_input());
    }
    for value in input.language.iter().chain(input.topic.iter().flatten()) {
        crate::qualifiers::free_text(value)?;
    }
    crate::qualifiers::public_only(input.private == Some(true), input.visibility.as_deref())?;
    let visibility = input
        .visibility
        .as_deref()
        .or_else(|| (input.public == Some(true)).then_some("public"));
    let path = format!("/users/{}/repos?type=owner", percent_encode(&input.owner));
    let projection = crate::Projection::drops_rows_when(
        input.source == Some(true)
            || input.fork == Some(true)
            || input.archived == Some(true)
            || input.no_archived == Some(true)
            || visibility.is_some()
            || input.language.is_some()
            || input.topic.is_some(),
    );
    let pages = crate::collect_pages(
        send,
        base,
        &path,
        input.cli_limit.unwrap_or(30),
        projection,
        |raw| {
            let archived = raw["archived"] == true;
            (input.source != Some(true) || raw["fork"] == false)
                && (input.fork != Some(true) || raw["fork"] == true)
                && (input.archived != Some(true) || archived)
                && (input.no_archived != Some(true) || !archived)
                && visibility.is_none_or(|visibility| {
                    raw["visibility"]
                        .as_str()
                        .unwrap_or(if raw["private"] == true {
                            "private"
                        } else {
                            "public"
                        })
                        == visibility
                })
                && input.language.as_deref().is_none_or(|language| {
                    raw["language"]
                        .as_str()
                        .is_some_and(|value| value.eq_ignore_ascii_case(language))
                })
                && input.topic.as_ref().is_none_or(|topics| {
                    topics.iter().all(|topic| {
                        raw["topics"].as_array().is_some_and(|values| {
                            values.iter().any(|value| {
                                value
                                    .as_str()
                                    .is_some_and(|value| value.eq_ignore_ascii_case(topic))
                            })
                        })
                    })
                })
        },
        |raw| {
            let repo =
                serde_json::from_value::<RawRepo>(raw.clone()).map_err(|_| invalid_response())?;
            validate_repo(&repo.name).map_err(|_| invalid_response())?;
            if !raw["owner"]["login"]
                .as_str()
                .is_some_and(|login| login.eq_ignore_ascii_case(&input.owner))
                || !raw["full_name"].as_str().is_some_and(|name| {
                    name.split_once('/').is_some_and(|(owner, name)| {
                        owner.eq_ignore_ascii_case(&input.owner)
                            && name.eq_ignore_ascii_case(&repo.name)
                    })
                })
            {
                return Err(invalid_response());
            }
            Ok(json!({
                "name": repo.name, "owner": raw["owner"]["login"],
                "nameWithOwner": raw["full_name"], "url": raw["html_url"],
                "createdAt": raw["created_at"], "isPrivate": repo.private,
                "isFork": repo.fork, "isArchived": repo.archived,
                "defaultBranchRef": {"name": repo.default_branch},
                "description": marked_optional(repo.description.as_deref(), MAX_DESCRIPTION_OUT_BYTES),
                "pushedAt": repo.pushed_at, "updatedAt": timestamp(&repo.updated_at)?,
                "visibility": repo.visibility,
            }))
        },
    )?;
    let count = pages.rows.len();
    let mut report = crate::Report::from(json!({"repositories": pages.rows}));
    report.add("public repositories only");
    pages.more.describe(
        count,
        1,
        &format!("no matches for {}", input.owner),
        &format!("gh search repos --owner {}", input.owner),
        &mut report,
    );
    Ok(report)
}

pub(crate) fn releases(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let ReleaseListInput {
        owner, repo, limit, ..
    } = serde_json::from_value(input)
        .map_err(|error| invalid_input().with_context(error.to_string()))?;
    validate_login(&owner)?;
    validate_repo(&repo)?;
    if !(1..=MAX_REST_PAGE).contains(&limit) {
        return Err(invalid_input().with_context(format!("limit must be 1 to {MAX_REST_PAGE}")));
    }

    let path = format!("/repos/{owner}/{repo}/releases?per_page={limit}");
    let too_large = || {
        let message = if limit == 1 {
            "Even one release exceeds the response limit. Check the repository's releases page."
                .to_owned()
        } else {
            format!(
                "Release page exceeds the response limit. Try -L {}.",
                limit / 2
            )
        };
        ProviderError::new("http-failed", message)
    };
    let response =
        crate::send_get_with_error(send, url(base, &path)?, ACCEPT_JSON, |code| match code {
            crate::HttpErrorCode::ResponseTooLarge => too_large(),
            code => crate::http_failed(code),
        })?;
    if response.body.len() > MAX_RELEASE_PAGE_BYTES {
        return Err(too_large());
    }
    let rows: Vec<Release> = serde_json::from_slice(&response.body).map_err(|error| {
        let context = format!("GET {path}: {error}");
        invalid_response().with_context(truncate_text(&context, MAX_MESSAGE_OUT_BYTES).0)
    })?;
    if rows.len() > limit {
        return Err(
            invalid_response().with_context(format!("GET {path} returned {} releases", rows.len()))
        );
    }
    for row in &rows {
        if row.tag_name.is_empty() || row.tag_name.chars().any(char::is_control) {
            return Err(invalid_response().with_context("invalid release tag_name".into()));
        }
        if let Some(date) = &row.published_at {
            timestamp(date)?;
        }
    }
    let mut report = crate::Report::from(json!({"releases": rows}));
    if has_next_link(&response) {
        report.first_page("releases", rows.len());
    }
    Ok(report)
}

pub(crate) fn branch(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    let input = serde_json::from_value::<BranchInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    validate_ref(&input.branch)?;

    let uri = url(
        base,
        &format!(
            "/repos/{}/{}/branches/{}",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
            encode_path(&input.branch),
        ),
    )?;
    let response = send_get(send, uri, ACCEPT_JSON)?;
    let body = decode::<Value>(&response.body)?;
    if body["name"].as_str() != Some(&input.branch)
        || !body["commit"]["sha"].as_str().is_some_and(is_sha)
    {
        return Err(invalid_response());
    }
    Ok(body)
}

pub(crate) fn execute_branch_list(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    out: &mut dyn std::io::Write,
) -> Result<(), ProviderError> {
    let input = serde_json::from_value::<BranchListInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    if input.page == Some(0)
        || input
            .per_page
            .is_some_and(|size| !(1..=MAX_REST_PAGE as u32).contains(&size))
    {
        return Err(invalid_input());
    }

    let path = branch_list_path(&input.owner, &input.repo, input.page, input.per_page);
    let response = send_get(send, url(base, &format!("/{path}"))?, ACCEPT_JSON)?;
    let invalid = |cause: String| {
        let message = format!("endpoint GET /{path} returned an invalid resource: {cause}");
        ProviderError::new(
            "invalid-response",
            truncate_text(&message, MAX_MESSAGE_OUT_BYTES).0,
        )
    };
    let rows = serde_json::from_slice::<Vec<BranchRow>>(&response.body)
        .map_err(|error| invalid(error.to_string()))?;
    if let Some(row) = rows.iter().find(|row| !is_sha(&row.commit.sha)) {
        return Err(invalid(format!(
            "branch {:?} has no 40-hex commit.sha",
            row.name
        )));
    }

    let unwritten = |cause: String| {
        ProviderError::new(
            "invalid-response",
            format!("could not write output: {cause}"),
        )
    };
    serde_json::to_writer(&mut *out, &rows).map_err(|error| unwritten(error.to_string()))?;
    out.write_all(b"\n")
        .map_err(|error| unwritten(error.to_string()))?;

    let mut hint = String::new();
    if has_next_link(&response) {
        let next = input.page.unwrap_or(1).saturating_add(1);
        let path = branch_list_path(&input.owner, &input.repo, Some(next), input.per_page);
        hint = format!("there are more branches; next page: gh api '{path}'\n");
    }
    crate::report::stderr(&hint);
    Ok(())
}

pub(crate) fn branch_list_path(
    owner: &str,
    repo: &str,
    page: Option<u32>,
    per_page: Option<u32>,
) -> String {
    let query = [("page", page), ("per_page", per_page)]
        .into_iter()
        .filter_map(|(key, value)| value.map(|value| format!("{key}={value}")))
        .collect::<Vec<_>>()
        .join("&");
    format!(
        "repos/{}/{}/branches{}{query}",
        percent_encode(owner),
        percent_encode(repo),
        if query.is_empty() { "" } else { "?" },
    )
}

pub(crate) fn commit(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let input = serde_json::from_value::<CommitInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    validate_ref(&input.reference)?;

    let uri = url(
        base,
        &format!(
            "/repos/{}/{}/commits/{}",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
            encode_path(&input.reference),
        ),
    )?;
    let response = send_get(send, uri, ACCEPT_JSON)?;
    let body = decode::<Value>(&response.body)?;
    if !body["sha"].as_str().is_some_and(is_sha) {
        return Err(invalid_response());
    }
    let mut report = crate::Report::from(body);
    if has_next_link(&response) {
        let count = report.value["files"]
            .as_array()
            .ok_or_else(invalid_response)?
            .len();
        report.add(&format!("showing the first {count} files; there are more"));
    }
    Ok(report)
}

pub(crate) fn self_user(
    _input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    let response = send_get(send, url(base, "/user")?, ACCEPT_JSON)?;
    let body = decode::<Value>(&response.body)?;
    if !body["login"]
        .as_str()
        .is_some_and(|login| !login.is_empty())
    {
        return Err(invalid_response());
    }
    Ok(body)
}

pub(crate) fn user(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    let input = serde_json::from_value::<UserInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.login)?;

    let uri = url(base, &format!("/users/{}", percent_encode(&input.login)))?;
    let response = send_get(send, uri, ACCEPT_JSON)?;
    let body = decode::<Value>(&response.body)?;
    if !body["login"]
        .as_str()
        .is_some_and(|login| login.eq_ignore_ascii_case(&input.login))
    {
        return Err(invalid_response());
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::invoke_with;
    use crate::testutil::{capability, json_response, scripted, step};

    #[test]
    fn native_release_list_suggests_a_smaller_page_on_a_transport_size_error() {
        let error = invoke_with(
            &capability("gh.release.list"),
            json!({"owner":"example","repo":"widget","limit":11}),
            scripted(vec![step(
                |request| {
                    assert_eq!(request.method, "GET");
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/example/widget/releases?per_page=11"
                    );
                },
                Err(crate::HttpError {
                    code: crate::HttpErrorCode::ResponseTooLarge,
                    message: "host detail".into(),
                }),
            )]),
        )
        .expect_err("oversized page");
        assert_eq!(error.code(), "http-failed");
        assert_eq!(
            error.message(),
            "Release page exceeds the response limit. Try -L 5."
        );
    }

    #[test]
    fn native_release_list_never_substitutes_creation_for_a_missing_publication_time() {
        let error = invoke_with(
            &capability("gh.release.list"),
            json!({"owner":"example","repo":"widget"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(request.method, "GET");
                    assert_eq!(request.uri, "https://api.github.com/repos/example/widget/releases?per_page=30");
                },
                json_response(200, &json!([{"tag_name":"v1","created_at":"2026-01-02T00:00:00Z","draft":false,"prerelease":false}])),
            )]),
        ).expect_err("missing publication field");
        assert_eq!(error.code(), "invalid-response");
        assert!(
            error.message().contains("missing field `published_at`"),
            "{error:?}"
        );
    }

    #[test]
    fn repo_read_projects_metadata() {
        let output = invoke_with(
            &capability("gh.repo.read"),
            json!({"owner": "octo", "repo": "Hello"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(request.method, "GET");
                    assert_eq!(request.uri, "https://api.github.com/repos/octo/Hello");
                },
                json_response(
                    200,
                    &json!({
                        "name": "hello",
                        "owner": {"login": "octo"},
                        "private": true,
                        "visibility": "private",
                        "default_branch": "main",
                        "fork": false,
                        "archived": false,
                        "description": "A demo",
                        "pushed_at": "2026-08-10T00:00:00Z",
                        "updated_at": "2026-08-11T00:00:00Z",
                    }),
                ),
            )]),
        )
        .expect("repo read succeeds");

        assert_eq!(output["defaultBranch"], "main");
        assert_eq!(output["private"], true);
        assert_eq!(output["owner"], "octo");
        assert_eq!(output["descriptionTruncated"], false);
    }

    #[test]
    fn branch_read_validates_the_echo_and_sha() {
        let output = invoke_with(
            &capability("gh.branch.read"),
            json!({"owner": "octo", "repo": "hello", "branch": "release/1.2"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/branches/release/1.2"
                    );
                },
                json_response(
                    200,
                    &json!({
                        "name": "release/1.2",
                        "commit": {"sha": "a".repeat(40)},
                        "protected": true,
                    }),
                ),
            )]),
        )
        .expect("branch read succeeds");

        assert_eq!(output["commit"]["sha"], "a".repeat(40));
        assert_eq!(output["protected"], true);

        let error = invoke_with(
            &capability("gh.branch.read"),
            json!({"owner": "octo", "repo": "hello", "branch": "main"}),
            scripted(vec![step(
                |_| {},
                json_response(
                    200,
                    &json!({"name": "other", "commit": {"sha": "a".repeat(40)}, "protected": false}),
                ),
            )]),
        )
        .expect_err("echo mismatch fails");
        assert_eq!(error.code(), "invalid-response");
    }

    #[test]
    fn native_commit_read_preserves_upstream_nested_fields() {
        let output = invoke_with(
            &capability("gh.commit.read"),
            json!({"owner": "octo", "repo": "hello", "ref": "main"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/commits/main"
                    );
                },
                json_response(
                    200,
                    &json!({
                        "sha": "c".repeat(40),
                        "html_url": "https://github.com/octo/hello/commit/c",
                        "committer": null,
                        "commit": {
                            "message": "fix: everything",
                            "author": {"name": "Fixture Author", "date": "2026-08-15T00:00:00Z"},
                        },
                        "author": {"login": "octocat"},
                        "stats": {"additions": 3, "deletions": 1, "total": 4},
                        "files": [
                            {"filename": "src/lib.rs", "status": "modified", "additions": 3, "deletions": 1},
                        ],
                    }),
                ),
            )]),
        )
        .expect("commit read succeeds");

        assert_eq!(output["sha"], "c".repeat(40));
        assert_eq!(output["html_url"], "https://github.com/octo/hello/commit/c");
        assert!(output["committer"].is_null());
        assert_eq!(output["author"]["login"], "octocat");
        assert_eq!(output["commit"]["author"]["name"], "Fixture Author");
        assert_eq!(output["stats"]["total"], 4);
        assert_eq!(output["files"][0]["filename"], "src/lib.rs");
    }

    #[test]
    fn user_read_matches_login_case_insensitively() {
        let output = invoke_with(
            &capability("gh.user.read"),
            json!({"login": "Octocat"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(request.uri, "https://api.github.com/users/Octocat");
                },
                json_response(
                    200,
                    &json!({
                        "login": "octocat",
                        "type": "User",
                        "name": "Fixture Author",
                        "public_repos": 42,
                        "followers": 7,
                        "created_at": "2010-01-01T00:00:00Z",
                    }),
                ),
            )]),
        )
        .expect("user read succeeds");

        assert_eq!(output["login"], "octocat");
        assert_eq!(output["type"], "User");
        assert_eq!(output["name"], "Fixture Author");
    }
}
