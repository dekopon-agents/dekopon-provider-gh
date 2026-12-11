use std::collections::HashSet;

use crate::{HttpError, ProviderError, Request, Response, graphql, invalid_response, is_sha};
use dekopon_provider_sdk::provider::endpoint::Base;
use serde_json::{Value, json};

const QUERY: &str = include_str!("pr_list_reviews.graphql");
const BATCH: usize = 8;
const MAX_QUERY_PAGES: usize = 32;

pub(super) fn identify(
    mut row: Value,
    raw: &Value,
    selection: &str,
) -> Result<Value, ProviderError> {
    if selection
        .split(',')
        .any(|f| matches!(f, "reviewRequests" | "reviews" | "reviewDecision"))
    {
        row["_triageId"] = json!(
            raw["node_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(invalid_response)?
        );
    }
    Ok(row)
}

struct Connection {
    more: bool,
    cursor: Option<String>,
    node_ids: HashSet<String>,
    total: Option<usize>,
}

impl Connection {
    fn new(selected: bool) -> Self {
        Self {
            more: selected,
            cursor: None,
            node_ids: HashSet::new(),
            total: None,
        }
    }

    fn append(
        &mut self,
        field: &str,
        response: &Value,
        row: &mut Value,
    ) -> Result<(), ProviderError> {
        if !self.more {
            return Ok(());
        }
        let nodes = response["nodes"].as_array().ok_or_else(invalid_response)?;
        if nodes.len() > 25 {
            return Err(invalid_response());
        }
        let total = response["totalCount"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(invalid_response)?;
        if *self.total.get_or_insert(total) != total {
            return Err(incomplete_connection());
        }
        for node in nodes {
            let id = node["id"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(invalid_response)?;
            if !self.node_ids.insert(id.to_owned()) {
                return Err(incomplete_connection());
            }
            if field == "reviews" {
                let author = node.get("author").ok_or_else(invalid_response)?;
                if node["state"].as_str().is_none()
                    || !node
                        .get("submittedAt")
                        .is_some_and(|v| v.is_string() || v.is_null())
                    || (!author.is_null()
                        && (author["login"].as_str().is_none()
                            || author["__typename"].as_str().is_none()))
                {
                    return Err(invalid_response());
                }
            } else {
                let reviewer = &node["requestedReviewer"];
                match reviewer["__typename"].as_str() {
                    Some("User") if reviewer["login"].is_string() => {}
                    Some("Team")
                        if reviewer["name"].is_string()
                            && reviewer["slug"].is_string()
                            && reviewer["organization"]["login"].is_string() => {}
                    Some("Bot" | "Mannequin") => {}
                    _ => return Err(invalid_response()),
                }
            }
        }
        let mut page = crate::pr_view::export(field, response)?;
        let values = page.as_array_mut().ok_or_else(invalid_response)?;
        if field == "reviews" {
            for (review, node) in values.iter_mut().zip(nodes) {
                review["author"] = node["author"].clone();
            }
        }
        row[field]
            .as_array_mut()
            .ok_or_else(invalid_response)?
            .append(values);
        let info = &response["pageInfo"];
        self.more = info["hasNextPage"].as_bool().ok_or_else(invalid_response)?;
        let count = self.node_ids.len();
        if count > total || self.more != (count < total) {
            return Err(incomplete_connection());
        }
        if self.more {
            let cursor = info["endCursor"]
                .as_str()
                .filter(|v| !v.is_empty() && v.len() <= 2048)
                .ok_or_else(invalid_response)?;
            if nodes.is_empty() || self.cursor.as_deref() == Some(cursor) {
                return Err(invalid_response());
            }
            self.cursor = Some(cursor.to_owned());
        }
        Ok(())
    }
}

fn incomplete_connection() -> ProviderError {
    ProviderError::new(
        "incomplete-results",
        "GitHub review connection changed or was incomplete",
    )
}

struct Slot {
    id: Value,
    head: Option<String>,
    requests: Connection,
    reviews: Connection,
}

pub(super) fn enrich(
    rows: &mut [Value],
    fields: &str,
    owner: &str,
    repo: &str,
    base: &Base,
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
) -> Result<(), ProviderError> {
    let selects = |field| fields.split(',').any(|f| f == field);
    let requests = selects("reviewRequests");
    let reviews = selects("reviews");
    let decision = selects("reviewDecision");
    if !(requests || reviews || decision) {
        return Ok(());
    }
    let mut pages = 0;
    for batch in rows.chunks_mut(BATCH) {
        let mut slots = Vec::with_capacity(batch.len());
        for row in batch.iter_mut() {
            let id = row
                .as_object_mut()
                .and_then(|r| r.remove("_triageId"))
                .ok_or_else(invalid_response)?;
            if requests {
                row["reviewRequests"] = json!([]);
            }
            if reviews {
                row["reviews"] = json!([]);
            }
            slots.push(Slot {
                id,
                head: row["headRefOid"].as_str().map(str::to_owned),
                requests: Connection::new(requests),
                reviews: Connection::new(reviews),
            });
        }
        let mut first = true;
        loop {
            if pages == MAX_QUERY_PAGES {
                return Err(ProviderError::new(
                    "request-ceiling",
                    "PR review triage exceeded its GraphQL page budget",
                ));
            }
            pages += 1;
            let mut vars = json!({"owner":owner, "repo":repo, "decision":decision && first});
            for i in 0..BATCH {
                let slot = slots.get(i);
                let fetch_requests = slot.is_some_and(|s| s.requests.more);
                let fetch_reviews = slot.is_some_and(|s| s.reviews.more);
                vars[format!("use{i}")] =
                    json!(slot.is_some() && (first || fetch_requests || fetch_reviews));
                vars[format!("n{i}")] = batch
                    .get(i)
                    .map_or_else(|| json!(1), |r| r["number"].clone());
                vars[format!("requests{i}")] = json!(fetch_requests);
                vars[format!("reviews{i}")] = json!(fetch_reviews);
                if let Some(s) = slot {
                    for (key, conn) in [("q", &s.requests), ("r", &s.reviews)] {
                        if conn.more
                            && let Some(cursor) = &conn.cursor
                        {
                            vars[format!("{key}{i}")] = json!(cursor);
                        }
                    }
                }
            }
            let result = graphql::request(QUERY, &vars, base, send)?;
            if result.errors.iter().any(|e| {
                matches!(
                    e["type"].as_str(),
                    Some("FORBIDDEN" | "INSUFFICIENT_SCOPES")
                )
            }) {
                return Err(ProviderError::new(
                    "forbidden",
                    "GitHub denied access to PR review data",
                ));
            }
            let data = result.complete()?;
            for (i, (slot, row)) in slots.iter_mut().zip(batch.iter_mut()).enumerate() {
                if !first && !slot.requests.more && !slot.reviews.more {
                    continue;
                }
                let pr = &data["repository"][format!("pr{i}")];
                let head = pr["headRefOid"]
                    .as_str()
                    .filter(|h| is_sha(h))
                    .ok_or_else(invalid_response)?;
                if pr["id"] != slot.id
                    || pr["number"] != row["number"]
                    || slot.head.as_deref().is_some_and(|h| h != head)
                {
                    return Err(ProviderError::new(
                        "incomplete-results",
                        "PR identity or head changed during review triage",
                    ));
                }
                slot.head.get_or_insert_with(|| head.to_owned());
                if first && decision {
                    row["reviewDecision"] = match pr.get("reviewDecision") {
                        Some(Value::Null) => json!(""),
                        Some(v) if v.is_string() => v.clone(),
                        _ => return Err(invalid_response()),
                    };
                }
                slot.requests
                    .append("reviewRequests", &pr["reviewRequests"], row)?;
                slot.reviews.append("reviews", &pr["reviews"], row)?;
            }
            if !slots.iter().any(|s| s.requests.more || s.reviews.more) {
                break;
            }
            first = false;
        }
    }
    Ok(())
}
