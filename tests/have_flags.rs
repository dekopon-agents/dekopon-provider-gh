#![cfg(test)]

#[path = "support/component.rs"]
mod component_harness;
#[path = "support/guides.rs"]
mod guides;
use base64::Engine as _;
use component_harness::{invoke_under, invoke_with_stdin, registry};
use dekopon_capability::ExecutionConstraints;
use dekopon_gh_provider::Gh;
use dekopon_provider_sdk::{CommandRunOutcome, provider, provider::Response};
use dekopon_provider_sdk_testkit::{Harness, HttpScript};
use serde_json::{Value, json};

fn component() -> std::path::PathBuf {
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("DEKOPON_PROVIDER_COMPONENT must name the freshly built component")
        .into()
}

async fn invoke(id: &str, input: Value, steps: Vec<Value>) -> (u8, String, Vec<u8>) {
    invoke_with_stdin(id, input, steps, None).await
}

fn exchange(path: &str, method: &str, body: Value, response: Value) -> Value {
    let (path, query) = path
        .split_once('?')
        .map_or((path, None), |(path, query)| (path, Some(query)));
    json!({"request":{"method":method,"path":path,"query":query,"headers":{"accept":"application/vnd.github+json"},"body": if body.is_null() { Value::Null } else { json!({"json":body}) }},"response":{"status":200,"headers":{},"body":{"json":response}}})
}

async fn filtered(
    words: &[&str],
    steps: Vec<Value>,
    stdin: Option<Vec<u8>>,
) -> (u8, String, Vec<u8>) {
    let args: Vec<_> = words.iter().map(|s| s.to_string()).collect();
    let proposal = registry()
        .await
        .run_command("gh", &args, stdin.is_some())
        .await
        .expect("parse");
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = proposal
    else {
        panic!("expected a proposal for {args:?}, got {proposal:?}")
    };
    invoke_with_stdin(capability.as_str(), input, steps, stdin).await
}

