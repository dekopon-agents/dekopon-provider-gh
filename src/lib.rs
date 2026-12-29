//! A "fake `gh`": narrow GitHub operations as separately named Dekopon capabilities.
//!
//! The origin is `api.github.com` unless the owner sets `providerSettings.gh.baseUrl`;
//! no model input names it. There is deliberately no generic
//! `gh.api.*` passthrough: broker HTTP constraints bind host and method but not
//! path, so path discipline is exactly what this guest exists to provide. A grant of
//! `gh.pull-request.read` is authority to read pull requests, not authority over everything the
//! broker credential can reach.
//!
//! Review events are separate capabilities (`gh.pull-request.approve`, `.comment`,
//! `.request-changes`) rather than one capability with an `event` argument, so policy can grant
//! approval authority independently of the other two. The review capabilities pre-read their pull
//! request and pin the observed head SHA into the write, refusing closed, merged, and
//! (for approval) draft pull requests, and refusing when the caller's `expectedHeadSha` no longer
//! matches — a retry against the same head converges instead of blessing new commits.
//!
//! This guest never sets `authorization`; the host rejects the header from guests by construction,
//! and broker-owned credential injection is the only path a credential takes — added inside the
//! native HTTP engine, for destinations inside the binding, where no guest can observe it.
//! Transport failures are worded from the host's closed error code, never from its message, so host
//! detail never reaches a model.
//!
//! Unlike the workspace crates, this guest cannot `#![forbid(unsafe_code)]`: the generated
//! component bindings contain `unsafe` by construction. No hand-written code here is unsafe.

use crate::error::ProviderError;
use crate::report::{More, Pages, Report, RepositoryList, RepositoryOutput};
use dekopon_provider_sdk::CapabilityId;
use dekopon_provider_sdk::provider::endpoint::Base;
use dekopon_provider_sdk::provider::{Header, HttpError, HttpErrorCode, Request, Response, method};
use dekopon_provider_sdk::provider::{Proposal, Provider, Usage};
use dekopon_provider_sdk::{EffectKind, ProviderCapability, RiskLevel};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::BTreeMap;

mod action_writes;
mod actions;
mod actions_cli;
mod auth;
mod caches;
pub mod commands;
mod content;
mod content_write;
mod diff;
pub mod error;
pub mod graphql;
mod graphql_api;
mod guides;
mod issue_comments;
mod issues;
mod jq;
mod labels;
mod list_filters;
mod logs;
mod output;
mod pr_view;
mod proposals;
mod pulls;
mod qualifiers;
mod report;
mod repos;
mod reviews;
mod search;
pub mod typed;
mod unavailable;
mod workflows;

const GITHUB_API: Base = Base::from_static("https://api.github.com");

/// The owner's `providerSettings.gh`: `baseUrl` replaces the GitHub API origin, for GitHub
/// Enterprise Server or a recording proxy. The broker's grant decides what it may reach.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GhSettings {
    #[serde(default = "default_base")]
    base_url: Base,
    /// Collected, not denied by serde: the SDK drops serde's error, and with it the key's name.
    #[serde(flatten)]
    unknown: BTreeMap<String, serde::de::IgnoredAny>,
}

fn default_base() -> Base {
    GITHUB_API
}

impl GhSettings {
    fn base(&self) -> Result<&Base, ProviderError> {
        if self.unknown.is_empty() {
            return Ok(&self.base_url);
        }
        let keys = self
            .unknown
            .keys()
            .map(|key| format!("`{key}`"))
            .collect::<Vec<_>>()
            .join(", ");
        Err(ProviderError::new(
            "invalid-settings",
            format!("providerSettings.gh has unknown keys: {keys}; it takes only `baseUrl`"),
        ))
    }
}

const ACCEPT_JSON: &str = "application/vnd.github+json";
const ACCEPT_DIFF: &str = "application/vnd.github.diff";
const API_VERSION: &str = "2022-11-28";
/// Constant on purpose: GitHub rejects requests without a `user-agent`, and interpolating anything
/// input-derived into it would hand a script a header side channel.
const USER_AGENT: &str = "dekopon-gh-provider/0.1";

// Input bounds, re-validated natively; the JSON Schemas below are model-facing metadata only.
const MAX_OWNER_BYTES: usize = 39;
const MAX_REPO_BYTES: usize = 100;
const MAX_NUMBER: u32 = 1_000_000;
const MAX_REF_BYTES: usize = 256;
const MAX_PATH_BYTES: usize = 1024;
const MAX_BODY_IN_BYTES: usize = 4 * 1024;
const MAX_PAGE: u32 = 50;
const MAX_PER_PAGE: u32 = 50;

// Output projection bounds. The broker host already ceilings total serialized output; these keep
// each field useful instead of failing the whole invocation on one large response.
const MAX_TITLE_OUT_BYTES: usize = 256;
const MAX_PR_BODY_OUT_BYTES: usize = 16 * 1024;
const MAX_CONTENT_OUT_BYTES: usize = 192 * 1024;
const MAX_DIFF_OUT_BYTES: usize = 192 * 1024;
const MAX_DIR_ENTRIES: usize = 1000;
const MAX_MESSAGE_OUT_BYTES: usize = 4 * 1024;
const MAX_DESCRIPTION_OUT_BYTES: usize = 1024;
const MAX_TIMESTAMP_BYTES: usize = 64;
const MAX_LOGIN_OUT_BYTES: usize = 64;
const MAX_LIST_ITEMS: usize = 50;
const MAX_CLI_LIMIT: usize = 100;
const MAX_LIST_REQUESTS: usize = 10;
const MAX_REST_PAGE: usize = 100;
const MAX_LABELS: usize = 20;

/// Every capability identifier this component exports, named once.
///
/// `capabilities()`, `invoke_with`, and the `gh` command tree in [`commands`] all read these, so
/// renaming a capability is a compile error rather than an exit code a model discovers
/// mid-session.
pub(crate) mod ids {
    pub(crate) const CACHE_DELETE: &str = "gh.cache.delete";
    pub(crate) const CACHE_LIST: &str = "gh.cache.list";
    pub(crate) const WORKFLOW_DISABLE: &str = "gh.workflow.disable";
    pub(crate) const WORKFLOW_ENABLE: &str = "gh.workflow.enable";
    pub(crate) const WORKFLOW_RUN: &str = "gh.workflow.run";
    pub(crate) const WORKFLOW_READ: &str = "gh.workflow.read";
    pub(crate) const WORKFLOW_LIST: &str = "gh.workflow.list";
    pub(crate) const RUN_DELETE: &str = "gh.run.delete";
    pub(crate) const RUN_RERUN: &str = "gh.run.rerun";
    pub(crate) const RUN_FORCE_CANCEL: &str = "gh.run.force-cancel";
    pub(crate) const RUN_CANCEL: &str = "gh.run.cancel";
    pub(crate) const RUN_LIST: &str = "gh.run.list";
    pub(crate) const LOGS_READ: &str = "gh.actions.logs.read";
    pub(crate) const RUN_READ: &str = "gh.run.read";
    pub(crate) const AUTH_STATUS: &str = "gh.auth.status";
    pub(crate) const BRANCH_CREATE: &str = "gh.branch.create";
    pub(crate) const COMMIT_CREATE: &str = "gh.commit.create";
    pub(crate) const PR_CREATE: &str = "gh.pull-request.create";
    pub(crate) const CONTENT_WRITE: &str = "gh.content.write";
    pub(crate) const CONTENT_READ: &str = "gh.content.read";
    pub(crate) const PR_LIST: &str = "gh.pull-request.list";
    pub(crate) const PR_LINKED: &str = "gh.pull-request.read-linked";
    pub(crate) const PR_READ: &str = "gh.pull-request.read";
    pub(crate) const PR_DIFF: &str = "gh.pull-request.diff";
    pub(crate) const PR_STATUS: &str = "gh.pull-request.status";
    pub(crate) const PR_APPROVE: &str = "gh.pull-request.approve";
    pub(crate) const PR_LABEL_ADD: &str = "gh.pull-request.label-add";
    pub(crate) const PR_LABEL_REMOVE: &str = "gh.pull-request.label-remove";
    pub(crate) const PR_COMMENT: &str = "gh.pull-request.comment";
    pub(crate) const PR_REQUEST_CHANGES: &str = "gh.pull-request.request-changes";
    pub(crate) const PR_MERGE: &str = "gh.pull-request.merge";
    pub(crate) const REPO_READ: &str = "gh.repo.read";
    pub(crate) const REPO_LIST: &str = "gh.repo.list";
    pub(crate) const RELEASE_LIST: &str = "gh.release.list";
    pub(crate) const SEARCH_PRS: &str = "gh.search.prs";
    pub(crate) const SEARCH_ISSUES: &str = "gh.search.issues";
    pub(crate) const SEARCH_REPOS: &str = "gh.search.repos";
    pub(crate) const SEARCH_CODE: &str = "gh.search.code";
    pub(crate) const SEARCH_COMMITS: &str = "gh.search.commits";
    pub(crate) const BRANCH_READ: &str = "gh.branch.read";
    pub(crate) const COMMIT_READ: &str = "gh.commit.read";
    pub(crate) const USER_READ: &str = "gh.user.read";
    pub(crate) const GRAPHQL_EXECUTE: &str = "gh.graphql.execute";
    pub(crate) const USER_SELF_READ: &str = "gh.user-self.read";
    pub(crate) const ISSUE_READ: &str = "gh.issue.read";
    pub(crate) const ISSUE_LIST: &str = "gh.issue.list";
    pub(crate) const ISSUE_COMMENT_EDIT: &str = "gh.issue.comment-edit";
    pub(crate) const ISSUE_COMMENT_DELETE: &str = "gh.issue.comment-delete";
    pub(crate) const ISSUE_COMMENT_EDIT_OR_CREATE: &str = "gh.issue.comment-edit-or-create";
    pub(crate) const ISSUE_COMMENT: &str = "gh.issue.comment";
}

pub struct Gh;

impl Provider for Gh {
    const ID: &'static str = "gh";
    const DESCRIPTION: &'static str =
        "Narrow GitHub repository, pull-request, and issue operations over broker HTTP";
    const COMMAND_WORDS: &'static [&'static str] = &["gh"];
    type Args = commands::GhArgs;
    type Capabilities = (
        typed::CacheDelete,
        typed::CacheList,
        typed::WorkflowDisable,
        typed::WorkflowEnable,
        typed::WorkflowRun,
        typed::WorkflowRead,
        typed::WorkflowList,
        typed::RunDelete,
        typed::RunRerun,
        typed::RunForceCancel,
        typed::RunCancel,
        typed::RunList,
        typed::RunRead,
        typed::LogsRead,
        typed::ContentRead,
        typed::ContentWrite,
        typed::BranchCreate,
        typed::CommitCreate,
        typed::PrCreate,
        typed::PrList,
        typed::PrRead,
        typed::PrLinked,
        typed::PrLabelAdd,
        typed::PrLabelRemove,
        typed::PrApprove,
        typed::PrComment,
        typed::PrRequestChanges,
        typed::PrDiff,
        typed::PrStatus,
        typed::RepoRead,
        typed::RepoList,
        typed::ReleaseList,
        typed::SearchPrs,
        typed::SearchIssues,
        typed::SearchRepos,
        typed::SearchCode,
        typed::SearchCommits,
        typed::BranchRead,
        typed::CommitRead,
        typed::IssueRead,
        typed::IssueList,
        typed::IssueComment,
        typed::IssueCommentEdit,
        typed::IssueCommentDelete,
        typed::IssueCommentEditOrCreate,
        typed::PrMerge,
        typed::UserRead,
        typed::GraphqlExecute,
        typed::UserSelfRead,
        typed::AuthStatus,
    );
    fn propose(args: Self::Args, stdin_piped: bool) -> Result<Proposal<Self>, Usage> {
        commands::propose(args, stdin_piped)
    }
}

#[cfg(not(gh_foundation_fixture))]
#[allow(unsafe_code)]
mod export {
    dekopon_provider_sdk::export!(super::Gh);
}

