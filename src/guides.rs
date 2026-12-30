use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{HttpError, HttpErrorCode, Request, Response, method};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::ProviderError;
use crate::{ACCEPT_JSON, graphql, invalid_response};

const NAMES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "REVIEW.md"];
// Nine bytes is the length of each name, and a link's blob holds the name it points to.
const LINK_BYTES: u64 = 9;
const MAX_FOLDERS: usize = 80;
// The documented grant is 65536 bytes a request, and a larger one ends the whole call. The rest is
// for the headers and the fixed part of the query.
const MAX_SELECTION_BYTES: usize = 60 * 1024;

#[derive(Debug, Serialize)]
pub(crate) struct Guide {
    path: String,
    bytes: u64,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct Guides {
    #[serde(rename = "guidesNotice", skip_serializing_if = "String::is_empty")]
    notice: String,
    #[serde(rename = "guides", skip_serializing_if = "Vec::is_empty")]
    files: Vec<Guide>,
}

impl Guides {
    pub(crate) fn text(&self) -> String {
        let mut text = String::new();
        for Guide { path, bytes } in &self.files {
            let bytes = crate::pulls::grouped(*bytes);
            if path.chars().any(char::is_control) {
                text.push_str(&format!("guides: {path:?} ({bytes} bytes)\n"));
            } else {
                text.push_str(&format!("guides: {path} ({bytes} bytes)\n"));
            }
        }
        if !self.notice.is_empty() {
            text.push_str(&self.notice);
            text.push('\n');
        }
        text
    }
}

enum Failure {
    NoAnswer(HttpErrorCode),
    Provider(ProviderError),
}

impl From<ProviderError> for Failure {
    fn from(error: ProviderError) -> Self {
        Self::Provider(error)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAnswer(code) => write!(f, "{code}"),
            Self::Provider(error) => write!(f, "{error}"),
        }
    }
}

type Transport<'a> = &'a mut dyn FnMut(Request) -> Result<Response, HttpError>;

#[derive(Deserialize)]
struct Pull {
    base: Commit,
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
}

#[derive(Deserialize)]
struct Data {
    repository: BTreeMap<String, Option<Object>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Object {
    byte_size: Option<u64>,
}

fn folders<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut found = BTreeSet::new();
    for path in paths {
        found.insert((0, ""));
        for (depth, (end, _)) in path.match_indices('/').enumerate() {
            found.insert((depth + 1, &path[..end]));
        }
    }
    found.into_iter().map(|(_, folder)| folder).collect()
}

fn candidates(folder: &str) -> [String; 3] {
    NAMES.map(|name| {
        if folder.is_empty() {
            name.to_owned()
        } else {
            format!("{folder}/{name}")
        }
    })
}

fn selections(folders: &[&str], base_sha: &str) -> (Vec<[String; 3]>, String) {
    let mut asked = Vec::new();
    let mut fields = String::new();
    let mut size = 0;
    for folder in folders.iter().take(MAX_FOLDERS) {
        let paths = candidates(folder);
        let field = paths
            .iter()
            .enumerate()
            .map(|(name, path)| {
                let expression = Value::from(format!("{base_sha}:{path}"));
                format!(
                    " g{}_{name}:object(expression:{expression}){{...Size}}",
                    asked.len()
                )
            })
            .collect::<String>();
        size += Value::from(field.as_str()).to_string().len();
        if size > MAX_SELECTION_BYTES {
            break;
        }
        fields.push_str(&field);
        asked.push(paths);
    }
    (asked, fields)
}

fn answered(send: Transport<'_>, request: Request) -> Result<Response, Failure> {
    let response = send(request).map_err(|error| Failure::NoAnswer(error.code))?;
    if response.status != 200 {
        return Err(crate::status_error(&response, crate::Access::Read, None).into());
    }
    Ok(response)
}

