#![cfg(test)]

use dekopon_gh_provider::Gh;
use dekopon_provider_sdk::provider::{Header, Http, ImportSet, Needs, Provider, Response};
use dekopon_provider_sdk::{CommandRunOutcome, EffectKind, RiskLevel, provider};
use dekopon_provider_sdk_testkit::{Harness, HarnessError, HttpScript, Native, conformance};
use serde_json::{Value, json};

fn component() -> std::path::PathBuf {
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("DEKOPON_PROVIDER_COMPONENT must name the freshly built component")
        .into()
}

#[test]
fn manifest_keeps_read_and_write_grants_independent() {
    let manifest = provider::manifest::<Gh>().expect("closed manifest");
    assert_eq!(manifest.capabilities.len(), 51);
    assert!(
        manifest
            .capabilities
            .iter()
            .any(|cap| cap.id.as_str() == "gh.repo.list")
    );
    for removed in [
        "gh.pull-request.files",
        "gh.pull-request.reviews",
        "gh.issue-comments.read",
    ] {
        assert!(
            !manifest
                .capabilities
                .iter()
                .any(|cap| cap.id.as_str() == removed)
        );
    }
    for cap in &manifest.capabilities {
        assert_eq!(cap.input_schema["additionalProperties"], false);
        assert!(cap.id.as_str().starts_with("gh."));
    }
    let writes = [
        "gh.content.write",
        "gh.branch.create",
        "gh.commit.create",
        "gh.pull-request.create",
        "gh.run.cancel",
        "gh.run.force-cancel",
        "gh.run.rerun",
        "gh.run.delete",
        "gh.workflow.run",
        "gh.workflow.enable",
        "gh.workflow.disable",
        "gh.cache.delete",
        "gh.pull-request.label-add",
        "gh.pull-request.label-remove",
        "gh.pull-request.approve",
        "gh.pull-request.comment",
        "gh.pull-request.request-changes",
        "gh.pull-request.merge",
        "gh.graphql.execute",
        "gh.issue.create",
        "gh.issue.comment",
        "gh.issue.comment-edit",
        "gh.issue.comment-delete",
        "gh.issue.comment-edit-or-create",
    ];
    let actual: std::collections::BTreeSet<_> = manifest
        .capabilities
        .iter()
        .filter(|c| c.effect == EffectKind::ExternalWrite)
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(actual, writes.into_iter().collect());
    let graphql = manifest
        .capabilities
        .iter()
        .find(|c| c.id.as_str() == "gh.graphql.execute")
        .unwrap();
    assert_eq!(graphql.risk, RiskLevel::High);
    assert!(graphql.description.contains("mutations"));
    assert!(
        !manifest
            .capabilities
            .iter()
            .any(|c| c.id.as_str() == "gh.graphql.read")
    );
    let merge = manifest
        .capabilities
        .iter()
        .find(|c| c.id.as_str() == "gh.pull-request.merge")
        .expect("merge capability");
    assert!(
        merge.input_schema["required"]
            .as_array()
            .expect("required fields")
            .contains(&json!("mergeMethod"))
    );
    assert!(
        merge.input_schema["properties"]["mergeMethod"]
            .get("default")
            .is_none()
    );
    assert_eq!(
        manifest
            .capabilities
            .iter()
            .filter(|c| c.risk == RiskLevel::High)
            .count(),
        7
    );
    assert!((<Http as Needs>::IMPORTS).contains(ImportSet::HTTP));
    assert_eq!(<Gh as Provider>::COMMAND_WORDS, &["gh"]);
    for capability in &manifest.capabilities {
        let marker = capability.input_schema["properties"].get("_stdinBody");
        if [
            "gh.content.write",
            "gh.pull-request.create",
            "gh.issue.create",
            "gh.issue.comment",
            "gh.issue.comment-edit",
            "gh.issue.comment-edit-or-create",
            "gh.pull-request.merge",
            "gh.pull-request.approve",
            "gh.pull-request.comment",
            "gh.pull-request.request-changes",
        ]
        .contains(&capability.id.as_str())
        {
            assert_eq!(marker.expect("piped body marker")["const"], true);
        } else {
            assert!(marker.is_none(), "{} cannot read piped body", capability.id);
        }
    }
}