/// Routes one invocation to its capability implementation.
///
/// The send function is injected so native tests script exact request/response exchanges without
/// any network. It is `FnMut` rather than `FnOnce` because the write capabilities perform a
/// pre-read before their write, and `gh.pull-request.status` reads the pull, real check runs,
/// commit statuses, and Actions workflow names.
#[cfg(test)]
fn invoke_with<F>(
    capability: &CapabilityId,
    input: Value,
    mut send: F,
) -> Result<Value, ProviderError>
where
    F: FnMut(Request) -> Result<Response, HttpError>,
{
    let send: &mut dyn FnMut(Request) -> Result<Response, HttpError> = &mut send;
    let base = &GITHUB_API;
    match capability.as_str() {
        id @ (ids::CACHE_DELETE | ids::CACHE_LIST) => {
            caches::run(id, input, base, send).and_then(Report::complete)
        }
        id @ (ids::WORKFLOW_DISABLE
        | ids::WORKFLOW_ENABLE
        | ids::WORKFLOW_RUN
        | ids::WORKFLOW_READ
        | ids::WORKFLOW_LIST) => workflows::run(id, input, base, send).and_then(Report::complete),
        ids::RUN_DELETE => action_writes::run(ids::RUN_DELETE, input, base, send),
        ids::RUN_RERUN => action_writes::run(ids::RUN_RERUN, input, base, send),
        ids::RUN_FORCE_CANCEL => action_writes::run(ids::RUN_FORCE_CANCEL, input, base, send),
        ids::RUN_CANCEL => action_writes::run(ids::RUN_CANCEL, input, base, send),
        ids::RUN_LIST => actions::list(input, base, send).and_then(Report::complete),
        ids::RUN_READ => actions::read(input, base, send).and_then(Report::complete),
        ids::CONTENT_READ => content::read(input, base, send).and_then(Report::complete),
        ids::BRANCH_CREATE => proposals::branch(input, base, send),
        ids::COMMIT_CREATE => proposals::commit(input, base, send),
        ids::PR_CREATE => proposals::pull(input, base, send),
        ids::CONTENT_WRITE => content_write::write(input, base, send),
        ids::PR_LIST => pulls::list(input, base, send).and_then(Report::complete),
        ids::PR_LINKED => pulls::read_linked(input, base, send).and_then(Report::complete),
        ids::PR_READ => pulls::read(input, base, send).and_then(Report::complete),
        ids::PR_DIFF => pulls::diff(input, base, send),
        ids::PR_STATUS => pulls::status(input, base, send),
        ids::PR_APPROVE => reviews::approve(input, base, send),
        ids::PR_COMMENT => reviews::comment(input, base, send),
        ids::PR_REQUEST_CHANGES => reviews::request_changes(input, base, send),
        ids::PR_MERGE => reviews::merge(input, base, send),
        ids::REPO_READ => repos::repo(input, base, send),
        ids::REPO_LIST => repos::list(input, base, send).and_then(Report::complete),
        ids::RELEASE_LIST => repos::releases(input, base, send).and_then(Report::complete),
        ids::SEARCH_PRS
        | ids::SEARCH_ISSUES
        | ids::SEARCH_REPOS
        | ids::SEARCH_CODE
        | ids::SEARCH_COMMITS => {
            search::run(capability.as_str(), input, base, send).and_then(Report::complete)
        }
        ids::BRANCH_READ => repos::branch(input, base, send),
        ids::COMMIT_READ => repos::commit(input, base, send).and_then(Report::complete),
        ids::USER_READ => repos::user(input, base, send),
        ids::USER_SELF_READ => repos::self_user(input, base, send),
        ids::AUTH_STATUS => auth::status(input, base, send),
        ids::ISSUE_READ => issues::read(input, base, send).and_then(Report::complete),
        ids::ISSUE_LIST => issues::list(input, base, send).and_then(Report::complete),
        ids::ISSUE_COMMENT_EDIT => issue_comments::edit(input, base, send),
        ids::ISSUE_COMMENT_DELETE => issue_comments::delete(input, base, send),
        ids::ISSUE_COMMENT_EDIT_OR_CREATE => issue_comments::edit_or_create(input, base, send),
        ids::ISSUE_COMMENT => issues::comment(input, base, send),
        _ => Err(ProviderError::new(
            "unknown-capability",
            "unsupported gh capability",
        )),
    }
}

// ---------------------------------------------------------------------------
// Manifest
// ---------------------------------------------------------------------------

type CapabilityIdError = <CapabilityId as std::str::FromStr>::Err;

fn capabilities() -> Result<Vec<ProviderCapability>, CapabilityIdError> {
    let read = |id: &str, description: &str, schema: Value| {
        Ok::<_, CapabilityIdError>(ProviderCapability {
            id: id.parse()?,
            description: description.to_owned(),
            effect: EffectKind::ReadOnly,
            risk: RiskLevel::Low,
            input_schema: schema,
        })
    };
    let write = |id: &str, description: &str, risk, schema: Value| {
        Ok::<_, CapabilityIdError>(ProviderCapability {
            id: id.parse()?,
            description: description.to_owned(),
            effect: EffectKind::ExternalWrite,
            risk,
            input_schema: schema,
        })
    };

    let mut capabilities = vec![
        write(
            ids::CACHE_DELETE,
            "Bounded cache.delete (at most 31 requests)",
            RiskLevel::Medium,
            caches::schema(ids::CACHE_DELETE),
        ),
        read(
            ids::CACHE_LIST,
            "Bounded cache.list (at most 11 requests)",
            caches::schema(ids::CACHE_LIST),
        ),
        write(
            ids::WORKFLOW_DISABLE,
            "Bounded workflow.disable (at most 3 requests)",
            RiskLevel::Medium,
            workflows::schema(ids::WORKFLOW_DISABLE),
        ),
        write(
            ids::WORKFLOW_ENABLE,
            "Bounded workflow.enable (at most 3 requests)",
            RiskLevel::Medium,
            workflows::schema(ids::WORKFLOW_ENABLE),
        ),
        write(
            ids::WORKFLOW_RUN,
            "Bounded workflow.run (at most 3 requests)",
            RiskLevel::High,
            workflows::schema(ids::WORKFLOW_RUN),
        ),
        read(
            ids::WORKFLOW_READ,
            "Bounded workflow.read (at most 3 requests)",
            workflows::schema(ids::WORKFLOW_READ),
        ),
        read(
            ids::WORKFLOW_LIST,
            "Bounded workflow.list (at most 11 requests)",
            workflows::schema(ids::WORKFLOW_LIST),
        ),
        write(
            ids::RUN_DELETE,
            "Bounded run.delete (at most 3 requests)",
            RiskLevel::Medium,
            action_writes::schema(ids::RUN_DELETE),
        ),
        write(
            ids::RUN_RERUN,
            "Bounded run.rerun (at most 5 requests)",
            RiskLevel::Medium,
            action_writes::schema(ids::RUN_RERUN),
        ),
        write(
            ids::RUN_FORCE_CANCEL,
            "Bounded run.force-cancel (at most 4 requests)",
            RiskLevel::Medium,
            action_writes::schema(ids::RUN_FORCE_CANCEL),
        ),
        write(
            ids::RUN_CANCEL,
            "Bounded run.cancel (at most 4 requests)",
            RiskLevel::Medium,
            action_writes::schema(ids::RUN_CANCEL),
        ),
        read(ids::LOGS_READ, crate::logs::DESCRIPTION, logs::schema()),
        read(
            ids::RUN_LIST,
            "Bounded Actions run history (at most 21 GETs)",
            actions::schema(false),
        ),
        read(
            ids::RUN_READ,
            "Actions run, attempt, jobs and annotations (at most 29 GETs)",
            actions::schema(true),
        ),
        read(
            ids::AUTH_STATUS,
            <typed::AuthStatus as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            object_schema(json!({}), &[]),
        ),
        write(
            ids::CONTENT_WRITE,
            <typed::ContentWrite as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::Medium,
            content_write::schema(),
        ),
        write(
            ids::BRANCH_CREATE,
            <typed::BranchCreate as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::High,
            proposals::branch_schema(),
        ),
        write(
            ids::COMMIT_CREATE,
            <typed::CommitCreate as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::High,
            proposals::commit_schema(),
        ),
        write(
            ids::PR_CREATE,
            <typed::PrCreate as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::High,
            proposals::pull_schema(),
        ),
        // Tier 1 — the review workflow slice.
        read(
            ids::CONTENT_READ,
            <typed::ContentRead as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(
                json!({
                    "path": {"type": "string", "maxLength": MAX_PATH_BYTES, "description": "Repository-relative path; empty string lists the repository root."},
                    "ref": ref_property(),
                }),
                &["path"],
            ),
        ),
        read(
            ids::PR_LIST,
            <typed::PrList as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(
                json!({
                    "state": {"type": "string", "enum": ["open", "closed", "merged", "all"], "description": "State filter; defaults to open."},
                    "author": {"type": "string", "maxLength": MAX_OWNER_BYTES, "description": "Optional login filter applied to the fetched page, after pagination."},
                    "page": page_property(),
                    "perPage": per_page_property(20),
                }),
                &[],
            ),
        ),
        read(
            ids::PR_LINKED,
            <typed::PrLinked as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(json!({"number": number_property()}), &["number"]),
        ),
        read(
            ids::PR_READ,
            <typed::PrRead as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(json!({"number": number_property()}), &["number"]),
        ),
        write(
            ids::PR_LABEL_ADD,
            <typed::PrLabelAdd as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::Medium,
            labels::schema(),
        ),
        write(
            ids::PR_LABEL_REMOVE,
            <typed::PrLabelRemove as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::Medium,
            labels::schema(),
        ),
        write(
            ids::PR_APPROVE,
            <typed::PrApprove as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::High,
            repo_schema(
                json!({
                    "number": number_property(),
                    "body": body_property("Optional review comment."),
                    "expectedHeadSha": sha_property(),
                }),
                &["number"],
            ),
        ),
        // Tier 2 — review completeness.
        write(
            ids::PR_COMMENT,
            <typed::PrComment as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::Medium,
            repo_schema(
                json!({
                    "number": number_property(),
                    "body": body_property("Review body; required without line comments."),
                    "comments": {"type":"array","minItems":1,"maxItems":50,"items":{"type":"object","additionalProperties":false,"required":["path","line","body"],"properties":{
                        "path":{"type":"string","maxLength":MAX_PATH_BYTES},"line":{"type":"integer","minimum":1},"side":{"type":"string","enum":["LEFT","RIGHT"],"default":"RIGHT"},"startLine":{"type":"integer","minimum":1},"body":body_property("Line comment body.")
                    }}},
                    "expectedHeadSha": sha_property(),
                }),
                &["number"],
            ),
        ),
        write(
            ids::PR_REQUEST_CHANGES,
            <typed::PrRequestChanges as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::Medium,
            repo_schema(
                json!({
                    "number": number_property(),
                    "body": body_property("Reason for requesting changes; required."),
                    "expectedHeadSha": sha_property(),
                }),
                &["number", "body"],
            ),
        ),
        read(
            ids::PR_DIFF,
            <typed::PrDiff as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(json!({"number": number_property()}), &["number"]),
        ),
        read(
            ids::PR_STATUS,
            <typed::PrStatus as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(json!({"number": number_property()}), &["number"]),
        ),
        // Tier 3 — broader read surface plus the two remaining writes.
        read(
            ids::REPO_READ,
            <typed::RepoRead as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(json!({}), &[]),
        ),
        read(
            ids::REPO_LIST,
            <typed::RepoList as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            object_schema(
                json!({"owner": {"type": "string", "maxLength": MAX_OWNER_BYTES}}),
                &["owner"],
            ),
        ),
        read(
            ids::RELEASE_LIST,
            <typed::ReleaseList as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(json!({"limit": {"type": "integer", "minimum": 1, "maximum": MAX_REST_PAGE, "default": repos::default_release_limit()}}), &[]),
        ),
        // Search scopes are required properties, but exactly one is checked by the handler.
        read(
            ids::SEARCH_PRS,
            <typed::SearchPrs as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            search_schema(ids::SEARCH_PRS),
        ),
        read(
            ids::SEARCH_ISSUES,
            <typed::SearchIssues as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            search_schema(ids::SEARCH_ISSUES),
        ),
        read(
            ids::SEARCH_REPOS,
            <typed::SearchRepos as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            search_schema(ids::SEARCH_REPOS),
        ),
        read(
            ids::SEARCH_CODE,
            <typed::SearchCode as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            search_schema(ids::SEARCH_CODE),
        ),
        read(
            ids::SEARCH_COMMITS,
            <typed::SearchCommits as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            search_schema(ids::SEARCH_COMMITS),
        ),
        read(
            ids::BRANCH_READ,
            <typed::BranchRead as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(
                json!({
                    "branch": {"type": "string", "maxLength": MAX_REF_BYTES, "description": "Branch name; omit it to list branches."},
                    "page": {"type": "integer", "minimum": 1, "maximum": u32::MAX, "description": "Page of the list, from 1; only without branch."},
                    "perPage": {"type": "integer", "minimum": 1, "maximum": MAX_REST_PAGE, "description": "Branches a page, GitHub's 30 if omitted; only without branch."},
                }),
                &[],
            ),
        ),
        read(
            ids::COMMIT_READ,
            <typed::CommitRead as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(json!({"ref": ref_property()}), &["ref"]),
        ),
        read(
            ids::ISSUE_READ,
            <typed::IssueRead as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(json!({"number": number_property()}), &["number"]),
        ),
        read(
            ids::ISSUE_LIST,
            <typed::IssueList as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            repo_schema(
                json!({
                    "state": state_property(),
                    "page": page_property(),
                    "perPage": per_page_property(20),
                }),
                &[],
            ),
        ),
        write(
            ids::ISSUE_COMMENT,
            <typed::IssueComment as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::Medium,
            repo_schema(
                json!({
                    "number": number_property(),
                    "body": body_property("Comment body; required."),
                }),
                &["number", "body"],
            ),
        ),
        write(
            ids::PR_MERGE,
            <typed::PrMerge as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            RiskLevel::High,
            repo_schema(
                json!({
                    "number": number_property(),
                    "mergeMethod": {"type": "string", "enum": ["merge", "squash", "rebase"], "description": "Required merge strategy."},
                    "expectedHeadSha": sha_property(),
                    "body": body_property("Merge commit message."),
                    "subject": body_property("Merge commit title."),
                }),
                &["number", "mergeMethod"],
            ),
        ),
        write(
            ids::GRAPHQL_EXECUTE,
            graphql_api::DESCRIPTION,
            RiskLevel::High,
            graphql_api::schema(),
        ),
        read(
            ids::USER_SELF_READ,
            <typed::UserSelfRead as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            object_schema(json!({}), &[]),
        ),
        read(
            ids::USER_READ,
            <typed::UserRead as dekopon_provider_sdk::provider::Capability>::DESCRIPTION,
            object_schema(
                json!({
                    "login": {"type": "string", "maxLength": MAX_OWNER_BYTES, "description": "GitHub login."},
                }),
                &["login"],
            ),
        ),
    ].into_iter().collect::<Result<Vec<_>, _>>()?;
    for (id, description, body) in [
        (
            ids::ISSUE_COMMENT_EDIT,
            "Edits the current user's last issue comment",
            true,
        ),
        (
            ids::ISSUE_COMMENT_DELETE,
            "Deletes the current user's last issue comment",
            false,
        ),
        (
            ids::ISSUE_COMMENT_EDIT_OR_CREATE,
            "Edits the current user's last issue comment or creates one",
            true,
        ),
    ] {
        let properties = if body {
            json!({"number":number_property(),"body":body_property("Replacement or new comment body.")})
        } else {
            json!({"number":number_property()})
        };
        capabilities.push(write(
            id,
            description,
            RiskLevel::Medium,
            repo_schema(
                properties,
                if body {
                    &["number", "body"]
                } else {
                    &["number"]
                },
            ),
        )?);
    }
    for capability in &mut capabilities {
        if capability.id.as_str() == ids::PR_COMMENT {
            capability.input_schema["anyOf"] =
                json!([{"required":["body"]},{"required":["comments"]}]);
        }
        let properties = &mut capability.input_schema["properties"];
        match capability.id.as_str() {
            ids::PR_READ | ids::PR_LINKED | ids::ISSUE_READ => {
                properties["comments"] = json!({"type":"boolean"});
            }
            ids::PR_DIFF => {
                for field in ["patch", "nameOnly", "allowEscapeSequences"] {
                    properties[field] = json!({"type":"boolean"});
                }
                properties["exclude"] =
                    json!({"type":"array","items":{"type":"string","maxLength":1024}});
            }
            ids::REPO_LIST => {
                for field in [
                    "source",
                    "fork",
                    "archived",
                    "noArchived",
                    "private",
                    "public",
                ] {
                    properties[field] = json!({"type":"boolean"});
                }
                properties["language"] = json!({"type":"string"});
                properties["topic"] = json!({"type":"array","items":{"type":"string"}});
                properties["visibility"] =
                    json!({"type":"string","enum":["public","private","internal"]});
            }
            ids::CONTENT_READ => {
                properties["allowEscapeSequences"] = json!({"type":"boolean"});
            }
            _ => {}
        }
        let command = match capability.id.as_str() {
            ids::SEARCH_PRS => "search prs",
            ids::SEARCH_ISSUES => "search issues",
            ids::SEARCH_REPOS => "search repos",
            ids::SEARCH_CODE => "search code",
            ids::SEARCH_COMMITS => "search commits",
            ids::PR_LIST => "pr list",
            ids::ISSUE_LIST => "issue list",
            _ => "",
        };
        crate::qualifiers::add_schema(command, properties);
        crate::qualifiers::query_schema(command, &mut capability.input_schema);
    }
    Ok(capabilities)
}

