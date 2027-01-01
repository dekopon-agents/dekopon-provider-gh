#![cfg(test)]

use dekopon_broker::{
    Attestation, AttestorGrant, AuthenticatedContext, Broker, BrokerLimits, CapabilityRoute,
    ConstraintCatalog, ConstraintSet, IdentityDirectory, InMemoryAuditLog, InvocationRequest,
    PolicyEngine, PolicyWorld,
};
use dekopon_broker_host::{
    BrokerHostLimits, BrokerHostOptions, BrokerProviderRegistry, PlaintextHosts, Streams,
    asset::AssetInputs,
};
use dekopon_brokerd_proposals::BrokerdConfig;
use dekopon_capability::{
    EffectKind, ExecutionConstraints, HttpConstraints, InvocationOutcome, InvocationResult,
};
use dekopon_core::{Actor, AttestedSubject, RiskLevel};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/github.rs"]
mod github;
#[path = "support/guides.rs"]
mod guides;

fn component() -> PathBuf {
    dekopon_broker_host::enable_test_component_memoization();
    std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("DEKOPON_PROVIDER_COMPONENT must name the freshly built component")
        .into()
}
fn input() -> Value {
    json!({"owner":"octo","repo":"config","path":"config/mutable/agent.yaml","branch":"runs/content-123","message":"update","mode":"create","body":""})
}
fn response(status: u16) -> Value {
    json!({"status":status,"headers":{"content-type":"application/json"},"body":{"json":{"content":{"path":"config/mutable/agent.yaml","type":"file","sha":"b".repeat(40)},"commit":{"sha":"c".repeat(40)}}}})
}
fn step(status: u16) -> Value {
    json!({"request":{"method":"PUT","path":"/repos/octo/config/contents/config/mutable/agent.yaml","headers":{"accept":"application/vnd.github+json"},"body":{"json":{"branch":"runs/content-123","message":"update","content":""}}},"response":response(status)})
}

fn example_request_limit(capability: &str, method: &str) -> u32 {
    let config: BrokerdConfig = serde_yaml_ng::from_str(concat!(
        "apiVersion: dekopon.dev/brokerd/v1alpha1
socketPath: broker.sock
agents:
  content-writer:
    credentials:
      gh:
        default: [drn:secret:example/github/writer]
",
        include_str!("../examples/content-write/constraints.yaml")
    ))
    .expect("content-write broker configuration");
    let gh = &config.capabilities[&"gh".parse().expect("provider")];
    let command = &gh.capabilities[&capability.parse().expect("capability")];
    let http = command.constraints.http.as_ref().expect("HTTP constraints");
    assert_eq!(http.allowed_methods.as_deref().expect("methods"), [method]);
    http.max_requests.expect("request limit")
}

#[test]
fn content_write_example_allows_one_put_and_two_gets() {
    assert_eq!(example_request_limit("gh.content.write", "PUT"), 1);
    assert_eq!(example_request_limit("gh.content.read", "GET"), 2);
}

async fn broker(path: &Path, base: &str) -> Broker<InMemoryAuditLog> {
    let policy = include_str!("../examples/content-write/policies.cedar")
        .split("@id(\"run-file-read\")")
        .next()
        .expect("write policy");
    broker_for(
        path,
        base,
        "gh.content.write",
        &["PUT"],
        (EffectKind::ExternalWrite, RiskLevel::Medium),
        example_request_limit("gh.content.write", "PUT"),
        policy,
    )
    .await
}

async fn broker_for(
    path: &Path,
    base: &str,
    capability: &str,
    methods: &[&str],
    (effect, risk): (EffectKind, RiskLevel),
    max_requests: u32,
    policy: &str,
) -> Broker<InMemoryAuditLog> {
    let constraints = http_constraints(base, methods, max_requests);
    broker_with(
        path,
        base,
        BrokerHostLimits::default(),
        (effect, risk),
        [(capability, constraints)],
        policy,
    )
    .await
}