fn lookup(
    folders: &[&str],
    input: &crate::diff::Input,
    pull_uri: String,
    base: &Base,
    send: Transport<'_>,
) -> Result<Guides, Failure> {
    let request = crate::github_request(method::GET, pull_uri, ACCEPT_JSON)?;
    let base_sha = crate::decode::<Pull>(&answered(send, request)?.body)?
        .base
        .sha;
    if !crate::is_sha(&base_sha) {
        return Err(invalid_response().into());
    }

    let (asked, fields) = selections(folders, &base_sha);
    let body = json!({
        "query": format!("query Guides($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}} fragment Size on Blob{{byteSize}}"),
        "variables": {"owner": input.owner, "name": input.repo},
    });
    let uri = crate::url(&graphql::api_base(base)?, "/graphql")?;
    let request = crate::github_json_request(method::POST, uri, &body)?;
    let data = graphql::Envelope::decode(&answered(send, request)?)?.complete()?;
    let Data { repository } = serde_json::from_value(data).map_err(|error| {
        ProviderError::new(
            "invalid-response",
            format!("GitHub's answer has an unexpected shape: {error}"),
        )
    })?;

    let checked = asked.len();
    let mut files = Vec::new();
    for (folder, paths) in asked.into_iter().enumerate() {
        let mut found = Vec::new();
        for (name, path) in paths.into_iter().enumerate() {
            let object = repository
                .get(&format!("g{folder}_{name}"))
                .ok_or_else(invalid_response)?;
            if let Some(bytes) = object.as_ref().and_then(|object| object.byte_size) {
                found.push(Guide { path, bytes });
            }
        }
        if found.iter().any(|guide| guide.bytes != LINK_BYTES) {
            found.retain(|guide| guide.bytes != LINK_BYTES);
        }
        files.append(&mut found);
    }

    let mut lines = Vec::new();
    if !files.is_empty() {
        lines.push(format!(
            "guides: read them before judging the change, and follow their links that fit, with {}",
            crate::pulls::read_command("PATH", &input.owner, &input.repo, &base_sha),
        ));
    }
    if checked < folders.len() {
        lines.push(format!(
            "guides: only the {checked} folders nearest the root were checked"
        ));
    }
    Ok(Guides {
        notice: lines.join("\n"),
        files,
    })
}