fn search_schema(id: &str) -> Value {
    let mut properties = json!({
        "query": {"type": "string", "minLength": 1, "maxLength": qualifiers::MAX_QUERY_BYTES},
        "owner": {"type": "string", "maxLength": MAX_OWNER_BYTES},
    });
    if id != ids::SEARCH_REPOS {
        properties["repo"] = json!({"type": "string", "maxLength": MAX_REPO_BYTES});
    }
    if matches!(
        id,
        ids::SEARCH_PRS | ids::SEARCH_ISSUES | ids::SEARCH_COMMITS
    ) {
        properties["author"] = json!({"type": "string", "maxLength": MAX_OWNER_BYTES});
    }
    if matches!(id, ids::SEARCH_PRS | ids::SEARCH_ISSUES) {
        properties["state"] = json!({"type": "string", "enum": ["open", "closed"]});
    }
    object_schema(properties, &["query", "owner"])
}

/// Builds an object schema whose properties always include `owner` and `repo`.
fn repo_schema(extra: Value, required: &[&str]) -> Value {
    let Value::Object(mut properties) = extra else {
        return json!({"not": {}, "description": "Invalid repository schema properties"});
    };
    properties.insert(
        "owner".to_owned(),
        json!({"type": "string", "maxLength": MAX_OWNER_BYTES, "description": "Repository owner login or organization."}),
    );
    properties.insert(
        "repo".to_owned(),
        json!({"type": "string", "maxLength": MAX_REPO_BYTES, "description": "Repository name."}),
    );
    let mut all_required = vec!["owner", "repo"];
    all_required.extend_from_slice(required);
    object_schema(Value::Object(properties), &all_required)
}

fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn number_property() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": MAX_NUMBER})
}

fn page_property() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": MAX_PAGE, "description": "Result page, starting at 1."})
}

fn per_page_property(default: u32) -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": MAX_PER_PAGE, "description": format!("Items per page; defaults to {default}.")})
}

fn state_property() -> Value {
    json!({"type": "string", "enum": ["open", "closed", "all"], "description": "State filter; defaults to open."})
}

fn ref_property() -> Value {
    json!({"type": "string", "maxLength": MAX_REF_BYTES, "description": "Branch, tag, or commit SHA."})
}

fn sha_property() -> Value {
    json!({"type": "string", "minLength": 40, "maxLength": 40, "description": "Optional 40-hex expected head SHA; the write refuses if the head moved."})
}

fn required_sha_property() -> Value {
    json!({"type": "string", "pattern": "^[a-fA-F0-9]{40}$", "description": "Required expected head SHA."})
}

fn body_property(description: &str) -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": MAX_BODY_IN_BYTES, "description": description})
}

// ---------------------------------------------------------------------------
// Shared input validation
// ---------------------------------------------------------------------------

/// Validates a GitHub owner or user login: 1–39 of `[A-Za-z0-9-]`, no leading, trailing, or
/// doubled hyphen. The same grammar guards every URL segment interpolation of a login.
fn validate_login(value: &str) -> Result<(), ProviderError> {
    let bytes = value.as_bytes();
    if value.is_empty()
        || value.len() > MAX_OWNER_BYTES
        || !bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-')
        || bytes.first() == Some(&b'-')
        || bytes.last() == Some(&b'-')
        || value.contains("--")
    {
        return Err(invalid_input());
    }
    Ok(())
}

/// Validates a repository name: 1–100 of `[A-Za-z0-9._-]`, and never a dot-only name.
fn validate_repo(value: &str) -> Result<(), ProviderError> {
    if value.is_empty()
        || value.len() > MAX_REPO_BYTES
        || value == "."
        || value == ".."
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(invalid_input());
    }
    Ok(())
}

fn validate_number(value: u32) -> Result<(), ProviderError> {
    if !(1..=MAX_NUMBER).contains(&value) {
        return Err(invalid_input());
    }
    Ok(())
}

/// Validates a git ref (branch, tag, or SHA): bounded, `[A-Za-z0-9._/-]`, no `..` segment, no
/// leading `-` or `/`, no empty segment.
fn validate_ref(value: &str) -> Result<(), ProviderError> {
    if value.is_empty()
        || value.len() > MAX_REF_BYTES
        || value.starts_with('-')
        || value.starts_with('/')
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/'))
        || value
            .split('/')
            .any(|segment| segment.is_empty() || segment == "..")
    {
        return Err(invalid_input());
    }
    Ok(())
}

enum PathError {
    TooLong(usize),
    EmptyPart,
    Dot,
    Parent,
    Control,
}

impl From<PathError> for ProviderError {
    fn from(_: PathError) -> Self {
        invalid_input()
    }
}

fn validate_path(value: &str) -> Result<(), PathError> {
    if value.len() > MAX_PATH_BYTES {
        return Err(PathError::TooLong(value.len()));
    }
    if value.is_empty() {
        return Ok(());
    }
    for segment in value.split('/') {
        match segment {
            "" => return Err(PathError::EmptyPart),
            "." => return Err(PathError::Dot),
            ".." => return Err(PathError::Parent),
            _ if segment.bytes().any(|byte| byte.is_ascii_control()) => {
                return Err(PathError::Control);
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_message(value: &str) -> Result<(), ProviderError> {
    if value.is_empty() || value.len() > MAX_BODY_IN_BYTES {
        return Err(invalid_input());
    }
    Ok(())
}

fn validate_body(value: &str) -> Result<(), ProviderError> {
    if value.is_empty() {
        return Err(invalid_input());
    }
    validate_body_size(value)
}

fn validate_body_size(value: &str) -> Result<(), ProviderError> {
    if value.len() > MAX_BODY_IN_BYTES {
        return Err(ProviderError::new(
            "invalid-input",
            format!(
                "body is {} bytes; the limit is {MAX_BODY_IN_BYTES}",
                value.len()
            ),
        ));
    }
    Ok(())
}

fn validate_page(
    page: Option<u32>,
    per_page: Option<u32>,
) -> Result<(u32, Option<u32>), ProviderError> {
    let page = page.unwrap_or(1);
    if !(1..=MAX_PAGE).contains(&page) {
        return Err(invalid_input());
    }
    if let Some(per_page) = per_page
        && !(1..=MAX_PER_PAGE).contains(&per_page)
    {
        return Err(invalid_input());
    }
    Ok((page, per_page))
}

fn is_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_expected_sha(value: Option<&str>) -> Result<(), ProviderError> {
    if let Some(value) = value
        && !is_sha(value)
    {
        return Err(invalid_input());
    }
    Ok(())
}

/// Percent-encodes one path segment, keeping only RFC 3986 unreserved bytes.
///
/// The validators above make this nearly a no-op, but encoding anyway means a future relaxation
/// of a charset cannot silently become path injection.
fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char);
            }
            other => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                encoded.push('%');
                encoded.push(HEX[usize::from(other >> 4)] as char);
                encoded.push(HEX[usize::from(other & 0xf)] as char);
            }
        }
    }
    encoded
}

/// Percent-encodes a validated multi-segment path, preserving `/` separators.
fn encode_path(value: &str) -> String {
    value
        .split('/')
        .map(percent_encode)
        .collect::<Vec<_>>()
        .join("/")
}

// ---------------------------------------------------------------------------
// Request construction
// ---------------------------------------------------------------------------

/// Joins a `/`-rooted request path onto the configured base, keeping any base path prefix once.
fn url(base: &Base, path: &str) -> Result<String, ProviderError> {
    base.join(path).map_err(|_| invalid_request())
}

