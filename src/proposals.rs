use crate::{
    ACCEPT_JSON, Base, HttpError, MAX_REF_BYTES, Request, Response, body_property,
    content_write::{validate_branch, validate_file_path},
    decode, encode_path,
    error::{ProviderError, WriteOutcome},
    github_json_request,
    graphql::{MAX_ERROR_BYTES, line},
    invalid_input, invalid_response, is_sha, repo_schema, required_sha_property, send_get,
    status_error, url, validate_body, validate_login, validate_repo,
};
use dekopon_provider_sdk::provider;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::BTreeSet, io::Read};

pub(crate) const MAX_PULL_BYTES: usize = 16 * 1024;
const MAX_FILE_BYTES: usize = 64 * 1024;
const MAX_TOTAL_BYTES: usize = 512 * 1024;
const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILES: usize = 100;
type Send<'a> = dyn FnMut(Request) -> Result<Response, HttpError> + 'a;

fn branch_property() -> Value {
    json!({"type":"string","minLength":1,"maxLength":MAX_REF_BYTES,"description":"Branch name without refs/heads/."})
}

pub(crate) fn branch_schema() -> Value {
    repo_schema(
        json!({"name":branch_property(),"from":required_sha_property()}),
        &["name", "from"],
    )
}

pub(crate) fn commit_schema() -> Value {
    repo_schema(
        json!({"branch":branch_property(),"message":body_property("Commit message, up to 4096 UTF-8 bytes.")}),
        &["branch", "message"],
    )
}

pub(crate) fn pull_schema() -> Value {
    repo_schema(
        json!({
            "base":branch_property(),"head":branch_property(),
            "title":body_property("Pull request title, up to 4096 UTF-8 bytes."),
            "body":{"type":"string","maxLength":MAX_PULL_BYTES,"description":"The entire serialized pull request must fit 16 KiB."},
            "draft":{"type":"boolean","default":false}
        }),
        &["base", "head", "title", "body"],
    )
}

fn repository(owner: &str, repo: &str) -> Result<String, ProviderError> {
    validate_login(owner)?;
    validate_repo(repo)?;
    Ok(format!("/repos/{owner}/{repo}"))
}

fn branch_name(name: &str) -> Result<(), ProviderError> {
    if name.starts_with("refs/") || validate_branch(name).is_err() {
        return Err(ProviderError::new(
            "invalid-input",
            "use a branch name of 1–256 bytes without refs/ or a fork prefix",
        ));
    }
    Ok(())
}

fn invalid_confirmation() -> ProviderError {
    ProviderError::unconfirmed(invalid_response())
}

enum Write {
    Branch,
    Tree,
    Commit,
    Advance,
    Pull,
}

impl Write {
    fn send<T: DeserializeOwned>(
        &self,
        send: &mut Send<'_>,
        uri: String,
        body: Value,
    ) -> Result<T, ProviderError> {
        let (method, status, max_bytes) = match self {
            Self::Advance => ("PATCH", 200, None),
            Self::Branch | Self::Tree | Self::Commit => ("POST", 201, None),
            Self::Pull => ("POST", 201, Some(MAX_PULL_BYTES)),
        };
        let request = github_json_request(method, uri, &body)?;
        drop(body);
        if max_bytes.is_some_and(|limit| request.body.len() > limit) {
            return Err(pull_too_large());
        }
        let response = send(request).map_err(|error| crate::write_failed(error.code))?;
        if response.status == status {
            return decode(&response.body).map_err(ProviderError::unconfirmed);
        }
        if !(400..=499).contains(&response.status) || matches!(response.status, 408 | 499) {
            return Err(ProviderError::unconfirmed(format_args!(
                "HTTP {}",
                response.status
            )));
        }
        let refused = status_error(&response);
        if response.status == 422
            && let Ok(refusal) = decode::<Value>(&response.body)
        {
            let message = refusal["message"].as_str().unwrap_or_default();
            match (self, message.trim_end_matches('.')) {
                (Self::Branch, "Reference already exists") => {
                    return Err(ProviderError::write(WriteOutcome::BranchExists));
                }
                (
                    Self::Advance,
                    "Update is not a fast forward" | "Update is not a fast-forward",
                ) => {
                    return Err(ProviderError::write(WriteOutcome::BranchMoved));
                }
                _ => {}
            }
            if let Some(reason) = reason(&refusal) {
                return Err(ProviderError::new(
                    "unprocessable",
                    format!("{refused}; GitHub says: {reason}"),
                ));
            }
        }
        Err(refused)
    }
}

