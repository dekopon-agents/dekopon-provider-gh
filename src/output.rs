use serde_json::{Map, Value, json};

use crate::error::ProviderError;

const DIR_CAP_SENTENCE: &str =
    "listing stops at 1000 entries; GitHub lists at most 1000 per directory";

pub(crate) const PR: &str = "assignees,author,baseRefName,baseRefOid,body,closedAt,createdAt,headRefName,headRefOid,isDraft,labels,mergedAt,number,state,title,updatedAt,url";
pub(crate) const ISSUE: &str =
    "assignees,author,body,closedAt,createdAt,labels,number,state,title,updatedAt,url";
pub(crate) const REPO: &str = "createdAt,defaultBranchRef,description,isArchived,isFork,isPrivate,name,nameWithOwner,owner,pushedAt,updatedAt,url,visibility";
pub(crate) const RELEASE: &str = "tagName,publishedAt,isDraft,isPrerelease";
pub(crate) const FILE: &str =
    "name,path,gitSHA,size,url,htmlUrl,gitUrl,downloadUrl,type,encoding,content";
pub(crate) const DIR: &str = "name,path,type,gitSHA,size";
pub(crate) const SEARCH_PR: &str = "assignees,author,body,closedAt,createdAt,isDraft,labels,number,repository,state,title,updatedAt,url";
pub(crate) const SEARCH_ISSUE: &str =
    "assignees,author,body,closedAt,createdAt,labels,number,repository,state,title,updatedAt,url";
pub(crate) const SEARCH_REPO: &str = "createdAt,defaultBranch,description,fullName,isArchived,isFork,isPrivate,language,name,owner,pushedAt,stargazersCount,updatedAt,url,visibility";
pub(crate) const SEARCH_CODE: &str = "path,repository,sha,textMatches,url";
pub(crate) const SEARCH_COMMIT: &str = "author,commit,committer,parents,repository,sha,url";
pub(crate) const CHECKS: &str =
    "bucket,completedAt,description,event,link,name,startedAt,state,workflow";

pub(crate) fn fields(area: &str, verb: &str) -> Option<String> {
    let common = match (area, verb) {
        ("workflow", "list") => crate::workflows::FIELDS,
        ("cache", "list") => crate::caches::FIELDS,
        ("run", "list") => crate::actions::LIST_FIELDS,
        ("run", "view") => crate::actions::READ_FIELDS,
        ("auth", "status") => "limit,remaining,reset,limits,tokenExpiration,scopes",
        ("pr", "list" | "view") => PR,
        ("issue", "list" | "view") => ISSUE,
        ("repo", "view" | "list") => REPO,
        ("release", "list") => RELEASE,
        ("repo", "read-file") => FILE,
        ("repo", "read-dir") => DIR,
        ("search", "prs") => SEARCH_PR,
        ("search", "issues") => SEARCH_ISSUE,
        ("search", "repos") => SEARCH_REPO,
        ("search", "code") => SEARCH_CODE,
        ("search", "commits") => SEARCH_COMMIT,
        ("pr", "checks") => CHECKS,
        _ => return None,
    };
    let mut result = common.to_owned();
    match (area, verb) {
        ("pr", "view") => result.push_str(",files,reviews,latestReviews,comments,additions,autoMergeRequest,changedFiles,closed,closingIssuesReferences,commits,deletions,fullDatabaseId,headRepository,headRepositoryOwner,id,isCrossRepository,maintainerCanModify,mergeCommit,mergeStateStatus,mergeable,mergedBy,milestone,potentialMergeCommit,projectCards,projectItems,reactionGroups,reviewDecision,reviewRequests,statusCheckRollup"),
        ("issue", "view") => result.push_str(",comments"),
        _ => {}
    }
    Some(result)
}

pub(crate) fn selection_limit(id: &str) -> usize {
    match id {
        crate::ids::PR_READ | crate::ids::PR_LINKED => 1024,
        crate::ids::PR_DIFF => 0,
        _ => 512,
    }
}

