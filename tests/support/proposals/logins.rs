use super::{
    BRANCH, COMMIT, HEAD, PULL, PULL_ARGS, REPO, SHA, branch_step, commit_args, commit_steps,
    component, exchange, files, github, pull_step,
};
use dekopon_broker_proposals::{Attestation, CredentialRole};
use dekopon_broker_protocol_proposals::{
    Arg, BrokerClient, InvokeAssets, RunOutcome, RunRequest, Streams,
};
use dekopon_brokerd_proposals::{self as brokerd, BrokerdError, ConfigError, StartupWarning};
use dekopon_capability_proposals::{InvocationOutcome, InvocationResult};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    os::unix::net::UnixStream,
    path::Path,
    time::Duration,
};

const BROKER: &str = include_str!("../../../examples/proposals/broker.yaml");
const CONSTRAINTS: &str = include_str!("../../../examples/proposals/constraints.yaml");
const POLICY: &str = include_str!("../../../examples/proposals/policies.cedar");
const MAP: &str = include_str!("../../../examples/proposals/secret-map.yaml.example");
const WRITER: &str = "drn:secret:prod/github/proposals";
const READER: &str = "drn:secret:prod/github/reader";
const READ: &[&str] = &["api", "repos/example-org/example-config/branches/main"];
const CREATE: &[&str] = &["repo", "create-branch", HEAD, "-R", REPO, "--from", SHA];
const SUBJECT: &str = "drn:slack:user:t0123abc:ucontentwriter";

const WRITER_VALUE: &str = "synthetic-proposal-writer";
const READER_VALUE: &str = "synthetic-branch-reader";

#[derive(Clone, Copy)]
enum Defaults {
    WriterOnly,
    Both,
    ReaderOnly,
}

fn readme() -> &'static str {
    include_str!("../../../README.md")
        .split_once("## Proposing changes by pull request")
        .unwrap()
        .1
}

