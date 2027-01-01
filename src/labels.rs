use crate::{
    ACCEPT_JSON, Base, HttpError, HttpErrorCode, MAX_LABELS, Request, Response,
    error::ProviderError, github_json_request, github_request, method, percent_encode,
    pulls::fetch_pull_with_raw, status_error, url, validate_login, validate_number, validate_repo,
    write_failed,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, io::Write};

const MAX_NAME: usize = 50;

pub(crate) enum Edit {
    Add,
    Remove,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    owner: String,
    repo: String,
    number: u32,
    labels: Vec<String>,
}

pub(crate) fn names_property() -> Value {
    json!({"type":"array", "minItems":1, "maxItems":MAX_LABELS,
        "items":{"type":"string", "minLength":1, "maxLength":MAX_NAME}})
}

pub(crate) fn schema() -> Value {
    crate::repo_schema(
        json!({
            "number": crate::number_property(),
            "labels": names_property()
        }),
        &["number", "labels"],
    )
}

pub(crate) fn validate_names(names: &[String]) -> Result<(), ProviderError> {
    if !(1..=MAX_LABELS).contains(&names.len())
        || names.iter().any(|name| {
            name.is_empty()
                || matches!(name.as_str(), "." | "..")
                || name.chars().count() > MAX_NAME
                || name.chars().any(char::is_control)
        })
    {
        return Err(ProviderError::new(
            "invalid-input",
            format!(
                "supply 1–{MAX_LABELS} nonblank labels of up to {MAX_NAME} characters each, without controls or dot segments"
            ),
        ));
    }
    if let Some(index) = names.iter().position(|name| name.trim() != name) {
        return Err(ProviderError::new(
            "invalid-input",
            format!(
                "remove leading or trailing whitespace from label {}",
                index + 1
            ),
        ));
    }
    Ok(())
}

fn segment(name: &str) -> String {
    let encoded = percent_encode(name);
    if encoded.split("%3A").any(|part| part.contains('%')) {
        encoded
    } else {
        name.to_owned()
    }
}

enum Stop {
    Refused(ProviderError),
    Failed(ProviderError),
}

impl Edit {
    fn request(&self, base: &Base, path: &str, name: &str) -> Result<Request, ProviderError> {
        match self {
            Self::Add => {
                github_json_request(method::POST, url(base, path)?, &json!({"labels":[name]}))
            }
            Self::Remove => github_request(
                method::DELETE,
                url(base, &format!("{path}/{}", segment(name)))?,
                ACCEPT_JSON,
            ),
        }
    }

    fn write(
        &self,
        base: &Base,
        path: &str,
        name: &str,
        send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    ) -> Result<(), Stop> {
        let request = self.request(base, path, name).map_err(Stop::Failed)?;
        match send(request) {
            Err(error) if error.code == HttpErrorCode::Denied => {
                Err(Stop::Refused(write_failed(error.code)))
            }
            Err(error) => Err(Stop::Failed(write_failed(error.code))),
            Ok(response) if response.status == 200 => Ok(()),
            Ok(response) => Err(Stop::Failed(status_error(
                &response,
                crate::Access::Write,
                None,
            ))),
        }
    }
}

pub(crate) fn edit(
    input: Value,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    edit: Edit,
    out: &mut dyn Write,
) -> Result<Value, ProviderError> {
    let Input {
        owner,
        repo,
        number,
        labels,
    } = serde_json::from_value(input).map_err(|error| {
        ProviderError::new("invalid-input", format!("invalid label edit: {error}"))
    })?;
    validate_login(&owner)?;
    validate_repo(&repo)?;
    validate_number(number)?;
    validate_names(&labels)?;

    let (_, raw, _) = fetch_pull_with_raw(send, base, &owner, &repo, number)?;
    let present = raw["labels"].as_array().and_then(|items| {
        items
            .iter()
            .map(|item| item["name"].as_str().map(str::to_lowercase))
            .collect::<Option<BTreeSet<_>>>()
    });
    let path = format!("/repos/{owner}/{repo}/issues/{number}/labels");
    let mut done = Vec::new();
    let mut absent = Vec::new();
    let receipt = |done: &[&str], absent: &[&str]| match edit {
        Edit::Add => json!({"done":done, "absentBefore":absent}),
        Edit::Remove => json!({"done":done, "alreadyAbsent":absent}),
    };
    let mut seen = BTreeSet::new();
    for name in &labels {
        let key = name.to_lowercase();
        let missing = present.as_ref().is_some_and(|names| !names.contains(&key));
        if !seen.insert(key) {
            continue;
        }
        match edit {
            Edit::Remove if missing => {
                absent.push(name.as_str());
                continue;
            }
            Edit::Add | Edit::Remove => {}
        }
        if let Err(stop) = edit.write(base, &path, name, send) {
            let (field, error) = match stop {
                Stop::Refused(error) => ("refused", error),
                Stop::Failed(error) => ("failed", error),
            };
            let mut partial = receipt(&done, &absent);
            partial[field] = json!(name);
            if let Err(cause) = writeln!(out, "{partial}") {
                return Err(error.with_context(format!("could not write label progress ({cause})")));
            }
            return Err(error);
        }
        done.push(name.as_str());
        if missing {
            absent.push(name.as_str());
        }
    }
    Ok(receipt(&done, &absent))
}
