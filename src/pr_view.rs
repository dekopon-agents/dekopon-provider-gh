use crate::{HttpError, ProviderError, Report, Request, Response, graphql, invalid_response};
use dekopon_provider_sdk::provider::endpoint::Base;
use serde_json::{Value, json};

const LINKED_FIELDS: [(&str, Option<&str>); 5] = [
    (
        "statusCheckRollup",
        Some("gh pr checks NUMBER -R OWNER/REPO"),
    ),
    ("commits", None),
    ("closingIssuesReferences", None),
    ("projectCards", None),
    ("projectItems", None),
];

pub(crate) fn needs_linked(fields: &str) -> bool {
    fields
        .split(',')
        .any(|field| LINKED_FIELDS.iter().any(|(linked, _)| field == *linked))
}

pub(crate) fn linked_help() -> String {
    let fields = LINKED_FIELDS.map(|(field, instead)| match instead {
        Some(command) => format!("{field} (or use {command})"),
        None => field.to_owned(),
    });
    format!(
        "These --json fields need {}, and one of them makes the whole read need it:\n  {}",
        crate::ids::PR_LINKED,
        fields.join(", ")
    )
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn rows(value: &Value) -> Result<&[Value], ProviderError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(invalid_response)
}

fn review_requests(report: &mut Report, requested: usize, visible: Vec<Value>) -> Value {
    let skipped = requested - visible.len();
    if skipped > 0 {
        let plural = if skipped == 1 { "" } else { "s" };
        report.add(&format!(
            "{skipped} requested reviewer{plural} left out: not a user or a team this login can see"
        ));
    }
    Value::Array(visible)
}

fn reviewers(raw: &Value, owner: &str, report: &mut Report) -> Result<Value, ProviderError> {
    let users = rows(&raw["requested_reviewers"])?;
    let teams = rows(&raw["requested_teams"])?;
    let mut result = Vec::new();
    for user in users {
        if user["type"] == "User" {
            result.push(json!({"__typename":"User","login":user["login"].as_str().ok_or_else(invalid_response)?}));
        }
    }
    for team in teams.iter().filter(|team| !team.is_null()) {
        let org = team["organization"]["login"].as_str().unwrap_or(owner);
        let slug = team["slug"].as_str().ok_or_else(invalid_response)?;
        result.push(json!({"__typename":"Team","name":team["name"].as_str().ok_or_else(invalid_response)?,"slug":format!("{org}/{slug}")}));
    }
    Ok(review_requests(report, users.len() + teams.len(), result))
}

pub(super) struct Target<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
    pub number: u32,
    pub classic: bool,
}