pub(crate) fn validate_selection(
    id: &str,
    selection: Option<&Value>,
    kind: Option<&Value>,
) -> Result<(), ProviderError> {
    if selection.is_none() && kind.is_some() {
        return Err(crate::invalid_input());
    }
    let Some(selection) = selection else {
        return Ok(());
    };
    let Value::String(selection) = selection else {
        return Err(crate::invalid_input());
    };
    let (area, verb) = match (id, kind.and_then(Value::as_str)) {
        (crate::ids::PR_DIFF, None) if selection.is_empty() => return Ok(()),
        ("gh.workflow.list", None) => ("workflow", "list"),
        ("gh.cache.list", None) => ("cache", "list"),
        ("gh.run.list", None) => ("run", "list"),
        ("gh.run.read", None) => ("run", "view"),
        ("gh.auth.status", None) => ("auth", "status"),
        ("gh.repo.read", None) => ("repo", "view"),
        ("gh.repo.list", None) => ("repo", "list"),
        (crate::ids::RELEASE_LIST, None) => ("release", "list"),
        ("gh.content.read", Some("read-file")) => ("repo", "read-file"),
        ("gh.content.read", Some("read-dir")) => ("repo", "read-dir"),
        ("gh.pull-request.read" | "gh.pull-request.read-linked", None) => ("pr", "view"),
        ("gh.pull-request.status", None) => ("pr", "checks"),
        ("gh.pull-request.list", None) => ("pr", "list"),
        ("gh.issue.read", None) => ("issue", "view"),
        ("gh.issue.list", None) => ("issue", "list"),
        ("gh.search.prs", None) => ("search", "prs"),
        ("gh.search.issues", None) => ("search", "issues"),
        ("gh.search.repos", None) => ("search", "repos"),
        ("gh.search.code", None) => ("search", "code"),
        ("gh.search.commits", None) => ("search", "commits"),
        _ => return Err(crate::invalid_input()),
    };
    let allowed = fields(area, verb).ok_or_else(crate::invalid_input)?;
    if (id == crate::ids::PR_READ && crate::pr_view::needs_linked(selection))
        || (id == crate::ids::PR_LINKED && !crate::pr_view::needs_linked(selection))
        || selection.len() > selection_limit(id)
        || (!selection.is_empty() && {
            let mut seen = std::collections::HashSet::new();
            selection
                .split(',')
                .any(|field| !allowed.split(',').any(|entry| field == entry) || !seen.insert(field))
        })
    {
        return Err(crate::invalid_input());
    }
    Ok(())
}

pub(crate) fn select(value: &Value, fields: &str, list: bool) -> Value {
    let select_one = |item: &Value| {
        let mut selected = Map::new();
        for field in fields.split(',') {
            let alias = match field {
                "headRefName" => "headRef",
                "headRefOid" => "headSha",
                "baseRefName" => "baseRef",
                "baseRefOid" => "baseSha",
                "isDraft" => "draft",
                _ => field,
            };
            let mut value = item
                .get(field)
                .or_else(|| item.get(alias))
                .cloned()
                .unwrap_or(Value::Null);
            if matches!(field, "author" | "owner") && value.is_string() {
                value = json!({"login": value});
            }
            selected.insert(field.to_owned(), value);
        }
        Value::Object(selected)
    };
    if list {
        Value::Array(
            value
                .as_array()
                .map_or_else(Vec::new, |rows| rows.iter().map(select_one).collect()),
        )
    } else {
        select_one(value)
    }
}

