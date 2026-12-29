#![cfg(test)]

#[path = "support/component.rs"]
mod component_harness;
use component_harness::invoke_with_stdin;
use serde_json::{Value, json};

fn exchange(path: &str, query: Option<&str>, status: u16, body: Value) -> Value {
    json!({
        "request": {"method": "GET", "path": path, "query": query, "headers": {"accept": "application/vnd.github+json"}, "body": null},
        "response": {"status": status, "headers": {}, "body": {"json": body}},
    })
}

fn read(path: &str) -> Value {
    json!({"owner": "octo", "repo": "hello", "path": path, "ref": "feature/x"})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_content_404_asks_github_for_the_repository_once_and_says_which_is_missing() {
    let content = |path: &str| {
        exchange(
            &format!("/repos/octo/hello/contents/{path}"),
            Some("ref=feature%2Fx"),
            404,
            json!({"message": "Not Found"}),
        )
    };
    let (status, stderr, stdout) = invoke_with_stdin(
        "gh.content.read",
        read("src/gone.rs"),
        vec![
            content("src/gone.rs"),
            exchange(
                "/repos/octo/hello",
                None,
                200,
                json!({"name": "hello", "private": true, "default_branch": "main"}),
            ),
        ],
        None,
    )
    .await;
    assert_eq!(status, 3);
    assert_eq!(
        stderr,
        "HTTP 404: octo/hello is visible to this credential, but path src/gone.rs is not at ref feature/x (default branch main): check the path and the ref\n"
    );
    assert!(stdout.is_empty());

    let (status, stderr, stdout) = invoke_with_stdin(
        "gh.content.read",
        read("src/gone.rs"),
        vec![
            content("src/gone.rs"),
            exchange(
                "/repos/octo/hello",
                None,
                404,
                json!({"message": "Not Found"}),
            ),
        ],
        None,
    )
    .await;
    assert_eq!(status, 3);
    assert_eq!(
        stderr,
        "HTTP 404: this credential does not see repository octo/hello: check the owner and name, and the credential's repository access\n"
    );
    assert!(stdout.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_content_reply_missing_a_field_names_the_endpoint_and_the_field_after_one_request() {
    let (status, stderr, stdout) = invoke_with_stdin(
        "gh.content.read",
        read("src/lib.rs"),
        vec![exchange(
            "/repos/octo/hello/contents/src/lib.rs",
            Some("ref=feature%2Fx"),
            200,
            json!({"type": "file", "path": "src/lib.rs", "size": 1, "encoding": "base64", "content": "eA=="}),
        )],
        None,
    )
    .await;
    assert_eq!(status, 3);
    assert_eq!(
        stderr,
        "endpoint GET /repos/octo/hello/contents/src/lib.rs?ref=feature%2Fx returned an invalid resource: field sha is missing\n"
    );
    assert!(stdout.is_empty());
}