pub(super) fn expand(
    report: &mut Report,
    fields: &str,
    raw: &Value,
    target: Target<'_>,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<(), ProviderError> {
    let head = &raw["head"]["repo"];
    let merged = raw["merged"] == true;
    let mut remote = Vec::new();
    for field in fields.split(',') {
        report.value[field] = match field {
            "additions" | "deletions" => json!(raw[field].as_u64().ok_or_else(invalid_response)?),
            "changedFiles" => json!(raw["changed_files"].as_u64().ok_or_else(invalid_response)?),
            "fullDatabaseId" => json!(raw["id"].as_u64().ok_or_else(invalid_response)?.to_string()),
            "id" => json!(raw["node_id"].as_str().ok_or_else(invalid_response)?),
            "closed" => json!(raw["state"] == "closed"),
            "maintainerCanModify" => json!(
                raw["maintainer_can_modify"]
                    .as_bool()
                    .ok_or_else(invalid_response)?
            ),
            "headRepository" if head.is_null() => Value::Null,
            "headRepository" => {
                json!({"id":head["node_id"],"name":head["name"],"nameWithOwner":head["full_name"]})
            }
            "isCrossRepository"
                if head["id"].is_number() && raw["base"]["repo"]["id"].is_number() =>
            {
                json!(head["id"] != raw["base"]["repo"]["id"])
            }
            "milestone" if raw["milestone"].is_null() => Value::Null,
            "milestone" => {
                let milestone = &raw["milestone"];
                json!({
                    "number": milestone["number"],
                    "title": milestone["title"],
                    "description": text(&milestone["description"]),
                    "dueOn": milestone["due_on"]
                })
            }
            "mergeable" => Value::from(match raw["mergeable"].as_bool() {
                Some(true) => "MERGEABLE",
                Some(false) => "CONFLICTING",
                None => "UNKNOWN",
            }),
            "mergeStateStatus" => json!(
                raw["mergeable_state"]
                    .as_str()
                    .unwrap_or("unknown")
                    .to_ascii_uppercase()
            ),
            "mergeCommit" | "potentialMergeCommit" => {
                if (field == "mergeCommit") == merged {
                    raw["merge_commit_sha"]
                        .as_str()
                        .map(|oid| json!({"oid": oid}))
                        .unwrap_or_default()
                } else {
                    Value::Null
                }
            }
            "reviewRequests"
                if rows(&raw["requested_reviewers"])?.len()
                    + rows(&raw["requested_teams"])?.len()
                    <= 1 =>
            {
                let owner = raw["base"]["repo"]["owner"]["login"]
                    .as_str()
                    .unwrap_or(target.owner);
                reviewers(raw, owner, report)?
            }
            "labels" => {
                let labels = rows(&raw["labels"])?;
                report.shown("labels", crate::MAX_REST_PAGE, labels.len());
                Value::Array(
                    labels
                        .iter()
                        .take(crate::MAX_REST_PAGE)
                        .map(|label| {
                            json!({
                                "id": label["node_id"],
                                "name": label["name"],
                                "description": text(&label["description"]),
                                "color": label["color"]
                            })
                        })
                        .collect(),
                )
            }
            "body" if raw["body"].is_null() => json!(""),
            "projectCards" if !target.classic => Value::Null,
            "headRepositoryOwner" if head["owner"]["type"] == "Organization" => {
                json!({"id":head["owner"]["node_id"],"login":head["owner"]["login"]})
            }
            "mergedBy" if raw["merged_by"].is_null() => Value::Null,
            "autoMergeRequest" if raw["auto_merge"].is_null() => Value::Null,
            "assignees" if raw["assignees"].as_array().is_some_and(Vec::is_empty) => json!([]),
            _ if fragment(field).is_some() => {
                remote.push(field);
                continue;
            }
            _ => continue,
        };
    }
    if remote.is_empty() {
        return Ok(());
    }
    let has_projects = remote.contains(&"projectItems");
    remote.retain(|field| *field != "projectItems");
    let mut first = if remote.is_empty() {
        json!({})
    } else {
        fetch(&remote, None, &target, raw, base, send, report)?
    };
    if has_projects {
        first["projectItems"] =
            fetch(&["projectItems"], None, &target, raw, base, send, report)?["projectItems"]
                .take();
        remote.push("projectItems");
    }
    for field in remote {
        let mut page = first.get(field).ok_or_else(invalid_response)?;
        let mut next_page;
        let mut cursors = std::collections::HashSet::new();
        let mut value = export(field, page, report)?;
        if matches!(field, "commits" | "latestReviews") {
            let count = rows(&value)?.len();
            if count > 100 {
                return Err(invalid_response());
            }
            if page["pageInfo"]["hasNextPage"]
                .as_bool()
                .ok_or_else(invalid_response)?
            {
                report.first_page(
                    if field == "commits" {
                        "commits"
                    } else {
                        "latest reviews"
                    },
                    count,
                );
            }
        }
        while let Some(cursor) = next_cursor(field, page)? {
            if cursors.len() >= 29 || !cursors.insert(cursor.to_owned()) {
                return Err(ProviderError::new(
                    "request-ceiling",
                    "pull request connection exceeds its page ceiling or repeats a cursor",
                ));
            }
            next_page = fetch(&[field], Some(cursor), &target, raw, base, send, report)?;
            page = next_page.get(field).ok_or_else(invalid_response)?;
            value
                .as_array_mut()
                .ok_or_else(invalid_response)?
                .extend(rows(&export(field, page, report)?)?.iter().cloned());
        }
        report.value[field] = value;
    }
    Ok(())
}