fn http_constraints(base: &str, methods: &[&str], max_requests: u32) -> ExecutionConstraints {
    ExecutionConstraints {
        timeout_ms: 10000,
        http: Some(HttpConstraints {
            allowed_hosts: vec![
                base.strip_prefix("http://")
                    .expect("HTTP")
                    .strip_suffix("/gh")
                    .expect("prefix")
                    .into(),
            ],
            allowed_methods: methods.iter().map(|method| (*method).into()).collect(),
            max_requests,
            max_request_bytes: 16384,
            max_response_bytes: 16384,
            allow_plaintext_loopback: true,
            propagate_trace: false,
            signed_download: None,
            request_templates: vec![],
        }),
        asset: None,
        storage: None,
        secret_use: None,
    }
}

async fn broker_with<'a>(
    path: &Path,
    base: &str,
    limits: BrokerHostLimits,
    (effect, risk): (EffectKind, RiskLevel),
    grants: impl IntoIterator<Item = (&'a str, ExecutionConstraints)>,
    policy: &str,
) -> Broker<InMemoryAuditLog> {
    let registry = BrokerProviderRegistry::load_with_options(
        [path],
        limits,
        None,
        &BrokerHostOptions {
            plaintext_hosts: PlaintextHosts::new(["127.0.0.1"]).expect("loopback"),
            provider_settings: Arc::new(BTreeMap::from([(
                "gh".parse().expect("id"),
                json!({"baseUrl":base}).to_string(),
            )])),
            ..Default::default()
        },
    )
    .await
    .expect("registry");
    let policy = policy
        .replace("api.github.com", "127.0.0.1")
        .replace("/repos/", "/gh/repos/")
        .replace("\"/graphql\"", "\"/gh/graphql\"");
    let grants: Vec<_> = grants.into_iter().collect();
    let world = PolicyWorld::new(
        ["content-writer", "other"].map(|s| s.parse().expect("principal")),
        grants.iter().map(|(id, _)| {
            (
                id.parse().expect("capability"),
                "gh".parse().expect("provider"),
            )
        }),
    )
    .expect("world");
    let catalog = ConstraintCatalog::new(grants.into_iter().map(|(id, constraints)| {
        (
            id.parse().expect("id"),
            ConstraintSet {
                provider: "gh".parse().expect("provider"),
                effect,
                risk,
                default_secret_use: None,
                egress_profile: None,
                route: CapabilityRoute::Generic,
                constraints,
            },
        )
    }))
    .expect("catalog");
    Broker::new(
        registry,
        "broker-test".parse().expect("principal"),
        PolicyEngine::new(&policy, &world).expect("policy"),
        catalog,
        IdentityDirectory::new([
            (
                "drn:slack:user:t0123abc:ucontentwriter"
                    .parse()
                    .expect("subject"),
                "content-writer".parse().expect("principal"),
            ),
            (
                "drn:slack:user:t0123abc:uother".parse().expect("subject"),
                "other".parse().expect("principal"),
            ),
        ])
        .expect("identities"),
        Arc::new(InMemoryAuditLog::new(128).expect("audit")),
        BrokerLimits::default(),
    )
    .expect("broker")
}

async fn invoke(
    broker: &Broker<InMemoryAuditLog>,
    principal: &str,
    agent: &str,
    input: Value,
) -> (InvocationResult, Vec<u8>) {
    invoke_for(broker, principal, agent, "gh.content.write", input).await
}

async fn invoke_for(
    broker: &Broker<InMemoryAuditLog>,
    principal: &str,
    agent: &str,
    capability: &str,
    input: Value,
) -> (InvocationResult, Vec<u8>) {
    invoke_with_stdin(broker, principal, agent, capability, input, None).await
}