/// Builds a request carrying exactly the constant GitHub headers.
///
/// `authorization` is never set here or anywhere else in this guest: the host rejects guest-set
/// credential headers, and broker-owned injection is the only path a credential may take.
fn github_request(
    http_method: &'static str,
    uri: String,
    accept: &'static str,
) -> Result<Request, ProviderError> {
    Ok(Request::new(http_method, uri)
        .map_err(|_| invalid_request())?
        .with_header(header("accept", accept)?)
        .with_header(header("x-github-api-version", API_VERSION)?)
        .with_header(header("user-agent", USER_AGENT)?))
}

/// Builds a JSON write request: the constant headers plus `content-type` and a serialized body.
fn github_json_request(
    http_method: &'static str,
    uri: String,
    body: &Value,
) -> Result<Request, ProviderError> {
    let body = serde_json::to_vec(body).map_err(|_| invalid_request())?;
    Ok(github_request(http_method, uri, ACCEPT_JSON)?
        .with_header(header("content-type", "application/json")?)
        .with_body(body))
}

fn header(name: &'static str, value: &'static str) -> Result<Header, ProviderError> {
    Header::text(name, value).map_err(|_| invalid_request())
}

/// Sends one GET and maps every non-200 status to its stable error code.
fn send_get(
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    uri: String,
    accept: &'static str,
) -> Result<Response, ProviderError> {
    send_get_with_error(send, uri, accept, http_failed)
}

fn send_get_with_error(
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    uri: String,
    accept: &'static str,
    failed: impl FnOnce(HttpErrorCode) -> ProviderError,
) -> Result<Response, ProviderError> {
    let response =
        send(github_request(method::GET, uri, accept)?).map_err(|error| failed(error.code))?;
    if response.status != 200 {
        return Err(status_error(&response, Access::Read, None));
    }
    Ok(response)
}

fn view_comments(
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    base: &Base,
    path: &str,
    report: &mut Report,
) -> Result<(), ProviderError> {
    let response = send_get(send, url(base, path)?, ACCEPT_JSON)?;
    let items = decode::<Vec<Value>>(&response.body)?;
    if items.len() > MAX_REST_PAGE || items.iter().any(|item| item["created_at"].is_null()) {
        return Err(invalid_response());
    }
    if has_next_link(&response) {
        report.first_page("comments", items.len());
    }
    report.value["comments"] = Value::Array(items.into_iter().map(|comment| json!({
        "author": comment["user"]["login"].as_str().map(|login| json!({"login": login})),
        "body": comment["body"], "createdAt": comment["created_at"]
    })).collect());
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

fn refusal(response: &Response) -> Value {
    serde_json::from_slice(&response.body).unwrap_or(Value::Null)
}

fn status_error(
    response: &Response,
    access: Access,
    specific: Option<ProviderError>,
) -> ProviderError {
    let status = response.status;
    if access == Access::Write && (!(400..=499).contains(&status) || matches!(status, 408 | 499)) {
        return ProviderError::unconfirmed(format_args!("HTTP {status}"));
    }
    if status == 429 {
        return rate_limited(response);
    }
    if (300..400).contains(&status) {
        return specific
            .unwrap_or_else(|| ProviderError::redirected("unexpected-status"))
            .http(status, None);
    }
    let body = refusal(response);
    if status == 403
        && (rate_limit_exhausted(response)
            || header_text(response, "retry-after").is_some()
            || body["message"]
                .as_str()
                .is_some_and(|text| text.to_ascii_lowercase().contains("rate limit")))
    {
        return rate_limited(response);
    }
    let mut why = reason(&body);
    let error = specific.unwrap_or_else(|| match status {
        401 => ProviderError::new(
            "unauthorized",
            "credential rejected: expired, revoked or malformed",
        ),
        403 => ProviderError::new("forbidden", forbidden(response)),
        404 => ProviderError::new("not-found", "not found, or not visible to this credential"),
        422 => ProviderError::new("unprocessable", "endpoint refused the request as invalid"),
        400..=499 => ProviderError::new("unexpected-status", "GitHub refused this call."),
        500..=599 => match rate_limit_number(response, "retry-after") {
            Some(seconds) => ProviderError::retry_after(seconds),
            None => ProviderError::new(
                "unexpected-status",
                "GitHub failed, not your request; running it again may work",
            ),
        },
        _ => ProviderError::new(
            "unexpected-status",
            "GitHub returned an unexpected HTTP status",
        ),
    });
    if status == 404 && why.as_deref() == Some("Not Found") {
        why = None;
    } else if (400..=499).contains(&status) && why.is_none() {
        return error.http(status, Some("GitHub gave no reason."));
    }
    error.http(
        status,
        why.map(|text| format!("GitHub says: {text}")).as_deref(),
    )
}

fn forbidden(response: &Response) -> String {
    let mut message = "GitHub refused this call.".to_owned();
    if let Some(permissions) = header_text(response, "x-accepted-github-permissions") {
        if permissions.contains("allows_permissionless_access=true") {
            message.push_str(" This endpoint needs no permission.");
        } else {
            message.push_str(&format!(" This endpoint accepts: {permissions}."));
        }
    } else if let Some(accepted) = header_text(response, "x-accepted-oauth-scopes") {
        let held = header_text(response, "x-oauth-scopes").unwrap_or("not reported");
        message.push_str(&format!(
            " This endpoint accepts scopes: {accepted}; this login has: {held}."
        ));
    }
    actions::clean(&message, 512).replace('\n', " ")
}

fn reason(refusal: &Value) -> Option<String> {
    use graphql::{MAX_ERROR_BYTES, line};
    let errors = refusal["errors"].as_array().map_or(&[][..], Vec::as_slice);
    let message = |from: &Value| line(from, "message", MAX_ERROR_BYTES);
    let code = |key: &str| {
        errors.iter().find_map(|error| {
            let place = line(error, key, 64)?;
            Some(format!("{place}: {}", line(error, "code", 64)?))
        })
    };
    errors
        .iter()
        .find_map(message)
        .or_else(|| code("field"))
        .or_else(|| code("resource"))
        .or_else(|| message(refusal))
}

fn header_text<'a>(response: &'a Response, name: &'a str) -> Option<&'a str> {
    header_values(response, name)
        .filter_map(|value| core::str::from_utf8(value).ok())
        .find(|value| !value.trim().is_empty())
}

fn rate_limited(response: &Response) -> ProviderError {
    let bucket = rate_limit_bucket(response);
    let message = if let Some(seconds) = rate_limit_number(response, "retry-after") {
        format!(
            "GitHub is throttling this login{bucket}. Wait {seconds} s before the next request."
        )
    } else if let Some(refill) = rate_limit_refill(response) {
        format!("GitHub API quota used up for this login{bucket}. It refills {refill}.")
    } else {
        format!(
            "GitHub is throttling this login{bucket}. It asks for at least one minute before the next request."
        )
    };
    ProviderError::new(
        "rate-limited",
        format!(
            "HTTP {}: {message} Every agent on this login shares it.",
            response.status
        ),
    )
}

fn rate_limit_number(response: &Response, name: &str) -> Option<u64> {
    let value = header_text(response, name)?.trim();
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn rate_limit_bucket(response: &Response) -> String {
    let resource = header_text(response, "x-ratelimit-resource")
        .map(str::trim)
        .filter(|value| {
            value.len() <= 32
                && value.starts_with(|character: char| character.is_ascii_lowercase())
                && value.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'_' | b'-')
                })
        });
    match (resource, rate_limit_number(response, "x-ratelimit-limit")) {
        (Some(resource), Some(limit)) => format!(" ({resource} bucket, limit {limit})"),
        (Some(resource), None) => format!(" ({resource} bucket)"),
        (None, Some(limit)) => format!(" (limit {limit})"),
        (None, None) => String::new(),
    }
}

fn rate_limit_refill(response: &Response) -> Option<String> {
    use time::{OffsetDateTime, format_description::well_known::Rfc2822};

    if !rate_limit_exhausted(response) {
        return None;
    }
    let epoch = i64::try_from(rate_limit_number(response, "x-ratelimit-reset")?).ok()?;
    let reset = OffsetDateTime::from_unix_timestamp(epoch).ok()?;
    let now = OffsetDateTime::parse(header_text(response, "date")?.trim(), &Rfc2822).ok()?;
    let seconds = (reset - now).whole_seconds();
    if seconds <= 0 {
        return Some("now".to_owned());
    }
    let wait = if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    };
    Some(format!(
        "at {:02}:{:02}:{:02}Z, in {wait}",
        reset.hour(),
        reset.minute(),
        reset.second(),
    ))
}

/// Returns all values for a case-insensitive header name, in wire order.
///
/// `dekopon-provider-http` carried this as `Response::header_values` until 0.13.0 deleted it as
/// unreferenced; it is two callers' worth of code, and duplicate field names are preserved on the
/// wire, so the whole point is that it is an iterator rather than a lookup.
fn header_values<'a>(response: &'a Response, name: &'a str) -> impl Iterator<Item = &'a [u8]> {
    response
        .headers
        .iter()
        .filter(move |header| header.name.eq_ignore_ascii_case(name))
        .map(|header| header.value.as_slice())
}

fn rate_limit_exhausted(response: &Response) -> bool {
    header_values(response, "x-ratelimit-remaining").any(|value| value == b"0")
}

/// Reports whether a paginated response advertises another page via `Link: rel="next"`.
fn has_next_link(response: &Response) -> bool {
    header_values(response, "link").any(|value| {
        core::str::from_utf8(value)
            .is_ok_and(|link| link.split(',').any(|part| part.contains("rel=\"next\"")))
    })
}

#[derive(Clone, Copy)]
enum Projection {
    KeepsEveryRow,
    MayDropRows,
}

impl Projection {
    fn drops_rows_when(filtered: bool) -> Self {
        if filtered {
            Self::MayDropRows
        } else {
            Self::KeepsEveryRow
        }
    }
}

struct Listing<F> {
    eligible: F,
    max_pages: usize,
    limit: usize,
    projection: Projection,
    accept: &'static str,
}

impl<F> Listing<F> {
    fn per_page(&self) -> usize {
        match self.projection {
            Projection::KeepsEveryRow => self.limit.min(MAX_REST_PAGE),
            Projection::MayDropRows => MAX_REST_PAGE,
        }
    }
}

struct Page {
    items: Vec<Value>,
    total: Option<u64>,
    incomplete: bool,
}

impl Page {
    fn plain(items: Vec<Value>) -> Self {
        Self {
            items,
            total: None,
            incomplete: false,
        }
    }

    fn search(body: &[u8]) -> Result<Self, ProviderError> {
        #[derive(serde::Deserialize)]
        struct Search {
            items: Vec<Value>,
            total_count: u64,
            incomplete_results: bool,
        }
        let page: Search = decode(body)?;
        Ok(Self {
            items: page.items,
            total: Some(page.total_count),
            incomplete: page.incomplete_results,
        })
    }
}

fn collect_pages(
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    base: &Base,
    path: &str,
    limit: usize,
    projection: Projection,
    eligible: impl Fn(&Value) -> bool,
    project: impl FnMut(Value) -> Result<Value, ProviderError>,
) -> Result<Pages, ProviderError> {
    if !(1..=MAX_CLI_LIMIT).contains(&limit) {
        return Err(invalid_input());
    }
    collect_pages_with(
        send,
        base,
        path,
        Listing {
            eligible,
            max_pages: MAX_LIST_REQUESTS,
            limit,
            projection,
            accept: ACCEPT_JSON,
        },
        |body| decode(body).map(Page::plain),
        list_key,
        project,
    )
}

fn collect_pages_with(
    send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    base: &Base,
    path: &str,
    listing: Listing<impl Fn(&Value) -> bool>,
    mut extract: impl FnMut(&[u8]) -> Result<Page, ProviderError>,
    mut identity: impl FnMut(&Value) -> Option<String>,
    mut project: impl FnMut(Value) -> Result<Value, ProviderError>,
) -> Result<Pages, ProviderError> {
    let limit = listing.limit;
    if !(1..=MAX_CLI_LIMIT * MAX_LIST_REQUESTS).contains(&limit) {
        return Err(invalid_input());
    }
    let mut rows = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let per_page = listing.per_page();
    let mut received = 0;
    for page in 1..=listing.max_pages {
        let uri = url(base, &format!("{path}&page={page}&per_page={per_page}"))?;
        let response = send_get(send, uri, listing.accept)?;
        let Page {
            items,
            total,
            incomplete,
        } = extract(&response.body)?;
        if items.len() > per_page {
            return Err(invalid_response());
        }
        received += items.len();
        let mut extra = false;
        for item in items {
            let key = identity(&item).ok_or_else(invalid_response)?;
            if seen.insert(key) && (listing.eligible)(&item) {
                if rows.len() == limit {
                    extra = true;
                    break;
                }
                rows.push(project(item)?);
            }
        }
        let next = has_next_link(&response);
        let more = if incomplete {
            More::Early
        } else if rows.len() == limit {
            listing.projection.remaining(extra, next, total)
        } else if next && listing.max_pages > 1 {
            continue;
        } else {
            More::exhausted(total, received)
        };
        return Ok(Pages { rows, more });
    }
    Ok(Pages {
        rows,
        more: More::Bound(received),
    })
}