pub(crate) fn render(
    id: &str,
    input: &Value,
    value: &Value,
    selection: &str,
) -> Result<String, ProviderError> {
    if id == crate::ids::PR_STATUS {
        let checks = value["checks"]
            .as_array()
            .ok_or_else(crate::invalid_response)?;
        if !selection.is_empty() {
            return serde_json::to_string(&select(&Value::Array(checks.clone()), selection, true))
                .map(|text| format!("{text}\n"))
                .map_err(|_| crate::invalid_response());
        }
        let mut text = String::new();
        for check in checks {
            let bucket = check["bucket"]
                .as_str()
                .ok_or_else(crate::invalid_response)?;
            let printed_bucket = if bucket == "cancel" {
                "cancelled"
            } else {
                bucket
            };
            text.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\n",
                check["name"].as_str().ok_or_else(crate::invalid_response)?,
                printed_bucket,
                check_duration(check)?,
                check["link"].as_str().ok_or_else(crate::invalid_response)?,
                check["description"]
                    .as_str()
                    .ok_or_else(crate::invalid_response)?
            ));
        }
        return Ok(text);
    }
    let list = matches!(
        id,
        "gh.pull-request.list"
            | "gh.issue.list"
            | "gh.repo.list"
            | crate::ids::RELEASE_LIST
            | "gh.search.prs"
            | "gh.search.issues"
            | "gh.search.repos"
            | "gh.search.code"
            | "gh.search.commits"
    ) || (id == "gh.content.read" && input.get("_cliKind") == Some(&json!("read-dir")));
    if id == "gh.content.read" {
        let path = value["path"].as_str().ok_or_else(crate::invalid_response)?;
        let message = match (list, value["type"].as_str()) {
            (true, Some("dir")) | (false, Some("file")) => None,
            (false, Some("dir")) => Some(format!("{path} is a folder; use gh repo read-dir")),
            (true, Some("file")) => Some(format!("{path} is a file; use gh repo read-file")),
            (false, Some(kind @ ("symlink" | "submodule"))) => {
                Some(format!("{path} is a {kind}, not a file"))
            }
            _ => return Err(crate::invalid_response()),
        };
        if let Some(message) = message {
            return Err(ProviderError::new("invalid-request", message));
        }
    }
    let source = match id {
        "gh.pull-request.list" => &value["pullRequests"],
        "gh.issue.list" => &value["issues"],
        "gh.repo.list" => &value["repositories"],
        crate::ids::RELEASE_LIST => &value["releases"],
        "gh.content.read" if list => &value["entries"],
        _ => value,
    };
    if list && !source.is_array() {
        return Err(crate::invalid_response());
    }
    let cut_listing = id == "gh.content.read" && list && value["entriesTruncated"] == true;
    if cut_listing && !selection.is_empty() {
        return Err(ProviderError::new("incomplete-results", DIR_CAP_SENTENCE));
    }
    if !selection.is_empty() {
        return serde_json::to_string(&select(source, selection, list))
            .map(|text| format!("{text}\n"))
            .map_err(|_| crate::invalid_response());
    }
    if id == crate::ids::AUTH_STATUS {
        return serde_json::to_string(source)
            .map(|text| format!("{text}\n"))
            .map_err(|_| crate::invalid_response());
    }
    if id == "gh.content.read" && !list {
        let text = source["content"]
            .as_str()
            .ok_or_else(crate::invalid_response)?;
        return Ok(text.to_owned());
    }
    if matches!(id, crate::ids::PR_READ | crate::ids::ISSUE_READ) {
        let state = match source["state"]
            .as_str()
            .ok_or_else(crate::invalid_response)?
        {
            "OPEN" if source["isDraft"] == true => "DRAFT",
            state => state,
        };
        let mut output = format!(
            "title:\t{}\nstate:\t{state}\nauthor:\t{}\nurl:\t{}\n--\n{}\n",
            source["title"]
                .as_str()
                .ok_or_else(crate::invalid_response)?,
            source["author"]["login"].as_str().unwrap_or("-"),
            source["url"].as_str().unwrap_or("-"),
            source["body"].as_str().unwrap_or(""),
        );
        if input["comments"] == true {
            for comment in source["comments"]
                .as_array()
                .ok_or_else(crate::invalid_response)?
            {
                output.push_str(comment["author"]["login"].as_str().unwrap_or(""));
                output.push('\t');
                output.push_str(&crate::marked_text(
                    comment["body"].as_str().unwrap_or(""),
                    crate::MAX_PR_BODY_OUT_BYTES,
                ));
                output.push('\n');
            }
        }
        return Ok(output);
    }
    let rows = if list {
        source
            .as_array()
            .ok_or_else(crate::invalid_response)?
            .as_slice()
    } else {
        std::slice::from_ref(source)
    };
    let mut output = String::new();
    for row in rows {
        let cells: &[&str] = match id {
            "gh.pull-request.list" => &["number", "title", "headRefName", "createdAt"],
            "gh.issue.list" => &["number", "title", "labels", "updatedAt"],
            "gh.repo.read" | "gh.repo.list" => &["nameWithOwner", "description"],
            crate::ids::RELEASE_LIST => {
                output.push_str(
                    row["tagName"]
                        .as_str()
                        .ok_or_else(crate::invalid_response)?,
                );
                output.push('\t');
                output.push_str(row["publishedAt"].as_str().unwrap_or("-"));
                if row["isDraft"] == true {
                    output.push_str("\tDraft");
                }
                if row["isPrerelease"] == true {
                    output.push_str("\tPre-release");
                }
                output.push('\n');
                continue;
            }
            "gh.search.prs" | "gh.search.issues" => &["number", "title", "repository", "state"],
            "gh.search.repos" => &["fullName", "description"],
            "gh.search.code" => {
                render_code_hit(row, &mut output)?;
                continue;
            }
            "gh.search.commits" => {
                output.push_str(row["sha"].as_str().unwrap_or_default());
                output.push('\t');
                let message = row["commit"]["message"].as_str().unwrap_or_default();
                output.push_str(&message.split_whitespace().collect::<Vec<_>>().join(" "));
                output.push('\t');
                output.push_str(row["repository"]["fullName"].as_str().unwrap_or_default());
                output.push('\n');
                continue;
            }
            "gh.content.read" => &["name", "type", "size"],
            _ => return Err(crate::invalid_input()),
        };
        for (index, field) in cells.iter().enumerate() {
            if index != 0 {
                output.push('\t');
            }
            let value = if *field == "headRefName" && row.get("headRefName").is_none() {
                &row["headRef"]
            } else {
                &row[*field]
            };
            match value {
                Value::String(text) => output.push_str(text),
                Value::Null if *field == "headRefName" => output.push('-'),
                Value::Null => {}
                Value::Array(items) => output.push_str(
                    &items
                        .iter()
                        .filter_map(|item| item.as_str().or_else(|| item["name"].as_str()))
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                other => output.push_str(&other.to_string()),
            }
        }
        output.push('\n');
    }
    if cut_listing {
        output.push_str(&format!("[dekopon: {DIR_CAP_SENTENCE}]\n"));
    }
    Ok(output)
}