fn fragment(field: &str) -> Option<&'static str> {
    Some(match field {
        "reviewRequests" => {
            "reviewRequests(first:100){nodes{requestedReviewer{__typename ... on User{login} ... on Team{organization{login} name slug}}}}"
        }
        "reviewDecision" => "reviewDecision",
        "isCrossRepository" => "isCrossRepository",
        "author" => "author{login ... on User{id name}}",
        "mergedBy" => "mergedBy{login ... on User{id name}}",
        "headRepositoryOwner" => "headRepositoryOwner{id login ... on User{name}}",
        "autoMergeRequest" => {
            "autoMergeRequest{authorEmail commitBody commitHeadline mergeMethod enabledAt enabledBy{login ... on User{id name}}}"
        }
        "assignees" => "assignees(first:100){nodes{id login name databaseId}}",
        "reactionGroups" => "reactionGroups{content users{totalCount}}",
        "projectCards" => "projectCards(first:100){nodes{project{name} column{name}}}",
        "projectItems" => {
            "projectItems(first:100,after:$cursor){nodes{project{title} status:fieldValueByName(name:\"Status\"){... on ProjectV2ItemFieldSingleSelectValue{optionId name}}} pageInfo{endCursor hasNextPage}}"
        }
        "closingIssuesReferences" => {
            "closingIssuesReferences(first:100,after:$cursor){nodes{id number url repository{id name owner{id login}}} pageInfo{endCursor hasNextPage}}"
        }
        "commits" => {
            "commits(first:100){nodes{commit{oid messageBody messageHeadline committedDate authoredDate authors(first:100){nodes{name email user{id login}}}}} pageInfo{hasNextPage}}"
        }
        "comments" => {
            "comments(first:100,after:$cursor){nodes{id author{login} authorAssociation body createdAt includesCreatedEdit isMinimized minimizedReason reactionGroups{content users{totalCount}} url viewerDidAuthor} pageInfo{endCursor hasNextPage}}"
        }
        "reviews" => {
            "reviews(first:100,after:$cursor){nodes{id author{login} authorAssociation submittedAt body state commit{oid} reactionGroups{content users{totalCount}}} pageInfo{endCursor hasNextPage}}"
        }
        "latestReviews" => {
            "latestReviews(first:100){nodes{author{login} authorAssociation submittedAt body state} pageInfo{hasNextPage}}"
        }
        "statusCheckRollup" => {
            "statusCheckRollup:commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100,after:$cursor){nodes{__typename ... on StatusContext{context state targetUrl startedAt:createdAt} ... on CheckRun{name checkSuite{workflowRun{workflow{name}}} status conclusion startedAt completedAt detailsUrl}} pageInfo{endCursor hasNextPage}}}}}}"
        }
        _ => return None,
    })
}

fn fetch(
    fields: &[&str],
    cursor: Option<&str>,
    target: &Target<'_>,
    raw: &Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    report: &mut Report,
) -> Result<Value, ProviderError> {
    let selections = fields
        .iter()
        .map(|f| fragment(f).ok_or_else(invalid_response))
        .collect::<Result<Vec<_>, _>>()?
        .join(" ");
    let mut vars = json!({"owner":target.owner,"repo":target.repo,"number":target.number});
    let page_var = if selections.contains("$cursor") {
        vars["cursor"] = json!(cursor);
        ", $cursor:String"
    } else {
        ""
    };
    let document = format!(
        "query PullView($owner:String!, $repo:String!, $number:Int!{page_var}) {{ repository(owner:$owner,name:$repo) {{ pullRequest(number:$number) {{ id number headRefOid {selections} }} }} }}"
    );
    let envelope = graphql::request(&document, &vars, &graphql::api_base(base)?, send, Ok)?;
    if fields == ["projectItems"] && cursor.is_none() && !envelope.errors.is_empty() {
        let data = envelope.data.as_ref();
        let unsupported = |err: &Value| {
            err["extensions"]["code"] == "undefinedField"
                && err["extensions"]["fieldName"] == "projectItems"
                && err["extensions"]["typeName"] == "PullRequest"
        };
        let schema_or_scope_error = data.is_none_or(Value::is_null)
            && envelope.errors.iter().all(|err| {
                let message = text(&err["message"]);
                (err["type"] == "INSUFFICIENT_SCOPES"
                    && message
                        .contains("field requires one of the following scopes: ['read:project']"))
                    || unsupported(err)
            });
        let project_field_denied = envelope.errors.iter().all(|err| {
            err["type"] == "FORBIDDEN"
                && err["path"].as_array().is_some_and(|path| {
                    path.starts_with(&[
                        json!("repository"),
                        json!("pullRequest"),
                        json!("projectItems"),
                    ])
                })
        });
        if schema_or_scope_error || project_field_denied {
            if let Some(data) = data.filter(|data| !data.is_null()) {
                validate_target(&data["repository"]["pullRequest"], target, raw)?;
            } else if project_field_denied {
                return Err(invalid_response());
            }
            report.add(
                if schema_or_scope_error && envelope.errors.iter().any(unsupported) {
                    "this server does not support projectItems"
                } else {
                    "this login may not read projects; projectItems is empty for that reason"
                },
            );
            return Ok(json!({"projectItems":{"nodes":[],"pageInfo":{"hasNextPage":false}}}));
        }
    }
    let mut data = envelope.complete()?;
    let pr = data["repository"]["pullRequest"].take();
    validate_target(&pr, target, raw)?;
    Ok(pr)
}

