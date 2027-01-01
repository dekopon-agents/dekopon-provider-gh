use std::sync::atomic::{AtomicI64, Ordering};

use dekopon_broker_host::{BrokerHostLimits, BrokerProviderRegistry};
use dekopon_gh_provider::Gh;
use dekopon_provider_sdk::provider;

const CEILING: i64 = 20_000_000;
const NOT_REPORTED: i64 = -1;
static REMAINING: AtomicI64 = AtomicI64::new(NOT_REPORTED);

struct HostReport;

impl tracing::field::Visit for HostReport {
    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        if field.name() == "fuel.remaining" {
            REMAINING.store(value, Ordering::SeqCst);
        }
    }
    fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
}

impl tracing::Subscriber for HostReport {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.is_event() && metadata.name() == "memory.store"
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        event.record(&mut HostReport);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn reading_one_command_in_the_real_component_stays_under_twenty_million_fuel() {
    let component = std::env::var_os("DEKOPON_PROVIDER_COMPONENT")
        .expect("DEKOPON_PROVIDER_COMPONENT must name the freshly built component");
    tracing::subscriber::set_global_default(HostReport).expect("only test in this binary");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let registry = runtime
        .block_on(BrokerProviderRegistry::load(
            [std::path::PathBuf::from(component)],
            BrokerHostLimits::default(),
        ))
        .expect("load real component");
    let supplied = i64::try_from(registry.host_limits().fuel).expect("host fuel limit");
    let mut over = vec![];
    for command in [
        "pr view 42 -R acme/widgets --json number",
        "pr view 42 -R acme/widgets --json number --jq .number",
        "pr view 42 -R acme/widgets --json commits -q .commits",
        "pr list -R acme/widgets --json number -q .[].number",
        "pr checks 42 -R acme/widgets --json bucket -q .[].bucket",
        "auth status --json remaining -q .remaining",
        "run view 42 -R acme/widgets --json jobs -q .jobs[].url",
        "run list -R acme/widgets --json databaseId -q .[0].databaseId",
        "workflow list -R acme/widgets --json name -q .[].name",
        "cache list -R acme/widgets --json key -q .[].key",
        "issue view 42 -R acme/widgets --json title -q .title",
        "issue list -R acme/widgets --json title -q .[].title",
        "repo view acme/widgets --json name -q .name",
        "repo list acme --json name -q .[].name",
        "repo read-file README.md -R acme/widgets --json content -q .content",
        "repo read-dir src -R acme/widgets --json name -q .[].name",
        "search prs term -R acme/widgets --json title -q .[].title",
        "search issues term -R acme/widgets --json title -q .[].title",
        "search repos term --owner acme --json name -q .[].name",
        "search code term -R acme/widgets --json path -q .[].path",
        "search commits term -R acme/widgets --json sha -q .[].sha",
        "api user --jq .login",
        "api graphql -f query={viewer{login}} -q .data.viewer.login",
        "pr checks 42 -R acme/widgets",
        "search prs term -R acme/widgets",
        "--help",
        "codespace list --web",
        "release list -R example/widget -L 11 --json tagName,publishedAt -q .[].publishedAt",
        "help repo read-file",
    ] {
        let argv: Vec<_> = command.split_whitespace().map(str::to_owned).collect();
        REMAINING.store(NOT_REPORTED, Ordering::SeqCst);
        let outcome = runtime
            .block_on(registry.run_command("gh", &argv, false))
            .expect("import-free command");
        assert_eq!(outcome, provider::command::<Gh>(&argv, false), "{command}");
        if command.contains("-q ") || command.contains("--jq ") {
            let dekopon_provider_sdk::CommandRunOutcome::Proposed { input, .. } = outcome else {
                panic!("{command}: {outcome:?}");
            };
            assert_eq!(input["_cliJq"], argv.last().expect("filter").as_str());
        }
        let remaining = REMAINING.load(Ordering::SeqCst);
        assert_ne!(remaining, NOT_REPORTED, "the host reported no fuel");
        let fuel = supplied - remaining;
        eprintln!("gh {command}: {fuel} fuel");
        if fuel >= CEILING {
            over.push((command, fuel));
        }
    }
    assert!(over.is_empty(), "at or over {CEILING}: {over:?}");
}
