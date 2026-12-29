use super::{
    BrokerHostLimits, BrokerProviderRegistry, EffectKind, ExecutionConstraints, InvocationOutcome,
    InvocationResult, RiskLevel, broker_with, component, github, invoke_with_stdin,
};
use dekopon_provider_sdk::CommandRunOutcome;
use serde_json::{Value, json};

#[path = "proposals/logins.rs"]
mod logins;

const REPO: &str = "example-org/example-config";
const HEAD: &str = "proposals/theme";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const URL: &str = "https://example.org/example-org/example-config/pull/7";
const BRANCH: &str = "gh.branch.create";
const COMMIT: &str = "gh.commit.create";
const PULL: &str = "gh.pull-request.create";
const PULL_ARGS: &[&str] = &[
    "pr",
    "create",
    "-R",
    REPO,
    "-B",
    "main",
    "-H",
    HEAD,
    "-t",
    "Change theme",
    "-b",
    "body",
];
const UNKNOWN: &str =
    "write outcome is unknown, read state first (endpoint returned an invalid resource)\n";

fn exchange(method: &str, path: &str, body: Value, status: u16, reply: Value) -> Value {
    let mut step = json!({
        "request":{"method":method,"path":format!("/repos/{REPO}/{path}"),"headers":{"accept":"application/vnd.github+json"}},
        "response":{"status":status,"headers":{"content-type":"application/json"},"body":{"json":reply}}
    });
    if method != "GET" {
        step["request"]["body"] = json!({"json":body});
    }
    step
}

fn reference(branch: &str, sha: &str) -> Value {
    json!({"ref":format!("refs/heads/{branch}"), "object":{"sha":sha}})
}

fn branch_step() -> Value {
    exchange(
        "POST",
        "git/refs",
        json!({"ref":"refs/heads/proposals/theme","sha":SHA}),
        201,
        reference(HEAD, SHA),
    )
}

fn commit_steps(branch: &str, tree: Value) -> Vec<Value> {
    let base = "b".repeat(40);
    let next = "c".repeat(40);
    let commit = "d".repeat(40);
    vec![
        exchange(
            "GET",
            &format!("git/ref/heads/{branch}"),
            Value::Null,
            200,
            reference(branch, SHA),
        ),
        exchange(
            "GET",
            &format!("git/commits/{SHA}"),
            Value::Null,
            200,
            json!({"sha":SHA,"tree":{"sha":base}}),
        ),
        exchange(
            "POST",
            "git/trees",
            json!({"base_tree":base,"tree":tree}),
            201,
            json!({"sha":next}),
        ),
        exchange(
            "POST",
            "git/commits",
            json!({"tree":next,"parents":[SHA],"message":"Change theme"}),
            201,
            json!({"sha":commit}),
        ),
        exchange(
            "PATCH",
            &format!("git/refs/heads/{branch}"),
            json!({"sha":commit,"force":false}),
            200,
            reference(branch, &commit),
        ),
    ]
}

fn pull_body(body: &str, draft: bool) -> Value {
    json!({"head":HEAD,"base":"main","title":"Change theme","body":body,"draft":draft})
}

fn pull_step(body: &str, draft: bool) -> Value {
    exchange(
        "POST",
        "pulls",
        pull_body(body, draft),
        201,
        json!({"number":7,"html_url":URL}),
    )
}

fn commit_args(branch: &str) -> [&str; 8] {
    [
        "repo",
        "commit",
        "-R",
        REPO,
        "--branch",
        branch,
        "--message",
        "Change theme",
    ]
}

fn files(entries: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"files":entries})).unwrap()
}

async fn proposal(id: &str, words: &[&str], piped: bool) -> Value {
    static REGISTRY: tokio::sync::OnceCell<BrokerProviderRegistry> =
        tokio::sync::OnceCell::const_new();
    let registry = REGISTRY
        .get_or_init(|| async {
            BrokerProviderRegistry::load([component()], BrokerHostLimits::default())
                .await
                .unwrap()
        })
        .await;
    let argv: Vec<_> = words.iter().map(|word| word.to_string()).collect();
    let outcome = registry.run_command("gh", &argv, piped).await.unwrap();
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = outcome
    else {
        panic!("expected {id}: {outcome:?}")
    };
    assert_eq!(capability.as_str(), id);
    input
}