#[tokio::test]
async fn fresh_instances_parse_only_the_current_arguments_and_stdin_state() {
    let registry = registry().await;
    for (command, piped) in [
        (
            "pr view 13 -R north/river --secret drn:secret:example/github/reader",
            false,
        ),
        ("pr view 77 -R south/hill", false),
        ("pr view 13 -R north/river", false),
        ("pr create -R acme/widgets", false),
        ("api graphql --input -", true),
        ("api graphql --input -", false),
    ] {
        let argv: Vec<_> = command.split_whitespace().map(str::to_owned).collect();
        let outcome = registry
            .run_command("gh", &argv, piped)
            .await
            .expect("parse");
        assert_eq!(outcome, provider::command::<Gh>(&argv, piped), "{command}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn release_list_and_ls_show_one_short_page_in_service_order_using_publication_times() {
    let rows = json!([
        {"tag_name":"v2-rc","created_at":"2026-01-02T00:00:00Z","published_at":"2026-03-11T12:34:56Z","draft":false,"prerelease":true,"body":"notes","assets":[{"name":"file"}]},
        {"tag_name":"next","created_at":"2026-01-03T00:00:00Z","published_at":null,"draft":true,"prerelease":false},
        {"tag_name":"v1","created_at":"2026-01-01T00:00:00Z","published_at":"2026-01-25T01:02:03Z","draft":false,"prerelease":false}
    ]);
    let selected = json!([
        {"tagName":"v2-rc","publishedAt":"2026-03-11T12:34:56Z"},
        {"tagName":"next","publishedAt":null},
        {"tagName":"v1","publishedAt":"2026-01-25T01:02:03Z"}
    ]);
    let mut step = exchange(
        "/repos/example/widget/releases?per_page=11",
        "GET",
        Value::Null,
        rows.clone(),
    );
    step["response"]["headers"]["link"] =
        json!(r#"<https://api.github.com/repositories/1/releases?page=2>; rel="next""#);
    let args = [
        "release",
        "list",
        "-R",
        "example/widget",
        "-L",
        "11",
        "--json",
        "tagName,publishedAt",
    ];
    let notice = "showing the first 3 releases; there are more\n";
    let (status, stderr, stdout) = filtered(&args, vec![step.clone()], None).await;
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(serde_json::from_slice::<Value>(&stdout).unwrap(), selected);
    assert_eq!(stderr, notice);
    let (status, stderr, stdout) = filtered(
        &[
            "release",
            "--repo",
            "example/widget",
            "ls",
            "--limit",
            "11",
            "--json",
            "tagName,publishedAt,isDraft,isPrerelease",
            "-q",
            ".[] | select(.isDraft == false) | [.tagName,.publishedAt,.isPrerelease] | @tsv",
        ],
        vec![step.clone()],
        None,
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(stderr, notice);
    assert_eq!(
        stdout,
        b"v2-rc\t2026-03-11T12:34:56Z\ttrue\nv1\t2026-01-25T01:02:03Z\tfalse\n"
    );
    let (status, stderr, stdout) = filtered(
        &args[..4],
        vec![exchange(
            "/repos/example/widget/releases?per_page=30",
            "GET",
            Value::Null,
            rows,
        )],
        None,
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        stdout,
        b"v2-rc\t2026-03-11T12:34:56Z\tPre-release\nnext\t-\tDraft\nv1\t2026-01-25T01:02:03Z\n"
    );

    let (status, stderr, stdout) = invoke(
        "gh.release.list",
        json!({"owner":"example","repo":"widget","limit":11}),
        vec![step],
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(stderr, "");
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!({
            "releases":[
                {"tagName":"v2-rc","publishedAt":"2026-03-11T12:34:56Z","isDraft":false,"isPrerelease":true},
                {"tagName":"next","publishedAt":null,"isDraft":true,"isPrerelease":false},
                {"tagName":"v1","publishedAt":"2026-01-25T01:02:03Z","isDraft":false,"isPrerelease":false}
            ],
            "note":notice.trim_end()
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn release_list_keeps_refusals_and_rate_limits_and_never_retries() {
    for (http, limit, status, reason) in [
        (
            403,
            "100",
            3,
            "HTTP 403: GitHub refused this call. GitHub says: Blocked by policy",
        ),
        (429, "1", 75, "Wait 60 s"),
    ] {
        let mut step = exchange(
            &format!("/repos/example/widget/releases?per_page={limit}"),
            "GET",
            Value::Null,
            json!({"message":"Blocked by policy"}),
        );
        step["response"]["status"] = json!(http);
        if http == 429 {
            step["response"]["headers"]["retry-after"] = json!("60");
        }
        let (actual, stderr, stdout) = filtered(
            &["release", "list", "-R", "example/widget", "-L", limit],
            vec![step],
            None,
        )
        .await;
        assert_eq!(actual, status, "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
        assert!(stdout.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oversized_release_page_suggests_a_smaller_limit_unless_already_at_one() {
    let broker: Value = serde_yaml_ng::from_str(
        &include_str!("../examples/pr-summarizer-linter/broker.yaml").replace("#release ", ""),
    )
    .unwrap();
    let grant: ExecutionConstraints = serde_json::from_value(
        broker["capabilities"]["gh"]["capabilities"]["gh.release.list"]["constraints"].clone(),
    )
    .unwrap();
    let http = grant.http.as_ref().unwrap();
    assert_eq!(http.max_requests, 1);
    assert_eq!(http.allowed_methods, ["GET"]);
    for (limit, message) in [
        (11, "Release page exceeds the response limit. Try -L 5.\n"),
        (
            1,
            "Even one release exceeds the response limit. Check the repository's releases page.\n",
        ),
    ] {
        let step = exchange(
            &format!("/repos/example/widget/releases?per_page={limit}"),
            "GET",
            Value::Null,
            json!([{"tag_name":"v1","published_at":null,"draft":true,"prerelease":false,"body":"x".repeat(2 * 1024 * 1024)}]),
        );
        let (status, stderr, stdout) = invoke_under(
            grant.clone(),
            "gh.release.list",
            json!({"owner":"example","repo":"widget","limit":limit,"_cliOutput":"tagName"}),
            vec![step],
            None,
            true,
        )
        .await;
        assert_eq!(status, 3, "{stderr}");
        assert_eq!(stderr, message);
        assert!(stdout.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn jq_prints_each_result_and_distinguishes_filter_failures_from_request_failures() {
    let pull = json!({"number":7,"title":"Review","state":"open","draft":false,"merged":false,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","head":{"ref":"feature","sha":"a".repeat(40)},"base":{"ref":"main","sha":"c".repeat(40)}});
    for (args, path, body) in [
        (
            vec![
                "pr",
                "view",
                "7",
                "-R",
                "octo/hello",
                "--json",
                "title",
                "--jq",
            ],
            "/repos/octo/hello/pulls/7",
            pull,
        ),
        (
            vec!["api", "user", "-q"],
            "/user",
            json!({"login":"octo","title":"Review"}),
        ),
    ] {
        let step = exchange(path, "GET", Value::Null, body);
        let mut words = args;
        words.push(r#".title, .number, 1.25, true, false, {title}, [.title, null, 4/2], empty"#);
        let (status, stderr, stdout) = filtered(&words, vec![step.clone()], None).await;
        assert_eq!(status, 0, "{stderr}");
        assert_eq!(
            stdout,
            b"Review\n\n1.25\ntrue\nfalse\n{\"title\":\"Review\"}\n[\"Review\",null,2]\n"
        );
        words.pop();
        for (expr, detail) in [
            (". |", "byte 3 near \"\": expected term"),
            ("", "byte 0 near \"\": expected term"),
            ("env", "byte 0 near \"env\": undefined filter"),
            (". | now", "byte 4 near \"now\": undefined filter"),
            ("unknown", "byte 0 near \"unknown\": undefined filter"),
        ] {
            words.push(expr);
            let (status, stderr, stdout) = filtered(&words, vec![], None).await;
            assert_eq!(status, 2, "{stderr}");
            assert_eq!(
                stderr,
                format!("failed to parse jq expression at {detail}\n")
            );
            assert!(stdout.is_empty());
            words.pop();
        }
        words.push(".title, ([] | .a)");
        let (status, stderr, stdout) = filtered(&words, vec![step.clone()], None).await;
        assert_eq!(status, 3, "{stderr}");
        assert_eq!(stdout, b"Review\n");
        assert_eq!(
            stderr,
            "GitHub answered and the request worked; only the --jq filter failed: cannot index [] with \"a\"\n"
        );
        let mut failed = step;
        failed["response"]["status"] = json!(404);
        let result = filtered(&words, vec![failed.clone()], None).await;
        assert_eq!(result.0, 3);
        assert_eq!(
            result,
            filtered(&words[..words.len() - 2], vec![failed], None).await
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn jq_formats_pull_requests_as_escaped_tsv_rows() {
    let args = [
        "pr",
        "list",
        "-R",
        "octo/hello",
        "--json",
        "number,title",
        "--jq",
        ".[] | [.number,.title] | @tsv",
    ];
    let pull = |number, title: &str| {
        json!({
            "number":number,"title":title,"state":"open","head":{"ref":"topic","sha":"a".repeat(40)},
            "base":{"ref":"main","sha":"b".repeat(40)},"created_at":"2026-01-01T00:00:00Z",
            "updated_at":"2026-01-02T00:00:00Z"
        })
    };
    let step = exchange(
        "/repos/octo/hello/pulls?state=open&page=1&per_page=30",
        "GET",
        Value::Null,
        json!([pull(7, "a\tb\r\nc\\d"), pull(8, "Ship")]),
    );
    let (status, stderr, stdout) = filtered(&args, vec![step], None).await;
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(stdout, b"7\ta\\tb\\r\\nc\\\\d\n8\tShip\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn jq_formats_csv_inside_interpolation_and_rejects_nested_fields() {
    let args = [
        "api",
        "user",
        "-q",
        r#""row: \([.login, .name, "", null, false, 4/2] | @csv)", ([{}] | @csv)"#,
    ];
    let step = exchange(
        "/user",
        "GET",
        Value::Null,
        json!({"login":"octo","name":"a,\"b\"\nc"}),
    );
    let (status, stderr, stdout) = filtered(&args, vec![step], None).await;
    assert_eq!(stdout, b"row: \"octo\",\"a,\"\"b\"\"\nc\",\"\",,false,2\n");
    assert_eq!(status, 3, "{stderr}");
    assert_eq!(
        stderr,
        "GitHub answered and the request worked; only the --jq filter failed: cannot use {} as a CSV field\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn jq_does_not_print_a_partial_array_when_a_result_has_no_json_form() {
    let step = exchange("/user", "GET", Value::Null, json!({"login":"octo"}));
    let (status, stderr, stdout) =
        filtered(&["api", "user", "-q", ".login, [1, nan]"], vec![step], None).await;
    assert_eq!(status, 3, "{stderr}");
    assert_eq!(stdout, b"octo\n");
    assert!(stderr.contains("NaN has no JSON form"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn jq_filters_all_five_rest_routes_without_changing_their_requests() {
    let branch = json!({"name":"main","commit":{"sha":"a".repeat(40)},"protected":false});
    for (route, response, expr) in [
        ("user", json!({"login":"main"}), ".login"),
        ("users/main", json!({"login":"main"}), ".login"),
        ("repos/octo/hello/branches", json!([branch]), ".[0].name"),
        ("repos/octo/hello/branches/main", branch, ".name"),
        (
            "repos/octo/hello/commits/main",
            json!({"sha":"a".repeat(40),"commit":{"message":"main"}}),
            ".commit.message",
        ),
    ] {
        let step = exchange(&format!("/{route}"), "GET", Value::Null, response);
        let (status, stderr, stdout) =
            filtered(&["api", route, "--jq", expr], vec![step], None).await;
        assert_eq!(status, 0, "{stderr}");
        assert_eq!(stdout, b"main\n");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn jq_preserves_graphql_errors_and_warns_after_a_mutation_only_when_the_filter_failed() {
    let body = json!({"query":"mutation { change }"});
    let args = [
        "api",
        "graphql",
        "--input",
        "-",
        "--jq",
        ".data.change, ([] | .a)",
    ];
    let send = |response| {
        filtered(
            &args,
            vec![exchange("/graphql", "POST", body.clone(), response)],
            Some(body.to_string().into_bytes()),
        )
    };
    let (status, stderr, stdout) = send(json!({"data":{"change":true}})).await;
    assert_eq!(status, 3, "{stderr}");
    assert_eq!(stdout, b"true\n");
    assert_eq!(
        stderr,
        "GitHub answered and the request worked; only the --jq filter failed: cannot index [] with \"a\"\nThe mutation was sent before the filter ran; sending it again would do it twice.\n"
    );
    let envelope = json!({"data":null,"errors":[{"message":"denied"}]});
    let (status, stderr, stdout) = send(envelope.clone()).await;
    assert_eq!(status, 3);
    assert_eq!(stderr, "GitHub GraphQL: denied\n");
    assert_eq!(stdout, format!("{envelope}\n").as_bytes());
    let (status, stderr, stdout) = filtered(
        &[
            "api",
            "graphql",
            "-f",
            "query=mutation { change }",
            "--jq",
            "[",
        ],
        vec![],
        None,
    )
    .await;
    assert_eq!(status, 2);
    assert!(
        stderr.contains("failed to parse jq expression") && stderr.contains("unclosed"),
        "{stderr}"
    );
    assert!(stdout.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_have_flags_replay_through_production_capabilities_with_exact_requests() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cassettes");
    let cases: Value =
        serde_json::from_slice(&std::fs::read(root.join("have-flags.json")).expect("cases"))
            .expect("JSON cases");
    let mut covered = std::collections::BTreeSet::new();
    for case in cases.as_array().expect("case array") {
        let mut steps = case["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|name| {
                let name = name.as_str().expect("filename");
                covered.insert(name.to_owned());
                let mut exchange: Value = serde_json::from_slice(
                    &std::fs::read(root.join("gh").join(name)).expect("recording"),
                )
                .expect("exchange");
                if name == "0028-GET-search-code.json" {
                    exchange["request"]["headers"]["accept"] =
                        json!("application/vnd.github.text-match+json");
                }
                exchange
            })
            .collect::<Vec<_>>();
        if case["capability"] == "gh.pull-request.diff" {
            let made_up = serde_json::to_string(&guides::lookup(&[""], &[]))
                .expect("lookup")
                .replace(
                    "/repos/octo/hello/pulls/7",
                    steps[0]["request"]["path"].as_str().expect("path"),
                )
                .replace("\"octo\"", "\"dekopon-agents\"")
                .replace("\"hello\"", "\"gh-parity-scratch\"");
            steps.extend(serde_json::from_str::<Vec<Value>>(&made_up).expect("lookup"));
        }
        let id = case["capability"].as_str().expect("id");
        let comment = id.starts_with("gh.issue.comment-");
        if comment {
            for broken in [
                json!({"text":"{"}),
                json!({"json":{"data":{
                    "updateIssueComment":{"issueComment":{"id":"wrong"}},
                    "deleteIssueComment":null,
                    "addComment":{"commentEdge":{"node":{"id":""}}}
                }}}),
            ] {
                let mut failed = steps.clone();
                failed[1]["response"]["body"] = broken;
                assert_unknown(id, case["input"].clone(), failed).await;
            }
        }
        let (status, stderr, stdout) = invoke(id, case["input"].clone(), steps).await;
        assert_eq!(
            status,
            case["status"].as_u64().unwrap_or(0) as u8,
            "{}: {stderr}",
            case["name"]
        );
        if comment {
            let receipt: Value = serde_json::from_slice(&stdout).expect("comment receipt");
            let expected = match case["name"].as_str().expect("name") {
                "create last comment" | "issue comment on merged PR" => Some(json!("created")),
                "edit-or-create existing comment" => Some(json!("edited")),
                _ => None,
            };
            assert_eq!(receipt.get("action"), expected.as_ref());
        }
        if case["status"] == 3 {
            assert_eq!(
                stderr,
                "GitHub found nothing and says its own search was incomplete, so this does not show that the words are absent. The same search will most likely say the same again. Clone the repository and search the files: `git clone https://github.com/dekopon-agents/gh-parity-scratch`, then `rg -i parity gh-parity-scratch`. This skips folders starting with a dot. If `gh-parity-scratch/.github` exists, also run `rg -i parity gh-parity-scratch/.github`.\n"
            );
            assert!(stdout.is_empty());
        }
        if case["name"] == "search issues" {
            let rows: Value = serde_json::from_slice(&stdout).expect("results");
            for row in rows.as_array().expect("array") {
                assert_eq!(
                    row["repository"]["nameWithOwner"],
                    "dekopon-agents/gh-parity-scratch"
                );
            }
            assert!(
                rows.as_array().expect("array").is_empty(),
                "the literal nonexistent label cannot broaden scope"
            );
        }
    }
    for path in std::fs::read_dir(root.join("gh")).expect("recordings") {
        let name = path.expect("path").file_name().into_string().expect("name");
        assert!(
            name.starts_with("0001-") || covered.contains(&name),
            "unreplayed exchange {name}"
        );
    }
}

#[test]
fn every_recording_redacts_authorization_and_token_windows() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cassettes");
    let token = std::env::var("GH_CASSETTE_TOKEN").ok();
    for entry in std::fs::read_dir(root.join("gh")).expect("recordings") {
        let path = entry.expect("path").path();
        let bytes = std::fs::read(path).expect("recorded bytes");
        let value: Value = serde_json::from_slice(&bytes).expect("recorded JSON");
        for side in ["request", "response"] {
            for (name, value) in value[side]["headers"].as_object().expect("headers") {
                if name.eq_ignore_ascii_case("authorization") {
                    assert_eq!(value, "[redacted]");
                }
            }
        }
        if let Some(token) = &token {
            assert!(
                !token
                    .as_bytes()
                    .windows(8)
                    .any(|window| bytes.windows(8).any(|recorded| recorded == window)),
                "recording contains credential bytes"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_line_items_and_oversized_reviews_refuse_before_any_request() {
    let mut base = json!({"owner":"octo","repo":"hello","number":7,"comments":[{"path":"src/lib.rs","line":2,"body":"review"}]});
    for item in [
        json!({"path":"../lib.rs","line":2,"body":"review"}),
        json!({"path":"lib.rs","line":0,"body":"review"}),
        json!({"path":"lib.rs","line":2,"startLine":2,"body":"review"}),
        json!({"path":"lib.rs","line":2,"side":"UP","body":"review"}),
        json!({"path":"lib.rs","line":2,"body":""}),
    ] {
        base["comments"] = json!([item]);
        let (status, stderr, stdout) =
            invoke("gh.pull-request.comment", base.clone(), vec![]).await;
        assert_eq!(status, 2);
        assert_eq!(stderr, "input does not match the capability contract\n");
        assert!(stdout.is_empty());
    }
    base["comments"] = json!(
        (0..5)
            .map(|_| json!({"path":"lib.rs","line":2,"body":"x".repeat(4096)}))
            .collect::<Vec<_>>()
    );
    let (status, stderr, stdout) = invoke("gh.pull-request.comment", base, vec![]).await;
    assert_eq!(status, 2);
    assert_eq!(stderr, "the review request would exceed 16384 bytes\n");
    assert!(stdout.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_heads_refuse_rest_reviews_and_line_comments_after_one_get() {
    let pull = json!({"number":7,"title":"Moved","state":"open","draft":false,"merged":false,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","head":{"ref":"feature","sha":"a".repeat(40)},"base":{"ref":"main","sha":"c".repeat(40)}});
    for (id, extra) in [
        ("gh.pull-request.comment", json!({"body":"review"})),
        ("gh.pull-request.request-changes", json!({"body":"review"})),
        (
            "gh.pull-request.comment",
            json!({"comments":[{"path":"lib.rs","line":1,"body":"review"}]}),
        ),
    ] {
        let mut input =
            json!({"owner":"octo","repo":"hello","number":7,"expectedHeadSha":"b".repeat(40)});
        input
            .as_object_mut()
            .expect("input")
            .extend(extra.as_object().expect("extra").clone());
        let (status, stderr, stdout) = invoke(
            id,
            input,
            vec![exchange(
                "/repos/octo/hello/pulls/7",
                "GET",
                Value::Null,
                pull.clone(),
            )],
        )
        .await;
        assert_eq!(status, 1);
        assert_eq!(
            stderr,
            "the pull request head no longer matches expectedHeadSha\n"
        );
        assert!(stdout.is_empty());
    }
}

fn approval_lookup_exchange(state: &str, draft: bool) -> Value {
    exchange(
        "/graphql",
        "POST",
        json!({
            "query": "query PullForApproval($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { id number isDraft state headRefOid } } }",
            "variables": {"owner":"octo","name":"hello","number":7}
        }),
        json!({"data":{"repository":{"pullRequest":{
            "id":"PR_fixture","number":7,"state":state,"isDraft":draft,"headRefOid":"a".repeat(40)
        }}}}),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_review_approve_runs_two_graphql_posts_and_prints_the_pinned_review() {
    let argv = ["pr", "review", "7", "-R", "octo/hello", "--approve"].map(str::to_owned);
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &argv, false)
        .await
        .expect("rewrite approval")
    else {
        panic!("approval must propose a capability")
    };
    assert_eq!(capability.as_str(), "gh.pull-request.approve");
    let mut broken_lookup = approval_lookup_exchange("OPEN", false);
    broken_lookup["response"]["body"] = json!({"text":"{"});
    let failure = invoke(capability.as_str(), input.clone(), vec![broken_lookup]).await;
    assert_eq!(
        failure,
        (3, "endpoint returned an invalid resource\n".into(), vec![])
    );
    let steps = vec![
        approval_lookup_exchange("OPEN", false),
        exchange(
            "/graphql",
            "POST",
            json!({
                "query": "mutation ApprovePullRequest($pullRequestId: ID!, $commitOID: GitObjectID!, $body: String) { addPullRequestReview(input: {pullRequestId: $pullRequestId, commitOID: $commitOID, event: APPROVE, body: $body}) { pullRequestReview { fullDatabaseId state commit { oid } author { login } submittedAt } } }",
                "variables": {"pullRequestId":"PR_fixture","commitOID":"a".repeat(40)}
            }),
            json!({"data":{"addPullRequestReview":{"pullRequestReview":{
                "fullDatabaseId":"4242424242","state":"APPROVED","commit":{"oid":"a".repeat(40)},
                "author":{"login":"review-bot"},"submittedAt":"2026-08-16T00:00:00Z"
            }}}}),
        ),
    ];
    for broken in [
        json!({"text":"{"}),
        json!({"json":{"data":{"addPullRequestReview":null}}}),
    ] {
        let mut failed = steps.clone();
        failed[1]["response"]["body"] = broken;
        assert_unknown(capability.as_str(), input.clone(), failed).await;
    }
    let (status, stderr, stdout) = invoke(capability.as_str(), input, steps).await;
    assert_eq!(status, 0, "{stderr}");
    assert!(stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).expect("approval JSON"),
        json!({"reviewId":4242424242_u64,"state":"APPROVED","pullNumber":7,
            "headSha":"a".repeat(40),"author":"review-bot","submittedAt":"2026-08-16T00:00:00Z"})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn draft_closed_and_moved_approvals_refuse_after_only_the_graphql_query() {
    for (state, draft, message) in [
        (
            "OPEN",
            true,
            "the pull request is a draft; approving a draft is refused\n",
        ),
        (
            "CLOSED",
            false,
            "the pull request is closed or already merged\n",
        ),
        (
            "OPEN",
            false,
            "the pull request head no longer matches expectedHeadSha\n",
        ),
    ] {
        let (status, stderr, stdout) = invoke(
            "gh.pull-request.approve",
            json!({"owner":"octo","repo":"hello","number":7,"expectedHeadSha":"b".repeat(40)}),
            vec![approval_lookup_exchange(state, draft)],
        )
        .await;
        assert_eq!(status, 1);
        assert!(stdout.is_empty());
        assert_eq!(stderr, message);
    }
}

#[test]
fn each_search_and_list_flag_sends_one_exact_request_or_refuses_before_http() {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let cases: Value =
        serde_json::from_str(include_str!("have-flags-matrix.json")).expect("flag cases");
    for case in cases.as_array().expect("cases") {
        let argv = case["argv"]
            .as_array()
            .expect("argv")
            .iter()
            .map(|v| v.as_str().expect("word").to_owned())
            .collect::<Vec<_>>();
        let outcome = runtime
            .block_on(async { registry().await.run_command("gh", &argv, false).await })
            .expect("command");
        if case["status"] == 2 {
            let CommandRunOutcome::Failed { error } = outcome else {
                panic!("unexpected proposal for {argv:?}")
            };
            assert_eq!(error.code, "usage");
            assert_eq!(error.message, case["error"]);
            let (status, stderr, stdout) =
                runtime.block_on(invoke("gh.repo.list", case["input"].clone(), vec![]));
            assert_eq!(status, 2);
            assert_eq!(stderr, format!("{}\n", error.message));
            assert!(stdout.is_empty());
            continue;
        }
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = outcome
        else {
            panic!("{} did not propose: {outcome:?}", case["name"])
        };
        assert_eq!(
            capability.as_str(),
            case["capability"].as_str().expect("id"),
            "{}",
            case["name"]
        );
        assert_eq!(input, case["input"], "{}", case["name"]);
        let response = if case["search"] == true {
            json!({"total_count":0,"incomplete_results":false,"items":[]})
        } else {
            json!([])
        };
        let harness = Harness::<Gh>::get(component()).http(HttpScript::new(
            "localhost",
            "GET",
            Response {
                status: 200,
                headers: vec![],
                body: serde_json::to_vec(&response).expect("response"),
            },
        ));
        let base = format!("{}/prefix", harness.origin().expect("origin"));
        let output = harness
            .settings(json!({"baseUrl":base}))
            .call(capability.as_str(), input)
            .expect("component invocation");
        assert_eq!(output.status, 0, "{}: {}", case["name"], output.stderr);
        assert_eq!(output.http_calls.len(), 1, "{}", case["name"]);
        let request = output.http_request.expect("request");
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.uri,
            format!("{base}{}", case["path"].as_str().expect("path")),
            "{}",
            case["name"]
        );
        assert!(
            !request
                .headers
                .iter()
                .any(|header| header.name.eq_ignore_ascii_case("authorization"))
        );
    }
}

const COMMENTS_REFUSAL: &str = "with --json, ask for comments as a field: --json comments";
const OR_REFUSAL: &str = r#"the word "or" isn't allowed in the query: GitHub reads it as an operator that could widen the search. Search for each side by itself"#;

#[tokio::test(flavor = "multi_thread")]
async fn direct_refusals_name_the_query_or_field_rule_before_http() {
    for (id, input, expected) in [
        (
            "gh.search.code",
            json!({"owner":"o","query":"x org:other"}),
            "org: isn't allowed in the query; use -R OWNER/REPO or --owner",
        ),
        (
            "gh.issue.list",
            json!({"owner":"o","repo":"r","search":"owner:other"}),
            "owner: isn't allowed in the query; use -R OWNER/REPO",
        ),
        (
            "gh.pull-request.list",
            json!({"owner":"o","repo":"r","search":"x or y"}),
            OR_REFUSAL,
        ),
        (
            "gh.search.prs",
            json!({"owner":"o","locked":false}),
            "gh search prs can't search for unlocked pull requests",
        ),
        (
            "gh.issue.read",
            json!({"owner":"o","repo":"r","number":7,"comments":true,"_cliOutput":"title"}),
            COMMENTS_REFUSAL,
        ),
        (
            "gh.pull-request.read",
            json!({"owner":"o","repo":"r","number":7,"comments":true,"_cliOutput":"title"}),
            COMMENTS_REFUSAL,
        ),
        (
            "gh.pull-request.read-linked",
            json!({"owner":"o","repo":"r","number":7,"comments":true,"_cliOutput":"commits"}),
            COMMENTS_REFUSAL,
        ),
    ] {
        let (status, stderr, stdout) = invoke(id, input, vec![]).await;
        assert_eq!((status, stderr), (2, format!("{expected}\n")), "{id}");
        assert!(stdout.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bodies_at_the_byte_limit_pass_and_refusals_distinguish_complete_and_bounded_reads() {
    let body = "é".repeat(2048);
    let mut post = exchange(
        "/repos/o/r/issues/7/comments",
        "POST",
        json!({"body":body}),
        json!({"id":8,"user":{"login":"dev"},"created_at":"2026-01-01T00:00:00Z"}),
    );
    post["response"]["status"] = json!(201);
    let comment = ["issue", "comment", "7", "-R", "o/r", "-F", "-"];
    let (status, stderr, _) = filtered(&comment, vec![post], Some(body.as_bytes().to_vec())).await;
    assert_eq!(status, 0, "{stderr}");
    let over = body + "x";
    for (id, input) in [
        (
            "gh.issue.comment",
            json!({"owner":"o","repo":"r","number":7,"body":over}),
        ),
        (
            "gh.pull-request.comment",
            json!({"owner":"o","repo":"r","number":7,"body":over}),
        ),
        (
            "gh.pull-request.comment",
            json!({"owner":"o","repo":"r","number":7,"comments":[{"path":"file","line":1,"body":over}]}),
        ),
        (
            "gh.pull-request.merge",
            json!({"owner":"o","repo":"r","number":7,"mergeMethod":"merge","body":over}),
        ),
        (
            "gh.content.write",
            json!({"owner":"o","repo":"r","branch":"topic","path":"file","message":"Add file","mode":"create","body":over}),
        ),
    ] {
        let (status, stderr, stdout) = invoke(id, input, vec![]).await;
        assert_eq!(
            (status, stderr.as_str()),
            (2, "body is 4097 bytes; the limit is 4096\n"),
            "{id}"
        );
        assert!(stdout.is_empty());
    }
    for args in [
        &comment[..],
        &["pr", "review", "7", "-R", "o/r", "--comment", "-F", "-"],
        &["pr", "merge", "7", "-R", "o/r", "--merge", "-F", "-"],
        &[
            "repo",
            "write-file",
            "file",
            "-R",
            "o/r",
            "--branch",
            "topic",
            "--message",
            "Add file",
            "--create",
            "--body-file",
            "-",
        ],
    ] {
        let (status, stderr, stdout) = filtered(args, vec![], Some(vec![b'x'; 6210])).await;
        assert_eq!(
            (status, stderr.as_str()),
            (2, "body is at least 4097 bytes; the limit is 4096\n"),
            "{args:?}"
        );
        assert!(stdout.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dispatch_refusals_preserve_exact_messages_and_never_propose_http_authority() {
    let long_body = "é".repeat(3105);
    let long_query = "x".repeat(513);
    let cases = [
        (
            vec![
                "pr", "merge", "7", "-R", "o/r", "--merge", "--body", &long_body,
            ],
            "body is 6210 bytes; the limit is 4096",
        ),
        (
            vec!["search", "code", "-R", "o/r", &long_query],
            "the query is 513 bytes with its flags; the limit is 512",
        ),
        (
            vec![
                "search",
                "prs",
                "-R",
                "o/r",
                &long_query[..503],
                "--label",
                "x",
            ],
            "the query is 513 bytes with its flags; the limit is 512",
        ),
        (
            vec!["issue", "list", "-R", "o/r", "--search", &long_query],
            "the query is 513 bytes with its flags; the limit is 512",
        ),
        (
            vec!["search", "prs", "-R", "o/r", "--locked=false"],
            "gh search prs can't search for unlocked pull requests",
        ),
        (
            vec![
                "issue",
                "view",
                "7",
                "-R",
                "o/r",
                "--comments",
                "--json",
                "title",
            ],
            COMMENTS_REFUSAL,
        ),
        (
            vec!["issue", "view", "7", "-R", "o/r", "-c", "--json", "title"],
            COMMENTS_REFUSAL,
        ),
        (
            vec![
                "pr",
                "view",
                "7",
                "-R",
                "o/r",
                "--comments",
                "--json",
                "state",
            ],
            "with --json, ask for comments as a field: --json comments",
        ),
        (
            vec![
                "pr",
                "view",
                "7",
                "-R",
                "o/r",
                "--comments",
                "--json",
                "title",
            ],
            COMMENTS_REFUSAL,
        ),
        (
            vec![
                "pr",
                "view",
                "7",
                "-R",
                "o/r",
                "--comments",
                "--json",
                "commits",
            ],
            COMMENTS_REFUSAL,
        ),
        (vec!["search", "prs", "-R", "o/r", "a OR"], OR_REFUSAL),
        (
            vec!["search", "code", "-R", "o/r", "a\nb"],
            "gh search: query cannot contain control characters",
        ),
        (
            vec!["search", "issues", "-R", "o/r", r#""a or b""#],
            OR_REFUSAL,
        ),
        (
            vec!["search", "code", "-R", "o/r", "REPO:other/r"],
            "repo: isn't allowed in the query; use -R OWNER/REPO or --owner",
        ),
        (
            vec!["search", "issues", "--owner", "o", "org:other"],
            "org: isn't allowed in the query; use -R OWNER/REPO or --owner",
        ),
        (
            vec!["search", "repos", "--owner", "o", "user:other"],
            "user: isn't allowed in the query; use --owner",
        ),
        (
            vec!["search", "commits", "--owner", "o", "owner:other"],
            "owner: isn't allowed in the query; use -R OWNER/REPO or --owner",
        ),
        (
            vec!["issue", "comment", "7", "-R", "o/r", "--delete-last"],
            "gh issue comment: --delete-last requires --yes",
        ),
        (
            vec!["issue", "comment", "7", "-R", "o/r", "--create-if-none"],
            "gh issue comment: --create-if-none requires --edit-last",
        ),
        (
            vec![
                "issue",
                "comment",
                "7",
                "-R",
                "o/r",
                "--edit-last",
                "--delete-last",
                "--yes",
            ],
            "gh issue comment: --edit-last and --delete-last cannot be used together",
        ),
        (
            vec!["issue", "comment", "7", "-R", "o/r", "--yes", "--body", "x"],
            "gh issue comment: --yes requires --delete-last",
        ),
        (
            vec![
                "issue",
                "comment",
                "7",
                "-R",
                "o/r",
                "--delete-last",
                "--yes",
                "--body",
                "x",
            ],
            "gh issue comment: --delete-last and --body cannot be used together",
        ),
        (
            vec![
                "issue",
                "comment",
                "7",
                "-R",
                "o/r",
                "--delete-last",
                "--yes",
                "--body-file",
                "-",
            ],
            "gh issue comment: --delete-last and --body-file cannot be used together",
        ),
        (
            vec!["repo", "list", "o", "--visibility", "private"],
            "gh repo list reads public repositories only",
        ),
        (
            vec!["repo", "list", "o", "--source", "--fork"],
            "gh repo list: --source and --fork cannot be used together",
        ),
        (
            vec!["repo", "list", "o", "--archived", "--no-archived"],
            "gh repo list: --archived and --no-archived cannot be used together",
        ),
        (
            vec!["repo", "list", "o", "--private", "--public"],
            "gh repo list: --private and --public cannot be used together",
        ),
        (
            vec!["repo", "list", "o", "--visibility", "private", "--private"],
            "gh repo list: --visibility and --private cannot be used together",
        ),
        (
            vec!["repo", "list", "o", "--visibility", "public", "--public"],
            "gh repo list: --visibility and --public cannot be used together",
        ),
        (
            vec!["pr", "diff", "7", "-R", "o/r", "--patch", "--name-only"],
            "gh pr diff: --patch and --name-only cannot be used together",
        ),
        (
            vec!["pr", "diff", "7", "-R", "o/r", "--exclude", "["],
            "gh pr diff --exclude: invalid value",
        ),
        (
            vec!["pr", "list", "-R", "o/r", "--search", "repo:elsewhere/repo"],
            "repo: isn't allowed in the query; use -R OWNER/REPO",
        ),
        (
            vec!["issue", "list", "-R", "o/r", "-S", "term OR other"],
            OR_REFUSAL,
        ),
        (
            vec!["pr", "list", "-R", "o/r", "--assignee", "bad/login"],
            "gh pr list --assignee: invalid value",
        ),
        (
            vec!["issue", "list", "-R", "o/r", "--label", "bad\"label"],
            "gh issue list --label: invalid value",
        ),
        (
            vec![
                "search",
                "repos",
                "term",
                "--owner",
                "o",
                "--created",
                "2020-02-30",
            ],
            "gh search repos --created: invalid value",
        ),
        (
            vec!["search", "repos", "term", "--owner", "o", "--stars", ">=x"],
            "gh search repos --stars: invalid value",
        ),
        (
            vec!["search", "commits", "term", "-R", "o/r", "--hash", "xyz"],
            "gh search commits --hash: invalid value",
        ),
        (
            vec![
                "pr",
                "review",
                "7",
                "-R",
                "o/r",
                "--approve",
                "--match-head-commit",
                "bad",
            ],
            "gh pr review --match-head-commit: invalid value",
        ),
        (
            vec!["pr", "checks", "7", "-R", "o/r", "--required"],
            "gh: --required is not supported: required-check data is GraphQL-only",
        ),
        (
            vec!["pr", "list", "-R", "o/r", "--author", "bad/login"],
            "gh: invalid author login",
        ),
        (
            vec![
                "pr",
                "list",
                "-R",
                "o/r",
                "--author",
                "octocat",
                "--app",
                "github-actions",
            ],
            "gh pr list: --author and --app cannot be used together",
        ),
        (
            vec![
                "issue",
                "list",
                "-R",
                "o/r",
                "--author",
                "octocat",
                "--app",
                "github-actions",
            ],
            "gh issue list: --author and --app cannot be used together",
        ),
        (
            vec![
                "search",
                "issues",
                "term",
                "-R",
                "o/r",
                "--search-type",
                "semantic",
                "--include-prs",
            ],
            "gh search issues: --search-type and --include-prs cannot be used together",
        ),
        (
            vec![
                "search",
                "issues",
                "term",
                "-R",
                "o/r",
                "--search-type",
                "hybrid",
                "--sort",
                "created",
            ],
            "gh search issues: --search-type and --sort cannot be used together",
        ),
        (
            vec![
                "search",
                "issues",
                "term",
                "-R",
                "o/r",
                "--search-type",
                "semantic",
                "--order",
                "asc",
            ],
            "gh search issues: --search-type and --order cannot be used together",
        ),
    ];
    let argv = [
        "pr",
        "list",
        "-R",
        "o/r",
        "--search",
        "repo:other/repo",
        "--app",
        "bad\"app",
    ]
    .map(str::to_owned);
    let CommandRunOutcome::Failed { error } = registry()
        .await
        .run_command("gh", &argv, false)
        .await
        .expect("rewrite")
    else {
        panic!("invalid app must refuse")
    };
    assert_eq!(error.message, "gh pr list --app: invalid value");
    for (argv, expected) in cases {
        let argv = argv.into_iter().map(str::to_owned).collect::<Vec<_>>();
        let CommandRunOutcome::Failed { error } = registry()
            .await
            .run_command("gh", &argv, true)
            .await
            .expect("command")
        else {
            panic!("must refuse {argv:?}")
        };
        assert_eq!(error.code, "usage");
        assert_eq!(provider::Code::USAGE.status().get(), 2);
        assert_eq!(error.message, expected, "{argv:?}");
    }
    for (argv, first) in [
        (
            vec!["pr", "list", "-R", "o/r", "--web", "--state", "bogus"],
            "error: invalid value 'bogus' for '--state <STATE>'",
        ),
        (
            vec!["repo", "list", "o", "--visibility", "bogus"],
            "error: invalid value 'bogus' for '--visibility <VALUE>'",
        ),
        (
            vec!["pr", "view", "7", "-R", "o/r", "--commments"],
            "error: unexpected argument '--commments' found",
        ),
        (
            vec!["pr", "create"],
            "error: name --base and --head because there is no local checkout; supply -R OWNER/REPO, --title and either --body or --body-file -",
        ),
        (
            vec![
                "repo",
                "read-file",
                "README.md",
                "-R",
                "o/r",
                "--output",
                "x",
            ],
            "error: unexpected argument '--output' found",
        ),
        (
            vec!["repo", "view", "o/r", "--branch", "main"],
            "error: unexpected argument '--branch' found",
        ),
        (
            vec![
                "pr",
                "merge",
                "7",
                "-R",
                "o/r",
                "--merge",
                "--author-email",
                "x@y",
            ],
            "error: unexpected argument '--author-email' found",
        ),
    ] {
        let argv = argv.into_iter().map(str::to_owned).collect::<Vec<_>>();
        let CommandRunOutcome::Rendered {
            stdout,
            stderr,
            status,
        } = registry()
            .await
            .run_command("gh", &argv, false)
            .await
            .expect("command")
        else {
            panic!("must render clap error {argv:?}")
        };
        assert_eq!(status, 2);
        assert!(stdout.is_empty());
        assert_eq!(stderr.lines().next(), Some(first));
        assert!(stderr.ends_with('\n'));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn searches_missing_a_scope_words_or_a_single_owner_name_what_to_add() {
    let scope = "gh search: name --owner or -R; there is no global search here";
    let code = "gh search code: add words to find; GitHub refuses a code search with only an owner or repository";
    let commits = "gh search commits: add words to find, or --author LOGIN; GitHub refuses a commit search with only an owner or repository";
    for (argv, expected) in [
        (
            "search prs fix repo:o/r",
            "repo: isn't allowed in the query; use -R OWNER/REPO or --owner",
        ),
        (
            "search issues fix org:o",
            "org: isn't allowed in the query; use -R OWNER/REPO or --owner",
        ),
        (
            "search repos fix user:o",
            "user: isn't allowed in the query; use --owner",
        ),
        (
            "search commits fix owner:o",
            "owner: isn't allowed in the query; use -R OWNER/REPO or --owner",
        ),
        (
            "search code fix REPO:o/r",
            "repo: isn't allowed in the query; use -R OWNER/REPO or --owner",
        ),
        ("search prs fix", scope),
        ("search issues fix", scope),
        ("search commits fix", scope),
        ("search code fix", scope),
        (
            "search repos fix",
            "gh search: name --owner; there is no global search here",
        ),
        ("search prs --json number", scope),
        ("search issues --state open", scope),
        ("search commits --author hubot", scope),
        ("search code", scope),
        (
            "search repos --json name",
            "gh search: name --owner; there is no global search here",
        ),
        ("search code --owner octo", code),
        ("search code -R octo/hello", code),
        ("search commits --owner octo", commits),
        ("search commits -R octo/hello", commits),
        (
            "search prs --owner octo --owner other",
            "gh search prs: a search here takes one owner; run it once for each owner",
        ),
        (
            "search issues bug --owner octo,other",
            "gh search issues: a search here takes one owner; run it once for each owner",
        ),
        (
            "search repos --owner octo --owner other",
            "gh search repos: a search here takes one owner; run it once for each owner",
        ),
        (
            "search code fix --owner octo --owner other",
            "gh search code: a search here takes one owner; run it once for each owner",
        ),
        (
            "search commits fix --owner octo --owner other -R octo/hello",
            "gh search commits: a search here takes one owner; run it once for each owner",
        ),
    ] {
        let words = argv
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let outcome = registry()
            .await
            .run_command("gh", &words, false)
            .await
            .expect("command");
        let CommandRunOutcome::Failed { error } = outcome else {
            panic!("{argv} must refuse: {outcome:?}")
        };
        assert_eq!(error.code, "usage", "{argv}");
        assert_eq!(error.message, expected, "{argv}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_code_and_commit_searches_without_words_refuse_before_http() {
    for (id, input) in [
        ("gh.search.code", json!({"owner":"octo","query":""})),
        ("gh.search.commits", json!({"owner":"octo","query":""})),
        (
            "gh.search.commits",
            json!({"owner":"octo","query":"","author":null}),
        ),
    ] {
        let (status, stderr, stdout) = invoke(id, input, vec![]).await;
        assert_eq!(status, 2, "{id}");
        assert_eq!(stderr, "input does not match the capability contract\n");
        assert!(stdout.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn search_schemas_require_words_only_where_github_does() {
    let registry = registry().await;
    for (id, substitutes) in [
        ("gh.search.prs", None),
        ("gh.search.issues", None),
        ("gh.search.repos", None),
        ("gh.search.code", Some(["filename", "extension"])),
        ("gh.search.commits", Some(["author", "hash"])),
    ] {
        let (_, capability) = registry
            .capabilities()
            .find(|(_, capability)| capability.id.as_str() == id)
            .expect("search capability");
        let schema = &capability.input_schema;
        assert_eq!(schema["properties"]["query"]["minLength"], 0, "{id}");
        let Some(substitutes) = substitutes else {
            assert!(schema.get("anyOf").is_none(), "{id}");
            continue;
        };
        let alternatives = schema["anyOf"].as_array().expect("alternatives");
        assert!(
            alternatives.contains(&json!({"properties":{"query":{"minLength":1}}})),
            "{id}"
        );
        for property in substitutes {
            assert!(
                alternatives.contains(&json!({"required":[property]})),
                "{id}: {property}"
            );
        }
        assert_eq!(
            alternatives.contains(&json!({"required":["author"]})),
            id == "gh.search.commits"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn range_comments_keep_one_pinned_post_and_merge_reads_its_piped_body_before_http() {
    let pull = json!({"number":7,"title":"Review","state":"open","draft":false,"merged":false,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","head":{"ref":"feature","sha":"a".repeat(40)},"base":{"ref":"main","sha":"c".repeat(40)}});
    let comment = json!({"path":"src/lib.rs","line":5,"startLine":3,"side":"LEFT","body":"range"});
    let body = json!({"event":"COMMENT","commit_id":"a".repeat(40),"comments":[{"path":"src/lib.rs","line":5,"start_line":3,"side":"LEFT","start_side":"LEFT","body":"range"}]});
    let steps = vec![
        exchange(
            "/repos/octo/hello/pulls/7",
            "GET",
            Value::Null,
            pull.clone(),
        ),
        exchange(
            "/repos/octo/hello/pulls/7/reviews",
            "POST",
            body,
            json!({"id":1,"state":"COMMENTED","commit_id":"a".repeat(40)}),
        ),
    ];
    let (status, stderr, _) = invoke(
        "gh.pull-request.comment",
        json!({"owner":"octo","repo":"hello","number":7,"comments":[comment]}),
        steps,
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
    let argv = [
        "pr",
        "merge",
        "7",
        "-R",
        "octo/hello",
        "--squash",
        "--subject",
        "Subject",
        "-F",
        "-",
    ]
    .map(str::to_owned);
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &argv, true)
        .await
        .expect("rewrite")
    else {
        panic!("piped merge must propose")
    };
    assert_eq!(capability.as_str(), "gh.pull-request.merge");
    assert_eq!(input["_stdinBody"], true);
    let steps = vec![
        exchange("/repos/octo/hello/pulls/7", "GET", Value::Null, pull),
        exchange(
            "/repos/octo/hello/pulls/7/merge",
            "PUT",
            json!({"sha":"a".repeat(40),"merge_method":"squash","commit_message":"Piped body","commit_title":"Subject"}),
            json!({"merged":true,"sha":"d".repeat(40),"message":"merged"}),
        ),
    ];
    let (status, stderr, _) = invoke_with_stdin(
        capability.as_str(),
        input,
        steps,
        Some(b"Piped body".to_vec()),
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
}

#[test]
fn escape_sequence_flags_preserve_content_output_bytes() {
    let mut outputs = Vec::new();
    for allow in [false, true] {
        let mut input = json!({"owner":"octo","repo":"hello","path":"x","_cliOutput":"","_cliKind":"read-file"});
        if allow {
            input["allowEscapeSequences"] = json!(true);
        }
        let body = json!({"type":"file","path":"x","sha":"a".repeat(40),"size":5,"content":base64::engine::general_purpose::STANDARD.encode(b"\x1b[31m"),"encoding":"base64"});
        let harness = Harness::<Gh>::get(component()).http(HttpScript::new(
            "localhost",
            "GET",
            Response {
                status: 200,
                headers: vec![],
                body: serde_json::to_vec(&body).expect("response"),
            },
        ));
        let base = format!("{}/prefix", harness.origin().expect("origin"));
        let output = harness
            .settings(json!({"baseUrl":base}))
            .call("gh.content.read", input)
            .expect("component call");
        assert_eq!(output.status, 0, "{}", output.stderr);
        assert_eq!(output.http_calls.len(), 1);
        let request = output.http_request.expect("request");
        assert_eq!(request.method, "GET");
        assert_eq!(request.uri, format!("{base}/repos/octo/hello/contents/x"));
        assert!(
            !request
                .headers
                .iter()
                .any(|header| header.name.eq_ignore_ascii_case("authorization"))
        );
        outputs.push(output.stdout);
    }
    assert_eq!(outputs[0], outputs[1]);
    assert!(outputs[0].contains(&27));
}

#[tokio::test(flavor = "multi_thread")]
async fn escape_sequence_flags_preserve_diff_output_bytes() {
    let text = "diff --git a/x b/x\n+\x1b[31mred\x1b[0m\n";
    let mut outputs = Vec::new();
    for allow in [false, true] {
        let mut input = json!({"owner":"octo","repo":"hello","number":7});
        if allow {
            input["allowEscapeSequences"] = json!(true);
        }
        let (status, stderr, stdout) =
            diff(input, diff_steps("diff", text, &[""], &[]), true).await;
        assert_eq!((status, stderr.as_str()), (0, ""));
        outputs.push(stdout);
    }
    assert_eq!(outputs[0], outputs[1]);
    let value: Value = serde_json::from_str(&outputs[0]).expect("JSON");
    assert_eq!(value["diff"], text);
}

#[tokio::test(flavor = "multi_thread")]
async fn new_comment_arrays_are_closed_and_the_serialized_byte_limit_counts_escapes() {
    for (id, input) in [
        (
            "gh.pull-request.approve",
            json!({"owner":"octo","repo":"hello","number":7,"comments":null}),
        ),
        (
            "gh.pull-request.request-changes",
            json!({"owner":"octo","repo":"hello","number":7,"body":"review","comments":[]}),
        ),
        (
            "gh.pull-request.comment",
            json!({"owner":"octo","repo":"hello","number":7,"comments":[]}),
        ),
        (
            "gh.pull-request.comment",
            json!({"owner":"octo","repo":"hello","number":7,"comments":(0..51).map(|_|json!({"path":"x","line":1,"body":"review"})).collect::<Vec<_>>()}),
        ),
        (
            "gh.issue.comment-delete",
            json!({"owner":"octo","repo":"hello","number":7,"body":null}),
        ),
    ] {
        let (status, stderr, stdout) = invoke(id, input, vec![]).await;
        assert_eq!(status, 2);
        assert_eq!(stderr, "input does not match the capability contract\n");
        assert!(stdout.is_empty());
    }
    let input = json!({"owner":"octo","repo":"hello","number":7,"comments":(0..3).map(|_|json!({"path":"x","line":1,"body":"\u{0001}".repeat(1000)})).collect::<Vec<_>>()});
    let (status, stderr, stdout) = invoke("gh.pull-request.comment", input, vec![]).await;
    assert_eq!(status, 2);
    assert_eq!(stderr, "the review request would exceed 16384 bytes\n");
    assert!(stdout.is_empty());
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

fn example_grant() -> ExecutionConstraints {
    let broker: Value =
        serde_yaml_ng::from_str(include_str!("../examples/pr-summarizer-linter/broker.yaml"))
            .expect("example YAML");
    serde_json::from_value(
        broker["capabilities"]["gh"]["capabilities"]["gh.pull-request.diff"]["constraints"].clone(),
    )
    .expect("example grant")
}

async fn diff(input: Value, steps: Vec<Value>, reader_open: bool) -> (u8, String, String) {
    let (status, stderr, stdout) = invoke_under(
        example_grant(),
        "gh.pull-request.diff",
        input,
        steps,
        None,
        reader_open,
    )
    .await;
    (
        status,
        stderr,
        String::from_utf8(stdout).expect("UTF-8 stdout"),
    )
}

fn diff_steps(media: &str, body: &str, folders: &[&str], guides: &[(&str, u64)]) -> Vec<Value> {
    let mut steps = vec![json!({
        "request":{"method":"GET","path":"/repos/octo/hello/pulls/7","query":null,"headers":{"accept":format!("application/vnd.github.{media}")},"body":null},
        "response":{"status":200,"headers":{},"body":{"text":body}},
    })];
    steps.extend(guides::lookup(folders, guides));
    steps
}

fn typed_diff_input(flags: &[&str]) -> Value {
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

async fn typed_diff(
    flags: &[&str],
    body: &str,
    reader_open: bool,
    folders: &[&str],
    guides: &[(&str, u64)],
) -> (u8, String, String) {
    let media = if flags.contains(&"--patch") {
        "patch"
    } else {
        "diff"
    };
    diff(
        typed_diff_input(flags),
        diff_steps(media, body, folders, guides),
        reader_open,
    )
    .await
}

fn read_line() -> String {
    format!(
        "guides: read them before judging the change, and follow their links that fit, with gh repo read-file PATH -R octo/hello --ref {}",
        guides::base_sha()
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_pr_diff_prints_githubs_diff_byte_for_byte_and_name_only_prints_one_path_a_line() {
    let two = [diff_file("src/one.rs", 3), diff_file("docs/two.md", 2)].concat();
    let unterminated = format!("{two}\\ No newline at end of file");
    let patch = format!("From 0 Mon Sep 17 00:00:00 2001\nSubject: x\n\n{two}-- \n2.43.0\n\n");
    let both = &["", "docs", "src"][..];
    for (flags, body, folders, stdout) in [
        (&[][..], two.as_str(), both, two.as_str()),
        (&[], &unterminated, both, &unterminated),
        (&[], "", &[], ""),
        (&["--patch"], &patch, both, &patch),
        (&["--name-only"], &two, both, "src/one.rs\ndocs/two.md\n"),
        (
            &["--name-only", "--exclude", "*.md"],
            &two,
            &["", "src"],
            "src/one.rs\n",
        ),
        (&["--exclude", "*.md,*.rs"], &two, &[], ""),
    ] {
        let output = typed_diff(flags, body, true, folders, &[]).await;
        assert_eq!(output, (0, String::new(), stdout.to_owned()), "{flags:?}");
    }
}

fn guided_change() -> (String, [&'static str; 4], [(&'static str, u64); 3]) {
    (
        [diff_file("app/web/a.rb", 3), diff_file("docs/b.md", 2)].concat(),
        ["", "app", "docs", "app/web"],
        [
            ("AGENTS.md", 1234),
            ("app/CLAUDE.md", 56),
            ("other/AGENTS.md", 78),
        ],
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_pr_diff_names_the_guides_above_the_change_on_stderr_and_leaves_stdout_alone() {
    let (body, folders, guides) = guided_change();
    let patch = format!("From 0 Mon Sep 17 00:00:00 2001\nSubject: x\n\n{body}-- \n2.43.0\n\n");
    for (flags, body, printed) in [
        (&[][..], &body, body.as_str()),
        (&["--patch"], &patch, &patch),
        (&["--name-only"], &body, "app/web/a.rb\ndocs/b.md\n"),
    ] {
        let (status, stderr, stdout) = typed_diff(flags, body, true, &folders, &guides).await;
        assert_eq!(status, 0, "{flags:?}: {stderr}");
        assert_eq!(stdout, printed, "{flags:?}");
        assert_eq!(
            stderr,
            format!(
                "guides: AGENTS.md (1,234 bytes)\nguides: app/CLAUDE.md (56 bytes)\n{}\n",
                read_line()
            ),
            "{flags:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_direct_pr_diff_has_the_same_guides_in_json_and_is_unchanged_without_any() {
    let (body, folders, guides) = guided_change();
    let input = json!({"owner":"octo","repo":"hello","number":7});
    let (status, stderr, stdout) = diff(
        input.clone(),
        diff_steps("diff", &body, &folders, &guides),
        true,
    )
    .await;
    assert_eq!((status, stderr.as_str()), (0, ""));
    let plain = format!(
        "{{\"diff\":{},\"diffTruncated\":false,\"number\":7}}\n",
        json!(body)
    );
    assert_eq!(
        stdout,
        format!(
            "{{\"guidesNotice\":{},\"guides\":[{{\"path\":\"AGENTS.md\",\"bytes\":1234}},{{\"path\":\"app/CLAUDE.md\",\"bytes\":56}}],{}",
            json!(read_line()),
            &plain[1..]
        )
    );
    let output = diff(input, diff_steps("diff", &body, &folders, &[]), true).await;
    assert_eq!(output, (0, String::new(), plain));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guide_lookup_github_refuses_leaves_the_diff_at_status_zero_and_says_why() {
    let (body, folders, guides) = guided_change();
    let no = "guides: lookup failed, HTTP 403: GitHub refused this call. GitHub says: no";
    let forbidden = json!({"status":403,"headers":{},"body":{"json":{"message":"no"}}});
    let limited = |kind| json!({"status":200,"headers":{"retry-after":"9"},"body":{"json":{"errors":[{"type":kind,"message":"sample-login"}]}}});
    let wait = "guides: lookup failed, HTTP 200: GitHub is throttling this login. Wait 9 s before the next request. Every agent on this login shares it.";
    for (refused, reply, notice) in [
        (1, forbidden.clone(), no),
        (2, forbidden, no),
        (2, limited("RATE_LIMIT"), wait),
        (2, limited("RATE_LIMITED"), wait),
    ] {
        let mut steps = diff_steps("diff", &body, &folders, &guides);
        steps.truncate(refused + 1);
        steps[refused]["response"] = reply;
        let output = diff(typed_diff_input(&[]), steps.clone(), true).await;
        assert_eq!(output, (0, format!("{notice}\n"), body.clone()));
        let (status, stderr, stdout) = diff(
            json!({"owner":"octo","repo":"hello","number":7}),
            steps,
            true,
        )
        .await;
        assert_eq!((status, stderr.as_str()), (0, ""));
        assert_eq!(
            serde_json::from_str::<Value>(&stdout).expect("JSON"),
            json!({"guidesNotice":notice,"diff":body,"diffTruncated":false,"number":7})
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_diff_names_the_guides_of_the_files_it_leaves_out_after_its_own_notice() {
    let body = [many_file_diff(), diff_file("zoo/z.rs", 1)].concat();
    let folders = ["", "src", "zoo"];
    let guides = [("zoo/AGENTS.md", 40)];
    let (status, stderr, stdout) = typed_diff(&[], &body, true, &folders, &guides).await;
    assert_eq!(status, 0, "{stderr}");
    assert!(!stdout.contains("zoo/z.rs"));
    let (notice, rest) = stderr.split_once('\n').expect("lines");
    assert!(notice.starts_with("[dekopon: this diff is incomplete: "));
    assert_eq!(
        rest,
        format!("guides: zoo/AGENTS.md (40 bytes)\n{}\n", read_line())
    );
    let (_, _, stdout) = diff(
        json!({"owner":"octo","repo":"hello","number":7}),
        diff_steps("diff", &body, &folders, &guides),
        true,
    )
    .await;
    assert!(stdout.starts_with("{\"notice\":\"[dekopon: "));
    let place = |key: &str| stdout.find(&format!("\"{key}\":")).expect(key);
    assert!(place("guidesNotice") < place("guides") && place("guides") < place("files"));
}

#[tokio::test(flavor = "multi_thread")]
async fn eighty_folders_with_long_names_fit_the_example_grant_and_the_line_counts_those_checked() {
    let names = (0..90)
        .map(|index| format!("{index:02}{}", "\u{e9}".repeat(120)))
        .collect::<Vec<_>>();
    let body = names
        .iter()
        .map(|name| diff_file(&format!("{name}/x.rs"), 1))
        .collect::<String>();
    let mut folders = vec![""];
    folders.extend(names.iter().map(String::as_str));
    let checked = 62;
    let (status, stderr, stdout) = typed_diff(&[], &body, true, &folders[..checked], &[]).await;
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(stdout, body);
    assert_eq!(
        stderr,
        format!("guides: only the {checked} folders nearest the root were checked\n")
    );
}

#[test]
fn the_grant_a_pr_diff_had_before_guides_loses_the_diff() {
    let harness = Harness::<Gh>::get(component()).http(HttpScript::new(
        "localhost",
        "GET",
        Response {
            status: 200,
            headers: vec![],
            body: diff_file("x.rs", 1).into_bytes(),
        },
    ));
    let base = format!("{}/gh", harness.origin().expect("origin"));
    let error = harness
        .settings(json!({"baseUrl":base}))
        .call("gh.pull-request.diff", typed_diff_input(&[]))
        .expect_err("one GET is not enough");
    assert!(format!("{error:?}").contains("HostCallLimit"), "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_typed_pr_diff_exits_zero_with_one_note_line_on_stderr_and_only_whole_files_on_stdout()
 {
    let body = many_file_diff();
    let (status, stderr, stdout) = typed_diff(&[], &body, true, &["", "src"], &[]).await;
    assert_eq!(status, 0, "{stderr}");
    assert!(body.starts_with(&stdout));
    assert!(body[stdout.len()..].starts_with("diff --git "));
    let whole = stdout.matches("diff --git ").count();
    let grouped = |bytes: usize| format!("{},{:03}", bytes / 1000, bytes % 1000);
    assert_eq!(
        stderr,
        format!(
            "[dekopon: this diff is incomplete: {whole} of 52 files shown whole ({} of {} bytes). gh pr diff 7 -R octo/hello --name-only lists every file in the same order; the ones after the last file shown are missing. Get the two commits with gh pr view 7 -R octo/hello --json baseRefOid,headRefOid, then read each file with gh repo read-file PATH -R octo/hello --ref SHA at each commit. baseRefOid can be newer than the commit the branch began from; work merged in between then shows as removed, and is not this pull request's. If you can't read them, say in your answer which files you did not read.]\n",
            grouped(stdout.len()),
            grouped(body.len()),
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_typed_pr_diff_notes_a_first_file_in_part_and_the_way_on_for_each_flag() {
    let huge = [diff_file("src/huge.rs", 3000), diff_file("src/one.rs", 1)].concat();
    let names = (0..3000)
        .map(|index| diff_file(&format!("src/{}/{index}.rs", "d".repeat(80)), 1))
        .collect::<String>();
    let many = many_file_diff();
    let deep = format!("src/{}", "d".repeat(80));
    let src = &["", "src"][..];
    let deep = &["", "src", deep.as_str()][..];
    for (flags, body, folders, facts) in [
        (
            &[][..],
            &huge,
            src,
            &[
                "incomplete: 0 of 2 files shown whole (196,608 of ",
                " bytes); the first file is shown in part. gh pr diff 7 ",
            ][..],
        ),
        (
            &["--exclude", "src/f0.rs"],
            &many,
            src,
            &[
                " of 51 files shown whole (",
                " --name-only (repeat your --exclude) lists every file in the same order;",
            ],
        ),
        (
            &["--name-only"],
            &names,
            deep,
            &[" bytes). gh pr view 7 -R octo/hello --json files lists the changed files. Get "],
        ),
    ] {
        let (status, note, stdout) = typed_diff(flags, body, true, folders, &[]).await;
        assert_eq!(status, 0, "{flags:?}: {note}");
        for fact in facts {
            assert!(note.contains(fact), "{flags:?}: {fact} missing from {note}");
        }
        assert!(note.ends_with("]\n"), "{flags:?}: {note}");
        assert_eq!(note.lines().count(), 1, "{flags:?}: {note}");
        assert!(
            !stdout.is_empty() && !stdout.contains("[dekopon:"),
            "{flags:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_patch_warns_that_name_only_can_miss_files_touched_only_in_intermediate_commits() {
    let net = diff_file("src/huge.rs", 3000);
    let patch = format!(
        "From 1 Mon Sep 17 00:00:00 2001\nSubject: [PATCH 1/3] expand\n\n{net}\
         From 2 Mon Sep 17 00:00:00 2001\nSubject: [PATCH 2/3] add scratch\n\n\
         diff --git a/tmp/x b/tmp/x\nnew file mode 100644\n--- /dev/null\n+++ b/tmp/x\n@@ -0,0 +1 @@\n+x\n\
         From 3 Mon Sep 17 00:00:00 2001\nSubject: [PATCH 3/3] remove scratch\n\n\
         diff --git a/tmp/x b/tmp/x\ndeleted file mode 100644\n--- a/tmp/x\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n"
    );
    let names = typed_diff(&["--name-only"], &net, true, &["", "src"], &[]).await;
    assert_eq!(names, (0, String::new(), "src/huge.rs\n".to_owned()));

    for (flags, repeat, guides, after) in [
        (&["--patch"][..], "", &[][..], String::new()),
        (
            &["--patch", "--exclude", "*.md"],
            " (repeat your --exclude)",
            &[("tmp/AGENTS.md", 40)],
            format!("guides: tmp/AGENTS.md (40 bytes)\n{}\n", read_line()),
        ),
    ] {
        let (status, stderr, stdout) =
            typed_diff(flags, &patch, true, &["", "src", "tmp"], guides).await;
        assert_eq!(status, 0, "{stderr}");
        assert_eq!(stdout, &patch[..192 * 1024]);
        assert_eq!(
            stderr,
            format!(
                "[dekopon: this diff is incomplete: 0 of 3 files shown whole (196,608 of {},{:03} bytes); the first file is shown in part. gh pr diff 7 -R octo/hello --name-only{repeat} shows net changes only, so it may miss files touched only in intermediate commits. Get the two commits with gh pr view 7 -R octo/hello --json baseRefOid,headRefOid, then read each file with gh repo read-file PATH -R octo/hello --ref SHA at each commit. baseRefOid can be newer than the commit the branch began from; work merged in between then shows as removed, and is not this pull request's. If you can't read them, say in your answer which files you did not read.]\n{after}",
                patch.len() / 1000,
                patch.len() % 1000,
            )
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reader_gone_before_the_diff_is_written_still_gets_the_note_that_it_was_cut() {
    let body = many_file_diff();
    let (status, stderr, stdout) = typed_diff(&[], &body, false, &["", "src"], &[]).await;
    assert_eq!(status, 141, "{stderr}");
    assert_eq!(stdout, "");
    assert!(
        stderr.starts_with("[dekopon: this diff is incomplete: "),
        "{stderr}"
    );
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn diff_globs_match_go_path_rules_and_name_only_uses_the_one_diff_get() {
    let text = "diff --git a/src/a.rs b/src/a.rs\n+one\ndiff --git a/src/nested/a.rs b/src/nested/a.rs\n+two\ndiff --git a/a.rs b/a.rs\n+three\ndiff --git a/b.rs b/b.rs\n+four\ndiff --git a/!.rs b/!.rs\n+five\ndiff --git a/*.rs b/*.rs\n+six\n";
    let every = &["", "src", "src/nested"][..];
    for (pattern, folders, expected) in [
        ("src/**", every, "src/nested/a.rs\na.rs\nb.rs\n!.rs\n*.rs\n"),
        ("[^a]*.rs", every, "src/a.rs\nsrc/nested/a.rs\na.rs\n"),
        ("[!a].rs", &[""], "b.rs\n*.rs\n"),
        (
            r"\*.rs",
            every,
            "src/a.rs\nsrc/nested/a.rs\na.rs\nb.rs\n!.rs\n",
        ),
    ] {
        let (status, stderr, stdout) = diff(
            json!({"owner":"octo","repo":"hello","number":7,"nameOnly":true,"exclude":[pattern]}),
            diff_steps("diff", text, folders, &[]),
            true,
        )
        .await;
        assert_eq!(status, 0, "{stderr}");
        let body: Value = serde_json::from_str(&stdout).expect("JSON diff");
        assert_eq!(body["diff"], expected, "{pattern}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn graphql_errors_remain_typed_on_production_comment_capabilities() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cassettes");
    let cases: Value =
        serde_json::from_str(include_str!("cassettes/have-flags.json")).expect("cases");
    let case = &cases.as_array().expect("array")[0];
    let mut steps = case["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|name| {
            serde_json::from_slice::<Value>(
                &std::fs::read(root.join("gh").join(name.as_str().expect("name")))
                    .expect("recording"),
            )
            .expect("exchange")
        })
        .collect::<Vec<_>>();
    steps[1]["response"]["body"]["json"] =
        json!({"data":{"addComment":null},"errors":[{"message":"partial failure"}]});
    let (status, stderr, stdout) = invoke(
        case["capability"].as_str().expect("capability"),
        case["input"].clone(),
        steps,
    )
    .await;
    assert_eq!(status, 3);
    assert_eq!(stderr, "GitHub GraphQL: partial failure\n");
    assert!(stdout.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn write_and_view_flag_proposals_keep_existing_ids_and_separate_comment_effects() {
    for (argv, id, fields) in [
        (
            vec!["pr", "view", "7", "-R", "o/r", "--comments"],
            "gh.pull-request.read",
            json!({"comments":true,"_cliOutput":""}),
        ),
        (
            vec![
                "pr",
                "view",
                "7",
                "-R",
                "o/r",
                "--comments",
                "--json",
                "title,comments",
            ],
            "gh.pull-request.read",
            json!({"comments":true,"_cliOutput":"title,comments"}),
        ),
        (
            vec!["issue", "view", "7", "-R", "o/r", "--comments"],
            "gh.issue.read",
            json!({"comments":true,"_cliOutput":""}),
        ),
        (
            vec![
                "pr",
                "diff",
                "7",
                "-R",
                "o/r",
                "--patch",
                "--exclude",
                "*.md",
                "--allow-escape-sequences",
            ],
            "gh.pull-request.diff",
            json!({"patch":true,"exclude":["*.md"],"allowEscapeSequences":true,"_cliOutput":""}),
        ),
        (
            vec!["pr", "diff", "7", "-R", "o/r", "--name-only"],
            "gh.pull-request.diff",
            json!({"nameOnly":true,"_cliOutput":""}),
        ),
        (
            vec![
                "pr",
                "merge",
                "7",
                "-R",
                "o/r",
                "--squash",
                "--body",
                "Message",
                "--subject",
                "Title",
            ],
            "gh.pull-request.merge",
            json!({"mergeMethod":"squash","body":"Message","subject":"Title"}),
        ),
        (
            vec![
                "issue",
                "comment",
                "7",
                "-R",
                "o/r",
                "--edit-last",
                "--body",
                "Edit",
            ],
            "gh.issue.comment-edit",
            json!({"body":"Edit"}),
        ),
        (
            vec![
                "issue",
                "comment",
                "7",
                "-R",
                "o/r",
                "--delete-last",
                "--yes",
            ],
            "gh.issue.comment-delete",
            json!({}),
        ),
        (
            vec![
                "issue",
                "comment",
                "7",
                "-R",
                "o/r",
                "--edit-last",
                "--create-if-none",
                "--body",
                "Create",
            ],
            "gh.issue.comment-edit-or-create",
            json!({"body":"Create"}),
        ),
    ] {
        let argv = argv.into_iter().map(str::to_owned).collect::<Vec<_>>();
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = registry()
            .await
            .run_command("gh", &argv, false)
            .await
            .expect("rewrite")
        else {
            panic!("must propose {argv:?}")
        };
        assert_eq!(capability.as_str(), id);
        let mut expected = json!({"owner":"o","repo":"r","number":7});
        expected
            .as_object_mut()
            .expect("object")
            .extend(fields.as_object().expect("fields").clone());
        assert_eq!(input, expected);
    }
    for (event, id) in [
        ("--approve", "gh.pull-request.approve"),
        ("--comment", "gh.pull-request.comment"),
        ("--request-changes", "gh.pull-request.request-changes"),
    ] {
        let sha = "b".repeat(40);
        let argv = [
            "pr",
            "review",
            "7",
            "-R",
            "o/r",
            event,
            "--body",
            "Review",
            "--match-head-commit",
            &sha,
        ]
        .map(str::to_owned);
        let CommandRunOutcome::Proposed {
            capability, input, ..
        } = registry()
            .await
            .run_command("gh", &argv, false)
            .await
            .expect("rewrite")
        else {
            panic!("review must propose")
        };
        assert_eq!(capability.as_str(), id);
        assert_eq!(
            input,
            json!({"owner":"o","repo":"r","number":7,"body":"Review","expectedHeadSha":sha})
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_review_bodies_keep_their_base_validation_without_line_comments() {
    let body = "\u{0001}".repeat(4096);
    let pull = json!({"number":7,"title":"Review","state":"open","draft":false,"merged":false,"created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z","head":{"ref":"feature","sha":"a".repeat(40)},"base":{"ref":"main","sha":"c".repeat(40)}});
    let request = json!({"event":"COMMENT","commit_id":"a".repeat(40),"body":body});
    assert!(
        serde_json::to_vec(&request)
            .expect("serialized request")
            .len()
            > 16384
    );
    let steps = vec![
        exchange("/repos/octo/hello/pulls/7", "GET", Value::Null, pull),
        exchange(
            "/repos/octo/hello/pulls/7/reviews",
            "POST",
            request,
            json!({"id":1,"state":"COMMENTED","commit_id":"a".repeat(40)}),
        ),
    ];
    let (status, stderr, _) = invoke(
        "gh.pull-request.comment",
        json!({"owner":"octo","repo":"hello","number":7,"body":body}),
        steps,
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
    let argv = [
        "repo",
        "read-file",
        "x",
        "-R",
        "o/r",
        "--allow-escape-sequences",
    ]
    .map(str::to_owned);
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &argv, false)
        .await
        .expect("rewrite")
    else {
        panic!("file flag must propose")
    };
    assert_eq!(capability.as_str(), "gh.content.read");
    assert_eq!(
        input,
        json!({"owner":"o","repo":"r","path":"x","allowEscapeSequences":true,"_cliOutput":"","_cliKind":"read-file"})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn query_budgets_count_supplied_terms_without_tightening_legacy_searches() {
    let raw = "x".repeat(512);
    let input = json!({"owner":"o","repo":"r","query":raw,"author":"octocat","state":"closed","_cliOutput":"","_cliLimit":30});
    let path = format!(
        "/search/issues?q=repo%3Ao%2Fr%20{raw}%20is%3Apr%20state%3Aclosed%20author%3Aoctocat&page=1&per_page=30"
    );
    let (status, stderr, _) = invoke(
        "gh.search.prs",
        input,
        vec![exchange(
            &path,
            "GET",
            Value::Null,
            json!({"total_count":0,"incomplete_results":false,"items":[]}),
        )],
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
    let (status,stderr,_) = invoke("gh.issue.list",json!({"owner":"o","repo":"r","label":["a,b"],"_cliOutput":"","_cliLimit":30}),vec![exchange("/search/issues?q=label%3A%22a%2Cb%22%20repo%3Ao%2Fr%20is%3Aissue%20is%3Aopen&page=1&per_page=30","GET",Value::Null,json!({"total_count":0,"incomplete_results":false,"items":[]}))]).await;
    assert_eq!(status, 0, "{stderr}");
    for (id, input, bytes) in [
        (
            "gh.search.code",
            json!({"owner":"o","query":"x".repeat(513)}),
            513,
        ),
        (
            "gh.search.prs",
            json!({"owner":"o","repo":"r","query":"x".repeat(490),"author":"octocat","state":"closed","label":["x"],"_cliOutput":"","_cliLimit":30}),
            528,
        ),
        (
            "gh.pull-request.list",
            json!({"owner":"o","repo":"r","search":"x".repeat(505),"state":"closed","_cliOutput":"","_cliLimit":30}),
            515,
        ),
        (
            "gh.issue.list",
            json!({"owner":"o","repo":"r","search":"x".repeat(505),"state":"closed","_cliOutput":"","_cliLimit":30}),
            515,
        ),
    ] {
        let (status, stderr, stdout) = invoke(id, input, vec![]).await;
        assert_eq!(status, 2);
        assert_eq!(
            stderr,
            format!("the query is {bytes} bytes with its flags; the limit is 512\n")
        );
        assert!(stdout.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn filtered_lists_reject_out_of_contract_limits_before_http() {
    for id in ["gh.issue.list", "gh.pull-request.list"] {
        for limit in [0, 101] {
            let (status, stderr, stdout) = invoke(id, json!({"owner":"o","repo":"r","label":["bug"],"_cliOutput":"number","_cliLimit":limit}), vec![]).await;
            assert_eq!(status, 2);
            assert_eq!(stderr, "input does not match the capability contract\n");
            assert!(stdout.is_empty());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn filtered_lists_keep_incomplete_search_hits_in_direct_and_cli_calls() {
    for id in ["gh.issue.list", "gh.pull-request.list"] {
        for cli in [false, true] {
            let mut input = json!({"owner":"o","repo":"r","search":"bug"});
            if cli {
                input["_cliOutput"] = json!("number");
            }
            let kind = if id == "gh.issue.list" { "issue" } else { "pr" };
            let page_size = if cli { 30 } else { 20 };
            let path = format!(
                "/search/issues?q=bug%20repo%3Ao%2Fr%20is%3A{kind}%20is%3Aopen&page=1&per_page={page_size}"
            );
            for (incomplete, note) in [
                (
                    true,
                    "GitHub's search stopped early; there may be more matches\n",
                ),
                (false, "GitHub counted 40 matches and sent 1\n"),
            ] {
                let body = json!({
                    "incomplete_results": incomplete,
                    "total_count": 40,
                    "items": [list_item(7)]
                });
                let page = list_page(&path, body, false);
                let (status, stderr, stdout) = invoke(id, input.clone(), vec![page]).await;
                assert_eq!(status, 3);
                assert_eq!(stderr, note);
                let result: Value = serde_json::from_slice(&stdout).unwrap();
                if cli {
                    assert_eq!(result, json!([{"number":7}]));
                } else {
                    let key = if kind == "issue" {
                        "issues"
                    } else {
                        "pullRequests"
                    };
                    assert_eq!(result[key][0]["number"], 7);
                    assert_eq!(result["page"], 1);
                    assert_eq!(result["hasMore"], false);
                    assert_eq!(result.get("note"), direct_search_note(kind, note).as_ref());
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn include_prs_preserves_explicit_and_quoted_caller_issue_terms() {
    for (query, encoded) in [
        ("bug is:issue", "bug%20is%3Aissue"),
        (
            "bug \"literal is:issue\"",
            "bug%20%22literal%20is%3Aissue%22",
        ),
    ] {
        let path = format!("/search/issues?q=repo%3Ao%2Fr%20{encoded}&page=1&per_page=30");
        let (status, stderr, _) = invoke(
            "gh.search.issues",
            json!({"owner":"o","repo":"r","query":query,"includePrs":true,"_cliOutput":"number"}),
            vec![exchange(
                &path,
                "GET",
                Value::Null,
                json!({"incomplete_results":false,"total_count":0,"items":[]}),
            )],
        )
        .await;
        assert_eq!(status, 0, "{stderr}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn numeric_milestones_filter_search_results_by_number_without_title_qualifiers() {
    for (filter, term) in [
        (json!({"search":"bug"}), "bug"),
        (json!({"app":"bot"}), "author%3A%22app%2Fbot%22"),
        (json!({"label":["a,b"]}), "label%3A%22a%2Cb%22"),
    ] {
        for cli in [false, true] {
            let mut input = json!({"owner":"o","repo":"r","milestone":"1"});
            input
                .as_object_mut()
                .unwrap()
                .extend(filter.as_object().unwrap().clone());
            if cli {
                input["_cliOutput"] = json!("number");
                input["_cliLimit"] = json!(1);
            }
            let row = |number, milestone| json!({"id":number,"number":number,"title":"issue","state":"open","created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z","milestone":{"number":milestone,"title":"1"}});
            let size = if cli { 100 } else { 20 };
            let path = format!(
                "/search/issues?q={term}%20repo%3Ao%2Fr%20is%3Aissue%20is%3Aopen&page=1&per_page={size}"
            );
            let (status, stderr, stdout) = invoke(
                "gh.issue.list",
                input,
                vec![exchange(
                    &path,
                    "GET",
                    Value::Null,
                    json!({"incomplete_results":false,"total_count":2,"items":[row(2,2),row(1,1)]}),
                )],
            )
            .await;
            assert_eq!(status, 0, "{stderr}");
            let output: Value = serde_json::from_slice(&stdout).expect("JSON output");
            if cli {
                assert_eq!(output, json!([{"number":1}]));
            } else {
                assert_eq!(output["issues"].as_array().unwrap().len(), 1);
                assert_eq!(output["issues"][0]["number"], 1);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn graphql_cli_and_typed_calls_bind_the_read_selection_and_variables_to_one_post() {
    let query = "query Read($org:String!,$n:Int!) { organization(login:$org){repositories(first:$n){totalCount}} } mutation Write { example }";
    let words = [
        "api",
        "graphql",
        "-f",
        &format!("query={query}"),
        "-f",
        "operationName=Read",
        "-f",
        "org=octo",
        "-F",
        "n=2",
    ]
    .map(str::to_owned);
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &words, false)
        .await
        .unwrap()
    else {
        panic!("expected an opt-in GraphQL read proposal")
    };
    assert_eq!(capability.as_str(), "gh.graphql.execute");
    let wire = json!({"query":query,"operationName":"Read","variables":{"org":"octo","n":2}});
    let response = json!({"data":{"organization":{"repositories":{"totalCount":4}}}});
    let step = exchange("/graphql", "POST", wire.clone(), response.clone());
    let piped_words = ["api", "graphql", "--input", "-"].map(str::to_owned);
    let CommandRunOutcome::Proposed {
        input: piped,
        capability: piped_grant,
        ..
    } = registry()
        .await
        .run_command("gh", &piped_words, true)
        .await
        .unwrap()
    else {
        panic!("expected a piped proposal")
    };
    assert_eq!(piped_grant, capability);
    assert_eq!(piped, json!({"_stdinGraphql":true}));
    for (request, stdin) in [
        (input, None),
        (
            json!({"query":query,"operationName":"Read","variablesJson":r#"{"n":2,"org":"octo"}"#}),
            None,
        ),
        (piped, Some(wire.to_string().into_bytes())),
    ] {
        let (status, stderr, stdout) =
            invoke_with_stdin(capability.as_str(), request, vec![step.clone()], stdin).await;
        assert_eq!(status, 0, "{stderr}");
        assert_eq!(serde_json::from_slice::<Value>(&stdout).unwrap(), response);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn graphql_rejects_invalid_transport_inputs_and_surfaces_github_errors() {
    for body in [
        json!({"query":"{ viewer { login } }","endpoint":"https://example.com/"}),
        json!({"query":" ".repeat(65536)}),
    ] {
        for (request, stdin) in [
            (body.clone(), None),
            (
                json!({"_stdinGraphql":true}),
                Some(body.to_string().into_bytes()),
            ),
        ] {
            let (status, stderr, stdout) =
                invoke_with_stdin("gh.graphql.execute", request, vec![], stdin).await;
            assert_ne!(status, 0, "unexpected success");
            assert!(!stderr.is_empty());
            assert!(stdout.is_empty());
        }
    }
    let body = json!({"query":"{ viewer { login } }"});
    let bad_response = json!({"data":{"viewer":null},"errors":[{"message":"denied"}]});
    let (status, stderr, stdout) = invoke(
        "gh.graphql.execute",
        body.clone(),
        vec![exchange("/graphql", "POST", body, bad_response.clone())],
    )
    .await;
    assert_eq!(status, 3);
    assert_eq!(stderr, "GitHub GraphQL: denied\n");
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        bad_response
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_command_and_a_silent_graphql_call_print_githubs_first_error_and_count_the_rest() {
    let reply = json!({"data":{"repository":null},"errors":[
        {"type":"NOT_FOUND","path":["repository"],"message":"Could not resolve to a Repository with the name 'example/none'."},
        {"type":"FORBIDDEN","message":"second"},
        {"message":"third"}
    ]});
    let line = "GitHub GraphQL: NOT_FOUND: Could not resolve to a Repository with the name 'example/none'. (2 more)\n";
    let words = [
        "api",
        "graphql",
        "--silent",
        "-f",
        "query={ viewer { login } }",
    ]
    .map(str::to_owned);
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &words, false)
        .await
        .expect("command")
    else {
        panic!("expected a GraphQL proposal")
    };
    let (status, stderr, stdout) = invoke(
        capability.as_str(),
        input,
        vec![exchange(
            "/graphql",
            "POST",
            json!({"query":"{ viewer { login } }"}),
            reply.clone(),
        )],
    )
    .await;
    assert_eq!((status, stderr.as_str()), (3, line));
    assert!(stdout.is_empty());

    let mut lookup: Value =
        serde_json::from_str(include_str!("cassettes/gh/0011-POST-graphql.json"))
            .expect("recorded lookup");
    lookup["response"]["body"]["json"] = reply;
    let words = [
        "issue",
        "comment",
        "2",
        "-R",
        "dekopon-agents/gh-parity-scratch",
        "--delete-last",
        "--yes",
    ]
    .map(str::to_owned);
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &words, false)
        .await
        .expect("command")
    else {
        panic!("expected a comment proposal")
    };
    let (status, stderr, stdout) = invoke(capability.as_str(), input, vec![lookup]).await;
    assert_eq!((status, stderr.as_str()), (3, line));
    assert!(stdout.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_create_rejects_empty_or_oversized_text_without_http() {
    let over = format!("{}x", "é".repeat(2048));
    for (title, flag, body, stdin, reason) in [
        ("", "-b", "B", None, "--title"),
        ("T", "-b", "", None, "--body"),
        ("T", "-F", "-", Some(vec![]), "--body"),
        ("T", "-b", over.as_str(), None, "4097 bytes"),
        (
            "T",
            "-F",
            "-",
            Some(over.as_bytes().to_vec()),
            "at least 4097 bytes",
        ),
    ] {
        let (status, stderr, stdout) = filtered(
            &[
                "issue",
                "create",
                "-R",
                "octo/hello",
                "-t",
                title,
                flag,
                body,
            ],
            vec![],
            stdin,
        )
        .await;
        assert_eq!(status, 2, "{stderr}");
        assert!(stdout.is_empty());
        assert!(stderr.contains(reason), "{stderr}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_create_names_each_omission_on_stderr_and_keeps_the_link() {
    let body = "first line\nsecond line\n";
    let mut step = exchange(
        "/repos/octo/hello/issues",
        "POST",
        json!({"title":"T","body":body,"labels":["bug","needs work","urgent"],"assignees":["alice","bob","carol"]}),
        json!({"html_url":"https://github.com/octo/hello/issues/42",
            "labels":[{"name":"bug"}],"assignees":[{"login":"bob"}]}),
    );
    step["response"]["status"] = json!(201);
    let args = shlex::split("issue create -R octo/hello -t T --body-file - -l bug -l 'needs work' -l urgent -a alice -a bob -a carol").unwrap();
    let (status, stderr, stdout) = filtered(
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        vec![step],
        Some(body.as_bytes().to_vec()),
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(stdout, b"https://github.com/octo/hello/issues/42\n");
    assert_eq!(
        stderr,
        "GitHub omitted label \"needs work\"\nGitHub omitted label \"urgent\"\nGitHub omitted assignee \"alice\"\nGitHub omitted assignee \"carol\"\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_create_distinguishes_uncertain_writes_from_refusals_without_retrying() {
    for (code, reason) in [
        (0, "protocol"),
        (502, "HTTP 502"),
        (201, "invalid resource"),
        (403, "Resource not accessible"),
        (404, "Repository not found"),
        (410, "Issues are disabled"),
    ] {
        let mut step = exchange(
            "/repos/octo/hello/issues",
            "POST",
            json!({"title":"T","body":"B"}),
            json!({"message":reason}),
        );
        step["response"]["status"] = json!(code);
        let (status, stderr, stdout) = filtered(
            &[
                "issue",
                "create",
                "-R",
                "octo/hello",
                "--title",
                "T",
                "--body",
                "B",
            ],
            vec![step],
            None,
        )
        .await;
        assert!(stdout.is_empty());
        assert!(stderr.contains(reason), "{stderr}");
        if (400..500).contains(&code) {
            assert_eq!(status, 3, "{stderr}");
            assert!(stderr.contains(&format!("HTTP {code}")), "{stderr}");
            assert!(!stderr.contains("may already exist"));
        } else {
            assert_eq!(status, 5, "{stderr}");
            assert!(stderr.contains("issue may already exist"), "{stderr}");
            assert!(stderr.contains("gh issue list -R octo/hello"), "{stderr}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comment_whose_connection_drops_after_sending_exits_five_and_says_to_read_first() {
    let mut step = exchange(
        "/repos/octo/hello/issues/7/comments",
        "POST",
        json!({"body":"hi"}),
        Value::Null,
    );
    step["response"]["status"] = json!(0);
    let (status, stderr, stdout) = invoke(
        "gh.issue.comment",
        json!({"owner":"octo","repo":"hello","number":7,"body":"hi"}),
        vec![step],
    )
    .await;
    assert_eq!(status, 5);
    assert_eq!(
        stderr,
        "write outcome is unknown, read state first (protocol)\n"
    );
    assert!(stdout.is_empty());
}

async fn assert_unknown(id: &str, input: Value, steps: Vec<Value>) {
    let (status, stderr, stdout) = invoke(id, input, steps).await;
    assert_eq!(status, 5, "{id}: {stderr}");
    assert_eq!(
        stderr,
        "write outcome is unknown, read state first (endpoint returned an invalid resource)\n"
    );
    assert!(stdout.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn broken_rest_write_receipts_are_unknown_but_an_explicit_merge_refusal_is_final() {
    let lookup = exchange(
        "/repos/octo/hello/pulls/7",
        "GET",
        Value::Null,
        json!({"number":7,"title":"Review","state":"open","draft":false,"merged":false,
        "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z",
        "head":{"ref":"feature","sha":"a".repeat(40)},"base":{"ref":"main","sha":"c".repeat(40)}}),
    );
    let input = json!({"owner":"octo","repo":"hello","number":7,"body":"hi"});
    let mut comment = exchange(
        "/repos/octo/hello/issues/7/comments",
        "POST",
        json!({"body":"hi"}),
        json!({"id":1,"created_at":""}),
    );
    comment["response"]["status"] = json!(201);
    assert_unknown("gh.issue.comment", input.clone(), vec![comment.clone()]).await;
    comment["response"]["body"] = json!({"text":"{"});
    assert_unknown("gh.issue.comment", input.clone(), vec![comment]).await;

    for (id, event) in [
        ("gh.pull-request.comment", "COMMENT"),
        ("gh.pull-request.request-changes", "REQUEST_CHANGES"),
    ] {
        let mut review = exchange(
            "/repos/octo/hello/pulls/7/reviews",
            "POST",
            json!({"event":event,"commit_id":"a".repeat(40),"body":"hi"}),
            json!({"id":1,"state":"APPROVED","commit_id":"a".repeat(40)}),
        );
        assert_unknown(id, input.clone(), vec![lookup.clone(), review.clone()]).await;
        review["response"]["body"] = json!({"text":"{"});
        assert_unknown(id, input.clone(), vec![lookup.clone(), review]).await;
    }

    let id = "gh.pull-request.merge";
    let input = json!({"owner":"octo","repo":"hello","number":7,"mergeMethod":"merge"});
    let mut merge = exchange(
        "/repos/octo/hello/pulls/7/merge",
        "PUT",
        json!({"sha":"a".repeat(40),"merge_method":"merge"}),
        json!({"merged":false,"message":"Checks\npend\u{7}ing"}),
    );
    let result = invoke(id, input.clone(), vec![lookup.clone(), merge.clone()]).await;
    assert_eq!(
        result,
        (
            1,
            "GitHub did not merge it: Checks pending\n".into(),
            vec![]
        )
    );
    for broken in [
        json!({"text":"{"}),
        json!({"json":{"merged":true}}),
        json!({"json":{"merged":true,"sha":"bad"}}),
    ] {
        merge["response"]["body"] = broken;
        assert_unknown(id, input.clone(), vec![lookup.clone(), merge.clone()]).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_mutations_report_unknown_outcomes_for_broken_graphql_replies() {
    for query in ["query { viewer { login } }", "mutation { change }"] {
        let input = json!({"query":query});
        for body in [
            json!({"text":"{"}),
            json!({"json":{}}),
            json!({"json":{"data":null}}),
        ] {
            let mut step = exchange("/graphql", "POST", input.clone(), Value::Null);
            step["response"]["body"] = body;
            if query.starts_with("mutation") {
                assert_unknown("gh.graphql.execute", input.clone(), vec![step]).await;
            } else {
                let result = invoke("gh.graphql.execute", input.clone(), vec![step]).await;
                assert_eq!(
                    result,
                    (3, "endpoint returned an invalid resource\n".into(), vec![])
                );
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_written_mutations_use_the_same_explicit_write_grant_with_nested_variables() {
    let document = "query Read { viewer { login } } mutation Write($input:AddLabelsToLabelableInput!) { addLabelsToLabelable(input:$input) { clientMutationId } }";
    let args = [
        "api",
        "graphql",
        "-f",
        &format!("query={document}"),
        "-f",
        "operationName=Write",
        "-f",
        "input[labelableId]=TEST_PR",
        "-f",
        "input[labelIds][]=TEST_A",
        "-f",
        "input[labelIds][]=TEST_B",
    ]
    .map(str::to_owned);
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &args, false)
        .await
        .unwrap()
    else {
        panic!("expected a GraphQL execution proposal")
    };
    assert_eq!(capability.as_str(), "gh.graphql.execute");
    let wire = json!({"query":document,"operationName":"Write","variables":{"input":{"labelableId":"TEST_PR","labelIds":["TEST_A","TEST_B"]}}});
    let reply = json!({"data":{"addLabelsToLabelable":{"clientMutationId":null}}});
    let step = exchange("/graphql", "POST", wire.clone(), reply.clone());
    for (args, stdin) in [
        (input, None),
        (
            json!({"query":document,"operationName":"Write","variablesJson":wire["variables"].to_string()}),
            None,
        ),
        (
            json!({"_stdinGraphql":true}),
            Some(wire.to_string().into_bytes()),
        ),
    ] {
        let (status, stderr, stdout) =
            invoke_with_stdin(capability.as_str(), args, vec![step.clone()], stdin).await;
        assert_eq!(status, 0, "{stderr}");
        assert_eq!(serde_json::from_slice::<Value>(&stdout).unwrap(), reply);
    }
}

const PAGINATION_HINT: &str = "--paginate needs a query that takes $endCursor: String, passes it as after:, and selects pageInfo { hasNextPage endCursor }\n";

async fn paginate_once(query: &str, page: &Value) -> (u8, String, Vec<u8>) {
    let step = exchange("/graphql", "POST", json!({"query":query}), page.clone());
    filtered(
        &[
            "api",
            "graphql",
            "-f",
            &format!("query={query}"),
            "--paginate",
        ],
        vec![step],
        None,
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn pagination_prints_a_null_connection_without_requesting_another_page() {
    let query = r#"query($endCursor:String){repository(owner:"o",name:"r"){object(expression:"missing"){... on Commit{history(first:2,after:$endCursor){pageInfo{hasNextPage endCursor}}}}}}"#;
    let page = json!({"data":{"repository":{"object":null}}});
    let (exit, stderr, stdout) = paginate_once(query, &page).await;
    assert_eq!((exit, stderr.as_str()), (0, ""));
    assert_eq!(stdout, format!("{page}\n").as_bytes());
}

#[tokio::test(flavor = "multi_thread")]
async fn pagination_keeps_a_confirmed_mutation_without_page_info() {
    let query =
        r#"mutation{addComment(input:{subjectId:"P7",body:"Hello"}){commentEdge{node{id}}}}"#;
    let page = json!({"data":{"addComment":{"commentEdge":{"node":{"id":"C1"}}}}});
    let (exit, stderr, stdout) = paginate_once(query, &page).await;
    assert_eq!((exit, stderr.as_str()), (0, ""));
    assert_eq!(stdout, format!("{page}\n").as_bytes());
}

#[tokio::test(flavor = "multi_thread")]
async fn pagination_distinguishes_omitted_forward_fields_from_malformed_page_info() {
    let invalid = "endpoint returned an invalid resource\n";
    for (fields, info, message) in [
        (
            "hasPreviousPage startCursor",
            json!({"hasPreviousPage":true,"startCursor":"first"}),
            PAGINATION_HINT,
        ),
        ("endCursor", json!({"endCursor":"last"}), PAGINATION_HINT),
        (
            "hasNextPage endCursor",
            json!({"hasNextPage":"yes","endCursor":"last"}),
            invalid,
        ),
        (
            "hasNextPage endCursor",
            json!({"hasNextPage":true,"endCursor":7}),
            invalid,
        ),
        ("hasNextPage endCursor", Value::Null, invalid),
    ] {
        let query = format!("{{viewer{{repositories(last:2){{pageInfo{{{fields}}}}}}}}}");
        let page = json!({"data":{"viewer":{"repositories":{"pageInfo":info}}}});
        let (exit, stderr, stdout) = paginate_once(&query, &page).await;
        assert_eq!((exit, stderr.as_str()), (3, message), "{info}");
        assert!(stdout.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pagination_explains_a_missing_or_unused_cursor_without_printing_a_duplicate_page() {
    for selects in [false, true] {
        let selection = if selects {
            "hasNextPage endCursor"
        } else {
            "hasNextPage"
        };
        let query = format!("{{viewer{{repositories(first:2){{pageInfo{{{selection}}}}}}}}}");
        let mut page = graphql_page(true);
        if !selects {
            page["data"]["viewer"]["repositories"]["pageInfo"] = json!({"hasNextPage":true});
        }
        let mut steps = vec![exchange(
            "/graphql",
            "POST",
            json!({"query":query}),
            page.clone(),
        )];
        if selects {
            steps.push(exchange(
                "/graphql",
                "POST",
                json!({"query":query,"variables":{"endCursor":"cursor"}}),
                page.clone(),
            ));
        }
        let (status, stderr, stdout) = filtered(
            &[
                "api",
                "graphql",
                "-f",
                &format!("query={query}"),
                "--paginate",
                "--slurp",
            ],
            steps,
            None,
        )
        .await;
        assert_eq!((status, stderr.as_str()), (3, PAGINATION_HINT));
        if selects {
            assert_eq!(
                serde_json::from_slice::<Value>(&stdout).unwrap(),
                json!([page])
            );
        } else {
            assert!(stdout.is_empty());
        }
    }
}

fn graphql_page(more: bool) -> Value {
    json!({"data":{"viewer":{"repositories":{"pageInfo":{"hasNextPage":more,"endCursor":"cursor"}}}}})
}

const PAGE_QUERY: &str = "query($endCursor:String) { viewer { repositories(first:2,after:$endCursor) { pageInfo { hasNextPage endCursor } } } }";

fn graphql_steps(last: &Value) -> Vec<Value> {
    let second = exchange(
        "/graphql",
        "POST",
        json!({"query":PAGE_QUERY,"variables":{"endCursor":"cursor"}}),
        last.clone(),
    );
    vec![
        exchange(
            "/graphql",
            "POST",
            json!({"query":PAGE_QUERY}),
            graphql_page(true),
        ),
        second,
    ]
}

async fn slurp_pages(steps: Vec<Value>, silent: bool) -> (u8, String, Vec<u8>) {
    let mut args =
        Vec::from(["api", "graphql", "-F", "query=@-", "--paginate", "--slurp"].map(str::to_owned));
    if silent {
        args.push("--silent".into());
    }
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &args, true)
        .await
        .unwrap()
    else {
        panic!("expected a GraphQL execution proposal")
    };
    assert_eq!(capability.as_str(), "gh.graphql.execute");
    invoke_with_stdin(
        capability.as_str(),
        input,
        steps,
        Some(PAGE_QUERY.as_bytes().to_vec()),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn graphql_paginate_advances_the_cursor_for_a_piped_document_and_slurps_envelopes() {
    let steps = graphql_steps(&graphql_page(false));
    let args = [
        "api",
        "graphql",
        "-F",
        "query=@-",
        "--paginate",
        "-q",
        ".data.viewer.repositories.pageInfo.hasNextPage",
    ];
    let query = |steps| filtered(&args, steps, Some(PAGE_QUERY.as_bytes().to_vec()));
    let (status, stderr, stdout) = query(steps.clone()).await;
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(stdout, b"true\nfalse\n");
    let mut repeated = steps;
    repeated[1]["response"]["body"]["json"] = graphql_page(true);
    let (status, stderr, stdout) = query(repeated).await;
    assert_eq!(status, 3);
    assert_eq!(stderr, PAGINATION_HINT);
    assert_eq!(stdout, b"true\n");

    let (status, stderr, stdout) = slurp_pages(graphql_steps(&graphql_page(false)), false).await;
    assert_eq!((status, stderr.as_str()), (0, ""));
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!([graphql_page(true), graphql_page(false)])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn slurp_closes_only_an_open_array_on_http_refusal() {
    for (http, exit, message) in [
        (
            429,
            75,
            "HTTP 429: GitHub is throttling this login. Wait 9 s before the next request. Every agent on this login shares it.\n",
        ),
        (
            502,
            3,
            "HTTP 502: GitHub failed, not your request; running it again may work; GitHub says: upstream failed\n",
        ),
    ] {
        let mut steps = graphql_steps(&json!({"message":"upstream failed"}));
        steps[1]["response"]["status"] = json!(http);
        if http == 429 {
            steps[1]["response"]["headers"]["Retry-After"] = json!("9");
        }
        let mut first = steps[0].clone();
        first["response"] = steps[1]["response"].clone();
        for (script, silent) in [(vec![first], false), (steps.clone(), true)] {
            let (status, stderr, stdout) = slurp_pages(script, silent).await;
            assert_eq!((status, stderr.as_str()), (exit, message));
            assert!(stdout.is_empty());
        }
        let (status, stderr, stdout) = slurp_pages(steps, false).await;
        assert_eq!((status, stderr.as_str()), (exit, message));
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap(),
            json!([graphql_page(true)])
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn slurp_keeps_both_pages_in_order_when_the_third_connection_drops() {
    let mut second = graphql_page(true);
    second["data"]["viewer"]["repositories"]["pageInfo"]["endCursor"] = json!("next");
    let mut steps = graphql_steps(&second);
    let mut third = exchange(
        "/graphql",
        "POST",
        json!({"query":PAGE_QUERY,"variables":{"endCursor":"next"}}),
        Value::Null,
    );
    third["response"]["status"] = json!(0);
    steps.push(third);
    let (status, stderr, stdout) = slurp_pages(steps, false).await;
    assert_eq!(
        (status, stderr.as_str()),
        (3, "the connection to GitHub failed (protocol)\n")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!([graphql_page(true), second])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn slurp_keeps_ordinary_graphql_errors_but_closes_the_array_before_a_limited_page() {
    let denied = json!({"data":null,"errors":[{"type":"FORBIDDEN","message":"denied"}]});
    let (status, stderr, stdout) = slurp_pages(graphql_steps(&denied), false).await;
    assert_eq!(
        (status, stderr.as_str()),
        (3, "GitHub GraphQL: FORBIDDEN: denied\n")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!([graphql_page(true), denied])
    );

    for kind in ["RATE_LIMITED", "RATE_LIMIT"] {
        let limited = json!({"data":{"viewer":{"login":"sample-login"}},"errors":[
            {"message":"first"},{"type":kind,"message":"limit for sample-login"}
        ]});
        for silent in [false, true] {
            let mut steps = graphql_steps(&limited);
            steps[1]["response"]["headers"]["Retry-After"] = json!("9");
            let (status, stderr, stdout) = slurp_pages(steps, silent).await;
            assert_eq!(status, 75);
            assert_eq!(
                stderr,
                "HTTP 200: GitHub is throttling this login. Wait 9 s before the next request. Every agent on this login shares it.\n"
            );
            if silent {
                assert!(stdout.is_empty());
            } else {
                assert_eq!(
                    serde_json::from_slice::<Value>(&stdout).unwrap(),
                    json!([graphql_page(true)])
                );
            }
        }
    }
}

fn shell_words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted, mut started) = (vec![], String::new(), false, false);
    for c in line.chars() {
        match c {
            '\'' => (quoted, started) = (!quoted, true),
            ' ' if !quoted && started => {
                words.push(std::mem::take(&mut word));
                started = false;
            }
            ' ' if !quoted => {}
            _ => {
                word.push(c);
                started = true;
            }
        }
    }
    assert!(!quoted, "unbalanced quote in {line}");
    words.extend(started.then_some(word));
    words
}

fn review_pull(
    number: u32,
    draft: bool,
    decision: Option<&str>,
    requested: Value,
    reviews: Value,
) -> Value {
    let requested = requested.as_array().expect("requested reviewers").clone();
    let reviews = reviews.as_array().expect("reviews").clone();
    json!({"number":number,"isDraft":draft,"reviewDecision":decision,
        "reviewRequests":{"totalCount":requested.len(),"nodes":requested.into_iter().map(|reviewer| json!({"requestedReviewer":reviewer})).collect::<Vec<_>>()},
        "reviews":{"totalCount":reviews.len(),"nodes":reviews}})
}

#[tokio::test(flavor = "multi_thread")]
async fn the_review_query_api_help_prints_runs_as_printed_over_two_pages_of_open_pull_requests() {
    let CommandRunOutcome::Rendered { stdout, status, .. } = registry()
        .await
        .run_command("gh", &["api".to_owned(), "--help".to_owned()], false)
        .await
        .expect("api help")
    else {
        panic!("api help must render")
    };
    assert_eq!(status, 0);
    let printed = stdout
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("gh api graphql "))
        .expect("api help prints the review query");
    let mut argv = shell_words(
        &printed
            .replace("owner=OWNER", "owner=octo")
            .replace("name=REPO", "name=hello"),
    );
    assert_eq!(argv.remove(0), "gh");
    let query = argv
        .iter()
        .find_map(|word| word.strip_prefix("query="))
        .expect("the printed command carries its query")
        .to_owned();
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &argv, false)
        .await
        .expect("review query")
    else {
        panic!("the printed review query must propose")
    };
    assert_eq!(capability.as_str(), "gh.graphql.execute");
    let page = |nodes: Value, next: Option<&str>| {
        json!({"data":{"repository":{"pullRequests":{"nodes":nodes,
            "pageInfo":{"hasNextPage":next.is_some(),"endCursor":next}}}}})
    };
    let user = |state: &str, kind: &str| json!({"state":state,"author":{"__typename":kind,"login":"someone"}});
    let first = page(
        json!([
            review_pull(
                1,
                false,
                Some("REVIEW_REQUIRED"),
                json!([{"__typename":"User","login":"octocat"}]),
                json!([])
            ),
            review_pull(
                2,
                false,
                Some("REVIEW_REQUIRED"),
                json!([{"__typename":"Team","slug":"maintainers"}]),
                json!([user("COMMENTED", "User")])
            ),
            review_pull(3, false, Some("REVIEW_REQUIRED"), json!([null]), json!([])),
        ]),
        Some("Y3Vyc29yOjM="),
    );
    let second = page(
        json!([
            review_pull(
                4,
                false,
                Some("REVIEW_REQUIRED"),
                json!([]),
                json!([user("COMMENTED", "Bot")])
            ),
            review_pull(
                5,
                true,
                None,
                json!([{"__typename":"User","login":"octocat"}]),
                json!([])
            ),
            review_pull(6, false, Some("REVIEW_REQUIRED"), json!([]), json!([])),
        ]),
        None,
    );
    let steps = vec![
        exchange(
            "/graphql",
            "POST",
            json!({"query":query,"variables":{"owner":"octo","name":"hello"}}),
            first.clone(),
        ),
        exchange(
            "/graphql",
            "POST",
            json!({"query":query,"variables":{"owner":"octo","name":"hello","endCursor":"Y3Vyc29yOjM="}}),
            second.clone(),
        ),
    ];
    let (status, stderr, stdout) = invoke(capability.as_str(), input, steps).await;
    assert_eq!(status, 0, "{stderr}");
    let pages = String::from_utf8(stdout)
        .expect("UTF-8 pages")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("one JSON page per line"))
        .collect::<Vec<_>>();
    assert_eq!(pages, [first, second]);
    let numbers = pages
        .iter()
        .flat_map(|page| {
            page["data"]["repository"]["pullRequests"]["nodes"]
                .as_array()
                .expect("nodes")
                .iter()
                .map(|pull| pull["number"].as_u64().expect("number"))
        })
        .collect::<Vec<_>>();
    assert_eq!(numbers, [1, 2, 3, 4, 5, 6]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_branch_list_refuses_bad_input_before_http_and_prints_no_rows_from_a_bad_reply() {
    for extra in [
        json!({"page":0}),
        json!({"perPage":0}),
        json!({"perPage":101}),
        json!({"branch":null}),
        json!({"branch":"main","page":1}),
        json!({"branch":"main","perPage":30}),
        json!({"protected":true}),
        json!({"owner":"a/b"}),
    ] {
        let mut input = json!({"owner":"o","repo":"r"});
        input
            .as_object_mut()
            .expect("input")
            .extend(extra.as_object().expect("extra").clone());
        let (status, stderr, stdout) = invoke("gh.branch.read", input, vec![]).await;
        assert_ne!(status, 0, "{extra}");
        assert_eq!(
            stderr, "input does not match the capability contract\n",
            "{extra}"
        );
        assert!(stdout.is_empty(), "{extra}");
    }
    let good = json!({"name":"main","commit":{"sha":"a".repeat(40)},"protected":false});
    for (reply, cause) in [
        (
            json!({"message":"moved"}),
            "invalid type: map, expected a sequence",
        ),
        (
            json!([good, {"name":"next","commit":{"sha":"a".repeat(40)}}]),
            "missing field `protected`",
        ),
        (
            json!([good, {"name":"next","commit":{"sha":"abc"},"protected":false}]),
            "branch \"next\" has no 40-hex commit.sha",
        ),
    ] {
        let (status, stderr, stdout) = invoke(
            "gh.branch.read",
            json!({"owner":"o","repo":"r","perPage":2}),
            vec![exchange(
                "/repos/o/r/branches?per_page=2",
                "GET",
                Value::Null,
                reply,
            )],
        )
        .await;
        assert_eq!(status, 3, "{stderr}");
        let prefix = "endpoint GET /repos/o/r/branches?per_page=2 returned an invalid resource: ";
        assert!(
            stderr.starts_with(&format!("{prefix}{cause}")),
            "{cause}: {stderr}"
        );
        assert!(stdout.is_empty());
    }
    let mut missing = exchange("/repos/o/r/branches", "GET", Value::Null, json!({}));
    missing["response"]["status"] = json!(404);
    let (status, stderr, stdout) = invoke(
        "gh.branch.read",
        json!({"owner":"o","repo":"r"}),
        vec![missing],
    )
    .await;
    assert_eq!(
        (status, stderr.as_str()),
        (
            3,
            "HTTP 404: not found, or not visible to this credential; GitHub gave no reason.\n"
        )
    );
    assert!(stdout.is_empty());
}

#[path = "support/labels.rs"]
mod labels;

async fn run_label_edit(args: Vec<&str>, id: &str, expected: Value, steps: Vec<Value>) -> Value {
    let argv = ["pr", "edit"]
        .into_iter()
        .chain(args)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let outcome = registry()
        .await
        .run_command("gh", &argv, false)
        .await
        .unwrap();
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = outcome
    else {
        panic!("expected label proposal: {outcome:?}")
    };
    assert_eq!(capability.as_str(), id);
    assert_eq!(input, expected);
    let (status, stderr, stdout) = invoke(id, input, steps).await;
    assert_eq!((status, stderr), (0, String::new()));
    serde_json::from_slice(&stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn repeated_label_flags_and_comma_lists_produce_a_receipt_that_cleans_up_both_labels() {
    use labels::*;
    let added = run_label_edit(
        vec![
            "7",
            "-R",
            "octo/hello",
            "--add-label",
            "a",
            "--add-label",
            "a,b",
        ],
        ADD,
        input(&["a", "a", "b"]),
        vec![pull(&[]), post("a"), post("b")],
    )
    .await;
    assert_eq!(added, json!({"done":["a","b"],"absentBefore":["a","b"]}));

    let mut cleanup = input(&[]);
    cleanup["labels"] = added["absentBefore"].clone();
    let (status, stderr, stdout) = invoke(
        REMOVE,
        cleanup,
        vec![pull(&["a", "b"]), delete("a"), delete("b")],
    )
    .await;
    assert_eq!((status, stderr), (0, String::new()));
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!({"done":["a","b"],"alreadyAbsent":[]})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_removal_accepts_twenty_supplied_names_and_reaches_the_last_distinct_label() {
    use labels::*;
    let mut names = ["z"; 20];
    names[19] = "a";
    let (status, stderr, stdout) = invoke(
        REMOVE,
        input(&names),
        vec![pull(&["a", "Z"]), delete("z"), delete("a")],
    )
    .await;
    assert_eq!((status, stderr), (0, String::new()));
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!({"done":["z","a"],"alreadyAbsent":[]})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_edit_verifies_the_pull_then_writes_one_label_at_a_time_in_argument_order() {
    use labels::*;
    for (args, id, expected, steps, receipt) in [
        (
            vec![
                "7",
                "-R",
                "octo/hello",
                "--add-label",
                "first,Écho",
                "--add-label",
                "écho,needs review",
            ],
            ADD,
            input(&["first", "Écho", "écho", "needs review"]),
            vec![
                pull(&["First"]),
                post("first"),
                post("Écho"),
                post("needs review"),
            ],
            json!({"done":["first","Écho","needs review"],"absentBefore":["Écho","needs review"]}),
        ),
        (
            vec![
                "https://github.com/octo/hello/pull/7",
                "--remove-label",
                "team:blue,missing",
                "--remove-label",
                "TEAM:blue,area x/y:z,Missing",
            ],
            REMOVE,
            input(&["team:blue", "missing", "TEAM:blue", "area x/y:z", "Missing"]),
            vec![
                pull(&["area x/y:z", "team:blue", "other"]),
                delete("team:blue"),
                delete("area%20x%2Fy%3Az"),
            ],
            json!({"done":["team:blue","area x/y:z"],"alreadyAbsent":["missing"]}),
        ),
    ] {
        assert_eq!(run_label_edit(args, id, expected, steps).await, receipt);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn label_edits_stop_at_an_issue_failed_read_or_wrong_pull_number() {
    use labels::*;
    for id in [ADD, REMOVE] {
        for (status, number, message) in [
            (
                404,
                7,
                "HTTP 404: not found, or not visible to this credential; GitHub gave no reason.\n",
            ),
            (
                401,
                7,
                "HTTP 401: credential rejected: expired, revoked or malformed; GitHub gave no reason.\n",
            ),
            (200, 8, "endpoint returned an invalid resource\n"),
        ] {
            let mut read = pull(&["ready"]);
            read["response"]["status"] = json!(status);
            read["response"]["body"]["json"]["number"] = json!(number);
            let (exit, stderr, stdout) = invoke(id, input(&["ready"]), vec![read]).await;
            assert_eq!(exit, 3);
            assert_eq!(stderr, message);
            assert!(stdout.is_empty());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_404_on_the_first_label_delete_reports_skips_once_and_stops_before_the_next_delete() {
    use labels::*;
    let mut failure = delete("a");
    failure["response"]["status"] = json!(404);
    let (status, stderr, stdout) = invoke(
        REMOVE,
        input(&["missing", "Missing", "a", "a", "b"]),
        vec![pull(&["A", "b"]), failure],
    )
    .await;
    assert_eq!(status, 3);
    assert_eq!(
        stderr,
        "HTTP 404: not found, or not visible to this credential; GitHub gave no reason.\n"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!({"done":[],"alreadyAbsent":["missing"],"failed":"a"})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn label_removal_needs_evidence_to_skip_and_a_delete_404_stops_the_batch() {
    use labels::*;
    let read = pull(&["first", "second", "third"]);
    let mut unknown = read.clone();
    unknown["response"]["body"]["json"]
        .as_object_mut()
        .unwrap()
        .remove("labels");
    for pull in [read, unknown] {
        let mut failure = delete("second");
        failure["response"]["status"] = json!(404);
        let (status, stderr, stdout) = invoke(
            REMOVE,
            input(&["first", "First", "second", "third"]),
            vec![pull, delete("first"), failure],
        )
        .await;
        assert_eq!(status, 3);
        assert_eq!(
            stderr,
            "HTTP 404: not found, or not visible to this credential; GitHub gave no reason.\n"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap(),
            json!({"done":["first"],"failed":"second","alreadyAbsent":[]})
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unconfirmed_label_add_preserves_progress_without_retrying() {
    use labels::*;
    let mut failure = post("second");
    failure["response"]["status"] = json!(503);
    let (exit, stderr, stdout) = invoke(
        ADD,
        input(&["first", "FIRST", "second", "third"]),
        vec![pull(&[]), post("first"), failure],
    )
    .await;
    assert_eq!(exit, 5);
    assert_eq!(
        stderr,
        "write outcome is unknown, read state first (HTTP 503)\n"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!({"done":["first"],"absentBefore":["first"],"failed":"second"})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_label_calls_refuse_direction_overrides_and_invalid_batches_before_http() {
    use labels::*;
    for (id, field) in [(ADD, "removeLabels"), (REMOVE, "addLabels")] {
        let mut mixed = input(&["first"]);
        mixed[field] = json!(["other"]);
        let (exit, stderr, stdout) = invoke(id, mixed, vec![]).await;
        assert_eq!(exit, 2);
        assert!(stderr.contains(field), "{stderr}");
        assert!(stdout.is_empty());
        for name in [" b", "b ", "b\u{a0}"] {
            let (exit, stderr, stdout) = invoke(id, input(&["a", name]), vec![]).await;
            assert_eq!(exit, 2);
            assert_eq!(
                stderr,
                "remove leading or trailing whitespace from label 2\n"
            );
            assert!(stdout.is_empty());
        }
        for names in [&[][..], &["first", ""], &["first", ".."], &["a"; 21]] {
            let (exit, stderr, stdout) = invoke(id, input(names), vec![]).await;
            assert_eq!(exit, 2);
            assert!(stderr.contains("supply 1–20 nonblank labels"), "{stderr}");
            assert!(stdout.is_empty());
        }
    }
}

fn direct_search_note(kind: &str, failure: &str) -> Option<Value> {
    let mut notes = Vec::new();
    if kind == "pr" {
        notes.extend([
            "GitHub's search doesn't return branch names",
            "GitHub's search didn't say when these were merged",
        ]);
    }
    if !failure.is_empty() {
        notes.push(failure.trim_end());
    }
    (!notes.is_empty()).then(|| Value::String(notes.join("\n")))
}

fn list_item(number: usize) -> Value {
    json!({"id":number,"number":number,"title":"Fix","state":"open",
        "repository_url":"https://example.test/repos/o/r","user":{"login":"dev"},
        "head":{"ref":"topic","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)},
        "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"})
}

fn list_page(path: &str, body: Value, next: bool) -> Value {
    let mut step = exchange(path, "GET", Value::Null, body);
    if next {
        step["response"]["headers"]["link"] = json!("<next>; rel=\"next\"");
    }
    step
}

#[tokio::test(flavor = "multi_thread")]
async fn order_needs_sort_and_keeps_the_results_and_page_notice_at_the_query_limit() {
    let words = "x".repeat(502);
    for (sort, suffix, warning) in [
        (false, "", "--order was ignored: it needs --sort\n"),
        (true, "&sort=updated&order=desc", ""),
    ] {
        let mut args = vec![
            "search", "prs", "-R", "o/r", &words, "--label", "x", "--json", "number", "--order",
            "desc", "-L", "1",
        ];
        if sort {
            args.extend(["--sort", "updated"]);
        }
        let page = list_page(
            &format!(
                "/search/issues?q=repo%3Ao%2Fr%20{words}%20is%3Apr%20label%3A%22x%22{suffix}&page=1&per_page=1"
            ),
            json!({"total_count":2,"incomplete_results":false,"items":[list_item(7)]}),
            true,
        );
        let (status, stderr, stdout) = filtered(&args, vec![page], None).await;
        assert_eq!(
            (status, stderr),
            (0, format!("showing 1 of 2; -L goes to 100\n{warning}"))
        );
        assert_eq!(stdout, b"[{\"number\":7}]\n");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_view_comments_still_prints_the_conversation_in_text() {
    let steps = vec![
        exchange("/repos/o/r/pulls/7", "GET", Value::Null, list_item(7)),
        exchange(
            "/repos/o/r/issues/7/comments?per_page=100",
            "GET",
            Value::Null,
            json!([{"user":{"login":"dev"},"body":"Ready","created_at":"2026-01-01T00:00:00Z"}]),
        ),
    ];
    assert_read(
        &["pr", "view", "7", "-R", "o/r", "--comments"],
        steps,
        json!("title:\tFix\nstate:\tOPEN\nauthor:\tdev\nurl:\t-\n--\n\ndev\tReady\n"),
        "reviews are not shown; use --json reviews\n",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn search_limits_change_only_the_notice_and_never_request_a_probe_page() {
    for (count, note) in [
        (30, "showing 30 of 412; -L goes to 100\n"),
        (100, "showing 100 of 412\n"),
    ] {
        let mut args = vec!["search", "prs", "-R", "o/r", "--json", "number"];
        if count == 100 {
            args.extend(["-L", "100"]);
        }
        let items = (1..=count).map(list_item).collect::<Vec<_>>();
        let rows = (1..=count)
            .map(|number| json!({"number":number}))
            .collect::<Vec<_>>();
        let expected = serde_json::to_string(&rows).unwrap() + "\n";
        for next in [false, true] {
            let page = list_page(
                &format!("/search/issues?q=repo%3Ao%2Fr%20is%3Apr&page=1&per_page={count}"),
                json!({"total_count":if next {412} else {count},"incomplete_results":false,"items":items}),
                next,
            );
            let (status, stderr, stdout) = filtered(&args, vec![page], None).await;
            assert_eq!((status, stderr.as_str()), (0, if next { note } else { "" }));
            assert_eq!(stdout, expected.as_bytes());
            assert_eq!(serde_json::from_slice::<Vec<Value>>(&stdout).unwrap(), rows);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn semantic_and_hybrid_search_keep_their_single_page_when_github_reports_more_hits() {
    for kind in ["semantic", "hybrid"] {
        let page = list_page(
            &format!(
                "/search/issues?q=repo%3Ao%2Fr%20term%20is%3Aissue&search_type={kind}&page=1&per_page=30"
            ),
            json!({"total_count":40,"incomplete_results":false,"items":[list_item(7)]}),
            true,
        );
        let (status, stderr, stdout) = filtered(
            &[
                "search",
                "issues",
                "term",
                "-R",
                "o/r",
                "--search-type",
                kind,
                "--json",
                "number",
            ],
            vec![page],
            None,
        )
        .await;
        assert_eq!(
            (status, stderr.as_str()),
            (3, "GitHub counted 40 matches and sent 1\n")
        );
        assert_eq!(stdout, b"[{\"number\":7}]\n");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_another_unique_issue_proves_a_filtered_list_left_out_a_match() {
    let mut pull = list_item(2);
    pull["pull_request"] = json!({});
    for (last, next, note) in [
        (pull.clone(), false, ""),
        (
            pull,
            true,
            "showing the first 1; there may be more matches. -L goes to 100\n",
        ),
        (
            list_item(3),
            false,
            "showing the first 1; there are more. -L goes to 100\n",
        ),
    ] {
        let page = list_page(
            "/repos/o/r/issues?state=open&page=1&per_page=100",
            json!([list_item(1), list_item(1), last]),
            next,
        );
        let (status, stderr, stdout) = filtered(
            &["issue", "list", "-R", "o/r", "-L", "1", "--json", "number"],
            vec![page],
            None,
        )
        .await;
        assert_eq!((status, stderr.as_str()), (0, note));
        assert_eq!(stdout, b"[{\"number\":1}]\n");
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap(),
            json!([{"number":1}])
        );
    }
    let page = list_page(
        "/repos/o/r/issues?state=open&labels=bug&page=2&per_page=20",
        json!([list_item(1)]),
        true,
    );
    let (status, stderr, stdout) = invoke(
        "gh.issue.list",
        json!({"owner":"o","repo":"r","page":2,"label":["bug"]}),
        vec![page],
    )
    .await;
    assert_eq!((status, stderr.as_str()), (0, ""));
    let direct: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(direct["page"], 2);
    assert_eq!(direct["hasMore"], true);
    assert_eq!(direct["issues"][0]["number"], 1);
    assert_eq!(
        direct["note"],
        "showing 1 on page 2; there may be more matches"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_identify_their_scope_and_discard_all_rows_on_a_second_page_refusal() {
    let repo = json!({"id":1,"name":"r","full_name":"o/r","owner":{"login":"o"},"default_branch":"main","private":false,"fork":false,"updated_at":"2026-01-02T00:00:00Z"});
    for (id, path, item, field, output, note) in [
        (
            "gh.pull-request.list",
            "/repos/o/r/pulls?state=open",
            list_item(1),
            "number",
            "[{\"number\":1}]\n",
            "showing the first 1; there are more. -L goes to 100\n",
        ),
        (
            "gh.issue.list",
            "/repos/o/r/issues?state=open",
            list_item(1),
            "number",
            "[{\"number\":1}]\n",
            "showing the first 1; there may be more matches. -L goes to 100\n",
        ),
        (
            "gh.repo.list",
            "/users/o/repos?type=owner",
            repo,
            "name",
            "[{\"name\":\"r\"}]\n",
            "public repositories only\nshowing the first 1; there are more. -L goes to 100\n",
        ),
        (
            "gh.search.prs",
            "/search/issues?q=repo%3Ao%2Fr%20is%3Apr",
            list_item(1),
            "number",
            "[{\"number\":1}]\n",
            "showing 1 of 412; -L goes to 100\n",
        ),
    ] {
        let mut input = json!({"owner":"o","_cliLimit":1,"_cliOutput":field});
        if id != "gh.repo.list" {
            input["repo"] = json!("r");
        }
        let search = id == "gh.search.prs";
        let page = |n, limit, empty| {
            let size = if id == "gh.issue.list" { 100 } else { limit };
            let items = if empty { json!([]) } else { json!([item]) };
            let body = if search {
                json!({"total_count":if empty {0} else {412},"incomplete_results":false,"items":items})
            } else {
                items
            };
            list_page(&format!("{path}&page={n}&per_page={size}"), body, !empty)
        };
        if id == "gh.repo.list" {
            let mut last = page(1, 30, false);
            last["response"]["headers"] = json!({});
            let (status, stderr, stdout) = invoke(id, json!({"owner":"o"}), vec![last]).await;
            assert_eq!((status, stderr.as_str()), (0, ""));
            let direct: Value = serde_json::from_slice(&stdout).unwrap();
            assert_eq!(direct["note"], "public repositories only");
            assert_eq!(direct["repositories"][0]["name"], "r");
        }
        let (status, stderr, stdout) = invoke(id, input.clone(), vec![page(1, 1, false)]).await;
        assert_eq!(
            (status, stderr.as_str(), stdout.as_slice()),
            (0, note, output.as_bytes()),
            "{id}"
        );
        let (status, stderr, stdout) = invoke(id, input.clone(), vec![page(1, 1, true)]).await;
        let empty = match id {
            "gh.search.prs" => "no results among repositories this login can see\n",
            "gh.repo.list" => "public repositories only\nno matches for o\n",
            _ => "no matches in o/r\n",
        };
        assert_eq!(
            (status, stderr.as_str(), stdout.as_slice()),
            (0, empty, b"[]\n".as_slice()),
            "{id}"
        );
        input["_cliLimit"] = json!(2);
        let mut failure = page(2, 2, true);
        failure["response"]["status"] = json!(502);
        let (status, stderr, stdout) = invoke(id, input, vec![page(1, 2, false), failure]).await;
        assert_eq!(
            (status, stderr.as_str()),
            (
                3,
                "HTTP 502: GitHub failed, not your request; running it again may work\n"
            ),
            "{id}"
        );
        assert!(stdout.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stopped_lists_keep_matches_and_point_to_a_scoped_search() {
    for (id, path, hint) in [
        (
            "gh.issue.list",
            "/repos/o/r/issues?state=open",
            "issues -R o/r",
        ),
        (
            "gh.pull-request.list",
            "/repos/o/r/pulls?state=open",
            "prs -R o/r",
        ),
        (
            "gh.repo.list",
            "/users/o/repos?type=owner",
            "repos --owner o",
        ),
    ] {
        let repo = id == "gh.repo.list";
        let mut input = if repo {
            json!({"owner":"o","language":"Rust","_cliOutput":"name"})
        } else {
            json!({"owner":"o","repo":"r","_cliOutput":"number"})
        };
        if id == "gh.pull-request.list" {
            input["author"] = json!("dev");
        }
        let steps = (1..=10)
            .map(|page| {
                let items = if repo {
                    json!([{
                        "id": page, "name": "r", "full_name": "o/r", "owner": {"login":"o"},
                        "language": if page == 1 { "Rust" } else { "Go" },
                        "default_branch":"main", "private":false, "fork":false,
                        "updated_at":"2026-01-02T00:00:00Z"
                    }])
                } else if id == "gh.issue.list" {
                    json!(vec![list_item(1); 100])
                } else {
                    json!([list_item(1)])
                };
                list_page(&format!("{path}&page={page}&per_page=100"), items, true)
            })
            .collect();
        let (status, stderr, stdout) = invoke(id, input, steps).await;
        let count = if id == "gh.issue.list" { "1,000" } else { "10" };
        let scope = if repo {
            "public repositories only\n"
        } else {
            ""
        };
        assert_eq!(status, 3, "{stderr}");
        assert_eq!(
            stderr,
            format!(
                "{scope}stopped after {count} items; there may be more matches. gh search {hint} filters on GitHub's side\n"
            )
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap(),
            if repo {
                json!([{"name":"r"}])
            } else {
                json!([{"number":1}])
            }
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn short_searches_count_received_hits_before_deduplication() {
    let page = list_page(
        "/search/issues?q=repo%3Ao%2Fr%20is%3Apr&page=1&per_page=30",
        json!({"total_count":40,"incomplete_results":false,"items":[list_item(7),list_item(7)]}),
        false,
    );
    let (status, stderr, stdout) = filtered(
        &["search", "prs", "-R", "o/r", "--json", "number"],
        vec![page],
        None,
    )
    .await;
    assert_eq!(
        (status, stderr.as_str()),
        (3, "GitHub counted 40 matches and sent 2\n")
    );
    assert_eq!(stdout, b"[{\"number\":7}]\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn commit_files_and_cut_text_keep_their_payloads_free_of_notices() {
    let body = json!({"sha":"a".repeat(40),"files":vec![json!({"filename":"demo.rs"});300]});
    let path = "repos/o/r/commits/main";
    let (status, stderr, stdout) = filtered(
        &["api", path],
        vec![list_page(&format!("/{path}"), body.clone(), true)],
        None,
    )
    .await;
    assert_eq!(
        (status, stderr.as_str()),
        (0, "showing the first 300 files; there are more\n")
    );
    assert_eq!(serde_json::from_slice::<Value>(&stdout).unwrap(), body);
    let text = "a".repeat(196607) + "é";
    for selected in [true, false] {
        let mut args = vec!["repo", "read-file", "big", "-R", "o/r"];
        if selected {
            args.extend(["--json", "content"]);
        }
        let body = json!({"type":"file","path":"big","sha":"abc","encoding":"base64","content":base64::engine::general_purpose::STANDARD.encode(&text)});
        let (status, stderr, stdout) = filtered(
            &args,
            vec![list_page("/repos/o/r/contents/big", body, false)],
            None,
        )
        .await;
        assert_eq!(
            (status, stderr.as_str()),
            (
                0,
                "showing 196607 of 196609 bytes; a git clone has the whole file\n"
            )
        );
        if selected {
            assert_eq!(
                serde_json::from_slice::<Value>(&stdout).unwrap(),
                json!({"content":"a".repeat(196607)})
            );
        } else {
            assert_eq!(stdout, vec![b'a'; 196607]);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_search_lists_compare_the_last_page_offset_and_raw_hits_with_the_total() {
    for (id, kind, key) in [
        ("gh.issue.list", "issue", "issues"),
        ("gh.pull-request.list", "pr", "pullRequests"),
    ] {
        let path = format!(
            "/search/issues?q=bug%20repo%3Ao%2Fr%20is%3A{kind}%20is%3Aopen&page=2&per_page=20"
        );
        let items = (21..=37).map(list_item).collect::<Vec<_>>();
        for (total, exit, note) in [
            (37, 0, ""),
            (40, 3, "GitHub counted 40 matches and sent 37\n"),
        ] {
            let page = list_page(
                &path,
                json!({"total_count":total,"incomplete_results":false,"items":items}),
                false,
            );
            let (status, stderr, stdout) = invoke(
                id,
                json!({"owner":"o","repo":"r","search":"bug","page":2,"perPage":20}),
                vec![page],
            )
            .await;
            assert_eq!((status, stderr.as_str()), (exit, note), "{id}");
            let result: Value = serde_json::from_slice(&stdout).unwrap();
            assert_eq!(result["page"], 2);
            assert_eq!(result["hasMore"], false);
            assert_eq!(result.get("note"), direct_search_note(kind, note).as_ref());
            if kind == "pr" {
                assert_eq!(result[key][0].get("mergedAt"), Some(&Value::Null));
            }
            let numbers = result[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["number"].as_u64().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(numbers, (21..=37).collect::<Vec<_>>());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn surplus_issues_and_pulls_need_only_identity_and_filter_fields() {
    let mut second = list_item(2);
    second["labels"] = json!(vec![json!({"name":"bug"}); 21]);
    for (id, path, filter) in [
        ("gh.issue.list", "issues", json!({})),
        ("gh.pull-request.list", "pulls", json!({"author":"dev"})),
        ("gh.pull-request.list", "pulls", json!({"draft":false})),
    ] {
        let mut input = filter;
        input["owner"] = json!("o");
        input["repo"] = json!("r");
        input["_cliLimit"] = json!(1);
        input["_cliOutput"] = json!("labels");
        let mut first = list_item(1);
        first["draft"] = json!(false);
        second["draft"] = json!(false);
        let page = list_page(
            &format!("/repos/o/r/{path}?state=open&page=1&per_page=100"),
            json!([first, second]),
            false,
        );
        let (status, stderr, stdout) = invoke(id, input, vec![page]).await;
        assert_eq!(
            (status, stderr.as_str()),
            (0, "showing the first 1; there are more. -L goes to 100\n"),
            "{id}"
        );
        assert_eq!(stdout, b"[{\"labels\":[]}]\n");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn surplus_repositories_need_only_identity_and_filter_fields() {
    let first = json!({"id":1,"name":"r","full_name":"o/r","owner":{"login":"o"},"language":"Rust",
        "default_branch":"main","private":false,"fork":false,"updated_at":"2026-01-02T00:00:00Z"});
    let page = list_page(
        "/users/o/repos?type=owner&page=1&per_page=100",
        json!([first,{"id":2,"language":"Go"},{"id":3,"language":"Rust"}]),
        false,
    );
    let (status, stderr, stdout) = invoke(
        "gh.repo.list",
        json!({"owner":"o","language":"Rust","_cliLimit":1,"_cliOutput":"name"}),
        vec![page],
    )
    .await;
    assert_eq!(
        (status, stderr.as_str()),
        (
            0,
            "public repositories only\nshowing the first 1; there are more. -L goes to 100\n"
        )
    );
    assert_eq!(stdout, b"[{\"name\":\"r\"}]\n");
}

async fn assert_read(words: &[&str], steps: Vec<Value>, expected: Value, note: &str) {
    let (status, stderr, stdout) = filtered(words, steps, None).await;
    assert_eq!((status, stderr.as_str()), (0, note), "{words:?}");
    if let Some(text) = expected.as_str() {
        assert_eq!(stdout, text.as_bytes(), "{words:?}");
    } else {
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap(),
            expected,
            "{words:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn search_prs_distinguishes_merged_from_closed_in_one_page() {
    let mut closed = list_item(2);
    closed["state"] = json!("closed");
    closed["pull_request"] = json!({"merged_at":null});
    let mut merged = list_item(3);
    merged["state"] = json!("closed");
    merged["pull_request"] = json!({"merged_at":"2026-01-03T00:00:00Z"});
    let page = list_page(
        "/search/issues?q=repo%3Ao%2Fr%20is%3Apr&page=1&per_page=30",
        json!({"total_count":3,"incomplete_results":false,"items":[list_item(1),closed,merged]}),
        false,
    );
    assert_read(
        &["search", "prs", "-R", "o/r", "--json", "state"],
        vec![page],
        json!([{"state":"open"},{"state":"closed"},{"state":"merged"}]),
        "",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_views_keep_the_pull_state_with_and_without_comments() {
    for (state, merged_at, draft, header, selected) in [
        (
            "closed",
            json!("2026-01-03T00:00:00Z"),
            false,
            "MERGED",
            "MERGED",
        ),
        ("open", Value::Null, true, "DRAFT", "OPEN"),
        ("closed", Value::Null, true, "CLOSED", "CLOSED"),
    ] {
        let mut item = list_item(7);
        item["state"] = json!(state);
        item["pull_request"] = json!({"merged_at":merged_at});
        item["draft"] = json!(draft);
        item["body"] = json!("Details");
        let issue = list_page("/repos/o/r/issues/7", item, false);
        let mut args = vec!["issue", "view", "7", "-R", "o/r"];
        let text = format!("title:\tFix\nstate:\t{header}\nauthor:\tdev\nurl:\t-\n--\nDetails\n");
        assert_read(&args, vec![issue.clone()], json!(text), "").await;
        args.push("--comments");
        let comments = list_page(
            "/repos/o/r/issues/7/comments?per_page=100",
            json!([{"user":{"login":"reed"},"created_at":"2026-01-02T00:00:00Z","body":"Ready"}]),
            false,
        );
        assert_read(
            &args,
            vec![issue.clone(), comments],
            json!(format!("{text}reed\tReady\n")),
            "",
        )
        .await;
        args.pop();
        args.extend(["--json", "state"]);
        assert_read(&args, vec![issue], json!({"state":selected}), "").await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_search_distinguishes_merged_pulls_from_closed_issues() {
    let mut issue = list_item(1);
    issue["state"] = json!("closed");
    let mut pull = list_item(2);
    pull["state"] = json!("closed");
    pull["pull_request"] = json!({"merged_at":"2026-01-03T00:00:00Z"});
    let page = list_page(
        "/search/issues?q=repo%3Ao%2Fr&page=1&per_page=30",
        json!({"total_count":2,"incomplete_results":false,"items":[issue,pull]}),
        false,
    );
    let mut args = vec!["search", "issues", "-R", "o/r", "--include-prs"];
    let repo = r#"{"name":"r","nameWithOwner":"o/r"}"#;
    assert_read(
        &args,
        vec![page.clone()],
        json!(format!("1\tFix\t{repo}\tclosed\n2\tFix\t{repo}\tmerged\n")),
        "",
    )
    .await;
    args.extend(["--json", "state"]);
    assert_read(
        &args,
        vec![page],
        json!([{"state":"closed"},{"state":"merged"}]),
        "",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_search_backed_pull_lists_refuse_branch_fields_before_http() {
    for (flag, fields, missing) in [
        ("search", "headRefName", "headRefName"),
        ("app", "headRefOid", "headRefOid"),
        ("search", "baseRefName", "baseRefName"),
        ("app", "baseRefOid", "baseRefOid"),
        (
            "search",
            "state,headRefName,baseRefOid",
            "headRefName,baseRefOid",
        ),
    ] {
        let expected = format!(
            "gh pr list --{flag} doesn't return {missing}; use gh pr view N -R OWNER/REPO --json {missing}"
        );
        let argv = [
            "pr",
            "list",
            "-R",
            "o/r",
            &format!("--{flag}"),
            "build",
            "--json",
            fields,
        ]
        .map(str::to_owned);
        let CommandRunOutcome::Failed { error } = registry()
            .await
            .run_command("gh", &argv, false)
            .await
            .unwrap()
        else {
            panic!("must refuse before a proposal")
        };
        assert_eq!(error.code, "usage");
        assert_eq!(error.message, expected);
        let input = json!({"owner":"o","repo":"r",(flag):"build","_cliOutput":fields});
        let (status, stderr, stdout) = invoke("gh.pull-request.list", input, vec![]).await;
        assert_eq!((status, stderr, stdout), (2, expected + "\n", vec![]));
    }
    let page = list_page(
        "/repos/o/r/pulls?state=open&page=1&per_page=30",
        json!([list_item(7)]),
        false,
    );
    assert_read(
        &["pr", "list", "-R", "o/r", "--json", "headRefName"],
        vec![page],
        json!([{"headRefName":"topic"}]),
        "",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pull_list_search_keeps_merged_terms_without_adding_open() {
    let mut item = list_item(7);
    item["state"] = json!("closed");
    item["pull_request"] = json!({"merged_at":"2026-01-02T00:00:00Z"});
    let words = "x".repeat(512 - " state:merged".len());
    for (query, encoded, flags) in [
        ("is:merged", "is%3Amerged", &[][..]),
        (
            &format!("{words} state:merged"),
            &format!("{words}%20state%3Amerged"),
            &["-s", "open"],
        ),
        ("merged:>=2026-01-01", "merged%3A%3E%3D2026-01-01", &[]),
        ("fix", "fix", &["--state", "all"]),
    ] {
        let mut args = vec![
            "pr",
            "list",
            "-R",
            "o/r",
            "--search",
            query,
            "--json",
            "number,state",
        ];
        args.extend_from_slice(flags);
        let page = list_page(
            &format!("/search/issues?q={encoded}%20repo%3Ao%2Fr%20is%3Apr&page=1&per_page=30"),
            json!({"total_count":1,"incomplete_results":false,"items":[item]}),
            false,
        );
        assert_read(
            &args,
            vec![page],
            json!([{"number":7,"state":"MERGED"}]),
            "",
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_list_search_distinguishes_closed_terms_from_quoted_text() {
    for (query, encoded, state, suffix) in [
        ("bug is:closed", "bug%20is%3Aclosed", "closed", ""),
        ("state:closed", "state%3Aclosed", "closed", ""),
        ("closed:2026-01-02", "closed%3A2026-01-02", "closed", ""),
        (
            r#""how it is:closed today""#,
            "%22how%20it%20is%3Aclosed%20today%22",
            "open",
            "%20is%3Aopen",
        ),
    ] {
        let mut item = list_item(8);
        item["state"] = json!(state);
        let page = list_page(
            &format!(
                "/search/issues?q={encoded}%20repo%3Ao%2Fr%20is%3Aissue{suffix}&page=1&per_page=30"
            ),
            json!({"total_count":1,"incomplete_results":false,"items":[item]}),
            false,
        );
        assert_read(
            &[
                "issue",
                "list",
                "-R",
                "o/r",
                "-S",
                query,
                "--json",
                "number",
                "--jq",
                ".[].number",
            ],
            vec![page],
            json!("8\n"),
            "",
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pull_lists_distinguish_a_merge_time_from_null_and_an_omission_in_one_search() {
    let time = "2026-01-02T00:00:00Z";
    for (state, pull, expected, note) in [
        (
            "merged",
            json!({"merged_at":time}),
            json!({"state":"MERGED","mergedAt":time}),
            "",
        ),
        (
            "open",
            json!({"merged_at":null}),
            json!({"state":"OPEN","mergedAt":null}),
            "",
        ),
        (
            "open",
            json!({}),
            json!({"state":"OPEN","mergedAt":null}),
            "GitHub's search didn't say when these were merged\n",
        ),
    ] {
        let mut item = list_item(7);
        let mut args = vec![
            "pr",
            "list",
            "-R",
            "o/r",
            "--search",
            "fix",
            "--json",
            "state,mergedAt",
        ];
        if state == "merged" {
            args.extend(["--state", "merged"]);
            item["state"] = json!("closed");
        }
        item["pull_request"] = pull;
        let page = list_page(
            &format!(
                "/search/issues?q=fix%20repo%3Ao%2Fr%20is%3Apr%20is%3A{state}&page=1&per_page=30"
            ),
            json!({"total_count":1,"incomplete_results":false,"items":[item]}),
            false,
        );
        assert_read(&args, vec![page], json!([expected]), note).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_search_hit_without_a_merge_time_warns_even_for_state_alone() {
    let mut item = list_item(7);
    item["state"] = json!("closed");
    item["pull_request"] = json!({});
    let page = list_page(
        "/search/issues?q=fix%20repo%3Ao%2Fr%20is%3Apr%20is%3Amerged&page=1&per_page=30",
        json!({"total_count":1,"incomplete_results":false,"items":[item]}),
        false,
    );
    assert_read(
        &[
            "pr", "list", "-R", "o/r", "--search", "fix", "--state", "merged", "--json", "state",
        ],
        vec![page],
        json!([{"state":"CLOSED"}]),
        "GitHub's search didn't say when these were merged\n",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_branch_and_merge_time_each_keep_the_list_limit_notice() {
    let page = list_page(
        "/search/issues?q=fix%20repo%3Ao%2Fr%20is%3Apr%20is%3Aopen&page=1&per_page=1",
        json!({"total_count":2,"incomplete_results":false,"items":[list_item(7)]}),
        true,
    );
    let mut args = vec!["pr", "list", "-R", "o/r", "--search", "fix", "-L", "1"];
    assert_read(
        &args,
        vec![page.clone()],
        json!("7\tFix\t-\t2026-01-01T00:00:00Z\n"),
        "showing 1 of 2; -L goes to 100\nGitHub's search doesn't return branch names\n",
    )
    .await;
    args.extend(["--json", "mergedAt", "-q", ".[]"]);
    assert_read(
        &args,
        vec![page],
        json!({"mergedAt":null}),
        "showing 1 of 2; -L goes to 100\nGitHub's search didn't say when these were merged\n",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pull_comments_identify_the_missing_reviews_in_text_and_direct_results() {
    let steps = vec![
        list_page("/repos/o/r/pulls/7", list_item(7), false),
        list_page(
            "/repos/o/r/issues/7/comments?per_page=100",
            json!([{"user":{"login":"reed"},"created_at":"2026-01-02T00:00:00Z","body":"Looks good"}]),
            false,
        ),
    ];
    assert_read(
        &["pr", "view", "7", "-R", "o/r", "--comments"],
        steps.clone(),
        json!("title:\tFix\nstate:\tOPEN\nauthor:\tdev\nurl:\t-\n--\n\nreed\tLooks good\n"),
        "reviews are not shown; use --json reviews\n",
    )
    .await;
    let (status, stderr, stdout) = invoke(
        "gh.pull-request.read",
        json!({"owner":"o","repo":"r","number":7,"comments":true}),
        steps,
    )
    .await;
    assert_eq!((status, stderr.as_str()), (0, ""));
    let direct: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(direct["note"], "reviews are not shown; use --json reviews");
    assert_eq!(direct["comments"][0]["body"], "Looks good");
}

fn pull_query(selection: &str, reply: Value) -> Value {
    let mut vars = json!({"owner":"o","repo":"r","number":7});
    let cursor = if selection.contains("$cursor") {
        vars["cursor"] = Value::Null;
        ", $cursor:String"
    } else {
        ""
    };
    let query = format!(
        "query PullView($owner:String!, $repo:String!, $number:Int!{cursor}) {{ repository(owner:$owner,name:$repo) {{ pullRequest(number:$number) {{ id number headRefOid {selection} }} }} }}"
    );
    exchange(
        "/graphql",
        "POST",
        json!({"query":query,"variables":vars}),
        reply,
    )
}

fn pull_data(mut fields: Value) -> Value {
    fields["number"] = json!(7);
    fields["headRefOid"] = json!("a".repeat(40));
    json!({"data":{"repository":{"pullRequest":fields}}})
}

const PROJECT_ITEMS: &str = r#"projectItems(first:100,after:$cursor){nodes{project{title} status:fieldValueByName(name:"Status"){... on ProjectV2ItemFieldSingleSelectValue{optionId name}}} pageInfo{endCursor hasNextPage}}"#;

#[tokio::test(flavor = "multi_thread")]
async fn pull_file_count_warnings_leave_json_and_jq_output_alone() {
    let mut detail = list_item(7);
    detail["changed_files"] = json!(3);
    let get = list_page("/repos/o/r/pulls/7", detail, false);
    let files = |rows| list_page("/repos/o/r/pulls/7/files?per_page=100", rows, false);
    let row = json!({"filename":"src/lib.rs","status":"modified","additions":2,"deletions":1});
    let selected = json!({"files":[{"path":"src/lib.rs","changeType":"MODIFIED","additions":2,"deletions":1}]});
    let mut args = vec!["pr", "view", "7", "-R", "o/r", "--json", "files"];
    let steps = vec![get.clone(), files(json!([row]))];
    let warning = "Listed 1 file, but the pull request reported 3. The list may have changed or be incomplete. Check the current head and list files again with gh pr view 7 -R o/r --json headRefOid,changedFiles,files. If the counts still differ, report the gap.\n";
    assert_read(&args, steps.clone(), selected.clone(), warning).await;
    assert_read(
        &args,
        vec![
            list_page("/repos/o/r/pulls/7", list_item(7), false),
            files(json!([row])),
        ],
        selected,
        "",
    )
    .await;
    let mut empty = list_item(7);
    empty["changed_files"] = json!(0);
    assert_read(
        &args,
        vec![
            list_page("/repos/o/r/pulls/7", empty, false),
            files(json!([])),
        ],
        json!({"files":[]}),
        "",
    )
    .await;
    assert_read(
        &["pr", "view", "7", "-R", "o/r", "--json", "changedFiles"],
        vec![get],
        json!({"changedFiles":3}),
        "",
    )
    .await;
    args.extend(["--jq", ".files | length"]);
    assert_read(&args, steps, json!("1\n"), warning).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pull_files_outnumbering_the_reported_count_keep_the_commits_note() {
    let mut detail = list_item(7);
    detail["changed_files"] = json!(1);
    let steps = vec![
        list_page("/repos/o/r/pulls/7", detail, false),
        list_page(
            "/repos/o/r/pulls/7/files?per_page=100",
            json!([
                {"filename":"z","status":"added","additions":1,"deletions":0},
                {"filename":"a","status":"removed","additions":0,"deletions":2}
            ]),
            false,
        ),
        pull_query(
            "commits(first:100){nodes{commit{oid messageBody messageHeadline committedDate authoredDate authors(first:100){nodes{name email user{id login}}}}} pageInfo{hasNextPage}}",
            pull_data(
                json!({"commits":{"nodes":[{"commit":{"oid":"a".repeat(40),"authors":{"nodes":[]}}}],"pageInfo":{"hasNextPage":true}}}),
            ),
        ),
    ];
    assert_read(
        &["pr", "view", "7", "-R", "o/r", "--json", "files,commits"],
        steps,
        json!({"files":[
            {"path":"z","changeType":"ADDED","additions":1,"deletions":0},
            {"path":"a","changeType":"DELETED","additions":0,"deletions":2}
        ],"commits":[{"oid":"a".repeat(40),"authors":[]}]}),
        "Listed 2 files, but the pull request reported 1. The list may have changed or be incomplete. Check the current head and list files again with gh pr view 7 -R o/r --json headRefOid,changedFiles,files. If the counts still differ, report the gap.\nshowing the first 1 commits; there are more\n",
    ).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pull_comments_warn_only_when_json_shows_comments_without_reviews() {
    let comments = "comments(first:100,after:$cursor){nodes{id author{login} authorAssociation body createdAt includesCreatedEdit isMinimized minimizedReason reactionGroups{content users{totalCount}} url viewerDidAuthor} pageInfo{endCursor hasNextPage}}";
    let reviews = "reviews(first:100,after:$cursor){nodes{id author{login} authorAssociation submittedAt body state commit{oid} reactionGroups{content users{totalCount}}} pageInfo{endCursor hasNextPage}}";
    let empty = json!({"nodes":[],"pageInfo":{"hasNextPage":false}});
    let warning = "reviews are not shown; use --json reviews\n";
    let get = list_page("/repos/o/r/pulls/7", list_item(7), false);
    let comments_only = pull_query(comments, pull_data(json!({"comments":empty})));
    let both = pull_query(
        &format!("{comments} {reviews}"),
        pull_data(json!({"comments":empty,"reviews":empty})),
    );
    let latest = pull_query(
        &format!(
            "{comments} latestReviews(first:100){{nodes{{author{{login}} authorAssociation submittedAt body state}} pageInfo{{hasNextPage}}}}"
        ),
        pull_data(json!({"comments":empty,"latestReviews":empty})),
    );
    let projects = pull_query(PROJECT_ITEMS, pull_data(json!({"projectItems":empty})));
    for (fields, steps, expected, note) in [
        (
            "comments",
            vec![get.clone(), comments_only.clone()],
            json!({"comments":[]}),
            warning,
        ),
        (
            "comments,projectItems",
            vec![get.clone(), comments_only, projects],
            json!({"comments":[],"projectItems":[]}),
            warning,
        ),
        (
            "comments,reviews",
            vec![get.clone(), both],
            json!({"comments":[],"reviews":[]}),
            "",
        ),
        (
            "comments,latestReviews",
            vec![get.clone(), latest],
            json!({"comments":[],"latestReviews":[]}),
            "",
        ),
    ] {
        assert_read(
            &[
                "pr",
                "view",
                "7",
                "-R",
                "o/r",
                "--comments",
                "--json",
                fields,
            ],
            steps,
            expected,
            note,
        )
        .await;
    }
    assert_read(
        &["pr", "view", "7", "-R", "o/r", "--json", "state"],
        vec![get],
        json!({"state":"OPEN"}),
        "",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_project_list_names_only_a_known_scope_or_schema_fallback() {
    let mut forbidden = pull_data(json!({"projectItems":null}));
    forbidden["errors"] =
        json!([{"type":"FORBIDDEN","path":["repository","pullRequest","projectItems"]}]);
    let denied = "this login may not read projects; projectItems is empty for that reason\n";
    for (reply, note) in [
        (
            pull_data(json!({"projectItems":{"nodes":[],"pageInfo":{"hasNextPage":false}}})),
            "",
        ),
        (forbidden, denied),
        (
            json!({"errors":[{"type":"INSUFFICIENT_SCOPES","message":"field requires one of the following scopes: ['read:project']"}]}),
            denied,
        ),
        (
            json!({"errors":[{"extensions":{"code":"undefinedField","fieldName":"projectItems","typeName":"PullRequest"}}]}),
            "this server does not support projectItems\n",
        ),
    ] {
        let steps = vec![
            list_page("/repos/o/r/pulls/7", list_item(7), false),
            pull_query(PROJECT_ITEMS, reply),
        ];
        assert_read(
            &["pr", "view", "7", "-R", "o/r", "--json", "projectItems"],
            steps,
            json!({"projectItems":[]}),
            note,
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn review_requests_count_only_skipped_entries_in_the_response_used() {
    let mut pull = list_item(7);
    pull["requested_reviewers"] = json!([{"type":"Bot"}]);
    pull["requested_teams"] = json!([]);
    let args = ["pr", "view", "7", "-R", "o/r", "--json", "reviewRequests"];
    assert_read(
        &args,
        vec![list_page("/repos/o/r/pulls/7", pull.clone(), false)],
        json!({"reviewRequests":[]}),
        "1 requested reviewer left out: not a user or a team this login can see\n",
    )
    .await;
    pull["requested_teams"] = json!([{"slug":"build"}]);
    let selection = "reviewRequests(first:100){nodes{requestedReviewer{__typename ... on User{login} ... on Team{organization{login} name slug}}}}";
    let reply = pull_data(json!({"reviewRequests":{"nodes":[
        {"requestedReviewer":{"__typename":"Bot"}},
        {"requestedReviewer":{"__typename":"User","login":"reed"}},
        {"requestedReviewer":null},
        {"requestedReviewer":{"__typename":"Team","organization":{"login":"o"},"slug":"build","name":"Build"}}
    ]}}));
    let steps = vec![
        list_page("/repos/o/r/pulls/7", pull, false),
        pull_query(selection, reply),
    ];
    assert_read(
        &args, steps,
        json!({"reviewRequests":[{"__typename":"User","login":"reed"},{"__typename":"Team","name":"Build","slug":"o/build"}]}),
        "2 requested reviewers left out: not a user or a team this login can see\n",
    ).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_null_author_is_ghost_and_a_bot_keeps_its_login() {
    for (author, expected) in [
        (Value::Null, json!({"login":"ghost","is_bot":false})),
        (
            json!({"login":"builder"}),
            json!({"login":"app/builder","is_bot":true}),
        ),
    ] {
        let steps = vec![
            list_page("/repos/o/r/pulls/7", list_item(7), false),
            pull_query(
                "author{login ... on User{id name}}",
                pull_data(json!({"author":author})),
            ),
        ];
        assert_read(
            &["pr", "view", "7", "-R", "o/r", "--json", "author"],
            steps,
            json!({"author":expected}),
            "",
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_binary_files_announce_base64_and_leave_the_printed_bytes_alone() {
    for (encoded, text, note) in [
        ("/wD+", "/wD+", "this file is binary; printed as base64\n"),
        ("eA==", "x", ""),
    ] {
        let file = json!({"path":"sample","sha":"abc","type":"file","encoding":"base64","content":encoded});
        let step = list_page("/repos/o/r/contents/sample", file, false);
        assert_read(
            &["repo", "read-file", "sample", "-R", "o/r"],
            vec![step],
            json!(text),
            note,
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reading_only_file_metadata_does_not_claim_to_have_printed_base64() {
    let file = json!({"path":"sample","sha":"abc","type":"file","size":3,"encoding":"base64","content":"/wD+"});
    assert_read(
        &["repo", "read-file", "sample", "-R", "o/r", "--json", "size"],
        vec![list_page("/repos/o/r/contents/sample", file, false)],
        json!({"size":3}),
        "",
    )
    .await;
}

const PR_CHECKS: [&str; 5] = ["pr", "checks", "7", "-R", "o/r"];

fn check_pages(runs: Vec<Value>, statuses: Vec<Value>, workflows: Vec<Value>) -> Vec<Value> {
    let sha = "a".repeat(40);
    vec![
        list_page("/repos/o/r/pulls/7", list_item(7), false),
        list_page(
            &format!("/repos/o/r/commits/{sha}/check-runs?filter=all&page=1&per_page=100"),
            json!({"total_count":runs.len(),"check_runs":runs}),
            false,
        ),
        list_page(
            &format!("/repos/o/r/commits/{sha}/status?page=1&per_page=100"),
            json!({"sha":sha,"total_count":statuses.len(),"statuses":statuses}),
            false,
        ),
        list_page(
            &format!("/repos/o/r/actions/runs?head_sha={sha}&page=1&per_page=100"),
            json!({"total_count":workflows.len(),"workflow_runs":workflows}),
            false,
        ),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_check_prints_cancelled_and_still_exits_zero() {
    let steps = check_pages(
        vec![json!({"id":1,"name":"build","status":"completed","conclusion":"cancelled"})],
        vec![],
        vec![],
    );
    let mut args = PR_CHECKS.to_vec();
    assert_read(&args, steps.clone(), json!("build\tcancelled\t0\t\t\n"), "").await;
    args.extend(["--json", "bucket"]);
    assert_read(&args, steps, json!([{"bucket":"cancel"}]), "").await;
}

fn workflow(attempt: u32, status: &str) -> Value {
    json!({"id":10,"head_sha":"a".repeat(40),"name":"CI","event":"push","check_suite_id":11,
        "run_attempt":attempt,"status":status,"run_started_at":"2026-01-01T01:00:00Z"})
}

fn finished_check(id: u32, name: &str, conclusion: &str, completed: &str) -> Value {
    json!({"id":id,"name":name,"check_suite":{"id":11},"status":"completed","conclusion":conclusion,
        "started_at":"2026-01-01T00:00:00Z","completed_at":completed,
        "details_url":format!("https://example.test/jobs/{id}")})
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_checks_queue_old_failures_only_during_a_retry() {
    let old = "2026-01-01T00:01:00Z";
    let runs = vec![
        finished_check(1, "build", "failure", old),
        finished_check(2, "linux", "failure", old),
        finished_check(3, "mac", "failure", old),
        finished_check(4, "lint", "success", old),
        json!({"id":5,"name":"build","check_suite":{"id":11},"status":"in_progress",
            "started_at":"2026-01-01T01:00:00Z","details_url":"https://example.test/jobs/5"}),
    ];
    let steps = check_pages(runs.clone(), vec![], vec![workflow(2, "in_progress")]);
    let (exit, stderr, stdout) = filtered(&PR_CHECKS, steps.clone(), None).await;
    assert_eq!(
        String::from_utf8(stdout).unwrap(),
        concat!(
            "lint\tpass\t1m0s\thttps://example.test/jobs/4\t\n",
            "build\tpending\t0\thttps://example.test/jobs/5\t\n",
            "linux\tpending\t0\thttps://example.test/jobs/2\t\n",
            "mac\tpending\t0\thttps://example.test/jobs/3\t\n"
        )
    );
    assert_eq!(exit, 8, "{stderr}");
    assert_read(
        &[&PR_CHECKS[..], &["--json", "name,state,completedAt"]].concat(),
        steps,
        json!([
            {"name":"lint","state":"SUCCESS","completedAt":old},
            {"name":"build","state":"IN_PROGRESS","completedAt":"0001-01-01T00:00:00Z"},
            {"name":"linux","state":"QUEUED","completedAt":"0001-01-01T00:00:00Z"},
            {"name":"mac","state":"QUEUED","completedAt":"0001-01-01T00:00:00Z"}
        ]),
        "",
    )
    .await;

    for action in [workflow(2, "completed"), workflow(1, "in_progress")] {
        let steps = check_pages(runs.clone(), vec![], vec![action]);
        let (exit, stderr, stdout) = filtered(&PR_CHECKS, steps, None).await;
        assert_eq!(exit, 1, "{stderr}");
        assert_eq!(
            String::from_utf8(stdout).unwrap(),
            concat!(
                "linux\tfail\t1m0s\thttps://example.test/jobs/2\t\n",
                "mac\tfail\t1m0s\thttps://example.test/jobs/3\t\n",
                "lint\tpass\t1m0s\thttps://example.test/jobs/4\t\n",
                "build\tpending\t0\thttps://example.test/jobs/5\t\n"
            )
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pr_checks_queue_old_cancellations_but_keep_current_and_unrelated_failures() {
    let old = "2026-01-01T00:01:00Z";
    let mut external = finished_check(1, "external", "failure", old);
    external["check_suite"]["id"] = json!(12);
    let steps = check_pages(
        vec![
            external,
            finished_check(2, "deploy", "cancelled", old),
            finished_check(3, "docs", "skipped", old),
            finished_check(4, "test", "failure", "2026-01-01T01:01:00Z"),
            finished_check(5, "build", "failure", "2026-01-01T01:00:00Z"),
        ],
        vec![json!({"context":"status","state":"failure","created_at":old})],
        vec![workflow(2, "in_progress")],
    );
    assert_read(
        &[&PR_CHECKS[..], &["--json", "name,state,bucket"]].concat(),
        steps.clone(),
        json!([
            {"name":"build","state":"FAILURE","bucket":"fail"},
            {"name":"external","state":"FAILURE","bucket":"fail"},
            {"name":"status","state":"FAILURE","bucket":"fail"},
            {"name":"test","state":"FAILURE","bucket":"fail"},
            {"name":"deploy","state":"QUEUED","bucket":"pending"},
            {"name":"docs","state":"SKIPPED","bucket":"skipping"}
        ]),
        "",
    )
    .await;
    let (exit, stderr, _) = filtered(&PR_CHECKS, steps, None).await;
    assert_eq!(exit, 1, "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn comment_views_keep_one_hundred_and_report_only_a_next_link() {
    let comments = (1..=100).map(|id| json!({"user":{"login":"dev"},"body":format!("entry {id}"),"created_at":"2026-01-02T00:00:00Z"})).collect::<Vec<_>>();
    let lines = (1..=100)
        .map(|id| format!("dev\tentry {id}\n"))
        .collect::<String>();
    for (area, path) in [("issue", "issues"), ("pr", "pulls")] {
        for next in [false, true] {
            let mut item = list_item(7);
            item["body"] = json!("Details");
            item["comments"] = json!(if next { 101 } else { 100 });
            let steps = vec![
                list_page(&format!("/repos/o/r/{path}/7"), item, false),
                list_page(
                    "/repos/o/r/issues/7/comments?per_page=100",
                    json!(comments),
                    next,
                ),
            ];
            let (exit, stderr, stdout) =
                filtered(&[area, "view", "7", "-R", "o/r", "--comments"], steps, None).await;
            let note = if next {
                "showing the first 100 comments; there are more\n"
            } else {
                ""
            };
            let reviews = if area == "pr" {
                "reviews are not shown; use --json reviews\n"
            } else {
                ""
            };
            assert_eq!((exit, stderr), (0, format!("{note}{reviews}")));
            assert_eq!(
                stdout,
                format!("title:\tFix\nstate:\tOPEN\nauthor:\tdev\nurl:\t-\n--\nDetails\n{lines}")
                    .as_bytes()
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_json_reads_comments_only_when_selected_and_keeps_the_page_notice() {
    let issue = list_page("/repos/o/r/issues/7", list_item(7), false);
    let path = "/repos/o/r/issues/7/comments?per_page=100";
    let first = "https://example.test/o/r/issues/7#issuecomment-31";
    let reply = "https://example.test/o/r/issues/7#issuecomment-42";
    let mut comments = json!([
        {"user":{"login":"dev"},"body":"Ready","created_at":"2026-01-01T00:00:00Z",
         "id":31,"node_id":"IC_first","author_association":"MEMBER",
         "html_url":first,"url":"https://api.example.test/repos/o/r/issues/comments/31"},
        {"user":{"login":"bot"},"body":"Done","created_at":"2026-01-02T00:00:00Z",
         "id":42,"node_id":"IC_reply","author_association":"CONTRIBUTOR",
         "html_url":reply,"url":"https://api.example.test/repos/o/r/issues/comments/42"}
    ]);
    let mut expected = json!({"title":"Fix","comments":[
        {"author":{"login":"dev"},"body":"Ready","createdAt":"2026-01-01T00:00:00Z",
         "id":"IC_first","authorAssociation":"MEMBER","url":first},
        {"author":{"login":"bot"},"body":"Done","createdAt":"2026-01-02T00:00:00Z",
         "id":"IC_reply","authorAssociation":"CONTRIBUTOR","url":reply}
    ]});
    for (next, note) in [
        (false, ""),
        (true, "showing the first 2 comments; there are more\n"),
    ] {
        let steps = vec![issue.clone(), list_page(path, comments.clone(), next)];
        for flag in [None, Some("--comments")] {
            let mut args = vec!["issue", "view", "7", "-R", "o/r"];
            args.extend(flag);
            args.push("--json");
            let mut query = args.clone();
            query.extend([
                "comments",
                "-q",
                r#".comments[] | select(.authorAssociation=="CONTRIBUTOR") | .url"#,
            ]);
            assert_read(&query, steps.clone(), json!(format!("{reply}\n")), note).await;
            args.push("title,comments");
            assert_read(&args, steps.clone(), expected.clone(), note).await;
        }
    }

    comments[0].as_object_mut().unwrap().remove("html_url");
    expected["comments"][0]["url"] = Value::Null;
    assert_read(
        &[
            "issue",
            "view",
            "7",
            "-R",
            "o/r",
            "--json",
            "title,comments",
        ],
        vec![issue.clone(), list_page(path, comments, false)],
        expected,
        "",
    )
    .await;
    assert_read(
        &[
            "issue",
            "view",
            "7",
            "-R",
            "o/r",
            "--comments=false",
            "--json",
            "title",
        ],
        vec![issue],
        json!({"title":"Fix"}),
        "",
    )
    .await;
}

fn pull_labels() -> Vec<Value> {
    (1..=26)
        .map(|n| json!({"name":format!("tag-{n}")}))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_pull_reads_with_comments_keep_all_labels() {
    let mut row = list_item(7);
    row["labels"] = json!(pull_labels());
    let steps = vec![
        list_page("/repos/o/r/pulls/7", row, false),
        list_page(
            "/repos/o/r/issues/7/comments?per_page=100",
            json!([]),
            false,
        ),
    ];
    let (exit, stderr, stdout) = invoke(
        "gh.pull-request.read",
        json!({"owner":"o","repo":"r","number":7,"comments":true}),
        steps,
    )
    .await;
    assert_eq!((exit, stderr.as_str()), (0, ""));
    let result: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(result["labels"], json!(pull_labels()));
    assert_eq!(result["comments"], json!([]));
    assert_eq!(result["note"], "reviews are not shown; use --json reviews");
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_filtered_pull_lists_keep_the_matching_label_beyond_twenty() {
    let mut row = list_item(7);
    row["user"] = json!({"type":"Bot","login":"builder[bot]","id":11});
    let mut labels = pull_labels();
    labels[0] = json!({"name":"ready","id":42,"node_id":"L9"});
    row["labels"] = json!(labels);
    let page = list_page(
        "/repos/o/r/pulls?state=open&page=1&per_page=20",
        json!([row]),
        false,
    );
    let (exit, stderr, stdout) = invoke(
        "gh.pull-request.list",
        json!({"owner":"o","repo":"r","label":["tag-26"]}),
        vec![page],
    )
    .await;
    assert_eq!((exit, stderr.as_str()), (0, ""));
    let result: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(
        result["pullRequests"][0]["author"],
        json!({"login":"builder[bot]"})
    );
    assert_eq!(result["pullRequests"][0]["labels"], json!(labels));
    assert!(result.get("note").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn issue_and_pull_lists_limit_only_visible_members_after_filtering() {
    let mut row = list_item(7);
    let labels = pull_labels();
    let users = (1..=51)
        .map(|n| json!({"login":format!("dev-{n}")}))
        .collect::<Vec<_>>();
    row["labels"] = json!(labels);
    row["assignees"] = json!(users);
    row["body"] = json!("Details");
    let note = "showing 20 of 26 labels\nshowing 50 of 51 assignees";
    let bounded = json!({"labels":labels[..20],"assignees":users[..50]});
    for (area, route, filter) in [
        ("issue", "issues?state=open&page=1&per_page=100", vec![]),
        (
            "issue",
            "issues?state=open&labels=tag-26&page=1&per_page=100",
            vec!["--label", "tag-26"],
        ),
        ("pr", "pulls?state=open&page=1&per_page=30", vec![]),
        (
            "pr",
            "pulls?state=open&page=1&per_page=100",
            vec!["--label", "tag-26"],
        ),
    ] {
        let page = list_page(&format!("/repos/o/r/{route}"), json!([row]), false);
        let mut args = vec![area, "list", "-R", "o/r", "--json", "labels,assignees"];
        args.extend(filter);
        let (exit, stderr, stdout) = filtered(&args, vec![page], None).await;
        assert_eq!((exit, stderr), (0, format!("{note}\n")));
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap(),
            json!([bounded])
        );
    }
    let search = list_page(
        "/search/issues?q=bug%20repo%3Ao%2Fr%20is%3Apr%20is%3Aopen&page=1&per_page=20",
        json!({"total_count":1,"incomplete_results":false,"items":[row]}),
        false,
    );
    let (exit, stderr, stdout) = invoke(
        "gh.pull-request.list",
        json!({"owner":"o","repo":"r","search":"bug"}),
        vec![search],
    )
    .await;
    assert_eq!((exit, stderr.as_str()), (0, ""));
    let search: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(
        search["note"],
        format!(
            "{note}\nGitHub's search doesn't return branch names\nGitHub's search didn't say when these were merged"
        )
    );
    assert_eq!(search["pullRequests"][0]["labels"], bounded["labels"]);
    assert_eq!(search["pullRequests"][0]["assignees"], bounded["assignees"]);
    let issue = list_page("/repos/o/r/issues/7", row.clone(), false);
    let (exit, stderr, stdout) = filtered(
        &[
            "issue",
            "view",
            "7",
            "-R",
            "o/r",
            "--json",
            "labels,assignees",
        ],
        vec![issue.clone()],
        None,
    )
    .await;
    assert_eq!((exit, stderr), (0, format!("{note}\n")));
    assert_eq!(serde_json::from_slice::<Value>(&stdout).unwrap(), bounded);
    let (exit, stderr, stdout) = invoke(
        "gh.issue.read",
        json!({"owner":"o","repo":"r","number":7}),
        vec![issue],
    )
    .await;
    assert_eq!((exit, stderr.as_str()), (0, ""));
    let direct: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(direct["note"], "showing 20 of 26 labels");
    assert_eq!(direct["labels"].as_array().unwrap().len(), 20);
    let pull = list_page("/repos/o/r/pulls/7", row, false);
    let (exit, stderr, stdout) =
        filtered(&["pr", "view", "7", "-R", "o/r"], vec![pull.clone()], None).await;
    assert_eq!((exit, stderr.as_str()), (0, ""));
    assert_eq!(
        stdout,
        b"title:\tFix\nstate:\tOPEN\nauthor:\tdev\nurl:\t-\n--\nDetails\n"
    );
    let (exit, stderr, stdout) = filtered(
        &[
            "pr",
            "view",
            "7",
            "-R",
            "o/r",
            "--json",
            "labels",
            "-q",
            ".labels | length",
        ],
        vec![pull],
        None,
    )
    .await;
    assert_eq!((exit, stderr.as_str()), (0, ""));
    assert_eq!(stdout, b"26\n");
}

fn bounded_pull_steps(next: bool) -> Vec<Value> {
    let mut detail = list_item(7);
    detail["node_id"] = json!("P7");
    let query = concat!(
        "query PullView($owner:String!, $repo:String!, $number:Int!) { repository(owner:$owner,name:$repo) { pullRequest(number:$number) { id number headRefOid ",
        "commits(first:100){nodes{commit{oid messageBody messageHeadline committedDate authoredDate authors(first:100){nodes{name email user{id login}}}}} pageInfo{hasNextPage}} ",
        "latestReviews(first:100){nodes{author{login} authorAssociation submittedAt body state} pageInfo{hasNextPage}} } } }"
    );
    let commits = (1..=100)
        .map(|id| json!({"commit":{"oid":format!("{id:040x}"),"authors":{"nodes":[]}}}))
        .collect::<Vec<_>>();
    let reviews = (1..=100)
        .map(|id| json!({"body":format!("review {id}")}))
        .collect::<Vec<_>>();
    let pull = json!({"number":7,"id":"P7","headRefOid":"a".repeat(40),
        "commits":{"nodes":commits,"pageInfo":{"hasNextPage":next}},
        "latestReviews":{"nodes":reviews,"pageInfo":{"hasNextPage":next}}});
    vec![
        list_page("/repos/o/r/pulls/7", detail, false),
        exchange(
            "/graphql",
            "POST",
            json!({"query":query,"variables":{"owner":"o","repo":"r","number":7}}),
            json!({"data":{"repository":{"pullRequest":pull}}}),
        ),
    ]
}

const BOUNDED_PULL: &[&str] = &[
    "pr",
    "view",
    "7",
    "-R",
    "o/r",
    "--json",
    "commits,latestReviews",
];

#[tokio::test(flavor = "multi_thread")]
async fn pull_connections_report_successors_without_fetching_them() {
    for next in [true, false] {
        let (exit, stderr, stdout) = filtered(BOUNDED_PULL, bounded_pull_steps(next), None).await;
        let note = if next {
            "showing the first 100 commits; there are more\nshowing the first 100 latest reviews; there are more\n"
        } else {
            ""
        };
        assert_eq!((exit, stderr.as_str()), (0, note));
        let result: Value = serde_json::from_slice(&stdout).unwrap();
        assert_eq!(result["commits"].as_array().unwrap().len(), 100);
        assert_eq!(result["commits"][99]["oid"], format!("{:040x}", 100));
        assert_eq!(result["latestReviews"].as_array().unwrap().len(), 100);
        assert_eq!(result["latestReviews"][99]["body"], "review 100");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_valid_new_head_on_the_same_pull_request_invites_a_retry() {
    let invalid = "endpoint returned an invalid resource\n";
    for (id, head, exit, message) in [
        (
            "P7",
            "b".repeat(40),
            75,
            "the pull request got a new commit while it was being read; run it again\n",
        ),
        ("P8", "b".repeat(40), 3, invalid),
        ("P7", "bad".into(), 3, invalid),
        ("P7", "a".repeat(40), 3, invalid),
    ] {
        let mut steps = bounded_pull_steps(false);
        let pr = &mut steps[1]["response"]["body"]["json"]["data"]["repository"]["pullRequest"];
        pr["id"] = json!(id);
        pr["headRefOid"] = json!(head);
        if head == "a".repeat(40) {
            pr["commits"].as_object_mut().unwrap().remove("pageInfo");
        }
        let (status, stderr, stdout) = filtered(BOUNDED_PULL, steps, None).await;
        assert_eq!((status, stderr.as_str()), (exit, message));
        assert!(stdout.is_empty());
    }
}