#[test]
fn component_one_get_allows_a_read_but_no_write_reaches_http() {
    let pull = json!({"number":7,"title":"Review","state":"open","draft":false,"merged":false,"user":{"login":"octo"},"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","html_url":"https://github.com/octo/hello/pull/7","head":{"ref":"feature","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)}});
    let response = Response {
        status: 200,
        headers: vec![],
        body: pull.to_string().into_bytes(),
    };
    let read = scripted_component_get(
        response.clone(),
        "gh.pull-request.read",
        json!({"owner":"octo","repo":"hello","number":7}),
        "/repos/octo/hello/pulls/7",
    )
    .expect("GET read with GET-only constraint");
    assert_eq!(read.status, 0, "{}", read.stderr);
    for (id, input) in [
        (
            "gh.pull-request.approve",
            json!({"owner":"octo","repo":"hello","number":7}),
        ),
        (
            "gh.pull-request.comment",
            json!({"owner":"octo","repo":"hello","number":7,"body":"review"}),
        ),
        (
            "gh.pull-request.request-changes",
            json!({"owner":"octo","repo":"hello","number":7,"body":"review"}),
        ),
        (
            "gh.pull-request.merge",
            json!({"owner":"octo","repo":"hello","number":7,"mergeMethod":"merge"}),
        ),
        (
            "gh.issue.comment",
            json!({"owner":"octo","repo":"hello","number":7,"body":"comment"}),
        ),
    ] {
        let harness = Harness::<Gh>::get(component()).http(HttpScript::new(
            "localhost",
            "GET",
            response.clone(),
        ));
        let base = format!("{}/gh", harness.origin().expect("script origin"));
        let authority = base
            .strip_prefix("https://")
            .and_then(|value| value.strip_suffix("/gh"))
            .expect("HTTPS script authority");
        let result = harness.settings(json!({"baseUrl": base})).call(id, input);
        match result {
            Err(HarnessError::Invocation(failure)) => {
                let expected_reads = usize::from(!matches!(
                    id,
                    "gh.issue.comment" | "gh.pull-request.approve"
                ));
                assert_eq!(failure.http_calls.len(), expected_reads, "{id}");
                for call in &failure.http_calls {
                    assert_eq!(call.method, "GET", "{id} wrote through a GET-only fixture");
                    assert_eq!(call.status, Some(200), "{id} pre-read failed");
                    assert_eq!(call.authority, authority, "{id} pre-read authority");
                }
            }
            other => panic!("{id} wrote with one GET-only request: {other:?}"),
        }
    }
}

#[test]
fn native_rest_pr_write_pre_reads_use_the_scoped_uri_without_guest_authorization() {
    let pull = json!({"number":7,"title":"Review","state":"open","draft":false,"merged":false,"user":{"login":"octo"},"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","head":{"ref":"feature","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)}});
    for (id, input) in [
        (
            "gh.pull-request.comment",
            json!({"owner":"octo","repo":"hello","number":7,"body":"review"}),
        ),
        (
            "gh.pull-request.request-changes",
            json!({"owner":"octo","repo":"hello","number":7,"body":"review"}),
        ),
        (
            "gh.pull-request.merge",
            json!({"owner":"octo","repo":"hello","number":7,"mergeMethod":"merge"}),
        ),
    ] {
        let native = Native::<Gh>::new()
            .settings(json!({"baseUrl":"https://api.github.com/gh"}))
            .http(HttpScript::new(
                "api.github.com",
                "GET",
                Response {
                    status: 200,
                    headers: vec![],
                    body: pull.to_string().into_bytes(),
                },
            ));
        let _output = native.call(id, &input.to_string());
        let requests = native.requests();
        assert_eq!(requests.len(), 2, "{id} must pre-read before submission");
        let read = &requests[0];
        assert_eq!(read.method, "GET", "{id}");
        assert_eq!(
            read.uri, "https://api.github.com/gh/repos/octo/hello/pulls/7",
            "{id}"
        );
        assert!(
            !read
                .headers
                .iter()
                .any(|header| header.name.eq_ignore_ascii_case("authorization")),
            "{id} guest sent authorization"
        );
    }
}

#[test]
fn native_removed_ids_cannot_run_without_http() {
    for removed in [
        "gh.pull-request.files",
        "gh.pull-request.reviews",
        "gh.issue-comments.read",
    ] {
        let native = Native::<Gh>::new();
        let result = native.call(
            removed,
            &json!({"owner":"octo","repo":"hello","number":7}).to_string(),
        );
        assert_ne!(result.status, 0, "{removed}");
        assert!(native.requests().is_empty(), "{removed}");
    }
}

#[test]
fn retained_reads_succeed_only_with_their_own_http_grant() -> Result<(), Box<dyn std::error::Error>>
{
    let cases: &[(&[&str], &str, &str, Value, &str)] = &[
        (
            &["api", "user"],
            "gh.user-self.read",
            "/user",
            json!({"login":"credential-owner","id":42,"type":"User"}),
            "login",
        ),
        (
            &["api", "users/octo"],
            "gh.user.read",
            "/users/octo",
            json!({"login":"octo","type":"User","public_repos":1,"followers":2,"created_at":"2026-01-01T00:00:00Z"}),
            "login",
        ),
        (
            &["api", "repos/octo/hello/branches/main"],
            "gh.branch.read",
            "/repos/octo/hello/branches/main",
            json!({"name":"main","commit":{"sha":"a".repeat(40)},"protected":false}),
            "commit",
        ),
        (
            &["api", "repos/octo/hello/commits/main"],
            "gh.commit.read",
            "/repos/octo/hello/commits/main",
            json!({"sha":"c".repeat(40),"commit":{"message":"ship","author":{"name":"Octo","date":"2026-01-01T00:00:00Z"}},"author":{"login":"octo"},"stats":{"additions":1,"deletions":0,"total":1},"files":[]}),
            "sha",
        ),
        (
            &["repo", "read-file", "README.md", "-R", "octo/hello"],
            "gh.content.read",
            "/repos/octo/hello/contents/README.md",
            json!({"type":"file","path":"README.md","sha":"abc","size":3,"encoding":"base64","content":"eWVz"}),
            "content",
        ),
    ];
    for (argv, id, path, body, field) in cases {
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<Gh>(
            &argv
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>(),
            false,
        )
        else {
            panic!("{argv:?} must propose")
        };
        assert_eq!(capability.as_str(), *id, "{argv:?}");
        match Harness::<Gh>::get(component()).call(id, input.clone()) {
            Err(HarnessError::Invocation(failure)) => {
                assert!(failure.http_calls.is_empty(), "{id} denial sent HTTP");
            }
            other => panic!("{id} without HTTP authority: {other:?}"),
        }
        let output = scripted_component_get(
            Response {
                status: 200,
                headers: vec![],
                body: body.to_string().into_bytes(),
            },
            id,
            input,
            path,
        )?;
        assert_eq!(output.status, 0, "{id}: {}", output.stderr);
        if *id == "gh.content.read" {
            assert_eq!(output.stdout, b"yes");
        } else {
            let value: Value = serde_json::from_slice(&output.stdout)?;
            assert!(!value[*field].is_null(), "{id} was not executed");
            assert_eq!(
                value, *body,
                "{id} must return the bounded upstream API shape"
            );
        }
    }
    Ok(())
}

#[test]
fn a_branch_list_is_one_get_that_prints_githubs_rows_and_names_the_next_page_only_when_there_is_one()
-> Result<(), Box<dyn std::error::Error>> {
    let next = r#"<https://api.github.com/repositories/1/branches?page=2>; rel="next", <https://api.github.com/repositories/1/branches?page=3>; rel="last""#;
    let last = r#"<https://api.github.com/repositories/1/branches?page=1>; rel="prev", <https://api.github.com/repositories/1/branches?page=1>; rel="first""#;
    for (route, path, link, stderr) in [
        (
            "repos/octo/hello/branches",
            "/repos/octo/hello/branches",
            Some(next),
            "there are more branches; next page: gh api 'repos/octo/hello/branches?page=2'\n",
        ),
        (
            "repos/octo/hello/branches?per_page=100&page=2",
            "/repos/octo/hello/branches?page=2&per_page=100",
            Some(next),
            "there are more branches; next page: gh api 'repos/octo/hello/branches?page=3&per_page=100'\n",
        ),
        (
            "repos/octo/hello/branches?page=2",
            "/repos/octo/hello/branches?page=2",
            Some(last),
            "",
        ),
        (
            "repos/octo/hello/branches",
            "/repos/octo/hello/branches",
            None,
            "",
        ),
    ] {
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<Gh>(&["api".to_owned(), route.to_owned()], false)
        else {
            panic!("{route} must propose")
        };
        let rows = json!([
            {"name":"main","commit":{"sha":"a".repeat(40),"url":"https://api.github.com/a"},"protected":true,"protection":{"enabled":true},"protection_url":"https://api.github.com/p"},
            {"name":"release/1.2","commit":{"sha":"b".repeat(40),"url":"https://api.github.com/b"},"protected":false},
        ]);
        let output = scripted_component_get(
            Response {
                status: 200,
                headers: link
                    .map(|link| Header::text("link", link).expect("link header"))
                    .into_iter()
                    .collect(),
                body: rows.to_string().into_bytes(),
            },
            capability.as_str(),
            input,
            path,
        )?;
        assert_eq!(output.status, 0, "{route}: {}", output.stderr);
        assert_eq!(output.stderr, stderr, "{route}");
        assert_eq!(
            String::from_utf8(output.stdout)?,
            format!(
                "[{{\"name\":\"main\",\"commit\":{{\"sha\":\"{}\"}},\"protected\":true}},{{\"name\":\"release/1.2\",\"commit\":{{\"sha\":\"{}\"}},\"protected\":false}}]\n",
                "a".repeat(40),
                "b".repeat(40)
            ),
            "{route}"
        );
    }
    Ok(())
}

#[test]
fn component_search_grants_are_independent_and_url_is_the_web_page_or_null()
-> Result<(), Box<dyn std::error::Error>> {
    for (verb, id, scope, path) in [
        (
            "prs",
            "gh.search.prs",
            &["-R", "octo/hello"][..],
            "/search/issues?q=repo%3Aocto%2Fhello%20fix%20is%3Apr&page=1&per_page=30",
        ),
        (
            "issues",
            "gh.search.issues",
            &["-R", "octo/hello"][..],
            "/search/issues?q=repo%3Aocto%2Fhello%20fix%20is%3Aissue&page=1&per_page=30",
        ),
        (
            "repos",
            "gh.search.repos",
            &["--owner", "octo"][..],
            "/search/repositories?q=user%3Aocto%20fix&page=1&per_page=30",
        ),
        (
            "code",
            "gh.search.code",
            &["-R", "octo/hello"][..],
            "/search/code?q=repo%3Aocto%2Fhello%20fix&page=1&per_page=30",
        ),
        (
            "commits",
            "gh.search.commits",
            &["-R", "octo/hello"][..],
            "/search/commits?q=repo%3Aocto%2Fhello%20fix&page=1&per_page=30",
        ),
    ] {
        let mut words = vec!["search", verb, "fix"];
        words.extend_from_slice(scope);
        words.extend_from_slice(&["--json", "url"]);
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<Gh>(
            &words.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            false,
        )
        else {
            panic!("search must propose")
        };
        assert_eq!(capability.as_str(), id);
        match Harness::<Gh>::get(component()).call(id, input.clone()) {
            Err(HarnessError::Invocation(failure)) => assert!(failure.http_calls.is_empty()),
            other => panic!("search grant must be independent: {other:?}"),
        }
        let item = match verb {
            "prs" | "issues" => {
                json!({"repository_url":"https://api.github.com/repos/octo/hello","number":1,"url":"https://api.invalid/result","html_url":"https://web.invalid/result"})
            }
            "repos" => {
                json!({"full_name":"octo/hello","url":"https://api.invalid/result","html_url":"https://web.invalid/result"})
            }
            "code" => {
                json!({"repository":{"full_name":"octo/hello"},"path":"src/main.rs","sha":"abc","url":"https://api.invalid/result","html_url":"https://web.invalid/result"})
            }
            "commits" => {
                json!({"sha":"abc","repository":{"full_name":"octo/hello"},"url":"https://api.invalid/result","html_url":"https://web.invalid/result"})
            }
            _ => unreachable!(),
        };
        let mut without_page = item.clone();
        without_page["number"] = json!(2);
        without_page["sha"] = json!("def");
        without_page["full_name"] = json!("octo/other");
        without_page.as_object_mut().unwrap().remove("html_url");
        let output = scripted_component_get(
            Response {
                status: 200,
                headers: vec![],
                body:
                    json!({"total_count":2,"incomplete_results":false,"items":[item, without_page]})
                        .to_string()
                        .into_bytes(),
            },
            id,
            input,
            path,
        )?;
        assert_eq!(output.status, 0, "{}", output.stderr);
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout)?,
            json!([{"url":"https://web.invalid/result"},{"url":null}])
        );
    }
    Ok(())
}

fn search_repository() -> Value {
    json!({
        "id":89, "node_id":"R_mock", "name":"pebble", "full_name":"moss/pebble",
        "fork":true, "private":false, "description":"Stone tools",
        "url":"https://api.invalid/repos/moss/pebble", "html_url":"https://web.invalid/moss/pebble",
        "owner":{
            "id":37, "node_id":"O_mock", "login":"moss", "type":"Organization",
            "url":"https://api.invalid/users/moss", "html_url":"https://web.invalid/moss",
            "avatar_url":"ignored", "events_url":"ignored"
        },
        "commits_url":"ignored", "issues_url":"ignored", "git_url":"ignored",
        "forks_url":"ignored", "contents_url":"ignored", "keys_url":"ignored", "tags_url":"ignored"
    })
}

fn component_search(
    verb: &str,
    items: &[Value],
    flags: &[&str],
) -> Result<String, Box<dyn std::error::Error>> {
    let mut words = vec!["search", verb, "fix", "-R", "moss/pebble"];
    words.extend_from_slice(flags);
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(
        &words.into_iter().map(str::to_owned).collect::<Vec<_>>(),
        false,
    )
    else {
        panic!("search must propose")
    };
    assert_eq!(capability.as_str(), format!("gh.search.{verb}"));
    let output = scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body: serde_json::to_vec(
                &json!({"total_count":items.len(),"incomplete_results":false,"items":items}),
            )?,
        },
        capability.as_str(),
        input,
        &format!("/search/{verb}?q=repo%3Amoss%2Fpebble%20fix&page=1&per_page=30"),
    )?;
    assert_eq!(output.status, 0, "{}", output.stderr);
    let text = String::from_utf8(output.stdout)?;
    assert!(!text.contains("_url"), "{text}");
    Ok(text)
}

#[test]
fn component_code_search_prints_only_matching_lines_and_exports_gh_fields()
-> Result<(), Box<dyn std::error::Error>> {
    let first = "before\n  fix(1); fix(2);  \nother\n\tfix(3);\nafter";
    let items = [
        json!({"path":"src/one.rs","sha":"abc","repository":search_repository(),"text_matches":[{
            "object_type":"FileContent","object_url":"ignored","property":"content","fragment":first,
            "matches":[{"indices":[9,12],"text":"fix","other":"ignored"},
                       {"indices":[17,20],"text":"fix"},{"indices":[34,37],"text":"fix"}]
        }]}),
        json!({"path":"src/two.rs","sha":"def","repository":search_repository(),"text_matches":[
            {"object_type":"FileContent","property":"content","fragment":"fix();\r\nnext",
             "matches":[{"indices":[0,3],"text":"fix"}]},
            {"object_type":"FileContent","property":"content","fragment":"context\n  fix(4);",
             "matches":[{"indices":[10,13],"text":"fix"}]}
        ]}),
    ];
    assert_eq!(
        component_search("code", &items, &[])?,
        "moss/pebble:src/one.rs: fix(1); fix(2);\nmoss/pebble:src/one.rs: fix(3);\n\
         moss/pebble:src/two.rs: fix();\nmoss/pebble:src/two.rs: fix(4);\n"
    );
    let repository = json!({"id":"R_mock","isFork":true,"isPrivate":false,
        "nameWithOwner":"moss/pebble","url":"https://web.invalid/moss/pebble"});
    let output = component_search("code", &items, &["--json", "path,repository,textMatches"])?;
    assert_eq!(
        serde_json::from_str::<Value>(&output)?,
        json!([
            {"path":"src/one.rs","repository":repository,"textMatches":[{
                "fragment":first,"type":"FileContent","property":"content",
                "matches":[{"indices":[9,12],"text":"fix"},{"indices":[17,20],"text":"fix"},
                           {"indices":[34,37],"text":"fix"}]
            }]},
            {"path":"src/two.rs","repository":repository,"textMatches":[
                {"fragment":"fix();\r\nnext","type":"FileContent","property":"content",
                 "matches":[{"indices":[0,3],"text":"fix"}]},
                {"fragment":"context\n  fix(4);","type":"FileContent","property":"content",
                 "matches":[{"indices":[10,13],"text":"fix"}]}
            ]}
        ])
    );
    Ok(())
}

#[test]
fn component_code_search_keeps_paths_without_matching_text()
-> Result<(), Box<dyn std::error::Error>> {
    let items = [json!({"path":"src/file.rs","sha":"abc","repository":search_repository()})];
    assert_eq!(
        component_search("code", &items, &[])?,
        "moss/pebble:src/file.rs\n"
    );
    let output = component_search("code", &items, &["--json", "textMatches"])?;
    assert_eq!(
        serde_json::from_str::<Value>(&output)?,
        json!([{"textMatches":[]}])
    );
    Ok(())
}

#[test]
fn component_commit_search_prints_the_repository_name_and_exports_gh_fields()
-> Result<(), Box<dyn std::error::Error>> {
    let items = [
        json!({"sha":"abcd01234","commit":{"message":"fix it\n\ndetails","tree_url":"ignored"},
        "repository":search_repository()}),
    ];
    assert_eq!(
        component_search("commits", &items, &[])?,
        "abcd01234\tfix it details\tmoss/pebble\n"
    );
    let output = component_search("commits", &items, &["--json", "repository"])?;
    assert_eq!(
        serde_json::from_str::<Value>(&output)?,
        json!([{"repository":{
            "id":"R_mock","fullName":"moss/pebble","name":"pebble","description":"Stone tools",
            "isFork":true,"isPrivate":false,"url":"https://web.invalid/moss/pebble",
            "owner":{"id":"O_mock","is_bot":false,"login":"moss","type":"Organization",
                     "url":"https://web.invalid/moss"}
        }}])
    );
    Ok(())
}

#[test]
fn component_owner_scope_and_login_only_assignees_are_projected()
-> Result<(), Box<dyn std::error::Error>> {
    for owner in ["octo", "dekopon-agents"] {
        let words = [
            "search",
            "issues",
            "fix",
            "--owner",
            owner,
            "--json",
            "assignees",
        ];
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<Gh>(&words.map(str::to_owned), false)
        else {
            panic!("owner-scoped issues propose")
        };
        assert_eq!(capability.as_str(), "gh.search.issues");
        match Harness::<Gh>::get(component()).call(capability.as_str(), input.clone()) {
            Err(HarnessError::Invocation(failure)) => assert!(failure.http_calls.is_empty()),
            other => panic!("ungranted search must refuse before HTTP: {other:?}"),
        }
        let output = scripted_component_get(
            Response {
                status: 200,
                headers: vec![],
                body: json!({
                    "total_count":1,"incomplete_results":false,"items":[{
                        "repository_url":"https://api.github.com/repos/octo/hello","number":1,
                        "assignees":[{"login":"alice","id":55,"email":"private@example.invalid"}]
                    }]
                })
                .to_string()
                .into_bytes(),
            },
            capability.as_str(),
            input,
            &format!("/search/issues?q=user%3A{owner}%20fix%20is%3Aissue&page=1&per_page=30"),
        )?;
        assert_eq!(output.status, 0, "{}", output.stderr);
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout)?,
            json!([{"assignees":[{"login":"alice"}]}])
        );
    }
    Ok(())
}

