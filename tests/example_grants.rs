#![cfg(test)]

use dekopon_broker::{ConstraintSet, PolicyEngine, PolicyWorld};
use serde_json::{Value, json};

const SOURCE: &str = "drn:secret:prod/github/proposals";
const CAPABILITIES: [&str; 3] = [
    "gh.branch.create",
    "gh.commit.create",
    "gh.pull-request.create",
];

fn yaml(source: &str) -> Value {
    serde_yaml_ng::from_str(source).expect("valid example YAML")
}

#[test]
fn each_proposal_capability_has_one_github_app_binding_and_a_valid_cedar_policy() {
    let constraints = yaml(include_str!("../examples/proposals/constraints.yaml"));
    let map = yaml(include_str!(
        "../examples/proposals/secret-map.yaml.example"
    ));
    let sets = constraints["capabilities"]["gh"]["capabilities"]
        .as_object()
        .expect("capability map");
    assert_eq!(sets.len(), CAPABILITIES.len());
    let world = PolicyWorld::new(
        ["content-writer".parse().expect("principal")],
        CAPABILITIES.iter().map(|id| {
            (
                id.parse().expect("capability"),
                "gh".parse().expect("provider"),
            )
        }),
    )
    .expect("world")
    .with_secrets([SOURCE.parse().expect("secret")]);
    PolicyEngine::new(include_str!("../examples/proposals/policies.cedar"), &world)
        .expect("valid Cedar");

    for (id, requests) in CAPABILITIES.into_iter().zip([1, 5, 1]) {
        let mut set = sets[id].clone();
        set["provider"] = json!("gh");
        set["effect"] = json!("external-write");
        set["risk"] = json!(dekopon_core::RiskLevel::High);
        assert!(set.get("credential").is_none());
        assert!(set.get("defaultSecretUse").is_none());
        let set: ConstraintSet = serde_json::from_value(set).expect("valid broker constraints");
        let mut bindings = map["secrets"]
            .as_array()
            .expect("secret sources")
            .iter()
            .flat_map(|source| {
                source["bindings"]
                    .as_array()
                    .expect("bindings")
                    .iter()
                    .map(move |binding| (source, binding))
            })
            .filter(|(_, binding)| {
                binding["capabilities"]
                    .as_array()
                    .expect("capabilities")
                    .contains(&json!(id))
            });
        let (source, binding) = bindings.next().expect("one binding");
        assert!(
            bindings.next().is_none(),
            "{id} has more than one source binding"
        );
        assert_eq!(source["drn"], SOURCE);
        assert_eq!(source["source"]["kind"], "githubApp");
        assert_eq!(source["destinations"], json!(["api.github.com"]));
        assert_eq!(source["source"]["repositories"], json!(["example-config"]));
        assert_eq!(binding["capabilities"], json!([id]));
        assert_eq!(
            binding["allowedPaths"],
            json!([{"match":"segmentPrefix","path":"/repos/example-org/example-config"}])
        );
        let http = set.constraints.http.expect("HTTP constraint");
        assert_eq!(json!(http.allowed_methods), binding["allowedMethods"]);
        assert_eq!(http.max_requests, requests);
        assert_eq!(json!(http.max_requests), binding["maxInjections"]);
    }
}

#[test]
fn the_reviewer_fence_with_its_graphql_exception_is_valid_cedar_for_every_action_it_names() {
    let (_, fence) = include_str!("../examples/pr-summarizer-linter/README.md")
        .split_once("```cedar\n")
        .expect("reviewer fence");
    let (fence, _) = fence.split_once("```").expect("fence end");
    let actions = fence
        .split("Dekopon::Action::\"")
        .skip(1)
        .map(|rest| rest.split('"').next().expect("action"))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(actions.len(), 6);
    let world = PolicyWorld::new(
        ["maintainer".parse().expect("principal")],
        actions.iter().map(|id| {
            (
                id.parse().expect("capability"),
                "gh".parse().expect("provider"),
            )
        }),
    )
    .expect("world");
    PolicyEngine::new(fence, &world).expect("valid Cedar");
}

#[path = "support/github.rs"]
mod github;
#[path = "support/reviewer.rs"]
mod reviewer;
