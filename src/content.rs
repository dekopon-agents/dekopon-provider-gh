//! `gh.content.read`: one file or directory listing at a path and optional ref.

use crate::error::ProviderError;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{HttpError, Request, Response, method};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    ACCEPT_JSON, MAX_CONTENT_OUT_BYTES, MAX_DIR_ENTRIES, MAX_MESSAGE_OUT_BYTES, MAX_REF_BYTES,
    encode_path, github_request, http_failed, invalid_input, percent_encode, status_error,
    truncate_text, url, validate_login, validate_path, validate_ref, validate_repo,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Input {
    owner: String,
    repo: String,
    path: String,
    #[serde(default, rename = "ref")]
    reference: Option<String>,
    #[serde(default, rename = "_cli")]
    cli: Option<String>,
    #[serde(default, rename = "allowEscapeSequences")]
    _allow_escape_sequences: bool,
}

enum Fault {
    NotJson,
    Missing(String),
    WrongType(String, &'static str),
    Rejected(String, String),
}

impl Fault {
    fn describe(&self) -> String {
        match self {
            Self::NotJson => "the body is not JSON".to_owned(),
            Self::Missing(field) => format!("field {field} is missing"),
            Self::WrongType(field, expected) => format!("field {field} is not {expected}"),
            Self::Rejected(field, why) => format!("field {field} {why}"),
        }
    }
}

fn invalid(endpoint: &str, fault: Fault) -> ProviderError {
    let message = format!(
        "endpoint {endpoint} returned an invalid resource: {}",
        fault.describe()
    );
    ProviderError::new(
        "invalid-response",
        truncate_text(&message, MAX_MESSAGE_OUT_BYTES).0,
    )
}

fn label(at: &str, field: &str) -> String {
    format!("{at}{field}")
}

fn text<'a>(object: &'a Value, at: &str, field: &str) -> Result<&'a str, Fault> {
    optional_text(object, at, field)?.ok_or_else(|| Fault::Missing(label(at, field)))
}

fn optional_text<'a>(object: &'a Value, at: &str, field: &str) -> Result<Option<&'a str>, Fault> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(Fault::WrongType(label(at, field), "a string")),
    }
}

fn optional_size(object: &Value, at: &str, field: &str) -> Result<Option<u64>, Fault> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or_else(|| Fault::WrongType(label(at, field), "a non-negative integer")),
    }
}

enum Lookup {
    Visible { default_branch: String },
    Unseen,
    Failed(ProviderError),
}