fn write(path: &Path, contents: &str) {
    fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .create(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
}

fn assemble() -> tempfile::TempDir {
    brokerd::enable_test_component_memoization();
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let config = dir.path().join("config");
    fs::DirBuilder::new().mode(0o700).create(&config).unwrap();
    write(&config.join("broker.yaml"), BROKER);
    write(&config.join("constraints.yaml"), CONSTRAINTS);
    write(&config.join("policies.cedar"), POLICY);
    write(&dir.path().join("secret-map.yaml"), MAP);
    let wasm = dir.path().join("gh-provider.wasm");
    fs::copy(component(), &wasm).unwrap();
    fs::set_permissions(wasm, fs::Permissions::from_mode(0o600)).unwrap();
    dir
}

#[tokio::test(flavor = "multi_thread")]
async fn check_accepts_the_disabled_example_and_names_each_retired_default() {
    let dir = assemble();
    let config = dir.path().join("config");
    let report = brokerd::check(&config, None, None).await;
    assert!(report.problems.is_empty(), "{report:#?}");
    assert!(
        matches!(
            report.warnings.as_slice(),
            [StartupWarning::IdentitiesRequired]
        ),
        "{report:#?}"
    );
    let access = report.credential_access.unwrap();
    let [writer] = access.credentials.as_slice() else {
        panic!("{access:?}")
    };
    assert_eq!(writer.secret.as_str(), WRITER);
    let [listing] = writer.agents.as_slice() else {
        panic!("{writer:?}")
    };
    assert_eq!(listing.agent.as_str(), "content-writer");
    assert_eq!(listing.provider.as_str(), "gh");
    assert_eq!(listing.role, CredentialRole::Default);
    assert_eq!(
        writer
            .capabilities
            .iter()
            .map(|row| row.capability.as_str())
            .collect::<Vec<_>>(),
        [BRANCH, COMMIT, PULL]
    );

    for id in [BRANCH, COMMIT, PULL] {
        let mut constraints: Value = serde_yaml_ng::from_str(CONSTRAINTS).unwrap();
        constraints["capabilities"]["gh"]["capabilities"][id]["defaultSecretUse"] =
            json!({"drn":WRITER,"sink":"httpBearer"});
        write(&config.join("constraints.yaml"), &constraints.to_string());
        let report = brokerd::check(&config, None, None).await;
        let [BrokerdError::Config(ConfigError::RetiredKeys { keys })] = report.problems.as_slice()
        else {
            panic!("{report:#?}")
        };
        assert_eq!(keys.len(), 1);
        assert_eq!(
            keys[0].key,
            format!("capabilities.gh.capabilities.{id}.defaultSecretUse")
        );
    }
}

fn loopback(dir: &Path, base: &str, defaults: Defaults) {
    let config = dir.join("config");
    let authority = base
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/gh")
        .unwrap();
    let mut broker: Value = serde_yaml_ng::from_str(BROKER).unwrap();
    broker["identities"] =
        json!([{"uid":brokerd::current_uid(),"principal":"content-write-gateway","attestor":{}}]);
    broker["principals"]["content-writer"]["subjects"] = json!([SUBJECT]);
    broker["http"]["plaintextHosts"] = json!(["127.0.0.1"]);
    broker["providerSettings"]["gh"]["baseUrl"] = json!(base);
    let mut constraints: Value =
        serde_yaml_ng::from_str(&CONSTRAINTS.replace("api.github.com", authority)).unwrap();
    let sets = &mut constraints["capabilities"]["gh"]["capabilities"];
    for set in sets.as_object_mut().unwrap().values_mut() {
        set["constraints"]["http"]["allowPlaintextLoopback"] = json!(true);
    }
    let mut policy = POLICY
        .replace("api.github.com", "127.0.0.1")
        .replace("/repos/", "/gh/repos/");
    let mut map: Value = serde_yaml_ng::from_str(
        &MAP.replace("api.github.com", authority)
            .replace("/repos/", "/gh/repos/"),
    )
    .unwrap();
    write(&dir.join("writer"), WRITER_VALUE);
    map["secrets"][0]["source"] = json!({"kind":"secureFile","path":dir.join("writer")});
    if matches!(defaults, Defaults::Both | Defaults::ReaderOnly) {
        let (_, yaml) = readme().split_once("```yaml\n").unwrap();
        let (snippet, _) = yaml.split_once("```").unwrap();
        let mut both: Value = serde_yaml_ng::from_str(snippet).unwrap();
        broker["agents"] = both["agents"].take();
        let list = &mut broker["agents"]["content-writer"]["credentials"]["gh"]["default"];
        assert_eq!(*list, json!([READER, WRITER]));
        if matches!(defaults, Defaults::ReaderOnly) {
            *list = json!([READER]);
        }
        let mut read = sets[BRANCH].clone();
        read["constraints"]["http"]["allowedMethods"] = json!(["GET"]);
        sets["gh.branch.read"] = read;
        write(&dir.join("reader"), READER_VALUE);
        map["secrets"].as_array_mut().unwrap().push(json!({
            "drn": READER, "destinations": [authority],
            "source": {"kind":"secureFile","path":dir.join("reader")},
            "bindings": [{
                "id":"branch-reader","capabilities":["gh.branch.read"],"sink":"httpBearer",
                "allowedHosts":[authority],"allowedMethods":["GET"],"maxInjections":1,
                "allowedPaths":[{"match":"segmentPrefix","path":format!("/gh/repos/{REPO}/branches")}]
            }]
        }));
        policy.push_str(&format!(
            r#"
@id("branch-read")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"gh.branch.read", resource == Dekopon::Provider::"gh");
@id("read-source")
permit(principal == Dekopon::Principal::"content-writer",
       action == Dekopon::Action::"secret.use", resource == Dekopon::Secret::"{READER}")
when {{ context.capability == "gh.branch.read" }};"#
        ));
    }
    write(&config.join("broker.yaml"), &broker.to_string());
    write(&config.join("constraints.yaml"), &constraints.to_string());
    write(&config.join("policies.cedar"), &policy);
    write(&dir.join("secret-map.yaml"), &map.to_string());
}

async fn exercise(
    defaults: Defaults,
    steps: Vec<Value>,
    test: impl AsyncFnOnce(&BrokerClient, &github::GitHub),
) {
    let server = github::GitHub::start(steps).await.unwrap();
    let dir = assemble();
    loopback(dir.path(), &server.base, defaults);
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
        test(&client, &server).await;
        stop.send(()).unwrap();
        Ok(())
    };
    tokio::try_join!(serve, calls).unwrap();
    server.finish().await.unwrap();
}