fn render_code_hit(row: &Value, output: &mut String) -> Result<(), ProviderError> {
    let repo = row["repository"]["nameWithOwner"]
        .as_str()
        .ok_or_else(crate::invalid_response)?;
    let path = row["path"].as_str().ok_or_else(crate::invalid_response)?;
    let location = format!("{repo}:{path}");
    let before = output.len();
    for fragment in row["textMatches"].as_array().into_iter().flatten() {
        let starts = fragment["matches"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|found| found["indices"][0].as_u64())
            .collect::<std::collections::BTreeSet<_>>();
        let mut offset = 0;
        for line in fragment["fragment"]
            .as_str()
            .unwrap_or_default()
            .split('\n')
        {
            let end = offset + line.len() as u64;
            if starts.range(offset..end).next().is_some() && !line.trim().is_empty() {
                output.push_str(&location);
                output.push_str(": ");
                output.push_str(line.trim());
                output.push('\n');
            }
            offset = end + 1;
        }
    }
    if before == output.len() {
        output.push_str(&location);
        output.push('\n');
    }
    Ok(())
}

fn check_duration(row: &Value) -> Result<String, ProviderError> {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let started = row["startedAt"]
        .as_str()
        .ok_or_else(crate::invalid_response)?;
    let completed = row["completedAt"]
        .as_str()
        .ok_or_else(crate::invalid_response)?;
    if started == "0001-01-01T00:00:00Z" || completed == "0001-01-01T00:00:00Z" {
        return Ok("0".to_owned());
    }
    let start = OffsetDateTime::parse(started, &Rfc3339).map_err(|_| crate::invalid_response())?;
    let end = OffsetDateTime::parse(completed, &Rfc3339).map_err(|_| crate::invalid_response())?;
    let elapsed = end
        .unix_timestamp_nanos()
        .saturating_sub(start.unix_timestamp_nanos());
    if elapsed <= 0 {
        return Ok("0".to_owned());
    }
    let seconds = elapsed / 1_000_000_000;
    let fraction = elapsed % 1_000_000_000;
    let hours = seconds / 3600;
    let minutes = (seconds / 60) % 60;
    let remainder = seconds % 60;
    if seconds > 0 {
        let suffix = if fraction == 0 {
            String::new()
        } else {
            format!(".{fraction:09}").trim_end_matches('0').to_owned()
        };
        if hours > 0 {
            Ok(format!("{hours}h{minutes}m{remainder}{suffix}s"))
        } else if minutes > 0 {
            Ok(format!("{minutes}m{remainder}{suffix}s"))
        } else {
            Ok(format!("{remainder}{suffix}s"))
        }
    } else {
        let (unit, factor, digits) = if elapsed >= 1_000_000 {
            ("ms", 1_000_000, 6)
        } else if elapsed >= 1_000 {
            ("µs", 1_000, 3)
        } else {
            ("ns", 1, 0)
        };
        let whole = elapsed / factor;
        let decimal = if digits == 0 || elapsed % factor == 0 {
            String::new()
        } else {
            format!(".{:0digits$}", elapsed % factor)
                .trim_end_matches('0')
                .to_owned()
        };
        Ok(format!("{whole}{decimal}{unit}"))
    }
}

