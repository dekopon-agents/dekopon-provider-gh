use crate::error::ProviderError;
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{HttpError, Request, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::guides::Guides;
use crate::{
    ACCEPT_DIFF, ACCEPT_JSON, MAX_DESCRIPTION_OUT_BYTES, MAX_DIFF_OUT_BYTES, MAX_LIST_ITEMS,
    MAX_PR_BODY_OUT_BYTES, MAX_TITLE_OUT_BYTES, RawUser, bounded_optional, decode, has_next_link,
    invalid_input, invalid_response, is_sha, login_out, marked_optional, marked_text,
    percent_encode, send_get, timestamp, truncate_text, url, validate_login, validate_number,
    validate_page, validate_repo,
};

#[derive(Debug, Deserialize)]
pub(crate) struct RawRef {
    #[serde(rename = "ref")]
    pub(crate) name: String,
    pub(crate) sha: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawPull {
    pub(crate) number: u32,
    pub(crate) title: String,
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) draft: bool,
    #[serde(default)]
    pub(crate) merged: Option<bool>,
    #[serde(default)]
    pub(crate) body: Option<String>,
    #[serde(default)]
    pub(crate) user: Option<RawUser>,
    pub(crate) head: RawRef,
    pub(crate) base: RawRef,
    #[serde(default)]
    pub(crate) additions: Option<u64>,
    #[serde(default)]
    pub(crate) deletions: Option<u64>,
    #[serde(default)]
    pub(crate) changed_files: Option<u64>,
    #[serde(default)]
    pub(crate) mergeable_state: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

impl RawPull {
    pub(crate) fn validate(&self, requested: u32) -> Result<(), ProviderError> {
        if self.number != requested || !is_sha(&self.head.sha) || !is_sha(&self.base.sha) {
            return Err(invalid_response());
        }
        Ok(())
    }
}

pub(crate) fn fetch_pull(
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    base: &Base,
    owner: &str,
    repo: &str,
    number: u32,
) -> Result<RawPull, ProviderError> {
    fetch_pull_with_raw(send, base, owner, repo, number).map(|(pull, _, _)| pull)
}

pub(crate) fn fetch_pull_with_raw(
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    base: &Base,
    owner: &str,
    repo: &str,
    number: u32,
) -> Result<(RawPull, Value, bool), ProviderError> {
    let uri = url(
        base,
        &format!(
            "/repos/{}/{}/pulls/{number}",
            percent_encode(owner),
            percent_encode(repo)
        ),
    )?;
    let response = send_get(send, uri, ACCEPT_JSON)?;
    let raw = decode::<Value>(&response.body)?;
    let pull = serde_json::from_value::<RawPull>(raw.clone()).map_err(|_| invalid_response())?;
    pull.validate(number)?;
    let classic = crate::header_values(&response, "x-github-enterprise-version").any(|value| {
        std::str::from_utf8(value)
            .ok()
            .and_then(|v| {
                let mut parts = v.split('.');
                Some((
                    parts.next()?.parse::<u32>().ok()?,
                    parts.next()?.parse::<u32>().ok()?,
                ))
            })
            .is_some_and(|version| version < (3, 17))
    });
    Ok((pull, raw, classic))
}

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

pub(crate) fn read(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    read_view(input, base, send, false)
}

pub(crate) fn read_linked(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    read_view(input, base, send, true)
}

pub(crate) fn validate_comments(fields: &str) -> Result<(), ProviderError> {
    if !fields.is_empty() && !fields.split(',').any(|field| field == "comments") {
        return Err(ProviderError::new(
            "usage",
            "with --json, ask for comments as a field: --json comments",
        ));
    }
    Ok(())
}

fn read_view(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    linked: bool,
) -> Result<crate::Report, ProviderError> {
    let input = serde_json::from_value::<ReadInput>(input).map_err(|_| invalid_input())?;
    let fields = input.cli.as_deref().unwrap_or("");
    if input.comments {
        validate_comments(fields)?;
    }
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    validate_number(input.number)?;
    if crate::pr_view::needs_linked(fields) != linked {
        return Err(invalid_input());
    }
    let (pull, raw, classic) =
        fetch_pull_with_raw(send, base, &input.owner, &input.repo, input.number)?;
    if input.comments || input.cli.is_some() {
        let mut report = crate::Report::from(cli_pull(&pull, &raw, "")?);
        let path = format!(
            "/repos/{}/{}/",
            percent_encode(&input.owner),
            percent_encode(&input.repo)
        );
        if fields.split(',').any(|field| field == "files") {
            let canonical = raw["base"]["repo"]["id"]
                .as_u64()
                .filter(|id| *id > 0)
                .map(|id| {
                    url(
                        base,
                        &format!("/repositories/{id}/pulls/{}/files", input.number),
                    )
                })
                .transpose()?;
            let files = file_items(
                send,
                base,
                &format!("{path}pulls/{}/files?per_page=100", input.number),
                canonical.as_deref(),
            )?;
            if let Some(reported) = pull.changed_files
                && reported != files.len() as u64
            {
                report.add(&format!(
                    "Listed {}, but the pull request reported {reported}. The list may have changed or be incomplete. Check the current head and list files again with gh pr view {} -R {}/{} --json headRefOid,changedFiles,files. If the counts still differ, report the gap.",
                    files_phrase(files.len()), input.number, input.owner, input.repo
                ));
            }
            report.value["files"] = Value::Array(files);
        }
        if !fields.is_empty() {
            crate::pr_view::expand(
                &mut report,
                fields,
                &raw,
                crate::pr_view::Target {
                    owner: &input.owner,
                    repo: &input.repo,
                    number: input.number,
                    classic,
                },
                base,
                send,
            )?;
        }
        if input.comments && fields.is_empty() {
            crate::view_comments(
                send,
                base,
                &format!("{path}issues/{}/comments?per_page=100", input.number),
                &mut report,
            )?;
        }
        if input.comments
            && report.value.get("comments").is_some()
            && report.value.get("reviews").is_none()
            && report.value.get("latestReviews").is_none()
        {
            report.add("reviews are not shown; use --json reviews");
        }
        return Ok(report);
    }

    let (title, _) = truncate_text(&pull.title, MAX_TITLE_OUT_BYTES);
    let (body, body_truncated) = bounded_optional(pull.body.as_deref(), MAX_PR_BODY_OUT_BYTES);
    Ok(json!({
        "number": pull.number,
        "title": title,
        "state": pull.state,
        "draft": pull.draft,
        "merged": pull.merged.unwrap_or(false),
        "author": login_out(pull.user.as_ref()),
        "body": body,
        "bodyTruncated": body_truncated,
        "headRef": pull.head.name,
        "headSha": pull.head.sha,
        "baseRef": pull.base.name,
        "baseSha": pull.base.sha,
        "additions": pull.additions,
        "deletions": pull.deletions,
        "changedFiles": pull.changed_files,
        "mergeableState": pull.mergeable_state,
        "createdAt": timestamp(&pull.created_at)?,
        "updatedAt": timestamp(&pull.updated_at)?,
    })
    .into())
}

fn file_items(
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    base: &Base,
    path: &str,
    canonical: Option<&str>,
) -> Result<Vec<Value>, ProviderError> {
    let original = url(base, path)?;
    let mut uri = original.clone();
    let mut files = Vec::new();
    for page in 1..=30 {
        let response = send_get(send, uri, ACCEPT_JSON)?;
        let items = decode::<Vec<Value>>(&response.body)?;
        if items.len() > 100
            || items.iter().any(|item| {
                ["filename", "status", "additions", "deletions"]
                    .iter()
                    .any(|key| item[*key].is_null())
            })
        {
            return Err(invalid_response());
        }
        for mut file in items {
            let change_type = match file["status"].as_str() {
                Some("added") => "ADDED",
                Some("removed") => "DELETED",
                Some("renamed") => "RENAMED",
                Some("copied") => "COPIED",
                Some("modified") => "MODIFIED",
                Some("changed") => "CHANGED",
                _ => return Err(invalid_response()),
            };
            files.push(json!({
                "path": file["filename"].take(),
                "changeType": change_type,
                "additions": file["additions"].take(),
                "deletions": file["deletions"].take(),
            }));
        }
        match next_file_page(&response, &original, canonical, page)? {
            Some(next) => uri = next,
            None => return Ok(files),
        }
    }
    Err(ProviderError::new(
        "request-ceiling",
        "pull-request files exceed the page ceiling",
    ))
}

fn next_file_page(
    response: &Response,
    original: &str,
    canonical: Option<&str>,
    page: u32,
) -> Result<Option<String>, ProviderError> {
    let mut next = None;
    for value in crate::header_values(response, "link") {
        let value = core::str::from_utf8(value).map_err(|_| invalid_response())?;
        for part in value.split(',') {
            let mut fields = part.trim().split(';');
            let target = fields.next().ok_or_else(invalid_response)?.trim();
            if !target.starts_with('<') || !target.ends_with('>') {
                return Err(invalid_response());
            }
            let mut is_next = false;
            for field in fields {
                let (name, value) = field.trim().split_once('=').ok_or_else(invalid_response)?;
                if name.trim() == "rel" {
                    is_next |= value
                        .trim()
                        .trim_matches('"')
                        .split_ascii_whitespace()
                        .any(|rel| rel == "next");
                }
            }
            if !is_next {
                continue;
            }
            let target = target
                .strip_prefix('<')
                .and_then(|s| s.strip_suffix('>'))
                .ok_or_else(invalid_response)?;
            let (path, query) = target.split_once('?').ok_or_else(invalid_response)?;
            let expected_path = original
                .strip_suffix("?per_page=100")
                .ok_or_else(invalid_response)?;
            if (path != expected_path && Some(path) != canonical) || next.is_some() {
                return Err(invalid_response());
            }
            let mut parameters = query.split('&').collect::<Vec<_>>();
            parameters.sort_unstable();
            let expected_page = format!("page={}", page + 1);
            if parameters != [expected_page.as_str(), "per_page=100"] {
                return Err(invalid_response());
            }
            next = Some(target.to_owned());
        }
    }
    Ok(next)
}

pub(crate) fn cli_pull(pull: &RawPull, raw: &Value, fields: &str) -> Result<Value, ProviderError> {
    let title = marked_text(&pull.title, MAX_TITLE_OUT_BYTES);
    let body = marked_optional(pull.body.as_deref(), MAX_PR_BODY_OUT_BYTES);
    let state = if pull.merged.unwrap_or(false) || !raw["merged_at"].is_null() {
        "MERGED"
    } else if pull.state == "closed" {
        "CLOSED"
    } else {
        "OPEN"
    };
    let users = |key: &str| {
        raw[key]
            .as_array()
            .map(|users| {
                users
                    .iter()
                    .filter_map(|user| user["login"].as_str().map(|login| json!({"login": login})))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    Ok(json!({
        "number": pull.number, "title": title, "body": body, "state": state,
        "author": crate::pr_view::rest_author(&raw["user"], fields),
        "assignees": users("assignees"),
        "labels": crate::pr_view::rest_labels(&raw["labels"], fields),
        "baseRefName": pull.base.name, "baseRefOid": pull.base.sha,
        "headRefName": pull.head.name, "headRefOid": pull.head.sha,
        "isDraft": pull.draft, "closedAt": raw["closed_at"], "mergedAt": raw["merged_at"],
        "createdAt": timestamp(&pull.created_at)?, "updatedAt": timestamp(&pull.updated_at)?,
        "url": raw["html_url"],
    }))
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum StateFilter {
    Open,
    Closed,
    Merged,
    All,
}

impl StateFilter {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed | Self::Merged => "closed",
            Self::All => "all",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ListInput {
    owner: String,
    repo: String,
    #[serde(default)]
    state: Option<StateFilter>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    page: Option<u32>,
    #[serde(default)]
    per_page: Option<u32>,
    #[serde(default, rename = "_cli")]
    cli: Option<String>,
    #[serde(default, rename = "_cliLimit")]
    cli_limit: Option<usize>,
}

pub(crate) fn list(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let mut input = input;
    crate::qualifiers::remove_nulls("pr list", &mut input);
    if crate::qualifiers::has_values("pr list", &input) {
        return crate::list_filters::run("pr list", input, base, send);
    }
    let input = serde_json::from_value::<ListInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    if let Some(author) = input.author.as_deref() {
        validate_login(author)?;
    }
    if let Some(fields) = input.cli.as_deref() {
        if input.page.is_some() || input.per_page.is_some() {
            return Err(invalid_input());
        }
        let state = input.state.unwrap_or(StateFilter::Open);
        let path = format!(
            "/repos/{}/{}/pulls?state={}",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
            state.as_str()
        );
        let merged = match state {
            StateFilter::Merged => true,
            StateFilter::Open | StateFilter::Closed | StateFilter::All => false,
        };
        let projection = crate::Projection::drops_rows_when(merged || input.author.is_some());
        let items = crate::collect_pages(
            send,
            base,
            &path,
            input.cli_limit.unwrap_or(30),
            projection,
            |raw| {
                (!merged || !raw["merged_at"].is_null() || raw["merged"] == true)
                    && input.author.as_deref().is_none_or(|author| {
                        raw["user"]["login"]
                            .as_str()
                            .is_some_and(|login| login.eq_ignore_ascii_case(author))
                    })
            },
            |raw| {
                let pull = serde_json::from_value::<RawPull>(raw.clone())
                    .map_err(|_| invalid_response())?;
                if !is_sha(&pull.head.sha) || !is_sha(&pull.base.sha) {
                    return Err(invalid_response());
                }
                cli_pull(&pull, &raw, fields)
            },
        )?;
        return Ok(items.repository(
            crate::RepositoryList::PullRequests,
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
    let state = input.state.unwrap_or(StateFilter::Open);

    let uri = url(
        base,
        &format!(
            "/repos/{}/{}/pulls?state={}&page={page}&per_page={per_page}",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
            state.as_str(),
        ),
    )?;
    let response = send_get(send, uri, ACCEPT_JSON)?;
    let has_more = has_next_link(&response);
    let pulls = decode::<Vec<Value>>(&response.body)?;

    let items = pulls
        .into_iter()
        .filter(|raw| {
            !matches!(state, StateFilter::Merged)
                || !raw["merged_at"].is_null()
                || raw["merged"] == true
        })
        .filter(|raw| match input.author.as_deref() {
            Some(author) => raw["user"]["login"]
                .as_str()
                .is_some_and(|login| login.eq_ignore_ascii_case(author)),
            None => true,
        })
        .take(MAX_LIST_ITEMS)
        .map(|raw| {
            let pull =
                serde_json::from_value::<RawPull>(raw.clone()).map_err(|_| invalid_response())?;
            if !is_sha(&pull.head.sha) {
                return Err(invalid_response());
            }
            let (title, _) = truncate_text(&pull.title, MAX_TITLE_OUT_BYTES);
            Ok(json!({
                "number": pull.number,
                "title": title,
                "state": pull.state,
                "draft": pull.draft,
                "author": login_out(pull.user.as_ref()),
                "headRef": pull.head.name,
                "headSha": pull.head.sha,
                "baseRef": pull.base.name,
                "createdAt": timestamp(&pull.created_at)?.to_owned(),
                "updatedAt": timestamp(&pull.updated_at)?.to_owned(),
            }))
        })
        .collect::<Result<Vec<_>, ProviderError>>()?;

    Ok(crate::Pages {
        rows: items,
        more: crate::Projection::drops_rows_when(
            matches!(state, StateFilter::Merged) || input.author.is_some(),
        )
        .remaining(false, has_more, None),
    }
    .repository(
        crate::RepositoryList::PullRequests,
        &input.owner,
        &input.repo,
        crate::RepositoryOutput::Direct {
            page,
            next: has_more,
        },
    ))
}

#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub(crate) enum DiffOutput {
    Whole {
        #[serde(flatten)]
        guides: Guides,
        diff: String,
        diff_truncated: bool,
        number: u32,
    },
    Cut {
        notice: String,
        #[serde(flatten)]
        guides: Guides,
        number: u32,
        diff_truncated: bool,
        diff_bytes: usize,
        files: Vec<crate::diff::File>,
        diff: String,
    },
}

pub(crate) fn view_command(number: u32, owner: &str, repo: &str) -> String {
    format!("gh pr view {number} -R {owner}/{repo} --json baseRefOid,headRefOid")
}

pub(crate) fn read_command(path: &str, owner: &str, repo: &str, sha: &str) -> String {
    format!("gh repo read-file {path} -R {owner}/{repo} --ref {sha}")
}

pub(crate) fn grouped(value: impl std::fmt::Display) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn files_phrase(count: usize) -> String {
    if count == 1 {
        "1 file".to_owned()
    } else {
        format!("{count} files")
    }
}

const NEWER_BASE: &str = "baseRefOid can be newer than the commit the branch began from; work merged in between then shows as removed, and is not this pull request's.";

fn diff_notice(
    number: u32,
    owner: &str,
    repo: &str,
    files: &[crate::diff::File],
    shown_bytes: usize,
    total_bytes: usize,
) -> String {
    use crate::diff::Shown;
    let count = |shown| files.iter().filter(|file| file.shown == shown).count();
    let mut notice = format!(
        "[dekopon: this diff is incomplete: {} of {} shown whole ({} of {} bytes)",
        count(Shown::Whole),
        files_phrase(files.len()),
        grouped(shown_bytes),
        grouped(total_bytes),
    );
    if count(Shown::Cut) > 0 {
        notice.push_str(&format!(
            "; {} shown in part, listed in files with shown \"cut\"",
            files_phrase(count(Shown::Cut))
        ));
    }
    if count(Shown::Omitted) > 0 {
        notice.push_str(&format!(
            "; {} not shown, listed in files with shown \"omitted\"",
            files_phrase(count(Shown::Omitted))
        ));
    }
    notice.push_str(&format!(
        ". Read each one you need: get the two commits with {}, then either git clone --bare {owner}/{repo} pr.git, git -C pr.git fetch origin BASE HEAD, git -C pr.git diff BASE HEAD -- PATH, or {} at each commit. {NEWER_BASE} If you can't read them, say in your answer which files you did not read, and send the operator a note with suggest_improvement, category limits.]",
        view_command(number, owner, repo),
        read_command("PATH", owner, repo, "SHA"),
    ));
    notice
}

fn diff_note(
    input: &crate::diff::Input,
    files: &[crate::diff::File],
    shown_bytes: usize,
    total_bytes: usize,
) -> String {
    use crate::diff::Shown;
    let whole = files
        .iter()
        .filter(|file| file.shown == Shown::Whole)
        .count();
    let crate::diff::Input {
        owner,
        repo,
        number,
        ..
    } = input;
    let part = if files.iter().any(|file| file.shown == Shown::Cut) {
        "; the first file is shown in part"
    } else {
        ""
    };
    let command = format!("gh pr diff {number} -R {owner}/{repo} --name-only");
    let repeat = if input.exclude.is_empty() {
        ""
    } else {
        " (repeat your --exclude)"
    };
    let list = if input.name_only {
        format!("gh pr view {number} -R {owner}/{repo} --json files lists the changed files.")
    } else if input.patch {
        format!(
            "{command}{repeat} shows net changes only, so it may miss files touched only in intermediate commits."
        )
    } else {
        format!(
            "{command}{repeat} lists every file in the same order; the ones after the last file shown are missing."
        )
    };
    format!(
        "[dekopon: this diff is incomplete: {whole} of {} shown whole ({} of {} bytes){part}. {list} Get the two commits with {}, then read each file with {} at each commit. {NEWER_BASE} If you can't read them, say in your answer which files you did not read.]\n",
        files_phrase(files.len()),
        grouped(shown_bytes),
        grouped(total_bytes),
        view_command(*number, owner, repo),
        read_command("PATH", owner, repo, "SHA"),
    )
}

fn diff_input(input: Value) -> Result<crate::diff::Input, ProviderError> {
    serde_json::from_value(input).map_err(|_| invalid_input())
}

pub(crate) fn diff(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    serde_json::to_value(diff_output(&diff_input(input)?, base, send)?)
        .map_err(|_| invalid_response())
}

pub(crate) fn execute_diff(
    mut input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    out: &mut dyn std::io::Write,
) -> Result<(), ProviderError> {
    let typed = input
        .as_object_mut()
        .and_then(|object| object.remove("_cliOutput"))
        .is_some();
    let input = diff_input(input)?;
    let output = diff_output(&input, base, send)?;
    let unwritten = |cause: String| {
        ProviderError::new(
            "invalid-response",
            format!("could not write output: {cause}"),
        )
    };
    if !typed {
        serde_json::to_writer(&mut *out, &output).map_err(|error| unwritten(error.to_string()))?;
        return out
            .write_all(b"\n")
            .map_err(|error| unwritten(error.to_string()));
    }
    let (diff, note) = match output {
        DiffOutput::Whole { diff, guides, .. } => (diff, guides.text()),
        DiffOutput::Cut {
            diff,
            guides,
            files,
            diff_bytes,
            ..
        } => {
            let note = diff_note(&input, &files, diff.len(), diff_bytes);
            (diff, note + &guides.text())
        }
    };
    crate::report::stderr(&note);
    out.write_all(diff.as_bytes())
        .map_err(|error| unwritten(error.to_string()))
}

fn diff_output(
    input: &crate::diff::Input,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<DiffOutput, ProviderError> {
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    validate_number(input.number)?;

    let patterns = crate::diff::patterns(&input.exclude)?;
    if input.patch && input.name_only {
        return Err(invalid_input());
    }
    let uri = url(
        base,
        &format!(
            "/repos/{}/{}/pulls/{}",
            percent_encode(&input.owner),
            percent_encode(&input.repo),
            input.number,
        ),
    )?;
    let accept = if input.patch {
        "application/vnd.github.patch"
    } else {
        ACCEPT_DIFF
    };
    let response = send(crate::github_request(
        dekopon_provider_sdk::provider::method::GET,
        uri.clone(),
        accept,
    )?)
    .map_err(|error| crate::http_failed(error.code))?;
    if response.status == 406 {
        return Err(crate::status_error(
            &response,
            crate::Access::Read,
            Some(ProviderError::new(
                "diff-too-large",
                format!(
                    "GitHub will not render this diff (over 300 files or 20,000 lines); list files with gh pr view {} -R {}/{} --json files",
                    input.number, input.owner, input.repo
                ),
            )),
        ));
    }
    if response.status != 200 {
        return Err(crate::status_error(&response, crate::Access::Read, None));
    }
    let text = core::str::from_utf8(&response.body).map_err(|_| ProviderError::new(
        "invalid-request",
        "this diff has bytes that aren't UTF-8; read the files one at a time or use a git clone",
    ))?;
    let sections = crate::diff::sections(text, input.name_only, &patterns)?;
    let guides = crate::guides::find(
        sections
            .iter()
            .filter_map(|section| section.path.as_deref()),
        input,
        uri,
        base,
        send,
    );
    let diff_bytes = sections
        .iter()
        .map(|section| section.text.len())
        .sum::<usize>();
    if diff_bytes <= MAX_DIFF_OUT_BYTES {
        return Ok(DiffOutput::Whole {
            guides,
            diff: sections.into_iter().map(|section| section.text).collect(),
            diff_truncated: false,
            number: input.number,
        });
    }
    let cut = crate::diff::cut(sections, MAX_DIFF_OUT_BYTES);
    Ok(DiffOutput::Cut {
        notice: diff_notice(
            input.number,
            &input.owner,
            &input.repo,
            &cut.files,
            cut.diff.len(),
            diff_bytes,
        ),
        guides,
        number: input.number,
        diff_truncated: true,
        diff_bytes,
        files: cut.files,
        diff: cut.diff,
    })
}

const ZERO_TIME: &str = "0001-01-01T00:00:00Z";

fn check_text(value: Option<&str>) -> Result<&str, ProviderError> {
    let value = value.unwrap_or("");
    if value.len() > MAX_DESCRIPTION_OUT_BYTES {
        return Err(invalid_response());
    }
    Ok(value)
}

fn check_detail(value: &Value) -> String {
    marked_text(value.as_str().unwrap_or(""), MAX_DESCRIPTION_OUT_BYTES)
}

fn check_state(state: &str) -> Result<(String, &'static str), ProviderError> {
    if state.is_empty()
        || state.len() > 64
        || !state.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_')
    {
        return Err(invalid_response());
    }
    let state = state.to_ascii_uppercase();
    let bucket = match state.as_str() {
        "SUCCESS" => "pass",
        "SKIPPED" | "NEUTRAL" => "skipping",
        "ERROR" | "FAILURE" | "TIMED_OUT" | "ACTION_REQUIRED" => "fail",
        "CANCELLED" => "cancel",
        _ => "pending",
    };
    Ok((state, bucket))
}

fn check_time(value: Option<&str>) -> Result<(&str, Option<time::OffsetDateTime>), ProviderError> {
    let Some(value) = value else {
        return Ok((ZERO_TIME, None));
    };
    let instant = time::OffsetDateTime::parse(
        timestamp(value)?,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| invalid_response())?;
    Ok((value, Some(instant)))
}

fn keep_latest(rows: &mut std::collections::HashMap<String, Value>, key: String, row: Value) {
    let instant = |value: &Value| {
        value
            .get("_sortAt")
            .unwrap_or(&value["startedAt"])
            .as_str()
            .and_then(|text| {
                time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339)
                    .ok()
            })
    };
    let newer = rows
        .get(&key)
        .is_none_or(|old| instant(&row) > instant(old));
    if newer {
        rows.insert(key, row);
    }
}

fn checks_page(
    body: &[u8],
    field: &str,
    expected: &mut Option<u64>,
) -> Result<Vec<Value>, ProviderError> {
    let value = decode::<Value>(body)?;
    let rows = value[field].as_array().ok_or_else(invalid_response)?;
    let total = value["total_count"].as_u64().ok_or_else(invalid_response)?;
    if total < rows.len() as u64 || rows.len() > crate::MAX_REST_PAGE {
        return Err(invalid_response());
    }
    if expected
        .replace(total)
        .is_some_and(|previous| previous != total)
    {
        return Err(ProviderError::read_changed(
            "the checks changed while they were being read; run it again",
        ));
    }
    if total > (crate::MAX_CLI_LIMIT * crate::MAX_LIST_REQUESTS) as u64 {
        return Err(ProviderError::new(
            "request-ceiling",
            "checks exceed bounded collection",
        ));
    }
    Ok(rows.clone())
}

fn checks_complete(rows: &[Value], total: Option<u64>) -> Result<(), ProviderError> {
    if total != Some(rows.len() as u64) {
        return Err(invalid_response());
    }
    Ok(())
}

pub(crate) fn status(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    if input.get("comments").is_some() {
        return Err(invalid_input());
    }
    let input = serde_json::from_value::<ReadInput>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    validate_number(input.number)?;

    let mut requests = 0;
    let result = (|| {
        let mut bounded_send = |request| {
            requests += 1;
            if requests > crate::MAX_LIST_REQUESTS {
                return Err(HttpError {
                    code: dekopon_provider_sdk::provider::HttpErrorCode::Denied,
                    message: "request ceiling".to_owned(),
                });
            }
            send(request)
        };
        let pull = fetch_pull(
            &mut bounded_send,
            base,
            &input.owner,
            &input.repo,
            input.number,
        )?;
        let owner = percent_encode(&input.owner);
        let repo = percent_encode(&input.repo);
        let head = percent_encode(&pull.head.sha);
        let path = format!("/repos/{owner}/{repo}/commits/{head}");
        let mut check_total = None;
        let check_runs = crate::collect_pages_with(
            &mut bounded_send,
            base,
            &format!("{path}/check-runs?filter=all"),
            crate::Listing {
                eligible: |_: &Value| true,
                max_pages: crate::MAX_LIST_REQUESTS,
                limit: crate::MAX_CLI_LIMIT * crate::MAX_LIST_REQUESTS,
                projection: crate::Projection::KeepsEveryRow,
                accept: ACCEPT_JSON,
            },
            |body| checks_page(body, "check_runs", &mut check_total).map(crate::Page::plain),
            crate::list_key,
            Ok,
        )?
        .complete()?;
        checks_complete(&check_runs, check_total)?;
        let statuses_response = send_get(
            &mut bounded_send,
            url(base, &format!("{path}/status?page=1&per_page=100"))?,
            ACCEPT_JSON,
        )?;
        let statuses = decode::<Value>(&statuses_response.body)?;
        if statuses["sha"] != pull.head.sha {
            return Err(invalid_response());
        }
        let status_rows = statuses["statuses"]
            .as_array()
            .ok_or_else(invalid_response)?;
        let status_count = statuses["total_count"]
            .as_u64()
            .ok_or_else(invalid_response)?;
        let limit = crate::MAX_REST_PAGE;
        if status_rows.len() > limit {
            return Err(invalid_response());
        }
        if status_count > limit as u64 {
            return Err(ProviderError::new(
                "request-ceiling",
                format!(
                    "this commit has {status_count} statuses; gh pr checks reads at most {limit}"
                ),
            ));
        }
        if has_next_link(&statuses_response) || status_count != status_rows.len() as u64 {
            return Err(invalid_response());
        }
        let mut action_total = None;
        let actions = crate::collect_pages_with(
            &mut bounded_send,
            base,
            &format!("/repos/{owner}/{repo}/actions/runs?head_sha={head}"),
            crate::Listing {
                eligible: |_: &Value| true,
                max_pages: crate::MAX_LIST_REQUESTS,
                limit: crate::MAX_CLI_LIMIT * crate::MAX_LIST_REQUESTS,
                projection: crate::Projection::KeepsEveryRow,
                accept: ACCEPT_JSON,
            },
            |body| checks_page(body, "workflow_runs", &mut action_total).map(crate::Page::plain),
            crate::list_key,
            Ok,
        )?
        .complete()?;
        checks_complete(&actions, action_total)?;
        let mut workflow = std::collections::HashMap::new();
        for action in actions {
            if action["head_sha"] != pull.head.sha {
                return Err(invalid_response());
            }
            if let (Some(suite), Some(name), Some(event)) = (
                action["check_suite_id"].as_u64(),
                action["name"].as_str(),
                action["event"].as_str(),
            ) {
                let retry_start = if action["run_attempt"].as_u64().is_some_and(|n| n > 1)
                    && action["status"].as_str().is_some_and(|s| s != "completed")
                {
                    check_time(action["run_started_at"].as_str())?.1
                } else {
                    None
                };
                workflow.insert(
                    suite,
                    (
                        check_text(Some(name))?.to_owned(),
                        check_text(Some(event))?.to_owned(),
                        retry_start,
                    ),
                );
            }
        }
        let mut unique = std::collections::HashMap::new();
        for run in check_runs {
            let name = check_text(run["name"].as_str())?;
            if name.is_empty() {
                return Err(invalid_response());
            }
            let status = run["status"].as_str().ok_or_else(invalid_response)?;
            let raw_state = if status == "completed" {
                run["conclusion"].as_str().unwrap_or("pending")
            } else {
                status
            };
            let (mut state, mut bucket) = check_state(raw_state)?;
            let suite = run["check_suite"]["id"].as_u64();
            let (workflow_name, event, retry_start) = suite
                .and_then(|id| workflow.get(&id))
                .map_or(("", "", None), |(name, event, retry_start)| {
                    (name.as_str(), event.as_str(), *retry_start)
                });
            let (started, _) = check_time(run["started_at"].as_str())?;
            let (mut completed, finish) = check_time(run["completed_at"].as_str())?;
            if matches!(bucket, "fail" | "cancel")
                && let (Some(end), Some(start)) = (finish, retry_start)
                && end < start
            {
                (state, bucket) = check_state("queued")?;
                completed = ZERO_TIME;
            }
            let row = json!({"name":name,"state":state,"bucket":bucket,"description":"",
            "workflow":workflow_name,"event":event,"link":check_detail(&run["details_url"]),
            "startedAt":started,"completedAt":completed});
            let app_id = run["app"]["id"].as_u64();
            let key = format!("run:{app_id:?}:{name}:{workflow_name}:{event}");
            keep_latest(&mut unique, key, row);
        }
        for status in status_rows {
            let name = check_text(status["context"].as_str())?;
            if name.is_empty() {
                return Err(invalid_response());
            }
            let (state, bucket) =
                check_state(status["state"].as_str().ok_or_else(invalid_response)?)?;
            let (created, _) = check_time(status["created_at"].as_str())?;
            let row = json!({"name":name,"state":state,"bucket":bucket,
            "description":check_detail(&status["description"]),
            "workflow":"","event":"","link":check_detail(&status["target_url"]),
            "startedAt":ZERO_TIME,"completedAt":ZERO_TIME,"_sortAt":created});
            keep_latest(&mut unique, format!("status:{name}"), row);
        }
        let mut checks: Vec<Value> = unique.into_values().collect();
        for row in &mut checks {
            row.as_object_mut()
                .ok_or_else(invalid_response)?
                .remove("_sortAt");
        }
        checks.sort_by(|a, b| {
            let priority = |row: &Value| if row["bucket"] == "fail" { 0 } else { 1 };
            priority(a)
                .cmp(&priority(b))
                .then_with(|| a["bucket"].as_str().cmp(&b["bucket"].as_str()))
                .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
                .then_with(|| a["link"].as_str().cmp(&b["link"].as_str()))
        });
        Ok(json!({"checks": checks, "headRefName": pull.head.name}))
    })();
    if requests > crate::MAX_LIST_REQUESTS {
        return Err(ProviderError::new(
            "request-ceiling",
            "checks exceeded ten requests",
        ));
    }
    result
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::invoke_with;
    use crate::testutil::{
        accept_of, capability, guide_answer, json_response, response_with_headers, scripted, step,
    };

    pub(crate) fn pull_body(number: u32, state: &str, draft: bool, merged: bool) -> Value {
        json!({
            "number": number,
            "title": "Add ferocious test coverage",
            "state": state,
            "draft": draft,
            "merged": merged,
            "body": "A body",
            "user": {"login": "octocat"},
            "head": {"ref": "feature/x", "sha": "a".repeat(40)},
            "base": {"ref": "main", "sha": "b".repeat(40)},
            "additions": 10,
            "deletions": 2,
            "changed_files": 3,
            "mergeable_state": "clean",
            "created_at": "2026-08-01T00:00:00Z",
            "updated_at": "2026-08-02T00:00:00Z",
        })
    }

    #[test]
    fn native_view_expands_selected_fields_on_one_grant_or_fails_without_partial_output() {
        use std::{cell::Cell, rc::Rc};
        let path = "https://api.github.com/repos/octo/hello";
        let responses = [
            (
                format!("{path}/pulls/7"),
                json_response(200, &pull_body(7, "open", false, false)),
            ),
            (
                format!("{path}/pulls/7/files?per_page=100"),
                json_response(
                    200,
                    &json!([{"filename":"src/lib.rs","status":"modified","additions":2,"deletions":1}]),
                ),
            ),
            (
                "https://api.github.com/graphql".to_string(),
                json_response(
                    200,
                    &json!({"data":{"repository":{"pullRequest":{"number":7,"headRefOid":"a".repeat(40),"comments":{"nodes":[{"author":{"login":"reviewer"}}],"pageInfo":{"hasNextPage":false}},"reviews":{"nodes":[{"state":"APPROVED"},{"state":"COMMENTED"}],"pageInfo":{"hasNextPage":false}},"latestReviews":{"nodes":[{"state":"COMMENTED"}],"pageInfo":{"hasNextPage":false}}}}}}),
                ),
            ),
        ];
        for failing in [false, true] {
            let seen = Rc::new(Cell::new(0));
            let steps = responses
                .iter()
                .enumerate()
                .map(|(index, (uri, reply))| {
                    let uri = uri.clone();
                    let seen = Rc::clone(&seen);
                    let reply = if failing && index == 2 {
                        json_response(502, &json!({}))
                    } else {
                        reply.clone()
                    };
                    step(
                        move |request| {
                            assert_eq!(request.uri, uri);
                            assert_eq!(request.method, if index == 2 { "POST" } else { "GET" });
                            seen.set(seen.get() + 1);
                        },
                        reply,
                    )
                })
                .collect();
            let result = invoke_with(
                &capability("gh.pull-request.read"),
                json!({"owner":"octo","repo":"hello","number":7,"_cli":"files,reviews,latestReviews,comments"}),
                scripted(steps),
            );
            assert_eq!(seen.get(), 3);
            if failing {
                assert_eq!(
                    result
                        .expect_err("late upstream failure must refuse")
                        .code(),
                    "unexpected-status"
                );
            } else {
                let value = result.expect("all reads complete");
                assert_eq!(value["files"][0]["path"], "src/lib.rs");
                assert_eq!(
                    value["note"],
                    "Listed 1 file, but the pull request reported 3. The list may have changed or be incomplete. Check the current head and list files again with gh pr view 7 -R octo/hello --json headRefOid,changedFiles,files. If the counts still differ, report the gap."
                );
                assert_eq!(value["reviews"].as_array().expect("reviews").len(), 2);
                assert_eq!(value["latestReviews"][0]["state"], "COMMENTED");
                assert_eq!(value["comments"][0]["author"]["login"], "reviewer");
            }
        }
    }

    #[test]
    fn native_view_compares_the_reported_count_with_all_file_pages_together() {
        let pull = format!("{}/repos/octo/hello/pulls/7", crate::GITHUB_API.as_str());
        let files = format!("{pull}/files?per_page=100");
        let next = format!("{files}&page=2");
        let page =
            |path| json!([{"filename":path,"status":"modified","additions":1,"deletions":0}]);
        let mut detail = pull_body(7, "open", false, false);
        detail["changed_files"] = json!(2);
        let mut steps = [
            (pull.as_str(), json_response(200, &detail)),
            (
                files.as_str(),
                response_with_headers(
                    200,
                    &[("link", &format!(r#"<{next}>; rel="next""#))],
                    &page("z"),
                ),
            ),
            (next.as_str(), json_response(200, &page("a"))),
        ]
        .into_iter();
        let result = invoke_with(
            &capability("gh.pull-request.read"),
            json!({"owner":"octo","repo":"hello","number":7,"_cli":"files"}),
            |request| {
                let (uri, reply) = steps.next().expect("unexpected request");
                crate::testutil::assert_standard_headers(&request);
                assert_eq!(request.method, "GET");
                assert_eq!(request.uri, uri);
                reply
            },
        )
        .expect("both pages complete");
        assert_eq!(steps.len(), 0);
        assert_eq!(result["files"][0]["path"], "z");
        assert_eq!(result["files"][1]["path"], "a");
        assert!(result.get("note").is_none());
    }

    #[test]
    fn native_view_refuses_an_unfinished_extra_page() {
        use std::{cell::Cell, rc::Rc};
        for link in [
            "<https://api.github.com/repos/octo/hello/pulls/7/files?page=2>; rel=\"next\"",
            "malformed cursor",
        ] {
            let seen = Rc::new(Cell::new(0));
            let first = Rc::clone(&seen);
            let second = Rc::clone(&seen);
            let output = invoke_with(&capability("gh.pull-request.read"), json!({"owner":"octo","repo":"hello","number":7,"_cli":"files"}), scripted(vec![
                step(move |request| { assert_eq!(request.uri, "https://api.github.com/repos/octo/hello/pulls/7"); first.set(first.get() + 1); }, json_response(200, &pull_body(7, "open", false, false))),
                step(move |request| { assert_eq!(request.uri, "https://api.github.com/repos/octo/hello/pulls/7/files?per_page=100"); second.set(second.get() + 1); }, response_with_headers(200, &[("link", link)], &json!([{"filename":"a","status":"modified","additions":1,"deletions":0}]))),
            ])).expect_err("partial files are not success");
            assert_eq!(
                seen.get(),
                2,
                "both reads must precede the pagination refusal"
            );
            assert_eq!(output.code(), "invalid-response");
        }
    }

    #[test]
    fn native_file_page_host_limits_keep_the_existing_typed_failure() {
        use dekopon_provider_sdk::provider::{HttpError, HttpErrorCode};
        for code in [
            HttpErrorCode::ResponseTooLarge,
            HttpErrorCode::HostCallLimit,
        ] {
            let mut count = 0;
            let error = invoke_with(
                &capability("gh.pull-request.read"),
                json!({"owner":"octo","repo":"hello","number":7,"_cli":"files"}),
                |request| {
                    crate::testutil::assert_standard_headers(&request);
                    count += 1;
                    let path = "https://api.github.com/repos/octo/hello/pulls/7";
                    match count {
                        1 => {
                            assert_eq!(request.uri, path);
                            json_response(200, &pull_body(7, "open", false, false))
                        }
                        2 => {
                            assert_eq!(request.uri, format!("{path}/files?per_page=100"));
                            response_with_headers(
                                200,
                                &[(
                                    "link",
                                    &format!("<{path}/files?per_page=100&page=2>; rel=\"next\""),
                                )],
                                &json!([]),
                            )
                        }
                        3 => {
                            assert_eq!(request.uri, format!("{path}/files?per_page=100&page=2"));
                            Err(HttpError {
                                code,
                                message: "host-only detail".to_owned(),
                            })
                        }
                        _ => panic!("no further requests after refusal"),
                    }
                },
            )
            .expect_err("host limit fails the read");
            assert_eq!(count, 3);
            assert_eq!(error.code(), "http-failed");
            assert_eq!(
                error.message(),
                format!("request to GitHub failed ({code})")
            );
        }
    }

    #[test]
    fn native_file_cursors_change_only_the_consecutive_page() {
        let original = "https://ghe.example/api/v3/repos/octo/hello/pulls/7/files?per_page=100";
        for target in [
            format!("{original}&page=1"),
            format!("{original}&page=3"),
            format!("{original}&page=2&page=2"),
            format!("{original}&page=2&extra=yes"),
            format!("{original}&page=2#fragment"),
            original.replace("per_page=100", "per_page=50&page=2"),
            original.replace("https://ghe.example", "https://user@ghe.example") + "&page=2",
            original.replace("/api/v3/", "/api/") + "&page=2",
        ] {
            let response = response_with_headers(
                200,
                &[("link", &format!("<{target}>; rel=\"next\""))],
                &json!([]),
            );
            assert_eq!(
                super::next_file_page(&response.expect("response"), original, None, 1)
                    .expect_err("cursor refused")
                    .code(),
                "invalid-response"
            );
        }
        let target = original.replace("per_page=100", "page=2&per_page=100");
        let response = response_with_headers(
            200,
            &[("link", &format!("<{target}>; rel=\"next\""))],
            &json!([]),
        );
        assert_eq!(
            super::next_file_page(&response.expect("response"), original, None, 1)
                .expect("valid cursor"),
            Some(target)
        );
    }

    #[test]
    fn read_projects_the_designed_shape() {
        let output = invoke_with(
            &capability("gh.pull-request.read"),
            json!({"owner": "octo", "repo": "hello", "number": 7}),
            scripted(vec![step(
                |request| {
                    assert_eq!(request.method, "GET");
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/pulls/7"
                    );
                },
                json_response(200, &pull_body(7, "open", false, false)),
            )]),
        )
        .expect("read succeeds");

        assert_eq!(output["number"], 7);
        assert_eq!(output["author"], "octocat");
        assert_eq!(output["headSha"], "a".repeat(40));
        assert_eq!(output["baseRef"], "main");
        assert_eq!(output["merged"], false);
        assert_eq!(output["bodyTruncated"], false);
        assert_eq!(output["mergeableState"], "clean");
    }

    #[test]
    fn read_rejects_a_number_echo_mismatch() {
        let error = invoke_with(
            &capability("gh.pull-request.read"),
            json!({"owner": "octo", "repo": "hello", "number": 7}),
            scripted(vec![step(
                |_| {},
                json_response(200, &pull_body(8, "open", false, false)),
            )]),
        )
        .expect_err("echo mismatch fails");
        assert_eq!(error.code(), "invalid-response");
    }

    #[test]
    fn read_rejects_malformed_shas() {
        let mut body = pull_body(7, "open", false, false);
        body["head"]["sha"] = json!("not-a-sha");
        let error = invoke_with(
            &capability("gh.pull-request.read"),
            json!({"owner": "octo", "repo": "hello", "number": 7}),
            scripted(vec![step(|_| {}, json_response(200, &body))]),
        )
        .expect_err("bad sha fails");
        assert_eq!(error.code(), "invalid-response");
    }

    #[test]
    fn list_paginates_and_reports_has_more_from_the_link_header() {
        let output = invoke_with(
            &capability("gh.pull-request.list"),
            json!({"owner": "octo", "repo": "hello", "state": "all", "page": 2, "perPage": 10}),
            scripted(vec![step(
                |request| {
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/pulls?state=all&page=2&per_page=10"
                    );
                },
                response_with_headers(
                    200,
                    &[(
                        "link",
                        "<https://api.github.com/repositories/1/pulls?page=3>; rel=\"next\", <https://api.github.com/repositories/1/pulls?page=9>; rel=\"last\"",
                    )],
                    &json!([pull_body(1, "open", false, false), pull_body(2, "closed", true, false)]),
                ),
            )]),
        )
        .expect("list succeeds");

        assert_eq!(output["page"], 2);
        assert_eq!(output["hasMore"], true);
        let items = output["pullRequests"].as_array().expect("items");
        assert_eq!(items.len(), 2);
        assert_eq!(items[1]["draft"], true);
    }

    #[test]
    fn list_filters_by_author_after_pagination() {
        let mut other = pull_body(2, "open", false, false);
        other["user"] = json!({"login": "someone-else"});
        let output = invoke_with(
            &capability("gh.pull-request.list"),
            json!({"owner": "octo", "repo": "hello", "author": "octocat"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/pulls?state=open&page=1&per_page=20"
                    );
                },
                json_response(200, &json!([pull_body(1, "open", false, false), other])),
            )]),
        )
        .expect("list succeeds");

        let items = output["pullRequests"].as_array().expect("items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["number"], 1);
        assert_eq!(output["hasMore"], false);
    }

    #[test]
    fn merged_list_filters_closed_rows_in_typed_and_cli_modes() {
        for cli in [false, true] {
            let mut input = json!({"owner":"octo","repo":"hello","state":"merged"});
            if cli {
                input["_cli"] = json!("number");
                input["_cliLimit"] = json!(2);
            }
            let mut merged = pull_body(2, "closed", false, true);
            merged["merged_at"] = json!("2026-01-02T00:00:00Z");
            let uri = if cli {
                "https://api.github.com/repos/octo/hello/pulls?state=closed&page=1&per_page=100"
            } else {
                "https://api.github.com/repos/octo/hello/pulls?state=closed&page=1&per_page=20"
            };
            let output = invoke_with(
                &capability("gh.pull-request.list"),
                input,
                scripted(vec![step(
                    move |request| assert_eq!(request.uri, uri),
                    json_response(200, &json!([pull_body(1, "closed", false, false), merged])),
                )]),
            )
            .expect("merged subset");
            assert_eq!(output["pullRequests"].as_array().expect("rows").len(), 1);
            assert_eq!(output["pullRequests"][0]["number"], 2);
        }
    }

    #[test]
    fn diff_requests_the_diff_media_type() {
        let mut script = scripted(vec![step(
            |request| {
                assert_eq!(accept_of(request), b"application/vnd.github.diff");
                assert_eq!(
                    request.uri,
                    "https://api.github.com/repos/octo/hello/pulls/7"
                );
            },
            Ok(dekopon_provider_sdk::provider::Response {
                status: 200,
                headers: Vec::new(),
                body: b"diff --git a/x b/x\n".to_vec(),
            }),
        )]);
        let mut calls = 0;
        let output = invoke_with(
            &capability("gh.pull-request.diff"),
            json!({"owner": "octo", "repo": "hello", "number": 7}),
            |request| {
                calls += 1;
                if calls == 1 {
                    script(request)
                } else {
                    guide_answer(&request, &"b".repeat(40), &[])
                }
            },
        )
        .expect("diff succeeds");
        assert_eq!(calls, 3);

        assert_eq!(output["diff"], "diff --git a/x b/x\n");
        assert_eq!(output["diffTruncated"], false);
    }

    #[test]
    fn head_filter_keeps_only_pulls_from_that_branch() {
        let mut kept = pull_body(7, "open", false, false);
        kept["head"]["ref"] = json!("topic");
        kept["id"] = json!(7);
        let mut dropped = pull_body(8, "open", false, false);
        dropped["head"]["ref"] = json!("other");
        dropped["id"] = json!(8);
        let mut cased = pull_body(9, "open", false, false);
        cased["head"]["ref"] = json!("Topic");
        cased["id"] = json!(9);
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let output = invoke_with(
            &capability("gh.pull-request.list"),
            json!({"owner":"octo","repo":"hello","head":"topic","_cli":"number","_cliLimit":30}),
            counted_script(
                vec![step(
                    |request| {
                        assert_eq!(request.method, "GET");
                        assert_eq!(
                            request.uri,
                            "https://api.github.com/repos/octo/hello/pulls?state=open&head=topic&page=1&per_page=100"
                        );
                    },
                    json_response(200, &json!([kept, dropped, cased])),
                )],
                std::rc::Rc::clone(&calls),
            ),
        )
        .expect("head-filtered list succeeds");
        assert_eq!(calls.get(), 1);
        let rows = output["pullRequests"].as_array().expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["number"], 7);
    }

    #[test]
    fn a_406_diff_names_the_size_refusal_and_the_files_fallback() {
        use dekopon_provider_sdk::provider::Failure;
        for (input, accept) in [
            (
                json!({"owner":"octo","repo":"hello","number":7}),
                &b"application/vnd.github.diff"[..],
            ),
            (
                json!({"owner":"octo","repo":"hello","number":7,"nameOnly":true}),
                &b"application/vnd.github.diff"[..],
            ),
            (
                json!({"owner":"octo","repo":"hello","number":7,"patch":true}),
                &b"application/vnd.github.patch"[..],
            ),
        ] {
            let calls = std::rc::Rc::new(std::cell::Cell::new(0));
            let error = invoke_with(
                &capability("gh.pull-request.diff"),
                input,
                counted_script(
                    vec![step(
                        move |request| {
                            assert_eq!(request.method, "GET");
                            assert_eq!(accept_of(request), accept);
                            assert_eq!(request.uri, "https://api.github.com/repos/octo/hello/pulls/7");
                        },
                        json_response(
                            406,
                            &json!({"message":"Sorry, the diff exceeded the maximum number of files (300). Consider using 'List pull requests files' API or locally cloning the repository instead.","errors":[{"resource":"PullRequest","field":"diff","code":"too_large"}]}),
                        ),
                    )],
                    std::rc::Rc::clone(&calls),
                ),
            )
            .expect_err("an oversized diff is not a diff");
            assert_eq!(calls.get(), 1);
            assert_eq!(error.code(), "diff-too-large");
            assert_eq!(Failure::code(&error).status().get(), 3);
            assert_eq!(
                error.message(),
                "HTTP 406: GitHub will not render this diff (over 300 files or 20,000 lines); list files with gh pr view 7 -R octo/hello --json files; GitHub says: diff: too_large"
            );
        }
    }

    fn checks_steps(
        check_runs: Value,
        statuses: Value,
        actions: Value,
    ) -> Vec<crate::testutil::Step> {
        let head = "a".repeat(40);
        let base = "https://api.github.com/repos/octo/hello";
        let checks_uri = format!("{base}/commits/{head}/check-runs?filter=all&page=1&per_page=100");
        let statuses_uri = format!("{base}/commits/{head}/status?page=1&per_page=100");
        let actions_uri = format!("{base}/actions/runs?head_sha={head}&page=1&per_page=100");
        vec![
            step(
                move |request| assert_eq!(request.uri, format!("{base}/pulls/7")),
                json_response(200, &pull_body(7, "open", false, false)),
            ),
            step(
                move |request| assert_eq!(request.uri, checks_uri),
                json_response(200, &check_runs),
            ),
            step(
                move |request| assert_eq!(request.uri, statuses_uri),
                json_response(200, &statuses),
            ),
            step(
                move |request| assert_eq!(request.uri, actions_uri),
                json_response(200, &actions),
            ),
        ]
    }

    fn checks_input() -> Value {
        json!({"owner":"octo","repo":"hello","number":7})
    }

    fn counted_script(
        steps: Vec<crate::testutil::Step>,
        calls: std::rc::Rc<std::cell::Cell<usize>>,
    ) -> impl FnMut(crate::Request) -> Result<crate::Response, crate::HttpError> {
        let mut script = scripted(steps);
        move |request| {
            calls.set(calls.get() + 1);
            script(request)
        }
    }

    #[test]
    fn native_checks_return_the_verdict_only_for_text_even_when_jq_selects_a_failing_check() {
        let head = "a".repeat(40);
        for flags in [
            &[][..],
            &["--json", "name,bucket"],
            &["--json", "name,bucket", "-q", ".[].bucket"],
        ] {
            for (status, conclusion, bucket, text_exit) in [
                ("completed", "failure", "fail", 1),
                ("in_progress", "", "pending", 8),
                ("completed", "success", "pass", 0),
            ] {
                let (exit, _, stdout) = check_output(
                    checks_steps(
                        json!({"total_count":1,"check_runs":[{
                        "id":1,"name":"external-ci","status":status,
                        "conclusion": if conclusion.is_empty() { Value::Null } else { json!(conclusion) },
                        "details_url":"https://ci.example.invalid/1"}]}),
                        json!({"sha":head,"total_count":0,"statuses":[]}),
                        json!({"total_count":0,"workflow_runs":[]}),
                    ),
                    4,
                    flags,
                );
                if flags.contains(&"-q") {
                    assert_eq!(exit, 0);
                    assert_eq!(stdout, format!("{bucket}\n"));
                } else if !flags.is_empty() {
                    assert_eq!(exit, 0, "selected JSON must not return a text verdict");
                    assert_eq!(
                        serde_json::from_str::<Value>(&stdout).expect("JSON output"),
                        json!([{"name":"external-ci","bucket":bucket}])
                    );
                } else {
                    assert_eq!(exit, text_exit, "{status}/{conclusion}");
                    assert_eq!(
                        stdout,
                        format!("external-ci\t{bucket}\t0\thttps://ci.example.invalid/1\t\n")
                    );
                }
            }
        }
    }

    #[test]
    fn native_checks_keep_the_latest_build_per_app() {
        let steps = |second_app, reverse| {
            let mut runs = [
                json!({"id":11,"name":"build","status":"completed","conclusion":"failure",
                    "app":{"id":21},"check_suite":{"id":31},
                    "started_at":"2026-08-10T00:00:00Z","completed_at":"2026-08-10T00:03:00Z",
                    "details_url":"https://ci.example.invalid/11"}),
                json!({"id":12,"name":"build","status":"completed","conclusion":"success",
                    "app":{"id":second_app},"check_suite":{"id":32},
                    "started_at":"2026-08-10T00:01:00Z","completed_at":"2026-08-10T00:04:00Z",
                    "details_url":"https://ci.example.invalid/12"}),
            ];
            if reverse {
                runs.reverse();
            }
            checks_steps(
                json!({"total_count":2,"check_runs":runs}),
                json!({"sha":"a".repeat(40),"total_count":0,"statuses":[]}),
                json!({"total_count":0,"workflow_runs":[]}),
            )
        };
        let fail = "build\tfail\t3m0s\thttps://ci.example.invalid/11\t\n";
        let pass = "build\tpass\t3m0s\thttps://ci.example.invalid/12\t\n";
        for reverse in [false, true] {
            let (exit, _, stdout) = check_output(steps(21, reverse), 4, &[]);
            assert_eq!(stdout, pass);
            assert_eq!(exit, 0);

            let (exit, _, stdout) = check_output(steps(22, reverse), 4, &[]);
            assert_eq!(stdout, format!("{fail}{pass}"));
            assert_eq!(exit, 1);
        }

        let fields = "name,bucket,link";
        let (exit, _, stdout) = check_output(steps(22, false), 4, &["--json", fields]);
        assert_eq!(exit, 0);
        assert_eq!(
            serde_json::from_str::<Value>(&stdout).unwrap(),
            json!([
                {"name":"build","bucket":"fail","link":"https://ci.example.invalid/11"},
                {"name":"build","bucket":"pass","link":"https://ci.example.invalid/12"}
            ])
        );
        let filter = r#".[] | select(.bucket == "fail") | .link"#;
        let (exit, _, stdout) =
            check_output(steps(22, false), 4, &["--json", fields, "--jq", filter]);
        assert_eq!(exit, 0);
        assert_eq!(stdout, "https://ci.example.invalid/11\n");

        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let output = invoke_with(
            &capability("gh.pull-request.status"),
            checks_input(),
            counted_script(steps(22, false), calls.clone()),
        )
        .expect("checks collection succeeds");
        assert_eq!(calls.get(), 4);
        let rows = output["checks"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["state"], "FAILURE");
        assert_eq!(rows[0]["link"], "https://ci.example.invalid/11");
        assert_eq!(rows[1]["state"], "SUCCESS");
        assert_eq!(rows[1]["link"], "https://ci.example.invalid/12");
    }

    #[test]
    fn native_checks_include_third_party_runs_and_latest_duplicate_statuses() {
        let head = "a".repeat(40);
        let output = invoke_with(&capability("gh.pull-request.status"), checks_input(),
            scripted(checks_steps(
                json!({"total_count":2,"check_runs":[
                    {"id": 1,"name":"third-party","status":"completed","conclusion":"failure",
                     "started_at":"2026-08-10T00:00:00Z","completed_at":"2026-08-10T00:05:00Z",
                     "details_url":"https://third.example/check/1"},
                    {"id": 2,"name":"ci","status":"completed","conclusion":"success",
                     "check_suite":{"id":42},"started_at":"2026-08-10T00:01:00Z",
                     "completed_at":"2026-08-10T00:03:00Z","details_url":"https://example.test/ci"}]}),
                json!({"sha":head,"total_count":2,"statuses":[
                    {"id":3,"state":"pending","context":"legacy","created_at":"2026-08-10T00:00:00Z"},
                    {"id":4,"state":"success","context":"legacy","created_at":"2026-08-10T00:04:00Z"}]}),
                json!({"total_count":1,"workflow_runs":[{"id":5,"check_suite_id":42,
                    "name":"Build","event":"pull_request","head_sha":head}]}),
            ))).expect("checks collection succeeds");
        let rows = output["checks"].as_array().expect("checks");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["name"], "third-party");
        assert_eq!(rows[0]["bucket"], "fail");
        assert_eq!(rows[1]["workflow"], "Build");
        assert_eq!(rows[1]["event"], "pull_request");
        assert_eq!(rows[2]["name"], "legacy");
        assert_eq!(rows[2]["state"], "SUCCESS");
        assert_eq!(rows[2]["startedAt"], super::ZERO_TIME);
    }

    #[test]
    fn native_third_party_check_only_survives_without_actions_or_legacy_statuses() {
        let head = "a".repeat(40);
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let output = invoke_with(
            &capability("gh.pull-request.status"),
            checks_input(),
            counted_script(
                checks_steps(
                    json!({"total_count":1,"check_runs":[{"id":1,"name":"external/security",
                    "status":"in_progress","started_at":"2026-08-10T00:00:00Z",
                    "details_url":"https://third.example/check/1"}]}),
                    json!({"sha":head,"state":"pending","total_count":0,"statuses":[]}),
                    json!({"total_count":0,"workflow_runs":[]}),
                ),
                std::rc::Rc::clone(&calls),
            ),
        )
        .expect("third-party-only checks succeed");
        assert_eq!(
            calls.get(),
            4,
            "pull, check runs, status and Actions are required"
        );
        assert_eq!(output["checks"].as_array().expect("checks").len(), 1);
        assert_eq!(output["checks"][0]["bucket"], "pending");
        assert_eq!(output["checks"][0]["workflow"], "");
        assert_eq!(output["checks"][0]["event"], "");
        use dekopon_provider_sdk::provider::Failure;
        let pending = crate::output::checks_verdict(&output).expect_err("pending exit");
        assert_eq!(Failure::code(&pending).status().get(), 8);
        let selected =
            crate::output::render("gh.pull-request.status", &json!({}), &output, "name,bucket")
                .expect("JSON selection succeeds without pending exit");
        assert_eq!(
            serde_json::from_str::<Value>(&selected).expect("JSON"),
            json!([{"name":"external/security","bucket":"pending"}])
        );
    }

    #[test]
    fn native_checks_refuse_incomplete_check_runs_without_success_shaped_output() {
        let head = "a".repeat(40);
        let error = invoke_with(
            &capability("gh.pull-request.status"),
            checks_input(),
            scripted(checks_steps(
                json!({"total_count":2,"check_runs":[{"id":1,"name":"ci","status":"completed",
                    "conclusion":"success","started_at":"2026-08-10T00:00:00Z"}]}),
                json!({"sha":head,"total_count":0,"statuses":[]}),
                json!({"total_count":0,"workflow_runs":[]}),
            )),
        )
        .expect_err("missing check-run page fails closed");
        assert_eq!(error.code(), "invalid-response");
    }

    #[test]
    fn native_checks_refuse_duplicate_ids_across_check_run_pages() {
        let head = "a".repeat(40);
        let first = json!({"total_count":2,"check_runs":[{"id":1,"name":"ci",
            "status":"completed","conclusion":"success","started_at":"2026-08-10T00:00:00Z"}]});
        let mut steps = checks_steps(
            first.clone(),
            json!({"sha":head,"total_count":0,"statuses":[]}),
            json!({"total_count":0,"workflow_runs":[]}),
        );
        let page2 = format!(
            "https://api.github.com/repos/octo/hello/commits/{head}/check-runs?filter=all&page=2&per_page=100"
        );
        steps[1].reply = response_with_headers(
            200,
            &[("link", &format!("<{page2}>; rel=\"next\""))],
            &first,
        );
        steps.insert(
            2,
            step(
                move |request| assert_eq!(request.uri, page2),
                json_response(200, &first),
            ),
        );
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let error = invoke_with(
            &capability("gh.pull-request.status"),
            checks_input(),
            counted_script(steps, std::rc::Rc::clone(&calls)),
        )
        .expect_err("repeated id cannot satisfy the upstream total");
        assert_eq!(error.code(), "invalid-response");
        assert_eq!(
            calls.get(),
            3,
            "no status or Actions request after incomplete check runs"
        );
    }

    #[test]
    fn native_checks_refuse_duplicate_ids_across_workflow_pages() {
        let head = "a".repeat(40);
        let first = json!({"total_count":2,"workflow_runs":[{"id":5,"check_suite_id":42,
            "name":"Build","event":"pull_request","head_sha":head}]});
        let mut steps = checks_steps(
            json!({"total_count":1,"check_runs":[{"id":1,"name":"ci","status":"completed",
                "conclusion":"success","check_suite":{"id":42},"started_at":"2026-08-10T00:00:00Z"}]}),
            json!({"sha":head,"total_count":0,"statuses":[]}),
            first.clone(),
        );
        let page2 = format!(
            "https://api.github.com/repos/octo/hello/actions/runs?head_sha={head}&page=2&per_page=100"
        );
        steps[3].reply = response_with_headers(
            200,
            &[("link", &format!("<{page2}>; rel=\"next\""))],
            &first,
        );
        steps.push(step(
            move |request| assert_eq!(request.uri, page2),
            json_response(200, &first),
        ));
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let error = invoke_with(
            &capability("gh.pull-request.status"),
            checks_input(),
            counted_script(steps, std::rc::Rc::clone(&calls)),
        )
        .expect_err("repeated workflow id cannot satisfy the upstream total");
        assert_eq!(error.code(), "invalid-response");
        assert_eq!(calls.get(), 5);
    }

    fn check_output(
        steps: Vec<crate::testutil::Step>,
        calls: usize,
        flags: &[&str],
    ) -> (u8, String, String) {
        use dekopon_provider_sdk::{
            CommandRunOutcome,
            provider::{self, Failure},
        };

        let mut argv = vec!["pr", "checks", "7", "-R", "octo/hello"];
        argv.extend_from_slice(flags);
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<crate::Gh>(
            &argv.into_iter().map(str::to_owned).collect::<Vec<_>>(),
            false,
        )
        else {
            panic!("checks argv must propose");
        };
        assert_eq!(capability.as_str(), "gh.pull-request.status");
        let mut stdout = Vec::new();
        let seen = std::rc::Rc::new(std::cell::Cell::new(0));
        let result = crate::typed::PrStatus::run_with(
            serde_json::from_value(input).unwrap(),
            &serde_json::from_value(json!({})).unwrap(),
            &mut counted_script(steps, seen.clone()),
            &mut stdout,
        );
        assert_eq!(seen.get(), calls);
        let (exit, message) = match result {
            Ok(()) => (0, String::new()),
            Err(error) => (Failure::code(&error).status().get(), error.to_string()),
        };
        (exit, message, String::from_utf8(stdout).unwrap())
    }

    #[test]
    fn native_checks_refuse_a_total_that_changes_between_pages() {
        let head = "a".repeat(40);
        let first = json!({"total_count":3,"check_runs":[{"id":1,"name":"ci",
            "status":"completed","conclusion":"success","started_at":"2026-08-10T00:00:00Z"}]});
        let second = json!({"total_count":2,"check_runs":[{"id":2,"name":"lint",
            "status":"completed","conclusion":"success","started_at":"2026-08-10T00:01:00Z"}]});
        let mut steps = checks_steps(
            first.clone(),
            json!({"sha":head,"total_count":0,"statuses":[]}),
            json!({"total_count":0,"workflow_runs":[]}),
        );
        let page2 = format!(
            "https://api.github.com/repos/octo/hello/commits/{head}/check-runs?filter=all&page=2&per_page=100"
        );
        steps[1].reply = response_with_headers(
            200,
            &[("link", &format!("<{page2}>; rel=\"next\""))],
            &first,
        );
        steps.insert(
            2,
            step(
                move |request| assert_eq!(request.uri, page2),
                json_response(200, &second),
            ),
        );
        let (exit, message, stdout) = check_output(steps, 3, &[]);
        assert_eq!(exit, 75);
        assert_eq!(
            message,
            "the checks changed while they were being read; run it again"
        );
        assert!(stdout.is_empty());
    }

    #[test]
    fn native_check_runs_follow_valid_pages_and_keep_latest_named_attempt() {
        let head = "a".repeat(40);
        let base =
            format!("https://api.github.com/repos/octo/hello/commits/{head}/check-runs?filter=all");
        let next = format!("{base}&page=2&per_page=100");
        let status_uri = format!(
            "https://api.github.com/repos/octo/hello/commits/{head}/status?page=1&per_page=100"
        );
        let response = response_with_headers(
            200,
            &[("link", &format!("<{next}>; rel=\"next\""))],
            &json!({"total_count":2,"check_runs":[{"id":1,"name":"build","status":"completed",
                "conclusion":"failure","started_at":"2026-08-10T00:00:00Z"}]}),
        );
        let output = invoke_with(&capability("gh.pull-request.status"), checks_input(),
            scripted(vec![
                step(|request| assert_eq!(request.uri, "https://api.github.com/repos/octo/hello/pulls/7"),
                    json_response(200, &pull_body(7,"open",false,false))),
                step(move |request| assert_eq!(request.uri, format!("{base}&page=1&per_page=100")), response),
                step(move |request| assert_eq!(request.uri, next),
                    json_response(200, &json!({"total_count":2,"check_runs":[{"id":2,"name":"build",
                        "status":"completed","conclusion":"success","started_at":"2026-08-10T00:01:00Z"}]}))),
                step(move |request| assert_eq!(request.uri, status_uri),
                    json_response(200, &json!({"sha":head,"total_count":0,"statuses":[]}))),
                step(|request| assert!(request.uri.contains("/actions/runs?head_sha=")),
                    json_response(200, &json!({"total_count":0,"workflow_runs":[]}))),
            ])).expect("valid next page succeeds");
        assert_eq!(output["checks"].as_array().expect("rows").len(), 1);
        assert_eq!(output["checks"][0]["state"], "SUCCESS");
    }

    #[test]
    fn native_checks_ceiling_is_a_provider_failure_not_a_verdict() {
        let error = invoke_with(
            &capability("gh.pull-request.status"),
            checks_input(),
            scripted(vec![
                step(
                    |request| {
                        assert_eq!(
                            request.uri,
                            "https://api.github.com/repos/octo/hello/pulls/7"
                        )
                    },
                    json_response(200, &pull_body(7, "open", false, false)),
                ),
                step(
                    |request| {
                        assert!(
                            request
                                .uri
                                .ends_with("/check-runs?filter=all&page=1&per_page=100")
                        )
                    },
                    json_response(200, &json!({"total_count":1001,"check_runs":[]})),
                ),
            ]),
        )
        .expect_err("more than bounded checks must fail");
        assert_eq!(error.code(), "request-ceiling");
    }

    #[test]
    fn native_checks_empty_combined_status_is_not_a_pending_check() {
        let head = "a".repeat(40);
        let output = invoke_with(
            &capability("gh.pull-request.status"),
            checks_input(),
            scripted(checks_steps(
                json!({"total_count":0,"check_runs":[]}),
                json!({"sha":head,"state":"pending","total_count":0,"statuses":[]}),
                json!({"total_count":0,"workflow_runs":[]}),
            )),
        )
        .expect("empty collection succeeds before CLI verdict");
        assert_eq!(output["checks"], json!([]));
    }

    #[test]
    fn native_checks_reject_an_upstream_head_mismatch_without_partial_rows() {
        let steps = checks_steps(
            json!({"total_count":0,"check_runs":[]}),
            json!({"sha":"c".repeat(40),"total_count":0,"statuses":[]}),
            json!({"total_count":0,"workflow_runs":[]}),
        );
        let (exit, message, stdout) = check_output(steps, 3, &["--json", "name"]);
        assert_eq!(exit, 3);
        assert_eq!(message, "endpoint returned an invalid resource");
        assert!(stdout.is_empty());
    }

    #[test]
    fn native_checks_name_the_status_count_with_or_without_a_next_link() {
        for next in [false, true] {
            let statuses = json!({"sha":"a".repeat(40),"total_count":140,
                "statuses":vec![json!({"state":"success","context":"ci"});100]});
            let mut steps = checks_steps(
                json!({"total_count":0,"check_runs":[]}),
                statuses.clone(),
                Value::Null,
            );
            if next {
                steps[2].reply =
                    response_with_headers(200, &[("link", "<next>; rel=\"next\"")], &statuses);
            }
            let (exit, message, stdout) = check_output(steps, 3, &[]);
            assert_eq!(exit, 3);
            assert_eq!(
                message,
                "this commit has 140 statuses; gh pr checks reads at most 100"
            );
            assert!(stdout.is_empty());
        }
    }

    #[test]
    fn native_checks_mark_long_links_and_descriptions_at_a_character_boundary() {
        let prefix = "x".repeat(1023);
        let long = format!("{prefix}é");
        let cut = format!("{prefix}\n[dekopon: truncated to 1023 bytes of 1025]");
        let steps = checks_steps(
            json!({"total_count":1,"check_runs":[{"id":1,"name":"build","status":"completed","conclusion":"success","details_url":long}]}),
            json!({"sha":"a".repeat(40),"total_count":1,"statuses":[{"state":"success","context":"ci","target_url":long,"description":long}]}),
            json!({"total_count":0,"workflow_runs":[]}),
        );
        let (exit, message, stdout) = check_output(steps, 4, &["--json", "name,description,link"]);
        assert_eq!((exit, message.as_str()), (0, ""));
        assert_eq!(
            serde_json::from_str::<Value>(&stdout).unwrap(),
            json!([
                {"name":"build","description":"","link":cut},
                {"name":"ci","description":cut,"link":cut}
            ])
        );
    }

    fn section(path: &str, lines: usize) -> String {
        let mut text = format!(
            "diff --git a/{path} b/{path}\nindex 1111111..2222222 100644\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +1,{lines} @@\n"
        );
        for line in 0..lines {
            text.push_str(&format!("+let value_{line} = \"{}\";\n", "x".repeat(60)));
        }
        text
    }

    fn many_files() -> (Vec<String>, Vec<String>) {
        let paths = (0..52)
            .map(|index| format!("src/module_{index:02}.rs"))
            .collect::<Vec<_>>();
        let sections = paths
            .iter()
            .enumerate()
            .map(|(index, path)| section(path, 60 + index % 7))
            .collect::<Vec<_>>();
        (paths, sections)
    }

    fn cut_output(text: &str, input: Value) -> (Value, Vec<u8>) {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let body = text.as_bytes().to_vec();
        let accept: &[u8] = if input["patch"] == true {
            b"application/vnd.github.patch"
        } else {
            b"application/vnd.github.diff"
        };
        let mut script = counted_script(
            vec![step(
                move |request| {
                    assert_eq!(request.method, "GET");
                    assert_eq!(accept_of(request), accept);
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/pulls/7"
                    );
                    assert!(
                        !request
                            .headers
                            .iter()
                            .any(|header| header.name.eq_ignore_ascii_case("authorization"))
                    );
                },
                Ok(crate::Response {
                    status: 200,
                    headers: Vec::new(),
                    body,
                }),
            )],
            std::rc::Rc::clone(&calls),
        );
        let mut lookups = 0;
        let mut send = |request: crate::Request| {
            if calls.get() == 0 {
                return script(request);
            }
            lookups += 1;
            guide_answer(&request, &"b".repeat(40), &[])
        };
        let mut bytes = Vec::new();
        super::execute_diff(input, &crate::GITHUB_API, &mut send, &mut bytes)
            .expect("diff succeeds");
        assert_eq!((calls.get(), lookups), (1, 2));
        let value = serde_json::from_slice(&bytes).expect("one JSON object");
        (value, bytes)
    }

    fn shown_count(files: &[Value], shown: &str) -> usize {
        files.iter().filter(|file| file["shown"] == shown).count()
    }

    #[test]
    fn a_cut_diff_keeps_whole_files_in_order_lists_every_file_and_opens_with_its_notice() {
        let (paths, sections) = many_files();
        let text = sections.concat();
        assert!(
            (260 * 1024..280 * 1024).contains(&text.len()),
            "{}",
            text.len()
        );
        let (output, bytes) = cut_output(&text, json!({"owner":"octo","repo":"hello","number":7}));

        assert!(bytes.starts_with(br#"{"notice":"[dekopon: this diff is incomplete: "#));
        assert_eq!(output["diffTruncated"], true);
        assert_eq!(output["number"], 7);
        assert_eq!(output["diffBytes"], text.len());
        let diff = output["diff"].as_str().expect("diff");
        let files = output["files"].as_array().expect("files");
        assert_eq!(
            files
                .iter()
                .map(|file| file["path"].as_str().expect("path"))
                .collect::<Vec<_>>(),
            paths
        );
        let whole = shown_count(files, "whole");
        assert!(whole > 0 && whole < 52);
        assert_eq!(shown_count(files, "omitted"), 52 - whole);
        assert!(files[..whole].iter().all(|file| file["shown"] == "whole"));
        assert_eq!(diff, sections[..whole].concat());
        assert!(diff.len() <= crate::MAX_DIFF_OUT_BYTES);
        assert!(diff.len() + sections[whole].len() > crate::MAX_DIFF_OUT_BYTES);
        for (file, section) in files.iter().zip(&sections) {
            assert_eq!(file["bytes"], section.len());
        }
        assert_eq!(
            files[..whole]
                .iter()
                .map(|file| file["bytes"].as_u64().expect("bytes"))
                .sum::<u64>(),
            diff.len() as u64
        );
        let notice = output["notice"].as_str().expect("notice");
        assert_eq!(
            notice,
            format!(
                "[dekopon: this diff is incomplete: {whole} of 52 files shown whole ({} of {} bytes); {} files not shown, listed in files with shown \"omitted\". Read each one you need: get the two commits with gh pr view 7 -R octo/hello --json baseRefOid,headRefOid, then either git clone --bare octo/hello pr.git, git -C pr.git fetch origin BASE HEAD, git -C pr.git diff BASE HEAD -- PATH, or gh repo read-file PATH -R octo/hello --ref SHA at each commit. baseRefOid can be newer than the commit the branch began from; work merged in between then shows as removed, and is not this pull request's. If you can't read them, say in your answer which files you did not read, and send the operator a note with suggest_improvement, category limits.]",
                super::grouped(diff.len()),
                super::grouped(text.len()),
                52 - whole,
            )
        );
    }

    #[test]
    fn a_first_file_over_the_bound_is_shown_in_part_and_every_later_file_is_omitted() {
        let (_, sections) = many_files();
        let first = section("src/huge.rs", 3200);
        assert!(first.len() > crate::MAX_DIFF_OUT_BYTES);
        let text = format!("{first}{}", sections[..3].concat());
        let (output, _) = cut_output(&text, json!({"owner":"octo","repo":"hello","number":7}));
        let files = output["files"].as_array().expect("files");
        assert_eq!(files.len(), 4);
        assert_eq!(files[0]["path"], "src/huge.rs");
        assert_eq!(files[0]["shown"], "cut");
        assert_eq!(files[0]["bytes"], first.len());
        assert_eq!(shown_count(files, "omitted"), 3);
        let diff = output["diff"].as_str().expect("diff");
        assert_eq!(diff.len(), crate::MAX_DIFF_OUT_BYTES);
        assert!(first.starts_with(diff));
        let notice = output["notice"].as_str().expect("notice");
        assert!(
            notice.starts_with(&format!(
                "[dekopon: this diff is incomplete: 0 of 4 files shown whole ({} of {} bytes); 1 file shown in part, listed in files with shown \"cut\"; 3 files not shown, listed in files with shown \"omitted\". Read each one you need: ",
                super::grouped(diff.len()),
                super::grouped(text.len()),
            )),
            "{notice}"
        );
    }

    #[test]
    fn an_uncut_diff_is_number_diff_and_false_with_no_other_field() {
        let text = section("src/lib.rs", 3);
        let (output, bytes) = cut_output(&text, json!({"owner":"octo","repo":"hello","number":7}));
        assert_eq!(
            output,
            json!({"number": 7, "diff": text, "diffTruncated": false})
        );
        assert_eq!(
            bytes,
            format!(
                "{}\n",
                json!({"diff": text, "diffTruncated": false, "number": 7})
            )
            .into_bytes()
        );
    }

    #[test]
    fn an_excluded_file_is_not_listed_in_a_cut_diff() {
        let (paths, sections) = many_files();
        let text = sections.concat();
        let (output, _) = cut_output(
            &text,
            json!({"owner":"octo","repo":"hello","number":7,"exclude":["module_0*.rs"]}),
        );
        let files = output["files"].as_array().expect("files");
        assert_eq!(
            files
                .iter()
                .map(|file| file["path"].as_str().expect("path"))
                .collect::<Vec<_>>(),
            paths[10..]
        );
        assert_eq!(output["diffBytes"], sections[10..].concat().len());
        let whole = shown_count(files, "whole");
        assert_eq!(output["diff"], sections[10..10 + whole].concat());
    }

    #[test]
    fn a_path_with_a_quote_backslash_or_newline_is_only_a_json_string_in_files() {
        let special = r#""a/q\"\\\nz" "b/q\"\\\nz""#;
        let plain_path = "Q".repeat(r#"q\"\\\nz"#.len() + 2);
        let plain = format!("a/{plain_path} b/{plain_path}");
        assert_eq!(special.len(), plain.len());
        let (_, sections) = many_files();
        let header = |names: &str| format!("diff --git {names}\nnew file mode 100644\n");
        let notices = [special, plain.as_str()].map(|names| {
            let text = [
                sections[..40].concat(),
                header(names),
                sections[40..].concat(),
            ]
            .concat();
            let (output, bytes) =
                cut_output(&text, json!({"owner":"octo","repo":"hello","number":7}));
            let files = output["files"].as_array().expect("files");
            let expected = if names == special {
                "q\"\\\nz".to_owned()
            } else {
                plain_path.clone()
            };
            assert_eq!(files[40]["path"], expected.as_str());
            assert_eq!(files[40]["shown"], "omitted");
            let notice = output["notice"].as_str().expect("notice").to_owned();
            assert!(!notice.contains("q\\"), "{notice}");
            let serialized = String::from_utf8(bytes).expect("utf-8");
            assert_eq!(
                serialized
                    .matches(&serde_json::to_string(&expected).expect("json")[1..])
                    .count(),
                1
            );
            notice
        });
        assert_eq!(notices[0], notices[1]);
    }

    #[test]
    fn a_cut_name_only_diff_lists_each_name_line_as_a_whole_or_omitted_file() {
        let paths = (0..3000)
            .map(|index| format!("src/{}/file_{index:04}.rs", "d".repeat(80)))
            .collect::<Vec<_>>();
        let text = paths
            .iter()
            .map(|path| format!("diff --git a/{path} b/{path}\n+x\n"))
            .collect::<String>();
        let names = paths
            .iter()
            .map(|path| format!("{path}\n"))
            .collect::<String>();
        assert!(names.len() > crate::MAX_DIFF_OUT_BYTES);
        let (output, bytes) = cut_output(
            &text,
            json!({"owner":"octo","repo":"hello","number":7,"nameOnly":true}),
        );
        assert!(bytes.starts_with(br#"{"notice":"[dekopon: this diff is incomplete: "#));
        assert_eq!(output["diffBytes"], names.len());
        let files = output["files"].as_array().expect("files");
        assert_eq!(
            files
                .iter()
                .map(|file| file["path"].as_str().expect("path"))
                .collect::<Vec<_>>(),
            paths
        );
        let whole = shown_count(files, "whole");
        assert_eq!(shown_count(files, "omitted"), paths.len() - whole);
        assert_eq!(
            output["diff"],
            paths[..whole]
                .iter()
                .map(|path| format!("{path}\n"))
                .collect::<String>()
        );
        for (file, path) in files.iter().zip(&paths) {
            assert_eq!(file["bytes"], path.len() + 1);
        }
    }

    fn mail(index: usize, count: usize, subject: &str, files: &[String]) -> String {
        format!(
            "From {index:040x} Mon Sep 17 00:00:00 2001\nFrom: Example Author <author@example.com>\nDate: Tue, 1 Dec 2026 10:00:00 +0000\nSubject: [PATCH {index}/{count}] {subject}\n\n---\n {} files changed\n\n{}-- \n2.43.0\n\n",
            files.len(),
            files.concat()
        )
    }

    fn patch_input() -> Value {
        json!({"owner":"octo","repo":"hello","number":7,"patch":true})
    }

    #[test]
    fn an_uncut_patch_is_the_response_byte_for_byte() {
        let text = [
            mail(1, 2, "first", &[section("src/one.rs", 3)]),
            mail(
                2,
                2,
                "second",
                &[section("src/two.rs", 2), section("src/three.rs", 1)],
            ),
        ]
        .concat();
        let (output, _) = cut_output(&text, patch_input());
        assert_eq!(
            output,
            json!({"number": 7, "diff": text, "diffTruncated": false})
        );
    }

    #[test]
    fn a_one_commit_patch_over_the_bound_lists_its_one_file_cut_with_the_mail_header() {
        let text = mail(1, 1, "huge", &[section("src/huge.rs", 3200)]);
        let (output, _) = cut_output(&text, patch_input());
        assert_eq!(output["diffTruncated"], true);
        assert_eq!(output["diffBytes"], text.len());
        let files = output["files"].as_array().expect("files");
        assert_eq!(
            files,
            &[json!({"path": "src/huge.rs", "bytes": text.len(), "shown": "cut"})]
        );
        let diff = output["diff"].as_str().expect("diff");
        assert_eq!(diff.len(), crate::MAX_DIFF_OUT_BYTES);
        assert!(text.starts_with(diff));
    }

    #[test]
    fn a_cut_84_commit_patch_lists_84_files_each_with_its_path_and_bytes_summing_to_the_response() {
        let paths = (0..84)
            .map(|index| format!("src/commit_{index:02}.rs"))
            .collect::<Vec<_>>();
        let text = paths
            .iter()
            .enumerate()
            .map(|(index, path)| mail(index + 1, 84, "change", &[section(path, 35)]))
            .collect::<String>();
        assert!(text.len() > crate::MAX_DIFF_OUT_BYTES);
        let (output, _) = cut_output(&text, patch_input());
        assert_eq!(output["diffBytes"], text.len());
        let files = output["files"].as_array().expect("files");
        assert_eq!(
            files
                .iter()
                .map(|file| file["path"].as_str().expect("path"))
                .collect::<Vec<_>>(),
            paths
        );
        assert_eq!(
            files
                .iter()
                .map(|file| file["bytes"].as_u64().expect("bytes"))
                .sum::<u64>(),
            text.len() as u64
        );
        let diff = output["diff"].as_str().expect("diff");
        assert!(text.starts_with(diff));
        let whole = shown_count(files, "whole");
        assert!(whole > 0 && whole < 84);
        assert!(
            output["notice"]
                .as_str()
                .expect("notice")
                .starts_with(&format!(
                    "[dekopon: this diff is incomplete: {whole} of 84 files shown whole ("
                ))
        );
    }

    #[test]
    fn a_patch_one_byte_over_the_bound_is_cut_with_a_notice() {
        let file = section("src/big.rs", 2000);
        let short = mail(1, 1, "", std::slice::from_ref(&file)).len();
        let subject = "s".repeat(crate::MAX_DIFF_OUT_BYTES + 1 - short);
        let text = mail(1, 1, &subject, &[file]);
        assert_eq!(text.len(), crate::MAX_DIFF_OUT_BYTES + 1);
        let (output, bytes) = cut_output(&text, patch_input());
        assert!(bytes.starts_with(br#"{"notice":"[dekopon: this diff is incomplete: "#));
        assert_eq!(output["diffTruncated"], true);
        assert_eq!(output["diffBytes"], text.len());
        assert_eq!(output["files"][0]["path"], "src/big.rs");
        assert!(text.starts_with(output["diff"].as_str().expect("diff")));
    }

    #[test]
    fn a_cut_diff_lists_the_path_git_quoted_or_spaced_not_its_display_form() {
        let (_, sections) = many_files();
        let odd = [
            "diff --git \"a/caf\\303\\251\" \"b/caf\\303\\251\"\nindex 1..2 100644\n--- \"a/caf\\303\\251\"\n+++ \"b/caf\\303\\251\"\n@@ -1 +1 @@\n-a\n+b\n",
            "diff --git a/data b/file b/data b/file\nindex 1..2 100644\n--- a/data b/file\t\n+++ b/data b/file\t\n@@ -1 +1 @@\n-a\n+b\n",
            "diff --git a/old b/new b/kept b/new\nsimilarity index 90%\nrename from old b/new\nrename to kept b/new\n",
            "diff --git a/gone b/x b/gone b/x\ndeleted file mode 100644\nindex 1..0\n--- a/gone b/x\t\n+++ /dev/null\n@@ -1 +0,0 @@\n-a\n",
            "diff --git a/img b/y.png b/img b/y.png\nnew file mode 100644\nindex 0..1\nBinary files /dev/null and b/img b/y.png differ\n",
        ];
        let text = [sections.concat(), odd.concat()].concat();
        let (output, _) = cut_output(&text, json!({"owner":"octo","repo":"hello","number":7}));
        let files = output["files"].as_array().expect("files");
        assert_eq!(
            files[52..]
                .iter()
                .map(|file| (file["path"].as_str().expect("path"), file["shown"].as_str()))
                .collect::<Vec<_>>(),
            [
                ("café", Some("omitted")),
                ("data b/file", Some("omitted")),
                ("kept b/new", Some("omitted")),
                ("gone b/x", Some("omitted")),
                ("img b/y.png", Some("omitted")),
            ]
        );
    }
}