fn list_key(item: &Value) -> Option<String> {
    item.get("id")
        .and_then(Value::as_u64)
        .map(|id| id.to_string())
        .or_else(|| {
            item.get("full_name")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            item.get("number")
                .and_then(Value::as_u64)
                .map(|n| n.to_string())
        })
}

// ---------------------------------------------------------------------------
// Shared response handling
// ---------------------------------------------------------------------------

/// Decodes a JSON response body, collapsing every parse failure to `invalid-response`.
fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, ProviderError> {
    serde_json::from_slice::<T>(body).map_err(|_| invalid_response())
}

/// Returns a bounded copy of `value` and whether it was truncated, never splitting a character.
fn truncate_text(value: &str, max: usize) -> (String, bool) {
    if value.len() <= max {
        return (value.to_owned(), false);
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    (value[..end].to_owned(), true)
}

fn truncation_marker(kept: usize, total: usize) -> String {
    format!("\n[dekopon: truncated to {kept} bytes of {total}]")
}

fn marked_text(value: &str, max: usize) -> String {
    let (mut text, truncated) = truncate_text(value, max);
    if truncated {
        text.push_str(&truncation_marker(text.len(), value.len()));
    }
    text
}

fn marked_optional(value: Option<&str>, max: usize) -> Value {
    value.map_or(Value::Null, |text| Value::String(marked_text(text, max)))
}

/// Projects an optional free-text field into `(text, truncated)` JSON values.
fn bounded_optional(value: Option<&str>, max: usize) -> (Value, bool) {
    match value {
        Some(text) => {
            let (text, truncated) = truncate_text(text, max);
            (Value::String(text), truncated)
        }
        None => (Value::Null, false),
    }
}

/// Accepts a response timestamp only in its expected bounded shape.
fn timestamp(value: &str) -> Result<&str, ProviderError> {
    if value.is_empty() || value.len() > MAX_TIMESTAMP_BYTES {
        return Err(invalid_response());
    }
    Ok(value)
}

/// Projects an optional response login, bounding it rather than trusting response sizes.
fn login_out(value: Option<&RawUser>) -> Value {
    match value {
        Some(user) if !user.login.is_empty() && user.login.len() <= MAX_LOGIN_OUT_BYTES => {
            Value::String(user.login.clone())
        }
        _ => Value::Null,
    }
}

/// The `user`/`author` object shape GitHub embeds in most resources.
#[derive(Debug, serde::Deserialize)]
struct RawUser {
    login: String,
}

// ---------------------------------------------------------------------------
// Stable errors
// ---------------------------------------------------------------------------

fn invalid_input() -> ProviderError {
    ProviderError::new(
        "invalid-input",
        "input does not match the capability contract",
    )
}

fn invalid_request() -> ProviderError {
    ProviderError::new(
        "invalid-request",
        "could not construct bounded HTTP request",
    )
}

fn no_answer(code: HttpErrorCode, ask_for_less: &str) -> ProviderError {
    let message = match code {
        HttpErrorCode::Timeout => {
            format!("GitHub didn't answer within this call's time limit; {ask_for_less}")
        }
        HttpErrorCode::Dns
        | HttpErrorCode::Connect
        | HttpErrorCode::Tls
        | HttpErrorCode::Protocol => format!("the connection to GitHub failed ({code})"),
        HttpErrorCode::InvalidMethod
        | HttpErrorCode::InvalidUri
        | HttpErrorCode::InvalidHeader
        | HttpErrorCode::RequestTooLarge
        | HttpErrorCode::Denied
        | HttpErrorCode::HostCallLimit
        | HttpErrorCode::ResponseTooLarge
        | HttpErrorCode::Internal => format!("request to GitHub failed ({code})"),
    };
    ProviderError::new("http-failed", message)
}

fn http_failed(code: HttpErrorCode) -> ProviderError {
    no_answer(code, "ask for fewer items or fields")
}

fn write_failed(code: HttpErrorCode) -> ProviderError {
    match code {
        HttpErrorCode::Timeout
        | HttpErrorCode::Protocol
        | HttpErrorCode::ResponseTooLarge
        | HttpErrorCode::Internal => ProviderError::unconfirmed(code),
        HttpErrorCode::Dns
        | HttpErrorCode::Connect
        | HttpErrorCode::Tls
        | HttpErrorCode::InvalidMethod
        | HttpErrorCode::InvalidUri
        | HttpErrorCode::InvalidHeader
        | HttpErrorCode::RequestTooLarge
        | HttpErrorCode::Denied
        | HttpErrorCode::HostCallLimit => http_failed(code),
    }
}

fn invalid_response() -> ProviderError {
    ProviderError::new("invalid-response", "endpoint returned an invalid resource")
}

// ---------------------------------------------------------------------------
// Test support and shared tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod testutil {
    use std::collections::VecDeque;

    use dekopon_provider_sdk::provider::{Header, HttpError, Request, Response};
    use serde_json::Value;

    /// One scripted exchange: assertions to run on the request, then the canned reply.
    pub(crate) struct Step {
        pub check: Box<dyn Fn(&Request)>,
        pub reply: Result<Response, HttpError>,
    }

    pub(crate) fn step(
        check: impl Fn(&Request) + 'static,
        reply: Result<Response, HttpError>,
    ) -> Step {
        Step {
            check: Box::new(check),
            reply,
        }
    }

    /// Builds a scripted send function that fails loudly on any extra or out-of-order request.
    ///
    /// Every request is also held to the guest's constant-header contract: `user-agent` and
    /// `x-github-api-version` present, `authorization` absent — the latter asserted here so no
    /// individual test can forget it.
    pub(crate) fn scripted(steps: Vec<Step>) -> impl FnMut(Request) -> Result<Response, HttpError> {
        let mut steps = steps.into_iter().collect::<VecDeque<_>>();
        move |request: Request| {
            let step = steps.pop_front().expect("unexpected extra HTTP request");
            assert_standard_headers(&request);
            (step.check)(&request);
            step.reply
        }
    }

    pub(crate) fn assert_standard_headers(request: &Request) {
        assert!(
            !request
                .headers
                .iter()
                .any(|header| header.name.eq_ignore_ascii_case("authorization")),
            "guest must never set authorization"
        );
        assert!(
            request
                .headers
                .iter()
                .any(|header| header.name.eq_ignore_ascii_case("user-agent")),
            "user-agent is required by GitHub"
        );
        assert!(
            request.headers.iter().any(|header| header
                .name
                .eq_ignore_ascii_case("x-github-api-version")
                && header.value == b"2022-11-28"),
            "api version pin is required"
        );
    }

    pub(crate) fn json_response(status: u16, body: &Value) -> Result<Response, HttpError> {
        Ok(Response {
            status,
            headers: Vec::new(),
            body: serde_json::to_vec(body).expect("mock body serializes"),
        })
    }

    pub(crate) fn response_with_headers(
        status: u16,
        headers: &[(&str, &str)],
        body: &Value,
    ) -> Result<Response, HttpError> {
        Ok(Response {
            status,
            headers: headers
                .iter()
                .map(|(name, value)| Header::text(*name, *value).expect("mock header"))
                .collect(),
            body: serde_json::to_vec(body).expect("mock body serializes"),
        })
    }

    pub(crate) fn guide_answer(
        request: &Request,
        sha: &str,
        guides: &[(&str, u64)],
    ) -> Result<Response, HttpError> {
        assert_standard_headers(request);
        assert_eq!(accept_of(request), b"application/vnd.github+json");
        if request.method == "GET" {
            return json_response(200, &serde_json::json!({"number":7,"base":{"sha":sha}}));
        }
        assert_eq!(request.method, "POST");
        let body: Value = serde_json::from_slice(&request.body).expect("GraphQL body");
        let mut alias = "";
        let mut repository = serde_json::Map::new();
        for part in body["query"]
            .as_str()
            .expect("query")
            .split(":object(expression:")
        {
            if !alias.is_empty() {
                let expression = serde_json::Deserializer::from_str(part)
                    .into_iter::<String>()
                    .next()
                    .expect("an expression")
                    .expect("one quoted string");
                let path = expression
                    .strip_prefix(&format!("{sha}:"))
                    .expect("asked at the base commit");
                let size = guides.iter().find(|(guide, _)| *guide == path);
                repository.insert(
                    alias.to_owned(),
                    size.map_or(
                        Value::Null,
                        |(_, bytes)| serde_json::json!({"byteSize":bytes}),
                    ),
                );
            }
            alias = part.rsplit([' ', '{']).next().expect("alias");
        }
        json_response(200, &serde_json::json!({"data":{"repository":repository}}))
    }

    pub(crate) fn capability(value: &str) -> dekopon_provider_sdk::CapabilityId {
        value.parse().expect("valid capability fixture")
    }

    pub(crate) fn accept_of(request: &Request) -> Vec<u8> {
        request
            .headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case("accept"))
            .map(|header| header.value.clone())
            .expect("accept header present")
    }
}

#[cfg(test)]
mod tests {
    use dekopon_provider_sdk::provider;
    use dekopon_provider_sdk::provider::HttpErrorCode;
    use dekopon_provider_sdk::{EffectKind, RiskLevel};
    use dekopon_provider_sdk_testkit::{HttpScript, Native};
    use serde_json::{Value, json};

    use super::testutil::{capability, scripted, step};
    use super::{
        GITHUB_API, Gh, HttpError, MAX_MESSAGE_OUT_BYTES, ProviderError, Request, Response,
        graphql_api, invoke_with, logs, truncate_text,
    };

    #[test]
    fn native_lists_keep_sparse_matches_and_count_items_at_the_page_bound() {
        use super::testutil::{json_response, response_with_headers};
        let prefix = "https://api.github.com/repos/octo/hello/pulls?state=open";
        let pull = |number: u64, login: &str| {
            json!({
                "id": number, "number": number, "title": "Ship", "state": "open",
                "user": {"login": login}, "head": {"ref":"topic","sha":"a".repeat(40)},
                "base": {"ref":"main","sha":"b".repeat(40)},
                "created_at":"2026-01-01T00:00:00Z", "updated_at":"2026-01-02T00:00:00Z"
            })
        };
        let input =
            json!({"owner":"octo","repo":"hello","author":"dev","_cli":"number","_cliLimit":2});
        let next = format!("<{prefix}&page=2&per_page=100>; rel=\"next\"");
        let output = invoke_with(&capability("gh.pull-request.list"), input.clone(), scripted(vec![
            step(|request| assert_eq!(request.uri, "https://api.github.com/repos/octo/hello/pulls?state=open&page=1&per_page=100"),
                response_with_headers(200, &[("link", &next)], &json!([pull(1,"other"), pull(2,"dev")]))),
            step(|request| assert_eq!(request.uri, "https://api.github.com/repos/octo/hello/pulls?state=open&page=2&per_page=100"),
                json_response(200, &json!([pull(2,"dev"), pull(3,"dev")]))),
        ])).expect("matching rows across pages");
        assert_eq!(output["pullRequests"].as_array().expect("rows").len(), 2);
        assert_eq!(output["pullRequests"][1]["number"], 3);
        let error = invoke_with(
            &capability("gh.pull-request.list"),
            input.clone(),
            scripted(vec![
                step(
                    move |req| assert_eq!(req.uri, format!("{prefix}&page=1&per_page=100")),
                    response_with_headers(200, &[("link", &next)], &json!([pull(2, "dev")])),
                ),
                step(
                    move |req| assert_eq!(req.uri, format!("{prefix}&page=2&per_page=100")),
                    json_response(502, &json!({})),
                ),
            ]),
        )
        .expect_err("no partial array after upstream failure");
        assert_eq!(error.code(), "unexpected-status");
        let mut steps = Vec::new();
        for page in 1..=10 {
            let next = format!("<{prefix}&page={}&per_page=100>; rel=\"next\"", page + 1);
            steps.push(step(
                move |request| {
                    assert_eq!(request.uri, format!("{prefix}&page={page}&per_page=100"))
                },
                response_with_headers(200, &[("link", &next)], &json!([pull(page, "other")])),
            ));
        }
        let report =
            super::pulls::list(input, &GITHUB_API, &mut scripted(steps)).expect("collected rows");
        assert_eq!(report.value["pullRequests"], json!([]));
        let error = report.failure.expect("list stopped");
        assert_eq!(error.code(), "request-ceiling");
        assert_eq!(
            error.message(),
            "stopped after 10 items; there may be more matches. gh search prs -R octo/hello filters on GitHub's side"
        );
    }

