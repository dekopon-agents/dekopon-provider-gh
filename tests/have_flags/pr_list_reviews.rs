use super::{exchange, invoke, registry};
use dekopon_provider_sdk::CommandRunOutcome;
use serde_json::{Value, json};

const DOCUMENT: &str = include_str!("../../src/pr_list_reviews.graphql");

fn pull(number: u32, login: &str) -> Value {
    json!({"id":number,"node_id":format!("PR_{number}"),"number":number,"title":"Fix",
        "state":"open","user":{"login":login},"head":{"ref":"topic","sha":"a".repeat(40)},
        "base":{"ref":"main","sha":"b".repeat(40)},"created_at":"2026-01-01T00:00:00Z",
        "updated_at":"2026-01-02T00:00:00Z"})
}

fn graph_pr(number: u32) -> Value {
    json!({"id":format!("PR_{number}"),"number":number,"headRefOid":"a".repeat(40)})
}

fn variables(numbers: &[u32], requests: bool, reviews: bool, decision: bool) -> Value {
    let mut vars = json!({"owner":"octo","repo":"hello","decision":decision});
    for i in 0..8 {
        let active = i < numbers.len();
        vars[format!("n{i}")] = json!(numbers.get(i).copied().unwrap_or(1));
        vars[format!("use{i}")] = json!(active);
        vars[format!("requests{i}")] = json!(active && requests);
        vars[format!("reviews{i}")] = json!(active && reviews);
    }
    vars
}

fn graphql(variables: Value, repository: Value) -> Value {
    exchange(
        "/graphql",
        "POST",
        json!({"query":DOCUMENT,"variables":variables}),
        json!({"data":{"repository":repository}}),
    )
}

fn page(nodes: Value, total: usize, next: Option<&str>) -> Value {
    json!({"nodes":nodes,"totalCount":total,"pageInfo":{"hasNextPage":next.is_some(),"endCursor":next}})
}

fn review(id: &str, kind: &str, state: &str, submitted: Option<&str>) -> Value {
    json!({"id":id,"author":{"login":"reviewer","__typename":kind},"authorAssociation":"MEMBER",
        "body":"","state":state,"submittedAt":submitted,"commit":{"oid":"a".repeat(40)},"reactionGroups":[]})
}

async fn run_list(args: &[&str], steps: Vec<Value>) -> (u8, String, Vec<u8>) {
    let argv = ["pr", "list", "-R", "octo/hello"]
        .into_iter()
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let CommandRunOutcome::Proposed {
        capability, input, ..
    } = registry()
        .await
        .run_command("gh", &argv, false)
        .await
        .expect("pr list command")
    else {
        panic!("pr list should propose")
    };
    assert_eq!(capability.as_str(), "gh.pull-request.list");
    invoke(capability.as_str(), input, steps).await
}

#[tokio::test(flavor = "multi_thread")]
async fn equal_review_counts_and_decisions_distinguish_outstanding_requests_across_list_pages() {
    let mut draft = pull(7, "dev");
    draft["draft"] = json!(true);
    let mut first = exchange(
        "/repos/octo/hello/pulls?state=open&page=1&per_page=100",
        "GET",
        Value::Null,
        json!([pull(1, "other"), draft]),
    );
    first["response"]["headers"]["link"] =
        json!("<https://api.github.com/repos/octo/hello/pulls?page=2>; rel=\"next\"");
    let second = exchange(
        "/repos/octo/hello/pulls?state=open&page=2&per_page=100",
        "GET",
        Value::Null,
        json!([pull(8, "dev"), pull(9, "dev")]),
    );
    let mut a = graph_pr(7);
    let mut b = graph_pr(8);
    for pr in [&mut a, &mut b] {
        pr["reviewDecision"] = json!("REVIEW_REQUIRED");
    }
    a["reviewRequests"] = page(
        json!([
        {"id":"rq1","requestedReviewer":{"__typename":"User","login":"dev"}}]),
        2,
        Some("requests-cursor"),
    );
    let mut next_requests = graph_pr(7);
    next_requests["reviewRequests"] = page(
        json!([
        {"id":"rq2","requestedReviewer":{"__typename":"Team","name":"Core","slug":"core","organization":{"login":"octo"}}}]),
        2,
        None,
    );
    b["reviewRequests"] = page(json!([]), 0, None);
    let time = Some("2026-01-01T00:00:00Z");
    a["reviews"] = page(
        json!([
            review("ra", "Bot", "COMMENTED", time),
            review("rb", "User", "PENDING", None)
        ]),
        2,
        None,
    );
    b["reviews"] = page(
        json!([review("rc", "Bot", "COMMENTED", time)]),
        2,
        Some("review-cursor"),
    );
    let mut more = variables(&[7, 8], false, false, false);
    more["requests0"] = json!(true);
    more["q0"] = json!("requests-cursor");
    more["reviews1"] = json!(true);
    more["r1"] = json!("review-cursor");
    let mut next = graph_pr(8);
    next["reviews"] = page(json!([review("rd", "User", "COMMENTED", time)]), 2, None);
    let (status, stderr, stdout) = run_list(
        &[
            "--author",
            "dev",
            "--limit",
            "2",
            "--json",
            "number,isDraft,reviewRequests,reviews,reviewDecision",
        ],
        vec![
            first,
            second,
            graphql(
                variables(&[7, 8], true, true, true),
                json!({"pr0":a,"pr1":b}),
            ),
            graphql(more, json!({"pr0":next_requests, "pr1":next})),
        ],
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
    let rows: Vec<Value> = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["isDraft"], true);
    assert_eq!(rows[1]["isDraft"], false);
    for (row, number) in rows.iter().zip([7, 8]) {
        assert_eq!(row["number"], number);
        assert_eq!(row["reviewDecision"], "REVIEW_REQUIRED");
        assert_eq!(row["reviews"].as_array().unwrap().len(), 2);
    }
    assert_eq!(
        rows[0]["reviewRequests"],
        json!([
        {"__typename":"User","login":"dev"},{"__typename":"Team","name":"Core","slug":"octo/core"}])
    );
    assert_eq!(rows[1]["reviewRequests"], json!([]));
    let submitted_by_user = |row: &Value| {
        row["reviews"].as_array().unwrap().iter().any(|r| {
            r["author"]["__typename"] == "User"
                && r["state"] != "PENDING"
                && r["submittedAt"].is_string()
        })
    };
    assert!(!submitted_by_user(&rows[0]));
    assert!(submitted_by_user(&rows[1]));
}

