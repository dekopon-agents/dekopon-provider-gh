use crate::{MAX_CLI_LIMIT, Projection, ProviderError, ids};
use serde_json::{Value, json};
use std::io::Write;

#[cfg(test)]
thread_local! {
    pub(crate) static STDERR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

pub(crate) fn stderr(text: &str) {
    if !text.is_empty() {
        #[cfg(target_arch = "wasm32")]
        dekopon_provider_sdk::export_bindings::dekopon::stdio::streams::write_stderr(text);
        #[cfg(test)]
        STDERR.with_borrow_mut(|buffer| buffer.push_str(text));
    }
}

#[derive(Debug)]
pub(crate) struct Report {
    pub value: Value,
    note: String,
    pub failure: Option<ProviderError>,
}

impl From<Value> for Report {
    fn from(value: Value) -> Self {
        Self {
            value,
            note: String::new(),
            failure: None,
        }
    }
}

impl Report {
    pub fn add(&mut self, line: &str) {
        if !self.note.is_empty() {
            self.note.push('\n');
        }
        self.note.push_str(line);
    }

    pub fn first_page(&mut self, field: &str, count: usize) {
        self.add(&format!(
            "showing the first {count} {field}; there are more"
        ));
    }

    pub fn shown(&mut self, field: &str, count: usize, total: usize) {
        if count < total {
            self.add(&format!("showing {count} of {total} {field}"));
        }
    }

    pub fn bounded_row(mut row: Value, fields: Option<&str>) -> Self {
        let mut report = Self::from(Value::Null);
        report.limit_members(&mut row, fields);
        report.value = row;
        report
    }

    fn limit_members(&mut self, row: &mut Value, fields: Option<&str>) {
        for (field, limit) in [
            ("labels", crate::MAX_LABELS),
            ("assignees", crate::MAX_LIST_ITEMS),
        ] {
            if let Some(items) = row.get_mut(field).and_then(Value::as_array_mut) {
                let total = items.len();
                items.truncate(limit);
                if fields.is_none_or(|names| names.split(',').any(|name| name == field)) {
                    self.shown(field, items.len(), total);
                }
            }
        }
    }

    fn annotate(&mut self) {
        if let Some(error) = &self.failure {
            let message = error.message().to_owned();
            self.add(&message);
        }
        if !self.note.is_empty() {
            self.value["note"] = Value::String(std::mem::take(&mut self.note));
        }
    }

    #[cfg(test)]
    pub fn complete(mut self) -> Result<Value, ProviderError> {
        if self.value.is_object() {
            self.annotate();
        }
        self.failure.map_or(Ok(self.value), Err)
    }

    pub fn write(
        mut self,
        id: &str,
        out: &mut dyn Write,
        rendered: Option<&str>,
    ) -> Result<(), ProviderError> {
        let written = if id == ids::ISSUE_CREATE {
            writeln!(
                out,
                "{}",
                self.value["url"]
                    .as_str()
                    .ok_or_else(crate::invalid_response)?
            )
        } else if let Some(text) = rendered {
            out.write_all(text.as_bytes())
        } else {
            if !matches!(id, ids::COMMIT_READ | ids::CACHE_DELETE) && self.value.is_object() {
                self.annotate();
            }
            serde_json::to_writer(&mut *out, &self.value)
                .map_err(std::io::Error::other)
                .and_then(|()| out.write_all(b"\n"))
        };
        if let Err(cause) = written {
            let context = format!("could not write output: {cause}");
            return Err(match self.failure {
                Some(error) => error.with_context(context),
                None => ProviderError::new("invalid-response", context),
            });
        }
        if !self.note.is_empty() {
            self.note.push('\n');
            stderr(&self.note);
        }
        self.failure.map_or(Ok(()), Err)
    }
}

#[derive(Default, PartialEq, Eq)]
pub(crate) enum More {
    #[default]
    No,
    Yes(Option<u64>),
    Possible,
    Bound(usize),
    Short {
        total: u64,
        received: usize,
    },
    Early,
}

impl Projection {
    pub fn remaining(self, extra: bool, next: bool, total: Option<u64>) -> More {
        match self {
            Self::KeepsEveryRow if next || extra => More::Yes(total),
            Self::MayDropRows if extra => More::Yes(None),
            Self::MayDropRows if next => More::Possible,
            Self::KeepsEveryRow | Self::MayDropRows => More::No,
        }
    }
}

impl More {
    pub fn exhausted(total: Option<u64>, received: usize) -> Self {
        match total {
            Some(total) if total > received as u64 => Self::Short { total, received },
            _ => Self::No,
        }
    }

    pub fn describe(self, count: usize, page: u32, empty: &str, hint: &str, report: &mut Report) {
        let limit = |mut text: String, separator: &str| {
            if page == 1 && count < MAX_CLI_LIMIT {
                text.push_str(&format!("{separator}-L goes to {MAX_CLI_LIMIT}"));
            }
            text
        };
        match self {
            Self::No if count == 0 => report.add(empty),
            Self::No => {}
            Self::Yes(Some(total)) if page == 1 && total > count as u64 => {
                report.add(&limit(format!("showing {count} of {total}"), "; "));
            }
            Self::Possible | Self::Yes(_) => {
                let shown = if page == 1 {
                    format!("showing the first {count}")
                } else {
                    format!("showing {count} on page {page}")
                };
                let more = if self == Self::Possible {
                    "there may be more matches"
                } else {
                    "there are more"
                };
                report.add(&limit(format!("{shown}; {more}"), ". "));
            }
            Self::Bound(read) => {
                let mut text = format!(
                    "stopped after {} items; there may be more matches",
                    crate::pulls::grouped(read)
                );
                if !hint.is_empty() {
                    text.push_str(&format!(". {hint} filters on GitHub's side"));
                }
                report.failure = Some(ProviderError::new("request-ceiling", text));
            }
            Self::Short { total, received } => {
                report.failure = Some(ProviderError::new(
                    "index-ceiling",
                    format!("GitHub counted {total} matches and sent {received}"),
                ))
            }
            Self::Early => {
                report.failure = Some(ProviderError::new(
                    "incomplete-results",
                    "GitHub's search stopped early; there may be more matches",
                ))
            }
        }
    }
}

pub(crate) enum RepositoryList {
    PullRequests,
    PullRequestSearch,
    Issues,
}

pub(crate) enum RepositoryOutput<'a> {
    Cli(&'a str),
    Direct { page: u32, next: bool },
}

pub(crate) struct Pages {
    pub rows: Vec<Value>,
    pub more: More,
}

impl Pages {
    pub fn complete(self) -> Result<Vec<Value>, ProviderError> {
        match self.more {
            More::No => Ok(self.rows),
            More::Yes(_) | More::Possible | More::Early | More::Bound(_) | More::Short { .. } => {
                Err(ProviderError::new(
                    "request-ceiling",
                    "checks exceed bounded collection",
                ))
            }
        }
    }

    pub fn repository(
        mut self,
        kind: RepositoryList,
        owner: &str,
        repo: &str,
        output: RepositoryOutput<'_>,
    ) -> Report {
        let slug = format!("{owner}/{repo}");
        let (field, command) = match kind {
            RepositoryList::PullRequests | RepositoryList::PullRequestSearch => {
                ("pullRequests", "prs")
            }
            RepositoryList::Issues => ("issues", "issues"),
        };
        let count = self.rows.len();
        let mut report = Report::from(json!({}));
        let (page, fields) = match output {
            RepositoryOutput::Direct { page, next } => {
                report.value["page"] = json!(page);
                report.value["hasMore"] = json!(next);
                (page, None)
            }
            RepositoryOutput::Cli("") if matches!(kind, RepositoryList::Issues) => {
                (1, Some("labels"))
            }
            RepositoryOutput::Cli(fields) => (1, Some(fields)),
        };
        let limit_members = match kind {
            RepositoryList::PullRequests => fields.is_some(),
            RepositoryList::Issues | RepositoryList::PullRequestSearch => true,
        };
        if limit_members {
            for row in &mut self.rows {
                report.limit_members(row, fields);
            }
        }
        report.value[field] = Value::Array(self.rows);
        let empty = if page > 1 {
            format!("no matches on page {page} in {slug}")
        } else {
            format!("no matches in {slug}")
        };
        self.more.describe(
            count,
            page,
            &empty,
            &format!("gh search {command} -R {slug}"),
            &mut report,
        );
        report
    }
}

#[test]
fn native_an_output_failure_preserves_the_page_retry_delay_and_status() {
    use dekopon_provider_sdk::provider::Failure;

    for rendered in [Some("run\n"), None] {
        let mut report = Report::from(json!({"runs":[]}));
        report.failure = Some(ProviderError::retry_after(8));
        let mut out = &mut [][..];
        let error = report.write(ids::RUN_LIST, &mut out, rendered).unwrap_err();
        assert_eq!(Failure::code(&error).status().get(), 75);
        assert_eq!(
            error.message(),
            "GitHub failed, not your request. Wait 8 s before the next request. (could not write output: failed to write whole buffer)"
        );
    }
}
