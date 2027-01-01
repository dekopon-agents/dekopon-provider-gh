use crate::{
    Base, HttpError, HttpErrorCode, Request, Response, error::ProviderError, invalid_input,
    invalid_response,
};
use clap::{Arg, ArgAction, ArgMatches, Command};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io::Write,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(crate) const LIST_FIELDS: &str = "databaseId,name,number,attempt,headSha,headBranch,event,status,conclusion,workflowName,workflowPath,displayTitle,createdAt,startedAt,updatedAt,url,workflowDatabaseId,wallClockSeconds";
pub(crate) const READ_FIELDS: &str = "databaseId,name,number,attempt,headSha,headBranch,event,status,conclusion,workflowName,workflowPath,displayTitle,createdAt,startedAt,updatedAt,url,workflowDatabaseId,wallClockSeconds,jobs,latestAttempt,existingAttempts,completedJobDurationSeconds";
const WORKFLOW_PATH_HELP: &str = "--json workflowPath is the workflow file's path, without any @ref. GitHub's own gh has no such field.";
const STATUSES: &[&str] = &[
    "queued",
    "in_progress",
    "completed",
    "requested",
    "waiting",
    "pending",
    "action_required",
    "cancelled",
    "failure",
    "neutral",
    "skipped",
    "stale",
    "startup_failure",
    "success",
    "timed_out",
];
const CONCLUSIONS: &[&str] = &[
    "action_required",
    "cancelled",
    "failure",
    "neutral",
    "skipped",
    "stale",
    "startup_failure",
    "success",
    "timed_out",
];

#[derive(Debug, PartialEq)]
pub(crate) enum ActionError {
    NotFoundOrNotAccessible,
    Incomplete,
    RunFailed,
    JobFailed(JobId),
}
impl From<ActionError> for ProviderError {
    fn from(value: ActionError) -> Self {
        let (code, message) = match value {
            ActionError::NotFoundOrNotAccessible => {
                ("not-found-or-not-accessible", "not found or not accessible")
            }
            ActionError::Incomplete => (
                "incomplete-results",
                "Actions results are incomplete; inspect coverage",
            ),
            ActionError::RunFailed => ("run-failed", "the selected run attempt did not succeed"),
            ActionError::JobFailed(job) => {
                return Self::new("run-failed", format!("job {job} did not succeed"));
            }
        };
        Self::new(code, message)
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(transparent)]
pub(crate) struct RunId(pub(crate) u64);
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(transparent)]
pub(crate) struct JobId(pub(crate) u64);
#[derive(Clone, Copy, Deserialize)]
#[serde(transparent)]
pub(crate) struct Attempt(pub(crate) u32);
impl std::fmt::Display for RunId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::fmt::Display for JobId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Deserialize, serde::Serialize)]
#[serde(untagged)]
pub(crate) enum Workflow {
    Id(u64),
    File(#[serde(deserialize_with = "Workflow::deserialize_file")] String),
}
impl Workflow {
    pub(crate) const DIRECTORY: &str = ".github/workflows/";
    const MAX_FILENAME: usize = 255;
    const FORMS: &str = "a positive workflow id or file (ci.yml or .github/workflows/ci.yml)";

    fn deserialize_file<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<String, D::Error> {
        Ok(Self::filename(&String::deserialize(deserializer)?).to_owned())
    }

    fn filename(value: &str) -> &str {
        value.strip_prefix(Self::DIRECTORY).unwrap_or(value)
    }

    pub(crate) fn cli(value: &str, argument: &str) -> Result<Value, ProviderError> {
        let workflow = match value.parse::<u64>() {
            Ok(id) => Self::Id(id),
            Err(_) => Self::File(Self::filename(value).to_owned()),
        };
        workflow.validate(argument)?;
        Ok(json!(workflow))
    }

    pub(crate) fn schema() -> Value {
        json!({"anyOf": [
            {"type": "integer", "minimum": 1},
            {"type": "string", "maxLength": Self::DIRECTORY.len() + Self::MAX_FILENAME}
        ]})
    }

    pub(crate) fn valid_file(file: &str) -> bool {
        file.len() <= Self::MAX_FILENAME
            && (file.ends_with(".yml") || file.ends_with(".yaml"))
            && file
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && !file.starts_with('.')
    }

