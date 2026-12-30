use super::{github::GitHub, yaml};
use dekopon_broker_protocol_proposals::{
    Arg, BrokerClient, InvokeAssets, RunOutcome, RunRequest, Streams,
};
use dekopon_brokerd_proposals as brokerd;
use dekopon_capability_proposals::{InvocationOutcome, InvocationResult};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::{
        fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
        net::UnixStream,
    },
    path::Path,
    time::Duration,
};

const BROKER: &str = include_str!("../../examples/pr-summarizer-linter/broker.yaml");
const POLICY: &str = include_str!("../../examples/pr-summarizer-linter/policies.cedar");
const MAP: &str = include_str!("../../examples/pr-summarizer-linter/secret-map.yaml.example");
const CATALOG: &str = include_str!("../../examples/pr-summarizer-linter/dekopon.yaml");
const READ: &str = "gh.pull-request.read";
const COMMENT: &str = "gh.pull-request.comment";
const RELEASES: &str = "gh.release.list";
const REPO: &str = "example-org/example-config";
const SHA: &str = "4f2a91c8e3b7d05a6c1f8e2b9d4a70c3e5f81b26";

#[test]
fn the_app_map_limits_the_reader_to_one_repository_and_seven_reads() {
    let map = yaml(MAP);
    let [reader] = map["secrets"].as_array().unwrap().as_slice() else {
        panic!("expected only a reader")
    };
    assert_eq!(reader["source"]["kind"], "githubApp");
    assert_eq!(reader["source"]["repositories"], json!(["example-config"]));
    assert_eq!(
        reader["source"]["permissions"],
        json!({
            "pull_requests":"read", "contents":"read", "checks":"read", "statuses":"read", "actions":"read"
        })
    );
    let broker = yaml(BROKER);
    let grants = &broker["capabilities"]["gh"]["capabilities"];
    let ids = [
        (READ, "pr-metadata"),
        ("gh.pull-request.diff", "pr-diff"),
        ("gh.content.read", "files"),
        ("gh.pull-request.status", "pr-checks"),
        ("gh.run.list", "runs"),
        ("gh.run.read", "run"),
        ("gh.actions.logs.read", "logs"),
    ];
    assert_eq!(grants.as_object().unwrap().len(), ids.len());
    assert_eq!(reader["bindings"].as_array().unwrap().len(), ids.len());
    for (id, name) in ids {
        let binding = reader["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["capabilities"] == json!([id]))
            .unwrap();
        let http = &grants[id]["constraints"]["http"];
        assert_eq!(binding["id"], name);
        assert_eq!(
            binding.get("allowQuery"),
            (name != "pr-diff").then_some(&Value::Bool(true)),
            "{name}"
        );
        assert_eq!(binding["sink"], "httpBearer");
        assert_eq!(binding["allowedHosts"], http["allowedHosts"]);
        assert_eq!(binding["allowedMethods"], http["allowedMethods"]);
        assert_eq!(binding["maxInjections"], http["maxRequests"]);
        let mut paths = vec![json!({"match":"segmentPrefix","path":format!("/repos/{REPO}")})];
        if id == READ || id == "gh.pull-request.diff" {
            paths.push(json!({"match":"exact","path":"/graphql"}));
        }
        assert_eq!(binding["allowedPaths"], json!(paths));
    }
}

fn write(path: &Path, contents: &str) {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OptIn {
    None,
    Comment,
    Releases,
}

fn assemble(dir: &Path, base: &str, opt_in: OptIn) {
    let config = dir.join("config");
    for path in [&config, &dir.join("assets")] {
        fs::DirBuilder::new().mode(0o700).create(path).unwrap();
    }
    let post = opt_in == OptIn::Comment;
    let render = |text: &str| match opt_in {
        OptIn::None => text.to_owned(),
        OptIn::Comment => text.replace("#post ", "").replace("//post ", ""),
        OptIn::Releases => text.replace("#release ", "").replace("//release ", ""),
    };
    let authority = base
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/gh")
        .unwrap();
    let mut broker = yaml(&render(BROKER).replace("api.github.com", authority));
    broker["identities"][0]["uid"] = json!(brokerd::current_uid());
    broker["assets"]["rootPath"] = json!(dir.join("assets"));
    broker["http"]["plaintextHosts"] = json!(["127.0.0.1"]);
    broker["providerSettings"]["gh"]["baseUrl"] = json!(base);
    let sets = broker["capabilities"]["gh"]["capabilities"]
        .as_object_mut()
        .unwrap();
    assert_eq!(sets.contains_key(COMMENT), post);
    assert_eq!(sets.contains_key(RELEASES), opt_in == OptIn::Releases);
    for set in sets.values_mut() {
        set["constraints"]["http"]["allowPlaintextLoopback"] = json!(true);
    }
    let catalog = yaml(&render(CATALOG));
    assert_eq!(
        catalog["spec"]["instructions"]
            .as_str()
            .unwrap()
            .contains("--comment --match-head-commit"),
        post
    );
    let (prefix, rest) = MAP.split_once("\n    source:\n").unwrap();
    let (_, bindings) = rest.split_once("\n    bindings:").unwrap();
    let pat = format!("{prefix}\n    bindings:{bindings}").replace("#pat ", "");
    let map = render(&pat)
        .replace("api.github.com", authority)
        .replace("/repos/", "/gh/repos/")
        .replace("/graphql", "/gh/graphql")
        .replace("/run/dekopon-secrets", dir.to_str().unwrap());
    write(&dir.join("reader"), "synthetic-reader");
    if post {
        write(&dir.join("commenter"), "synthetic-commenter");
    }
    write(&dir.join("secret-map.yaml"), &map);
    write(&config.join("broker.yaml"), &broker.to_string());
    write(&config.join("policies.cedar"), &render(POLICY));
    let wasm = dir.join("gh-provider.wasm");
    fs::copy(
        std::env::var_os("DEKOPON_PROVIDER_COMPONENT").expect("DEKOPON_PROVIDER_COMPONENT"),
        &wasm,
    )
    .unwrap();
    fs::set_permissions(wasm, fs::Permissions::from_mode(0o600)).unwrap();
}

async fn command(client: &BrokerClient, args: &[&str]) -> RunOutcome {
    let (writer, _reader) = UnixStream::pair().unwrap();
    let assets = InvokeAssets {
        streams: Some(Streams {
            stdin: None,
            stdout: writer.into(),
        }),
        ..Default::default()
    };
    let request = RunRequest {
        invocation: "review-test".parse().unwrap(),
        trace_parent: "00-0000000000000000000000000000f1c7-00000000000000f1-00"
            .parse()
            .unwrap(),
        word: "gh".into(),
        argv: args
            .iter()
            .map(|word| Arg::Text(word.to_string()))
            .collect(),
    };
    let claim = serde_json::from_value(json!({
        "subjects":["drn:slack:user:t0123abcd:u0123abcd"],"agent":"pr-summarizer-linter",
        "scope":{"kind":"slack","transport":"workspace-slack","trigger":"message",
                 "conversation":{"kind":"directMessage","container":"t0123abcd","id":"d123"}}
    }))
    .unwrap();
    let response = client
        .run(Some(claim), request, assets, async |_| {
            panic!("unexpected upcall")
        })
        .await
        .unwrap();
    response.outcome
}

fn invoked(outcome: RunOutcome, id: &str) -> InvocationResult {
    let RunOutcome::Invoked {
        capability, result, ..
    } = outcome
    else {
        panic!("{outcome:?}")
    };
    assert_eq!(capability.as_str(), id);
    result
}

fn pull(login: &str) -> Value {
    json!({
        "request":{"method":"GET","path":format!("/repos/{REPO}/pulls/7"),"headers":{"accept":"application/vnd.github+json"},"brokerAuthorization":format!("Bearer synthetic-{login}")},
        "response":{"status":200,"headers":{},"body":{"json":{
            "number":7,"title":"Review","state":"open","draft":false,"merged":false,
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z",
            "head":{"ref":"feature","sha":SHA},"base":{"ref":"main","sha":"c".repeat(40)}
        }}}
    })
}

fn reader_get(path: &str, query: &str, body: Value) -> Value {
    json!({
        "request":{"method":"GET","path":format!("/repos/{REPO}/{path}"),"query":query,
            "headers":{"accept":"application/vnd.github+json"},"brokerAuthorization":"Bearer synthetic-reader"},
        "response":{"status":200,"headers":{},"body":{"json":body}}
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_reader_can_read_files_and_checks_but_releases_and_reviews_need_opt_in() {
    brokerd::enable_test_component_memoization();
    for opt_in in [OptIn::None, OptIn::Comment, OptIn::Releases] {
        let post = opt_in == OptIn::Comment;
        let mut steps = vec![pull("reader")];
        if opt_in == OptIn::None {
            steps.extend([
                reader_get(
                    "contents/a.txt",
                    &format!("ref={SHA}"),
                    json!({"type":"file","path":"a.txt","sha":"abc","size":1,"encoding":"base64","content":"eA=="}),
                ),
                pull("reader"),
                reader_get(
                    &format!("commits/{SHA}/check-runs"),
                    "filter=all&page=1&per_page=100",
                    json!({"total_count":1,"check_runs":[{"id":1,"name":"build","status":"completed","conclusion":"success"}]}),
                ),
                reader_get(
                    &format!("commits/{SHA}/status"),
                    "page=1&per_page=100",
                    json!({"sha":SHA,"total_count":0,"statuses":[]}),
                ),
                reader_get(
                    "actions/runs",
                    &format!("head_sha={SHA}&page=1&per_page=100"),
                    json!({"total_count":0,"workflow_runs":[]}),
                ),
            ]);
        }
        if opt_in == OptIn::Releases {
            steps.push(reader_get("releases", "per_page=11", json!([])));
        }
        if post {
            steps.push(pull("commenter"));
            steps.push(json!({
                "request":{"method":"POST","path":format!("/repos/{REPO}/pulls/7/reviews"),"headers":{"accept":"application/vnd.github+json"},
                    "brokerAuthorization":"Bearer synthetic-commenter","body":{"json":{"event":"COMMENT","commit_id":SHA,"body":"Review"}}},
                "response":{"status":200,"headers":{},"body":{"json":{"id":1,"state":"COMMENTED","commit_id":SHA}}}
            }));
        }
        let server = GitHub::start(steps).await.unwrap();
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        assemble(dir.path(), &server.base, opt_in);
        let client = BrokerClient::new(
            dir.path().join("broker.sock"),
            brokerd::current_uid(),
            Default::default(),
        )
        .unwrap()
        .with_connect_window(Duration::from_secs(60));
        let (stop, shutdown) = tokio::sync::oneshot::channel();
        let serve = brokerd::run(
            dir.path().join("config"),
            async { shutdown.await.unwrap() },
            Default::default(),
        );
        let calls = async {
            let releases = [
                "release",
                "ls",
                "-R",
                REPO,
                "-L",
                "11",
                "--json",
                "tagName,publishedAt",
            ];
            if opt_in != OptIn::Releases {
                let refusal = command(&client, &releases).await;
                assert!(
                    matches!(&refusal, RunOutcome::Rendered { status: 127, stderr, .. }
                    if stderr.contains(RELEASES)),
                    "{refusal:?}"
                );
                assert_eq!(server.egress(), 0);
            }
            let view = ["pr", "view", "7", "-R", REPO, "--json", "headRefOid"];
            let review = [
                "pr",
                "review",
                "7",
                "-R",
                REPO,
                "--comment",
                "--match-head-commit",
                SHA,
                "--body",
                "Review",
            ];
            if post {
                let explicit = [
                    &["--secret", "drn:secret:example/github/reader"],
                    &review[..],
                ]
                .concat();
                let denied = invoked(command(&client, &explicit).await, COMMENT);
                assert_eq!(denied.outcome, InvocationOutcome::Denied, "{denied:?}");
                assert_eq!(denied.error.as_deref(), Some("secret-denied"));
            } else {
                let refusal = command(&client, &review).await;
                assert!(
                    matches!(&refusal, RunOutcome::Rendered { status: 127, stderr, .. }
                    if stderr.contains(COMMENT)),
                    "{refusal:?}"
                );
            }
            assert_eq!(server.egress(), 0);
            let mut other = view;
            other[4] = "example-org/other";
            let refused = invoked(command(&client, &other).await, READ);
            assert_eq!(refused.outcome, InvocationOutcome::Denied, "{refused:?}");
            assert_eq!(refused.error.as_deref(), Some("denied"));
            assert_eq!(server.egress(), 0);
            let result = invoked(command(&client, &view).await, READ);
            assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
            assert_eq!(server.egress(), 1);
            if opt_in == OptIn::None {
                let file = ["repo", "read-file", "a.txt", "-R", REPO, "--ref", SHA];
                let result = invoked(command(&client, &file).await, "gh.content.read");
                assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
                assert_eq!(server.egress(), 2);
                let checks = ["pr", "checks", "7", "-R", REPO];
                let result = invoked(command(&client, &checks).await, "gh.pull-request.status");
                assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
                assert_eq!(server.egress(), 6);
            }
            if opt_in == OptIn::Releases {
                let result = invoked(command(&client, &releases).await, RELEASES);
                assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
                assert_eq!(server.egress(), 2);
            }
            if post {
                let result = invoked(command(&client, &review).await, COMMENT);
                assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
                assert_eq!(server.egress(), 3);
            }
            stop.send(()).unwrap();
            Ok(())
        };
        tokio::try_join!(serve, calls).unwrap();
        server.finish().await.unwrap();
    }
}