    #[test]
    fn native_sparse_pages_reach_100_matches_or_fail_on_a_later_upstream_error() {
        use super::testutil::{json_response, response_with_headers};
        let prefix = "https://api.github.com/repos/octo/hello/pulls?state=open";
        let pull = |id: u64, author: &str| {
            json!({
                "id":id,"number":id,"title":"Ship","state":"open","user":{"login":author},
                "head":{"ref":"topic","sha":"a".repeat(40)},
                "base":{"ref":"main","sha":"b".repeat(40)},
                "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"
            })
        };
        let link = format!(
            "<{prefix}&page=2&per_page=100>; rel=\"next\", <{prefix}&page=2&per_page=100>; rel=\"last\""
        );
        let first = json!([pull(1, "other"), pull(2, "dev")]);
        let second = std::iter::once(pull(2, "dev"))
            .chain((3..=101).map(|number| pull(number, "dev")))
            .collect::<Vec<_>>();
        let input =
            json!({"owner":"octo","repo":"hello","author":"dev","_cli":"number","_cliLimit":100});
        let result = invoke_with(
            &capability("gh.pull-request.list"),
            input.clone(),
            scripted(vec![
                step(
                    move |request| assert_eq!(request.uri, format!("{prefix}&page=1&per_page=100")),
                    response_with_headers(200, &[("link", &link)], &first),
                ),
                step(
                    move |request| assert_eq!(request.uri, format!("{prefix}&page=2&per_page=100")),
                    json_response(200, &json!(second)),
                ),
            ]),
        )
        .expect("100 distinct author matches across two pages");
        let rows = result["pullRequests"].as_array().expect("rows");
        assert_eq!(rows.len(), 100);
        assert_eq!(rows[0]["number"], 2);
        assert_eq!(rows[99]["number"], 101);
        let error = invoke_with(
            &capability("gh.pull-request.list"),
            input,
            scripted(vec![
                step(
                    move |request| assert_eq!(request.uri, format!("{prefix}&page=1&per_page=100")),
                    response_with_headers(200, &[("link", &link)], &json!([pull(2, "dev")])),
                ),
                step(
                    move |request| assert_eq!(request.uri, format!("{prefix}&page=2&per_page=100")),
                    json_response(502, &json!({})),
                ),
            ]),
        )
        .expect_err("later upstream error must discard staged rows");
        assert_eq!(error.code(), "unexpected-status");
    }

    #[test]
    fn scripted_sparse_author_list_follows_rewritten_link_but_builds_own_page_url() {
        use super::testutil::{json_response, response_with_headers};
        let prefix = "https://api.github.com/repos/octo/hello/pulls?state=open";
        let pull = |number, login| {
            json!({
                "id":number,"number":number,"title":"Ship","state":"open","user":{"login":login},
                "head":{"ref":"topic","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)},
                "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"
            })
        };
        let result = invoke_with(&capability("gh.pull-request.list"),
            json!({"owner":"octo","repo":"hello","author":"dev","_cli":"number","_cliLimit":2}),
            scripted(vec![
                step(move |request| assert_eq!(request.uri, format!("{prefix}&page=1&per_page=100")),
                    response_with_headers(200, &[("link", "<https://api.github.com/repositories/1234/pulls?state=open&page=2>; rel=\"next\", <https://api.github.com/repositories/1234/pulls?state=open&page=3>; rel=\"last\"")],
                        &json!([pull(1,"other"),pull(2,"dev")]))),
                step(move |request| assert_eq!(request.uri, format!("{prefix}&page=2&per_page=100")),
                    json_response(200, &json!([pull(3,"dev")]))),
            ])).expect("both sparse pages complete");
        assert_eq!(result["pullRequests"].as_array().expect("rows").len(), 2);
        assert_eq!(result["pullRequests"][0]["number"], 2);
        assert_eq!(result["pullRequests"][1]["number"], 3);
    }

    #[test]
    fn native_second_page_with_consistent_prev_and_last_exhausts_short() {
        use super::testutil::response_with_headers;
        let path = "https://api.github.com/repos/octo/hello/issues?state=open";
        let issue = |number| {
            json!({"id":number,"number":number,"title":"Fix","state":"open",
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"})
        };
        let next = format!(
            "<{path}&page=2&per_page=100>; rel=\"next\", <{path}&page=2&per_page=100>; rel=\"last\""
        );
        let exhausted = format!(
            "<{path}&page=1&per_page=100>; rel=\"prev\", <{path}&page=2&per_page=100>; rel=\"last\""
        );
        let result = invoke_with(
            &capability("gh.issue.list"),
            json!({"owner":"octo","repo":"hello","_cli":"number","_cliLimit":100}),
            scripted(vec![
                step(
                    move |request| assert_eq!(request.uri, format!("{path}&page=1&per_page=100")),
                    response_with_headers(200, &[("link", &next)], &json!([issue(1)])),
                ),
                step(
                    move |request| assert_eq!(request.uri, format!("{path}&page=2&per_page=100")),
                    response_with_headers(200, &[("link", &exhausted)], &json!([issue(2)])),
                ),
            ]),
        )
        .expect("valid last-page metadata is exhaustion");
        assert_eq!(result["issues"].as_array().expect("rows").len(), 2);
        assert_eq!(result["issues"][1]["number"], 2);
    }

    #[test]
    fn native_link_without_next_ends_collection() {
        let path = "https://api.github.com/repos/octo/hello/issues?state=open";
        let issue = json!([{"id":1,"number":1,"title":"Fix","state":"open",
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"}]);
        let native = Native::<Gh>::new().http(HttpScript::new(
            "api.github.com",
            "GET",
            Response {
                status: 200,
                headers: vec![
                    super::Header::text(
                        "link",
                        format!("<{path}&page=3&per_page=100>; rel=\"last\""),
                    )
                    .expect("fixture link"),
                ],
                body: issue.to_string().into_bytes(),
            },
        ));
        let output = native.call(
            "gh.issue.list",
            &json!({"owner":"octo","repo":"hello","_cliOutput":"number","_cliLimit":30})
                .to_string(),
        );
        assert_eq!(output.status, 0, "{}", output.stderr);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).expect("JSON"),
            json!([{"number":1}])
        );
        let sent = native.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].uri, format!("{path}&page=1&per_page=100"));
        assert!(
            sent[0]
                .headers
                .iter()
                .all(|header| !header.name.eq_ignore_ascii_case("authorization"))
        );
    }

    #[test]
    fn native_a_limit_of_one_requests_one_row() {
        let path = "https://api.github.com/repos/octo/hello/pulls?state=open";
        let pull = json!([{"id":1,"number":1,"title":"Ship","state":"open",
            "head":{"ref":"topic","sha":"a".repeat(40)},"base":{"ref":"main","sha":"b".repeat(40)},
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"}]);
        let native = Native::<Gh>::new().http(HttpScript::new(
            "api.github.com",
            "GET",
            Response {
                status: 200,
                headers: vec![
                    super::Header::text(
                        "link",
                        format!("<{path}&page=2&per_page=1>; rel=\"next\""),
                    )
                    .expect("fixture link"),
                ],
                body: pull.to_string().into_bytes(),
            },
        ));
        let output = native.call(
            "gh.pull-request.list",
            &json!({"owner":"octo","repo":"hello","_cliOutput":"number","_cliLimit":1}).to_string(),
        );
        assert_eq!(output.status, 0, "{}", output.stderr);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).expect("JSON"),
            json!([{"number":1}])
        );
        let sent = native.requests();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].uri, format!("{path}&page=1&per_page=1"));
        assert!(
            sent[0]
                .headers
                .iter()
                .all(|header| !header.name.eq_ignore_ascii_case("authorization"))
        );
    }

    #[test]
    fn native_an_author_filtered_list_pages_at_100_even_at_a_limit_of_one() {
        use super::testutil::{json_response, response_with_headers};
        let prefix = "https://api.github.com/repos/octo/hello/pulls?state=open";
        let pull = |number: u64, login: &str| {
            json!({
                "id": number, "number": number, "title": "Ship", "state": "open",
                "user": {"login": login}, "head": {"ref":"topic","sha":"a".repeat(40)},
                "base": {"ref":"main","sha":"b".repeat(40)},
                "created_at":"2026-01-01T00:00:00Z", "updated_at":"2026-01-02T00:00:00Z"
            })
        };
        let next = format!("<{prefix}&page=2&per_page=100>; rel=\"next\"");
        let output = invoke_with(
            &capability("gh.pull-request.list"),
            json!({"owner":"octo","repo":"hello","author":"dev","_cli":"number","_cliLimit":1}),
            scripted(vec![
                step(
                    move |request| assert_eq!(request.uri, format!("{prefix}&page=1&per_page=100")),
                    response_with_headers(200, &[("link", &next)], &json!([pull(1, "other")])),
                ),
                step(
                    move |request| assert_eq!(request.uri, format!("{prefix}&page=2&per_page=100")),
                    json_response(200, &json!([pull(2, "dev")])),
                ),
            ]),
        )
        .expect("the match on the second page");
        let rows = output["pullRequests"].as_array().expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["number"], 2);
    }

    #[test]
    fn native_a_page_with_more_rows_than_its_per_page_is_an_invalid_response() {
        let pull = |number: u64| {
            json!({
                "id": number, "number": number, "title": "Ship", "state": "open",
                "head": {"ref":"topic","sha":"a".repeat(40)},
                "base": {"ref":"main","sha":"b".repeat(40)},
                "created_at":"2026-01-01T00:00:00Z", "updated_at":"2026-01-02T00:00:00Z"
            })
        };
        let error = invoke_with(
            &capability("gh.pull-request.list"),
            json!({"owner":"octo","repo":"hello","_cli":"number","_cliLimit":1}),
            scripted(vec![step(
                |request| {
                    assert_eq!(
                        request.uri,
                        "https://api.github.com/repos/octo/hello/pulls?state=open&page=1&per_page=1"
                    )
                },
                super::testutil::json_response(200, &json!([pull(1), pull(2)])),
            )]),
        )
        .expect_err("two rows answer a one-row page");
        assert_eq!(error.code(), "invalid-response");
    }

    #[test]
    fn native_cli_limit_over_100_never_calls_http() {
        for id in ["gh.pull-request.list", "gh.issue.list", "gh.repo.list"] {
            let input = if id == "gh.repo.list" {
                json!({"owner":"octo","_cliLimit":101})
            } else {
                json!({"owner":"octo","repo":"hello","_cliLimit":101})
            };
            let error = invoke_with(&capability(id), input, |_| {
                unreachable!("invalid limit must not call HTTP")
            })
            .expect_err("CLI limit over 100");
            assert_eq!(error.code(), "invalid-input", "{id}");
        }
    }

    #[test]
    fn native_cli_limit_100_stops_at_100_before_an_advertised_next_page() {
        let rows = (1..=100)
            .map(|number| {
                json!({
                    "id": number, "number": number, "title": "Ship", "state":"open",
                    "head":{"ref":"topic","sha":"a".repeat(40)},
                    "base":{"ref":"main","sha":"b".repeat(40)},
                    "created_at":"2026-01-01T00:00:00Z", "updated_at":"2026-01-02T00:00:00Z"
                })
            })
            .collect::<Vec<_>>();
        let mut stdout = Vec::new();
        let input = serde_json::from_value(
            json!({"owner":"octo","repo":"hello","_cliOutput":"number","_cliLimit":100}),
        )
        .unwrap();
        super::report::STDERR.with_borrow_mut(String::clear);
        let page = super::testutil::response_with_headers(
            200,
            &[("link", "<bad>; rel=\"next\"")],
            &json!(rows),
        );
        let settings =
            serde_json::from_value(json!({"baseUrl":"https://example.test/gh"})).unwrap();
        let mut send = scripted(vec![step(
            |request| {
                assert_eq!(
                    request.uri,
                    "https://example.test/gh/repos/octo/hello/pulls?state=open&page=1&per_page=100"
                )
            },
            page,
        )]);
        crate::typed::PrList::run_with(input, &settings, &mut send, &mut stdout)
            .expect("limit stops before another request");
        assert_eq!(
            serde_json::from_slice::<Vec<Value>>(&stdout).unwrap().len(),
            100
        );
        super::report::STDERR
            .with_borrow(|note| assert_eq!(note, "showing the first 100; there are more\n"));
    }