    pub(crate) fn validate(&self, argument: &str) -> Result<(), ProviderError> {
        let valid = match self {
            Self::Id(id) => *id > 0,
            Self::File(file) => Self::valid_file(file),
        };
        if !valid {
            return Err(ProviderError::new(
                "invalid-input",
                format!("{argument} takes {}", Self::FORMS),
            ));
        }
        Ok(())
    }
    fn matches(&self, row: &Value) -> bool {
        match self {
            Self::Id(id) => row["id"].as_u64() == Some(*id),
            Self::File(name) => {
                row["path"].as_str().and_then(|p| p.rsplit('/').next()) == Some(name)
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListInput {
    owner: String,
    repo: String,
    #[serde(default = "default_limit")]
    limit: usize,
    workflow: Option<Workflow>,
    branch: Option<String>,
    user: Option<String>,
    event: Option<String>,
    created: Option<String>,
    commit: Option<String>,
    status: Option<String>,
    #[serde(default)]
    all: bool,
    #[serde(rename = "_cliOutput")]
    output: Option<String>,
}
fn default_limit() -> usize {
    20
}
impl ListInput {
    const MAX_REQUESTS: usize = 21;
    const MAX_WORKFLOW_PAGES: usize = 10;
    const MAX_RUN_PAGES: usize = 10;
    fn validate(&self) -> Result<(), ProviderError> {
        validate_repo(&self.owner, &self.repo)?;
        if !(1..=100).contains(&self.limit) {
            return Err(invalid_input());
        }
        if let Some(w) = &self.workflow {
            w.validate("--workflow")?;
        }
        if let Some(b) = &self.branch {
            crate::validate_ref(b)?;
        }
        if let Some(u) = &self.user {
            crate::validate_login(u)?;
        }
        if let Some(e) = &self.event
            && (e.is_empty()
                || e.len() > 64
                || !e.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            return Err(invalid_input());
        }
        if self.commit.as_ref().is_some_and(|s| !crate::is_sha(s))
            || self
                .status
                .as_ref()
                .is_some_and(|s| !STATUSES.contains(&s.as_str()))
            || self.created.as_ref().is_some_and(|s| !date_range(s))
        {
            return Err(invalid_input());
        }
        selection(self.output.as_deref(), LIST_FIELDS)
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadInput {
    owner: String,
    repo: String,
    run_id: RunId,
    attempt: Option<Attempt>,
    job: Option<JobId>,
    #[serde(default)]
    #[serde(rename = "verbose")]
    _verbose: bool,
    #[serde(default)]
    #[serde(rename = "exitStatus")]
    _exit_status: bool,
    #[serde(rename = "_cliOutput")]
    output: Option<String>,
}
impl ReadInput {
    const MAX_REQUESTS: usize = 29;
    const MAX_JOB_PAGES: usize = 10;
    const MAX_ANNOTATION_REQUESTS: usize = 16;
    const MAX_SELECTED_JOB_REQUESTS: usize = 21;
    fn validate(&self) -> Result<(), ProviderError> {
        validate_repo(&self.owner, &self.repo)?;
        if self.run_id.0 == 0
            || self.attempt.is_some_and(|v| v.0 == 0)
            || self.job.is_some_and(|v| v.0 == 0)
        {
            return Err(invalid_input());
        }
        selection(self.output.as_deref(), READ_FIELDS)
    }
}
pub(crate) fn selection(value: Option<&str>, allowed: &str) -> Result<(), ProviderError> {
    if let Some(value) = value {
        let mut seen = HashSet::new();
        if value.len() > 512
            || (!value.is_empty()
                && value
                    .split(',')
                    .any(|f| !allowed.split(',').any(|a| a == f) || !seen.insert(f)))
        {
            return Err(invalid_input());
        }
    }
    Ok(())
}
fn validate_repo(owner: &str, repo: &str) -> Result<(), ProviderError> {
    crate::validate_login(owner)?;
    crate::validate_repo(repo)
}
fn date_range(s: &str) -> bool {
    fn day(s: &str) -> bool {
        s.len() == 10
            && time::format_description::parse_borrowed::<2>("[year]-[month]-[day]")
                .is_ok_and(|f| time::Date::parse(s, &f).is_ok())
    }
    if let Some((a, b)) = s.split_once("..") {
        return (a != "*" || b != "*")
            && (a == "*" || day(a))
            && (b == "*" || day(b))
            && (a == "*" || b == "*" || a <= b);
    }
    day([">=", "<=", ">", "<"]
        .iter()
        .find_map(|p| s.strip_prefix(p))
        .unwrap_or(s))
}

pub(crate) struct Reads<'a> {
    pub(crate) base: &'a Base,
    pub(crate) send: &'a mut dyn FnMut(Request) -> Result<Response, HttpError>,
    pub(crate) used: usize,
    pub(crate) max: usize,
    pub(crate) target_errors: bool,
}
impl Reads<'_> {
    pub(crate) fn get(&mut self, path: &str) -> Result<Response, ProviderError> {
        if self.used >= self.max {
            return Err(ProviderError::new(
                "request-ceiling",
                "Actions request ceiling reached",
            ));
        }
        self.used += 1;
        let response = (self.send)(crate::github_request(
            "GET",
            crate::url(self.base, path)?,
            crate::ACCEPT_JSON,
        )?)
        .map_err(|error| crate::http_failed(error.code))?;
        if response.status == 200 {
            return Ok(response);
        }
        if self.target_errors {
            return Err(crate::action_writes::refused(
                &response,
                crate::Access::Read,
                false,
            ));
        }
        let missing = (response.status == 404).then(|| ActionError::NotFoundOrNotAccessible.into());
        Err(crate::status_error(&response, crate::Access::Read, missing))
    }

    pub(crate) fn value(&mut self, path: &str) -> Result<Value, ProviderError> {
        crate::decode(&self.get(path)?.body)
    }
}

#[derive(Default)]
pub(crate) struct Coverage {
    returned: usize,
    total: Option<u64>,
    reasons: Vec<&'static str>,
    notes: Vec<&'static str>,
    page_error: Option<ProviderError>,
    more: crate::More,
}
impl Coverage {
    fn mark(&mut self, reason: &'static str) {
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
    }
    pub(crate) fn report(self, value: Value, owner: &str, repo: &str) -> crate::Report {
        let mut report = crate::Report::from(value);
        if self.reasons.is_empty() {
            self.more.describe(
                self.returned,
                1,
                &format!("no matches in {owner}/{repo}"),
                "",
                &mut report,
            );
        }
        report.failure = self.page_error;
        report
    }
    pub(crate) fn json(&self) -> Value {
        let page_error = self
            .page_error
            .as_ref()
            .map(dekopon_provider_sdk::provider::Failure::code);
        json!({"returnedCount":self.returned,"total_count":self.total,"incomplete":!self.reasons.is_empty(),"reasons":self.reasons,"notes":self.notes,"pageError":page_error.as_ref().map(|code| code.as_str())})
    }
}
pub(crate) fn pages(
    reads: &mut Reads<'_>,
    path: &str,
    field: &str,
    bound: usize,
    limit: usize,
) -> Result<(Vec<Value>, Coverage), ProviderError> {
    pages_with(
        reads,
        path,
        field,
        bound,
        Collection::Complete(limit),
        |_, _| Ok(true),
        |value| Ok(value.clone()),
    )
}

pub(crate) enum Collection {
    Complete(usize),
    List(usize, crate::Projection),
}

pub(crate) fn pages_with(
    reads: &mut Reads<'_>,
    path: &str,
    field: &str,
    bound: usize,
    collection: Collection,
    mut eligible: impl FnMut(&Value, bool) -> Result<bool, ProviderError>,
    mut project: impl FnMut(&Value) -> Result<Value, ProviderError>,
) -> Result<(Vec<Value>, Coverage), ProviderError> {
    let (limit, listing) = match collection {
        Collection::Complete(limit) => (limit, None),
        Collection::List(limit, projection) => (limit, Some(projection)),
    };
    let mut result = Vec::new();
    let mut coverage = Coverage::default();
    let mut seen = HashSet::new();
    for page in 1..=bound {
        let response = match reads.get(&format!(
            "{path}{}page={page}&per_page=100",
            if path.ends_with('?') { "" } else { "&" }
        )) {
            Ok(response) => response,
            Err(error) if listing.is_some() && coverage.total.is_some() => {
                coverage.mark("page-failed");
                coverage.page_error = Some(error);
                break;
            }
            Err(error) => return Err(error),
        };
        let value: Value = crate::decode(&response.body)?;
        let total = value["total_count"].as_u64().ok_or_else(invalid_response)?;
        let items = value[field].as_array().ok_or_else(invalid_response)?;
        if items.len() > 100 || total < (items.len() as u64) {
            return Err(invalid_response());
        }
        if coverage
            .total
            .replace(total)
            .is_some_and(|old| old != total)
        {
            coverage.mark("count-changed");
        }
        let mut extra = false;
        for item in items {
            let id = positive(item, "id")?;
            if !seen.insert(id) {
                coverage.mark("duplicate-id");
                continue;
            }
            let row = (result.len() < limit).then(|| project(item)).transpose()?;
            if eligible(item, row.is_some())? {
                if let Some(row) = row {
                    result.push(row);
                } else {
                    extra = true;
                }
            }
        }
        let next = crate::has_next_link(&response);
        if listing.is_some()
            && ((!next && total != seen.len() as u64) || (next && total <= seen.len() as u64))
        {
            coverage.mark("count-mismatch");
        }
        if result.len() >= limit {
            if let Some(projection) = listing {
                coverage.more = projection.remaining(extra, next, Some(total));
                if next || extra || total > seen.len() as u64 {
                    coverage.notes.push("limit");
                }
            } else if next || extra || total > result.len() as u64 {
                coverage.mark("limit");
            }
            break;
        }
        if !next {
            if total != seen.len() as u64 {
                coverage.mark("count-mismatch");
            }
            break;
        }
        if page == bound {
            coverage.mark("page-bound");
        }
    }
    coverage.returned = result.len();
    Ok((result, coverage))
}
pub(crate) fn root(owner: &str, repo: &str) -> String {
    format!(
        "/repos/{}/{}",
        crate::percent_encode(owner),
        crate::percent_encode(repo)
    )
}
fn repository(reads: &mut Reads<'_>, root: &str) -> Result<(), ProviderError> {
    let repo = reads.value(root)?;
    positive(&repo, "id")?;
    Ok(())
}

pub(crate) fn list(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let input: ListInput = serde_json::from_value(input).map_err(|_| invalid_input())?;
    input.validate()?;
    let mut reads = Reads {
        base,
        send,
        used: 0,
        max: ListInput::MAX_REQUESTS,
        target_errors: false,
    };
    let root = root(&input.owner, &input.repo);
    repository(&mut reads, &root)?;
    let (workflows, workflow_coverage) = pages(
        &mut reads,
        &format!("{root}/actions/workflows?"),
        "workflows",
        ListInput::MAX_WORKFLOW_PAGES,
        1000,
    )?;
    let mut states = BTreeMap::new();
    let mut selected = None;
    for workflow in &workflows {
        let id = positive(workflow, "id")?;
        let state = string(workflow, "state")?;
        if ![
            "active",
            "deleted",
            "disabled_fork",
            "disabled_inactivity",
            "disabled_manually",
        ]
        .contains(&state)
        {
            return Err(invalid_response());
        }
        if input.workflow.as_ref().is_some_and(|w| w.matches(workflow)) {
            selected = Some(id);
        }
        states.insert(id, state);
    }
    let mut coverage_reasons = workflow_coverage.reasons.clone();
    let target = match (&input.workflow, selected) {
        (Some(_), Some(id)) => format!("{root}/actions/workflows/{id}/runs?"),
        (Some(_), None) if !workflow_coverage.reasons.is_empty() => {
            return Ok(crate::Report::from(
                json!({"runs":[],"coverage":{"returnedCount":0,"total_count":null,"incomplete":true,"reasons":["workflow-unresolved"]},"workflowCoverage":workflow_coverage.json(),"requestsUsed":reads.used}),
            ));
        }
        (Some(_), None) => return Err(ActionError::NotFoundOrNotAccessible.into()),
        (None, _) => format!("{root}/actions/runs?"),
    };
    let mut path = target;
    for (key, value) in [
        ("branch", input.branch.as_ref()),
        ("actor", input.user.as_ref()),
        ("event", input.event.as_ref()),
        ("created", input.created.as_ref()),
        ("head_sha", input.commit.as_ref()),
        ("status", input.status.as_ref()),
    ] {
        if let Some(v) = value {
            path.push_str(&format!(
                "{}{key}={}",
                if path.ends_with('?') { "" } else { "&" },
                crate::percent_encode(v)
            ));
        }
    }
    let mut disabled = HashSet::new();
    let filter = !input.all && input.workflow.is_none();
    let (output, mut coverage) = pages_with(
        &mut reads,
        &path,
        "workflow_runs",
        ListInput::MAX_RUN_PAGES,
        Collection::List(input.limit, crate::Projection::drops_rows_when(filter)),
        |run, needed| {
            if !filter {
                return Ok(true);
            }
            let Some(workflow) = run["workflow_id"].as_u64() else {
                return Ok(false);
            };
            match states.get(&workflow) {
                Some(&"active") => Ok(true),
                Some(state) => {
                    if state.starts_with("disabled_") {
                        disabled.insert(workflow);
                    }
                    Ok(false)
                }
                None => {
                    if needed {
                        coverage_reasons.push("workflow-unresolved");
                    }
                    Ok(false)
                }
            }
        },
        |run| {
            let mut row = run_row(run, None, None)?;
            selected_fields(&mut row, run, input.output.as_deref())?;
            Ok(row)
        },
    )?;
    for reason in coverage_reasons {
        coverage.mark(reason);
    }
    let value = json!({"runs":output,"coverage":coverage.json(),"workflowCoverage":workflow_coverage.json(),"requestsUsed":reads.used});
    let mut report = coverage.report(value, &input.owner, &input.repo);
    let count = disabled.len();
    if count > 0 {
        let noun = if count == 1 { "workflow" } else { "workflows" };
        report.add(&format!(
            "runs of {count} disabled {noun} left out; use --all"
        ));
    }
    Ok(report)
}

fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str, ProviderError> {
    v[key].as_str().ok_or_else(invalid_response)
}
pub(crate) fn positive(v: &Value, key: &str) -> Result<u64, ProviderError> {
    v[key]
        .as_u64()
        .filter(|id| *id > 0)
        .ok_or_else(invalid_response)
}
pub(crate) fn clean(s: &str, max: usize) -> String {
    crate::marked_text(
        &s.chars().filter(|c| !c.is_control()).collect::<String>(),
        max,
    )
}
pub(crate) fn text(v: &Value, key: &str, max: usize) -> Result<String, ProviderError> {
    Ok(clean(string(v, key)?, max))
}
pub(crate) fn stamp(v: &Value, key: &str) -> Result<Value, ProviderError> {
    match &v[key] {
        Value::Null => Ok(Value::Null),
        Value::String(s) if s.len() <= 64 => {
            OffsetDateTime::parse(s, &Rfc3339).map_err(|_| invalid_response())?;
            Ok(json!(s))
        }
        _ => Err(invalid_response()),
    }
}
fn duration(start: &Value, end: &Value) -> Result<Option<i64>, ProviderError> {
    let (Some(start), Some(end)) = (start.as_str(), end.as_str()) else {
        return Ok(None);
    };
    let start = OffsetDateTime::parse(start, &Rfc3339).map_err(|_| invalid_response())?;
    let end = OffsetDateTime::parse(end, &Rfc3339).map_err(|_| invalid_response())?;
    Ok((end >= start).then(|| end.unix_timestamp() - start.unix_timestamp()))
}
fn state(v: &Value) -> Result<(&str, Value), ProviderError> {
    let status = string(v, "status")?;
    if !STATUSES[..6].contains(&status) {
        return Err(invalid_response());
    }
    let conclusion = match &v["conclusion"] {
        Value::Null => Value::Null,
        Value::String(s) if CONCLUSIONS.contains(&s.as_str()) => json!(s),
        _ => return Err(invalid_response()),
    };
    if status == "completed" && conclusion.is_null() {
        return Err(invalid_response());
    }
    Ok((status, conclusion))
}
pub(crate) fn run_row(
    run: &Value,
    expected_id: Option<u64>,
    expected_attempt: Option<u32>,
) -> Result<Value, ProviderError> {
    let id = positive(run, "id")?;
    let attempt = positive(run, "run_attempt")?;
    if attempt > u32::MAX as u64
        || expected_id.is_some_and(|v| v != id)
        || expected_attempt.is_some_and(|v| u64::from(v) != attempt)
        || !crate::is_sha(string(run, "head_sha")?)
    {
        return Err(invalid_response());
    }
    let (status, conclusion) = state(run)?;
    let start = stamp(run, "run_started_at")?;
    let updated = stamp(run, "updated_at")?;
    let wall = if status == "completed" {
        duration(&start, &updated)?
    } else {
        None
    };
    let branch = match &run["head_branch"] {
        Value::Null => Value::Null,
        Value::String(s) => json!(clean(s, crate::MAX_REF_BYTES)),
        _ => return Err(invalid_response()),
    };
    Ok(
        json!({"databaseId":id,"attempt":attempt,"run_attempt":attempt,"headSha":string(run,"head_sha")?,"headBranch":branch,"event":text(run,"event",64)?,"status":status,"conclusion":conclusion,"workflowName":text(run,"name",256)?,"displayTitle":text(run,"display_title",256)?,"workflowDatabaseId":positive(run,"workflow_id")?,"createdAt":stamp(run,"created_at")?,"startedAt":start,"updatedAt":updated,"wallClockSeconds":wall,"url":text(run,"html_url",2048)?}),
    )
}
fn without_ref(path: &str) -> &str {
    [".yml@", ".yaml@"]
        .iter()
        .filter_map(|mark| path.find(mark).map(|at| at + mark.len() - 1))
        .min()
        .map_or(path, |end| &path[..end])
}
fn selected_fields(
    row: &mut Value,
    run: &Value,
    fields: Option<&str>,
) -> Result<(), ProviderError> {
    for field in fields.into_iter().flat_map(|fields| fields.split(',')) {
        match field {
            "name" => row["name"] = row["workflowName"].clone(),
            "number" => row["number"] = json!(positive(run, "run_number")?),
            "workflowPath" => {
                row["workflowPath"] = json!(clean(without_ref(string(run, "path")?), 1024));
            }
            _ => {}
        }
    }
    Ok(())
}

fn job_row(job: &Value, run: &Value) -> Result<Value, ProviderError> {
    let id = positive(job, "id")?;
    if job["run_id"] != run["databaseId"]
        || job["run_attempt"] != run["attempt"]
        || job["head_sha"] != run["headSha"]
    {
        return Err(invalid_response());
    }
    let (status, conclusion) = state(job)?;
    let start = stamp(job, "started_at")?;
    let end = stamp(job, "completed_at")?;
    let elapsed = if status == "completed" {
        duration(&start, &end)?
    } else {
        None
    };
    let steps = job["steps"].as_array().ok_or_else(invalid_response)?;
    if steps.len() > 1000 {
        return Err(invalid_response());
    }
    let mut projected = Vec::new();
    let mut seen = HashSet::new();
    for step in steps {
        let number = positive(step, "number")?;
        if !seen.insert(number) {
            return Err(invalid_response());
        }
        let (status, conclusion) = state(step)?;
        projected.push(json!({"number":number,"name":text(step,"name",256)?,"status":status,"conclusion":conclusion,"startedAt":stamp(step,"started_at")?,"completedAt":stamp(step,"completed_at")?}));
    }
    Ok(
        json!({"databaseId":id,"runId":run["databaseId"],"attempt":run["attempt"],"run_attempt":run["attempt"],"headSha":run["headSha"],"name":text(job,"name",256)?,"url":text(job,"html_url",2048)?,"status":status,"conclusion":conclusion,"startedAt":start,"completedAt":end,"durationSeconds":elapsed,"steps":projected,"annotations":[],"annotationCoverage":{"returnedCount":0,"total_count":0,"incomplete":false,"reasons":[]}}),
    )
}

pub(crate) fn read(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let input: ReadInput = serde_json::from_value(input).map_err(|_| invalid_input())?;
    input.validate()?;
    let max = if input.job.is_some() {
        ReadInput::MAX_SELECTED_JOB_REQUESTS
    } else {
        ReadInput::MAX_REQUESTS
    };
    let mut reads = Reads {
        base,
        send,
        used: 0,
        max,
        target_errors: false,
    };
    let root = root(&input.owner, &input.repo);
    repository(&mut reads, &root)?;
    let latest = reads.value(&format!("{root}/actions/runs/{}", input.run_id))?;
    let latest_row = run_row(&latest, Some(input.run_id.0), None)?;
    let latest_attempt = latest_row["attempt"]
        .as_u64()
        .ok_or_else(invalid_response)? as u32;
    let attempt = input.attempt.map_or(latest_attempt, |v| v.0);
    if attempt > latest_attempt {
        return Err(ActionError::NotFoundOrNotAccessible.into());
    }
    let (mut run, raw) = if input.attempt.is_some() {
        let value = reads.value(&format!(
            "{root}/actions/runs/{}/attempts/{attempt}",
            input.run_id
        ))?;
        let row = run_row(&value, Some(input.run_id.0), Some(attempt))?;
        if row["headSha"] != latest_row["headSha"] {
            return Err(invalid_response());
        }
        (row, value)
    } else {
        (latest_row, latest)
    };
    selected_fields(&mut run, &raw, input.output.as_deref())?;
    run["latestAttempt"] = json!(latest_attempt);
    run["existingAttempts"] = json!({"first":1,"last":latest_attempt});
    if input.job.is_none()
        && let Some(fields) = input.output.as_deref()
        && !fields.is_empty()
        && !fields
            .split(',')
            .any(|field| matches!(field, "jobs" | "completedJobDurationSeconds"))
    {
        run["coverage"] = Coverage {
            returned: 1,
            total: Some(1),
            ..Default::default()
        }
        .json();
        run["coverage"]["scope"] = json!("run");
        run["requestsUsed"] = json!(reads.used);
        return Ok(run.into());
    }

    let jobs_path = format!(
        "{root}/actions/runs/{}/attempts/{attempt}/jobs?",
        input.run_id
    );
    let (raw_jobs, mut coverage) = if let Some(job) = input.job {
        let value = reads.value(&format!("{root}/actions/jobs/{job}"))?;
        if positive(&value, "id")? != job.0 {
            return Err(invalid_response());
        }
        job_row(&value, &run)?;
        let count = reads.value(&format!("{jobs_path}per_page=1&page=1"))?;
        let total = positive(&count, "total_count")?;
        let rows = count["jobs"].as_array().ok_or_else(invalid_response)?;
        if rows.len() != 1 {
            return Err(invalid_response());
        }
        job_row(&rows[0], &run)?;
        if total == 1 && rows[0]["id"] != value["id"] {
            return Err(invalid_response());
        }
        let c = Coverage {
            returned: 1,
            total: Some(total),
            reasons: Vec::new(),
            ..Default::default()
        };
        (vec![value], c)
    } else {
        pages(
            &mut reads,
            &jobs_path,
            "jobs",
            ReadInput::MAX_JOB_PAGES,
            1000,
        )?
    };
    let mut jobs = Vec::new();
    let mut sum = 0i64;
    let mut completed = 0usize;
    let mut annotation_requests = 0;
    let mut refusal = None;
    for raw in raw_jobs {
        let mut job = job_row(&raw, &run)?;
        if let Some(seconds) = job["durationSeconds"].as_i64() {
            sum = sum.checked_add(seconds).ok_or_else(invalid_response)?;
            completed += 1;
        }
        if job["conclusion"] == "failure"
            || job["conclusion"] == "timed_out"
            || job["conclusion"] == "startup_failure"
        {
            let (annotations, ac) = if refusal.is_some() {
                let mut skipped = Coverage::default();
                skipped.mark("skipped-after-refusal");
                (Vec::new(), skipped)
            } else {
                annotations(&mut reads, &root, &raw, &run, &mut annotation_requests)?
            };
            if !ac.reasons.is_empty() {
                coverage.mark("annotations-incomplete");
            }
            job["annotations"] = json!(annotations);
            job["annotationCoverage"] = ac.json();
            if let Some(error) = ac.page_error {
                refusal = Some(ProviderError::new(
                    "forbidden",
                    format!(
                        "annotations for job {} could not be read: {error}",
                        job["databaseId"]
                    ),
                ));
            }
        }
        jobs.push(job);
    }
    let partial = coverage.total != Some(completed as u64);
    run["jobs"] = json!(jobs);
    run["completedJobDurationSeconds"] = json!(sum);
    run["jobDurationCoverage"] = json!({"completedJobs":completed,"jobsRead":coverage.returned,"totalJobs":coverage.total,"partial":partial});
    run["coverage"] = coverage.json();
    run["coverage"]["scope"] = json!(if input.job.is_some() {
        "selected-job"
    } else {
        "attempt-jobs"
    });
    run["requestsUsed"] = json!(reads.used);
    let mut report = crate::Report::from(run);
    report.failure = refusal;
    Ok(report)
}
#[derive(Debug)]
pub(crate) enum LogMetadataError {
    SourceChanged,
    NotFound,
    Refused(Response),
    RequestLimit,
    Transport(HttpErrorCode),
    InvalidRequest,
    InvalidResponse,
}

struct LogMetadataReads<'a> {
    pub(crate) base: &'a Base,
    pub(crate) send: &'a mut dyn FnMut(Request) -> Result<Response, HttpError>,
    pub(crate) used: usize,
}
impl LogMetadataReads<'_> {
    const MAX_REQUESTS: usize = 13;
    pub(crate) fn get(&mut self, path: &str) -> Result<Response, LogMetadataError> {
        if self.used >= Self::MAX_REQUESTS {
            return Err(LogMetadataError::RequestLimit);
        }
        let uri = crate::url(self.base, path).map_err(|_| LogMetadataError::InvalidRequest)?;
        let request = crate::github_request("GET", uri, crate::ACCEPT_JSON)
            .map_err(|_| LogMetadataError::InvalidRequest)?;
        self.used += 1;
        let response =
            (self.send)(request).map_err(|error| LogMetadataError::Transport(error.code))?;
        if response.status != 200 {
            return Err(LogMetadataError::Refused(response));
        }
        Ok(response)
    }
    pub(crate) fn value(&mut self, path: &str) -> Result<Value, LogMetadataError> {
        serde_json::from_slice(&self.get(path)?.body).map_err(|_| LogMetadataError::InvalidResponse)
    }
    fn jobs(&mut self, path: &str) -> Result<(Vec<Value>, Coverage), LogMetadataError> {
        let mut result = Vec::new();
        let mut coverage = Coverage::default();
        let mut seen = HashSet::new();
        for page in 1..=10 {
            let response = self.get(&format!("{path}page={page}&per_page=100"))?;
            let value: Value = serde_json::from_slice(&response.body)
                .map_err(|_| LogMetadataError::InvalidResponse)?;
            let total = value["total_count"]
                .as_u64()
                .ok_or(LogMetadataError::InvalidResponse)?;
            let items = value["jobs"]
                .as_array()
                .ok_or(LogMetadataError::InvalidResponse)?;
            if items.len() > 100 || total < items.len() as u64 {
                return Err(LogMetadataError::InvalidResponse);
            }
            if coverage
                .total
                .replace(total)
                .is_some_and(|old| old != total)
            {
                coverage.mark("count-changed");
            }
            for item in items {
                let id = positive(item, "id").map_err(|_| LogMetadataError::InvalidResponse)?;
                if !seen.insert(id) {
                    coverage.mark("duplicate-id");
                    continue;
                }
                result.push(item.clone());
            }
            let next = crate::has_next_link(&response);
            if result.len() >= 1000 {
                if next || total > result.len() as u64 {
                    coverage.mark("limit");
                }
                break;
            }
            if !next {
                if total != seen.len() as u64 {
                    coverage.mark("count-mismatch");
                }
                break;
            }
            if page == 10 {
                coverage.mark("page-bound");
            }
        }
        coverage.returned = result.len();
        Ok((result, coverage))
    }
}

pub(crate) fn log_metadata(
    input: &crate::logs::Input,
    pinned_sha: Option<&str>,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, LogMetadataError> {
    let mut reads = LogMetadataReads {
        base,
        send,
        used: 0,
    };
    let root = root(&input.owner, &input.repo);
    positive(&reads.value(&root)?, "id").map_err(|_| LogMetadataError::InvalidResponse)?;
    let latest = reads.value(&format!("{root}/actions/runs/{}", input.run_id))?;
    let latest = run_row(&latest, Some(input.run_id.0), None)
        .map_err(|_| LogMetadataError::InvalidResponse)?;
    let latest_attempt = latest["attempt"]
        .as_u64()
        .ok_or(LogMetadataError::InvalidResponse)? as u32;
    let attempt = input.attempt.map_or(latest_attempt, |v| v.0);
    if let Some(sha) = pinned_sha
        && (latest["headSha"] != sha || attempt > latest_attempt)
    {
        return Err(LogMetadataError::SourceChanged);
    }
    if attempt > latest_attempt {
        return Err(LogMetadataError::NotFound);
    }
    let check_source = |raw: &Value| {
        if let Some(sha) = pinned_sha
            && (raw["run_attempt"] != attempt || raw["head_sha"] != sha)
        {
            return Err(LogMetadataError::SourceChanged);
        }
        Ok(())
    };
    let run = if input.attempt.is_some() {
        let raw = reads.value(&format!(
            "{root}/actions/runs/{}/attempts/{attempt}",
            input.run_id
        ))?;
        check_source(&raw)?;
        let row = run_row(&raw, Some(input.run_id.0), Some(attempt))
            .map_err(|_| LogMetadataError::InvalidResponse)?;
        if row["headSha"] != latest["headSha"] {
            return Err(LogMetadataError::InvalidResponse);
        }
        row
    } else {
        latest
    };
    let (raw, coverage) = if let Some(job) = input.job {
        let raw = reads.value(&format!("{root}/actions/jobs/{job}"))?;
        if positive(&raw, "id").map_err(|_| LogMetadataError::InvalidResponse)? != job.0 {
            return Err(LogMetadataError::InvalidResponse);
        }
        check_source(&raw)?;
        (vec![raw], Coverage::default())
    } else {
        reads.jobs(&format!(
            "{root}/actions/runs/{}/attempts/{attempt}/jobs?",
            input.run_id
        ))?
    };
    let jobs = raw
        .iter()
        .map(|raw| job_row(raw, &run))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| LogMetadataError::InvalidResponse)?;
    Ok(
        json!({"runId":input.run_id.0,"attempt":attempt,"headSha":run["headSha"],"conclusion":run["conclusion"],"jobs":jobs,"coverage":coverage.json(),"metadataRequests":reads.used}),
    )
}

fn check_id(raw: &Value, root: &str) -> Result<u64, ProviderError> {
    let value = string(raw, "check_run_url")?;
    let (prefix, id) = value.rsplit_once('/').ok_or_else(invalid_response)?;
    let id = id
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(invalid_response)?;
    if !prefix
        .to_ascii_lowercase()
        .ends_with(&format!("{root}/check-runs").to_ascii_lowercase())
        || value.len() > 2048
        || value.chars().any(char::is_control)
    {
        return Err(invalid_response());
    }
    Ok(id)
}
fn annotations(
    reads: &mut Reads<'_>,
    root: &str,
    raw: &Value,
    run: &Value,
    used: &mut usize,
) -> Result<(Vec<Value>, Coverage), ProviderError> {
    let mut coverage = Coverage::default();
    let mut result = Vec::new();
    if *used >= ReadInput::MAX_ANNOTATION_REQUESTS {
        coverage.mark("annotation-bound");
        return Ok((result, coverage));
    }
    let id = check_id(raw, root)?;
    *used += 1;
    let mut request = |path: &str, coverage: &mut Coverage| match reads.get(path) {
        Ok(response) => Ok(Some(response)),
        Err(error) if error.forbidden() => {
            coverage.mark("page-failed");
            coverage.page_error = Some(error);
            Ok(None)
        }
        Err(error) => Err(error),
    };
    let Some(response) = request(&format!("{root}/check-runs/{id}"), &mut coverage)? else {
        return Ok((result, coverage));
    };
    let check: Value = crate::decode(&response.body)?;
    if positive(&check, "id")? != id || check["head_sha"] != run["headSha"] {
        return Err(invalid_response());
    }
    let total = check["output"]["annotations_count"]
        .as_u64()
        .ok_or_else(invalid_response)?;
    coverage.total = Some(total);
    let mut page = 1;
    while (result.len() as u64) < total {
        if *used >= ReadInput::MAX_ANNOTATION_REQUESTS {
            coverage.mark("annotation-bound");
            break;
        }
        *used += 1;
        let Some(response) = request(
            &format!("{root}/check-runs/{id}/annotations?per_page=100&page={page}"),
            &mut coverage,
        )?
        else {
            coverage.returned = result.len();
            return Ok((result, coverage));
        };
        let rows: Vec<Value> = crate::decode(&response.body)?;
        if rows.len() > 100 {
            return Err(invalid_response());
        }
        for row in rows {
            let start = positive(&row, "start_line")?;
            let end = positive(&row, "end_line")?;
            if end < start {
                return Err(invalid_response());
            }
            let level = string(&row, "annotation_level")?;
            if !["notice", "warning", "failure"].contains(&level) {
                return Err(invalid_response());
            }
            result.push(json!({"untrusted":true,"path":text(&row,"path",1024)?,"startLine":start,"endLine":end,"level":level,"message":text(&row,"message",4096)?,"title":match &row["title"] {Value::Null=>Value::Null,Value::String(s)=>json!(clean(s,256)),_=>return Err(invalid_response())}}));
        }
        if !crate::has_next_link(&response) {
            break;
        }
        if result.len() as u64 >= total {
            coverage.mark("count-mismatch");
            break;
        }
        page += 1;
    }
    coverage.returned = result.len();
    if result.len() as u64 != total {
        coverage.mark("count-mismatch");
    }
    Ok((result, coverage))
}

fn view_failure(run: &Value, job: Option<JobId>, output: Option<&str>) -> Option<ActionError> {
    let (target, failure) = match (output, job) {
        (Some(""), Some(id)) => (&run["jobs"][0], ActionError::JobFailed(id)),
        (Some(""), None) => (run, ActionError::RunFailed),
        (Some(_), _) => return None,
        (None, _) => {
            return (run["status"] == "completed"
                && !matches!(
                    run["conclusion"].as_str(),
                    Some("success" | "neutral" | "skipped")
                ))
            .then_some(ActionError::RunFailed);
        }
    };
    (target["status"] == "completed"
        && matches!(
            target["conclusion"].as_str(),
            Some("failure" | "timed_out" | "startup_failure" | "action_required")
        ))
    .then_some(failure)
}

pub(crate) fn execute(
    id: &str,
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    out: &mut dyn Write,
) -> Result<(), ProviderError> {
    let selection = input
        .get("_cliOutput")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let verbose = input["verbose"] == true;
    let exit = input["exitStatus"] == true;
    let job = input["job"].as_u64().map(JobId);
    let report = if id == crate::ids::RUN_LIST {
        list(input, base, send)?
    } else {
        read(input, base, send)?
    };
    let value = &report.value;
    let rendered = match selection.as_deref() {
        Some("") => Some(render(value, id == crate::ids::RUN_LIST, verbose)?),
        Some(fields) => Some(
            serde_json::to_string(&selected(value, fields, id == crate::ids::RUN_LIST)?)
                .map_err(|_| invalid_response())?
                + "\n",
        ),
        None => None,
    };
    let failure = if value["coverage"]["incomplete"] == true {
        Some(ActionError::Incomplete)
    } else if exit {
        view_failure(value, job, selection.as_deref())
    } else {
        None
    };
    report.write(id, out, rendered.as_deref())?;
    if let Some(error) = failure {
        return Err(error.into());
    }
    Ok(())
}
fn selected(value: &Value, fields: &str, list: bool) -> Result<Value, ProviderError> {
    let project = |row: &Value| -> Result<Value, ProviderError> {
        let row = row.as_object().ok_or_else(invalid_response)?;
        let mut selected = Map::new();
        for field in fields.split(',').chain([
            "databaseId",
            "attempt",
            "run_attempt",
            "headSha",
            "headBranch",
            "event",
            "status",
            "conclusion",
            "workflowName",
            "coverage",
            "jobDurationCoverage",
        ]) {
            if let Some(v) = row.get(field) {
                selected.insert(field.into(), v.clone());
            }
        }
        Ok(Value::Object(selected))
    };
    if list {
        let mut output = value.clone();
        let runs = output
            .get_mut("runs")
            .and_then(Value::as_array_mut)
            .ok_or_else(invalid_response)?;
        for run in runs {
            *run = project(run)?;
        }
        Ok(output)
    } else {
        let mut row = project(value)?;
        for f in ["latestAttempt", "existingAttempts", "requestsUsed"] {
            row[f] = value[f].clone();
        }
        Ok(row)
    }
}
fn render(value: &Value, list: bool, verbose: bool) -> Result<String, ProviderError> {
    let rows = if list {
        value["runs"]
            .as_array()
            .ok_or_else(invalid_response)?
            .as_slice()
    } else {
        std::slice::from_ref(value)
    };
    let mut text = String::new();
    for row in rows {
        text.push_str(&format!(
            "{}\tattempt {}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            row["databaseId"],
            row["attempt"],
            row["headSha"].as_str().unwrap_or(""),
            row["headBranch"].as_str().unwrap_or(""),
            row["event"].as_str().unwrap_or(""),
            row["status"].as_str().unwrap_or(""),
            row["conclusion"].as_str().unwrap_or(""),
            row["workflowName"].as_str().unwrap_or("")
        ));
    }
    if !list {
        text.push_str(&format!("Latest attempt: {}; existing attempts: 1..{}\nWall-clock seconds: {}\nCompleted job duration seconds: {} ({} of {} jobs; partial: {})\n",value["latestAttempt"],value["latestAttempt"],value["wallClockSeconds"],value["completedJobDurationSeconds"],value["jobDurationCoverage"]["completedJobs"],value["jobDurationCoverage"]["totalJobs"],value["jobDurationCoverage"]["partial"]));
        for job in value["jobs"].as_array().ok_or_else(invalid_response)? {
            text.push_str(&format!(
                "Job {}\trun {}\tattempt {}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                job["databaseId"],
                job["runId"],
                job["attempt"],
                job["headSha"].as_str().unwrap_or(""),
                job["status"].as_str().unwrap_or(""),
                job["conclusion"].as_str().unwrap_or(""),
                job["startedAt"],
                job["completedAt"],
                job["name"].as_str().unwrap_or("")
            ));
            for step in job["steps"].as_array().ok_or_else(invalid_response)? {
                if verbose || step["conclusion"] == "failure" {
                    text.push_str(&format!(
                        "  Step {}\t{}\t{}\n",
                        step["number"],
                        step["conclusion"].as_str().unwrap_or(""),
                        step["name"].as_str().unwrap_or("")
                    ));
                }
            }
            for annotation in job["annotations"].as_array().ok_or_else(invalid_response)? {
                text.push_str(&format!(
                    "  [untrusted annotation] {}:{}-{}: {}\n",
                    annotation["path"].as_str().unwrap_or(""),
                    annotation["startLine"],
                    annotation["endLine"],
                    annotation["message"].as_str().unwrap_or("")
                ));
            }
            text.push_str(&format!(
                "Annotation coverage: {}\n",
                job["annotationCoverage"]
            ));
        }
    }
    text.push_str(&format!("Coverage: {}\n", value["coverage"]));
    Ok(text)
}

pub(crate) fn schema(read: bool) -> Value {
    let mut properties = json!({"_cliOutput":{"type":"string","maxLength":512}});
    if read {
        properties["runId"] = json!({"type":"integer","minimum":1});
        properties["attempt"] = json!({"type":"integer","minimum":1,"maximum":u32::MAX});
        properties["job"] = json!({"type":"integer","minimum":1});
        for flag in ["verbose", "exitStatus"] {
            properties[flag] = json!({"type":"boolean"});
        }
    } else {
        properties["limit"] = json!({"type":"integer","minimum":1,"maximum":100});
        properties["workflow"] = Workflow::schema();
        for flag in ["branch", "user", "event", "created", "commit"] {
            properties[flag] = json!({"type":"string"});
        }
        properties["status"] = json!({"type":"string","enum":STATUSES});
        properties["all"] = json!({"type":"boolean"});
    }
    crate::repo_schema(properties, if read { &["runId"] } else { &[] })
}
fn boolean(name: &'static str, short: Option<char>) -> Arg {
    let arg = Arg::new(name).long(name).action(ArgAction::SetTrue);
    if let Some(short) = short {
        arg.short(short)
    } else {
        arg
    }
}
fn repo_arg() -> Arg {
    Arg::new("repo").long("repo").short('R').required(true)
}
pub(crate) fn list_args(command: Command) -> Command {
    let mut list = command
        .arg(repo_arg())
        .args(crate::commands::json_args())
        .arg(
            Arg::new("limit")
                .long("limit")
                .short('L')
                .value_parser(clap::value_parser!(u64).range(1..=100))
                .help("At most 100; 20 if omitted"),
        )
        .arg(boolean("all", Some('a')))
        .arg(
            Arg::new("workflow")
                .long("workflow")
                .short('w')
                .help(format!("Select {}", Workflow::FORMS)),
        )
        .after_help(format!(
            "Try gh run list -R octo/hello -w .github/workflows/ci.yml (up to {} GETs).\n{}\n{WORKFLOW_PATH_HELP}\nJSON fields: {LIST_FIELDS}",
            ListInput::MAX_REQUESTS,
            crate::commands::LIST_JQ_HELP
        ));
    for (name, short) in [
        ("branch", Some('b')),
        ("user", Some('u')),
        ("event", Some('e')),
        ("created", None),
        ("commit", Some('c')),
        ("status", Some('s')),
    ] {
        let arg = Arg::new(name).long(name);
        list = list.arg(if let Some(s) = short {
            arg.short(s)
        } else {
            arg
        });
    }
    list
}
pub(crate) fn view_args(command: Command) -> Command {
    command
        .arg(repo_arg())
        .arg(
            Arg::new("runId")
                .required(true)
                .value_parser(clap::value_parser!(u64).range(1..)),
        )
        .arg(
            Arg::new("attempt")
                .long("attempt")
                .short('a')
                .value_parser(clap::value_parser!(u32).range(1..)),
        )
        .arg(
            Arg::new("job")
                .long("job")
                .short('j')
                .value_parser(clap::value_parser!(u64).range(1..)),
        )
        .after_help(format!(
            concat!(
            "gh run view 7 -R octo/hello --json status,conclusion uses 2 GETs, or 3 with --attempt. ",
            "For run fields alone, coverage.scope is run and the result omits jobDurationCoverage. Omit -q to see requestsUsed.\n",
            "Text output or selecting jobs, completedJobDurationSeconds or --job reads job details (up to 29 GETs). ",
            "If Checks access is refused, inspect the jobs and annotationCoverage on exit 3.\n",
            "Search failed jobs: gh run view 7 -R octo/hello --log-failed | grep FAILED\n",
            "Logs share 32 requests. Check stderr for earlier lines and unread jobs.\n",
            "{}\nJSON fields: {}"
            ),
            WORKFLOW_PATH_HELP, READ_FIELDS
        ))
        .arg(boolean("log", None).help("Print job names and plain log lines, starting with the last 64 KiB per job").conflicts_with_all([
            "log-failed",
            "json",
            "verbose",
            "exit-status",
        ]))
        .arg(boolean("log-failed", None).help("Print plain log lines for unsuccessful jobs only").conflicts_with_all(["json", "verbose", "exit-status"]))
        .arg(Arg::new("log-cursor").long("log-cursor").value_name("CURSOR").help("Read earlier lines for one job with the same log flag and the cursor from stderr"))
        .arg(boolean("verbose", Some('v')))
        .arg(boolean("exit-status", None).help("In text, exit 1 if the selected job (--job) or otherwise the run attempt failed, timed out, failed to start, or requires action. Successful JSON and jq reads exit 0."))
        .args(crate::commands::json_args())
}
pub(crate) fn dispatch(
    verb: &str,
    matches: &ArgMatches,
    input: &mut Map<String, Value>,
) -> Result<(), ProviderError> {
    if verb == "list" {
        input.insert(
            "limit".into(),
            json!(matches.get_one::<u64>("limit").copied().unwrap_or(20)),
        );
        for name in ["branch", "user", "event", "created", "commit", "status"] {
            if let Some(s) = matches.get_one::<String>(name) {
                input.insert(name.into(), json!(s));
            }
        }
        if let Some(s) = matches.get_one::<String>("workflow") {
            input.insert("workflow".into(), Workflow::cli(s, "--workflow")?);
        }
        if matches.get_flag("all") {
            input.insert("all".into(), json!(true));
        }
        let value: ListInput = serde_json::from_value(json!(input)).map_err(|_| invalid_input())?;
        value.validate()?;
    } else {
        input.insert(
            "runId".into(),
            json!(matches.get_one::<u64>("runId").ok_or_else(invalid_input)?),
        );
        if let Some(a) = matches.get_one::<u32>("attempt") {
            input.insert("attempt".into(), json!(a));
        }
        if let Some(j) = matches.get_one::<u64>("job") {
            input.insert("job".into(), json!(j));
        }
        for (flag, field) in [("verbose", "verbose"), ("exit-status", "exitStatus")] {
            if matches.get_flag(flag) {
                input.insert(field.into(), json!(true));
            }
        }
        if matches.get_flag("log") || matches.get_flag("log-failed") {
            input.insert(
                "mode".into(),
                json!(if matches.get_flag("log-failed") {
                    "failed"
                } else {
                    "all"
                }),
            );
            if let Some(cursor) = matches.get_one::<String>("log-cursor") {
                input.insert("cursor".into(), json!(cursor));
            }
            crate::logs::validate(json!(input))?;
        } else {
            if matches.contains_id("log-cursor") {
                return Err(invalid_input());
            }
            let value: ReadInput =
                serde_json::from_value(json!(input)).map_err(|_| invalid_input())?;
            value.validate()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dekopon_provider_sdk::provider::Failure;
    #[test]
    fn native_run_selection_rejects_malformed_lists_and_rows() {
        for value in [
            json!({}),
            json!({"runs":{}}),
            json!({"runs":[{"databaseId":7},null]}),
        ] {
            let error = selected(&value, "databaseId", true).expect_err("invalid run list");
            assert_eq!(error.code(), "invalid-response");
        }
    }

    #[test]
    fn native_log_metadata_transport_preserves_typed_failures_and_exact_requests() {
        for (status, expected, exit) in [
            (403, "permission-denied", 3),
            (404, "not-found-or-not-visible", 3),
            (429, "rate-limited", 75),
            (401, "unauthorized", 3),
            (422, "unprocessable", 3),
            (500, "unexpected-status", 3),
            (200, "invalid-response", 3),
        ] {
            let input = crate::logs::validate(
                json!({"owner":"octo","repo":"hello","runId":7,"mode":"all"}),
            )
            .unwrap();
            let mut calls = 0;
            let error = log_metadata(&input, None, &crate::GITHUB_API, &mut |request| {
                calls += 1;
                assert_eq!(request.uri, "https://api.github.com/repos/octo/hello");
                assert_eq!(request.method, "GET");
                assert!(
                    !request
                        .headers
                        .iter()
                        .any(|header| header.name.eq_ignore_ascii_case("authorization"))
                );
                Ok(Response {
                    status,
                    headers: vec![],
                    body: b"bad json".to_vec(),
                })
            })
            .unwrap_err();
            let error = crate::logs::metadata_error(error, &input);
            assert_eq!(error.code(), expected);
            assert_eq!(Failure::code(&error).status().get(), exit);
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn native_action_error_variants_preserve_distinct_codes_and_statuses() {
        for (variant, code, status) in [
            (
                ActionError::NotFoundOrNotAccessible,
                "not-found-or-not-accessible",
                3,
            ),
            (ActionError::Incomplete, "incomplete-results", 3),
            (ActionError::RunFailed, "run-failed", 1),
            (ActionError::JobFailed(JobId(11)), "run-failed", 1),
        ] {
            let error: ProviderError = variant.into();
            assert_eq!(error.code(), code);
            assert_eq!(Failure::code(&error).status().get(), status);
        }
        for (status, headers, code, exit) in [
            (404, vec![], "not-found-or-not-accessible", 3),
            (403, vec![], "forbidden", 3),
            (
                403,
                vec![
                    dekopon_provider_sdk::provider::Header::text("Retry-After", "60").unwrap(),
                    dekopon_provider_sdk::provider::Header::text("x-ratelimit-remaining", "100")
                        .unwrap(),
                ],
                "rate-limited",
                75,
            ),
            (429, vec![], "rate-limited", 75),
        ] {
            let calls = std::cell::Cell::new(0);
            let mut send = |request: Request| {
                calls.set(calls.get() + 1);
                assert_eq!(request.method, "GET");
                assert_eq!(request.uri, "https://api.github.com/repos/o/r");
                assert!(
                    !request
                        .headers
                        .iter()
                        .any(|header| header.name.eq_ignore_ascii_case("authorization"))
                );
                Ok(Response {
                    status,
                    headers: headers.clone(),
                    body: vec![],
                })
            };
            let mut reads = Reads {
                base: &crate::GITHUB_API,
                send: &mut send,
                used: 0,
                max: 1,
                target_errors: false,
            };
            let error = reads.get("/repos/o/r").expect_err("typed failure");
            assert_eq!(error.code(), code);
            assert_eq!(Failure::code(&error).status().get(), exit);
            assert_eq!(calls.get(), 1);
        }
    }
}