#[tokio::test(flavor = "multi_thread")]
async fn search_preserves_order_and_batches_decisions_without_fetching_review_connections() {
    let numbers = [9, 8, 7, 6, 5, 4, 3, 2, 1];
    let items = numbers.map(|n| {
        let mut item = pull(n, "dev");
        item["pull_request"] = json!({"merged_at":null});
        item
    });
    let search = exchange(
        "/search/issues?q=fix%20repo%3Aocto%2Fhello%20is%3Apr%20is%3Aopen&page=1&per_page=9",
        "GET",
        Value::Null,
        json!({"incomplete_results":false,"items":items}),
    );
    let mut steps = vec![search];
    for batch in numbers.chunks(8) {
        let mut repository = json!({});
        for (i, n) in batch.iter().enumerate() {
            let mut pr = graph_pr(*n);
            pr["reviewDecision"] = Value::Null;
            repository[format!("pr{i}")] = pr;
        }
        steps.push(graphql(variables(batch, false, false, true), repository));
    }
    let (status, stderr, stdout) = run_list(
        &[
            "--search",
            "fix",
            "-L",
            "9",
            "--json",
            "number,reviewDecision",
        ],
        steps,
    )
    .await;
    assert_eq!(status, 0, "{stderr}");
    assert_eq!(
        serde_json::from_slice::<Value>(&stdout).unwrap(),
        json!(numbers.map(|n| json!({"number":n,"reviewDecision":""})))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn denied_partial_and_inconsistent_responses_never_print_a_partial_queue() {
    let list = exchange(
        "/repos/octo/hello/pulls?state=open&page=1&per_page=1",
        "GET",
        Value::Null,
        json!([pull(7, "dev")]),
    );
    let mut pr = graph_pr(7);
    pr["reviews"] = page(json!([]), 0, None);
    let graph = graphql(variables(&[7], false, true, false), json!({"pr0":pr}));
    for (case, expected) in [
        ("denied", "not permitted"),
        ("partial", "denied access"),
        ("count", "incomplete"),
        ("head", "head changed"),
    ] {
        let mut reply = graph.clone();
        match case {
            "denied" => reply["response"]["status"] = json!(403),
            "partial" => {
                reply["response"]["body"]["json"]["errors"] = json!([{"type":"FORBIDDEN"}])
            }
            "count" => {
                reply["response"]["body"]["json"]["data"]["repository"]["pr0"]["reviews"]["totalCount"] =
                    json!(1)
            }
            "head" => {
                reply["response"]["body"]["json"]["data"]["repository"]["pr0"]["headRefOid"] =
                    json!("c".repeat(40))
            }
            _ => unreachable!(),
        }
        let (status, stderr, stdout) =
            run_list(&["-L", "1", "--json", "reviews"], vec![list.clone(), reply]).await;
        assert_ne!(status, 0, "{case}");
        assert!(stderr.contains(expected), "{case}: {stderr}");
        assert!(stdout.is_empty(), "{case}");
    }
}