    #[test]
    fn manifest_covers_the_full_designed_surface() {
        let manifest = provider::manifest::<Gh>().expect("manifest");
        assert_eq!(manifest.id.as_str(), "gh");
        assert_eq!(manifest.capabilities.len(), 50);

        let external_writes = manifest
            .capabilities
            .iter()
            .filter(|capability| capability.effect == EffectKind::ExternalWrite)
            .map(|capability| capability.id.as_str().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            external_writes,
            vec![
                "gh.cache.delete",
                "gh.workflow.disable",
                "gh.workflow.enable",
                "gh.workflow.run",
                "gh.run.delete",
                "gh.run.rerun",
                "gh.run.force-cancel",
                "gh.run.cancel",
                "gh.content.write",
                "gh.branch.create",
                "gh.commit.create",
                "gh.pull-request.create",
                "gh.pull-request.label-add",
                "gh.pull-request.label-remove",
                "gh.pull-request.approve",
                "gh.pull-request.comment",
                "gh.pull-request.request-changes",
                "gh.issue.comment",
                "gh.issue.comment-edit",
                "gh.issue.comment-delete",
                "gh.issue.comment-edit-or-create",
                "gh.pull-request.merge",
                "gh.graphql.execute",
            ]
        );

        for capability in &manifest.capabilities {
            assert_eq!(
                capability.input_schema["type"], "object",
                "{}",
                capability.id
            );
            assert_eq!(
                capability.input_schema["additionalProperties"],
                json!(false),
                "{}",
                capability.id
            );
            // No passthrough capability wears the gh costume.
            assert!(
                !capability.id.as_str().starts_with("gh.api"),
                "{}",
                capability.id
            );
        }

        let high_risk = manifest
            .capabilities
            .iter()
            .filter(|capability| capability.risk == RiskLevel::High)
            .map(|capability| capability.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            high_risk,
            vec![
                "gh.workflow.run",
                "gh.branch.create",
                "gh.commit.create",
                "gh.pull-request.create",
                "gh.pull-request.approve",
                "gh.pull-request.merge",
                "gh.graphql.execute",
            ]
        );
    }

    #[test]
    fn typed_manifest_preserves_all_operation_descriptions() {
        let typed = provider::manifest::<Gh>().expect("typed manifest");
        for previous in super::capabilities().expect("valid capability ids") {
            let current = typed
                .capabilities
                .iter()
                .find(|capability| capability.id == previous.id)
                .expect("every current capability is declared");
            assert_eq!(current.description, previous.description, "{}", previous.id);
            assert_ne!(current.description, previous.id.as_str());
        }
    }

    fn repo_reply() -> Response {
        Response {
            status: 200,
            headers: Vec::new(),
            body: json!({"name":"hello","private":false,"default_branch":"main","fork":false,"updated_at":"2026-01-01T00:00:00Z"})
                .to_string()
                .into_bytes(),
        }
    }

    #[test]
    fn base_url_setting_replaces_the_github_origin_and_fails_closed() {
        let repo = json!({"owner": "octo", "repo": "hello"}).to_string();
        for (settings, host, uri) in [
            (
                None,
                "api.github.com",
                "https://api.github.com/repos/octo/hello",
            ),
            (
                Some(json!({})),
                "api.github.com",
                "https://api.github.com/repos/octo/hello",
            ),
            (
                Some(json!({"baseUrl": "https://ghe.example.test/api/v3/"})),
                "ghe.example.test",
                "https://ghe.example.test/api/v3/repos/octo/hello",
            ),
        ] {
            let mut native = Native::<Gh>::new().http(HttpScript::new(host, "GET", repo_reply()));
            if let Some(settings) = settings.clone() {
                native = native.settings(settings);
            }
            let output = native.call("gh.repo.read", &repo);
            assert_eq!(output.status, 0, "{settings:?}: {}", output.stderr);
            let sent = native.requests();
            assert_eq!(sent.len(), 1, "{settings:?}");
            assert_eq!(sent[0].uri, uri, "{settings:?}");
        }
        for settings in [
            json!({"baseUrl": "https://api.github.com?x=1"}),
            json!({"baseUrl": "https://user@api.github.com"}),
            json!({"baseUrl": "https://api.github.com/#top"}),
            json!({"baseUrl": "ftp://api.github.com"}),
            json!({"baseUrl": "api.github.com"}),
            json!({"baseUrl": "https://"}),
            json!({"baseUrl": 443}),
        ] {
            let native = Native::<Gh>::new()
                .settings(settings.clone())
                .http(HttpScript::new("api.github.com", "GET", repo_reply()));
            let output = native.call("gh.repo.read", &repo);
            assert_ne!(output.status, 0, "accepted {settings}");
            assert!(
                output.stderr.contains("settings"),
                "{settings}: {}",
                output.stderr
            );
            assert!(native.requests().is_empty(), "{settings}");
        }
        let native =
            Native::<Gh>::new().http(HttpScript::new("api.github.com", "GET", repo_reply()));
        let output = native.call(
            "gh.repo.read",
            &json!({"owner": "octo", "repo": "hello", "endpoint": "http://127.0.0.1:43123"})
                .to_string(),
        );
        assert_ne!(output.status, 0, "a model-supplied endpoint is refused");
        assert!(native.requests().is_empty());
    }

    #[test]
    fn unknown_settings_are_refused_by_the_names_of_their_keys_before_any_request() {
        for (capability, input) in [
            ("gh.repo.read", json!({"owner": "octo", "repo": "hello"})),
            (
                "gh.graphql.execute",
                json!({"query": "{ viewer { login } }"}),
            ),
        ] {
            let native = Native::<Gh>::new()
                .settings(json!({"pins": {"app": "private value"}, "endpoint": null}))
                .http(HttpScript::new("api.github.com", "GET", repo_reply()));
            let output = native.call(capability, &input.to_string());
            assert_eq!(output.status, 1, "{capability}");
            assert_eq!(
                output.stderr,
                "providerSettings.gh has unknown keys: `endpoint`, `pins`; it takes only `baseUrl`\n",
                "{capability}"
            );
            assert!(native.requests().is_empty(), "{capability}");
        }
    }

    #[test]
    fn no_capability_schema_names_an_origin() {
        let manifest = provider::manifest::<Gh>().expect("manifest");
        assert_eq!(manifest.capabilities.len(), 50);
        for capability in &manifest.capabilities {
            let properties = capability.input_schema["properties"]
                .as_object()
                .expect("object schema");
            for name in properties.keys() {
                let lower = name.to_ascii_lowercase();
                assert!(
                    !lower.contains("endpoint") && !lower.contains("url"),
                    "{} carries {name}",
                    capability.id
                );
            }
        }
    }

    #[test]
    fn unknown_capabilities_are_rejected_without_http() {
        let error = invoke_with(&capability("gh.api.get"), json!({}), |_| {
            unreachable!("unknown capability must not call HTTP")
        })
        .expect_err("unknown capability fails");
        assert_eq!(error.code(), "unknown-capability");
    }

    #[test]
    fn transport_failures_never_expose_host_detail() {
        let error = invoke_with(
            &capability("gh.repo.read"),
            json!({"owner": "octo", "repo": "hello"}),
            scripted(vec![step(
                |_| {},
                Err(HttpError {
                    code: HttpErrorCode::Denied,
                    message: "secret internal path and header detail".to_owned(),
                }),
            )]),
        )
        .expect_err("host denial fails the invocation");
        assert_eq!(error.code(), "http-failed");
        assert_eq!(error.message(), "request to GitHub failed (denied)");
    }

    const CODES: [HttpErrorCode; 13] = [
        HttpErrorCode::InvalidMethod,
        HttpErrorCode::InvalidUri,
        HttpErrorCode::InvalidHeader,
        HttpErrorCode::RequestTooLarge,
        HttpErrorCode::Denied,
        HttpErrorCode::HostCallLimit,
        HttpErrorCode::Dns,
        HttpErrorCode::Connect,
        HttpErrorCode::Tls,
        HttpErrorCode::Timeout,
        HttpErrorCode::Protocol,
        HttpErrorCode::ResponseTooLarge,
        HttpErrorCode::Internal,
    ];

    fn unanswered(code: HttpErrorCode) -> Result<Response, HttpError> {
        Err(HttpError {
            code,
            message: "secret host detail".to_owned(),
        })
    }

    fn read_words(code: HttpErrorCode, ask_for_less: &str) -> String {
        match code.as_str() {
            "timeout" => {
                format!("GitHub didn't answer within this call's time limit; {ask_for_less}")
            }
            kind @ ("dns" | "connect" | "tls" | "protocol") => {
                format!("the connection to GitHub failed ({kind})")
            }
            kind => format!("request to GitHub failed ({kind})"),
        }
    }

    fn api_graphql(
        query: &str,
        send: &mut dyn FnMut(Request) -> Result<Response, HttpError>,
    ) -> ProviderError {
        graphql_api::execute(json!({"query":query}), &GITHUB_API, send, &mut Vec::new())
            .expect_err("no answer")
    }

    #[test]
    fn a_read_that_got_no_answer_names_the_reason_and_a_timeout_asks_for_less() {
        const API: &str = "https://api.github.com";
        const FEWER: &str = "ask for fewer items or fields";
        type Read = fn(&mut dyn FnMut(Request) -> Result<Response, HttpError>) -> ProviderError;
        let reads: [(&str, &str, Read); 5] = [
            ("/repos/octo/hello", FEWER, |send| {
                invoke_with(
                    &capability("gh.repo.read"),
                    json!({"owner":"octo","repo":"hello"}),
                    send,
                )
                .expect_err("no answer")
            }),
            ("/repos/octo/hello", FEWER, |send| {
                invoke_with(
                    &capability("gh.run.read"),
                    json!({"owner":"octo","repo":"hello","runId":7}),
                    send,
                )
                .expect_err("no answer")
            }),
            ("/graphql", FEWER, |send| {
                invoke_with(
                    &capability("gh.issue.comment-delete"),
                    json!({"owner":"octo","repo":"hello","number":7}),
                    send,
                )
                .expect_err("no answer")
            }),
            ("/graphql", FEWER, |send| {
                api_graphql("{ viewer { login } }", send)
            }),
            (
                "/repos/octo/hello",
                "ask for one job with --job ID",
                |send| {
                    logs::execute(
                        json!({"owner":"octo","repo":"hello","runId":7,"mode":"all"}),
                        &GITHUB_API,
                        send,
                        &mut Vec::new(),
                    )
                    .expect_err("no answer")
                },
            ),
        ];
        for code in CODES {
            for (path, less, read) in &reads {
                let mut sent = Vec::new();
                let error = read(&mut |request| {
                    super::testutil::assert_standard_headers(&request);
                    sent.push(request.uri);
                    unanswered(code)
                });
                assert_eq!(sent, [format!("{API}{path}")]);
                assert_eq!(error.message(), read_words(code, less));
                assert_eq!(error.code(), "http-failed");
                assert_eq!(provider::Failure::code(&error).status().get(), 3);
            }
        }
    }