async fn invoke_with_stdin(
    broker: &Broker<InMemoryAuditLog>,
    principal: &str,
    agent: &str,
    capability: &str,
    input: Value,
    stdin: Option<Vec<u8>>,
) -> (InvocationResult, Vec<u8>) {
    let peer = AuthenticatedContext::new(
        "content-write-gateway".parse().expect("principal"),
        Actor::Service {
            principal: "content-write-gateway".parse().expect("principal"),
        },
    )
    .expect("context");
    let subject = match principal {
        "content-writer" => "drn:slack:user:t0123abc:ucontentwriter",
        "other" => "drn:slack:user:t0123abc:uother",
        _ => panic!("unknown fixture principal"),
    };
    let attestation = Attestation::for_subject(
        AttestedSubject::one(subject.parse().expect("subject")).expect("one Slack subject"),
        agent.parse().expect("agent"),
    )
    .bound_to("content-write-test".parse().expect("invocation"));
    let request = InvocationRequest {
        id: "content-write-test".parse().expect("invocation"),
        capability: capability.parse().expect("capability"),
        trace_parent: "00-0000000000000000000000000000f1c7-00000000000000f1-00"
            .parse()
            .expect("trace"),
        input,
        secret_use: None,
    };
    let (writer, mut reader) = std::os::unix::net::UnixStream::pair().expect("stdout");
    let capture = tokio::task::spawn_blocking(move || {
        let mut bytes = vec![];
        reader.read_to_end(&mut bytes).expect("capture");
        bytes
    });
    let (stdin, feed) = stdin
        .map(|bytes| {
            let (mut writer, reader) = std::os::unix::net::UnixStream::pair().expect("stdin");
            let feed =
                tokio::task::spawn_blocking(move || std::io::Write::write_all(&mut writer, &bytes));
            (Some(reader.into()), Some(feed))
        })
        .unwrap_or_default();
    let result = broker
        .invoke(
            &peer,
            Some(&AttestorGrant { namespaces: None }),
            Some(&attestation),
            request,
            AssetInputs {
                streams: Some(Streams {
                    stdin,
                    stdout: writer.into(),
                }),
                ..Default::default()
            },
        )
        .await
        .expect("accounted invocation");
    if let Some(feed) = feed
        && let Err(error) = feed.await.expect("joined stdin")
    {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    (result.result, capture.await.expect("capture joined"))
}

#[tokio::test(flavor = "multi_thread")]
async fn real_broker_pins_identity_file_and_branch_before_any_egress() {
    let server = github::GitHub::start(vec![step(201)])
        .await
        .expect("start HTTP script");
    let broker = broker(&component(), &server.base).await;
    for (principal, agent, field, value) in [
        ("other", "content-writer", "owner", "octo"),
        ("content-writer", "other", "owner", "octo"),
        ("content-writer", "content-writer", "repo", "other"),
        (
            "content-writer",
            "content-writer",
            "path",
            "config/mutable/other.yaml",
        ),
        ("content-writer", "content-writer", "branch", "runs/other"),
    ] {
        let mut input = input();
        input[field] = json!(value);
        let (result, stdout) = invoke(&broker, principal, agent, input).await;
        assert_ne!(result.outcome, InvocationOutcome::Succeeded);
        assert!(stdout.is_empty());
        assert_eq!(server.egress(), 0, "{principal}/{agent}/{field}");
    }
    let (result, stdout) = invoke(&broker, "content-writer", "content-writer", input()).await;
    assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
    assert_eq!(server.egress(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).expect("output")["commitSha"],
        "c".repeat(40)
    );
    server.finish().await.expect("HTTP script completed");
}

#[tokio::test(flavor = "multi_thread")]
async fn real_broker_denies_opaque_malformed_missing_and_query_requests_with_zero_egress() {
    let fixture = fixture::build(Some("content_write_fence"));
    let server = github::GitHub::start(vec![step(201)])
        .await
        .expect("start HTTP script");
    let broker = broker(&fixture, &server.base).await;
    let uri = format!(
        "{}/repos/octo/config/contents/config/mutable/agent.yaml",
        server.base
    );
    for (content_type, body) in [
        ("application/json", "".to_owned()),
        ("application/json", "{}".to_owned()),
        ("application/json", "{".to_owned()),
        ("application/json", "[]".to_owned()),
        ("text/plain", r#"{"branch":"runs/content-123"}"#.to_owned()),
        ("application/json", r#"{"branch":null}"#.to_owned()),
        ("application/json", r#"{"branch":7}"#.to_owned()),
        (
            "application/json",
            r#"{"branch":"runs/content-123","branch":"runs/content-123"}"#.to_owned(),
        ),
        (
            "application/json",
            format!(
                "{{\"branch\":\"runs/content-123\",\"extra\":\"{}\"}}",
                "x".repeat(16384)
            ),
        ),
    ] {
        let (result, stdout) = invoke(
            &broker,
            "content-writer",
            "content-writer",
            json!({"uri":uri,"contentType":content_type,"body":body}),
        )
        .await;
        assert_ne!(
            result.outcome,
            InvocationOutcome::Succeeded,
            "{content_type}"
        );
        assert!(stdout.is_empty());
        assert_eq!(server.egress(), 0);
    }
    let body = json!({"branch":"runs/content-123","message":"update","content":""}).to_string();
    for target in [
        format!("{uri}?ref=runs%2Fcontent-123"),
        uri.replace("/config/contents/", "/other/contents/"),
    ] {
        let (result, _) = invoke(
            &broker,
            "content-writer",
            "content-writer",
            json!({"uri":target,"contentType":"application/json","body":body}),
        )
        .await;
        assert_ne!(result.outcome, InvocationOutcome::Succeeded);
        assert_eq!(server.egress(), 0);
    }
    let (result, _) = invoke(
        &broker,
        "content-writer",
        "content-writer",
        json!({"uri":uri,"contentType":"application/json","body":body}),
    )
    .await;
    assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
    assert_eq!(server.egress(), 1);
    server.finish().await.expect("HTTP script completed");
}

#[path = "support/content_write_outcomes.rs"]
mod outcomes;

#[tokio::test(flavor = "multi_thread")]
async fn real_broker_write_failures_keep_status_and_message_without_retry() {
    let mut statuses = Vec::new();
    for case in outcomes::CASES {
        let server = github::GitHub::start(vec![step(case.http_status)])
            .await
            .expect("start HTTP script");
        let broker = broker(&component(), &server.base).await;
        let (result, stdout) = invoke(&broker, "content-writer", "content-writer", input()).await;
        assert_ne!(result.outcome, InvocationOutcome::Succeeded);
        assert!(stdout.is_empty());
        let exit_status = result.exit_status.expect("provider exit status").get();
        assert_eq!(exit_status, case.exit_status);
        statuses.push(exit_status);
        assert_eq!(
            result.detail.expect("provider message").message,
            case.stderr
        );
        assert_eq!(server.egress(), 1);
        server.finish().await.expect("HTTP script completed");
    }
    let unknown = statuses.pop().expect("transport outcome");
    assert!(statuses[..4].iter().all(|status| *status != unknown));
    assert!(statuses[4..].iter().all(|status| *status == unknown));
    assert_ne!(statuses[0], statuses[1]);
    assert_ne!(statuses[0], statuses[2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn real_broker_confirmed_writes_with_unreadable_replies_are_unknown() {
    for (status, mode) in [(201, "create"), (200, "update")] {
        for body in outcomes::unreadable_replies() {
            let mut value = input();
            value["mode"] = json!(mode);
            let mut exchange = step(status);
            if mode == "update" {
                value["sha"] = json!("a".repeat(40));
                exchange["request"]["body"]["json"]["sha"] = value["sha"].clone();
            }
            exchange["response"]["body"] = json!({"text":body});
            let server = github::GitHub::start(vec![exchange])
                .await
                .expect("start HTTP script");
            let broker = broker(&component(), &server.base).await;
            let (result, stdout) = invoke(&broker, "content-writer", "content-writer", value).await;
            assert_ne!(result.outcome, InvocationOutcome::Succeeded);
            assert_eq!(result.exit_status.map(|status| status.get()), Some(5));
            assert_eq!(
                result.detail.expect("provider message").message,
                outcomes::UNKNOWN_STDERR
            );
            assert!(stdout.is_empty());
            assert_eq!(server.egress(), 1);
            server.finish().await.expect("HTTP script completed");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn real_broker_lets_the_example_read_ask_for_its_repository_after_a_404_and_a_one_request_grant_ends_the_call()
 {
    let example = include_str!("../examples/content-write/policies.cedar");
    let (agent, rest) = example
        .split_once("@id(\"run-file-write\")")
        .expect("agent grant");
    let (_, reads) = rest
        .split_once("@id(\"run-file-read\")")
        .expect("read grants");
    let policy = format!("{agent}@id(\"run-file-read\"){reads}");
    let granted = example_request_limit("gh.content.read", "GET");
    let read = |status: u16| {
        json!({"request":{"method":"GET","path":"/repos/octo/config/contents/config/mutable/agent.yaml","query":"ref=runs%2Fcontent-123","headers":{"accept":"application/vnd.github+json"}},
        "response":{"status":status,"headers":{"content-type":"application/json"},"body":{"json":{"message":"Not Found"}}}})
    };
    let lookup = json!({"request":{"method":"GET","path":"/repos/octo/config","headers":{"accept":"application/vnd.github+json"}},
        "response":{"status":200,"headers":{"content-type":"application/json"},"body":{"json":{"name":"config","default_branch":"main"}}}});
    for (max_requests, steps, message) in [
        (
            granted,
            vec![read(404), lookup],
            Some(
                "HTTP 404: octo/config is visible to this credential, but path config/mutable/agent.yaml is not at ref runs/content-123 (default branch main): check the path and the ref\n",
            ),
        ),
        (1, vec![read(404)], None),
    ] {
        let expected = steps.len();
        let server = github::GitHub::start(steps)
            .await
            .expect("start HTTP script");
        let broker = broker_for(
            &component(),
            &server.base,
            "gh.content.read",
            &["GET"],
            (EffectKind::ReadOnly, RiskLevel::Low),
            max_requests,
            &policy,
        )
        .await;
        let (result, stdout) = invoke_for(
            &broker,
            "content-writer",
            "content-writer",
            "gh.content.read",
            json!({"owner":"octo","repo":"config","path":"config/mutable/agent.yaml","ref":"runs/content-123"}),
        )
        .await;
        assert_eq!(result.outcome, InvocationOutcome::Failed, "{result:?}");
        match message {
            Some(message) => {
                assert_eq!(result.exit_status.map(|status| status.get()), Some(3));
                assert_eq!(result.detail.expect("provider message").message, message);
            }
            None => {
                assert_eq!(result.exit_status, None);
                assert_eq!(result.error.as_deref(), Some("host-call-limit"));
            }
        }
        assert!(stdout.is_empty());
        assert_eq!(server.egress(), expected);
        server.finish().await.expect("HTTP script completed");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn real_broker_lets_one_branch_read_grant_list_and_read_and_denies_both_without_it() {
    let (agent, _) = include_str!("../examples/content-write/policies.cedar")
        .split_once("@id(\"run-file-write\")")
        .expect("agent grant");
    let policy = format!(
        r#"{agent}@id("branch-read")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"gh.branch.read",
       resource == Dekopon::Provider::"gh")
when {{ context.via == "content-write-gateway" && context.agent == "content-writer" }};"#
    );
    let main = json!({"name":"main","commit":{"sha":"a".repeat(40)},"protected":true});
    let get = |path: &str, body: Value| {
        json!({"request":{"method":"GET","path":path,"headers":{"accept":"application/vnd.github+json"}},
        "response":{"status":200,"headers":{"content-type":"application/json"},"body":{"json":body}}})
    };
    let server = github::GitHub::start(vec![
        get("/repos/octo/config/branches", json!([main])),
        get("/repos/octo/config/branches/main", main.clone()),
    ])
    .await
    .expect("start HTTP script");
    let broker = broker_for(
        &component(),
        &server.base,
        "gh.branch.read",
        &["GET"],
        (EffectKind::ReadOnly, RiskLevel::Low),
        1,
        &policy,
    )
    .await;
    let calls = [
        (json!({"owner":"octo","repo":"config"}), json!([main])),
        (
            json!({"owner":"octo","repo":"config","branch":"main"}),
            main.clone(),
        ),
    ];
    for (input, _) in &calls {
        let (result, stdout) = invoke_for(
            &broker,
            "other",
            "content-writer",
            "gh.branch.read",
            input.clone(),
        )
        .await;
        assert_eq!(result.outcome, InvocationOutcome::Denied, "{result:?}");
        assert!(stdout.is_empty());
        assert_eq!(server.egress(), 0);
    }
    for (input, printed) in calls {
        let (result, stdout) = invoke_for(
            &broker,
            "content-writer",
            "content-writer",
            "gh.branch.read",
            input,
        )
        .await;
        assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).expect("output"),
            printed
        );
    }
    server.finish().await.expect("HTTP script completed");
}

#[tokio::test(flavor = "multi_thread")]
async fn real_broker_with_the_rerun_fence_reruns_the_named_file_for_reviews_and_nothing_else() {
    let fence = include_str!("../examples/fences/reruns-of-one-workflow.cedar");
    let (agent, _) = include_str!("../examples/content-write/policies.cedar")
        .split_once("@id(\"run-file-write\")")
        .expect("agent grant");
    let policy = format!(
        r#"{agent}@id("run-rerun")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"gh.run.rerun",
       resource == Dekopon::Provider::"gh")
when {{ context.via == "content-write-gateway" && context.agent == "content-writer" }};
{fence}"#
    )
    .replace(
        r#"action in [Dekopon::Action::"gh.run.rerun",
                  Dekopon::Action::"gh.run.cancel",
                  Dekopon::Action::"gh.run.force-cancel"]"#,
        r#"action == Dekopon::Action::"gh.run.rerun""#,
    );
    let sha = "a".repeat(40);
    let get = |path: &str, query: Option<String>, body: Value| {
        json!({"request":{"method":"GET","path":path,"query":query,"headers":{"accept":"application/vnd.github+json"}},
        "response":{"status":200,"headers":{"content-type":"application/json"},"body":{"json":body}}})
    };
    for (file, event, allowed) in [
        ("ci.yml", "pull_request", true),
        ("ci.yml", "merge_group", true),
        ("ci.yml", "push", false),
        ("ci.yml", "pull_request_target", false),
        ("release.yml", "pull_request", false),
    ] {
        let run = json!({"id":7,"run_attempt":1,"head_sha":sha,"status":"completed","conclusion":"failure","event":event,"path":format!(".github/workflows/{file}"),"name":"CI","display_title":"CI","workflow_id":9,"html_url":"https://github.com/octo/hello/actions/runs/7"});
        let mut steps = vec![
            get("/repos/octo/hello", None, json!({"id":42})),
            get("/repos/octo/hello/actions/runs/7", None, run.clone()),
        ];
        if allowed {
            steps.push(get(
                &format!("/repos/octo/hello/actions/workflows/{file}/runs"),
                Some(format!("event={event}&head_sha={sha}&per_page=100")),
                json!({"total_count":1,"workflow_runs":[run]}),
            ));
            steps.push(json!({"request":{"method":"POST","path":"/repos/octo/hello/actions/runs/7/rerun-failed-jobs","headers":{"accept":"application/vnd.github+json"},"body":{"json":{"enable_debug_logging":false}}},
                "response":{"status":201,"headers":{},"body":null}}));
        }
        let server = github::GitHub::start(steps)
            .await
            .expect("start HTTP script");
        let broker = broker_for(
            &component(),
            &server.base,
            "gh.run.rerun",
            &["GET", "POST"],
            (EffectKind::ExternalWrite, RiskLevel::Medium),
            4,
            &policy,
        )
        .await;
        let (result, stdout) = invoke_for(
            &broker,
            "content-writer",
            "content-writer",
            "gh.run.rerun",
            json!({"owner":"octo","repo":"hello","runId":7,"failed":true}),
        )
        .await;
        assert_eq!(
            result.outcome == InvocationOutcome::Succeeded,
            allowed,
            "{file} {event}: {result:?}"
        );
        assert_eq!(stdout.is_empty(), !allowed);
        server.finish().await.expect("HTTP script completed");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn real_broker_with_the_reviewer_fence_lets_the_diff_look_up_guides_in_its_organization_only()
{
    let fence = include_str!("../examples/fences/one-organization.cedar");
    let (before, rest) = fence.split_once("action in [").expect("fenced actions");
    let (_, after) = rest.split_once(']').expect("fenced actions end");
    let fence = format!("{before}action == Dekopon::Action::\"gh.pull-request.diff\"{after}");
    let (agent, _) = include_str!("../examples/content-write/policies.cedar")
        .split_once("@id(\"run-file-write\")")
        .expect("agent grant");
    let policy = |organization: &str| {
        format!(
            r#"{agent}@id("diff")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"gh.pull-request.diff",
       resource == Dekopon::Provider::"gh")
when {{ context.via == "content-write-gateway" && context.agent == "content-writer" }};
{}"#,
            fence.replace("my-org", organization)
        )
    };
    for (organization, allowed) in [("octo", true), ("elsewhere", false)] {
        let mut steps = vec![];
        if allowed {
            steps.push(json!({"request":{"method":"GET","path":"/repos/octo/hello/pulls/7","headers":{"accept":"application/vnd.github.diff"}},
                "response":{"status":200,"headers":{},"body":{"text":"diff --git a/x b/x\nnew file mode 100644\n"}}}));
            steps.extend(guides::lookup(&[""], &[("AGENTS.md", 40)]));
        }
        let server = github::GitHub::start(steps)
            .await
            .expect("start HTTP script");
        let broker = broker_for(
            &component(),
            &server.base,
            "gh.pull-request.diff",
            &["GET", "POST"],
            (EffectKind::ReadOnly, RiskLevel::Low),
            3,
            &policy(organization),
        )
        .await;
        let (result, stdout) = invoke_for(
            &broker,
            "content-writer",
            "content-writer",
            "gh.pull-request.diff",
            json!({"owner":"octo","repo":"hello","number":7}),
        )
        .await;
        assert_eq!(
            result.outcome == InvocationOutcome::Succeeded,
            allowed,
            "{organization}: {result:?}"
        );
        if allowed {
            let output: Value = serde_json::from_slice(&stdout).expect("JSON");
            assert_eq!(output["guides"], json!([{"path":"AGENTS.md","bytes":40}]));
        } else {
            assert!(stdout.is_empty());
        }
        server.finish().await.expect("HTTP script completed");
    }
}

#[path = "support/proposals.rs"]
mod proposals;

#[path = "support/labels.rs"]
mod labels;

#[tokio::test(flavor = "multi_thread")]
async fn issue_create_and_comment_each_require_their_own_permit() {
    let (agent, _) = include_str!("../examples/content-write/policies.cedar")
        .split_once("@id(\"run-file-write\")")
        .expect("agent grant");
    let create = (
        "gh.issue.create",
        json!({"owner":"octo","repo":"hello","title":"T","body":"B"}),
    );
    let comment = (
        "gh.issue.comment",
        json!({"owner":"octo","repo":"hello","number":7,"body":"B"}),
    );
    for ((allowed, input), (denied, other), path, body, reply) in [
        (
            &create,
            &comment,
            "/repos/octo/hello/issues",
            json!({"title":"T","body":"B"}),
            json!({"html_url":"https://github.com/octo/hello/issues/42"}),
        ),
        (
            &comment,
            &create,
            "/repos/octo/hello/issues/7/comments",
            json!({"body":"B"}),
            json!({"id":8,"created_at":"2026-01-01T00:00:00Z"}),
        ),
    ] {
        let server = github::GitHub::start(vec![json!({
            "request":{"method":"POST","path":path,"headers":{"accept":"application/vnd.github+json"},"body":{"json":body}},
            "response":{"status":201,"headers":{},"body":{"json":reply}}
        })]).await.unwrap();
        let policy = format!(
            r#"{agent}@id("issue-write")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"{allowed}",
       resource == Dekopon::Provider::"gh")
when {{ context.via == "content-write-gateway" && context.agent == "content-writer" }};"#
        );
        let broker = broker_with(
            &component(),
            &server.base,
            BrokerHostLimits::default(),
            (EffectKind::ExternalWrite, RiskLevel::Medium),
            [create.0, comment.0].map(|id| (id, http_constraints(&server.base, &["POST"], 1))),
            &policy,
        )
        .await;
        let (result, stdout) = invoke_for(
            &broker,
            "content-writer",
            "content-writer",
            denied,
            other.clone(),
        )
        .await;
        assert_eq!(result.outcome, InvocationOutcome::Denied, "{result:?}");
        assert!(stdout.is_empty());
        assert_eq!(server.egress(), 0);
        let (result, stdout) = invoke_for(
            &broker,
            "content-writer",
            "content-writer",
            allowed,
            input.clone(),
        )
        .await;
        assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
        if *allowed == create.0 {
            assert_eq!(stdout, b"https://github.com/octo/hello/issues/42\n");
        }
        server.finish().await.expect("one POST");
    }
}

async fn label_broker(base: &str, permitted: &str) -> Broker<InMemoryAuditLog> {
    let fences = include_str!("../examples/fences/labels-by-name.cedar");
    let (agent, _) = include_str!("../examples/content-write/policies.cedar")
        .split_once("@id(\"run-file-write\")")
        .unwrap();
    let policy = format!(
        r#"{agent}@id("label-editor")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"{permitted}",
       resource == Dekopon::Provider::"gh")
when {{ context.via == "content-write-gateway" && context.agent == "content-writer" }};
{fences}"#
    );
    broker_with(
        &component(),
        base,
        BrokerHostLimits::default(),
        (EffectKind::ExternalWrite, RiskLevel::Medium),
        [
            (labels::ADD, http_constraints(base, &["GET", "POST"], 4)),
            (
                labels::REMOVE,
                http_constraints(base, &["GET", "DELETE"], 4),
            ),
        ],
        &policy,
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_label_policy_limits_each_grant_to_its_direction_repository_and_names() {
    use labels::*;
    for (id, opposite, steps) in [
        (
            ADD,
            REMOVE,
            vec![pull(&[]), post("team:blue"), post("ready"), pull(&[])],
        ),
        (
            REMOVE,
            ADD,
            vec![
                pull(&["team:blue", "ready"]),
                delete("team:blue"),
                delete("ready"),
                pull(&["other"]),
            ],
        ),
    ] {
        let server = github::GitHub::start(steps).await.unwrap();
        let broker = label_broker(&server.base, id).await;
        let allowed = input(&["team:blue", "ready"]);
        let invoke_label =
            |id, input| invoke_for(&broker, "content-writer", "content-writer", id, input);
        let (result, stdout) = invoke_label(opposite, allowed.clone()).await;
        assert_eq!(result.outcome, InvocationOutcome::Denied, "{result:?}");
        assert!(stdout.is_empty());
        assert_eq!(server.egress(), 0);

        let mut elsewhere = allowed.clone();
        elsewhere["repo"] = json!("elsewhere");
        let (result, stdout) = invoke_label(id, elsewhere).await;
        assert_eq!(result.error.as_deref(), Some("denied"), "{result:?}");
        assert!(stdout.is_empty());
        assert_eq!(server.egress(), 0);

        let (result, stdout) = invoke_label(id, allowed).await;
        assert_eq!(result.outcome, InvocationOutcome::Succeeded, "{result:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap()["done"],
            json!(["team:blue", "ready"])
        );
        assert_eq!(server.egress(), 3);

        let (result, stdout) = invoke_label(id, input(&["other"])).await;
        assert_eq!(result.error.as_deref(), Some("denied"), "{result:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&stdout).unwrap()["refused"],
            "other"
        );
        server.finish().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_second_add_keeps_the_first_label_on_stdout_and_stops_before_the_third() {
    use labels::*;
    let server = github::GitHub::start(vec![pull(&[]), post("team:blue")])
        .await
        .unwrap();
    let broker = label_broker(&server.base, ADD).await;
    let (result, stdout) = invoke_for(
        &broker,
        "content-writer",
        "content-writer",
        ADD,
        input(&["team:blue", "other", "ready"]),
    )
    .await;
    assert_eq!(result.outcome, InvocationOutcome::Failed, "{result:?}");
    assert_eq!(result.error.as_deref(), Some("denied"), "{result:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!({
            "done":["team:blue"], "absentBefore":["team:blue"], "refused":"other"
        })
    );
    assert_eq!(server.egress(), 2);
    server.finish().await.unwrap();
}