pub(crate) fn read(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<crate::Report, ProviderError> {
    let input = serde_json::from_value::<Input>(input).map_err(|_| invalid_input())?;
    validate_login(&input.owner)?;
    validate_repo(&input.repo)?;
    validate_path(&input.path)?;
    if let Some(reference) = input.reference.as_deref() {
        validate_ref(reference)?;
    }

    let mut route = format!(
        "/repos/{}/{}/contents/{}",
        percent_encode(&input.owner),
        percent_encode(&input.repo),
        encode_path(&input.path),
    );
    if let Some(reference) = input.reference.as_deref() {
        route.push_str("?ref=");
        route.push_str(&percent_encode(reference));
    }
    let endpoint = format!("GET {route}");
    let request = github_request(method::GET, url(base, &route)?, ACCEPT_JSON)?;
    let response = send(request).map_err(|error| http_failed(error.code))?;
    match response.status {
        200 => {}
        404 => {
            return Err(status_error(
                &response,
                crate::Access::Read,
                Some(not_found(&input, lookup(&input, base, send))),
            ));
        }
        _ => return Err(status_error(&response, crate::Access::Read, None)),
    }

    let value = serde_json::from_slice::<Value>(&response.body)
        .map_err(|_| invalid(&endpoint, Fault::NotJson))?;
    if let Value::Array(entries) = value {
        return project_directory(&input.path, &entries, input.cli.is_some())
            .map(crate::Report::from)
            .map_err(|fault| invalid(&endpoint, fault));
    }
    let mut report = project_content(&input.path, &value, input.cli.as_deref(), &endpoint)?;
    let projected = &mut report.value;
    if input.cli.is_some() && projected["type"] == "file" {
        let name = input.path.rsplit('/').next().unwrap_or_default();
        projected["name"] = json!(name);
        projected["gitSHA"] = projected["sha"].clone();
        projected["url"] = value["url"].clone();
        projected["htmlUrl"] = value["html_url"].clone();
        projected["gitUrl"] = value["git_url"].clone();
        projected["downloadUrl"] = value["download_url"].clone();
    }
    Ok(report)
}

fn lookup(
    input: &Input,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Lookup {
    let route = format!(
        "/repos/{}/{}",
        percent_encode(&input.owner),
        percent_encode(&input.repo),
    );
    let request =
        match url(base, &route).and_then(|uri| github_request(method::GET, uri, ACCEPT_JSON)) {
            Ok(request) => request,
            Err(error) => return Lookup::Failed(error),
        };
    let response = match send(request) {
        Ok(response) => response,
        Err(error) => return Lookup::Failed(http_failed(error.code)),
    };
    match response.status {
        200 => {}
        404 => return Lookup::Unseen,
        _ => return Lookup::Failed(status_error(&response, crate::Access::Read, None)),
    }
    let endpoint = format!("GET {route}");
    match repository(&input.repo, &response.body) {
        Ok(default_branch) => Lookup::Visible { default_branch },
        Err(fault) => Lookup::Failed(invalid(&endpoint, fault)),
    }
}

fn repository(requested: &str, body: &[u8]) -> Result<String, Fault> {
    let value = serde_json::from_slice::<Value>(body).map_err(|_| Fault::NotJson)?;
    if !text(&value, "", "name")?.eq_ignore_ascii_case(requested) {
        return Err(Fault::Rejected(
            "name".to_owned(),
            "does not match the requested repository".to_owned(),
        ));
    }
    let branch = text(&value, "", "default_branch")?;
    if branch.is_empty() || branch.len() > MAX_REF_BYTES || branch.chars().any(char::is_control) {
        return Err(Fault::Rejected(
            "default_branch".to_owned(),
            format!("is empty, longer than {MAX_REF_BYTES} bytes or holds a control character"),
        ));
    }
    Ok(branch.to_owned())
}

fn not_found(input: &Input, lookup: Lookup) -> ProviderError {
    let repository = format!("{}/{}", input.owner, input.repo);
    let place = if input.path.is_empty() {
        "the repository root".to_owned()
    } else {
        format!("path {}", input.path)
    };
    let message = match lookup {
        Lookup::Visible { default_branch } => match input.reference.as_deref() {
            Some(reference) => format!(
                "{repository} is visible to this credential, but {place} is not at ref {reference} (default branch {default_branch}): check the path and the ref"
            ),
            None => format!(
                "{repository} is visible to this credential, but {place} is not on the default branch {default_branch}: check the path"
            ),
        },
        Lookup::Unseen => format!(
            "this credential does not see repository {repository}: check the owner and name, and the credential's repository access"
        ),
        Lookup::Failed(error) => format!(
            "not found, or not visible to this credential; the repository lookup that would tell which failed: {}",
            error.message()
        ),
    };
    ProviderError::new(
        "not-found",
        truncate_text(&message, MAX_MESSAGE_OUT_BYTES).0,
    )
}

fn project_directory(path: &str, raw: &[Value], cli: bool) -> Result<Value, Fault> {
    let truncated = raw.len() >= MAX_DIR_ENTRIES;
    let mut entries = Vec::new();
    for (index, entry) in raw.iter().enumerate() {
        let at = format!("[{index}].");
        if !entry.is_object() {
            return Err(Fault::WrongType(format!("[{index}]"), "an object"));
        }
        let name = text(entry, &at, "name")?;
        let kind = text(entry, &at, "type")?;
        let size = optional_size(entry, &at, "size")?;
        let sha = text(entry, &at, "sha")?;
        if index >= MAX_DIR_ENTRIES {
            continue;
        }
        if name.is_empty() || name.len() > 512 {
            return Err(Fault::Rejected(
                label(&at, "name"),
                "is empty or longer than 512 bytes".to_owned(),
            ));
        }
        if sha.len() > 64 {
            return Err(Fault::Rejected(
                label(&at, "sha"),
                "is longer than 64 bytes".to_owned(),
            ));
        }
        let mut row = json!({
            "name": name,
            "type": kind,
            "size": size,
            "sha": sha,
        });
        if cli {
            row["path"] = json!(if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}/{name}")
            });
            row["gitSHA"] = row["sha"].clone();
        }
        entries.push(row);
    }
    Ok(json!({
        "type": "dir",
        "path": path,
        "entries": entries,
        "entriesTruncated": truncated,
    }))
}

