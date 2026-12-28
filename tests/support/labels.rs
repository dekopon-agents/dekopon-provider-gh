use serde_json::{Value, json};

pub const ADD: &str = "gh.pull-request.label-add";
pub const REMOVE: &str = "gh.pull-request.label-remove";

pub fn input(names: &[&str]) -> Value {
    json!({"owner":"octo","repo":"hello","number":7,"labels":names})
}

fn step(method: &str, path: &str, reply: Value) -> Value {
    json!({
        "request":{"method":method, "path":path, "headers":{"accept":"application/vnd.github+json"}},
        "response":{"status":200, "headers":{}, "body":{"json":reply}}
    })
}

pub fn pull(names: &[&str]) -> Value {
    step(
        "GET",
        "/repos/octo/hello/pulls/7",
        json!({
            "number":7,"title":"Change","state":"open",
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z",
            "head":{"ref":"topic","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)},
            "labels":names.iter().map(|name| json!({"name":name})).collect::<Vec<_>>(),
        }),
    )
}

pub fn post(name: &str) -> Value {
    let mut add = step("POST", "/repos/octo/hello/issues/7/labels", json!([]));
    add["request"]["body"] = json!({"json":{"labels":[name]}});
    add
}

pub fn delete(segment: &str) -> Value {
    step(
        "DELETE",
        &format!("/repos/octo/hello/issues/7/labels/{segment}"),
        json!([]),
    )
}