async fn run(
    id: &str,
    input: Value,
    stdin: Option<Vec<u8>>,
    steps: Vec<Value>,
) -> (InvocationResult, Vec<u8>) {
    let server = github::GitHub::start(steps)
        .await
        .expect("start HTTP script");
    let example: Value =
        serde_yaml_ng::from_str(include_str!("../../examples/proposals/constraints.yaml")).unwrap();
    let limits = BrokerHostLimits {
        max_http_request_bytes: example["hostLimits"]["maxHttpRequestBytes"]
            .as_u64()
            .unwrap(),
        ..Default::default()
    };
    let grants = [BRANCH, COMMIT, PULL].map(|capability| {
        let mut constraints: ExecutionConstraints = serde_json::from_value(
            example["capabilities"]["gh"]["capabilities"][capability]["constraints"].clone(),
        )
        .unwrap();
        let http = constraints.http.as_mut().unwrap();
        assert_eq!(http.allowed_hosts, ["api.github.com"]);
        assert!(!http.allow_plaintext_loopback);
        http.allowed_hosts = vec![
            server
                .base
                .trim_start_matches("http://")
                .trim_end_matches("/gh")
                .into(),
        ];
        http.allow_plaintext_loopback = true;
        (capability, constraints)
    });
    let (policy, _) = include_str!("../../examples/proposals/policies.cedar")
        .split_once("@id(\"proposal-source\")")
        .unwrap();
    let broker = broker_with(
        &component(),
        &server.base,
        limits,
        (EffectKind::ExternalWrite, RiskLevel::High),
        grants,
        policy,
    )
    .await;
    let result = invoke_with_stdin(
        &broker,
        "content-writer",
        "content-writer",
        id,
        input,
        stdin,
    )
    .await;
    server.finish().await.expect("HTTP script completed");
    result
}

