use crate::actions::{self, Reads, Workflow};
use crate::{
    Base, HttpError, HttpErrorCode, Request, Response, error::ProviderError, invalid_input,
    invalid_response,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) const MAX_CACHE_DELETES: usize = 20;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    RepositoryNotVisible,
    NotFound,
    Conflict,
    Incomplete,
    IncompleteCacheList,
    TooManyCaches(usize),
}
impl From<Outcome> for ProviderError {
    fn from(value: Outcome) -> Self {
        let (code, message) = match value {
            Outcome::RepositoryNotVisible => (
                "forbidden",
                "repository not found or not visible to this login",
            ),
            Outcome::NotFound => ("not-found", "Actions target was not found"),
            Outcome::Conflict => (
                "actions-conflict",
                "operation does not apply to the observed target state",
            ),
            Outcome::IncompleteCacheList => (
                "incomplete-results",
                "the cache list could not be read whole; nothing was deleted",
            ),
            Outcome::TooManyCaches(count) => {
                return Self::new(
                    "incomplete-results",
                    format!(
                        "{count} caches match; at most {MAX_CACHE_DELETES} per call. Nothing was deleted."
                    ),
                );
            }
            Outcome::Incomplete => (
                "incomplete-results",
                "Actions discovery is incomplete; no further writes attempted",
            ),
        };
        Self::new(code, message)
    }
}
pub(crate) fn refused(
    response: &Response,
    access: crate::Access,
    repository: bool,
) -> ProviderError {
    let specific = match response.status {
        404 if repository => Some(Outcome::RepositoryNotVisible),
        404 => Some(Outcome::NotFound),
        409 => Some(Outcome::Conflict),
        _ => None,
    };
    crate::status_error(response, access, specific.map(ProviderError::from))
}
pub(crate) fn get(
    reads: &mut Reads<'_>,
    path: &str,
    repository: bool,
) -> Result<Value, ProviderError> {
    let response = send(reads, "GET", path, None)?;
    decoded(&response, repository)
}
fn decoded(response: &Response, repository: bool) -> Result<Value, ProviderError> {
    if response.status != 200 {
        return Err(refused(response, crate::Access::Read, repository));
    }
    crate::decode(&response.body)
}
pub(crate) fn send(
    reads: &mut Reads<'_>,
    method: &'static str,
    path: &str,
    body: Option<Value>,
) -> Result<Response, ProviderError> {
    send_or(reads, method, path, body, |code| match method {
        "GET" => crate::http_failed(code),
        _ => crate::write_failed(code),
    })
}
fn send_or(
    reads: &mut Reads<'_>,
    method: &'static str,
    path: &str,
    body: Option<Value>,
    failed: impl FnOnce(HttpErrorCode) -> ProviderError,
) -> Result<Response, ProviderError> {
    if reads.used >= reads.max {
        return Err(Outcome::Incomplete.into());
    }
    let uri = crate::url(reads.base, path)?;
    let request = match body {
        Some(body) => crate::github_json_request(method, uri, &body)?,
        None => crate::github_request(method, uri, crate::ACCEPT_JSON)?,
    };
    reads.used += 1;
    (reads.send)(request).map_err(|error| failed(error.code))
}
pub(crate) fn write(
    reads: &mut Reads<'_>,
    method: &'static str,
    path: &str,
    body: Option<Value>,
    expected: u16,
) -> Result<(), ProviderError> {
    let response = send(reads, method, path, body)?;
    if response.status == expected {
        return Ok(());
    }
    Err(refused(&response, crate::Access::Write, false))
}
pub(crate) fn repository(reads: &mut Reads<'_>, root: &str) -> Result<Value, ProviderError> {
    let value = get(reads, root, true)?;
    actions::positive(&value, "id")?;
    Ok(value)
}
pub(crate) fn workflow_path(workflow: &Workflow) -> String {
    match workflow {
        Workflow::Id(id) => id.to_string(),
        Workflow::File(file) => crate::percent_encode(file),
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(transparent)]
struct RunId(u64);
#[derive(Clone, Copy, Deserialize)]
#[serde(transparent)]
struct JobId(u64);
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunInput {
    owner: String,
    repo: String,
    run_id: RunId,
    expected_head_sha: Option<String>,
    #[serde(default)]
    failed: bool,
    job: Option<JobId>,
    #[serde(default)]
    debug: bool,
}
impl RunInput {
    fn validate(&self, id: &str) -> Result<(), ProviderError> {
        crate::validate_login(&self.owner)?;
        crate::validate_repo(&self.repo)?;
        crate::validate_expected_sha(self.expected_head_sha.as_deref())?;
        if self.run_id.0 == 0
            || self.job.is_some_and(|j| j.0 == 0)
            || (self.failed && self.job.is_some())
            || (id != crate::ids::RUN_RERUN && (self.failed || self.job.is_some() || self.debug))
        {
            return Err(invalid_input());
        }
        Ok(())
    }
}
pub(crate) fn validate(id: &str, input: Value) -> Result<(), ProviderError> {
    let input: RunInput = serde_json::from_value(input).map_err(|_| invalid_input())?;
    input.validate(id)
}
fn show_workflow_to_policy(
    reads: &mut Reads<'_>,
    root: &str,
    raw: &Value,
    run: &Value,
) -> Result<(), ProviderError> {
    let Some(file) = raw["path"]
        .as_str()
        .and_then(|path| path.strip_prefix(".github/workflows/"))
        .map(|path| path.split_once('@').map_or(path, |(file, _)| file))
    else {
        return Err(ProviderError::new(
            "actions-conflict",
            "this run has no workflow file under .github/workflows/, so it can't be changed here; nothing was changed",
        ));
    };
    let event = raw["event"].as_str().ok_or_else(invalid_response)?;
    let sha = run["headSha"].as_str().ok_or_else(invalid_response)?;
    let path = format!(
        "{root}/actions/workflows/{}/runs?event={}&head_sha={sha}&per_page=100",
        crate::percent_encode(file),
        crate::percent_encode(event),
    );
    let shown = actions::clean(file, 255);
    let response = send_or(reads, "GET", &path, None, |code| match code {
        HttpErrorCode::Denied => ProviderError::new(
            "forbidden",
            format!(
                "the owner's policy doesn't allow changing {shown} runs started by {}; nothing was changed",
                actions::clean(event, 64)
            ),
        ),
        _ => crate::http_failed(code),
    })?;
    let listed = decoded(&response, false)?;
    let runs = listed["workflow_runs"]
        .as_array()
        .ok_or_else(invalid_response)?;
    if !runs.iter().any(|row| row["id"] == run["databaseId"]) {
        return Err(ProviderError::new(
            "actions-conflict",
            format!("GitHub doesn't list this run under {shown}; nothing was changed"),
        ));
    }
    Ok(())
}
pub(crate) fn run(
    id: &str,
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    let input: RunInput = serde_json::from_value(input).map_err(|_| invalid_input())?;
    input.validate(id)?;
    let mut reads = Reads {
        base,
        send,
        used: 0,
        max: 5,
        target_errors: true,
    };
    let root = actions::root(&input.owner, &input.repo);
    repository(&mut reads, &root)?;
    let path = format!("{root}/actions/runs/{}", input.run_id.0);
    let raw = get(&mut reads, &path, false)?;
    let run = actions::run_row(&raw, Some(input.run_id.0), None)?;
    if input.expected_head_sha.as_ref().is_some_and(|sha| {
        !run["headSha"]
            .as_str()
            .is_some_and(|head| head.eq_ignore_ascii_case(sha))
    }) {
        return Err(ProviderError::new(
            "head-changed",
            "run head differs from expected SHA",
        ));
    }
    let status = run["status"].as_str().ok_or_else(invalid_response)?;
    let number = input.run_id.0;
    let conflict = |message| ProviderError::new("actions-conflict", message);
    if input.failed && run["conclusion"] == "success" {
        return Err(conflict(format!(
            "run {number} succeeded; no failed jobs to rerun"
        )));
    }
    if status == "completed" && matches!(id, crate::ids::RUN_CANCEL | crate::ids::RUN_FORCE_CANCEL)
    {
        let conclusion = run["conclusion"].as_str().ok_or_else(invalid_response)?;
        return Err(conflict(format!(
            "run {number} already completed ({conclusion}); nothing to cancel"
        )));
    }
    if status != "completed" && matches!(id, crate::ids::RUN_RERUN | crate::ids::RUN_DELETE) {
        return Err(conflict(format!(
            "run {number} is {status}; wait for completion before trying again"
        )));
    }
    let (method, target, expected, body) = match id {
        crate::ids::RUN_CANCEL => ("POST", format!("{path}/cancel"), 202, None),
        crate::ids::RUN_FORCE_CANCEL => ("POST", format!("{path}/force-cancel"), 202, None),
        crate::ids::RUN_DELETE => ("DELETE", path, 204, None),
        crate::ids::RUN_RERUN => {
            let target = if let Some(job) = input.job {
                let job_path = format!("{root}/actions/jobs/{}", job.0);
                let raw = get(&mut reads, &job_path, false)?;
                if actions::positive(&raw, "id")? != job.0
                    || raw["run_id"] != run["databaseId"]
                    || raw["run_attempt"] != run["attempt"]
                    || raw["head_sha"] != run["headSha"]
                {
                    return Err(invalid_response());
                }
                if raw["status"] != "completed" {
                    let state = actions::text(&raw, "status", 64)?.replace('\n', " ");
                    return Err(conflict(format!(
                        "job {} is {state}; wait for completion before rerunning",
                        job.0
                    )));
                }
                format!("{job_path}/rerun")
            } else {
                format!(
                    "{path}/{}",
                    if input.failed {
                        "rerun-failed-jobs"
                    } else {
                        "rerun"
                    }
                )
            };
            (
                "POST",
                target,
                201,
                Some(json!({"enable_debug_logging":input.debug})),
            )
        }
        _ => return Err(invalid_input()),
    };
    if id != crate::ids::RUN_DELETE {
        show_workflow_to_policy(&mut reads, &root, &raw, &run)?;
    }
    let attempt = actions::positive(&run, "attempt")?;
    write(&mut reads, method, &target, body, expected)?;
    let mut receipt = json!({"runId":input.run_id.0,"attempt":attempt,"headSha":run["headSha"],"status":run["status"],"outcome":"accepted","requestsUsed":reads.used});
    if id == crate::ids::RUN_RERUN {
        receipt["startedAttempt"] = json!(attempt + 1);
        if attempt > 1 {
            receipt["note"] = json!(
                "this run had already been rerun; a second rerun proves nothing more, so read the earlier attempts"
            );
        }
    }
    Ok(receipt)
}
pub(crate) fn schema(id: &str) -> Value {
    let mut properties = json!({"runId":{"type":"integer","minimum":1},"expectedHeadSha":{"type":"string","pattern":"^[a-fA-F0-9]{40}$"}});
    if id == crate::ids::RUN_RERUN {
        properties["failed"] = json!({"type":"boolean"});
        properties["debug"] = json!({"type":"boolean"});
        properties["job"] = json!({"type":"integer","minimum":1});
    }
    crate::repo_schema(properties, &["runId"])
}

pub(crate) fn unused(
    _: Value,
    _: &Base,
    _: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    Err(invalid_input())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_moved_run_head_keeps_the_head_changed_code_after_exactly_two_reads() {
        use crate::testutil::{json_response, scripted, step};
        let count = std::rc::Rc::new(std::cell::Cell::new(0));
        let repository_count = std::rc::Rc::clone(&count);
        let run_count = std::rc::Rc::clone(&count);
        let mut send = scripted(vec![
            step(
                move |request| {
                    repository_count.set(repository_count.get() + 1);
                    assert_eq!(request.method, "GET");
                    assert_eq!(request.uri, "https://api.github.com/repos/octo/hello");
                },
                json_response(200, &json!({"id":42})),
            ),
            step(
                move |request| {
                    run_count.set(run_count.get() + 1);
                    assert_eq!(request.method, "GET");
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/actions/runs/7"
                    );
                },
                json_response(
                    200,
                    &json!({"id":7,"run_attempt":2,"head_sha":"a".repeat(40),"status":"completed","conclusion":"success","event":"push","name":"CI","display_title":"CI","workflow_id":9,"html_url":"https://github.com/octo/hello/actions/runs/7"}),
                ),
            ),
        ]);
        let error = run(
            crate::ids::RUN_DELETE,
            json!({"owner":"octo","repo":"hello","runId":7,"expectedHeadSha":"b".repeat(40)}),
            &crate::GITHUB_API,
            &mut send,
        )
        .expect_err("head pin refusal");
        assert_eq!(error.code(), "head-changed");
        assert_eq!(count.get(), 2);
    }
    #[test]
    fn native_a_refused_workflow_read_names_the_file_and_event_and_sends_no_write() {
        use crate::testutil::{json_response, scripted, step};
        const HOST: &str = "https://api.github.com/repos/octo/hello";
        for (id, extra, status, job) in [
            (crate::ids::RUN_RERUN, json!({}), "completed", false),
            (
                crate::ids::RUN_RERUN,
                json!({"failed":true}),
                "completed",
                false,
            ),
            (crate::ids::RUN_RERUN, json!({"job":11}), "completed", true),
            (crate::ids::RUN_CANCEL, json!({}), "in_progress", false),
            (
                crate::ids::RUN_FORCE_CANCEL,
                json!({}),
                "in_progress",
                false,
            ),
        ] {
            for (code, label, message) in [
                (
                    HttpErrorCode::Denied,
                    "forbidden",
                    "the owner's policy doesn't allow changing release.yml runs started by pull_request; nothing was changed",
                ),
                (
                    HttpErrorCode::HostCallLimit,
                    "http-failed",
                    "request to GitHub failed (host-call-limit)",
                ),
            ] {
                let conclusion = (status == "completed").then_some("failure");
                let expect = |uri: String| {
                    move |request: &Request| {
                        assert_eq!((request.method.as_str(), &request.uri), ("GET", &uri));
                    }
                };
                let mut steps = vec![
                    step(expect(HOST.into()), json_response(200, &json!({"id":42}))),
                    step(
                        expect(format!("{HOST}/actions/runs/7")),
                        json_response(
                            200,
                            &json!({"id":7,"run_attempt":1,"head_sha":"a".repeat(40),"status":status,"conclusion":conclusion,"event":"pull_request","path":".github/workflows/release.yml","name":"Release","display_title":"Release","workflow_id":9,"html_url":"https://github.com/octo/hello/actions/runs/7"}),
                        ),
                    ),
                ];
                if job {
                    steps.push(step(
                        expect(format!("{HOST}/actions/jobs/11")),
                        json_response(
                            200,
                            &json!({"id":11,"run_id":7,"run_attempt":1,"head_sha":"a".repeat(40),"status":"completed"}),
                        ),
                    ));
                }
                steps.push(step(
                    expect(format!(
                        "{HOST}/actions/workflows/release.yml/runs?event=pull_request&head_sha={}&per_page=100",
                        "a".repeat(40)
                    )),
                    Err(HttpError {
                        code,
                        message: "secret host detail".into(),
                    }),
                ));
                let expected = steps.len();
                let sent = std::cell::Cell::new(0);
                let mut script = scripted(steps);
                let mut input = json!({"owner":"octo","repo":"hello","runId":7});
                input
                    .as_object_mut()
                    .expect("input")
                    .extend(extra.as_object().expect("extra").clone());
                let error = run(id, input, &crate::GITHUB_API, &mut |request| {
                    sent.set(sent.get() + 1);
                    script(request)
                })
                .expect_err("refused read");
                assert_eq!((error.code(), error.message()), (label, message), "{id}");
                assert_eq!(sent.get(), expected, "{id}");
            }
        }
    }
    #[test]
    fn native_actions_outcomes_match_variants_without_printed_error_dispatch() {
        use dekopon_provider_sdk::provider::Failure;
        for (status, repository, code, exit) in [
            (403, false, "forbidden", 3),
            (404, true, "forbidden", 3),
            (404, false, "not-found", 3),
            (409, false, "actions-conflict", 3),
            (422, false, "unprocessable", 3),
            (429, false, "rate-limited", 75),
            (502, false, "write-outcome-unknown", 5),
        ] {
            let error = refused(
                &Response {
                    status,
                    headers: vec![],
                    body: vec![],
                },
                crate::Access::Write,
                repository,
            );
            assert_eq!(error.code(), code);
            assert_eq!(Failure::code(&error).status().get(), exit);
        }
    }
}
