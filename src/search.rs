use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{HttpError, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::ProviderError;
use crate::{invalid_input, invalid_response, percent_encode, validate_login, validate_repo};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchInput {
    #[serde(default)]
    query: String,
    owner: String,
    repo: Option<String>,
    state: Option<String>,
    author: Option<String>,
    #[serde(rename = "_cliLimit")]
    limit: Option<usize>,
    #[serde(rename = "_cliOutput")]
    output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    search_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    include_prs: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    closed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commenter: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    comments: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    r#match: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interactions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    involves: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    visibility: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    locked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mentions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    no_assignee: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    no_label: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    no_milestone: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    no_project: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reactions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    team_mentions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    merged_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    merged: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review_requested: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reviewed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    followers: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    include_forks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    good_first_issues: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    help_wanted_issues: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    license: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stars: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    topic: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    number_topics: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extension: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    author_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committer_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committer_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    merge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tree: Option<String>,
}

macro_rules! search_handler {
    ($name:ident, $id:expr) => {
        pub(crate) fn $name(
            input: Value,
            base: &Base,
            send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
        ) -> Result<crate::Report, ProviderError> {
            run($id, input, base, send)
        }
    };
}
search_handler!(prs, crate::ids::SEARCH_PRS);
search_handler!(issues, crate::ids::SEARCH_ISSUES);
search_handler!(repos, crate::ids::SEARCH_REPOS);
search_handler!(code, crate::ids::SEARCH_CODE);
search_handler!(commits, crate::ids::SEARCH_COMMITS);

pub(crate) fn run(
    id: &str,
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let command = match id {
        crate::ids::SEARCH_PRS => "search prs",
        crate::ids::SEARCH_ISSUES => "search issues",
        crate::ids::SEARCH_REPOS => "search repos",
        crate::ids::SEARCH_CODE => "search code",
        crate::ids::SEARCH_COMMITS => "search commits",
        _ => return Err(invalid_input()),
    };
    crate::qualifiers::validate_input(command, &input)?;
    for other in [
        "search prs",
        "search issues",
        "search repos",
        "search code",
        "search commits",
    ] {
        for field in crate::qualifiers::fields(other) {
            if crate::qualifiers::unsupported(command, field, &input) {
                return Err(invalid_input());
            }
        }
    }
    let words_optional = input
        .as_object()
        .is_some_and(|input| crate::qualifiers::runs_without_words(command, input));
    let extra = input.clone();
    let input: SearchInput = serde_json::from_value(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    if let Some(repo) = &input.repo {
        validate_repo(repo)?;
    }
    if let Some(author) = &input.author {
        validate_login(author)?;
    }
    if input
        .state
        .as_deref()
        .is_some_and(|s| !matches!(s, "open" | "closed"))
        || (input.query.is_empty() && !words_optional)
        || input.query.chars().any(char::is_control)
        || input.limit.is_some_and(|n| !(1..=100).contains(&n))
        || (input.output.is_none() && input.limit.is_some())
    {
        return Err(invalid_input());
    }
    let (endpoint, fields) = match id {
        crate::ids::SEARCH_PRS => ("issues", crate::output::SEARCH_PR),
        crate::ids::SEARCH_ISSUES => ("issues", crate::output::SEARCH_ISSUE),
        crate::ids::SEARCH_REPOS => ("repositories", crate::output::SEARCH_REPO),
        crate::ids::SEARCH_CODE => ("code", crate::output::SEARCH_CODE),
        crate::ids::SEARCH_COMMITS => ("commits", crate::output::SEARCH_COMMIT),
        _ => return Err(invalid_input()),
    };
    if (id == crate::ids::SEARCH_REPOS
        && (input.repo.is_some() || input.state.is_some() || input.author.is_some()))
        || (id == crate::ids::SEARCH_CODE && (input.state.is_some() || input.author.is_some()))
        || (id == crate::ids::SEARCH_COMMITS && input.state.is_some())
        || (matches!(id, crate::ids::SEARCH_PRS | crate::ids::SEARCH_ISSUES)
            && input.repo.is_none()
            && input.owner.is_empty())
    {
        return Err(invalid_input());
    }
    let mut q = if let Some(repo) = &input.repo {
        format!("repo:{}/{}", input.owner, repo)
    } else {
        format!("user:{}", input.owner)
    };
    if !input.query.is_empty() {
        q.push(' ');
        q.push_str(&input.query);
    }
    if id == crate::ids::SEARCH_PRS {
        q.push_str(" is:pr");
    } else if id == crate::ids::SEARCH_ISSUES && input.include_prs != Some(true) {
        q.push_str(" is:issue");
    }
    if let Some(state) = &input.state {
        q.push_str(&format!(" state:{state}"));
    }
    if let Some(author) = &input.author {
        q.push_str(&format!(" author:{author}"));
    }
    for term in crate::qualifiers::terms(command, &extra) {
        q.push(' ');
        q.push_str(&term);
    }
    let mut path = format!("/search/{endpoint}?q={}", percent_encode(&q));
    if let Some(sort) = &input.sort
        && sort != "best-match"
    {
        path.push_str(&format!("&sort={}", percent_encode(sort)));
    }
    if let Some(order) = &input.order
        && input.sort.is_some()
    {
        path.push_str(&format!("&order={order}"));
    }
    if let Some(kind) = &input.search_type
        && kind != "lexical"
    {
        path.push_str(&format!("&search_type={kind}"));
    }
    let single_page = input
        .search_type
        .as_deref()
        .is_some_and(|kind| kind == "semantic" || kind == "hybrid");
    let pages = crate::collect_pages_with(
        send,
        base,
        &path,
        crate::Listing {
            eligible: |_: &Value| true,
            limit: input.limit.unwrap_or(30),
            max_pages: if single_page {
                1
            } else {
                crate::MAX_LIST_REQUESTS
            },
            projection: crate::Projection::KeepsEveryRow,
            accept: if id == crate::ids::SEARCH_CODE {
                "application/vnd.github.text-match+json"
            } else {
                crate::ACCEPT_JSON
            },
        },
        crate::Page::search,
        |item| result_key(id, item),
        |item| project(id, fields, item),
    )
    .map_err(|error| {
        if id == crate::ids::SEARCH_CODE {
            error.for_code_search()
        } else {
            error
        }
    })?;
    let count = pages.rows.len();
    if id == crate::ids::SEARCH_CODE
        && let Some(repo) = &input.repo
        && count == 0
        && pages.more == crate::More::Early
    {
        return Err(code_not_searchable(&input.owner, repo, &input.query));
    }
    let mut report = crate::Report::from(Value::Array(pages.rows));
    pages.more.describe(
        count,
        1,
        "no results among repositories this login can see",
        "",
        &mut report,
    );
    if input.order.is_some() && input.sort.is_none() {
        report.add("--order was ignored: it needs --sort");
    }
    Ok(report)
}

fn code_not_searchable(owner: &str, repo: &str, query: &str) -> ProviderError {
    let plain = !query.is_empty()
        && !query.starts_with('-')
        && query
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    let words = if plain { query } else { "WORDS" };
    ProviderError::new(
        "incomplete-results",
        format!(
            "GitHub found nothing and says its own search was incomplete, so this does not show that the words are absent. The same search will most likely say the same again. Clone the repository and search the files: `git clone https://github.com/{owner}/{repo}`, then `rg -i {words} {repo}`. This skips folders starting with a dot. If `{repo}/.github` exists, also run `rg -i {words} {repo}/.github`."
        ),
    )
}

fn search_repository(id: &str, repo: &Value) -> Value {
    let mut result = json!({
        "id": repo["node_id"].as_str().unwrap_or_default(),
        "isFork": repo["fork"].as_bool().unwrap_or_default(),
        "isPrivate": repo["private"].as_bool().unwrap_or_default(),
        "url": repo["html_url"].as_str().unwrap_or_default(),
    });
    let full_name = repo["full_name"].as_str().unwrap_or_default();
    if id == crate::ids::SEARCH_CODE {
        result["nameWithOwner"] = json!(full_name);
    } else {
        result["fullName"] = json!(full_name);
        result["name"] = json!(repo["name"].as_str().unwrap_or_default());
        result["description"] = json!(repo["description"].as_str().unwrap_or_default());
        let owner = &repo["owner"];
        let id = owner["node_id"].as_str().unwrap_or_default();
        let login = owner["login"].as_str().unwrap_or_default();
        result["owner"] = json!({
            "id": id, "is_bot": id.is_empty(),
            "login": if id.is_empty() { format!("app/{login}") } else { login.to_owned() },
            "type": owner["type"].as_str().unwrap_or_default(),
            "url": owner["html_url"].as_str().unwrap_or_default(),
        });
    }
    result
}

fn text_matches(value: &Value) -> Value {
    let text = |value: &Value| {
        crate::marked_text(
            value.as_str().unwrap_or_default(),
            crate::MAX_PR_BODY_OUT_BYTES,
        )
    };
    let mut fragments = Vec::new();
    for fragment in value.as_array().into_iter().flatten().take(100) {
        let mut matches = Vec::new();
        for found in fragment["matches"]
            .as_array()
            .into_iter()
            .flatten()
            .take(100)
        {
            let indices = &found["indices"];
            matches.push(json!({
                "indices": [indices[0].as_u64(), indices[1].as_u64()],
                "text": text(&found["text"]),
            }));
        }
        fragments.push(json!({
            "fragment": text(&fragment["fragment"]), "matches": matches,
            "property": text(&fragment["property"]), "type": text(&fragment["object_type"]),
        }));
    }
    Value::Array(fragments)
}

fn project(id: &str, fields: &str, item: Value) -> Result<Value, ProviderError> {
    let mut row = serde_json::Map::new();
    for field in fields.split(',') {
        if field == "state" && crate::issues::is_merged(&item) {
            row.insert(field.to_owned(), json!("merged"));
            continue;
        }
        if field == "textMatches" {
            row.insert(field.to_owned(), text_matches(&item["text_matches"]));
            continue;
        }
        let upstream = match field {
            "fullName" => "full_name",
            "defaultBranch" => "default_branch",
            "isArchived" => "archived",
            "isFork" => "fork",
            "isPrivate" => "private",
            "stargazersCount" => "stargazers_count",
            "createdAt" => "created_at",
            "updatedAt" => "updated_at",
            "pushedAt" => "pushed_at",
            "isDraft" => "draft",
            "closedAt" => "closed_at",
            "url" => "html_url",
            _ => field,
        };
        let value = if field == "repository"
            && matches!(id, crate::ids::SEARCH_PRS | crate::ids::SEARCH_ISSUES)
        {
            let path = item["repository_url"]
                .as_str()
                .ok_or_else(invalid_response)?;
            let (_, names) = path.rsplit_once("/repos/").ok_or_else(invalid_response)?;
            let (owner, name) = names.split_once('/').ok_or_else(invalid_response)?;
            crate::validate_login(owner).map_err(|_| invalid_response())?;
            crate::validate_repo(name).map_err(|_| invalid_response())?;
            json!({"name": name, "nameWithOwner": format!("{owner}/{name}")})
        } else if field == "repository" {
            search_repository(id, &item["repository"])
        } else {
            item.get(upstream).cloned().unwrap_or(Value::Null)
        };
        let value = if matches!(field, "author" | "owner") {
            if value.is_null() {
                Value::Null
            } else {
                json!({"login": value.get("login").and_then(Value::as_str)})
            }
        } else if field == "assignees" {
            if let Some(users) = value.as_array() {
                Value::Array(
                    users
                        .iter()
                        .take(100)
                        .map(|user| json!({"login": user["login"]}))
                        .collect(),
                )
            } else {
                Value::Null
            }
        } else {
            bounded(value, 0)
        };
        row.insert(field.to_owned(), value);
    }
    if id == crate::ids::SEARCH_PRS || id == crate::ids::SEARCH_ISSUES {
        row.insert(
            "author".into(),
            if item["user"].is_null() {
                Value::Null
            } else {
                json!({"login": item["user"]["login"]})
            },
        );
    }
    Ok(Value::Object(row))
}

fn result_key(id: &str, item: &Value) -> Option<String> {
    fn text(value: &Value) -> Option<&str> {
        value.as_str().filter(|text| !text.is_empty())
    }
    match id {
        crate::ids::SEARCH_REPOS => text(&item["full_name"]).map(str::to_owned),
        crate::ids::SEARCH_PRS | crate::ids::SEARCH_ISSUES => {
            if let (Some(repo), Some(number)) =
                (text(&item["repository_url"]), item["number"].as_u64())
            {
                Some(json!([repo, number]).to_string())
            } else {
                item["id"].as_u64().map(|id| id.to_string())
            }
        }
        crate::ids::SEARCH_CODE => Some(
            json!([
                text(&item["repository"]["full_name"])?,
                text(&item["path"])?,
                text(&item["sha"])?
            ])
            .to_string(),
        ),
        crate::ids::SEARCH_COMMITS => {
            let repo = text(&item["repository"]["full_name"])?;
            let sha = text(&item["sha"])?;
            Some(json!([repo, sha]).to_string())
        }
        _ => None,
    }
}

fn bounded(value: Value, depth: usize) -> Value {
    if depth >= 4 {
        return Value::Null;
    }
    match value {
        Value::String(text) => {
            Value::String(crate::marked_text(&text, crate::MAX_PR_BODY_OUT_BYTES))
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .take(100)
                .map(|item| bounded(item, depth + 1))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .take(100)
                .filter(|(key, _)| key.len() <= 128)
                .map(|(key, value)| (key, bounded(value, depth + 1)))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use crate::testutil::{json_response, response_with_headers, scripted, step};
    use crate::{GITHUB_API, ids};
    use serde_json::{Value, json};

    #[test]
    fn native_search_keeps_rows_when_the_index_count_exceeds_the_reply() {
        fn check_page(req: &crate::Request, uri: &str) {
            assert_eq!(req.uri, uri);
            assert!(
                req.headers
                    .iter()
                    .any(|header| header.name.eq_ignore_ascii_case("accept")
                        && header.value == b"application/vnd.github.text-match+json")
            );
        }
        let path = "/search/code?q=repo%3Aocto%2Fhello%20fix";
        let first = format!("https://api.github.com{path}&page=1&per_page=2");
        let second = format!("https://api.github.com{path}&page=2&per_page=2");
        let link = format!("<{second}>; rel=\"next\"");
        let input =
            json!({"owner":"octo","repo":"hello","query":"fix","_cliLimit":2,"_cliOutput":"sha"});
        let mut send = scripted(vec![
            step(
                {
                    let first = first.clone();
                    move |req| check_page(req, &first)
                },
                response_with_headers(
                    200,
                    &[("link", &link)],
                    &json!({"total_count":2,"incomplete_results":false,"items":[{"repository":{"full_name":"octo/hello"},"path":"src/a.rs","sha":"a"}]}),
                ),
            ),
            step(
                move |req| check_page(req, &second),
                json_response(
                    200,
                    &json!({"total_count":2,"incomplete_results":false,"items":[{"repository":{"full_name":"octo/hello"},"path":"src/b.rs","sha":"b"}]}),
                ),
            ),
        ]);
        let rows =
            super::run(ids::SEARCH_CODE, input.clone(), &GITHUB_API, &mut send).expect("two pages");
        assert_eq!(rows.value.as_array().expect("rows").len(), 2);
        assert_eq!(
            rows.value[1]["repository"],
            json!({
                "nameWithOwner":"octo/hello","id":"","url":"","isPrivate":false,"isFork":false
            })
        );
        let mut send = scripted(vec![step(
            move |req| assert_eq!(req.uri, first),
            json_response(
                200,
                &json!({"total_count":1001,"incomplete_results":false,"items":[{"repository":{"full_name":"octo/hello"},"path":"src/a.rs","sha":"a"}]}),
            ),
        )]);
        let partial =
            super::run(ids::SEARCH_CODE, input, &GITHUB_API, &mut send).expect("short search");
        assert_eq!(partial.value[0]["sha"], "a");
        let error = partial.failure.expect("index not exhausted");
        assert_eq!(error.code(), "index-ceiling");
        assert_eq!(error.message(), "GitHub counted 1001 matches and sent 1");
    }

    #[test]
    fn code_search_without_an_index_shows_only_a_plain_word_in_the_rg_example() {
        for (query, words) in [
            ("parity", "parity"),
            ("max_page-size2", "max_page-size2"),
            ("two words", "WORDS"),
            ("\"two words\"", "WORDS"),
            ("$(id)", "WORDS"),
            ("-v", "WORDS"),
            ("", "WORDS"),
        ] {
            let mut send = scripted(vec![step(
                |_| {},
                json_response(
                    200,
                    &json!({"total_count":0,"incomplete_results":true,"items":[]}),
                ),
            )]);
            let error = super::run(
                ids::SEARCH_CODE,
                json!({"owner":"octo","repo":"hello","query":query,"extension":"rs"}),
                &GITHUB_API,
                &mut send,
            )
            .expect_err("no index");
            assert_eq!(error.code(), "incomplete-results");
            assert!(
                error.message().ends_with(&format!(
                    "`git clone https://github.com/octo/hello`, then `rg -i {words} hello`. This skips folders starting with a dot. If `hello/.github` exists, also run `rg -i {words} hello/.github`."
                )),
                "{query}: {}",
                error.message()
            );
        }
    }

    #[test]
    fn native_an_empty_incomplete_page_keeps_prior_rows_and_reports_an_early_stop() {
        let base = crate::Base::from_static("https://example.test/gh");
        let mut send = scripted(vec![
            step(
                |req| {
                    assert_eq!(
                        req.uri,
                        "https://example.test/gh/search/code?q=repo%3Aocto%2Fhello%20fix&page=1&per_page=30"
                    )
                },
                response_with_headers(
                    200,
                    &[(
                        "link",
                        "<https://example.test/gh/search/code?page=2>; rel=\"next\"",
                    )],
                    &json!({"total_count":2,"incomplete_results":false,"items":[{"repository":{"full_name":"octo/hello"},"path":"src/a.rs","sha":"a"}]}),
                ),
            ),
            step(
                |req| {
                    assert_eq!(
                        req.uri,
                        "https://example.test/gh/search/code?q=repo%3Aocto%2Fhello%20fix&page=2&per_page=30"
                    )
                },
                json_response(
                    200,
                    &json!({"total_count":2,"incomplete_results":true,"items":[]}),
                ),
            ),
        ]);
        let report = super::run(
            ids::SEARCH_CODE,
            json!({"owner":"octo","repo":"hello","query":"fix"}),
            &base,
            &mut send,
        )
        .expect("first page preserved");
        assert_eq!(report.value[0]["sha"], "a");
        let error = report.failure.expect("incomplete second page");
        assert_eq!(
            error.message(),
            "GitHub's search stopped early; there may be more matches"
        );
    }

    #[test]
    fn search_text_starts_with_the_scope_whatever_the_caller_types() {
        for (id, endpoint, kind) in [
            (ids::SEARCH_PRS, "issues", "%20is%3Apr"),
            (ids::SEARCH_ISSUES, "issues", "%20is%3Aissue"),
            (ids::SEARCH_REPOS, "repositories", ""),
            (ids::SEARCH_CODE, "code", ""),
            (ids::SEARCH_COMMITS, "commits", ""),
        ] {
            for (repo, scope) in [
                (None, "user%3Aocto"),
                (Some("hello"), "repo%3Aocto%2Fhello"),
            ] {
                if id == ids::SEARCH_REPOS && repo.is_some() {
                    continue;
                }
                for (query, words) in [("word NOT", "word%20NOT"), ("word \"", "word%20%22")] {
                    let uri = format!(
                        "https://api.github.com/search/{endpoint}?q={scope}%20{words}{kind}&page=1&per_page=30"
                    );
                    let mut send = scripted(vec![step(
                        move |request| assert_eq!(request.uri, uri),
                        json_response(
                            200,
                            &json!({"total_count":0,"incomplete_results":false,"items":[]}),
                        ),
                    )]);
                    let rows = super::run(
                        id,
                        json!({"owner":"octo","repo":repo,"query":query}),
                        &GITHUB_API,
                        &mut send,
                    )
                    .expect("scoped search");
                    assert_eq!(rows.value, json!([]));
                }
            }
        }
    }

    #[test]
    fn search_prs_and_issues_derive_repository_from_rest_url() {
        for (id, kind) in [(ids::SEARCH_PRS, "pr"), (ids::SEARCH_ISSUES, "issue")] {
            let uri = format!(
                "https://api.github.com/search/issues?q=repo%3Aocto%2Fhello%20fix%20is%3A{kind}&page=1&per_page=30"
            );
            let mut send = scripted(vec![step(
                move |request| assert_eq!(request.uri, uri),
                json_response(
                    200,
                    &json!({"total_count":1,"incomplete_results":false,"items":[{
                        "repository_url":"https://api.github.com/repos/octo/hello","number":7
                    }]}),
                ),
            )]);
            let rows = super::run(
                id,
                json!({"owner":"octo","repo":"hello","query":"fix","_cliOutput":"repository"}),
                &GITHUB_API,
                &mut send,
            )
            .expect("repository projection");
            assert_eq!(
                rows.value[0]["repository"],
                json!({"name":"hello","nameWithOwner":"octo/hello"})
            );
        }
    }

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn commit_hit(repo: &str) -> Value {
        json!({
            "repository": {"full_name": repo}, "sha": SHA, "commit": {"message": "fix"},
            "html_url": format!("https://example.test/{repo}/commit/{SHA}")
        })
    }

    fn commit_search(
        limit: usize,
        mut input: Value,
        pages: &[(Value, bool)],
        note: &str,
    ) -> String {
        let base = "https://example.test/gh";
        let settings = serde_json::from_value(json!({"baseUrl":base})).unwrap();
        input["owner"] = json!("moss");
        input["query"] = json!(SHA);
        input["_cliLimit"] = json!(limit);
        let uri = |page| {
            format!("{base}/search/commits?q=user%3Amoss%20{SHA}&page={page}&per_page={limit}")
        };
        let mut steps = Vec::new();
        for (index, (items, next)) in pages.iter().enumerate() {
            let expected = uri(index + 1);
            let body = json!({"total_count":2,"incomplete_results":false,"items":items});
            let reply = if *next {
                let link = format!("<{}>; rel=\"next\"", uri(index + 2));
                response_with_headers(200, &[("link", &link)], &body)
            } else {
                json_response(200, &body)
            };
            steps.push(step(move |req| assert_eq!(req.uri, expected), reply));
        }
        let mut stdout = Vec::new();
        let mut send = scripted(steps);
        let mut calls = 0;
        crate::report::STDERR.with_borrow_mut(String::clear);
        crate::typed::SearchCommits::run_with(
            serde_json::from_value(input).unwrap(),
            &settings,
            &mut |req| {
                calls += 1;
                send(req)
            },
            &mut stdout,
        )
        .expect("commit search");
        assert_eq!(calls, pages.len());
        crate::report::STDERR.with_borrow(|stderr| assert_eq!(stderr, note));
        String::from_utf8(stdout).unwrap()
    }

    #[test]
    fn native_commit_search_shows_each_repository_for_a_shared_sha() {
        let stone = commit_hit("moss/stone");
        let pebble = commit_hit("moss/pebble");
        let pages = [(json!([stone, pebble]), false)];
        let run = |input| commit_search(30, input, &pages, "");
        assert_eq!(
            run(json!({"_cliOutput":""})),
            format!("{SHA}\tfix\tmoss/stone\n{SHA}\tfix\tmoss/pebble\n")
        );
        let output = run(json!({"_cliOutput":"repository,sha,url"}));
        let rows: Vec<Value> = serde_json::from_str(&output).unwrap();
        assert_eq!(rows.len(), 2);
        for (row, hit) in rows.iter().zip([stone, pebble]) {
            assert_eq!(
                row["repository"]["fullName"],
                hit["repository"]["full_name"]
            );
            assert_eq!(row["sha"], SHA);
            assert_eq!(row["url"], hit["html_url"]);
        }
        assert_eq!(
            run(json!({"_cliOutput":"repository","_cliJq":".[].repository.fullName"})),
            "moss/stone\nmoss/pebble\n"
        );
    }

    #[test]
    fn native_commit_search_counts_distinct_pairs_across_pages_before_selecting_fields() {
        let stone = commit_hit("moss/stone");
        let pebble = commit_hit("moss/pebble");
        let mut duplicate = stone.clone();
        duplicate["html_url"] = json!("https://example.test/duplicate");
        let pages = [
            (json!([stone, duplicate]), true),
            (json!([duplicate, pebble]), false),
        ];
        let run = |fields| {
            let output = commit_search(2, json!({"_cliOutput":fields}), &pages, "");
            serde_json::from_str::<Value>(&output).unwrap()
        };
        assert_eq!(
            run("url"),
            json!([{"url":stone["html_url"]},{"url":pebble["html_url"]}])
        );
        assert_eq!(run("sha"), json!([{"sha":SHA},{"sha":SHA}]));
    }

    #[test]
    fn native_commit_search_stops_at_one_and_reports_the_limit() {
        let output = commit_search(
            1,
            json!({"_cliOutput":"sha"}),
            &[(json!([commit_hit("moss/stone")]), true)],
            "showing 1 of 2; -L goes to 100\n",
        );
        assert_eq!(
            serde_json::from_str::<Value>(&output).unwrap(),
            json!([{"sha":SHA}])
        );
    }

    #[test]
    fn native_commit_search_deduplicates_sha_without_numeric_id() {
        let uri = "https://api.github.com/search/commits?q=user%3Amoss%20fix&page=1&per_page=30";
        let mut send = scripted(vec![step(
            move |request| assert_eq!(request.uri, uri),
            json_response(
                200,
                &json!({"total_count":2,"incomplete_results":false,"items":[
                    {"sha":"abc","repository":{"full_name":"moss/pebble"}},
                    {"sha":"abc","repository":{"full_name":"moss/pebble"}}
                ]}),
            ),
        )]);
        let rows = super::run(
            ids::SEARCH_COMMITS,
            json!({"owner":"moss","query":"fix","_cliOutput":"sha"}),
            &GITHUB_API,
            &mut send,
        )
        .expect("commit result without id");
        assert_eq!(
            rows.value,
            json!([{"sha":"abc","author":null,"commit":null,"committer":null,"parents":null,
                "repository":{"fullName":"moss/pebble","description":"","id":"","name":"",
                    "isFork":false,"isPrivate":false,"url":"",
                    "owner":{"id":"","login":"app/","is_bot":true,"type":"","url":""}},
                "url":null}])
        );
    }
}