fn validate_target(pr: &Value, target: &Target<'_>, raw: &Value) -> Result<(), ProviderError> {
    if pr["number"] != target.number || (!raw["node_id"].is_null() && pr["id"] != raw["node_id"]) {
        return Err(invalid_response());
    }
    if pr["headRefOid"] != raw["head"]["sha"] {
        if !pr["headRefOid"].as_str().is_some_and(crate::is_sha) {
            return Err(invalid_response());
        }
        return Err(ProviderError::read_changed(
            "the pull request got a new commit while it was being read; run it again",
        ));
    }
    Ok(())
}

fn check_contexts(v: &Value) -> &Value {
    &v["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]
}

fn next_cursor<'a>(field: &str, v: &'a Value) -> Result<Option<&'a str>, ProviderError> {
    let c = match field {
        "reviews" | "comments" | "closingIssuesReferences" | "projectItems" => v,
        "statusCheckRollup" if !check_contexts(v).is_null() => check_contexts(v),
        _ => return Ok(None),
    };
    let info = &c["pageInfo"];
    if !info["hasNextPage"].as_bool().ok_or_else(invalid_response)? {
        return Ok(None);
    }
    Ok(Some(
        info["endCursor"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 2048)
            .ok_or_else(invalid_response)?,
    ))
}

fn ghost() -> Value {
    json!({"login":"ghost","is_bot":false})
}

fn bot(login: &str) -> Value {
    json!({"is_bot":true,"login":format!("app/{login}")})
}

fn user(v: &Value, id: &Value) -> Value {
    json!({"is_bot":false,"id":id,"login":v["login"],"name":text(&v["name"])})
}

fn actor(v: &Value) -> Value {
    if v["id"].is_null() {
        bot(text(&v["login"]))
    } else {
        user(v, &v["id"])
    }
}

pub(crate) fn rest_author(v: &Value, fields: &str) -> Value {
    if !fields.split(',').any(|field| field == "author") {
        return v["login"]
            .as_str()
            .map(|login| json!({"login":login}))
            .unwrap_or_default();
    }
    if v.is_null() {
        return ghost();
    }
    if v["type"] == "Bot" {
        let login = text(&v["login"]);
        return bot(login.strip_suffix("[bot]").unwrap_or(login));
    }
    user(v, &v["node_id"])
}

pub(crate) fn rest_labels(v: &Value, fields: &str) -> Vec<Value> {
    let mut labels = v.as_array().cloned().unwrap_or_default();
    if fields.split(',').any(|field| field == "labels") {
        for label in &mut labels {
            if let Some(id) = label.get("node_id") {
                label["id"] = id.clone();
            }
        }
    }
    labels
}

fn reactions(v: &Value) -> Value {
    json!(
        v.as_array()
            .into_iter()
            .flatten()
            .filter(|g| g["users"]["totalCount"].as_u64().unwrap_or(0) > 0)
            .collect::<Vec<_>>()
    )
}

