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
    assert_eq!(manifest.capabilities.len(), 47);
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
        "gh.pull-request.approve",
        "gh.pull-request.comment",
        "gh.pull-request.request-changes",
        "gh.pull-request.merge",
        "gh.graphql.execute",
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
fn component_search_scope_and_grant_are_independent() -> Result<(), Box<dyn std::error::Error>> {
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
                json!({"repository_url":"https://api.github.com/repos/octo/hello","number":1,"url":"https://example.invalid/result"})
            }
            "repos" => json!({"full_name":"octo/hello","url":"https://example.invalid/result"}),
            "code" => {
                json!({"repository":{"full_name":"octo/hello"},"path":"src/main.rs","sha":"abc","url":"https://example.invalid/result"})
            }
            "commits" => {
                json!({"sha":"abc","repository":{"full_name":"octo/hello"},"url":"https://example.invalid/result"})
            }
            _ => unreachable!(),
        };
        let output = scripted_component_get(
            Response {
                status: 200,
                headers: vec![],
                body: json!({"total_count":1,"incomplete_results":false,"items":[item]})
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
            json!([{"url":"https://example.invalid/result"}])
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
fn component_incomplete_search_keeps_the_general_sentence_with_rows_an_owner_or_another_kind()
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
            output.stderr, "search indexing is incomplete; results are not exhaustive\n",
            "{path}"
        );
        assert!(output.stdout.is_empty(), "{path}");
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
        json!([{"author":{"login":"octo"},"number":7,"closedAt":null}])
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
    let pr = json!({"number":7,"title":"Ship","state":"open","body":null,"draft":true,"user":{"login":"octo"},"assignees":[{"login":"dev"}],"labels":[{"name":"ready"}],"head":{"ref":"topic","sha":sha},"base":{"ref":"main","sha":"b".repeat(40)},"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","closed_at":null,"merged_at":null,"html_url":"https://github.com/octo/hello/pull/7"});
    let issue = json!({"number":9,"title":"Fix","state":"closed","body":"details","user":{"login":"octo"},"assignees":[{"login":"dev"}],"labels":[{"name":"bug"}],"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","closed_at":"2026-01-02T00:00:00Z","html_url":"https://github.com/octo/hello/issues/9"});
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
            json!([{"assignees":[{"login":"dev"}],"author":{"login":"octo"},"baseRefOid":"b".repeat(40),"body":null,"closedAt":null,"headRefName":"topic","isDraft":true,"labels":[{"name":"ready"}],"state":"OPEN","url":"https://github.com/octo/hello/pull/7"}]),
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
            json!({"assignees":[{"login":"dev"}],"author":{"login":"octo"},"body":"details","closedAt":"2026-01-02T00:00:00Z","labels":[{"name":"bug"}],"state":"CLOSED","url":"https://github.com/octo/hello/issues/9"}),
        ),
        (
            &["pr", "view", "7", "-R", "octo/hello"],
            "gh.pull-request.read",
            "/repos/octo/hello/pulls/7",
            pr.clone(),
            json!("Ship\t\n"),
        ),
        (
            &["issue", "view", "9", "-R", "octo/hello"],
            "gh.issue.read",
            "/repos/octo/hello/issues/9",
            issue.clone(),
            json!("Fix\tdetails\n"),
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
            json!([{"assignees":[{"login":"dev"}],"author":{"login":"octo"},"body":"details","closedAt":"2026-01-02T00:00:00Z","createdAt":"2026-01-01T00:00:00Z","labels":[{"name":"bug"}],"number":9,"state":"CLOSED","title":"Fix","updatedAt":"2026-01-02T00:00:00Z","url":"https://github.com/octo/hello/issues/9"}]),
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
        assert_eq!(capability.as_str(), *id);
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
fn component_content_kind_mismatch_never_renders_success() -> Result<(), Box<dyn std::error::Error>>
{
    let mut results = Vec::new();
    for (words, body) in [
        (
            &[
                "repo",
                "read-dir",
                "README.md",
                "-R",
                "octo/hello",
                "--json",
                "name",
            ][..],
            json!({"type":"file","path":"README.md","sha":"abc","size":3,"encoding":"base64","content":"eWVz"}),
        ),
        (
            &[
                "repo",
                "read-file",
                "README.md",
                "-R",
                "octo/hello",
                "--json",
                "content",
            ][..],
            json!([{"name":"entry","type":"file","sha":"abc","size":3}]),
        ),
    ] {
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
            "/repos/octo/hello/contents/README.md",
        )?;
        results.push((words[1], output.status, output.stdout));
    }
    assert_eq!(
        results
            .iter()
            .map(|(_, status, stdout)| *status != 0 && stdout.is_empty())
            .collect::<Vec<_>>(),
        vec![true, true],
        "read-dir on file and read-file on directory must both fail: {results:?}"
    );
    Ok(())
}