    #[test]
    fn a_write_that_got_no_answer_may_have_gone_through_unless_it_was_never_sent() {
        let sha = "a".repeat(40);
        let pull = json!({
            "number":7,"node_id":"PR_seven","title":"Ship","state":"open","draft":false,"merged":false,
            "head":{"ref":"topic","sha":sha},"base":{"ref":"main","sha":"b".repeat(40)},
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-02T00:00:00Z"
        });
        let approval = json!({"data":{"repository":{"pullRequest":{
            "id":"PR_seven","number":7,"state":"OPEN","isDraft":false,"headRefOid":sha
        }}}});
        let comments = |nodes: Value| {
            json!({"data":{"viewer":{"login":"octo"},"repository":{"issueOrPullRequest":{
                "id":"I_seven","comments":{"nodes":nodes,"pageInfo":{"hasPreviousPage":false,"startCursor":null}}
            }}}})
        };
        let own = comments(json!([{"id":"C_one","author":{"login":"octo"}}]));
        let run = json!({
            "id":7,"run_attempt":1,"head_sha":sha,"status":"in_progress","conclusion":null,"event":"push",
            "path":".github/workflows/ci.yml","name":"CI","display_title":"CI","workflow_id":9,"html_url":"https://github.com/octo/hello/actions/runs/7"
        });
        let target = |extra: Value| {
            let mut input = json!({"owner":"octo","repo":"hello"});
            let fields = input.as_object_mut().expect("object");
            fields.extend(extra.as_object().expect("object").clone());
            input
        };
        let numbered = |body: &str| target(json!({"number":7,"body":body}));
        let writes = [
            ("gh.issue.comment", numbered("hi"), vec![]),
            (
                "gh.pull-request.comment",
                numbered("hi"),
                vec![pull.clone()],
            ),
            (
                "gh.pull-request.merge",
                target(json!({"number":7,"mergeMethod":"squash"})),
                vec![pull.clone()],
            ),
            (
                "gh.pull-request.approve",
                target(json!({"number":7})),
                vec![approval],
            ),
            ("gh.issue.comment-edit", numbered("hi"), vec![own.clone()]),
            (
                "gh.issue.comment-delete",
                target(json!({"number":7})),
                vec![own],
            ),
            (
                "gh.issue.comment-edit-or-create",
                numbered("hi"),
                vec![comments(json!([]))],
            ),
            (
                "gh.run.cancel",
                target(json!({"runId":7})),
                vec![
                    json!({"id":42}),
                    run.clone(),
                    json!({"workflow_runs":[run]}),
                ],
            ),
            (
                "gh.branch.create",
                target(json!({"name":"topic","from":sha})),
                vec![],
            ),
        ];
        let check = |error: &ProviderError, code: HttpErrorCode, name: &str| {
            let status = provider::Failure::code(error).status().get();
            if matches!(
                code.as_str(),
                "timeout" | "protocol" | "response-too-large" | "internal"
            ) {
                assert_eq!(
                    error.message(),
                    format!("write outcome is unknown, read state first ({code})"),
                    "{name}"
                );
                assert_eq!(status, 5, "{name}");
            } else {
                assert_eq!(error.message(), read_words(code, ""), "{name}");
                assert_eq!(status, 3, "{name}");
            }
        };
        for code in CODES {
            for (name, input, reads) in &writes {
                let mut sent = 0;
                let error = invoke_with(&capability(name), input.clone(), |request| {
                    super::testutil::assert_standard_headers(&request);
                    sent += 1;
                    match reads.get(sent - 1) {
                        Some(body) => super::testutil::json_response(200, body),
                        None => {
                            assert_ne!(request.method, "GET", "{name}");
                            unanswered(code)
                        }
                    }
                })
                .expect_err("no answer");
                assert_eq!(sent, reads.len() + 1, "{name}: {}", error.message());
                check(&error, code, name);
            }
            let mut sent = 0;
            let error = api_graphql(
                "mutation { addStar(input:{}) { clientMutationId } }",
                &mut |_| {
                    sent += 1;
                    unanswered(code)
                },
            );
            assert_eq!(sent, 1);
            check(&error, code, "gh api graphql");
        }
    }

    #[test]
    fn rate_limit_discrimination_follows_the_remaining_header() {
        for (status, headers, expected) in [
            (
                403_u16,
                vec![("x-ratelimit-remaining", "0")],
                "rate-limited",
            ),
            (403, vec![("x-ratelimit-remaining", "12")], "forbidden"),
            (403, vec![], "forbidden"),
            (401, vec![], "unauthorized"),
            (429, vec![], "rate-limited"),
            (422, vec![], "unprocessable"),
            (404, vec![], "not-found"),
            (500, vec![], "unexpected-status"),
        ] {
            let error = invoke_with(
                &capability("gh.repo.read"),
                json!({"owner": "octo", "repo": "hello"}),
                scripted(vec![step(
                    |_| {},
                    super::testutil::response_with_headers(status, &headers, &json!({})),
                )]),
            )
            .expect_err("non-200 fails");
            assert_eq!(error.code(), expected, "status {status}");
        }
    }

    fn assert_native_rate_limit(status: u16, headers: &[(&str, &str)], message: &str) {
        let error = invoke_with(
            &capability("gh.repo.read"),
            json!({"owner": "octo", "repo": "hello"}),
            scripted(vec![step(
                |request| {
                    assert_eq!(request.method, "GET");
                    assert_eq!(request.uri, "https://api.github.com/repos/octo/hello");
                    assert!(
                        !request
                            .headers
                            .iter()
                            .any(|header| header.name.eq_ignore_ascii_case("authorization"))
                    );
                },
                super::testutil::response_with_headers(
                    status,
                    headers,
                    &json!({"message":"untrusted response body"}),
                ),
            )]),
        )
        .expect_err("GitHub refuses the request");
        assert_eq!(error.code(), "rate-limited");
        assert_eq!(provider::Failure::code(&error).status().get(), 75);
        assert_eq!(
            error.message(),
            format!("HTTP {status}: {message} Every agent on this login shares it.")
        );
        assert!(error.message().len() <= MAX_MESSAGE_OUT_BYTES);
    }

    const GITHUB_DATE: (&str, &str) = ("Date", "Sun, 22 Nov 2026 19:23:42 GMT");
    const RESET: (&str, &str) = ("x-ratelimit-reset", "1795375700");
    const EXHAUSTED: (&str, &str) = ("x-ratelimit-remaining", "0");
    const MINUTE_FALLBACK: &str =
        "GitHub is throttling this login. It asks for at least one minute before the next request.";

    #[test]
    fn native_retry_after_on_403_reports_throttling_without_primary_exhaustion() {
        assert_native_rate_limit(
            403,
            &[("Retry-After", "60")],
            "GitHub is throttling this login. Wait 60 s before the next request.",
        );
    }

    #[test]
    fn native_retry_after_on_429_takes_precedence_over_the_primary_reset() {
        assert_native_rate_limit(
            429,
            &[
                ("Retry-After", "60"),
                EXHAUSTED,
                RESET,
                GITHUB_DATE,
                ("x-ratelimit-resource", "core"),
            ],
            "GitHub is throttling this login (core bucket). Wait 60 s before the next request.",
        );
    }

    #[test]
    fn native_exhausted_quota_uses_github_date_for_the_refill_countdown() {
        assert_native_rate_limit(
            403,
            &[
                EXHAUSTED,
                RESET,
                GITHUB_DATE,
                ("x-ratelimit-resource", "core"),
                ("x-ratelimit-limit", "5000"),
            ],
            "GitHub API quota used up for this login (core bucket, limit 5000). It refills at 19:28:20Z, in 4m 38s.",
        );
    }

    #[test]
    fn native_rate_limiting_without_retry_after_or_primary_reset_gives_the_one_minute_fallback() {
        assert_native_rate_limit(429, &[], MINUTE_FALLBACK);
    }

    #[test]
    fn native_exhausted_quota_without_github_date_uses_the_one_minute_fallback() {
        assert_native_rate_limit(403, &[EXHAUSTED, RESET], MINUTE_FALLBACK);
    }

    #[test]
    fn native_a_past_or_current_reset_refills_now() {
        for date in [
            "Sun, 22 Nov 2026 19:28:20 GMT",
            "Sun, 22 Nov 2026 19:29:00 GMT",
        ] {
            assert_native_rate_limit(
                403,
                &[EXHAUSTED, RESET, ("date", date)],
                "GitHub API quota used up for this login. It refills now.",
            );
        }
    }

    #[test]
    fn native_exhausted_search_quota_names_the_search_bucket_and_its_limit() {
        assert_native_rate_limit(
            429,
            &[
                EXHAUSTED,
                RESET,
                ("date", "Sun, 22 Nov 2026 19:28:12 GMT"),
                ("x-ratelimit-resource", "search"),
                ("x-ratelimit-limit", "30"),
            ],
            "GitHub API quota used up for this login (search bucket, limit 30). It refills at 19:28:20Z, in 8s.",
        );
    }

    #[test]
    fn native_unparsable_rate_limit_headers_fall_through_without_echoing_values() {
        assert_native_rate_limit(403, &[("retry-after", "private text")], MINUTE_FALLBACK);
        assert_native_rate_limit(
            403,
            &[
                ("retry-after", "+60"),
                EXHAUSTED,
                RESET,
                GITHUB_DATE,
                ("x-ratelimit-resource", "private text"),
                ("x-ratelimit-limit", "secret"),
            ],
            "GitHub API quota used up for this login. It refills at 19:28:20Z, in 4m 38s.",
        );
        for headers in [
            [
                EXHAUSTED,
                ("x-ratelimit-reset", "18446744073709551615"),
                GITHUB_DATE,
            ],
            [EXHAUSTED, RESET, ("date", "private text")],
            [
                ("x-ratelimit-remaining", "private text"),
                RESET,
                GITHUB_DATE,
            ],
        ] {
            assert_native_rate_limit(429, &headers, MINUTE_FALLBACK);
        }
    }

    #[test]
    fn malformed_bodies_are_invalid_response() {
        let error = invoke_with(
            &capability("gh.repo.read"),
            json!({"owner": "octo", "repo": "hello"}),
            scripted(vec![step(|_| {}, {
                Ok(Response {
                    status: 200,
                    headers: Vec::new(),
                    body: b"not json".to_vec(),
                })
            })]),
        )
        .expect_err("malformed body fails");
        assert_eq!(error.code(), "invalid-response");
    }

    #[test]
    fn input_grammar_failures_never_reach_http() {
        for (capability_id, input) in [
            ("gh.repo.read", json!({"owner": "-bad", "repo": "x"})),
            ("gh.repo.read", json!({"owner": "a--b", "repo": "x"})),
            ("gh.repo.read", json!({"owner": "octo", "repo": ".."})),
            ("gh.release.list", json!({"owner":"o","repo":".."})),
            ("gh.release.list", json!({"owner":"o","repo":"r","limit":0})),
            (
                "gh.release.list",
                json!({"owner":"o","repo":"r","limit":101}),
            ),
            ("gh.release.list", json!({"owner":"o","repo":"r","page":2})),
            (
                "gh.pull-request.read",
                json!({"owner": "octo", "repo": "x", "number": 0}),
            ),
            (
                "gh.pull-request.read",
                json!({"owner": "octo", "repo": "x", "number": 1_000_001}),
            ),
            (
                "gh.content.read",
                json!({"owner": "octo", "repo": "x", "path": "a/../b"}),
            ),
            (
                "gh.content.read",
                json!({"owner": "octo", "repo": "x", "path": "/leading"}),
            ),
            (
                "gh.content.read",
                json!({"owner": "octo", "repo": "x", "path": "."}),
            ),
            (
                "gh.content.read",
                json!({"owner": "octo", "repo": "x", "path": "src/"}),
            ),
            (
                "gh.commit.read",
                json!({"owner": "octo", "repo": "x", "ref": "-rev"}),
            ),
            (
                "gh.commit.read",
                json!({"owner": "octo", "repo": "x", "ref": "a//b"}),
            ),
            (
                "gh.pull-request.approve",
                json!({"owner": "octo", "repo": "x", "number": 1, "expectedHeadSha": "short"}),
            ),
            (
                "gh.pull-request.comment",
                json!({"owner": "octo", "repo": "x", "number": 1, "body": ""}),
            ),
            (
                "gh.pull-request.list",
                json!({"owner": "octo", "repo": "x", "page": 51}),
            ),
            (
                "gh.pull-request.list",
                json!({"owner": "octo", "repo": "x", "state": "unknown"}),
            ),
            ("gh.user.read", json!({"login": "bad login"})),
            (
                "gh.repo.read",
                json!({"owner": "octo", "repo": "x", "extra": true}),
            ),
        ] {
            let error = invoke_with(&capability(capability_id), input.clone(), |_| {
                unreachable!("invalid input must not call HTTP: {capability_id} {input}")
            })
            .expect_err("invalid input fails");
            assert_eq!(error.code(), "invalid-input", "{capability_id} {input}");
        }
    }

    #[test]
    fn truncation_is_exact_and_character_safe() {
        let (text, truncated) = truncate_text("abcdef", 6);
        assert_eq!((text.as_str(), truncated), ("abcdef", false));
        let (text, truncated) = truncate_text("abcdefg", 6);
        assert_eq!((text.as_str(), truncated), ("abcdef", true));
        // A four-byte scalar straddling the boundary is dropped whole.
        let (text, truncated) = truncate_text("abcd😀", 6);
        assert_eq!((text.as_str(), truncated), ("abcd", true));
    }
}

dekopon_provider_sdk::skills!("gh-content-write/SKILL.md", "gh-red-check/SKILL.md");