fn export(field: &str, v: &Value, report: &mut Report) -> Result<Value, ProviderError> {
    match field {
        "author" if v.is_null() => return Ok(ghost()),
        "author" => return Ok(actor(v)),
        "mergedBy" => return Ok(if v.is_null() { Value::Null } else { actor(v) }),
        "autoMergeRequest" => {
            let mut result = v.clone();
            if !v.is_null() {
                result["enabledBy"] = actor(&v["enabledBy"])
            }
            return Ok(result);
        }
        "headRepositoryOwner" => {
            let mut result = json!({"login":text(&v["login"])});
            for k in ["id", "name"] {
                if !text(&v[k]).is_empty() {
                    result[k] = v[k].clone()
                }
            }
            return Ok(result);
        }
        "reviewDecision" => return Ok(json!(text(v))),
        "isCrossRepository" => return v.as_bool().map(|b| json!(b)).ok_or_else(invalid_response),
        "reactionGroups" => return Ok(reactions(v)),
        "statusCheckRollup" if rows(&v["nodes"])?.is_empty() => return Ok(Value::Null),
        "statusCheckRollup" if check_contexts(v).is_null() => return Ok(json!([])),
        _ => {}
    }
    let nodes = if field == "statusCheckRollup" {
        &check_contexts(v)["nodes"]
    } else {
        &v["nodes"]
    };
    let mut values = Vec::new();
    let nodes = rows(nodes)?;
    for node in nodes {
        let mut item = node.clone();
        match field {
            "reviewRequests" => {
                let reviewer = &node["requestedReviewer"];
                item = match reviewer["__typename"].as_str() {
                    Some("User") => json!({"__typename":"User","login":reviewer["login"]}),
                    Some("Team") => {
                        json!({"__typename":"Team","name":reviewer["name"],"slug":format!("{}/{}",text(&reviewer["organization"]["login"]),text(&reviewer["slug"]))})
                    }
                    _ => continue,
                };
            }
            "statusCheckRollup" if node["__typename"] == "CheckRun" => {
                item.as_object_mut()
                    .ok_or_else(invalid_response)?
                    .remove("checkSuite");
                item["workflowName"] =
                    json!(text(&node["checkSuite"]["workflowRun"]["workflow"]["name"]));
                item["conclusion"] = json!(text(&node["conclusion"]));
                for k in ["startedAt", "completedAt"] {
                    if item[k].is_null() {
                        item[k] = json!("0001-01-01T00:00:00Z")
                    }
                }
                item["detailsUrl"] = json!(text(&node["detailsUrl"]));
            }
            "statusCheckRollup" => item["targetUrl"] = json!(text(&node["targetUrl"])),
            "projectItems" if node.is_null() => continue,
            "projectItems" => {
                item = json!({"title":node["project"]["title"],"status":{"optionId":text(&node["status"]["optionId"]),"name":text(&node["status"]["name"])}})
            }
            "projectCards" => {
                item = json!({"project":{"name":text(&node["project"]["name"])},"column":{"name":text(&node["column"]["name"])}})
            }
            "commits" => {
                item = node["commit"].clone();
                let authors = rows(&item["authors"]["nodes"])?
                    .iter()
                    .map(|author| {
                        json!({
                            "name": text(&author["name"]),
                            "email": text(&author["email"]),
                            "login": text(&author["user"]["login"]),
                            "id": text(&author["user"]["id"])
                        })
                    })
                    .collect();
                item["authors"] = Value::Array(authors);
            }
            "comments" | "reviews" | "latestReviews" => {
                item["reactionGroups"] = reactions(&node["reactionGroups"]);
                item["author"] = json!({"login":text(&node["author"]["login"])});
                if field == "comments" {
                    item["minimizedReason"] = json!(text(&node["minimizedReason"]));
                } else {
                    item["includesCreatedEdit"] = json!(false);
                    item["id"] = json!(text(&node["id"]));
                    item["commit"] = json!({"oid":text(&node["commit"]["oid"])});
                }
            }
            "assignees" => item["name"] = json!(text(&node["name"])),
            _ => {}
        }
        values.push(item);
    }
    Ok(if field == "reviewRequests" {
        review_requests(report, nodes.len(), values)
    } else {
        Value::Array(values)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{assert_standard_headers, capability, json_response};
    use crate::{GITHUB_API, invoke_with};

    #[test]
    fn recorded_pull_matches_all_46_fields_exported_by_gh_v2_107_0() {
        let detail: Value = serde_json::from_str(include_str!(
            "../tests/cassettes/gh/0001-GET-repos-dekopon-agents-dekopon-provider-gh-pulls-14.json"
        ))
        .unwrap();
        let mut fixture: Value =
            serde_json::from_str(include_str!("../tests/cassettes/pr-view-14.json")).unwrap();
        for field in ["commits", "latestReviews"] {
            fixture["graph"]["data"]["repository"]["pullRequest"][field]["pageInfo"] =
                json!({"hasNextPage":false});
        }
        let expected = fixture["expected"].as_object().unwrap();
        assert_eq!(expected.len(), 46);
        let fields = expected
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(",");
        let mut calls = 0;
        let result=invoke_with(&capability(crate::ids::PR_LINKED),json!({"owner":"dekopon-agents","repo":"dekopon-provider-gh","number":14,"_cli":fields}),|req| {
            calls+=1;
            assert_standard_headers(&req);
            let reply=match calls {
                1=>{assert_eq!((req.method.as_str(), req.uri.as_str()),("GET","https://api.github.com/repos/dekopon-agents/dekopon-provider-gh/pulls/14"));&detail["response"]["body"]["json"]}
                2=>{assert_eq!((req.method.as_str(),req.uri.as_str()),("GET","https://api.github.com/repos/dekopon-agents/dekopon-provider-gh/pulls/14/files?per_page=100"));&fixture["files"]}
                3|4=>{
                    assert_eq!((req.method.as_str(),req.uri.as_str()),("POST","https://api.github.com/graphql"));
                    let body:Value=serde_json::from_slice(&req.body).unwrap();
                    assert_eq!(body["variables"],json!({"owner":"dekopon-agents","repo":"dekopon-provider-gh","number":14,"cursor":null}));
                    let q=body["query"].as_str().unwrap();
                    assert_eq!(q.contains("projectItems"),calls==4);
                    if calls==4 {return json_response(200,&json!({"errors":[{"type":"INSUFFICIENT_SCOPES","message":"field requires one of the following scopes: ['read:project']"}]}))}
                    &fixture["graph"]
                }
                _=>panic!("unexpected request"),
            };
            json_response(200,reply)
        }).unwrap();
        assert_eq!(calls, 4);
        assert_eq!(
            crate::output::select(&result, &fields, false),
            fixture["expected"]
        );
        assert_eq!(
            crate::output::fields("pr", "view")
                .unwrap()
                .split(',')
                .collect::<std::collections::BTreeSet<_>>(),
            expected.keys().map(String::as_str).collect()
        );
    }

    #[test]
    fn single_review_request_and_merge_lifecycle_fields_use_the_detail_response() {
        let target = || Target {
            owner: "octo",
            repo: "hello",
            number: 7,
            classic: false,
        };
        for (merged, state, sha) in [
            (false, "open", Some("test")),
            (false, "closed", Some("test")),
            (true, "closed", Some("landed")),
            (false, "open", None),
        ] {
            let raw = json!({"state":state,"merged":merged,"merge_commit_sha":sha,"requested_reviewers":[],"requested_teams":[{"name":"Reviewers","slug":"reviewers"}]});
            let mut result = Report::from(json!({}));
            expand(
                &mut result,
                "reviewRequests,closed,mergeCommit,potentialMergeCommit",
                &raw,
                target(),
                &GITHUB_API,
                &mut |_| panic!("extra HTTP"),
            )
            .unwrap();
            let result = result.complete().unwrap();
            assert_eq!(
                result["reviewRequests"],
                json!([{"__typename":"Team","slug":"octo/reviewers","name":"Reviewers"}])
            );
            assert_eq!(result["closed"], state == "closed");
            for (key, wanted) in [("mergeCommit", merged), ("potentialMergeCommit", !merged)] {
                assert_eq!(
                    result[key],
                    if wanted {
                        sha.map(|oid| json!({"oid":oid})).unwrap_or_default()
                    } else {
                        Value::Null
                    }
                );
            }
        }
    }

    #[test]
    fn mixed_requests_keep_upstream_order_and_deleted_forks_use_github_identity() {
        let raw = json!({"node_id":"PR","head":{"sha":"abc","repo":null},"requested_reviewers":[{"type":"User","login":"alice"}],"requested_teams":[{"name":"Reviewers","slug":"reviewers"}]});
        let target = Target {
            owner: "octo",
            repo: "hello",
            number: 7,
            classic: false,
        };
        let mut result = Report::from(json!({}));
        let mut calls = 0;
        expand(&mut result,"reviewRequests,headRepository,isCrossRepository",&raw,target,&GITHUB_API,&mut |req|{
            calls+=1;
            assert_standard_headers(&req);
            assert_eq!(req.uri,"https://api.github.com/graphql");
            let body:Value=serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["variables"],json!({"owner":"octo","repo":"hello","number":7}));
            json_response(200,&json!({"data":{"repository":{"pullRequest":{"id":"PR","headRefOid":"abc","number":7,"isCrossRepository":true,"reviewRequests":{"nodes":[{"requestedReviewer":{"__typename":"Team","name":"Reviewers","organization":{"login":"octo"},"slug":"reviewers"}},{"requestedReviewer":{"__typename":"User","login":"alice"}}]}}}}}))
        }).unwrap();
        assert_eq!(calls, 1);
        assert_eq!(
            result.complete().unwrap(),
            json!({"reviewRequests":[{"__typename":"Team","name":"Reviewers","slug":"octo/reviewers"},{"__typename":"User","login":"alice"}],"headRepository":null,"isCrossRepository":true})
        );
    }
    #[test]
    fn project_scope_fallback_preserves_repository_denials_and_page_identity() {
        let target = Target {
            owner: "octo",
            repo: "hello",
            number: 7,
            classic: true,
        };
        let base = Base::parse("https://enterprise.example/api/v3").unwrap();
        let raw = json!({"node_id":"PR","head":{"sha":"abc"}});
        let path = json!(["repository", "pullRequest", "projectItems"]);
        for (error_path, head, error) in [
            (json!(["repository"]), "abc", Some("graphql-error")),
            (path.clone(), "another", Some("invalid-response")),
            (path, "abc", None),
        ] {
            let mut report = Report::from(json!({}));
            let mut calls = 0;
            let result = fetch(
                &["projectItems"],
                None,
                &target,
                &raw,
                &base,
                &mut |req| {
                    calls += 1;
                    assert_standard_headers(&req);
                    assert_eq!(req.uri, "https://enterprise.example/api/graphql");
                    json_response(
                        200,
                        &json!({
                            "data":{"repository":{"pullRequest":{"number":7,"id":"PR","headRefOid":head}}},
                            "errors":[{"type":"FORBIDDEN","path":error_path,"message":"Resource not accessible by integration"}]
                        }),
                    )
                },
                &mut report,
            );
            assert_eq!(calls, 1);
            if let Some(code) = error {
                assert_eq!(result.unwrap_err().code(), code);
            } else {
                assert_eq!(result.unwrap()["projectItems"]["nodes"], json!([]));
                assert_eq!(
                    report.complete().unwrap()["note"],
                    "this login may not read projects; projectItems is empty for that reason"
                );
            }
        }
    }

    #[test]
    fn paginated_reviews_keep_cursor_values_out_of_the_query_and_check_each_head() {
        let raw = json!({"node_id":"PR","head":{"sha":"abc"}});
        for end_head in ["abc", "changed"] {
            let target = Target {
                owner: "octo",
                repo: "hello",
                number: 7,
                classic: false,
            };
            let mut result = Report::from(json!({}));
            let mut count = 0;
            let read = expand(
                &mut result,
                "reviews",
                &raw,
                target,
                &GITHUB_API,
                &mut |req| {
                    count += 1;
                    assert_standard_headers(&req);
                    assert_eq!(req.uri, "https://api.github.com/graphql");
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    assert_eq!(
                        body["variables"]["cursor"],
                        if count == 1 {
                            Value::Null
                        } else {
                            json!("next-review")
                        }
                    );
                    assert!(!body["query"].as_str().unwrap().contains("next-review"));
                    json_response(
                        200,
                        &json!({"data":{"repository":{"pullRequest":{
                            "id":"PR","number":7,"headRefOid":if count==1 {"abc"}else{end_head},
                            "reviews":{"nodes":[{"id":format!("R{count}")}],"pageInfo":{"hasNextPage":count==1,"endCursor":"next-review"}}
                        }}}}),
                    )
                },
            );
            assert_eq!(count, 2);
            if end_head == "abc" {
                read.unwrap();
                assert_eq!(result.value["reviews"][1]["id"], "R2");
            } else {
                assert!(read.is_err())
            }
        }
    }
}
