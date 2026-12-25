use serde_json::{Value, json};

pub fn base_sha() -> String {
    "b".repeat(40)
}

pub fn lookup(folders: &[&str], guides: &[(&str, u64)]) -> Vec<Value> {
    if folders.is_empty() {
        return vec![];
    }
    let mut fields = String::new();
    let mut repository = serde_json::Map::new();
    for (index, folder) in folders.iter().enumerate() {
        for (name, guide) in ["AGENTS.md", "CLAUDE.md", "REVIEW.md"].iter().enumerate() {
            let path = if folder.is_empty() {
                (*guide).to_owned()
            } else {
                format!("{folder}/{guide}")
            };
            fields.push_str(&format!(
                " g{index}_{name}:object(expression:{}){{...Size}}",
                json!(format!("{}:{path}", base_sha()))
            ));
            repository.insert(
                format!("g{index}_{name}"),
                guides
                    .iter()
                    .find(|(guide, _)| *guide == path)
                    .map_or(Value::Null, |(_, bytes)| json!({"byteSize":bytes})),
            );
        }
    }
    let accept = json!({"accept":"application/vnd.github+json"});
    vec![
        json!({
            "request":{"method":"GET","path":"/repos/octo/hello/pulls/7","query":null,"headers":accept,"body":null},
            "response":{"status":200,"headers":{},"body":{"json":{"number":7,"base":{"ref":"main","sha":base_sha()},"head":{"sha":"a".repeat(40)}}}},
        }),
        json!({
            "request":{"method":"POST","path":"/graphql","query":null,"headers":accept,"body":{"json":{
                "query":format!("query Guides($owner:String!,$name:String!){{repository(owner:$owner,name:$name){{{fields}}}}} fragment Size on Blob{{byteSize}}"),
                "variables":{"owner":"octo","name":"hello"},
            }}},
            "response":{"status":200,"headers":{},"body":{"json":{"data":{"repository":repository}}}},
        }),
    ]
}