#[test]
fn component_incomplete_search_keeps_hits_and_distinguishes_an_unindexed_repository()
-> Result<(), Box<dyn std::error::Error>> {
    let row = json!({"repository":{"full_name":"octo/hello"},"path":"src/main.rs","sha":"abc"});
    for (capability, input, path, items) in [
        (
            "gh.search.code",
            json!({"owner":"octo","repo":"hello","query":"fix","_cliLimit":30,"_cliOutput":"sha"}),
            "/search/code?q=repo%3Aocto%2Fhello%20fix&page=1&per_page=30",
            json!([row]),
        ),
        (
            "gh.search.code",
            json!({"owner":"octo","query":"fix","_cliLimit":30,"_cliOutput":"sha"}),
            "/search/code?q=user%3Aocto%20fix&page=1&per_page=30",
            json!([]),
        ),
        (
            "gh.search.issues",
            json!({"owner":"octo","repo":"hello","query":"fix","_cliLimit":30,"_cliOutput":"number"}),
            "/search/issues?q=repo%3Aocto%2Fhello%20fix%20is%3Aissue&page=1&per_page=30",
            json!([]),
        ),
    ] {
        let total = items.as_array().map_or(0, Vec::len);
        let output = scripted_component_get(
            Response {
                status: 200,
                headers: vec![],
                body: json!({"total_count":total,"incomplete_results":true,"items":items})
                    .to_string()
                    .into_bytes(),
            },
            capability,
            input,
            path,
        )?;
        assert_eq!(output.status, 3, "{path}");
        assert_eq!(
            output.stderr, "GitHub's search stopped early; there may be more matches\n",
            "{path}"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout)?,
            if total == 0 {
                json!([])
            } else {
                json!([{"sha":"abc"}])
            }
        );
    }
    Ok(())
}

#[test]
fn component_repo_list_requires_its_own_grant_and_renders_a_short_array()
-> Result<(), Box<dyn std::error::Error>> {
    let words = [
        "repo",
        "list",
        "octo",
        "-L",
        "100",
        "--json",
        "owner,nameWithOwner",
    ];
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words.map(str::to_owned), false)
    else {
        panic!("repo list proposes")
    };
    assert_eq!(capability.as_str(), "gh.repo.list");
    assert_eq!(input["_cliLimit"], 100);
    match Harness::<Gh>::get(component()).call("gh.repo.list", input.clone()) {
        Err(HarnessError::Invocation(failure)) => assert!(failure.http_calls.is_empty()),
        other => panic!("repo list without its grant must be denied: {other:?}"),
    }
    let result = scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body: json!([{"id":10,"name":"hello","full_name":"octo/hello","owner":{"login":"octo"},
            "private":false,"default_branch":"main","fork":false,
            "updated_at":"2026-01-01T00:00:00Z"}])
            .to_string()
            .into_bytes(),
        },
        "gh.repo.list",
        input,
        "/users/octo/repos?type=owner&page=1&per_page=100",
    )?;
    assert_eq!(result.stderr, "public repositories only\n");
    assert_eq!(result.status, 0, "{}", result.stderr);
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout)?,
        json!([{"owner":{"login":"octo"},"nameWithOwner":"octo/hello"}])
    );
    Ok(())
}

#[test]
fn component_list_exhausts_without_next_even_with_rewritten_last_link()
-> Result<(), Box<dyn std::error::Error>> {
    let words = ["issue", "list", "-R", "octo/hello", "--json", "number"];
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words.map(str::to_owned), false)
    else {
        panic!("issue list proposes")
    };
    let result = scripted_component_get(
        Response {
            status: 200,
            headers: vec![Header::text(
                "link",
                "<https://api.github.com/repositories/999/issues?page=1>; rel=\"last\"",
            )?],
            body: json!([{"id":1,"number":1,"title":"Fix","state":"open",
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"}])
            .to_string()
            .into_bytes(),
        },
        capability.as_str(),
        input,
        "/repos/octo/hello/issues?state=open&page=1&per_page=100",
    )?;
    assert_eq!(result.status, 0, "{}", result.stderr);
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout)?,
        json!([{"number":1}])
    );
    Ok(())
}

#[test]
fn component_issue_list_exhausts_one_page_short_of_its_limit()
-> Result<(), Box<dyn std::error::Error>> {
    let words = [
        "issue",
        "list",
        "-R",
        "octo/hello",
        "-L",
        "100",
        "--json",
        "number",
    ];
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words.map(str::to_owned), false)
    else {
        panic!("issue list proposes")
    };
    let issue = |number: u64, pull: bool| {
        let mut row = json!({"id":number,"number":number,"title":"Fix","state":"open",
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"});
        if pull {
            row["pull_request"] = json!({"url":"https://api.github.com/pulls/2"});
        }
        row
    };
    let result = scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body: json!([issue(1, false), issue(2, true)])
                .to_string()
                .into_bytes(),
        },
        capability.as_str(),
        input,
        "/repos/octo/hello/issues?state=open&page=1&per_page=100",
    )?;
    assert_eq!(result.status, 0, "{}", result.stderr);
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout)?,
        json!([{"number":1}])
    );
    Ok(())
}

#[test]
fn component_repo_and_content_render_selected_json_and_default_text()
-> Result<(), Box<dyn std::error::Error>> {
    let cases: &[(&[&str], &str, &str, Value, &str)] = &[
        (
            &[
                "repo",
                "view",
                "octo/hello",
                "--json",
                "owner,description,defaultBranchRef,url",
            ],
            "gh.repo.read",
            "/repos/octo/hello",
            json!({"name":"hello","owner":{"login":"octo"},"private":false,"default_branch":"main","fork":false,"updated_at":"2026-01-01T00:00:00Z"}),
            "json",
        ),
        (
            &["repo", "view", "octo/hello"],
            "gh.repo.read",
            "/repos/octo/hello",
            json!({"name":"hello","owner":{"login":"octo"},"private":false,"default_branch":"main","fork":false,"updated_at":"2026-01-01T00:00:00Z"}),
            "text",
        ),
        (
            &[
                "repo",
                "read-file",
                "README.md",
                "-R",
                "octo/hello",
                "--json",
                "gitSHA,content,htmlUrl",
            ],
            "gh.content.read",
            "/repos/octo/hello/contents/README.md",
            json!({"type":"file","path":"README.md","sha":"abc","size":3,"encoding":"base64","content":"eWVz"}),
            "file-json",
        ),
        (
            &[
                "repo",
                "read-dir",
                "-R",
                "octo/hello",
                "--json",
                "name,gitSHA,path",
            ],
            "gh.content.read",
            "/repos/octo/hello/contents/",
            json!([{"name":"README.md","type":"file","sha":"abc","size":3}]),
            "dir-json",
        ),
        (
            &["repo", "read-dir", "-R", "octo/hello"],
            "gh.content.read",
            "/repos/octo/hello/contents/",
            json!([{"name":"README.md","type":"file","sha":"abc","size":3}]),
            "dir-text",
        ),
    ];
    for (words, id, path, body, shape) in cases {
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<Gh>(
            &words.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
            false,
        )
        else {
            panic!("must propose {words:?}")
        };
        assert_eq!(capability.as_str(), *id);
        let output = scripted_component_get(
            Response {
                status: 200,
                headers: vec![],
                body: body.to_string().into_bytes(),
            },
            id,
            input,
            path,
        )?;
        assert_eq!(output.status, 0, "{}", output.stderr);
        match *shape {
            "json" => assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout)?,
                json!({"owner":{"login":"octo"},"description":null,"defaultBranchRef":{"name":"main"},"url":null})
            ),
            "text" => assert_eq!(output.stdout, b"octo/hello\t\n"),
            "file-json" => assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout)?,
                json!({"gitSHA":"abc","content":"yes","htmlUrl":null})
            ),
            "dir-json" => assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout)?,
                json!([{"name":"README.md","gitSHA":"abc","path":"README.md"}])
            ),
            "dir-text" => assert_eq!(output.stdout, b"README.md\tfile\t3\n"),
            _ => unreachable!(),
        }
    }
    Ok(())
}

#[test]
fn component_repo_reads_use_the_plain_path_for_policy_http_and_output()
-> Result<(), Box<dyn std::error::Error>> {
    let listing = json!([{"name":"lib.rs","type":"file","sha":"abc","size":3}]);
    let file = json!({"type":"file","path":"README.md","sha":"abc","size":3,"encoding":"base64","content":"eWVz"});
    let root = &["", ".", "./", "/"][..];
    let src = &["src", "./src", "/src", "src/", "./src/"];
    let readme = &["README.md", "./README.md", "/README.md"];
    let row = "lib.rs\tfile\t3\n";
    for (verb, path, spellings, body, text, paths) in [
        (
            "read-dir",
            "",
            root,
            &listing,
            row,
            r#"[{"path":"lib.rs"}]"#,
        ),
        (
            "read-dir",
            "src",
            src,
            &listing,
            row,
            r#"[{"path":"src/lib.rs"}]"#,
        ),
        (
            "read-file",
            "README.md",
            readme,
            &file,
            "yes",
            r#"{"path":"README.md"}"#,
        ),
    ] {
        let json = format!("{paths}\n");
        for &spelling in spellings {
            let mut words = vec!["repo", verb, "-R", "octo/hello"];
            if !spelling.is_empty() {
                words.push(spelling);
            }
            for (flags, query, expected) in [
                (&[][..], "", text),
                (
                    &["--json", "path", "--ref", "main"],
                    "?ref=main",
                    json.as_str(),
                ),
            ] {
                let argv = words
                    .iter()
                    .chain(flags)
                    .map(|s| (*s).to_owned())
                    .collect::<Vec<_>>();
                let CommandRunOutcome::Proposed {
                    capability, input, ..
                } = provider::command::<Gh>(&argv, false)
                else {
                    panic!("must propose {argv:?}")
                };
                assert_eq!(capability.as_str(), "gh.content.read");
                assert_eq!(input["path"], path, "{argv:?}");
                let output = scripted_component_get(
                    Response {
                        status: 200,
                        headers: vec![],
                        body: body.to_string().into_bytes(),
                    },
                    capability.as_str(),
                    input,
                    &format!("/repos/octo/hello/contents/{path}{query}"),
                )?;
                assert_eq!(output.status, 0, "{}", output.stderr);
                assert!(output.stderr.is_empty());
                assert_eq!(output.stdout, expected.as_bytes(), "{argv:?}");
            }
        }
    }
    Ok(())
}

