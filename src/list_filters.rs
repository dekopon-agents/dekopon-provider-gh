use crate::error::ProviderError;
use crate::{invalid_input, invalid_response, percent_encode};
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{HttpError, Request, Response};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) const BRANCH_FIELDS: [&str; 4] =
    ["headRefName", "headRefOid", "baseRefName", "baseRefOid"];

pub(crate) fn check_pr_fields(
    input: &serde_json::Map<String, Value>,
    fields: &str,
) -> Result<(), ProviderError> {
    let Some(flag) = ["search", "app"]
        .into_iter()
        .find(|key| input.get(*key).is_some_and(Value::is_string))
    else {
        return Ok(());
    };
    let unavailable = fields
        .split(',')
        .filter(|field| BRANCH_FIELDS.contains(field))
        .collect::<Vec<_>>()
        .join(",");
    if !unavailable.is_empty() {
        return Err(ProviderError::new(
            "usage",
            format!(
                "gh pr list --{flag} doesn't return {unavailable}; use gh pr view N -R OWNER/REPO --json {unavailable}"
            ),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Input {
    owner: String,
    repo: String,
    state: Option<String>,
    author: Option<String>,
    base: Option<String>,
    head: Option<String>,
    label: Option<Vec<String>>,
    assignee: Option<String>,
    search: Option<String>,
    draft: Option<bool>,
    app: Option<String>,
    mention: Option<String>,
    milestone: Option<String>,
    #[serde(rename = "type")]
    issue_type: Option<String>,
    page: Option<u32>,
    per_page: Option<u32>,
    #[serde(rename = "_cli")]
    cli: Option<String>,
    #[serde(rename = "_cliLimit")]
    limit: Option<usize>,
}

pub(crate) fn run(
    command: &str,
    value: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    crate::qualifiers::validate_input(command, &value)?;
    let input: Input = serde_json::from_value(value.clone()).map_err(|_| invalid_input())?;
    crate::validate_login(&input.owner)?;
    crate::validate_repo(&input.repo)?;
    if let Some(author) = &input.author {
        crate::validate_login(author)?;
    }
    if (input.limit.is_some() && input.cli.is_none())
        || input
            .limit
            .is_some_and(|limit| !(1..=crate::MAX_CLI_LIMIT).contains(&limit))
    {
        return Err(invalid_input());
    }
    let pr = command == "pr list";
    if !pr && (input.base.is_some() || input.head.is_some() || input.draft.is_some()) {
        return Err(invalid_input());
    }
    if pr && (input.mention.is_some() || input.milestone.is_some() || input.issue_type.is_some()) {
        return Err(invalid_input());
    }
    let state = input.state.as_deref().unwrap_or("open");
    if !["open", "closed", "all"].contains(&state) && !(pr && state == "merged") {
        return Err(invalid_input());
    }
    let search = (!pr
        && input
            .label
            .as_ref()
            .is_some_and(|labels| labels.iter().any(|label| label.contains(','))))
        || input.search.is_some()
        || input.app.is_some()
        || input
            .milestone
            .as_deref()
            .is_some_and(|v| v.parse::<u64>().is_err());
    let numeric_milestone = input
        .milestone
        .as_deref()
        .and_then(|value| value.parse::<u64>().ok());
    let mut query_filters = value.clone();
    if numeric_milestone.is_some() {
        query_filters
            .as_object_mut()
            .ok_or_else(invalid_input)?
            .remove("milestone");
    }
    let mut path;
    if search {
        let mut q = input.search.clone().unwrap_or_default();
        for term in crate::qualifiers::terms(command, &query_filters) {
            if !q.is_empty() {
                q.push(' ');
            }
            q.push_str(&term);
        }
        q.push_str(&format!(
            " repo:{}/{} is:{}",
            input.owner,
            input.repo,
            if pr { "pr" } else { "issue" }
        ));
        if crate::qualifiers::include_state(state, input.search.as_deref()) {
            q.push_str(&format!(" is:{state}"));
        }
        if pr && let Some(author) = &input.author {
            q.push_str(&format!(" author:{author}"));
        }
        path = format!("/search/issues?q={}", percent_encode(&q));
    } else {
        path = format!(
            "/repos/{}/{}/{}?state={}",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
            if pr { "pulls" } else { "issues" },
            if state == "merged" { "closed" } else { state }
        );
        if pr {
            for (name, value) in [("base", &input.base), ("head", &input.head)] {
                if let Some(value) = value {
                    path.push_str(&format!("&{name}={}", percent_encode(value)));
                }
            }
        } else {
            for (name, value) in [
                ("assignee", &input.assignee),
                ("creator", &input.author),
                ("mentioned", &input.mention),
                ("milestone", &input.milestone),
                ("type", &input.issue_type),
            ] {
                if let Some(value) = value {
                    path.push_str(&format!("&{name}={}", percent_encode(value)));
                }
            }
            if let Some(labels) = &input.label {
                path.push_str(&format!("&labels={}", percent_encode(&labels.join(","))));
            }
        }
    }
    let projection = crate::Projection::drops_rows_when(if search {
        numeric_milestone.is_some()
    } else {
        !pr || state == "merged"
            || input.head.is_some()
            || input.draft.is_some()
            || input.author.is_some()
            || input.assignee.is_some()
            || input.label.is_some()
    });
    let fields = input.cli.as_deref().unwrap_or("");
    if pr && search {
        check_pr_fields(value.as_object().ok_or_else(invalid_input)?, fields)?;
    }
    let eligible = |raw: &Value| {
        if !pr && !raw["pull_request"].is_null() {
            return false;
        }
        if search
            && numeric_milestone
                .is_some_and(|number| raw["milestone"]["number"].as_u64() != Some(number))
        {
            return false;
        }
        if !search && pr {
            if state == "merged" && raw["merged_at"].is_null() && raw["merged"] != true {
                return false;
            }
            if input
                .head
                .as_deref()
                .is_some_and(|head| raw["head"]["ref"].as_str() != Some(head))
            {
                return false;
            }
            if input.draft.is_some_and(|draft| raw["draft"] != draft) {
                return false;
            }
            if input.author.as_deref().is_some_and(|author| {
                !raw["user"]["login"]
                    .as_str()
                    .is_some_and(|login| login.eq_ignore_ascii_case(author))
            }) {
                return false;
            }
            if input.assignee.as_deref().is_some_and(|assignee| {
                !raw["assignees"].as_array().is_some_and(|users| {
                    users.iter().any(|user| {
                        user["login"]
                            .as_str()
                            .is_some_and(|login| login.eq_ignore_ascii_case(assignee))
                    })
                })
            }) {
                return false;
            }
            if input.label.as_ref().is_some_and(|labels| {
                labels.iter().any(|label| {
                    !raw["labels"].as_array().is_some_and(|values| {
                        values.iter().any(|value| {
                            value["name"]
                                .as_str()
                                .is_some_and(|value| value.eq_ignore_ascii_case(label))
                        })
                    })
                })
            }) {
                return false;
            }
        }
        true
    };
    let show_time = input.cli.is_none() || fields.split(',').any(|field| field == "mergedAt");
    let show_state = fields.split(',').any(|field| field == "state");
    let mut missing_merge_time = false;
    let kind = if pr && search {
        crate::RepositoryList::PullRequestSearch
    } else if pr {
        crate::RepositoryList::PullRequests
    } else {
        crate::RepositoryList::Issues
    };
    let project = |raw: Value| {
        if let crate::RepositoryList::PullRequests = kind {
            let pull = serde_json::from_value::<crate::pulls::RawPull>(raw.clone())
                .map_err(|_| invalid_response())?;
            return crate::pulls::cli_pull(&pull, &raw, fields);
        }
        let issue = serde_json::from_value::<crate::issues::RawIssue>(raw.clone())
            .map_err(|_| invalid_response())?;
        let mut row = crate::issues::cli_issue(&issue, &raw, fields)?;
        if pr {
            row["isDraft"] = raw["draft"].clone();
            let merged_at = raw["pull_request"].get("merged_at");
            missing_merge_time |=
                merged_at.is_none() && (show_time || (show_state && row["state"] == "CLOSED"));
            row["mergedAt"] = json!(merged_at);
        }
        Ok(row)
    };
    let extract = |body: &[u8]| {
        if search {
            crate::Page::search(body)
        } else {
            crate::decode(body).map(crate::Page::plain)
        }
    };
    let mut report = if let Some(fields) = input.cli.as_deref() {
        if input.page.is_some() || input.per_page.is_some() {
            return Err(invalid_input());
        }
        let pages = crate::collect_pages_with(
            send,
            base,
            &path,
            crate::Listing {
                max_pages: crate::MAX_LIST_REQUESTS,
                limit: input.limit.unwrap_or(30),
                projection,
                eligible,
                accept: crate::ACCEPT_JSON,
            },
            extract,
            |row| row["id"].as_u64().map(|id| id.to_string()),
            project,
        )?;
        pages.repository(
            kind,
            &input.owner,
            &input.repo,
            crate::RepositoryOutput::Cli(fields),
        )
    } else {
        let (page, per_page) = crate::validate_page(input.page, input.per_page)?;
        let per_page = per_page.unwrap_or(20);
        let uri = crate::url(base, &format!("{path}&page={page}&per_page={per_page}"))?;
        let response = crate::send_get(send, uri, crate::ACCEPT_JSON)?;
        let next = crate::has_next_link(&response);
        let raw = extract(&response.body)?;
        let more = if raw.incomplete {
            crate::More::Early
        } else if !next && raw.items.len() < per_page as usize {
            let offset = (page - 1) * per_page;
            crate::More::exhausted(raw.total, offset as usize + raw.items.len())
        } else {
            projection.remaining(false, next, raw.total)
        };
        let rows = raw
            .items
            .into_iter()
            .take(crate::MAX_LIST_ITEMS)
            .filter(eligible)
            .map(project)
            .collect::<Result<Vec<_>, _>>()?;
        crate::Pages { rows, more }.repository(
            kind,
            &input.owner,
            &input.repo,
            crate::RepositoryOutput::Direct { page, next },
        )
    };
    if pr && search {
        if fields.is_empty() && report.value["pullRequests"].get(0).is_some() {
            report.add("GitHub's search doesn't return branch names");
        }
        if missing_merge_time {
            report.add("GitHub's search didn't say when these were merged");
        }
    }
    Ok(report)
}