fn project_content(
    requested_path: &str,
    value: &Value,
    cli: Option<&str>,
    endpoint: &str,
) -> Result<crate::Report, ProviderError> {
    let bad = |fault| invalid(endpoint, fault);
    let kind = text(value, "", "type").map_err(bad)?;
    let path = text(value, "", "path").map_err(bad)?;
    let sha = text(value, "", "sha").map_err(bad)?;
    let size = optional_size(value, "", "size").map_err(bad)?;
    // The path echo binds the response to the request; a mismatch is a broken or hostile reply.
    if path != requested_path {
        return Err(bad(Fault::Rejected(
            "path".to_owned(),
            "does not match the requested path".to_owned(),
        )));
    }
    match kind {
        "file" => project_file(value, path, sha, size, cli, endpoint),
        "symlink" | "submodule" => {
            let target = optional_text(value, "", "target")
                .and_then(|target| match target {
                    Some(target) => Ok(Some(target)),
                    None => optional_text(value, "", "submodule_git_url"),
                })
                .map_err(bad)?
                .filter(|target| !target.is_empty() && target.len() <= 1024);
            Ok(json!({
                "type": kind,
                "path": path,
                "target": target,
            })
            .into())
        }
        _ => Err(bad(Fault::Rejected(
            "type".to_owned(),
            "is not file, symlink or submodule".to_owned(),
        ))),
    }
}

fn base64_bytes(raw: &str) -> Result<Vec<u8>, base64::DecodeError> {
    // GitHub wraps base64 with newlines; strip all ASCII whitespace before decoding.
    let compact = raw
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect::<Vec<u8>>();
    STANDARD.decode(&compact)
}