async fn success(
    id: &str,
    words: &[&str],
    stdin: Option<Vec<u8>>,
    steps: Vec<Value>,
    expected: Value,
) {
    let input = proposal(id, words, stdin.is_some()).await;
    let (result, stdout) = run(id, input, stdin, steps).await;
    assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
    assert_eq!(serde_json::from_slice::<Value>(&stdout).unwrap(), expected);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_three_commands_use_separate_grants_and_commit_add_edit_and_delete_in_one_tree() {
    success(
        BRANCH,
        &["repo", "create-branch", HEAD, "-R", REPO, "--from", SHA],
        None,
        vec![branch_step()],
        json!({"branch":HEAD,"sha":SHA}),
    )
    .await;
    let stdin = files(json!([
        {"path":"theme","content":"dark"},
        {"path":"bin/check","content":"exit 0\n","mode":"100755"},
        {"path":"old","delete":true}
    ]));
    let tree = json!([
        {"path":"theme","type":"blob","mode":"100644","content":"dark"},
        {"path":"bin/check","type":"blob","mode":"100755","content":"exit 0\n"},
        {"path":"old","type":"blob","mode":"100644","sha":null}
    ]);
    success(
        COMMIT,
        &commit_args(HEAD),
        Some(stdin),
        commit_steps(HEAD, tree),
        json!({"branch":HEAD,"commitSha":"d".repeat(40)}),
    )
    .await;
    success(
        PULL,
        &[
            "pr",
            "create",
            "-R",
            REPO,
            "-B",
            "main",
            "-H",
            HEAD,
            "-t",
            "Change theme",
            "-b",
            "Use dark mode",
            "-d",
        ],
        None,
        vec![pull_step("Use dark mode", true)],
        json!({"number":7,"url":URL}),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_example_denies_outside_refs_heads_and_bases_and_only_the_final_patch_to_main() {
    for (id, args) in [
        (
            BRANCH,
            vec!["repo", "create-branch", "other", "-R", REPO, "--from", SHA],
        ),
        (
            PULL,
            vec![
                "pr", "create", "-R", REPO, "-B", "main", "-H", "other", "-t", "test", "-b", "body",
            ],
        ),
        (
            PULL,
            vec![
                "pr", "create", "-R", REPO, "-B", "other", "-H", HEAD, "-t", "test", "-b", "body",
            ],
        ),
    ] {
        let input = proposal(id, &args, false).await;
        let (result, stdout) = run(id, input, None, vec![]).await;
        assert_eq!(result.error.as_deref(), Some("denied"), "{result:?}");
        assert_eq!(result.outcome, InvocationOutcome::Failed, "{result:?}");
        assert!(stdout.is_empty());
    }
    for branch in ["main", HEAD] {
        let text = "x".repeat(60 * 1024);
        let stdin = files(json!([{"path":"theme","content":text}]));
        let mut steps = commit_steps(
            branch,
            json!([{"path":"theme","type":"blob","mode":"100644","content":text}]),
        );
        if branch == "main" {
            steps.pop();
        }
        let input = proposal(COMMIT, &commit_args(branch), true).await;
        let (result, stdout) = run(COMMIT, input, Some(stdin), steps).await;
        if branch == "main" {
            assert_eq!(result.error.as_deref(), Some("denied"), "{result:?}");
            assert_eq!(result.outcome, InvocationOutcome::Failed, "{result:?}");
            assert!(stdout.is_empty());
        } else {
            assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_hundred_files_and_512_kib_of_utf8_still_cost_five_requests() {
    let mut input = vec![];
    let mut tree = vec![];
    for i in 0..100 {
        let path = format!("file-{i}");
        let content = match i {
            0..=3 => "é".repeat(32 * 1024),
            4..=7 => "\u{0001}".repeat(64 * 1024),
            _ => String::new(),
        };
        input.push(json!({"path":path,"content":content}));
        tree.push(json!({"path":path,"content":content,"type":"blob","mode":"100644"}));
    }
    success(
        COMMIT,
        &commit_args(HEAD),
        Some(files(json!(input))),
        commit_steps(HEAD, json!(tree)),
        json!({"branch":HEAD,"commitSha":"d".repeat(40)}),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_entire_piped_pull_request_fits_cedar_including_json_escaping() {
    let words = [
        "pr",
        "create",
        "-R",
        REPO,
        "--base",
        "main",
        "--head",
        HEAD,
        "--title",
        "Change theme",
        "--body-file",
        "-",
    ];
    let size = 16384 - pull_body("", false).to_string().len();
    let body = "a".repeat(size);
    success(
        PULL,
        &words,
        Some(body.as_bytes().to_vec()),
        vec![pull_step(&body, false)],
        json!({"number":7,"url":URL}),
    )
    .await;
    for text in [format!("{body}x"), "\n".repeat(8192), "b".repeat(16385)] {
        let input = proposal(PULL, &words, true).await;
        let (result, stdout) = run(PULL, input, Some(text.into_bytes()), vec![]).await;
        assert_eq!(result.exit_status.map(|s| s.get()), Some(2), "{result:?}");
        assert!(result.detail.unwrap().message.contains("16 KiB"));
        assert!(stdout.is_empty());
    }
}

async fn refused(
    id: &str,
    input: Value,
    stdin: Option<Vec<u8>>,
    steps: Vec<Value>,
    status: u8,
    message: &str,
) {
    let (result, stdout) = run(id, input, stdin, steps).await;
    assert!(stdout.is_empty());
    assert_eq!(
        result.exit_status.map(|s| s.get()),
        Some(status),
        "{result:?}"
    );
    assert_eq!(result.detail.unwrap().message, message);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_confirmed_ref_conflicts_report_exists_or_moved_and_no_write_retries() {
    let branch = proposal(
        BRANCH,
        &["repo", "create-branch", HEAD, "-R", REPO, "--from", SHA],
        false,
    )
    .await;
    let commit = proposal(COMMIT, &commit_args(HEAD), true).await;
    let stdin = files(json!([{"path":"old","delete":true}]));
    let tree = json!([{"path":"old","type":"blob","mode":"100644","sha":null}]);
    let invalid =
        "HTTP 422: endpoint refused the request as invalid; GitHub says: Validation Failed\n";
    for (message, status, stderr) in [
        (
            "Reference already exists",
            4,
            "HTTP 422: branch exists; choose a new name or read the existing branch; GitHub says: Reference already exists\n",
        ),
        ("Validation Failed", 3, invalid),
    ] {
        let mut step = branch_step();
        step["response"]["status"] = json!(422);
        step["response"]["body"]["json"] = json!({"message":message});
        refused(BRANCH, branch.clone(), None, vec![step], status, stderr).await;
    }
    for (message, status, stderr) in [
        (
            "Update is not a fast forward",
            4,
            "HTTP 422: branch moved; read it again; GitHub says: Update is not a fast forward\n",
        ),
        ("Validation Failed", 3, invalid),
    ] {
        let mut steps = commit_steps(HEAD, tree.clone());
        steps[4]["response"]["status"] = json!(422);
        steps[4]["response"]["body"]["json"] = json!({"message":message});
        refused(
            COMMIT,
            commit.clone(),
            Some(stdin.clone()),
            steps,
            status,
            stderr,
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_pull_request_says_githubs_reason_in_one_clean_bounded_line() {
    let pull = proposal(PULL, PULL_ARGS, false).await;
    let failed = |errors: Value| json!({"json":{"message":"Validation Failed","errors":errors}});
    let custom =
        |message: &str| json!({"resource":"PullRequest","code":"custom","message":message});
    let head = json!({"resource":"PullRequest","code":"invalid","field":"head"});
    let exists = "A pull request already exists for example-org:proposals/theme.";
    let no_commits = "No commits between main and proposals/theme";
    for (body, reason) in [
        (failed(json!([custom(exists)])), exists.to_owned()),
        (failed(json!([custom(no_commits)])), no_commits.to_owned()),
        (failed(json!([head])), "head: invalid".to_owned()),
        (failed(json!([head, custom(exists)])), exists.to_owned()),
        (
            failed(json!([custom(" \n\u{1b} \u{7}"), head])),
            "head: invalid".to_owned(),
        ),
        (
            failed(json!([{"resource":"Repository","code":"missing"}])),
            "Repository: missing".to_owned(),
        ),
        (
            failed(json!([{"field":"he\u{1b}ad\n","code":"in\u{7}valid"}])),
            "head: invalid".to_owned(),
        ),
        (failed(json!("odd")), "Validation Failed".to_owned()),
        (
            failed(json!([null, {"code":7}])),
            "Validation Failed".to_owned(),
        ),
        (
            failed(json!([custom("first\r\nsecond\u{1b}[31m\u{0}")])),
            "first second[31m".to_owned(),
        ),
    ] {
        let mut step = pull_step("body", false);
        step["response"]["status"] = json!(422);
        step["response"]["body"] = body;
        let stderr =
            format!("HTTP 422: endpoint refused the request as invalid; GitHub says: {reason}\n");
        refused(PULL, pull.clone(), None, vec![step], 3, &stderr).await;
    }
    let mut step = pull_step("body", false);
    step["response"]["status"] = json!(422);
    step["response"]["body"] = failed(json!([custom(&"x".repeat(10_000))]));
    let words = "HTTP 422: endpoint refused the request as invalid; GitHub says: ";
    let stderr = format!("{words}{}…[truncated]", "x".repeat(1024 - words.len()));
    refused(PULL, pull.clone(), None, vec![step], 3, &stderr).await;
    for body in [
        json!({"text":"<html>Unprocessable</html>"}),
        json!({"text":""}),
        json!({"json":["message"]}),
        json!({"json":{"message":7,"errors":{}}}),
    ] {
        let mut step = pull_step("body", false);
        step["response"]["status"] = json!(422);
        step["response"]["body"] = body;
        let stderr = "HTTP 422: endpoint refused the request as invalid; GitHub gave no reason.\n";
        refused(PULL, pull.clone(), None, vec![step], 3, stderr).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_branch_or_commit_says_githubs_reason_at_every_write() {
    let reply = json!({"message":"Validation Failed","errors":[{"code":"custom","message":"Refused by a rule"}]});
    let stderr =
        "HTTP 422: endpoint refused the request as invalid; GitHub says: Refused by a rule\n";
    let branch = proposal(
        BRANCH,
        &["repo", "create-branch", HEAD, "-R", REPO, "--from", SHA],
        false,
    )
    .await;
    let mut step = branch_step();
    step["response"]["status"] = json!(422);
    step["response"]["body"]["json"] = reply.clone();
    refused(BRANCH, branch, None, vec![step], 3, stderr).await;
    let commit = proposal(COMMIT, &commit_args(HEAD), true).await;
    for index in 2..5 {
        let mut steps = commit_steps(
            HEAD,
            json!([{"path":"old","type":"blob","mode":"100644","sha":null}]),
        );
        steps.truncate(index + 1);
        steps[index]["response"]["status"] = json!(422);
        steps[index]["response"]["body"]["json"] = reply.clone();
        let stdin = files(json!([{"path":"old","delete":true}]));
        refused(COMMIT, commit.clone(), Some(stdin), steps, 3, stderr).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unconfirmed_writes_stop_at_the_first_unknown_outcome_without_output() {
    let branch = proposal(
        BRANCH,
        &["repo", "create-branch", HEAD, "-R", REPO, "--from", SHA],
        false,
    )
    .await;
    for status in [0, 408, 499, 502, 202, 201] {
        let mut step = branch_step();
        step["response"]["status"] = json!(status);
        step["response"]["body"]["json"] = reference("other", SHA);
        let expected = match status {
            0 => "write outcome is unknown, read state first (protocol)\n".to_owned(),
            201 => UNKNOWN.to_owned(),
            other => format!("write outcome is unknown, read state first (HTTP {other})\n"),
        };
        refused(BRANCH, branch.clone(), None, vec![step], 5, &expected).await;
    }
    let commit = proposal(COMMIT, &commit_args(HEAD), true).await;
    for index in 0..5 {
        let mut steps = commit_steps(
            HEAD,
            json!([{"path":"old","type":"blob","mode":"100644","sha":null}]),
        );
        steps.truncate(index + 1);
        steps[index]["response"]["body"]["json"] = json!({"sha":"bad"});
        let (status, stderr) = if index < 2 {
            (3, "endpoint returned an invalid resource\n")
        } else {
            (5, UNKNOWN)
        };
        refused(
            COMMIT,
            commit.clone(),
            Some(files(json!([{"path":"old","delete":true}]))),
            steps,
            status,
            stderr,
        )
        .await;
    }
    let pull = proposal(PULL, PULL_ARGS, false).await;
    let mut step = pull_step("body", false);
    step["response"]["body"]["json"] = json!({"number":0,"html_url":URL});
    refused(PULL, pull, None, vec![step], 5, UNKNOWN).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_targets_and_batches_refuse_before_the_first_request() {
    let branch = proposal(
        BRANCH,
        &["repo", "create-branch", HEAD, "-R", REPO, "--from", SHA],
        false,
    )
    .await;
    let commit = proposal(COMMIT, &commit_args(HEAD), true).await;
    let pull = proposal(PULL, PULL_ARGS, false).await;
    for (id, input, key, value) in [
        (BRANCH, &branch, "from", "z".repeat(40)),
        (BRANCH, &branch, "name", "refs/heads/other".into()),
        (BRANCH, &branch, "name", "x".repeat(257)),
        (BRANCH, &branch, "name", "topic.lock".into()),
        (COMMIT, &commit, "branch", "proposals/../main".into()),
        (COMMIT, &commit, "message", "x".repeat(4097)),
        (PULL, &pull, "head", "fork:topic".into()),
        (PULL, &pull, "base", "refs/heads/main".into()),
        (PULL, &pull, "body", "\n".repeat(8192)),
        (PULL, &pull, "title", "x".repeat(4097)),
    ] {
        let mut input = input.clone();
        input[key] = json!(value);
        let (result, stdout) = run(
            id,
            input,
            (id == COMMIT).then(|| files(json!([{"path":"a","content":""}]))),
            vec![],
        )
        .await;
        assert_eq!(
            result.exit_status.map(|s| s.get()),
            Some(2),
            "{id} {key}: {result:?}"
        );
        assert!(stdout.is_empty());
    }
    let mut large: Vec<_> = (0..8)
        .map(|i| json!({"path":i.to_string(),"content":"x".repeat(65536)}))
        .collect();
    large.push(json!({"path":"more","content":"x"}));
    let many: Vec<_> = (0..101)
        .map(|i| json!({"path":i.to_string(),"content":""}))
        .collect();
    for stdin in [
        vec![0xff],
        vec![b' '; 4 * 1024 * 1024 + 1],
        files(json!([])),
        files(json!(many)),
        files(json!(large)),
        files(json!([{"path":"a","content":"é".repeat(32769)}])),
        files(json!([{"path":"a","delete":false}])),
        files(json!([{"path":"a","content":"x","delete":true}])),
        files(json!([{"path":"a","content":"x","mode":"120000"}])),
        files(json!([{"path":"a","content":"x"},{"path":"a","delete":true}])),
        files(json!([{"path":"../a","content":"x"}])),
        files(json!([{"path":"a".repeat(1025),"content":"x"}])),
    ] {
        let (result, stdout) = run(COMMIT, commit.clone(), Some(stdin), vec![]).await;
        assert_eq!(result.exit_status.map(|s| s.get()), Some(2), "{result:?}");
        assert!(stdout.is_empty());
    }
}
