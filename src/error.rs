use dekopon_provider_sdk::provider::{Code, Failure};
use std::fmt;

#[derive(Clone, Copy, Debug)]
pub(crate) enum WriteOutcome {
    Conflict,
    BranchExists,
    BranchMoved,
    Unknown,
}

impl WriteOutcome {
    fn label(self) -> &'static str {
        match self {
            Self::Conflict => "content-conflict",
            Self::BranchExists => "branch-exists",
            Self::BranchMoved => "branch-moved",
            Self::Unknown => "write-outcome-unknown",
        }
    }

    fn code(self) -> Code {
        match self {
            Self::Conflict | Self::BranchExists | Self::BranchMoved => {
                Code::new(self.label()).exiting(4)
            }
            Self::Unknown => Code::new(self.label()).exiting(5),
        }
    }
}

#[derive(Debug)]
enum ErrorCode {
    Existing(&'static str),
    RetryAfter,
    ReadChanged,
    Write(WriteOutcome),
    Jq,
}

#[cfg(test)]
impl ErrorCode {
    fn label(&self) -> &str {
        match self {
            Self::Existing(code) => code,
            Self::ReadChanged => "read-changed",
            Self::RetryAfter => "unexpected-status",
            Self::Write(outcome) => outcome.label(),
            Self::Jq => "jq-failed",
        }
    }
}

#[derive(Debug)]
pub struct ProviderError {
    code: ErrorCode,
    message: String,
}

impl crate::Access {
    pub(crate) fn reply<T>(
        self,
        read: impl FnOnce() -> Result<T, ProviderError>,
    ) -> Result<T, ProviderError> {
        let result = read();
        match self {
            Self::Read => result,
            Self::Write => result.map_err(|error| match error.code {
                ErrorCode::Existing("invalid-response" | "incomplete-results") => {
                    ProviderError::unconfirmed(error)
                }
                ErrorCode::Existing(_)
                | ErrorCode::ReadChanged
                | ErrorCode::RetryAfter
                | ErrorCode::Write(_)
                | ErrorCode::Jq => error,
            }),
        }
    }
}

impl ProviderError {
    pub(crate) fn outcome_unknown(&self) -> bool {
        match self.code {
            ErrorCode::Write(WriteOutcome::Unknown) => true,
            ErrorCode::Write(
                WriteOutcome::Conflict | WriteOutcome::BranchExists | WriteOutcome::BranchMoved,
            )
            | ErrorCode::Existing(_)
            | ErrorCode::ReadChanged
            | ErrorCode::RetryAfter
            | ErrorCode::Jq => false,
        }
    }
    pub(crate) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::Existing(code),
            message: message.into(),
        }
    }
    pub(crate) fn http(mut self, status: u16, detail: Option<&str>) -> Self {
        self.message = format!("HTTP {status}: {}", self.message);
        if let Some(detail) = detail {
            self.message.push_str(if self.message.ends_with('.') {
                " "
            } else {
                "; "
            });
            self.message.push_str(detail);
        }
        self
    }
    pub(crate) fn read_changed(message: &'static str) -> Self {
        Self {
            code: ErrorCode::ReadChanged,
            message: message.to_owned(),
        }
    }
    pub(crate) fn retry_after(seconds: u64) -> Self {
        Self {
            code: ErrorCode::RetryAfter,
            message: format!(
                "GitHub failed, not your request. Wait {seconds} s before the next request."
            ),
        }
    }
    pub(crate) fn redirected(code: &'static str) -> Self {
        Self::new(code, "GitHub redirected this request")
    }
    pub(crate) fn forbidden(&self) -> bool {
        matches!(self.code, ErrorCode::Existing("forbidden"))
    }
    pub(crate) fn for_code_search(mut self) -> Self {
        if let ErrorCode::Existing("rate-limited") = self.code {
            self.message
                .push_str(" A git clone searched with rg uses none of it.");
        }
        self
    }
    pub(crate) fn jq(reason: impl fmt::Display, mutation: bool) -> Self {
        let mut message = format!(
            "GitHub answered and the request worked; only the --jq filter failed: {reason}"
        );
        if mutation {
            message.push_str("\nThe mutation was sent before the filter ran; sending it again would do it twice.");
        }
        Self {
            code: ErrorCode::Jq,
            message,
        }
    }
    pub(crate) fn with_context(mut self, context: String) -> Self {
        self.message = format!("{} ({context})", self.message);
        self
    }
    pub(crate) fn unconfirmed(cause: impl fmt::Display) -> Self {
        Self::write(WriteOutcome::Unknown).with_context(cause.to_string())
    }
    pub(crate) fn write(outcome: WriteOutcome) -> Self {
        let message = match outcome {
            WriteOutcome::Conflict => "GitHub refused the file write; nothing was written.",
            WriteOutcome::BranchExists => {
                "branch exists; choose a new name or read the existing branch"
            }
            WriteOutcome::BranchMoved => "branch moved; read it again",
            WriteOutcome::Unknown => "write outcome is unknown, read state first",
        };
        Self {
            code: ErrorCode::Write(outcome),
            message: message.into(),
        }
    }
    #[cfg(test)]
    pub(crate) fn code(&self) -> &str {
        self.code.label()
    }
    pub(crate) fn message(&self) -> &str {
        &self.message
    }
}
impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl Failure for ProviderError {
    fn code(&self) -> Code {
        let code = match self.code {
            ErrorCode::Existing(code) => code,
            ErrorCode::ReadChanged => return Code::new("read-changed").exiting(75),
            ErrorCode::RetryAfter => return Code::new("unexpected-status").exiting(75),
            ErrorCode::Write(outcome) => return outcome.code(),
            ErrorCode::Jq => return Code::new("jq-failed").exiting(3),
        };
        match code {
            "invalid-input" => Code::INVALID_INPUT,
            "invalid-settings" => Code::INVALID_SETTINGS,
            "usage" => Code::USAGE,
            "request-too-large" => Code::new("request-too-large").exiting(2),
            "checks-pending" => Code::new("checks-pending").exiting(8),
            "job-running" => Code::new("job-running").exiting(8),
            "expired-logs"
            | "permission-denied"
            | "not-found-or-not-visible"
            | "incomplete-read"
            | "redirect-refused"
            | "storage-error" => Code::new(code).exiting(3),
            "run-failed" => Code::new("run-failed").exiting(1),
            "not-found-or-not-accessible" => Code::new("not-found-or-not-accessible").exiting(3),
            "checks-failed" => Code::new("checks-failed").exiting(1),
            "checks-empty" => Code::new("checks-empty").exiting(1),
            "rate-limited"
            | "source-changed"
            | "download-authorization-failure"
            | "download-expiry" => Code::new(code).exiting(75),
            "unauthorized" | "forbidden" | "not-found" | "unprocessable" | "unexpected-status"
            | "invalid-response" | "http-failed" | "invalid-request" | "request-ceiling"
            | "incomplete-results" | "index-ceiling" | "graphql-error" | "diff-too-large" => {
                Code::new(code).exiting(3)
            }
            "unknown-capability" => Code::UNKNOWN_CAPABILITY,
            "actions-conflict" => Code::new("actions-conflict").exiting(3),
            "merge-conflict" => Code::new("merge-conflict"),
            "pr-closed" => Code::new("pr-closed"),
            "pr-draft" => Code::new("pr-draft"),
            "head-changed" => Code::new("head-changed"),
            _ => Code::new("gh-failed"),
        }
    }
}