#[test]
fn component_small_binary_read_file_keeps_decodable_base64()
-> Result<(), Box<dyn std::error::Error>> {
    let words = [
        "repo",
        "read-file",
        "logo.bin",
        "-R",
        "octo/hello",
        "--json",
        "encoding,content",
    ];
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words.map(str::to_owned), false)
    else {
        panic!("read-file must propose")
    };
    assert_eq!(capability.as_str(), "gh.content.read");
    let output = scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body: json!({
                "type":"file","path":"logo.bin","sha":"abc","size":3,
                "encoding":"base64","content":"/wD+"
            })
            .to_string()
            .into_bytes(),
        },
        capability.as_str(),
        input,
        "/repos/octo/hello/contents/logo.bin",
    )?;
    assert_eq!(output.status, 0, "{}", output.stderr);
    let value: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(value, json!({"encoding":"base64","content":"/wD+"}));
    assert_eq!(output.stderr, "this file is binary; printed as base64\n");
    Ok(())
}

#[test]
fn component_list_json_is_an_array_with_nested_logins_and_nulls()
-> Result<(), Box<dyn std::error::Error>> {
    let words = [
        "pr",
        "list",
        "-R",
        "octo/hello",
        "--json",
        "author,number,closedAt",
    ];
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words.map(str::to_owned), false)
    else {
        panic!("list must propose")
    };
    assert_eq!(capability.as_str(), "gh.pull-request.list");
    let sha = "a".repeat(40);
    let body = json!([{"number":7,"title":"Ship","state":"open","user":{"login":"octo"},"head":{"ref":"feature","sha":sha},"base":{"ref":"main","sha":"b".repeat(40)},"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"}]).to_string().into_bytes();
    let output = scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body: body.clone(),
        },
        capability.as_str(),
        input,
        "/repos/octo/hello/pulls?state=open&page=1&per_page=30",
    )?;
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout)?,
        json!([{"author":{"login":"octo","is_bot":false,"id":null,"name":""},"number":7,"closedAt":null}])
    );
    let words = ["pr", "list", "-R", "octo/hello"];
    let CommandRunOutcome::Proposed { input, .. } =
        provider::command::<Gh>(&words.map(str::to_owned), false)
    else {
        panic!("text list must propose")
    };
    let text = scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body,
        },
        capability.as_str(),
        input,
        "/repos/octo/hello/pulls?state=open&page=1&per_page=30",
    )?;
    assert_eq!(text.status, 0, "{}", text.stderr);
    assert_eq!(text.stdout, b"7\tShip\tfeature\t2026-01-01T00:00:00Z\n");
    Ok(())
}

#[test]
fn component_pr_and_issue_fields_render_command_shapes() -> Result<(), Box<dyn std::error::Error>> {
    let sha = "a".repeat(40);
    let pr = json!({"number":7,"title":"Ship","state":"open","body":null,"draft":true,"user":{"login":"octo"},"assignees":[{"login":"dev"}],"labels":[{"name":"ready"}],"head":{"ref":"topic","sha":sha},"base":{"ref":"main","sha":"b".repeat(40)},"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","closed_at":null,"merged_at":null,"html_url":"https://web.example/octo/hello/pull/7"});
    let issue = json!({"number":9,"title":"Fix","state":"closed","body":"details","user":{"login":"octo"},"assignees":[{"login":"dev"}],"labels":[{"name":"bug"}],"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","closed_at":"2026-01-02T00:00:00Z","html_url":"https://web.example/octo/hello/issues/9"});
    let mut merged = pr.clone();
    merged["draft"] = json!(false);
    merged["state"] = json!("closed");
    merged["merged"] = json!(true);
    merged["body"] = json!("Ready");
    let cases: &[(&[&str], &str, &str, Value, Value)] = &[
        (
            &[
                "pr",
                "list",
                "-R",
                "octo/hello",
                "--json",
                "assignees,author,baseRefOid,body,closedAt,headRefName,isDraft,labels,state,url",
            ],
            "gh.pull-request.list",
            "/repos/octo/hello/pulls?state=open&page=1&per_page=30",
            json!([pr]),
            json!([{"assignees":[{"login":"dev"}],"author":{"login":"octo","is_bot":false,"id":null,"name":""},"baseRefOid":"b".repeat(40),"body":null,"closedAt":null,"headRefName":"topic","isDraft":true,"labels":[{"name":"ready"}],"state":"OPEN","url":"https://web.example/octo/hello/pull/7"}]),
        ),
        (
            &[
                "issue",
                "view",
                "9",
                "-R",
                "octo/hello",
                "--json",
                "assignees,author,body,closedAt,labels,state,url",
            ],
            "gh.issue.read",
            "/repos/octo/hello/issues/9",
            issue.clone(),
            json!({"assignees":[{"login":"dev"}],"author":{"login":"octo","is_bot":false,"id":null,"name":""},"body":"details","closedAt":"2026-01-02T00:00:00Z","labels":[{"name":"bug"}],"state":"CLOSED","url":"https://web.example/octo/hello/issues/9"}),
        ),
        (
            &["pr", "view", "7", "-R", "octo/hello"],
            "gh.pull-request.read",
            "/repos/octo/hello/pulls/7",
            pr.clone(),
            json!(
                "title:\tShip\nstate:\tDRAFT\nauthor:\tocto\nurl:\thttps://web.example/octo/hello/pull/7\n--\n\n"
            ),
        ),
        (
            &["pr", "view", "7", "-R", "octo/hello"],
            "gh.pull-request.read",
            "/repos/octo/hello/pulls/7",
            merged,
            json!(
                "title:\tShip\nstate:\tMERGED\nauthor:\tocto\nurl:\thttps://web.example/octo/hello/pull/7\n--\nReady\n"
            ),
        ),
        (
            &["issue", "view", "9", "-R", "octo/hello"],
            "gh.issue.read",
            "/repos/octo/hello/issues/9",
            issue.clone(),
            json!(
                "title:\tFix\nstate:\tCLOSED\nauthor:\tocto\nurl:\thttps://web.example/octo/hello/issues/9\n--\ndetails\n"
            ),
        ),
        (
            &[
                "issue",
                "list",
                "-R",
                "octo/hello",
                "--json",
                "assignees,author,body,closedAt,createdAt,labels,number,state,title,updatedAt,url",
            ],
            "gh.issue.list",
            "/repos/octo/hello/issues?state=open&page=1&per_page=100",
            json!([issue.clone()]),
            json!([{"assignees":[{"login":"dev"}],"author":{"login":"octo","is_bot":false,"id":null,"name":""},"body":"details","closedAt":"2026-01-02T00:00:00Z","createdAt":"2026-01-01T00:00:00Z","labels":[{"name":"bug"}],"number":9,"state":"CLOSED","title":"Fix","updatedAt":"2026-01-02T00:00:00Z","url":"https://web.example/octo/hello/issues/9"}]),
        ),
        (
            &["issue", "list", "-R", "octo/hello"],
            "gh.issue.list",
            "/repos/octo/hello/issues?state=open&page=1&per_page=100",
            json!([issue]),
            json!("9\tFix\tbug\t2026-01-02T00:00:00Z\n"),
        ),
    ];
    for (words, id, path, response, expected) in cases {
        let output = command_get(words, id, path, response)?;
        if expected.is_string() {
            assert_eq!(output.stdout, expected.as_str().expect("text").as_bytes());
        } else {
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout)?,
                *expected,
                "{words:?}"
            );
        }
    }
    Ok(())
}

fn command_get(
    words: &[&str],
    id: &str,
    path: &str,
    response: &Value,
) -> Result<dekopon_provider_sdk_testkit::ComponentOutput, Box<dyn std::error::Error>> {
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(
        &words
            .iter()
            .map(|word| (*word).to_owned())
            .collect::<Vec<_>>(),
        false,
    )
    else {
        panic!("must propose {words:?}")
    };
    assert_eq!(capability.as_str(), id);
    let output = scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body: response.to_string().into_bytes(),
        },
        id,
        input,
        path,
    )?;
    assert_eq!(output.status, 0, "{words:?}: {}", output.stderr);
    assert_eq!(output.stderr, "", "{words:?}");
    Ok(output)
}