async fn command(client: &BrokerClient, args: &[&str]) -> InvocationResult {
    let stdin = args.starts_with(&["repo", "commit"]).then(|| {
        let (mut send, read) = UnixStream::pair().unwrap();
        send.write_all(&files(json!([{"path":"theme","content":"dark"}])))
            .unwrap();
        read.into()
    });
    let (writer, _reader) = UnixStream::pair().unwrap();
    let assets = InvokeAssets {
        streams: Some(Streams {
            stdin,
            stdout: writer.into(),
        }),
        ..Default::default()
    };
    let request = RunRequest {
        invocation: "proposal-test".parse().unwrap(),
        trace_parent: "00-0000000000000000000000000000f1c7-00000000000000f1-00"
            .parse()
            .unwrap(),
        word: "gh".into(),
        argv: args
            .iter()
            .map(|word| Arg::Text(word.to_string()))
            .collect(),
    };
    let claim = Attestation::for_subject(
        serde_json::from_value(json!([SUBJECT])).unwrap(),
        "content-writer".parse().unwrap(),
    );
    let response = client
        .run(Some(claim), request, assets, async |_| {
            panic!("unexpected upcall")
        })
        .await
        .unwrap();
    let RunOutcome::Invoked {
        result, secret_use, ..
    } = response.outcome
    else {
        panic!("{:?}", response.outcome)
    };
    assert_eq!(secret_use.is_some(), args.starts_with(&["--secret"]));
    result
}

fn commit(branch: &str) -> Vec<Value> {
    commit_steps(
        branch,
        json!([{"path":"theme","type":"blob","mode":"100644","content":"dark"}]),
    )
}

fn as_writer(mut steps: Vec<Value>) -> Vec<Value> {
    for step in &mut steps {
        step["request"]["brokerAuthorization"] = json!(format!("Bearer {WRITER_VALUE}"));
    }
    steps
}

#[tokio::test(flavor = "multi_thread")]
async fn the_three_writes_use_the_writer_and_an_existing_read_keeps_its_reader() {
    let line = readme()
        .lines()
        .find(|line| line.starts_with("gh pr create "))
        .unwrap();
    let draft = shlex::split(line.strip_prefix("gh ").unwrap()).unwrap();
    let draft: Vec<_> = draft.iter().map(String::as_str).collect();
    let commit_args = commit_args(HEAD);
    for defaults in [Defaults::WriterOnly, Defaults::Both] {
        let mut calls = vec![(CREATE, 1), (&commit_args[..], 5), (&draft[..], 1)];
        let mut steps = vec![branch_step()];
        steps.extend(commit(HEAD));
        steps.push(pull_step("Use dark mode", true));
        let mut steps = as_writer(steps);
        if matches!(defaults, Defaults::Both) {
            let mut read = exchange(
                "GET",
                "branches/main",
                Value::Null,
                200,
                json!({"name":"main","commit":{"sha":SHA},"protected":true}),
            );
            read["request"]["brokerAuthorization"] = json!(format!("Bearer {READER_VALUE}"));
            steps.insert(0, read);
            calls.insert(0, (READ, 1));
        }
        exercise(defaults, steps, async |client, server| {
            for (args, cost) in calls {
                let before = server.egress();
                let result = command(client, args).await;
                assert_eq!(
                    result.outcome,
                    InvocationOutcome::Succeeded,
                    "{args:?}: {result:?}"
                );
                assert_eq!(server.egress(), before + cost);
            }
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn naming_a_login_requires_both_a_command_binding_and_an_agent_listing() {
    for (defaults, login, args) in [
        (Defaults::Both, READER, CREATE),
        (Defaults::Both, WRITER, READ),
        (Defaults::ReaderOnly, WRITER, CREATE),
    ] {
        exercise(defaults, vec![], async |client, server| {
            let result = command(client, &[&["--secret", login], args].concat()).await;
            assert_eq!(result.outcome, InvocationOutcome::Denied, "{result:?}");
            assert_eq!(result.error.as_deref(), Some("secret-denied"), "{result:?}");
            assert_eq!(server.egress(), 0);
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_full_policy_fences_the_repository_head_and_base_and_stops_before_patching_main() {
    let mut steps = commit("main");
    steps.pop();
    exercise(
        Defaults::WriterOnly,
        as_writer(steps),
        async |client, server| {
            for (args, from, to) in [
                (CREATE, REPO, "example-org/other"),
                (PULL_ARGS, REPO, "example-org/other"),
                (CREATE, HEAD, "other"),
                (PULL_ARGS, HEAD, "other"),
                (PULL_ARGS, "main", "other"),
            ] {
                let args = args
                    .iter()
                    .map(|&word| if word == from { to } else { word })
                    .collect::<Vec<_>>();
                let result = command(client, &args).await;
                assert_eq!(
                    result.error.as_deref(),
                    Some("denied"),
                    "{args:?}: {result:?}"
                );
                assert_eq!(server.egress(), 0);
            }
            let result = command(client, &commit_args("main")).await;
            assert_eq!(result.error.as_deref(), Some("denied"), "{result:?}");
            assert_eq!(server.egress(), 4);
        },
    )
    .await;
}