#[test]
fn component_pr_and_issue_body_truncation_is_visible_in_json_and_tsv()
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
                    format!("{title}\t{shortened}\n").into_bytes()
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
    // A scripted write is allowed only after the input has been read and validated.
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

fn typed_diff(flags: &[&str]) -> Value {
    let words = ["pr", "diff", "7", "-R", "octo/hello"]
        .iter()
        .chain(flags)
        .map(|word| (*word).to_owned())
        .collect::<Vec<_>>();
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = provider::command::<Gh>(&words, false)
    else {
        panic!("{words:?} must propose")
    };
    assert_eq!(capability.as_str(), "gh.pull-request.diff");
    input
}

fn typed_diff_output(
    flags: &[&str],
    body: &str,
) -> Result<dekopon_provider_sdk_testkit::ComponentOutput, Box<dyn std::error::Error>> {
    scripted_component_get(
        Response {
            status: 200,
            headers: vec![],
            body: body.as_bytes().to_vec(),
        },
        "gh.pull-request.diff",
        typed_diff(flags),
        "/repos/octo/hello/pulls/7",
    )
}

#[test]
fn a_typed_pr_diff_prints_githubs_diff_byte_for_byte_and_name_only_prints_one_path_a_line()
-> Result<(), Box<dyn std::error::Error>> {
    let two = [diff_file("src/one.rs", 3), diff_file("docs/two.md", 2)].concat();
    let unterminated = format!("{two}\\ No newline at end of file");
    let patch = format!("From 0 Mon Sep 17 00:00:00 2001\nSubject: x\n\n{two}-- \n2.43.0\n\n");
    for (flags, body, stdout) in [
        (&[][..], two.as_str(), two.as_str()),
        (&[], &unterminated, &unterminated),
        (&[], "", ""),
        (&["--patch"], &patch, &patch),
        (&["--name-only"], &two, "src/one.rs\ndocs/two.md\n"),
        (&["--name-only", "--exclude", "*.md"], &two, "src/one.rs\n"),
    ] {
        let output = typed_diff_output(flags, body)?;
        assert_eq!(output.status, 0, "{flags:?}: {}", output.stderr);
        assert_eq!(output.stderr, "", "{flags:?}");
        assert_eq!(String::from_utf8(output.stdout)?, stdout, "{flags:?}");
    }
    Ok(())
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
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].uri, "https://api.github.com/repos/o/r/pulls/7");
    assert!(
        !requests[0]
            .headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case("authorization"))
    );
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
    let harness =
        Harness::<Gh>::get(component()).http(HttpScript::new("localhost", "GET", response));
    let base = format!("{}/gh", harness.origin().expect("script origin"));
    let output = harness
        .settings(json!({"baseUrl": base}))
        .call(capability, input)?;
    assert_eq!(output.http_calls.len(), 1);
    let request = output.http_request.as_ref().expect("recorded request");
    assert_eq!(request.method, "GET");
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
    assert_eq!(output.status, 3);
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        "GitHub API quota used up for this account (core bucket, limit 5000). It refills at 19:28:20Z, in 4m 38s.\n"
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
    assert_ne!(output.status, 0);
    assert_eq!(
        output.stderr,
        "credential lacks a permission this call needs; GitHub accepts: contents=read\n"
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
    assert_ne!(output.status, 0);
    assert_eq!(
        output.stderr,
        "credential lacks a scope; GitHub accepts: repo; credential has: read:org\n"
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
    assert_ne!(output.status, 0);
    assert_eq!(output.stderr.len(), 4097);
    assert!(
        output
            .stderr
            .starts_with("credential lacks a permission this call needs; GitHub accepts: ")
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
        assert_ne!(output.status, 0);
        assert_eq!(
            output.stderr,
            "credential lacks a scope; GitHub accepts: repo; credential has: not reported\n"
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
    assert_ne!(output.status, 0);
    assert_eq!(
        output.stderr,
        "not found, or not visible to this credential\n"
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
    assert_ne!(output.status, 0);
    assert_eq!(
        output.stderr,
        "credential rejected: expired, revoked or malformed\n"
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
                        "search": {"limit": 30, "remaining": 29, "reset": 1791850000}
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
    assert_ne!(output.status, 0);
    assert_eq!(
        output.stderr,
        "credential is not permitted to make this call\n"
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