fn identity_rows() -> Value {
    let row = |number: u32, user: Value| {
        json!({
            "number":number,"id":number,"title":"Fix","state":"open","user":user,
            "labels":[{"id":42,"node_id":"L9","name":"ready"}],
            "head":{"ref":"topic","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)},
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"
        })
    };
    json!([
        row(
            7,
            json!({"type":"Bot","login":"builder[bot]","id":11,"node_id":"B1"})
        ),
        row(
            8,
            json!({"type":"User","login":"dev","id":12,"node_id":"U7"})
        ),
        row(9, Value::Null)
    ])
}

#[test]
fn component_lists_and_issue_view_keep_author_and_label_identities()
-> Result<(), Box<dyn std::error::Error>> {
    let rows = identity_rows();
    let authors = [
        json!({"login":"app/builder","is_bot":true}),
        json!({"login":"dev","is_bot":false,"id":"U7","name":""}),
        json!({"login":"ghost","is_bot":false}),
    ];
    let view = command_get(
        &["pr", "view", "7", "-R", "o/r", "--json", "labels"],
        "gh.pull-request.read",
        "/repos/o/r/pulls/7",
        &rows[0],
    )?;
    let view: Value = serde_json::from_slice(&view.stdout)?;
    let label_id = &view["labels"][0]["id"];
    assert_eq!(label_id, "L9");
    let check = |row: &Value, author: &Value| {
        assert_eq!(&row["labels"][0]["id"], label_id);
        assert_eq!(row["labels"][0]["name"], "ready");
        assert_eq!(&row["author"], author);
    };
    for (row, author) in rows.as_array().unwrap().iter().zip(&authors) {
        let number = row["number"].to_string();
        let output = command_get(
            &[
                "issue",
                "view",
                &number,
                "-R",
                "o/r",
                "--json",
                "author,labels",
            ],
            "gh.issue.read",
            &format!("/repos/o/r/issues/{number}"),
            row,
        )?;
        check(&serde_json::from_slice(&output.stdout)?, author);
    }
    let search = json!({"total_count":3,"incomplete_results":false,"items":rows});
    for (area, id, plain, labeled, searched) in [
        (
            "pr",
            "gh.pull-request.list",
            "/repos/o/r/pulls?state=open&page=1&per_page=30",
            "/repos/o/r/pulls?state=open&page=1&per_page=100",
            "/search/issues?q=fix%20repo%3Ao%2Fr%20is%3Apr%20is%3Aopen&page=1&per_page=30",
        ),
        (
            "issue",
            "gh.issue.list",
            "/repos/o/r/issues?state=open&page=1&per_page=100",
            "/repos/o/r/issues?state=open&labels=ready&page=1&per_page=100",
            "/search/issues?q=fix%20repo%3Ao%2Fr%20is%3Aissue%20is%3Aopen&page=1&per_page=30",
        ),
    ] {
        for (filters, path, reply) in [
            (vec![], plain, &rows),
            (vec!["--label", "ready"], labeled, &rows),
            (vec!["--search", "fix"], searched, &search),
        ] {
            let mut words = vec![area, "list", "-R", "o/r", "--json", "author,labels"];
            words.extend(filters);
            let output = command_get(&words, id, path, reply)?;
            let result: Vec<Value> = serde_json::from_slice(&output.stdout)?;
            assert_eq!(result.len(), authors.len());
            for (row, author) in result.iter().zip(&authors) {
                check(row, author);
            }
        }
    }
    Ok(())
}

#[test]
fn component_jq_selects_only_the_bot_pull_request() -> Result<(), Box<dyn std::error::Error>> {
    let output = command_get(
        &[
            "pr",
            "list",
            "-R",
            "o/r",
            "--json",
            "number,author",
            "-q",
            ".[] | select(.author.is_bot) | .number",
        ],
        "gh.pull-request.list",
        "/repos/o/r/pulls?state=open&page=1&per_page=30",
        &identity_rows(),
    )?;
    assert_eq!(output.stdout, b"7\n");
    Ok(())
}

#[test]
fn component_pr_view_full_fields_keep_denial_separate_from_success()
-> Result<(), Box<dyn std::error::Error>> {
    let words = [
        "pr",
        "view",
        "7",
        "-R",
        "octo/hello",
        "--json",
        "assignees,baseRefName,baseRefOid,body,closedAt,createdAt,headRefName,headRefOid,isDraft,labels,mergedAt,number,state,title,updatedAt,url,fullDatabaseId,reviewRequests",
    ];
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words.map(str::to_owned), false)
    else {
        panic!("pr view must propose")
    };
    assert_eq!(capability.as_str(), "gh.pull-request.read");
    match Harness::<Gh>::get(component()).call(capability.as_str(), input.clone()) {
        Err(HarnessError::Invocation(failure)) => assert!(failure.http_calls.is_empty()),
        other => panic!("denial must send zero HTTP: {other:?}"),
    }
    let reply = json!({"number":7,"id":4741229268_u64,"requested_teams":[],"requested_reviewers":[{"type":"User","login":"dev"}],"title":"Ship","state":"closed","merged":true,"draft":false,"body":null,"user":{"login":"octo"},"assignees":[],"labels":[],"head":{"ref":"topic","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)},"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","closed_at":"2026-01-02T00:00:00Z","merged_at":"2026-01-02T00:00:00Z","html_url":"https://github.com/octo/hello/pull/7"});
    let output = scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body: reply.to_string().into_bytes(),
        },
        capability.as_str(),
        input,
        "/repos/octo/hello/pulls/7",
    )?;
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout)?,
        json!({"fullDatabaseId":"4741229268","reviewRequests":[{"__typename":"User","login":"dev"}],"assignees":[],"baseRefName":"main","baseRefOid":"b".repeat(40),"body":"","closedAt":"2026-01-02T00:00:00Z","createdAt":"2026-01-01T00:00:00Z","headRefName":"topic","headRefOid":"a".repeat(40),"isDraft":false,"labels":[],"mergedAt":"2026-01-02T00:00:00Z","number":7,"state":"MERGED","title":"Ship","updatedAt":"2026-01-02T00:00:00Z","url":"https://github.com/octo/hello/pull/7"})
    );
    Ok(())
}

#[test]
fn native_failed_view_expansion_cannot_emit_partial_json() {
    let words = ["pr", "view", "7", "-R", "octo/hello", "--json", "files"];
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words.map(str::to_owned), false)
    else {
        panic!("files must propose")
    };
    let response = json!({"number":7,"title":"Ship","state":"open","head":{"ref":"topic","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)},"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"});
    let native = Native::<Gh>::new().http(HttpScript::new(
        "api.github.com",
        "GET",
        Response {
            status: 200,
            headers: vec![],
            body: response.to_string().into_bytes(),
        },
    ));
    let result = native.call(capability.as_str(), &input.to_string());
    assert_ne!(result.status, 0);
    assert!(result.stdout.is_empty());
    let requests = native.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].uri,
        "https://api.github.com/repos/octo/hello/pulls/7"
    );
    assert_eq!(
        requests[1].uri,
        "https://api.github.com/repos/octo/hello/pulls/7/files?per_page=100"
    );
    assert!(requests.iter().all(|request| {
        !request
            .headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case("authorization"))
    }));
}

#[test]
fn component_content_kind_mismatches_name_the_path_and_the_matching_command()
-> Result<(), Box<dyn std::error::Error>> {
    let file = |path| json!({"type":"file","path":path,"sha":"abc","size":3,"encoding":"base64","content":"eWVz"});
    for (verb, path, fields, body, exit, message, stdout) in [
        (
            "read-dir",
            "README.md",
            "name",
            file("README.md"),
            3,
            "README.md is a file; use gh repo read-file\n",
            "",
        ),
        (
            "read-file",
            "src",
            "content",
            json!([{"name":"entry","type":"file","sha":"abc","size":3}]),
            3,
            "src is a folder; use gh repo read-dir\n",
            "",
        ),
        (
            "read-file",
            "vendor/x",
            "",
            json!({"path":"vendor/x","sha":"abc","type":"submodule"}),
            3,
            "vendor/x is a submodule, not a file\n",
            "",
        ),
        (
            "read-file",
            "docs",
            "",
            json!({"path":"docs","sha":"abc","type":"symlink","target":"book"}),
            3,
            "docs is a symlink, not a file\n",
            "",
        ),
        ("read-file", "docs", "", file("docs"), 0, "", "yes"),
    ] {
        let mut words = vec!["repo", verb, path, "-R", "octo/hello"];
        if !fields.is_empty() {
            words.extend(["--json", fields]);
        }
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<Gh>(
            &words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>(),
            false,
        )
        else {
            panic!("must propose {words:?}")
        };
        assert_eq!(capability.as_str(), "gh.content.read");
        let output = scripted_component_get(
            Response {
                status: 200,
                headers: vec![],
                body: body.to_string().into_bytes(),
            },
            capability.as_str(),
            input,
            &format!("/repos/octo/hello/contents/{path}"),
        )?;
        assert_eq!((output.status, output.stderr.as_str()), (exit, message));
        assert_eq!(output.stdout, stdout.as_bytes());
    }
    Ok(())
}

#[test]
fn a_non_utf8_diff_points_to_individual_files_or_a_clone() -> Result<(), Box<dyn std::error::Error>>
{
    let output = scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body: vec![0xff],
        },
        "gh.pull-request.diff",
        json!({"owner":"octo","repo":"hello","number":7,"_cliOutput":""}),
        "/repos/octo/hello/pulls/7",
    )?;
    assert_eq!(output.status, 3);
    assert_eq!(
        output.stderr,
        "this diff has bytes that aren't UTF-8; read the files one at a time or use a git clone\n"
    );
    assert!(output.stdout.is_empty());
    Ok(())
}