pub(crate) fn require_checks(value: &Value) -> Result<(), ProviderError> {
    let checks = value["checks"]
        .as_array()
        .ok_or_else(crate::invalid_response)?;
    if checks.is_empty() {
        return Err(ProviderError::new(
            "checks-empty",
            format!(
                "no checks reported on the '{}' branch",
                value["headRefName"]
                    .as_str()
                    .ok_or_else(crate::invalid_response)?
            ),
        ));
    }
    Ok(())
}

pub(crate) fn checks_verdict(value: &Value) -> Result<(), ProviderError> {
    let checks = value["checks"]
        .as_array()
        .ok_or_else(crate::invalid_response)?;
    if checks.iter().any(|row| row["bucket"] == "fail") {
        return Err(ProviderError::new(
            "checks-failed",
            "one or more checks failed",
        ));
    }
    if checks.iter().any(|row| row["bucket"] == "pending") {
        return Err(ProviderError::new("checks-pending", "checks are pending"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn checks_render_bucket_duration_and_json_selection_without_losing_verdict() {
        use dekopon_provider_sdk::provider::Failure;
        let input = json!({"checks":[{"name":"third-party","bucket":"fail","state":"FAILURE",
            "startedAt":"2026-08-10T00:00:00Z","completedAt":"2026-08-10T00:02:05Z",
            "link":"https://example.test/check","description":"broken","workflow":"","event":""}]});
        let text = super::render("gh.pull-request.status", &json!({}), &input, "").expect("text");
        assert_eq!(
            text,
            "third-party\tfail\t2m5s\thttps://example.test/check\tbroken\n"
        );
        let selected = super::render("gh.pull-request.status", &json!({}), &input, "name,bucket")
            .expect("json");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&selected).expect("selected JSON"),
            json!([{"bucket":"fail","name":"third-party"}])
        );
        let error = super::checks_verdict(&input).expect_err("failed check");
        assert_eq!(error.code(), "checks-failed");
        assert_eq!(Failure::code(&error).status().get(), 1);
    }

    #[test]
    fn checks_verdict_and_provider_failures_have_distinct_status_codes() {
        use dekopon_provider_sdk::provider::Failure;
        for (bucket, code, status) in [
            ("pending", "checks-pending", 8),
            ("fail", "checks-failed", 1),
        ] {
            let error = super::checks_verdict(&json!({"checks":[{"bucket":bucket}]}))
                .expect_err("nonpassing verdict");
            assert_eq!(error.code(), code);
            assert_eq!(Failure::code(&error).status().get(), status);
        }
        let invalid = crate::invalid_response();
        assert_eq!(invalid.code(), "invalid-response");
        assert_eq!(Failure::code(&invalid).status().get(), 3);
        assert_eq!(invalid.message(), "endpoint returned an invalid resource");
        let empty = super::require_checks(&json!({"checks":[],"headRefName":"topic"}))
            .expect_err("no checks on branch");
        assert_eq!(empty.code(), "checks-empty");
        assert_eq!(Failure::code(&empty).status().get(), 1);
        assert_eq!(empty.message(), "no checks reported on the 'topic' branch");
        for (code, status) in [
            ("request-ceiling", 3),
            ("incomplete-results", 3),
            ("index-ceiling", 3),
            ("invalid-response", 3),
            ("forbidden", 3),
            ("not-found", 3),
            ("unprocessable", 3),
            ("rate-limited", 75),
            ("http-failed", 3),
            ("usage", 2),
        ] {
            let error = crate::error::ProviderError::new(code, "safe failure");
            assert_eq!(Failure::code(&error).as_str(), code);
            assert_eq!(Failure::code(&error).status().get(), status);
        }
        assert!(super::checks_verdict(&json!({"checks":[{"bucket":"cancel"}]})).is_ok());
        assert!(super::checks_verdict(&json!({"checks":[{"bucket":"skipping"}]})).is_ok());
        let failed_wins = super::checks_verdict(&json!({"checks":[
            {"bucket":"pending"},{"bucket":"fail"}
        ]}))
        .expect_err("failed check takes precedence over pending");
        assert_eq!(failed_wins.code(), "checks-failed");
    }

    #[test]
    fn native_invalid_selection_has_typed_invalid_input_code() {
        let error = super::validate_selection("gh.repo.read", Some(&json!("unknown")), None)
            .expect_err("unknown field must fail before HTTP");
        assert_eq!(error.code(), "invalid-input");
    }
}