/// Decodes a file body and re-projects it bounded: UTF-8 text when valid, base64 otherwise.
fn project_file(
    value: &Value,
    path: &str,
    sha: &str,
    size: Option<u64>,
    cli: Option<&str>,
    endpoint: &str,
) -> Result<crate::Report, ProviderError> {
    let bad = |fault| invalid(endpoint, fault);
    match optional_text(value, "", "encoding").map_err(bad)? {
        Some("base64") => {}
        Some("none") => {
            return Err(ProviderError::new(
                "invalid-response",
                format!(
                    "gh: file is {} bytes, over GitHub's 1 MB contents API limit",
                    size.unwrap_or_default()
                ),
            ));
        }
        Some(_) => {
            return Err(bad(Fault::Rejected(
                "encoding".to_owned(),
                "is not base64".to_owned(),
            )));
        }
        None => return Err(bad(Fault::Missing("encoding".to_owned()))),
    }
    let raw = text(value, "", "content").map_err(bad)?;
    let bytes = base64_bytes(raw).map_err(|error| {
        bad(Fault::Rejected(
            "content".to_owned(),
            format!("is not base64: {error}"),
        ))
    })?;

    let (encoding, text, kept) = match core::str::from_utf8(&bytes) {
        Ok(text) => {
            let (bounded, _) = truncate_text(text, MAX_CONTENT_OUT_BYTES);
            let kept = bounded.len();
            ("utf-8", bounded, kept)
        }
        Err(_) => {
            if cli.is_some() && bytes.len() > MAX_CONTENT_OUT_BYTES {
                return Err(ProviderError::new(
                    "invalid-response",
                    format!(
                        "gh: file is {} bytes, over the {MAX_CONTENT_OUT_BYTES}-byte read bound; binary content is not truncated",
                        bytes.len()
                    ),
                ));
            }
            let bounded = &bytes[..bytes.len().min(MAX_CONTENT_OUT_BYTES)];
            ("base64", STANDARD.encode(bounded), bounded.len())
        }
    };
    let truncated = kept < bytes.len();
    let mut report = crate::Report::from(json!({
        "type": "file",
        "path": path,
        "sha": sha,
        "size": size,
        "encoding": encoding,
        "content": text,
        "contentTruncated": truncated,
    }));
    if encoding == "base64"
        && cli.is_none_or(|fields| {
            fields.is_empty() || fields.split(',').any(|field| field == "content")
        })
    {
        report.add("this file is binary; printed as base64");
    }
    if truncated {
        report.add(&format!(
            "showing {kept} of {} bytes; a git clone has the whole file",
            bytes.len()
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::invoke_with;
    use crate::testutil::{accept_of, capability, json_response, scripted, step};

    #[test]
    fn reads_a_utf8_file_with_ref_and_projects_it() {
        let encoded =
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "fn main() {}\n");
        let output = invoke_with(
            &capability("gh.content.read"),
            json!({
                "owner": "octo",
                "repo": "hello",
                "path": "src/main.rs",
                "ref": "feature/x"
            }),
            scripted(vec![step(
                |request| {
                    assert_eq!(request.method, "GET");
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/contents/src/main.rs?ref=feature%2Fx"
                    );
                    assert_eq!(accept_of(request), b"application/vnd.github+json");
                    assert!(request.body.is_empty());
                },
                json_response(
                    200,
                    &json!({
                        "type": "file",
                        "path": "src/main.rs",
                        "sha": "abc123",
                        "size": 13,
                        "encoding": "base64",
                        "content": format!("{encoded}\n"),
                    }),
                ),
            )]),
        )
        .expect("file read succeeds");

        assert_eq!(output["type"], "file");
        assert_eq!(output["encoding"], "utf-8");
        assert_eq!(output["content"], "fn main() {}\n");
        assert_eq!(output["contentTruncated"], false);
        assert_eq!(output["path"], "src/main.rs");
    }

    #[test]
    fn binary_files_come_back_as_bounded_base64() {
        let bytes = vec![0_u8, 159, 146, 150];
        let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes);
        let output = invoke_with(
            &capability("gh.content.read"),
            json!({"owner": "octo", "repo": "hello", "path": "logo.png"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/contents/logo.png"
                    );
                },
                json_response(
                    200,
                    &json!({
                        "type": "file",
                        "path": "logo.png",
                        "sha": "abc",
                        "size": 4,
                        "encoding": "base64",
                        "content": encoded,
                    }),
                ),
            )]),
        )
        .expect("binary read succeeds");

        assert_eq!(output["encoding"], "base64");
        assert_eq!(output["contentTruncated"], false);
        let decoded = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            output["content"].as_str().expect("content is a string"),
        )
        .expect("content decodes");
        assert_eq!(decoded, bytes);
    }

    #[test]
    fn native_oversize_text_reports_the_exact_byte_boundary() {
        let text = "a".repeat(crate::MAX_CONTENT_OUT_BYTES + 1);
        let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &text);
        let output = invoke_with(
            &capability("gh.content.read"),
            json!({"owner": "octo", "repo": "hello", "path": "big.txt"}),
            scripted(vec![step(
                |req| {
                    assert_eq!(
                        req.uri,
                        format!(
                            "{}/repos/octo/hello/contents/big.txt",
                            crate::GITHUB_API.as_str()
                        )
                    )
                },
                json_response(
                    200,
                    &json!({
                        "type": "file",
                        "path": "big.txt",
                        "sha": "abc",
                        "size": text.len(),
                        "encoding": "base64",
                        "content": encoded,
                    }),
                ),
            )]),
        )
        .expect("oversize read succeeds");

        assert_eq!(output["contentTruncated"], true);
        assert_eq!(
            output["note"],
            "showing 196608 of 196609 bytes; a git clone has the whole file"
        );
        assert_eq!(
            output["content"].as_str().expect("string").len(),
            crate::MAX_CONTENT_OUT_BYTES
        );
    }

    #[test]
    fn native_oversized_binary_cli_refuses_without_corrupting_base64_or_typed_reads() {
        use std::{cell::Cell, rc::Rc};
        let bound = crate::MAX_CONTENT_OUT_BYTES;
        let read = |bytes: &[u8], cli: bool| {
            let seen = Rc::new(Cell::new(0));
            let checked = Rc::clone(&seen);
            let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
            let output = invoke_with(
                &capability("gh.content.read"),
                json!({"owner":"octo","repo":"hello","path":"logo.bin","_cli":cli.then_some("")}),
                scripted(vec![step(
                    move |request| {
                        assert_eq!(request.method, "GET");
                        assert_eq!(
                            request.uri,
                            "https://api.github.com/repos/octo/hello/contents/logo.bin"
                        );
                        checked.set(checked.get() + 1);
                    },
                    json_response(
                        200,
                        &json!({"type":"file","path":"logo.bin","sha":"abc","size":bytes.len(),"encoding":"base64","content":encoded}),
                    ),
                )]),
            );
            assert_eq!(seen.get(), 1);
            output
        };
        let big = vec![0xff; bound + 1];
        let error = read(&big, true).expect_err("CLI binary cannot return partial base64");
        assert_eq!(error.code(), "invalid-response");
        assert_eq!(
            error.message(),
            format!(
                "gh: file is {} bytes, over the {bound}-byte read bound; binary content is not truncated",
                big.len()
            )
        );
        let typed = read(&big, false).expect("direct typed envelope keeps truncation metadata");
        assert_eq!(typed["contentTruncated"], true);
        assert_eq!(typed["encoding"], "base64");
        assert_eq!(
            typed["note"],
            format!(
                "this file is binary; printed as base64\nshowing {bound} of {} bytes; a git clone has the whole file",
                big.len()
            )
        );
        let decoded = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            typed["content"].as_str().expect("base64 string"),
        )
        .expect("typed base64 remains valid");
        assert_eq!(decoded, &big[..bound]);
        let at_bound = read(&big[..bound], true).expect("binary at bound is complete");
        assert_eq!(at_bound["encoding"], "base64");
        assert_eq!(at_bound["contentTruncated"], false);
        assert_eq!(at_bound["content"], typed["content"]);

        let small = [0xff, 0x00, 0xfe];
        let cli = read(&small, true).expect("small CLI binary is unchanged");
        assert_eq!(cli["encoding"], "base64");
        assert_eq!(cli["contentTruncated"], false);
        assert_eq!(
            cli["content"],
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, small)
        );

        let text = "é".repeat(bound / 2 + 1);
        let text_cli = read(text.as_bytes(), true).expect("large UTF-8 file succeeds");
        assert_eq!(text_cli["encoding"], "utf-8");
        assert_eq!(text_cli["contentTruncated"], true);
        let rendered = text_cli["content"].as_str().expect("UTF-8 string");
        assert_eq!(rendered, "é".repeat(bound / 2));
        assert_eq!(
            text_cli["note"],
            "showing 196608 of 196610 bytes; a git clone has the whole file"
        );
        let selection_input = json!({"_cliKind":"read-file"});
        let plain = crate::output::render("gh.content.read", &selection_input, &text_cli, "")
            .expect("text read-file renders");
        assert_eq!(plain, rendered);
        let selected =
            crate::output::render("gh.content.read", &selection_input, &text_cli, "content")
                .expect("selected text content renders");
        let selected: serde_json::Value = serde_json::from_str(&selected).expect("JSON");
        assert_eq!(selected["content"], rendered);
    }

    #[test]
    fn directory_listings_are_bounded_projections() {
        let entries = (0..3)
            .map(|index| {
                json!({
                    "name": format!("file-{index}.rs"),
                    "type": "file",
                    "size": 10,
                    "sha": format!("sha-{index}"),
                    "url": "https://ignored.example/should-not-matter",
                })
            })
            .collect::<Vec<_>>();
        let output = invoke_with(
            &capability("gh.content.read"),
            json!({"owner": "octo", "repo": "hello", "path": "src"}),
            scripted(vec![step(|_| {}, json_response(200, &json!(entries)))]),
        )
        .expect("directory read succeeds");

        assert_eq!(output["type"], "dir");
        assert_eq!(output["entries"].as_array().expect("entries").len(), 3);
        assert_eq!(output["entries"][1]["name"], "file-1.rs");
        assert_eq!(output["entriesTruncated"], false);
    }

    fn listing(count: usize, cli: bool) -> serde_json::Value {
        use std::{cell::Cell, rc::Rc};
        let entries = (0..count)
            .map(|index| json!({"name": format!("m{index}.rb"), "type": "file", "size": 1, "sha": format!("s{index}")}))
            .collect::<Vec<_>>();
        let seen = Rc::new(Cell::new(0));
        let checked = Rc::clone(&seen);
        let output = invoke_with(
            &capability("gh.content.read"),
            json!({"owner": "octo", "repo": "hello", "path": "db/migrate", "_cli": cli.then_some("")}),
            scripted(vec![step(
                move |request| {
                    assert_eq!(request.method, "GET");
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/contents/db/migrate"
                    );
                    checked.set(checked.get() + 1);
                },
                json_response(200, &json!(entries)),
            )]),
        )
        .expect("directory read succeeds");
        assert_eq!(seen.get(), 1);
        output
    }

    #[test]
    fn directory_listings_keep_every_entry_up_to_githubs_cap() {
        let output = listing(201, false);
        assert_eq!(output["entries"].as_array().expect("entries").len(), 201);
        assert_eq!(output["entries"][200]["name"], "m200.rb");
        assert_eq!(output["entriesTruncated"], false);
    }

    #[test]
    fn a_listing_at_githubs_cap_never_renders_as_complete() {
        let marker =
            "[dekopon: listing stops at 1000 entries; GitHub lists at most 1000 per directory]\n";
        let input = json!({"_cliKind": "read-dir"});
        let full = listing(1000, true);
        assert_eq!(full["entriesTruncated"], true);
        let text = crate::output::render("gh.content.read", &input, &full, "")
            .expect("text read-dir renders");
        assert!(text.ends_with(&format!("m999.rb\tfile\t1\n{marker}")));
        assert_eq!(text.lines().count(), 1001);
        let error = crate::output::render("gh.content.read", &input, &full, "name")
            .expect_err("JSON cannot carry the marker");
        assert_eq!(error.code(), "incomplete-results");
        assert_eq!(
            error.message(),
            "listing stops at 1000 entries; GitHub lists at most 1000 per directory"
        );

        let short = listing(999, true);
        let text = crate::output::render("gh.content.read", &input, &short, "")
            .expect("short listing renders");
        assert!(!text.contains("[dekopon:"));
        crate::output::render("gh.content.read", &input, &short, "name")
            .expect("short listing selects as JSON");
    }

    #[test]
    fn files_over_the_contents_limit_name_their_size() {
        use std::{cell::Cell, rc::Rc};
        let seen = Rc::new(Cell::new(0));
        let counted = Rc::clone(&seen);
        let error = invoke_with(
            &capability("gh.content.read"),
            json!({"owner": "octo", "repo": "hello", "path": "swagger.json", "_cli": ""}),
            scripted(vec![step(
                move |request| {
                    counted.set(counted.get() + 1);
                    assert_eq!(request.method, "GET");
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/contents/swagger.json"
                    );
                },
                json_response(
                    200,
                    &json!({"type":"file","path":"swagger.json","sha":"abc","size":4381165,"encoding":"none","content":""}),
                ),
            )]),
        )
        .expect_err("a file over the contents limit has no body");
        assert_eq!(error.code(), "invalid-response");
        assert_eq!(
            error.message(),
            "gh: file is 4381165 bytes, over GitHub's 1 MB contents API limit"
        );
        assert_eq!(seen.get(), 1);
    }

    #[test]
    fn empty_path_lists_the_repository_root() {
        invoke_with(
            &capability("gh.content.read"),
            json!({"owner": "octo", "repo": "hello", "path": ""}),
            scripted(vec![step(
                |request| {
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/contents/"
                    );
                },
                json_response(200, &json!([])),
            )]),
        )
        .expect("root listing succeeds");
    }

    #[test]
    fn path_echo_mismatch_is_invalid_response() {
        let error = invoke_with(
            &capability("gh.content.read"),
            json!({"owner": "octo", "repo": "hello", "path": "a.txt"}),
            scripted(vec![step(
                |_| {},
                json_response(
                    200,
                    &json!({
                        "type": "file",
                        "path": "b.txt",
                        "sha": "abc",
                        "size": 1,
                        "encoding": "base64",
                        "content": "eA==",
                    }),
                ),
            )]),
        )
        .expect_err("mismatched echo fails");
        assert_eq!(error.code(), "invalid-response");
    }

    fn counted(
        expected: Vec<(
            &'static str,
            Result<
                dekopon_provider_sdk::provider::Response,
                dekopon_provider_sdk::provider::HttpError,
            >,
        )>,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, crate::error::ProviderError> {
        use std::{cell::Cell, rc::Rc};
        let seen = Rc::new(Cell::new(0));
        let total = expected.len();
        let steps = expected
            .into_iter()
            .map(|(uri, reply)| {
                let counted = Rc::clone(&seen);
                step(
                    move |request| {
                        counted.set(counted.get() + 1);
                        assert_eq!(request.method, "GET");
                        assert_eq!(request.uri, uri);
                        assert!(request.body.is_empty());
                    },
                    reply,
                )
            })
            .collect();
        let result = invoke_with(&capability("gh.content.read"), input, scripted(steps));
        assert_eq!(seen.get(), total, "every scripted request was sent");
        result
    }

    const READ: &str =
        "https://api.github.com/repos/octo/hello/contents/src/gone.rs?ref=feature%2Fx";
    const LOOKUP: &str = "https://api.github.com/repos/octo/hello";

    fn repository(name: &str) -> serde_json::Value {
        json!({"name": name, "private": true, "default_branch": "main", "fork": false, "updated_at": "2026-12-01T00:00:00Z"})
    }

    #[test]
    fn a_missing_path_in_a_visible_repository_names_the_default_branch_and_the_ref_after_one_lookup()
     {
        let error = counted(
            vec![
                (READ, json_response(404, &json!({"message": "Not Found"}))),
                (LOOKUP, json_response(200, &repository("Hello"))),
            ],
            json!({"owner": "octo", "repo": "hello", "path": "src/gone.rs", "ref": "feature/x"}),
        )
        .expect_err("missing path fails");
        assert_eq!(error.code(), "not-found");
        assert_eq!(
            error.message(),
            "HTTP 404: octo/hello is visible to this credential, but path src/gone.rs is not at ref feature/x (default branch main): check the path and the ref"
        );

        let error = counted(
            vec![
                (
                    "https://api.github.com/repos/octo/hello/contents/",
                    json_response(404, &json!({"message": "This repository is empty."})),
                ),
                (LOOKUP, json_response(200, &repository("hello"))),
            ],
            json!({"owner": "octo", "repo": "hello", "path": ""}),
        )
        .expect_err("empty repository has no root");
        assert_eq!(
            error.message(),
            "HTTP 404: octo/hello is visible to this credential, but the repository root is not on the default branch main: check the path; GitHub says: This repository is empty."
        );
    }

    #[test]
    fn only_a_second_404_says_the_credential_does_not_see_the_repository() {
        let error = counted(
            vec![
                (READ, json_response(404, &json!({"message": "Not Found"}))),
                (LOOKUP, json_response(404, &json!({"message": "Not Found"}))),
            ],
            json!({"owner": "octo", "repo": "hello", "path": "src/gone.rs", "ref": "feature/x"}),
        )
        .expect_err("unseen repository fails");
        assert_eq!(error.code(), "not-found");
        assert_eq!(
            error.message(),
            "HTTP 404: this credential does not see repository octo/hello: check the owner and name, and the credential's repository access"
        );
    }

    #[test]
    fn a_lookup_that_fails_another_way_keeps_the_ambiguous_answer_and_says_why() {
        let ambiguous = "HTTP 404: not found, or not visible to this credential; the repository lookup that would tell which failed: ";
        for (reply, cause) in [
            (
                crate::testutil::response_with_headers(
                    403,
                    &[("x-accepted-github-permissions", "metadata=read")],
                    &json!({}),
                ),
                "HTTP 403: GitHub refused this call. This endpoint accepts: metadata=read. GitHub gave no reason.",
            ),
            (
                json_response(429, &json!({})),
                "HTTP 429: GitHub is throttling this login. It asks for at least one minute before the next request. Every agent on this login shares it.",
            ),
            (
                json_response(500, &json!({})),
                "HTTP 500: GitHub failed, not your request; running it again may work",
            ),
            (
                Err(dekopon_provider_sdk::provider::HttpError {
                    code: dekopon_provider_sdk::provider::HttpErrorCode::Denied,
                    message: "request ceiling".to_owned(),
                }),
                "request to GitHub failed (denied)",
            ),
            (
                json_response(200, &repository("other")),
                "endpoint GET /repos/octo/hello returned an invalid resource: field name does not match the requested repository",
            ),
            (
                json_response(200, &json!({"name": "hello"})),
                "endpoint GET /repos/octo/hello returned an invalid resource: field default_branch is missing",
            ),
        ] {
            let error = counted(
                vec![(READ, json_response(404, &json!({"message":"Not Found"}))), (LOOKUP, reply)],
                json!({"owner": "octo", "repo": "hello", "path": "src/gone.rs", "ref": "feature/x"}),
            )
            .expect_err("missing path fails");
            assert_eq!(error.code(), "not-found");
            assert_eq!(error.message(), format!("{ambiguous}{cause}"));
            assert_eq!(
                dekopon_provider_sdk::provider::Failure::code(&error)
                    .status()
                    .get(),
                3
            );
        }
    }

    #[test]
    fn no_failure_but_a_404_on_the_content_read_spends_a_lookup() {
        for (status, code) in [
            (401_u16, "unauthorized"),
            (403, "forbidden"),
            (422, "unprocessable"),
            (429, "rate-limited"),
            (500, "unexpected-status"),
        ] {
            let error = counted(
                vec![(READ, json_response(status, &json!({})))],
                json!({"owner": "octo", "repo": "hello", "path": "src/gone.rs", "ref": "feature/x"}),
            )
            .expect_err("non-200 fails");
            assert_eq!(error.code(), code, "status {status}");
        }
        let error = counted(
            vec![(
                READ,
                Err(dekopon_provider_sdk::provider::HttpError {
                    code: dekopon_provider_sdk::provider::HttpErrorCode::Denied,
                    message: "refused".to_owned(),
                }),
            )],
            json!({"owner": "octo", "repo": "hello", "path": "src/gone.rs", "ref": "feature/x"}),
        )
        .expect_err("transport failure fails");
        assert_eq!(error.message(), "request to GitHub failed (denied)");
    }

    #[test]
    fn an_invalid_resource_names_the_endpoint_and_the_field_that_failed() {
        let endpoint = "endpoint GET /repos/octo/hello/contents/src/gone.rs?ref=feature%2Fx returned an invalid resource";
        for (body, problem) in [
            (
                json!({"type": "file", "path": "src/gone.rs", "size": 1, "encoding": "base64", "content": "eA=="}),
                "field sha is missing",
            ),
            (
                json!({"type": "file", "path": "src/gone.rs", "sha": "abc", "size": "1", "encoding": "base64", "content": "eA=="}),
                "field size is not a non-negative integer",
            ),
            (
                json!({"type": "file", "path": "src/gone.rs", "sha": "abc", "encoding": "base64"}),
                "field content is missing",
            ),
            (
                json!({"type": "file", "path": "src/gone.rs", "sha": "abc", "content": "eA=="}),
                "field encoding is missing",
            ),
            (
                json!({"type": "file", "path": "src/gone.rs", "sha": "abc", "encoding": "base64", "content": "e!=="}),
                "field content is not base64: Invalid symbol 33, offset 1.",
            ),
            (
                json!({"type": "file", "path": "src/other.rs", "sha": "abc", "encoding": "base64", "content": "eA=="}),
                "field path does not match the requested path",
            ),
            (
                json!({"type": "dir", "path": "src/gone.rs", "sha": "abc"}),
                "field type is not file, symlink or submodule",
            ),
            (
                json!([{"name": "a.rs", "type": "file", "sha": "s0"}, {"name": "b.rs", "type": "file"}]),
                "field [1].sha is missing",
            ),
            (
                json!([{"name": "a.rs", "type": "file", "sha": "s0"}, {"name": "", "type": "file", "sha": "s1"}]),
                "field [1].name is empty or longer than 512 bytes",
            ),
            (json!(["a.rs"]), "field [0] is not an object"),
        ] {
            let error = counted(
                vec![(READ, json_response(200, &body))],
                json!({"owner": "octo", "repo": "hello", "path": "src/gone.rs", "ref": "feature/x"}),
            )
            .expect_err("invalid resource fails");
            assert_eq!(error.code(), "invalid-response");
            assert_eq!(error.message(), format!("{endpoint}: {problem}"), "{body}");
        }
        let error = counted(
            vec![(
                READ,
                Ok(dekopon_provider_sdk::provider::Response {
                    status: 200,
                    headers: Vec::new(),
                    body: b"<html>".to_vec(),
                }),
            )],
            json!({"owner": "octo", "repo": "hello", "path": "src/gone.rs", "ref": "feature/x"}),
        )
        .expect_err("non-JSON body fails");
        assert_eq!(error.message(), format!("{endpoint}: the body is not JSON"));
    }
}