#[test]
fn component_pr_and_issue_body_truncation_is_visible_in_json_and_text()
-> Result<(), Box<dyn std::error::Error>> {
    let body = "é".repeat(9000);
    let marker = "\n[dekopon: truncated to 16384 bytes of 18000]";
    let shortened = format!("{}{}", "é".repeat(8192), marker);
    let pr = json!({"number":7,"title":"Ship","state":"open","body":body,"head":{"ref":"topic","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)},"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"});
    let issue = json!({"number":9,"title":"Fix","state":"open","body":body,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"});
    for (area, id, path, reply, title, number) in [
        (
            "pr",
            "gh.pull-request.read",
            "/repos/octo/hello/pulls/7",
            pr,
            "Ship",
            "7",
        ),
        (
            "issue",
            "gh.issue.read",
            "/repos/octo/hello/issues/9",
            issue,
            "Fix",
            "9",
        ),
    ] {
        for fields in [Some("body"), None] {
            let mut words = vec![area, "view", number, "-R", "octo/hello"];
            if let Some(fields) = fields {
                words.extend(["--json", fields]);
            }
            let CommandRunOutcome::Proposed {
                capability, input, ..
            } = provider::command::<Gh>(
                &words
                    .iter()
                    .map(|word| (*word).to_owned())
                    .collect::<Vec<_>>(),
                false,
            )
            else {
                panic!("view must propose")
            };
            assert_eq!(capability.as_str(), id);
            let output = scripted_component_get(
                Response {
                    status: 200,
                    headers: vec![],
                    body: reply.to_string().into_bytes(),
                },
                id,
                input,
                path,
            )?;
            assert_eq!(output.status, 0, "{}", output.stderr);
            if fields.is_some() {
                let value: Value = serde_json::from_slice(&output.stdout)?;
                assert_eq!(value, json!({"body": shortened}));
            } else {
                assert_eq!(
                    output.stdout,
                    format!(
                        "title:\t{title}\nstate:\tOPEN\nauthor:\t-\nurl:\t-\n--\n{shortened}\n"
                    )
                    .into_bytes()
                );
            }
        }
    }
    Ok(())
}

#[test]
fn component_invalid_typed_selection_refuses_before_settings_grant()
-> Result<(), Box<dyn std::error::Error>> {
    for extra in [
        json!({"_cliOutput":"unknown"}),
        json!({"_cliOutput":"name,,url"}),
        json!({"_cliOutput":5}),
        json!({"_cli":true}),
    ] {
        let mut input = json!({"owner":"octo","repo":"hello"});
        input
            .as_object_mut()
            .expect("input object")
            .extend(extra.as_object().expect("extra object").clone());
        let harness = Harness::<Gh>::get(component()).http(HttpScript::new(
            "localhost",
            "GET",
            Response {
                status: 200,
                headers: vec![],
                body: br#"{"name":"hello"}"#.to_vec(),
            },
        ));
        let output = harness
            .settings(json!({"baseUrl":5}))
            .call("gh.repo.read", input)?;
        assert_eq!(output.status, 2, "{extra}");
        assert!(
            output.stderr.starts_with("invalid input: "),
            "{}",
            output.stderr
        );
        assert!(output.stdout.is_empty());
        assert!(output.http_calls.is_empty());
        assert!(output.http_request.is_none());
    }
    Ok(())
}

#[test]
fn component_self_read_invalid_input_refuses_before_settings_grant()
-> Result<(), Box<dyn std::error::Error>> {
    for input in [
        json!({"login":"other"}),
        json!({"owner":null}),
        json!({"_cliOutput":"login"}),
    ] {
        let harness = Harness::<Gh>::get(component()).http(HttpScript::new(
            "localhost",
            "GET",
            Response {
                status: 200,
                headers: vec![],
                body: br#"{"login":"credential-owner"}"#.to_vec(),
            },
        ));
        let output = harness
            .settings(json!({"baseUrl":5}))
            .call("gh.user-self.read", input.clone())?;
        assert_eq!(output.status, 2, "{input}");
        assert!(
            output.stderr.starts_with("invalid input: "),
            "{}",
            output.stderr
        );
        assert!(output.stdout.is_empty());
        assert!(output.http_calls.is_empty());
        assert!(output.http_request.is_none());
    }
    let harness = Harness::<Gh>::get(component()).http(HttpScript::new(
        "localhost",
        "GET",
        Response {
            status: 200,
            headers: vec![],
            body: br#"{"login":"credential-owner"}"#.to_vec(),
        },
    ));
    match harness
        .settings(json!({"baseUrl":5}))
        .call("gh.user-self.read", Value::Null)
    {
        Err(HarnessError::Invocation(failure)) => {
            assert!(failure.http_calls.is_empty());
        }
        other => panic!("null must be refused by the host before provider execution: {other:?}"),
    }
    Ok(())
}

#[test]
fn native_invalid_cli_selection_never_sends_http() {
    let native = Native::<Gh>::new().http(HttpScript::new(
        "api.github.com",
        "GET",
        Response {
            status: 200,
            headers: vec![],
            body: br#"{"name":"hello"}"#.to_vec(),
        },
    ));
    let result = native.call(
        "gh.repo.read",
        &json!({"owner":"octo","repo":"hello","_cliOutput":"unknown"}).to_string(),
    );
    assert_eq!(result.status, 2);
    assert!(native.requests().is_empty());
}

#[test]
fn issue_create_posts_the_full_literal_or_piped_body_once_and_prints_only_the_url() {
    let text = format!("{}\nβ\n", "é".repeat(2046));
    assert_eq!(text.len(), 4096);
    for (piped, args) in [
        (
            false,
            "issue create --repo octo/hello --title T --label bug --label 'needs work' --assignee alice --assignee bob --body",
        ),
        (
            true,
            "issue new -R octo/hello -t T -l bug -l 'needs work' -a alice -a bob -F -",
        ),
    ] {
        let mut words = shlex::split(args).unwrap();
        if !piped {
            words.push(text.clone());
        }
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<Gh>(&words, piped)
        else {
            panic!("expected an issue proposal")
        };
        assert_eq!(capability.as_str(), "gh.issue.create");
        assert_eq!(input.get("_stdinBody"), piped.then_some(&Value::Bool(true)));
        let reply = json!({"html_url":"https://github.com/octo/hello/issues/42",
            "labels":[{"name":"needs work"},{"name":"Bug"}],
            "assignees":[{"login":"bob"},{"login":"Alice"}]});
        let mut native = Native::<Gh>::new().http(HttpScript::new(
            "api.github.com",
            "POST",
            Response {
                status: 201,
                headers: vec![],
                body: reply.to_string().into_bytes(),
            },
        ));
        if piped {
            assert_ne!(input["body"], text);
            native = native.stdin(text.as_bytes().to_vec());
        }
        let output = native.call(capability.as_str(), &input.to_string());
        let requests = native.requests();
        assert_eq!(requests.len(), 1, "{}", output.stderr);
        let sent = &requests[0];
        assert_eq!(sent.method, "POST");
        assert_eq!(sent.uri, "https://api.github.com/repos/octo/hello/issues");
        assert!(
            !sent
                .headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("authorization"))
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&sent.body).unwrap(),
            json!({"title":"T","body":text,"labels":["bug","needs work"],"assignees":["alice","bob"]})
        );
        assert_eq!(output.status, 0, "{}", output.stderr);
        assert!(output.stderr.is_empty());
        assert_eq!(output.stdout, b"https://github.com/octo/hello/issues/42\n");
    }
}

#[test]
fn body_file_is_only_read_during_authorized_invocation() {
    let args = [
        "issue",
        "comment",
        "9",
        "-R",
        "octo/hello",
        "--body-file",
        "-",
    ];
    let words = args.map(str::to_owned);
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words, true)
    else {
        panic!("body-file must propose without reading bytes")
    };
    assert_eq!(capability.as_str(), "gh.issue.comment");
    assert_ne!(input["body"], "posted at invoke");
    assert_eq!(input["_stdinBody"], true);
    let no_pipe = provider::command::<Gh>(&words, false);
    assert!(matches!(no_pipe, CommandRunOutcome::Failed { .. }));
    let native = Native::<Gh>::new().stdin(b"posted at invoke".to_vec()).http(HttpScript::new(
        "api.github.com", "POST", Response { status: 201, headers: vec![], body: br#"{"id":1,"body":"posted at invoke","user":{"login":"octo"},"created_at":"2026-01-01T00:00:00Z"}"#.to_vec() }
    ));
    let result = native.call(capability.as_str(), &input.to_string());
    assert_ne!(result.status, 2, "{}", result.stderr);
    let sent = native.requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, "POST");
    assert!(String::from_utf8_lossy(&sent[0].body).contains("posted at invoke"));
    assert!(
        !sent[0]
            .headers
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case("authorization"))
    );
    let mismatched = Native::<Gh>::new();
    let bad_marker =
        json!({"owner":"octo","repo":"hello","number":9,"body":"literal","_stdinBody":true});
    let refused = mismatched.call("gh.issue.comment", &bad_marker.to_string());
    assert_ne!(refused.status, 0);
    assert!(mismatched.requests().is_empty());
    let too_large = Native::<Gh>::new().stdin(vec![b'a'; 4097]);
    let refused = too_large.call(capability.as_str(), &input.to_string());
    assert_ne!(refused.status, 0);
    assert!(too_large.requests().is_empty());
}

#[test]
fn marker_bytes_in_literal_and_direct_bodies_never_read_stdin() {
    let marker = "\u{0}gh:body-file:-\u{0}";
    let args = [
        "issue",
        "comment",
        "9",
        "-R",
        "octo/hello",
        "--body",
        marker,
    ];
    let CommandRunOutcome::Proposed { input: literal, .. } =
        provider::command::<Gh>(&args.map(str::to_owned), true)
    else {
        panic!("literal body proposes")
    };
    assert_eq!(literal["body"], marker);
    assert!(literal.get("_stdinBody").is_none());
    let direct = json!({"owner":"octo","repo":"hello","number":9,"body":marker});
    let reply = Response {
        status: 201,
        headers: vec![],
        body: br#"{"id":1,"body":"literal","user":{"login":"octo"},"created_at":"2026-01-01T00:00:00Z"}"#.to_vec(),
    };
    for (name, input, stdin) in [
        (
            "literal --body",
            literal,
            Some(b"different piped bytes".to_vec()),
        ),
        ("direct invocation", direct, None),
    ] {
        let mut native =
            Native::<Gh>::new().http(HttpScript::new("api.github.com", "POST", reply.clone()));
        if let Some(stdin) = stdin {
            native = native.stdin(stdin);
        }
        let output = native.call("gh.issue.comment", &input.to_string());
        assert_eq!(output.status, 0, "{name}: {}", output.stderr);
        let requests = native.requests();
        assert_eq!(requests.len(), 1, "{name}");
        let posted: Value = serde_json::from_slice(&requests[0].body).expect("JSON request");
        assert_eq!(posted["body"], marker, "{name}");
    }
}

#[test]
fn real_component_conforms_and_reaches_only_the_owner_base_url()
-> Result<(), Box<dyn std::error::Error>> {
    conformance::<Gh>(component())?;
    let denied = Harness::<Gh>::get(component())
        .call("gh.repo.read", json!({"owner":"octo","repo":"hello"}));
    assert!(denied.is_err(), "no HTTP grant must not reach GitHub");
    let response = Response { status: 200, headers: vec![Header::text("x-ratelimit-remaining", "10")?], body: json!({"name":"hello","full_name":"octo/hello","private":false,"default_branch":"main","archived":false,"fork":false,"updated_at":"2026-01-01T00:00:00Z"}).to_string().into_bytes() };
    let model_origin =
        Harness::<Gh>::get(component()).http(HttpScript::new("localhost", "GET", response.clone()));
    let origin = model_origin.origin().expect("script origin").to_owned();
    let refused = model_origin.call(
        "gh.repo.read",
        json!({"owner":"octo","repo":"hello","endpoint":origin}),
    )?;
    assert_ne!(refused.status, 0);
    assert!(refused.stdout.is_empty());
    assert!(refused.http_calls.is_empty());
    let invalid = Harness::<Gh>::get(component())
        .settings(json!({"baseUrl": "https://user@localhost"}))
        .call("gh.repo.read", json!({"owner":"octo","repo":"hello"}))?;
    assert_ne!(invalid.status, 0);
    assert!(invalid.stderr.contains("settings"), "{}", invalid.stderr);
    assert!(invalid.http_calls.is_empty());
    let null_base = Harness::<Gh>::get(component())
        .settings(json!({"baseUrl": null}))
        .call("gh.repo.read", json!({"owner":"octo","repo":"hello"}))?;
    assert_ne!(null_base.status, 0);
    assert!(
        null_base.stderr.contains("settings"),
        "{}",
        null_base.stderr
    );
    assert!(null_base.http_calls.is_empty());
    let owner_base =
        Harness::<Gh>::get(component()).http(HttpScript::new("localhost", "GET", response.clone()));
    let origin = owner_base.origin().expect("script origin").to_owned();
    let reached = owner_base
        .settings(json!({"baseUrl": format!("{origin}/")}))
        .call("gh.repo.read", json!({"owner":"octo","repo":"hello"}))?;
    assert_eq!(reached.status, 0, "{}", reached.stderr);
    assert_eq!(reached.http_calls.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&reached.stdout)?["name"],
        "hello"
    );
    let native = Native::<Gh>::new().http(HttpScript::new("api.github.com", "GET", response));
    let output = native.call(
        "gh.repo.read",
        &json!({"owner":"octo","repo":"hello"}).to_string(),
    );
    assert_eq!(output.status, 0, "{}", output.stderr);
    assert_eq!(native.requests().len(), 1);
    let value: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(value["name"], "hello");
    Ok(())
}

#[test]
fn component_checks_http_host_refusal_is_not_a_verdict() -> Result<(), Box<dyn std::error::Error>> {
    let words = ["pr", "checks", "7", "-R", "octo/hello"];
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words.map(str::to_owned), false)
    else {
        panic!("checks must propose")
    };
    assert_eq!(capability.as_str(), "gh.pull-request.status");
    let pull = json!({"number":7,"title":"Ship","state":"open",
        "head":{"ref":"topic","sha":"a".repeat(40)},
        "base":{"ref":"main","sha":"b".repeat(40)},
        "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"});
    let response = Response {
        status: 200,
        headers: vec![],
        body: pull.to_string().into_bytes(),
    };
    let harness =
        Harness::<Gh>::get(component()).http(HttpScript::new("localhost", "GET", response.clone()));
    let base = format!("{}/gh", harness.origin().expect("script origin"));
    match harness
        .settings(json!({"baseUrl":base}))
        .call(capability.as_str(), input.clone())
    {
        Err(HarnessError::Invocation(failure)) => {
            assert!(matches!(
                *failure.error,
                dekopon_broker_host::BrokerHostError::HostCallRejected {
                    reason: dekopon_broker_host::HostCallRejection::Http(
                        dekopon_http_host::PolicyViolation::HostCallLimit
                    ),
                    ..
                }
            ));
            assert_eq!(
                failure.http_calls.len(),
                1,
                "no further HTTP request is sent"
            );
            assert_eq!(failure.http_calls[0].method, "GET");
            assert_eq!(failure.http_calls[0].status, Some(200));
        }
        other => panic!("HTTP-host refusal must be terminal: {other:?}"),
    }
    let native = Native::<Gh>::new().http(HttpScript::new("api.github.com", "GET", response));
    let output = native.call(capability.as_str(), &input.to_string());
    assert_eq!(
        output.status, 3,
        "native second reply is not a check-runs object"
    );
    let requests = native.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].uri,
        "https://api.github.com/repos/octo/hello/pulls/7"
    );
    assert_eq!(
        requests[1].uri,
        format!(
            "https://api.github.com/repos/octo/hello/commits/{}/check-runs?filter=all&page=1&per_page=100",
            "a".repeat(40)
        )
    );
    assert!(requests.iter().all(|request| {
        request
            .headers
            .iter()
            .all(|header| !header.name.eq_ignore_ascii_case("authorization"))
    }));
    Ok(())
}

