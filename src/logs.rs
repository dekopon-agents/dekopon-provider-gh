use crate::actions::JobId;
use crate::error::ProviderError;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use dekopon_provider_sdk::{
    provider::{HttpError, HttpErrorCode, Request, Response, endpoint::Base},
    signed_download as sd,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Write;

const WINDOW: u32 = 65_536;
const STDERR_LIMIT: usize = 1024;
pub(crate) const DESCRIPTION: &str = "Print job-labelled Actions log lines from the end (32 requests shared). Follow stderr commands for earlier lines or unread jobs.";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Mode {
    All,
    Failed,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Input {
    pub owner: String,
    pub repo: String,
    pub run_id: crate::actions::RunId,
    pub attempt: Option<crate::actions::Attempt>,
    pub job: Option<crate::actions::JobId>,
    mode: Mode,
    cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    v: u8,
    owner: String,
    repo: String,
    run: u64,
    job: u64,
    attempt: u32,
    sha: String,
    mode: Mode,
    before: u64,
    total: u64,
}

#[derive(Clone, Copy)]
enum Target {
    Job(JobId),
    Run(crate::actions::RunId),
}

impl Input {
    fn target(&self) -> Target {
        self.job.map_or(Target::Run(self.run_id), Target::Job)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    JobRunning,
    ExpiredLogs,
    PermissionDenied,
    NotFoundOrNotVisible,
    DownloadAuthorizationFailure,
    DownloadExpiry,
    IncompleteRead,
    AssetRead(dekopon_provider_sdk::asset::AssetErrorCode),
    SourceChanged,
    RedirectRefused(Option<u16>),
    StorageError(Option<u16>),
    InvalidResponse,
    InvalidRequest,
    HttpFailed(HttpErrorCode),
    RequestLimit,
}
impl Outcome {
    fn error(self, target: Target) -> ProviderError {
        let subject = match target {
            Target::Job(job) => format!("job {job}"),
            Target::Run(run) => format!("run {run}"),
        };
        let failure =
            |code, message: &str| ProviderError::new(code, format!("{subject}: {message}"));
        let link = "the download link stopped working before the log was read; run it again";
        let storage = |code, status| {
            let error = failure(code, "GitHub's log storage did not give the file");
            match status {
                Some(status) => error.with_context(format!("HTTP {status}")),
                None => error,
            }
        };
        let incomplete = || {
            failure(
                "incomplete-read",
                "the log ended before all of it was read; what was printed is not the whole log",
            )
        };
        match self {
            Self::InvalidResponse => crate::invalid_response(),
            Self::InvalidRequest => ProviderError::new(
                "invalid-request",
                "could not construct log metadata request",
            ),
            Self::HttpFailed(code) => crate::no_answer(code, "ask for one job with --job ID"),
            Self::JobRunning => {
                ProviderError::new("job-running", "job still running; logs not final.")
            }
            Self::ExpiredLogs => failure("expired-logs", "GitHub has deleted this log"),
            Self::PermissionDenied => ProviderError::new("permission-denied", "permission-denied"),
            Self::NotFoundOrNotVisible => ProviderError::new(
                "not-found-or-not-visible",
                "job logs not found or not visible to this login",
            ),
            Self::DownloadAuthorizationFailure => failure("download-authorization-failure", link),
            Self::DownloadExpiry => failure("download-expiry", link),
            Self::AssetRead(code) => incomplete().with_context(code.to_string()),
            Self::IncompleteRead => incomplete(),
            Self::SourceChanged => failure(
                "source-changed",
                "the log changed while it was being read. Read it again from the start, without --log-cursor",
            ),
            Self::RedirectRefused(status) => storage("redirect-refused", status),
            Self::StorageError(status) => storage("storage-error", status),
            Self::RequestLimit => {
                ProviderError::new("request-ceiling", "log request reservation exhausted")
            }
        }
    }
}

struct Budget(usize);
impl Budget {
    const MAX_REQUESTS: usize = 32;

    fn reserve(&mut self, window: &sd::Window) -> Result<(), Outcome> {
        let cost = match window {
            sd::Window::Tail(_) => 4,
            sd::Window::Offset(_) => 5,
        };
        if self.0 + cost > Self::MAX_REQUESTS {
            return Err(Outcome::RequestLimit);
        }
        self.0 += cost;
        Ok(())
    }
}

pub(crate) fn validate(value: Value) -> Result<Input, ProviderError> {
    let input: Input = serde_json::from_value(value).map_err(|_| crate::invalid_input())?;
    crate::validate_login(&input.owner)?;
    crate::validate_repo(&input.repo)?;
    if input.run_id.0 == 0
        || input.job.is_some_and(|v| v.0 == 0)
        || input.attempt.is_some_and(|v| v.0 == 0)
    {
        return Err(crate::invalid_input());
    }
    if let Some(raw) = &input.cursor {
        decode_cursor(raw, &input)?;
    }
    Ok(input)
}
fn encode_cursor(cursor: &Cursor) -> Result<String, ProviderError> {
    serde_json::to_vec(cursor)
        .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
        .map_err(|error| {
            ProviderError::new(
                "invalid-response",
                format!("cannot encode log cursor: {error}"),
            )
        })
}
fn decode_cursor(raw: &str, input: &Input) -> Result<Cursor, ProviderError> {
    if raw.len() > 1536 {
        return Err(crate::invalid_input());
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| crate::invalid_input())?;
    let c: Cursor = serde_json::from_slice(&bytes).map_err(|_| crate::invalid_input())?;
    if c.v != 2
        || c.owner != input.owner
        || c.repo != input.repo
        || c.run != input.run_id.0
        || c.mode != input.mode
        || c.job == 0
        || c.attempt == 0
        || input.job.is_some_and(|job| job.0 != c.job)
        || input.attempt.is_some_and(|attempt| attempt.0 != c.attempt)
        || c.before == 0
        || c.before >= c.total
        || c.sha.len() != 40
        || !c.sha.bytes().all(|b| b.is_ascii_hexdigit())
        || encode_cursor(&c)? != raw
    {
        return Err(crate::invalid_input());
    }
    Ok(c)
}

fn download_error(error: sd::DownloadError) -> Outcome {
    match error.code {
        sd::ErrorCode::Denied => Outcome::PermissionDenied,
        sd::ErrorCode::RedirectRefused => Outcome::RedirectRefused(None),
        sd::ErrorCode::RequestLimit => Outcome::RequestLimit,
        sd::ErrorCode::Timeout => Outcome::HttpFailed(HttpErrorCode::Timeout),
        sd::ErrorCode::ResponseTooLarge | sd::ErrorCode::Incomplete => Outcome::IncompleteRead,
        sd::ErrorCode::Storage | sd::ErrorCode::Internal => Outcome::StorageError(None),
    }
}
fn api_response(api: sd::ApiResponse, job: JobId) -> ProviderError {
    let target = Target::Job(job);
    match api.status {
        410 => return Outcome::ExpiredLogs.error(target),
        300..=399 => return Outcome::RedirectRefused(Some(api.status)).error(target),
        _ => {}
    }
    refused(
        &Response {
            status: api.status,
            headers: api
                .headers
                .into_iter()
                .map(|header| crate::Header {
                    name: header.name,
                    value: header.value,
                })
                .collect(),
            body: api.body,
        },
        target,
    )
}

fn refused(response: &Response, target: Target) -> ProviderError {
    let specific = match response.status {
        403 => Some(ProviderError::new(
            "permission-denied",
            crate::forbidden(response),
        )),
        404 => Some(Outcome::NotFoundOrNotVisible.error(target)),
        300..=399 => Some(ProviderError::redirected("redirect-refused")),
        _ => None,
    };
    crate::status_error(response, crate::Access::Read, specific)
}
fn storage_status(status: u16) -> Outcome {
    match status {
        403 => Outcome::DownloadAuthorizationFailure,
        410 => Outcome::DownloadExpiry,
        301 | 302 | 303 | 307 | 308 => Outcome::RedirectRefused(Some(status)),
        200 | 416 => Outcome::IncompleteRead,
        _ => Outcome::StorageError(Some(status)),
    }
}

#[derive(Clone, Copy)]
struct Prefix {
    before: u64,
    total: u64,
}

enum Next {
    Running,
    Tail,
    Earlier(Prefix),
    Done,
}

struct Job {
    id: JobId,
    name: String,
    next: Next,
    bytes: Vec<u8>,
}

impl Job {
    fn new(row: &Value, cursor: Option<&Cursor>) -> Result<Self, ProviderError> {
        let id = JobId(crate::actions::positive(row, "databaseId")?);
        let name = row["name"].as_str().ok_or_else(crate::invalid_response)?;
        let mut label = String::new();
        for ch in name.chars() {
            if needs_escape(ch) {
                label.push_str(&format!("\\u{{{:04x}}}", ch as u32));
            } else {
                label.push(ch);
            }
        }
        let next = if row["status"] != "completed" {
            Next::Running
        } else if let Some(c) = cursor {
            Next::Earlier(Prefix {
                before: c.before,
                total: c.total,
            })
        } else {
            Next::Tail
        };
        Ok(Self {
            id,
            name: label,
            next,
            bytes: Vec::new(),
        })
    }

    fn running(&self) -> bool {
        matches!(self.next, Next::Running)
    }

    fn window(&self) -> Option<sd::Window> {
        Some(match self.next {
            Next::Running | Next::Done => return None,
            Next::Tail => sd::Window::Tail(WINDOW),
            Next::Earlier(prefix) => sd::Window::Offset(sd::OffsetWindow {
                start: prefix.before.saturating_sub(u64::from(WINDOW)),
                length: prefix.before.min(u64::from(WINDOW)) as u32,
            }),
        })
    }

    fn window_end(&mut self, total: u64) -> Result<u64, Outcome> {
        match self.next {
            Next::Earlier(prefix) if prefix.total != total => {
                self.align();
                self.next = Next::Tail;
                Err(Outcome::SourceChanged)
            }
            Next::Earlier(prefix) => Ok(prefix.before),
            Next::Tail => Ok(total),
            Next::Running | Next::Done => Err(Outcome::IncompleteRead),
        }
    }

    fn fetch(
        &mut self,
        input: &Input,
        base: &Base,
        window: sd::Window,
    ) -> Result<(), ProviderError> {
        let target = Target::Job(self.id);
        let failure = |outcome: Outcome| outcome.error(target);
        let api_uri = crate::url(
            base,
            &format!(
                "/repos/{}/{}/actions/jobs/{}/logs",
                input.owner, input.repo, self.id
            ),
        )
        .map_err(|_| failure(Outcome::InvalidRequest))?;
        let response = sd::download(&sd::Request { api_uri, window })
            .map_err(|error| failure(download_error(error)))?;
        let (coverage, body) = match response {
            sd::Response::Api(api) => return Err(api_response(api, self.id)),
            sd::Response::Storage {
                status,
                coverage,
                body,
            } => {
                if status != 206 {
                    return Err(failure(storage_status(status)));
                }
                (
                    coverage.ok_or_else(|| failure(Outcome::IncompleteRead))?,
                    body.ok_or_else(|| failure(Outcome::IncompleteRead))?,
                )
            }
        };
        let end = self.window_end(coverage.total).map_err(failure)?;
        if end == 0
            || coverage.end_exclusive != end
            || coverage.start != end.saturating_sub(u64::from(WINDOW))
        {
            return Err(failure(Outcome::IncompleteRead));
        }
        let mut bytes = body
            .read_all()
            .map_err(|error| failure(Outcome::AssetRead(error.code)))?;
        if bytes.len() as u64 != end - coverage.start {
            return Err(failure(Outcome::IncompleteRead));
        }
        bytes.append(&mut self.bytes);
        self.bytes = bytes;
        self.next = if coverage.start == 0 {
            Next::Done
        } else {
            Next::Earlier(Prefix {
                before: coverage.start,
                total: coverage.total,
            })
        };
        Ok(())
    }

    fn align(&mut self) {
        if let Next::Earlier(prefix) = &mut self.next {
            let skip = self
                .bytes
                .iter()
                .take(WINDOW as usize)
                .position(|&b| b == b'\n')
                .map(|i| i + 1)
                .filter(|&n| n < self.bytes.len())
                .unwrap_or_else(|| {
                    self.bytes
                        .iter()
                        .take(3)
                        .take_while(|&&b| b & 0xc0 == 0x80)
                        .count()
                });
            prefix.before += skip as u64;
            self.bytes.drain(..skip);
        }
    }
}

fn needs_escape(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn print_jobs(jobs: &[Job], out: &mut dyn Write) -> std::io::Result<()> {
    let mut out = std::io::BufWriter::new(out);
    let mut needs_separator = false;
    for job in jobs.iter().filter(|job| !job.bytes.is_empty()) {
        if needs_separator {
            out.write_all(b"\n")?;
        }
        for line in job.bytes.split_inclusive(|&b| b == b'\n') {
            out.write_all(job.name.as_bytes())?;
            out.write_all(b"\t")?;
            for chunk in line.utf8_chunks() {
                let bytes = chunk.valid().as_bytes();
                let mut start = 0;
                for (index, ch) in chunk.valid().char_indices() {
                    if ch != '\n' && ch != '\t' && needs_escape(ch) {
                        out.write_all(&bytes[start..index])?;
                        write!(out, "\\u{{{:04x}}}", ch as u32)?;
                        start = index + ch.len_utf8();
                    }
                }
                out.write_all(&bytes[start..])?;
                for _ in chunk.invalid() {
                    out.write_all("�".as_bytes())?;
                }
            }
        }
        needs_separator = !job.bytes.ends_with(b"\n");
    }
    out.flush()
}

fn collect(
    jobs: &mut [Job],
    input: &Input,
    base: &Base,
    mut budget: Budget,
) -> Result<(), ProviderError> {
    loop {
        let mut more = false;
        for job in &mut *jobs {
            let Some(window) = job.window() else {
                continue;
            };
            if let Err(error) = budget.reserve(&window) {
                return if job.bytes.is_empty() {
                    Err(error.error(Target::Job(job.id)))
                } else {
                    Ok(())
                };
            }
            job.fetch(input, base, window)?;
            if let Next::Earlier(_) = job.next {
                more = true;
            }
        }
        if !more {
            return Ok(());
        }
    }
}

fn hints(
    input: &Input,
    attempt: u32,
    sha: &str,
    jobs: &[Job],
    limit: usize,
) -> Result<String, ProviderError> {
    let flag = match input.mode {
        Mode::All => "--log",
        Mode::Failed => "--log-failed",
    };
    let command = format!(
        "gh run view {} -R {}/{} {flag}",
        input.run_id, input.owner, input.repo
    );
    let unread = jobs
        .iter()
        .filter(|job| job.bytes.is_empty() && jobs.len() > 1);
    let running = unread.clone().filter(|job| job.running());
    let unread = unread.filter(|job| !job.running());
    let partial = jobs.iter().filter_map(|job| match job.next {
        Next::Earlier(prefix) if !job.bytes.is_empty() => Some((job, Some(prefix))),
        Next::Earlier(_) | Next::Running | Next::Tail | Next::Done => None,
    });
    let missing = unread
        .map(|job| (job, None))
        .chain(partial)
        .chain(running.map(|job| (job, None)));
    let count = missing.clone().count();
    let mut text = String::new();
    for (index, (job, prefix)) in missing.enumerate() {
        let line = if let Some(prefix) = prefix {
            let cursor = encode_cursor(&Cursor {
                v: 2,
                owner: input.owner.clone(),
                repo: input.repo.clone(),
                run: input.run_id.0,
                job: job.id.0,
                attempt,
                sha: sha.to_owned(),
                mode: input.mode,
                before: prefix.before,
                total: prefix.total,
            })?;
            format!(
                "{}: {} bytes missing. {command} --log-cursor {cursor}\n",
                job.name, prefix.before
            )
        } else {
            format!(
                "{}: unread. {command} --attempt {attempt} --job {}\n",
                job.name, job.id
            )
        };
        let omitted = |n| {
            format!(
                "{n} hints omitted. Retry by job ID with {command} --attempt {attempt} --job ID\n"
            )
        };
        let left = count - index - 1;
        let reserve = if left == 0 { 0 } else { omitted(left).len() };
        if text.len() + line.len() + reserve > limit {
            text.push_str(&omitted(left + 1));
            break;
        }
        text.push_str(&line);
    }
    Ok(text)
}

pub(crate) fn metadata_error(
    error: crate::actions::LogMetadataError,
    input: &Input,
) -> ProviderError {
    use crate::actions::LogMetadataError;
    match error {
        LogMetadataError::Refused(response) => return refused(&response, input.target()),
        LogMetadataError::SourceChanged => Outcome::SourceChanged,
        LogMetadataError::NotFound => Outcome::NotFoundOrNotVisible,
        LogMetadataError::RequestLimit => Outcome::RequestLimit,
        LogMetadataError::Transport(code) => Outcome::HttpFailed(code),
        LogMetadataError::InvalidRequest => Outcome::InvalidRequest,
        LogMetadataError::InvalidResponse => Outcome::InvalidResponse,
    }
    .error(input.target())
}

pub(crate) fn execute(
    value: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    out: &mut dyn Write,
) -> Result<(), ProviderError> {
    let mut input = validate(value)?;
    let previous = input
        .cursor
        .as_ref()
        .map(|raw| decode_cursor(raw, &input))
        .transpose()?;
    if let Some(c) = &previous {
        input.job = Some(crate::actions::JobId(c.job));
        input.attempt = Some(crate::actions::Attempt(c.attempt));
    }
    let metadata = crate::actions::log_metadata(
        &input,
        previous.as_ref().map(|c| c.sha.as_str()),
        base,
        send,
    )
    .map_err(|error| metadata_error(error, &input))?;
    let attempt = metadata["attempt"]
        .as_u64()
        .ok_or_else(crate::invalid_response)? as u32;
    let sha = metadata["headSha"]
        .as_str()
        .ok_or_else(crate::invalid_response)?;
    let budget = Budget(
        metadata["metadataRequests"]
            .as_u64()
            .ok_or_else(crate::invalid_response)? as usize,
    );
    let mut jobs = metadata["jobs"]
        .as_array()
        .ok_or_else(crate::invalid_response)?
        .iter()
        .filter(|job| job["conclusion"] != "skipped")
        .filter(|job| {
            input.mode == Mode::All
                || job["conclusion"] == "failure"
                || job["conclusion"] == "timed_out"
                || job["conclusion"] == "startup_failure"
                || job["status"] != "completed"
        })
        .map(|job| Job::new(job, previous.as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    jobs.sort_by_key(Job::running);
    let mut result = collect(&mut jobs, &input, base, budget);
    if result.is_ok() && jobs.iter().any(Job::running) {
        result = Err(Outcome::JobRunning.error(input.target()));
    }
    if result.is_ok() && metadata["coverage"]["incomplete"] == true {
        result = Err(Outcome::IncompleteRead.error(input.target()));
    }
    for job in &mut jobs {
        job.align();
    }
    let printed = print_jobs(&jobs, out).map_err(|error| {
        ProviderError::new("incomplete-read", format!("cannot write job logs: {error}"))
    });
    let error = printed.err().or(result.err());
    let limit = STDERR_LIMIT.saturating_sub(error.as_ref().map_or(0, |e| e.message().len() + 1));
    let hints = hints(&input, attempt, sha, &jobs, limit)?;
    crate::report::stderr(&hints);
    if error.is_none() && input.mode == Mode::Failed && jobs.is_empty() {
        let note = if let Some(job) = input.job {
            let conclusion = metadata["jobs"][0]["conclusion"]
                .as_str()
                .ok_or_else(crate::invalid_response)?;
            format!("job {job} did not fail (conclusion: {conclusion})")
        } else if let Some(conclusion) = metadata["conclusion"].as_str() {
            format!(
                "no failed jobs in run {} (conclusion: {conclusion})",
                input.run_id
            )
        } else {
            format!("no failed jobs yet in run {}", input.run_id)
        };
        crate::report::stderr(&format!("{note}\n"));
    }
    error.map_or(Ok(()), Err)
}

pub(crate) fn unused(
    _: Value,
    _: &Base,
    _: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<Value, ProviderError> {
    unreachable!("log capability uses streaming execution")
}

pub(crate) fn schema() -> Value {
    crate::object_schema(
        json!({"owner":{"type":"string"},"repo":{"type":"string"},"runId":{"type":"integer","minimum":1},"job":{"type":"integer","minimum":1},"attempt":{"type":"integer","minimum":1,"maximum":u32::MAX},"mode":{"type":"string","enum":["all","failed"]},"cursor":{"type":"string","maxLength":1536}}),
        &["owner", "repo", "runId", "mode"],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dekopon_provider_sdk::provider::Failure;

    fn input() -> Value {
        json!({"owner":"octo","repo":"hello","runId":7,"mode":"all"})
    }
    fn cursor(length: u64) -> Cursor {
        Cursor {
            v: 2,
            owner: "octo".into(),
            repo: "hello".into(),
            run: 7,
            job: 11,
            attempt: 2,
            sha: "a".repeat(40),
            mode: Mode::All,
            before: length - 1,
            total: length,
        }
    }

    #[test]
    fn native_log_api_secondary_limits_are_classified_from_full_response_headers() {
        for headers in [
            vec![
                sd::Header {
                    name: "Retry-After".into(),
                    value: b"60".to_vec(),
                },
                sd::Header {
                    name: "x-ratelimit-remaining".into(),
                    value: b"100".to_vec(),
                },
            ],
            vec![sd::Header {
                name: "x-ratelimit-remaining".into(),
                value: b"0".to_vec(),
            }],
        ] {
            let response = sd::ApiResponse {
                status: 403,
                headers,
                body: b"untrusted response text".to_vec(),
            };
            assert_eq!(api_response(response, JobId(11)).code(), "rate-limited");
        }
        let response = sd::ApiResponse {
            status: 403,
            headers: vec![sd::Header {
                name: "x-ratelimit-remaining".into(),
                value: b"100".to_vec(),
            }],
            body: vec![],
        };
        assert_eq!(
            api_response(response, JobId(11)).code(),
            "permission-denied"
        );
    }

    #[test]
    fn native_metadata_failures_map_exhaustively_to_log_outcomes() {
        use crate::actions::LogMetadataError as Error;
        for (error, outcome) in [
            (Error::SourceChanged, Outcome::SourceChanged),
            (Error::NotFound, Outcome::NotFoundOrNotVisible),
            (Error::RequestLimit, Outcome::RequestLimit),
            (
                Error::Transport(HttpErrorCode::Tls),
                Outcome::HttpFailed(HttpErrorCode::Tls),
            ),
            (Error::InvalidRequest, Outcome::InvalidRequest),
            (Error::InvalidResponse, Outcome::InvalidResponse),
        ] {
            let input = validate(input()).unwrap();
            assert_eq!(
                metadata_error(error, &input).code(),
                outcome.error(input.target()).code()
            );
        }
    }

    #[test]
    fn native_log_size_changes_keep_the_tail_without_a_stale_cursor_hint() {
        let tail = b"part\nready\n";
        let mut previous = cursor(20);
        previous.before = previous.total - tail.len() as u64;
        let mut job = Job::new(
            &json!({"databaseId":11,"name":"build","status":"completed"}),
            Some(&previous),
        )
        .unwrap();
        job.bytes = tail.to_vec();
        assert_eq!(job.window_end(21), Err(Outcome::SourceChanged));
        job.align();
        assert_eq!(job.bytes, b"ready\n");
        let input = validate(input()).unwrap();
        assert_eq!(
            hints(&input, 2, &"a".repeat(40), &[job], STDERR_LIMIT).unwrap(),
            ""
        );
    }

    #[test]
    fn native_cursor_tampering_and_new_input_authority_are_refused_before_io() {
        for patch in [
            json!({"runId":0}),
            json!({"attempt":0}),
            json!({"job":0}),
            json!({"url":"https://example.invalid"}),
            json!({"range":"bytes=0-1"}),
            json!({"cursor":"bogus"}),
        ] {
            let mut value = input();
            value
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert!(validate(value).is_err());
        }
        let mut c = cursor(20);
        c.before = 21;
        assert!(decode_cursor(&encode_cursor(&c).unwrap(), &validate(input()).unwrap()).is_err());
        c.before = 1;
        c.owner = "other".into();
        assert!(decode_cursor(&encode_cursor(&c).unwrap(), &validate(input()).unwrap()).is_err());
    }
    #[test]
    fn native_request_reservations_include_four_tail_and_five_offset_calls() {
        for (window, start, count, end) in [
            (sd::Window::Tail(WINDOW), 3, 7, 31),
            (
                sd::Window::Offset(sd::OffsetWindow {
                    start: 0,
                    length: WINDOW,
                }),
                7,
                5,
                32,
            ),
        ] {
            let mut budget = Budget(start);
            for _ in 0..count {
                budget.reserve(&window).unwrap();
            }
            assert_eq!(budget.0, end);
            assert_eq!(budget.reserve(&window), Err(Outcome::RequestLimit));
        }
    }

    #[test]
    fn native_api_and_storage_failures_keep_distinct_closed_variants_and_exit_codes() {
        for (status, expected, exit) in [
            (410, "expired-logs", 3),
            (403, "permission-denied", 3),
            (404, "not-found-or-not-visible", 3),
            (429, "rate-limited", 75),
            (401, "unauthorized", 3),
            (500, "unexpected-status", 3),
            (200, "unexpected-status", 3),
        ] {
            let error = api_response(
                sd::ApiResponse {
                    status,
                    headers: vec![],
                    body: vec![],
                },
                JobId(11),
            );
            assert_eq!(error.code(), expected);
            assert_eq!(Failure::code(&error).status().get(), exit);
        }
        assert_eq!(storage_status(403), Outcome::DownloadAuthorizationFailure);
        assert_eq!(storage_status(410), Outcome::DownloadExpiry);
        for status in [301, 302, 303, 307, 308] {
            assert_eq!(
                storage_status(status),
                Outcome::RedirectRefused(Some(status))
            );
        }
        assert_eq!(storage_status(200), Outcome::IncompleteRead);
        for outcome in [Outcome::RedirectRefused(None), Outcome::StorageError(None)] {
            let error = outcome.error(Target::Job(JobId(13)));
            assert_eq!(
                error.message(),
                "job 13: GitHub's log storage did not give the file"
            );
            assert_eq!(Failure::code(&error).status().get(), 3);
        }
        assert_eq!(
            Failure::code(&Outcome::JobRunning.error(Target::Job(JobId(11))))
                .status()
                .get(),
            8
        );
        for (code, expected) in [
            (sd::ErrorCode::Incomplete, Outcome::IncompleteRead),
            (sd::ErrorCode::ResponseTooLarge, Outcome::IncompleteRead),
            (
                sd::ErrorCode::RedirectRefused,
                Outcome::RedirectRefused(None),
            ),
            (sd::ErrorCode::RequestLimit, Outcome::RequestLimit),
            (sd::ErrorCode::Storage, Outcome::StorageError(None)),
            (
                sd::ErrorCode::Timeout,
                Outcome::HttpFailed(HttpErrorCode::Timeout),
            ),
        ] {
            assert_eq!(download_error(sd::DownloadError { code }), expected);
        }
    }
}