pub(crate) fn find<'a>(
    paths: impl Iterator<Item = &'a str>,
    input: &crate::diff::Input,
    pull_uri: String,
    base: &Base,
    send: Transport<'_>,
) -> Guides {
    let folders = folders(paths);
    if folders.is_empty() {
        return Guides::default();
    }
    lookup(&folders, input, pull_uri, base, send).unwrap_or_else(|failure| Guides {
        notice: format!("guides: lookup failed, {failure}"),
        files: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{guide_answer, json_response};

    const PULL: &str = "https://api.github.com/repos/octo/hello/pulls/7";

    fn sha() -> String {
        "b".repeat(40)
    }

    fn input() -> crate::diff::Input {
        serde_json::from_value(json!({"owner":"octo","repo":"hello","number":7})).expect("input")
    }

    fn found(paths: &[&str], base: &Base, send: Transport<'_>) -> Guides {
        let pull_uri = crate::url(base, "/repos/octo/hello/pulls/7").expect("URL");
        find(paths.iter().copied(), &input(), pull_uri, base, send)
    }

    fn with(paths: &[&str], guides: &[(&str, u64)]) -> (Guides, Vec<Request>) {
        let mut requests = Vec::new();
        let found = found(paths, &crate::GITHUB_API, &mut |request| {
            let answer = guide_answer(&request, &sha(), guides);
            requests.push(request);
            answer
        });
        (found, requests)
    }

    fn read_line() -> String {
        format!(
            "guides: read them before judging the change, and follow their links that fit, with gh repo read-file PATH -R octo/hello --ref {}\n",
            sha()
        )
    }

    #[test]
    fn the_guides_above_each_changed_file_are_asked_for_once_at_the_base_commit_root_first() {
        let (guides, requests) = with(
            &["app/web/a.rb", "app/web/b.rb", "docs/b.md"],
            &[
                ("app/web/REVIEW.md", 71_000),
                ("AGENTS.md", 1234),
                ("app/CLAUDE.md", 56),
                ("other/AGENTS.md", 78),
            ],
        );
        assert_eq!(
            guides.text(),
            format!(
                "guides: AGENTS.md (1,234 bytes)\nguides: app/CLAUDE.md (56 bytes)\nguides: app/web/REVIEW.md (71,000 bytes)\n{}",
                read_line()
            )
        );
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].uri, PULL);
        assert_eq!(requests[1].uri, "https://api.github.com/graphql");
        let body: Value = serde_json::from_slice(&requests[1].body).expect("body");
        assert_eq!(body["variables"], json!({"owner":"octo","name":"hello"}));
        let query = body["query"].as_str().expect("query");
        assert!(!query.contains("octo") && !query.contains("hello"));
        assert_eq!(query.matches("object(").count(), 4 * NAMES.len());
    }

    #[test]
    fn no_changed_file_sends_no_lookup_and_no_guide_says_nothing() {
        let (guides, requests) = with(&[], &[]);
        assert_eq!(guides.text(), "");
        assert!(requests.is_empty());
        let (guides, requests) = with(&["a.rs"], &[]);
        assert_eq!(guides.text(), "");
        assert_eq!(requests.len(), 2);
        assert_eq!(serde_json::to_string(&guides).expect("JSON"), "{}");
    }

    #[test]
    fn a_link_to_the_guide_beside_it_is_left_out_and_a_nine_byte_guide_with_none_beside_it_is_not()
    {
        let (guides, _) = with(
            &["app/a.rb"],
            &[
                ("AGENTS.md", 300),
                ("CLAUDE.md", 9),
                ("REVIEW.md", 11),
                ("app/REVIEW.md", 9),
            ],
        );
        assert_eq!(
            guides.text(),
            format!(
                "guides: AGENTS.md (300 bytes)\nguides: REVIEW.md (11 bytes)\nguides: app/REVIEW.md (9 bytes)\n{}",
                read_line()
            )
        );
    }

    #[test]
    fn eighty_folders_are_all_checked_and_past_that_the_deepest_are_cut_with_or_without_guides() {
        let line = "guides: only the 80 folders nearest the root were checked\n";
        let deep = "a/b/c/x.rs".to_owned();
        for (wide, cut) in [(76, false), (77, true)] {
            let mut paths = vec![deep.clone()];
            paths.extend((0..wide).map(|index| format!("d{index}/x.rs")));
            let paths = paths.iter().map(String::as_str).collect::<Vec<_>>();
            for guides in [&[][..], &[("a/b/AGENTS.md", 20), ("a/b/c/AGENTS.md", 30)]] {
                let (found, requests) = with(&paths, guides);
                let body: Value = serde_json::from_slice(&requests[1].body).expect("body");
                let query = body["query"].as_str().expect("query");
                assert_eq!(query.matches("object(").count(), 80 * NAMES.len());
                let mut expected = String::new();
                if !guides.is_empty() {
                    expected.push_str("guides: a/b/AGENTS.md (20 bytes)\n");
                    if !cut {
                        expected.push_str("guides: a/b/c/AGENTS.md (30 bytes)\n");
                    }
                    expected.push_str(&read_line());
                }
                if cut {
                    expected.push_str(line);
                }
                assert_eq!(found.text(), expected);
            }
        }
    }

    #[test]
    fn long_folder_names_cut_the_lookup_to_the_documented_grant_and_the_line_counts_what_was_checked()
     {
        let paths = (0..79)
            .map(|index| format!("{}\"{index:02}/x.rs", "é".repeat(200)))
            .collect::<Vec<_>>();
        let paths = paths.iter().map(String::as_str).collect::<Vec<_>>();
        let (guides, requests) = with(&paths, &[]);
        let bytes = requests[1].body.len();
        assert!((56 * 1024..61 * 1024).contains(&bytes), "{bytes}");
        let body: Value = serde_json::from_slice(&requests[1].body).expect("body");
        let checked = body["query"]
            .as_str()
            .expect("query")
            .matches("object(")
            .count()
            / NAMES.len();
        assert!((2..79).contains(&checked), "{checked}");
        assert_eq!(
            guides.text(),
            format!("guides: only the {checked} folders nearest the root were checked\n")
        );
    }

    #[test]
    fn a_folder_name_cannot_leave_its_string_in_the_query_or_its_line_on_stderr() {
        let folder = "q\"}){byteSize}\\\nguides: x";
        let path = format!("{folder}/a.rs");
        let guide = format!("{folder}/AGENTS.md");
        let (guides, _) = with(&[&path], &[(&guide, 40)]);
        assert_eq!(
            guides.text(),
            format!(
                "guides: \"q\\\"}}){{byteSize}}\\\\\\nguides: x/AGENTS.md\" (40 bytes)\n{}",
                read_line()
            )
        );
        assert_eq!(
            serde_json::to_value(&guides).expect("JSON")["guides"],
            json!([{"path":guide,"bytes":40}])
        );
    }

    #[test]
    fn an_enterprise_base_sends_the_lookup_to_its_own_graphql_endpoint() {
        let base = Base::parse("https://ghe.example.com/api/v3").expect("base");
        let mut uris = Vec::new();
        let guides = found(&["a.rs"], &base, &mut |request| {
            uris.push(request.uri.clone());
            guide_answer(&request, &sha(), &[("AGENTS.md", 40)])
        });
        assert!(guides.text().starts_with("guides: AGENTS.md (40 bytes)\n"));
        assert_eq!(
            uris,
            [
                "https://ghe.example.com/api/v3/repos/octo/hello/pulls/7",
                "https://ghe.example.com/api/graphql"
            ]
        );
    }

    #[test]
    fn a_lookup_that_fails_at_either_request_gives_one_line_with_its_cause() {
        let pull = || json_response(200, &json!({"base":{"sha":sha()}}));
        let refused = |code| {
            Err(HttpError {
                code,
                message: "x".into(),
            })
        };
        let missing = json!({"data":{"repository":null},"errors":[{"type":"NOT_FOUND","message":"No\nrepository"}]});
        for (answers, cause) in [
            (
                vec![json_response(403, &json!({}))],
                "HTTP 403: GitHub refused this call. GitHub gave no reason.",
            ),
            (vec![refused(HttpErrorCode::Connect)], "connect"),
            (
                vec![json_response(200, &json!({"base":{"sha":"main"}}))],
                "endpoint returned an invalid resource",
            ),
            (
                vec![pull(), json_response(403, &json!({}))],
                "HTTP 403: GitHub refused this call. GitHub gave no reason.",
            ),
            (
                vec![pull(), json_response(502, &json!({}))],
                "HTTP 502: GitHub failed, not your request; running it again may work",
            ),
            (vec![pull(), refused(HttpErrorCode::Timeout)], "timeout"),
            (
                vec![pull(), json_response(200, &missing)],
                "GitHub GraphQL: NOT_FOUND: No repository",
            ),
            (
                vec![
                    pull(),
                    json_response(200, &json!({"data":{"repository":null}})),
                ],
                "GitHub's answer has an unexpected shape: invalid type: null, expected a map",
            ),
            (
                vec![
                    pull(),
                    json_response(200, &json!({"data":{"repository":{}}})),
                ],
                "endpoint returned an invalid resource",
            ),
        ] {
            let mut answers = answers.into_iter();
            let mut expected =
                [("GET", PULL), ("POST", "https://api.github.com/graphql")].into_iter();
            let guides = found(&["a.rs"], &crate::GITHUB_API, &mut |request| {
                crate::testutil::assert_standard_headers(&request);
                assert_eq!(
                    Some((request.method.as_str(), request.uri.as_str())),
                    expected.next()
                );
                answers.next().expect("no request after a failure")
            });
            assert_eq!(answers.len(), 0, "{cause}");
            assert_eq!(guides.text(), format!("guides: lookup failed, {cause}\n"));
            assert_eq!(
                serde_json::to_value(&guides).expect("JSON"),
                json!({"guidesNotice":format!("guides: lookup failed, {cause}")})
            );
        }
    }
}