fn diff_file(path: &str, lines: usize) -> String {
    format!(
        "diff --git a/{path} b/{path}\nindex 1111111..2222222 100644\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +1,{lines} @@\n{}",
        format!("+{}\n", "x".repeat(80)).repeat(lines)
    )
}

fn many_file_diff() -> String {
    (0..52)
        .map(|index| diff_file(&format!("src/f{index}.rs"), 64))
        .collect()
}

#[test]
fn native_diff_refuses_any_output_selection_but_the_empty_one_before_http() {
    for extra in [
        json!({"_cliOutput":"diff"}),
        json!({"_cliOutput":5}),
        json!({"_cliOutput":"","_cliKind":"read-file"}),
        json!({"_cliKind":"read-file"}),
    ] {
        let mut input = json!({"owner":"o","repo":"r","number":7});
        input
            .as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("fields").clone());
        let native = Native::<Gh>::new();
        let output = native.call("gh.pull-request.diff", &input.to_string());
        assert_eq!(output.status, 2, "{extra}: {}", output.stderr);
        assert!(native.requests().is_empty(), "{extra}");
    }
}

#[test]
fn native_direct_call_of_a_cut_diff_opens_with_its_notice_in_the_first_kibibyte() {
    let body = many_file_diff();
    assert!(body.len() > 256 * 1024);
    let native = Native::<Gh>::new().http(HttpScript::new(
        "api.github.com",
        "GET",
        Response {
            status: 200,
            headers: vec![],
            body: body.clone().into_bytes(),
        },
    ));
    let output = native.call(
        "gh.pull-request.diff",
        &json!({"owner":"o","repo":"r","number":7}).to_string(),
    );
    assert_eq!(output.status, 0, "{}", output.stderr);
    let requests = native.requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(request.uri, "https://api.github.com/repos/o/r/pulls/7");
        assert!(
            !request
                .headers
                .iter()
                .any(|header| header.name.eq_ignore_ascii_case("authorization"))
        );
    }
    let head = String::from_utf8_lossy(&output.stdout[..1024]);
    assert!(
        head.starts_with("{\"notice\":\"[dekopon: this diff is incomplete: "),
        "{head}"
    );
    assert!(
        head.contains("send the operator a note with suggest_improvement, category limits.]"),
        "{head}"
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(value["diffTruncated"], true);
    assert_eq!(value["diffBytes"], body.len());
    assert_eq!(value["files"].as_array().map(Vec::len), Some(52));
    assert_eq!(
        value["guidesNotice"],
        "guides: lookup failed, endpoint returned an invalid resource"
    );
}

#[test]
fn component_checks_upstream_refusal_exits_three() -> Result<(), Box<dyn std::error::Error>> {
    let result = scripted_component_get(
        Response {
            status: 403,
            headers: vec![],
            body: vec![],
        },
        "gh.pull-request.status",
        json!({"owner":"octo","repo":"hello","number":7,"_cliOutput":""}),
        "/repos/octo/hello/pulls/7",
    )?;
    assert_eq!(result.status, 3);
    assert!(result.stdout.is_empty());
    Ok(())
}

fn scripted_component_get(
    response: Response,
    capability: &str,
    input: Value,
    path: &str,
) -> Result<dekopon_provider_sdk_testkit::ComponentOutput, Box<dyn std::error::Error>> {
    scripted_component_request("GET", response, capability, input, path)
}

fn scripted_component_request(
    method: &'static str,
    response: Response,
    capability: &str,
    input: Value,
    path: &str,
) -> Result<dekopon_provider_sdk_testkit::ComponentOutput, Box<dyn std::error::Error>> {
    let harness =
        Harness::<Gh>::get(component()).http(HttpScript::new("localhost", method, response));
    let base = format!("{}/gh", harness.origin().expect("script origin"));
    let output = harness
        .settings(json!({"baseUrl": base}))
        .call(capability, input)?;
    assert_eq!(output.http_calls.len(), 1);
    let request = output.http_request.as_ref().expect("recorded request");
    assert_eq!(request.method, method);
    assert_eq!(request.uri, format!("{base}{path}"));
    assert!(
        !request
            .headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case("authorization"))
    );
    if capability.starts_with("gh.search.") {
        let accept = if capability == "gh.search.code" {
            "application/vnd.github.text-match+json"
        } else {
            "application/vnd.github+json"
        };
        assert_eq!(
            request
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case("accept"))
                .map(|h| h.value.as_slice())
                .collect::<Vec<_>>(),
            [accept.as_bytes()]
        );
    }
    Ok(output)
}

#[test]
fn the_same_429_reports_the_shared_wait_and_only_code_search_mentions_a_clone()
-> Result<(), Box<dyn std::error::Error>> {
    for (args, method, path, extra) in [
        (
            "search code fix -R octo/hello",
            "GET",
            "/search/code?q=repo%3Aocto%2Fhello%20fix&page=1&per_page=30",
            " A git clone searched with rg uses none of it.",
        ),
        (
            "search issues fix -R octo/hello",
            "GET",
            "/search/issues?q=repo%3Aocto%2Fhello%20fix%20is%3Aissue&page=1&per_page=30",
            "",
        ),
        ("run list -R octo/hello", "GET", "/repos/octo/hello", ""),
        ("run rerun 7 -R octo/hello", "GET", "/repos/octo/hello", ""),
        (
            "run view 7 --log -R octo/hello",
            "GET",
            "/repos/octo/hello",
            "",
        ),
        (
            "api graphql -f query={viewer{login}}",
            "POST",
            "/graphql",
            "",
        ),
    ] {
        let words = args
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<Gh>(&words, false)
        else {
            panic!("{args}")
        };
        let output = scripted_component_request(
            method,
            Response {
                status: 429,
                headers: vec![
                    Header::text("Retry-After", "60")?,
                    Header::text("x-ratelimit-resource", "code_search_expanded_ratelimit")?,
                ],
                body: br#"{"message":"limit for sample-login"}"#.to_vec(),
            },
            capability.as_str(),
            input,
            path,
        )?;
        assert_eq!(output.status, 75, "{args}: {}", output.stderr);
        assert!(output.stdout.is_empty());
        assert_eq!(
            output.stderr,
            format!(
                "HTTP 429: GitHub is throttling this login (code_search_expanded_ratelimit bucket). Wait 60 s before the next request. Every agent on this login shares it.{extra}\n"
            )
        );
    }
    Ok(())
}

#[test]
fn a_secondary_limit_with_quota_left_takes_precedence_over_the_endpoint_permissions()
-> Result<(), Box<dyn std::error::Error>> {
    for (message, exit, line) in [
        (
            "Policy blocked",
            3,
            "HTTP 403: GitHub refused this call. This endpoint needs no permission. GitHub says: Policy blocked\n",
        ),
        (
            "You have exceeded a secondary rate limit",
            75,
            "HTTP 403: GitHub is throttling this login. It asks for at least one minute before the next request. Every agent on this login shares it.\n",
        ),
    ] {
        let output = scripted_component_get(
            Response {
                status: 403,
                headers: vec![
                    Header::text("x-ratelimit-remaining", "3")?,
                    Header::text(
                        "x-accepted-github-permissions",
                        "allows_permissionless_access=true",
                    )?,
                ],
                body: json!({"message":message,"details":"PRIVATE"})
                    .to_string()
                    .into_bytes(),
            },
            "gh.repo.read",
            json!({"owner":"octo","repo":"hello"}),
            "/repos/octo/hello",
        )?;
        assert_eq!((output.status, output.stderr.as_str()), (exit, line));
    }
    Ok(())
}

#[test]
fn a_graphql_limit_anywhere_in_the_page_suppresses_the_envelope_and_uses_its_clock()
-> Result<(), Box<dyn std::error::Error>> {
    for errors in [
        json!([{"type":"RATE_LIMIT","code":"graphql_rate_limit","message":"limit for sample-login"}]),
        json!([{"message":"first"},{"type":"RATE_LIMITED","message":"limit for sample-login"}]),
    ] {
        let output = scripted_component_request(
            "POST",
            Response {
                status: 200,
                headers: vec![
                    Header::text("x-ratelimit-remaining", "0")?,
                    Header::text("x-ratelimit-reset", "1795375700")?,
                    Header::text("Date", "Sun, 22 Nov 2026 19:27:32 GMT")?,
                    Header::text("x-ratelimit-resource", "graphql")?,
                ],
                body: json!({"data":{"viewer":{"login":"sample-login"}},"errors":errors})
                    .to_string()
                    .into_bytes(),
            },
            "gh.graphql.execute",
            json!({"query":"{viewer{login}}","paginate":true,"slurp":true}),
            "/graphql",
        )?;
        assert_eq!(output.status, 75);
        assert!(output.stdout.is_empty());
        assert_eq!(
            output.stderr,
            "HTTP 200: GitHub API quota used up for this login (graphql bucket). It refills at 19:28:20Z, in 48s. Every agent on this login shares it.\n"
        );
    }
    Ok(())
}

#[test]
fn the_refused_request_determines_whether_retrying_might_repeat_a_write()
-> Result<(), Box<dyn std::error::Error>> {
    let issue = json!({"owner":"octo","repo":"hello","number":7});
    let read = ("GET", "gh.issue.read", &issue, "/repos/octo/hello/issues/7");
    let comment = json!({"owner":"octo","repo":"hello","number":7,"body":"hello"});
    let write = (
        "POST",
        "gh.issue.comment",
        &comment,
        "/repos/octo/hello/issues/7/comments",
    );
    let run = json!({"owner":"octo","repo":"hello","runId":7});
    let pre_read = ("GET", "gh.run.rerun", &run, "/repos/octo/hello");
    let graphql = |input| ("POST", "gh.graphql.execute", input, "/graphql");
    let query = json!({"query":"query { a }"});
    let mutation = json!({"query":"mutation { a }"});
    let unknown = "write outcome is unknown, read state first (HTTP 502)\n";
    let failed = "HTTP 502: GitHub failed, not your request; running it again may work\n";
    for ((method, id, input, path), status, headers, message, exit, line) in [
        (write, 502, vec![], "", 5, unknown),
        (read, 502, vec![], "", 3, failed),
        (pre_read, 502, vec![], "", 3, failed),
        (graphql(&mutation), 502, vec![], "", 5, unknown),
        (graphql(&query), 502, vec![], "", 3, failed),
        (
            read,
            502,
            vec![Header::text("Retry-After", "18")?],
            "",
            75,
            "HTTP 502: GitHub failed, not your request. Wait 18 s before the next request.\n",
        ),
        (
            read,
            401,
            vec![],
            "Expired",
            3,
            "HTTP 401: credential rejected: expired, revoked or malformed; GitHub says: Expired\n",
        ),
        (
            read,
            404,
            vec![],
            "Not Found",
            3,
            "HTTP 404: not found, or not visible to this credential\n",
        ),
        (
            read,
            404,
            vec![],
            "Missing issue",
            3,
            "HTTP 404: not found, or not visible to this credential; GitHub says: Missing issue\n",
        ),
        (
            write,
            451,
            vec![],
            "Unavailable",
            3,
            "HTTP 451: GitHub refused this call. GitHub says: Unavailable\n",
        ),
    ] {
        let output = scripted_component_request(
            method,
            Response {
                status,
                headers,
                body: json!({"message":message,"private":"SENTINEL"})
                    .to_string()
                    .into_bytes(),
            },
            id,
            input.clone(),
            path,
        )?;
        assert_eq!(
            (output.status, output.stderr.as_str()),
            (exit, line),
            "{id}"
        );
        assert!(output.stdout.is_empty());
    }
    for status in [301, 307, 308] {
        let output = scripted_component_get(
            Response {
                status,
                headers: vec![Header::text("location", "https://example.invalid/hidden")?],
                body: br#"{"message":"new name"}"#.to_vec(),
            },
            "gh.issue.read",
            issue.clone(),
            read.3,
        )?;
        assert_eq!(output.status, 3);
        assert_eq!(
            output.stderr,
            format!("HTTP {status}: GitHub redirected this request\n")
        );
    }
    Ok(())
}