fn reason(refusal: &Value) -> Option<String> {
    let errors = refusal["errors"].as_array().map_or(&[][..], Vec::as_slice);
    let message = |from: &Value| line(from, "message", MAX_ERROR_BYTES);
    let code = |key: &str| {
        errors.iter().find_map(|error| {
            let place = line(error, key, 64)?;
            Some(format!("{place}: {}", line(error, "code", 64)?))
        })
    };
    errors
        .iter()
        .find_map(message)
        .or_else(|| code("field"))
        .or_else(|| code("resource"))
        .or_else(|| message(refusal))
}

#[derive(Deserialize)]
struct Object {
    sha: String,
}

#[derive(Deserialize)]
struct Reference {
    #[serde(rename = "ref")]
    name: String,
    object: Object,
}

impl Reference {
    fn confirm(self, name: &str, sha: &str) -> Result<(), ProviderError> {
        if self.name != name || !self.object.sha.eq_ignore_ascii_case(sha) {
            return Err(invalid_confirmation());
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Branch {
    owner: String,
    repo: String,
    name: String,
    from: String,
}

pub(crate) const FROM_HINT: &str = "supply --from with a 40-hex commit SHA; gh api repos/example-org/example-config/branches/main reads it with gh.branch.read";

pub(crate) fn branch(
    input: Value,
    base: &Base,
    send: &mut Send<'_>,
) -> Result<Value, ProviderError> {
    let input: Branch = serde_json::from_value(input).map_err(|_| invalid_input())?;
    let repo = repository(&input.owner, &input.repo)?;
    branch_name(&input.name)?;
    if !is_sha(&input.from) {
        return Err(ProviderError::new("invalid-input", FROM_HINT));
    }
    let name = format!("refs/heads/{}", input.name);
    let created: Reference = Write::Branch.send(
        send,
        url(base, &format!("{repo}/git/refs"))?,
        json!({"ref":name,"sha":input.from}),
    )?;
    created.confirm(&name, &input.from)?;
    Ok(json!({"branch":input.name,"sha":input.from}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Commit {
    owner: String,
    repo: String,
    branch: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    files: Vec<File>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum File {
    Put {
        path: String,
        content: String,
        #[serde(default)]
        mode: Mode,
    },
    Delete {
        path: String,
        delete: bool,
        #[serde(default)]
        mode: Mode,
    },
}

#[derive(Default, Deserialize)]
enum Mode {
    #[default]
    #[serde(rename = "100644")]
    Regular,
    #[serde(rename = "100755")]
    Executable,
}

pub(crate) const FILES_HINT: &str = r#"gh repo commit: pipe {"files":[{"path":"a","content":"text"},{"path":"b","delete":true}]} with optional mode "100644" or "100755""#;

fn tree_entries() -> Result<Vec<Value>, ProviderError> {
    let reader = provider::stdin().ok_or_else(|| ProviderError::new("usage", FILES_HINT))?;
    let mut bytes = Vec::new();
    reader
        .take((MAX_JSON_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            ProviderError::new(
                "invalid-input",
                format!(
                    "could not read commit JSON ({:?}); pipe it again",
                    error.kind()
                ),
            )
        })?;
    if bytes.len() > MAX_JSON_BYTES {
        return Err(ProviderError::new(
            "invalid-input",
            "compact the piped commit JSON to at most 4 MiB",
        ));
    }
    let batch: Batch = serde_json::from_slice(&bytes).map_err(|error| {
        ProviderError::new(
            "invalid-input",
            format!(
                "{FILES_HINT} (invalid JSON or file entry at line {}, column {})",
                error.line(),
                error.column()
            ),
        )
    })?;
    drop(bytes);
    if !(1..=MAX_FILES).contains(&batch.files.len()) {
        return Err(ProviderError::new(
            "invalid-input",
            "supply 1–100 files per commit",
        ));
    }
    let mut paths = BTreeSet::new();
    let mut total = 0;
    let mut entries = Vec::with_capacity(batch.files.len());
    for file in batch.files {
        let (path, mode, mut entry) = match file {
            File::Put {
                path,
                content,
                mode,
            } => {
                total += content.len();
                if content.len() > MAX_FILE_BYTES || total > MAX_TOTAL_BYTES {
                    return Err(ProviderError::new(
                        "invalid-input",
                        "limit UTF-8 content to 64 KiB per file and 512 KiB per commit",
                    ));
                }
                let mut entry = json!({"type":"blob"});
                entry["content"] = Value::String(content);
                (path, mode, entry)
            }
            File::Delete {
                path,
                mode,
                delete: true,
            } => (path, mode, json!({"type":"blob","sha":null})),
            File::Delete { delete: false, .. } => {
                return Err(ProviderError::new("invalid-input", FILES_HINT));
            }
        };
        entry["mode"] = json!(match mode {
            Mode::Regular => "100644",
            Mode::Executable => "100755",
        });
        if validate_file_path(&path).is_err() || !paths.insert(path.clone()) {
            return Err(ProviderError::new(
                "invalid-input",
                "use distinct repository-relative file paths up to 1024 bytes without percent escapes or backslashes",
            ));
        }
        entry["path"] = Value::String(path);
        entries.push(entry);
    }
    Ok(entries)
}

#[derive(Deserialize)]
struct Parent {
    sha: String,
    tree: Object,
}

pub(crate) fn commit(
    input: Value,
    base: &Base,
    send: &mut Send<'_>,
) -> Result<Value, ProviderError> {
    let input: Commit = serde_json::from_value(input).map_err(|_| invalid_input())?;
    let repo = repository(&input.owner, &input.repo)?;
    branch_name(&input.branch)?;
    validate_body(&input.message).map_err(|_| {
        ProviderError::new(
            "invalid-input",
            "supply a commit message of 1–4096 UTF-8 bytes",
        )
    })?;
    let entries = tree_entries()?;
    let branch = encode_path(&input.branch);
    let name = format!("refs/heads/{}", input.branch);
    let git = |suffix: &str| url(base, &format!("{repo}/git/{suffix}"));
    let head: Reference =
        decode(&send_get(send, git(&format!("ref/heads/{branch}"))?, ACCEPT_JSON)?.body)?;
    if head.name != name || !is_sha(&head.object.sha) {
        return Err(invalid_response());
    }
    let parent: Parent = decode(
        &send_get(
            send,
            git(&format!("commits/{}", head.object.sha))?,
            ACCEPT_JSON,
        )?
        .body,
    )?;
    if parent.sha != head.object.sha || !is_sha(&parent.tree.sha) {
        return Err(invalid_response());
    }
    let mut tree_body = json!({"base_tree":parent.tree.sha});
    tree_body["tree"] = Value::Array(entries);
    let tree: Object = Write::Tree.send(send, git("trees")?, tree_body)?;
    if !is_sha(&tree.sha) {
        return Err(invalid_confirmation());
    }
    let commit: Object = Write::Commit.send(
        send,
        git("commits")?,
        json!({"tree":tree.sha,"parents":[parent.sha],"message":input.message}),
    )?;
    if !is_sha(&commit.sha) {
        return Err(invalid_confirmation());
    }
    let updated: Reference = Write::Advance.send(
        send,
        git(&format!("refs/heads/{branch}"))?,
        json!({"sha":commit.sha,"force":false}),
    )?;
    updated.confirm(&name, &commit.sha)?;
    Ok(json!({"branch":input.branch,"commitSha":commit.sha}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pull {
    owner: String,
    repo: String,
    base: String,
    head: String,
    title: String,
    body: String,
    #[serde(default)]
    draft: bool,
}

#[derive(Deserialize)]
struct CreatedPull {
    number: std::num::NonZeroU64,
    html_url: String,
}

pub(crate) fn pull_too_large() -> ProviderError {
    ProviderError::new(
        "request-too-large",
        "shorten the pull request to fit 16 KiB of JSON including escaping, title, base, head and draft",
    )
}

pub(crate) fn pull(input: Value, base: &Base, send: &mut Send<'_>) -> Result<Value, ProviderError> {
    let input: Pull = serde_json::from_value(input).map_err(|_| invalid_input())?;
    let repo = repository(&input.owner, &input.repo)?;
    branch_name(&input.head)?;
    branch_name(&input.base)?;
    validate_body(&input.title).map_err(|_| {
        ProviderError::new(
            "invalid-input",
            "supply a pull request title of 1–4096 UTF-8 bytes",
        )
    })?;
    let body = json!({
        "base":input.base,"head":input.head,"title":input.title,"body":input.body,"draft":input.draft
    });
    let created: CreatedPull =
        Write::Pull.send(send, url(base, &format!("{repo}/pulls"))?, body)?;
    if !created.html_url.starts_with("https://")
        || !created
            .html_url
            .ends_with(&format!("/pull/{}", created.number))
        || created
            .html_url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid_confirmation());
    }
    Ok(json!({"number":created.number,"url":created.html_url}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_native_reason_of_10000_characters_is_cut_at_1024_bytes() {
        let long = "x".repeat(10_000);
        let cut = format!(
            "{} [dekopon: truncated to 1024 bytes of 10000]",
            "x".repeat(1024)
        );
        for refusal in [
            json!({"message":"Validation Failed","errors":[{"message":long}]}),
            json!({"message":long}),
        ] {
            assert_eq!(reason(&refusal), Some(cut.clone()));
        }
    }
}