#[test]
fn a_refusal_only_prints_one_clean_marked_line_of_githubs_reason()
-> Result<(), Box<dyn std::error::Error>> {
    let message = format!("first\nsecond\u{7}{}", "x".repeat(5000));
    let output = scripted_component_get(
        Response {
            status: 451,
            headers: vec![],
            body: json!({"message":message,"private":"SENTINEL"})
                .to_string()
                .into_bytes(),
        },
        "gh.repo.read",
        json!({"owner":"octo","repo":"hello"}),
        "/repos/octo/hello",
    )?;
    assert_eq!(output.status, 3);
    assert_eq!(
        output.stderr,
        format!(
            "HTTP 451: GitHub refused this call. GitHub says: first second{} [dekopon: truncated to 1024 bytes of 5012]\n",
            "x".repeat(1012)
        )
    );
    Ok(())
}

#[test]
fn quota_exhaustion_prints_the_bucket_and_refill_from_github_date()
-> Result<(), Box<dyn std::error::Error>> {
    let output = scripted_component_get(
        Response {
            status: 403,
            headers: vec![
                Header::text("x-ratelimit-remaining", "0")?,
                Header::text("x-ratelimit-reset", "1795375700")?,
                Header::text("x-ratelimit-resource", "core")?,
                Header::text("x-ratelimit-limit", "5000")?,
                Header::text("Date", "Sun, 22 Nov 2026 19:23:42 GMT")?,
            ],
            body: br#"{"message":"untrusted response body"}"#.to_vec(),
        },
        "gh.repo.read",
        json!({"owner":"octo","repo":"hello"}),
        "/repos/octo/hello",
    )?;
    assert_eq!(output.status, 75);
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        "HTTP 403: GitHub API quota used up for this login (core bucket, limit 5000). It refills at 19:28:20Z, in 4m 38s. Every agent on this login shares it.\n"
    );
    print!("{}", output.stderr);
    Ok(())
}

#[test]
fn forbidden_names_the_accepted_permission() -> Result<(), Box<dyn std::error::Error>> {
    let output = scripted_component_get(
        Response {
            status: 403,
            headers: vec![
                Header::text("X-Accepted-GitHub-Permissions", "contents=read")?,
                Header::text("x-accepted-oauth-scopes", "repo")?,
            ],
            body: br#"{"message":"untrusted response body"}"#.to_vec(),
        },
        "gh.repo.read",
        json!({"owner":"octo","repo":"hello"}),
        "/repos/octo/hello",
    )?;
    assert_eq!(output.status, 3);
    assert_eq!(
        output.stderr,
        "HTTP 403: GitHub refused this call. This endpoint accepts: contents=read. GitHub says: untrusted response body\n"
    );
    Ok(())
}

#[test]
fn forbidden_names_classic_scopes_against_held_scopes() -> Result<(), Box<dyn std::error::Error>> {
    let output = scripted_component_get(
        Response {
            status: 403,
            headers: vec![
                Header::text("x-accepted-oauth-scopes", "repo")?,
                Header::text("x-oauth-scopes", "read:org")?,
            ],
            body: br#"{"message":"untrusted response body"}"#.to_vec(),
        },
        "gh.repo.read",
        json!({"owner":"octo","repo":"hello"}),
        "/repos/octo/hello",
    )?;
    assert_eq!(output.status, 3);
    assert_eq!(
        output.stderr,
        "HTTP 403: GitHub refused this call. This endpoint accepts scopes: repo; this login has: read:org. GitHub says: untrusted response body\n"
    );
    Ok(())
}

#[test]
fn long_headers_are_bounded_without_rejecting_the_call() -> Result<(), Box<dyn std::error::Error>> {
    let long = "x".repeat(5000);
    let output = scripted_component_get(
        Response {
            status: 403,
            headers: vec![Header::text("x-accepted-github-permissions", &long)?],
            body: vec![],
        },
        "gh.repo.read",
        json!({"owner":"octo","repo":"hello"}),
        "/repos/octo/hello",
    )?;
    assert_eq!(output.status, 3);
    let prefix = "GitHub refused this call. This endpoint accepts: ";
    assert_eq!(
        output.stderr,
        format!(
            "HTTP 403: {prefix}{} [dekopon: truncated to 512 bytes of {}]; GitHub gave no reason.\n",
            "x".repeat(512 - prefix.len()),
            prefix.len() + 5001
        )
    );

    let output = scripted_component_get(
        Response {
            status: 200,
            headers: vec![
                Header::text("github-authentication-token-expiration", &long)?,
                Header::text("x-oauth-scopes", format!("future:scope,{long}"))?,
            ],
            body: json!({"resources":{"core":{"limit":1,"remaining":0,"reset":1}}})
                .to_string()
                .into_bytes(),
        },
        "gh.auth.status",
        json!({}),
        "/rate_limit",
    )?;
    assert_eq!(output.status, 0, "{}", output.stderr);
    let value: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(value["tokenExpiration"].as_str().unwrap().len(), 64);
    assert_eq!(value["scopes"].as_str().unwrap().len(), 4096);
    assert!(
        value["scopes"]
            .as_str()
            .unwrap()
            .starts_with("future:scope,")
    );
    Ok(())
}

#[test]
fn empty_permission_header_falls_back_to_classic_scopes() -> Result<(), Box<dyn std::error::Error>>
{
    for empty in ["", "   "] {
        let output = scripted_component_get(
            Response {
                status: 403,
                headers: vec![
                    Header::text("x-accepted-github-permissions", empty)?,
                    Header::text("x-accepted-oauth-scopes", "repo")?,
                ],
                body: vec![],
            },
            "gh.repo.read",
            json!({"owner":"octo","repo":"hello"}),
            "/repos/octo/hello",
        )?;
        assert_eq!(output.status, 3);
        assert_eq!(
            output.stderr,
            "HTTP 403: GitHub refused this call. This endpoint accepts scopes: repo; this login has: not reported. GitHub gave no reason.\n"
        );
    }
    Ok(())
}

#[test]
fn not_found_does_not_assert_existence() -> Result<(), Box<dyn std::error::Error>> {
    let output = scripted_component_get(
        Response {
            status: 404,
            headers: vec![],
            body: vec![],
        },
        "gh.repo.read",
        json!({"owner":"octo","repo":"hello"}),
        "/repos/octo/hello",
    )?;
    assert_eq!(output.status, 3);
    assert_eq!(
        output.stderr,
        "HTTP 404: not found, or not visible to this credential; GitHub gave no reason.\n"
    );
    Ok(())
}

#[test]
fn unauthorized_says_the_credential_was_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let output = scripted_component_get(
        Response {
            status: 401,
            headers: vec![],
            body: vec![],
        },
        "gh.repo.read",
        json!({"owner":"octo","repo":"hello"}),
        "/repos/octo/hello",
    )?;
    assert_eq!(output.status, 3);
    assert_eq!(
        output.stderr,
        "HTTP 401: credential rejected: expired, revoked or malformed; GitHub gave no reason.\n"
    );
    Ok(())
}

#[test]
fn auth_status_reports_quota_and_expiry() -> Result<(), Box<dyn std::error::Error>> {
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&["auth".to_owned(), "status".to_owned()], false)
    else {
        panic!("auth status must propose its capability")
    };
    assert_eq!(capability.as_str(), "gh.auth.status");
    assert_eq!(input, json!({}));
    for headers_present in [true, false] {
        let headers = if headers_present {
            vec![
                Header::text(
                    "GitHub-Authentication-Token-Expiration",
                    "2026-10-13 00:00:00 UTC",
                )?,
                Header::text("X-OAuth-Scopes", "repo, read:org")?,
            ]
        } else {
            vec![]
        };
        let output = scripted_component_get(
            Response {
                status: 200,
                headers,
                body: json!({
                    "resources": {
                        "core": {"limit": 5000, "remaining": 4999, "reset": 1791853200, "used": 1},
                        "search": {"limit": 30, "remaining": 29, "reset": 1791850000},
                        "code_search": {"limit": 10, "remaining": 0, "reset": 1791850010},
                        "graphql": {"limit": 5000, "remaining": 45, "reset": 1791850020},
                        "other": {"limit": 20}
                    },
                    "rate": {"limit": 60, "remaining": 59, "reset": 1}
                })
                .to_string()
                .into_bytes(),
            },
            capability.as_str(),
            input.clone(),
            "/rate_limit",
        )?;
        assert_eq!(output.status, 0, "{}", output.stderr);
        let mut expected = json!({"limit": 5000, "remaining": 4999, "reset": 1791853200});
        expected["limits"] = json!({
            "core":{"limit":5000,"remaining":4999,"reset":1791853200},
            "search":{"limit":30,"remaining":29,"reset":1791850000},
            "code_search":{"limit":10,"remaining":0,"reset":1791850010},
            "graphql":{"limit":5000,"remaining":45,"reset":1791850020},
        });
        if headers_present {
            expected["tokenExpiration"] = json!("2026-10-13 00:00:00 UTC");
            expected["scopes"] = json!("repo, read:org");
        }
        assert_eq!(serde_json::from_slice::<Value>(&output.stdout)?, expected);
    }
    Ok(())
}

#[test]
fn forbidden_without_permission_headers_stays_generic() -> Result<(), Box<dyn std::error::Error>> {
    let output = scripted_component_get(
        Response {
            status: 403,
            headers: vec![],
            body: br#"{"message":"untrusted response body"}"#.to_vec(),
        },
        "gh.repo.read",
        json!({"owner":"octo","repo":"hello"}),
        "/repos/octo/hello",
    )?;
    assert_eq!(output.status, 3);
    assert_eq!(
        output.stderr,
        "HTTP 403: GitHub refused this call. GitHub says: untrusted response body\n"
    );
    Ok(())
}

#[test]
fn linked_fields_require_a_distinct_grant_even_in_a_mixed_selection() {
    for field in [
        "commits",
        "closingIssuesReferences",
        "projectCards",
        "projectItems",
        "statusCheckRollup",
    ] {
        let selection = format!("number,{field}");
        let args = ["pr", "view", "7", "-R", "octo/hello", "--json", &selection].map(str::to_owned);
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = provider::command::<Gh>(&args, false)
        else {
            panic!("valid selection")
        };
        assert_eq!(capability.as_str(), "gh.pull-request.read-linked");
        match Harness::<Gh>::get(component()).call(capability.as_str(), input.clone()) {
            Err(HarnessError::Invocation(failure)) => assert!(failure.http_calls.is_empty()),
            other => panic!("ungranted linked read: {other:?}"),
        }
        let native = Native::<Gh>::new();
        assert_ne!(
            native
                .call("gh.pull-request.read", &input.to_string())
                .status,
            0
        );
        assert!(native.requests().is_empty());
    }
}
