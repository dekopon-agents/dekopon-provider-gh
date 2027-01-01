use dekopon_provider_sdk::provider::{self, Capability, Http, Proposal, Settings, Stdout};
use dekopon_provider_sdk::{EffectKind, RiskLevel};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Write};

use crate::{Gh, GhSettings, error::ProviderError};

#[derive(Debug)]
enum SchemaError {
    InvalidId(crate::CapabilityIdError),
    Missing(&'static str),
    NotObject,
}

impl SchemaError {
    fn reject(self) -> Schema {
        let reason = match self {
            Self::InvalidId(error) => format!("Invalid gh capability ID: {error}"),
            Self::Missing(id) => format!("Missing gh capability: {id}"),
            Self::NotObject => "Invalid gh input schema, expected an object".into(),
        };
        schemars::json_schema!({"not": {}, "description": reason})
    }
}

fn declared_schema(id: &'static str) -> Result<Value, SchemaError> {
    crate::capabilities()
        .map_err(SchemaError::InvalidId)?
        .into_iter()
        .find(|c| c.id.as_str() == id)
        .map(|c| c.input_schema)
        .ok_or(SchemaError::Missing(id))
}

fn input_schema(value: Value) -> Schema {
    match value {
        Value::Object(properties) => properties.into(),
        _ => SchemaError::NotObject.reject(),
    }
}

fn rest_api(id: &str) -> bool {
    use crate::ids::*;
    matches!(id, USER_SELF_READ | USER_READ | BRANCH_READ | COMMIT_READ)
}

fn valid_output(id: &str, input: &Value) -> bool {
    if id == crate::ids::USER_SELF_READ
        && !input
            .as_object()
            .is_some_and(|obj| obj.keys().all(|key| key == "_cliJq"))
    {
        return false;
    }
    let fields = input.get("_cliOutput");
    input.get("_cliJq").is_none_or(|expr| {
        expr.is_string()
            && (rest_api(id)
                || fields
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()))
    }) && input.get("_cli").is_none()
        && crate::output::validate_selection(id, fields, input.get("_cliKind")).is_ok()
}

macro_rules! capability {
    ($name:ident, $input:ident, $id:expr, $short:expr, $description:expr, $handler:path $(=> $operation:path)?, $effect:expr, $risk:expr) => {
        #[derive(Serialize)]
        #[serde(transparent)]
        pub struct $input(Value);
        impl<'de> Deserialize<'de> for $input {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let input = Value::deserialize(deserializer)?;
                if !valid_output($id, &input) {
                    return Err(serde::de::Error::custom("invalid gh output selection"));
                }
                Ok(Self(input))
            }
        }
        impl JsonSchema for $input {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($input).into()
            }
            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                let mut schema = match declared_schema($id) {
                    Ok(schema) => schema,
                    Err(error) => return error.reject(),
                };
                if matches!($id, "gh.auth.status" | "gh.pull-request.list" | "gh.pull-request.read" | "gh.pull-request.read-linked" | "gh.issue.list" | "gh.issue.read" | "gh.repo.read" | "gh.repo.list" | crate::ids::RELEASE_LIST | "gh.content.read" | "gh.search.prs" | "gh.search.issues" | "gh.search.repos" | "gh.search.code" | "gh.search.commits" | "gh.pull-request.status" | "gh.pull-request.diff") {
                    schema["properties"]["_cliOutput"] = serde_json::json!({"type": "string", "maxLength": crate::output::selection_limit($id)});
                    if matches!($id, "gh.pull-request.list" | "gh.issue.list" | "gh.repo.list" | "gh.search.prs" | "gh.search.issues" | "gh.search.repos" | "gh.search.code" | "gh.search.commits") {
                        schema["properties"]["_cliLimit"] = serde_json::json!({"type": "integer", "minimum": 1, "maximum": 100});
                    }
                    if $id == "gh.content.read" {
                        schema["properties"]["_cliKind"] = serde_json::json!({"type": "string", "enum": ["read-file", "read-dir"]});
                    }
                }
                if rest_api($id) || ($id != crate::ids::PR_DIFF && schema["properties"].get("_cliOutput").is_some()) {
                    schema["properties"]["_cliJq"] = serde_json::json!({"type": "string"});
                }
                if has_piped_body($id) {
                    schema["properties"][STDIN_BODY_FIELD] = serde_json::json!({
                        "type": "boolean", "const": true,
                        "description": "Internal marker for --body-file -; set by command rewrite, not literal body text."
                    });
                }
                input_schema(schema)
            }
        }
        pub struct $name;
        impl $name {
            pub(crate) fn run_with(
                input: $input,
                settings: &GhSettings,
                send: &mut dyn FnMut(crate::Request) -> Result<crate::Response, crate::HttpError>,
                out: &mut dyn Write,
            ) -> Result<(), ProviderError> {
                crate::jq::command($id, input.0, out, |input, out| Self::unfiltered(input, settings, send, out))
            }
            fn unfiltered(
                mut input: Value,
                settings: &GhSettings,
                send: &mut dyn FnMut(crate::Request) -> Result<crate::Response, crate::HttpError>,
                out: &mut dyn Write,
            ) -> Result<(), ProviderError> {
                let base = settings.base()?;
                if $id == crate::ids::RUN_DELETE { let result=crate::action_writes::run($id,input,base,send)?; serde_json::to_writer(&mut *out,&result).map_err(|_|crate::invalid_response())?; out.write_all(b"\n").map_err(|_|crate::invalid_response())?; return Ok(()); }
                if $id == crate::ids::RUN_RERUN { let result=crate::action_writes::run($id,input,base,send)?; serde_json::to_writer(&mut *out,&result).map_err(|_|crate::invalid_response())?; out.write_all(b"\n").map_err(|_|crate::invalid_response())?; return Ok(()); }
                if $id == crate::ids::RUN_FORCE_CANCEL { let result=crate::action_writes::run($id,input,base,send)?; serde_json::to_writer(&mut *out,&result).map_err(|_|crate::invalid_response())?; out.write_all(b"\n").map_err(|_|crate::invalid_response())?; return Ok(()); }
                if $id == crate::ids::RUN_CANCEL { let result=crate::action_writes::run($id,input,base,send)?; serde_json::to_writer(&mut *out,&result).map_err(|_|crate::invalid_response())?; out.write_all(b"\n").map_err(|_|crate::invalid_response())?; return Ok(()); }
                if $id.starts_with("gh.workflow.") { return crate::workflows::execute($id,input,base,send,out); }
                if $id.starts_with("gh.cache.") { return crate::caches::execute($id,input,base,send,out); }

                if $id == crate::ids::LOGS_READ { return crate::logs::execute(input, base, send, out); }
                if $id == crate::ids::BRANCH_READ && input.get("branch").is_none() {
                    return crate::repos::execute_branch_list(input, base, send, out);
                }
                if $id == crate::ids::PR_DIFF { return crate::pulls::execute_diff(input, base, send, out); }
                if matches!($id, crate::ids::RUN_LIST | crate::ids::RUN_READ) {
                    return crate::actions::execute($id, input, base, send, out);
                }
                if input.get(STDIN_BODY_FIELD).is_some() {
                    if !has_piped_body($id)
                        || input.get(STDIN_BODY_FIELD) != Some(&Value::Bool(true))
                        || input.get("body").and_then(Value::as_str) != Some(STDIN_BODY)
                    {
                        return Err(crate::invalid_input());
                    }
                    read_piped_body($id, &mut input)?;
                }
                let selection = input.as_object_mut().and_then(|object| object.remove("_cliOutput"));
                let kind = input.as_object_mut().and_then(|object| object.remove("_cliKind"));
                let mut render_input = input.clone();
                if let Some(kind) = kind { render_input["_cliKind"] = kind; }
                if let Some(Value::String(fields)) = selection.as_ref().filter(|_| $id != crate::ids::AUTH_STATUS) {
                    if $id == crate::ids::REPO_READ {
                        input["_cli"] = Value::Bool(true);
                    } else if $id.starts_with("gh.search.") {
                        input["_cliOutput"] = Value::String(fields.clone());
                    } else {
                        input["_cli"] = Value::String(fields.clone());
                    }
                }
                let report: crate::Report = $handler(input, base, send $(, $operation, out)?)?.into();
                let result = &report.value;
                if $id == crate::ids::PR_STATUS {
                    crate::output::require_checks(result)?;
                }
                let rendered = selection.as_ref().and_then(Value::as_str)
                    .map(|fields| crate::output::render($id, &render_input, result, fields)).transpose()?;
                let verdict = if $id == crate::ids::PR_STATUS && selection.as_ref().and_then(Value::as_str) == Some("") {
                    crate::output::checks_verdict(result)
                } else { Ok(()) };
                report.write($id, out, rendered.as_deref())?;
                verdict
            }
        }
        impl Capability for $name {
            type Provider = Gh;
            const NAME: &'static str = $short;
            const DESCRIPTION: &'static str = $description;
            const EFFECT: EffectKind = $effect;
            const RISK: RiskLevel = $risk;
            type Input = $input;
            type Needs = (Settings<GhSettings>, Http);
            type Error = ProviderError;
            fn run(
                input: Self::Input,
                (settings, http): Self::Needs,
                out: &mut Stdout,
            ) -> Result<(), Self::Error> {
                Self::run_with(input, &settings.into_inner(), &mut |request| http.send(request), out)
            }
        }
    };
}

// Only the internal flag together with this body asks for stdin. The same text typed as a body, in
// argv or a direct call, stays text even when something is piped.
pub(crate) const STDIN_BODY: &str = "\u{0}gh:body-file:-\u{0}";
pub(crate) const STDIN_BODY_FIELD: &str = "_stdinBody";

fn read_piped_body(id: &str, input: &mut Value) -> Result<(), ProviderError> {
    input
        .as_object_mut()
        .ok_or_else(crate::invalid_input)?
        .remove(STDIN_BODY_FIELD);
    let limit = if id == crate::ids::PR_CREATE {
        crate::proposals::MAX_PULL_BYTES
    } else {
        crate::MAX_BODY_IN_BYTES
    };
    let reader = provider::stdin().ok_or_else(|| {
        ProviderError::new(
            "usage",
            "gh: --body-file -: nothing was piped into the word",
        )
    })?;
    let mut body = Vec::new();
    reader
        .take((limit + 1) as u64)
        .read_to_end(&mut body)
        .map_err(|_| ProviderError::new("invalid-input", "could not read piped body"))?;
    if body.len() > limit {
        return Err(if id == crate::ids::PR_CREATE {
            crate::proposals::pull_too_large()
        } else {
            ProviderError::new(
                "invalid-input",
                format!(
                    "body is at least {} bytes; the limit is {limit}",
                    body.len()
                ),
            )
        });
    }
    input["body"] = Value::String(String::from_utf8(body).map_err(|_| crate::invalid_input())?);
    Ok(())
}

fn has_piped_body(id: &str) -> bool {
    matches!(
        id,
        "gh.content.write"
            | crate::ids::PR_CREATE
            | crate::ids::ISSUE_CREATE
            | "gh.issue.comment"
            | "gh.issue.comment-edit"
            | "gh.issue.comment-edit-or-create"
            | "gh.pull-request.merge"
            | "gh.pull-request.approve"
            | "gh.pull-request.comment"
            | "gh.pull-request.request-changes"
    )
}

capability!(
    LogsRead,
    LogsReadInput,
    crate::ids::LOGS_READ,
    "actions.logs.read",
    crate::logs::DESCRIPTION,
    crate::logs::unused,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    RunList,
    RunListInput,
    crate::ids::RUN_LIST,
    "run.list",
    "Bounded Actions run history (at most 21 GETs)",
    crate::actions::list,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    RunRead,
    RunReadInput,
    crate::ids::RUN_READ,
    "run.read",
    "Actions run, attempt, jobs and annotations (at most 29 GETs)",
    crate::actions::read,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    AuthStatus,
    AuthStatusInput,
    crate::ids::AUTH_STATUS,
    "auth.status",
    "Reads core, search, code search and GraphQL quotas, token expiration, and scopes",
    crate::auth::status,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    BranchCreate,
    BranchCreateInput,
    crate::ids::BRANCH_CREATE,
    "branch.create",
    "Create a branch from a commit SHA (one POST)",
    crate::proposals::branch,
    EffectKind::ExternalWrite,
    RiskLevel::High
);
capability!(
    CommitCreate,
    CommitCreateInput,
    crate::ids::COMMIT_CREATE,
    "commit.create",
    "Commit 1–100 files from JSON stdin, 64 KiB each and 512 KiB total (five requests)",
    crate::proposals::commit,
    EffectKind::ExternalWrite,
    RiskLevel::High
);
capability!(
    PrCreate,
    PrCreateInput,
    crate::ids::PR_CREATE,
    "pull-request.create",
    "Open a same-repository pull request (one POST, 16 KiB JSON)",
    crate::proposals::pull,
    EffectKind::ExternalWrite,
    RiskLevel::High
);
capability!(
    ContentWrite,
    ContentWriteInput,
    crate::ids::CONTENT_WRITE,
    "content.write",
    "Provider extension: create or SHA-pinned update of one file on an explicit branch",
    crate::content_write::write,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);
capability!(
    ContentRead,
    ContentReadInput,
    "gh.content.read",
    "content.read",
    "Reads one file or directory listing at a path and optional ref",
    crate::content::read,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    PrList,
    PrListInput,
    "gh.pull-request.list",
    "pull-request.list",
    "Lists pull requests with optional state and author filters",
    crate::pulls::list,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    PrLinked,
    PrLinkedInput,
    "gh.pull-request.read-linked",
    "pull-request.read-linked",
    "Reads selected fields of a pull request including linked issues, projects, commits or checks",
    crate::pulls::read_linked,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    PrRead,
    PrReadInput,
    "gh.pull-request.read",
    "pull-request.read",
    "Reads one pull request's metadata, state, and head/base",
    crate::pulls::read,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    PrDiff,
    PrDiffInput,
    "gh.pull-request.diff",
    "pull-request.diff",
    "Reads one pull request's diff. JSON limits the diff to 192 KiB and includes a notice if cut.",
    crate::pulls::diff,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    PrStatus,
    PrStatusInput,
    "gh.pull-request.status",
    "pull-request.status",
    "Reads real check runs, legacy statuses, and Actions names at one pull request's head",
    crate::pulls::status,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    PrLabelAdd,
    PrLabelAddInput,
    crate::ids::PR_LABEL_ADD,
    "pull-request.label-add",
    "Verify the pull request and add labels in order (one GET and one POST per distinct name)",
    crate::labels::edit => crate::labels::Edit::Add,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);
capability!(
    PrLabelRemove,
    PrLabelRemoveInput,
    crate::ids::PR_LABEL_REMOVE,
    "pull-request.label-remove",
    "Verify the pull request and remove labels in order (one GET and up to one DELETE per distinct name)",
    crate::labels::edit => crate::labels::Edit::Remove,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);
capability!(
    PrApprove,
    PrApproveInput,
    "gh.pull-request.approve",
    "pull-request.approve",
    "Submits an APPROVE review pinned to the verified head SHA",
    crate::reviews::approve,
    EffectKind::ExternalWrite,
    RiskLevel::High
);
capability!(
    PrComment,
    PrCommentInput,
    "gh.pull-request.comment",
    "pull-request.comment",
    "Submits a COMMENT review pinned to the verified head SHA",
    crate::reviews::comment,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);
capability!(
    PrRequestChanges,
    PrRequestChangesInput,
    "gh.pull-request.request-changes",
    "pull-request.request-changes",
    "Submits a REQUEST_CHANGES review pinned to the verified head SHA",
    crate::reviews::request_changes,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);
capability!(
    PrMerge,
    PrMergeInput,
    "gh.pull-request.merge",
    "pull-request.merge",
    "Merges one pull request, pinned to the verified head SHA",
    crate::reviews::merge,
    EffectKind::ExternalWrite,
    RiskLevel::High
);
capability!(
    RepoRead,
    RepoReadInput,
    "gh.repo.read",
    "repo.read",
    "Reads repository metadata: default branch, visibility, and flags",
    crate::repos::repo,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    RepoList,
    RepoListInput,
    crate::ids::REPO_LIST,
    "repo.list",
    "Lists public repositories belonging to a named owner",
    crate::repos::list,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    ReleaseList,
    ReleaseListInput,
    crate::ids::RELEASE_LIST,
    "release.list",
    "Lists one page of release tags, publication times, draft and prerelease flags (one GET)",
    crate::repos::releases,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    SearchPrs,
    SearchPrsInput,
    crate::ids::SEARCH_PRS,
    "search.prs",
    "Search scoped pull requests",
    crate::search::prs,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    SearchIssues,
    SearchIssuesInput,
    crate::ids::SEARCH_ISSUES,
    "search.issues",
    "Search scoped issues",
    crate::search::issues,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    SearchRepos,
    SearchReposInput,
    crate::ids::SEARCH_REPOS,
    "search.repos",
    "Search repositories for an owner",
    crate::search::repos,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    SearchCode,
    SearchCodeInput,
    crate::ids::SEARCH_CODE,
    "search.code",
    "Search scoped code",
    crate::search::code,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    SearchCommits,
    SearchCommitsInput,
    crate::ids::SEARCH_COMMITS,
    "search.commits",
    "Search scoped commits",
    crate::search::commits,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    BranchRead,
    BranchReadInput,
    "gh.branch.read",
    "branch.read",
    "Reads one branch's bounded GitHub API response, or without branch lists one page of a repository's branches (one GET)",
    crate::repos::branch,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    CommitRead,
    CommitReadInput,
    "gh.commit.read",
    "commit.read",
    "Reads one commit's bounded GitHub API response",
    crate::repos::commit,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
pub struct GraphqlExecute;

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct GraphqlExecuteInput(Value);

impl JsonSchema for GraphqlExecuteInput {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "GraphqlExecuteInput".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        input_schema(crate::graphql_api::schema())
    }
}

impl Capability for GraphqlExecute {
    type Provider = Gh;
    const NAME: &'static str = "graphql.execute";
    const DESCRIPTION: &'static str = crate::graphql_api::DESCRIPTION;
    const EFFECT: EffectKind = EffectKind::ExternalWrite;
    const RISK: RiskLevel = RiskLevel::High;
    type Input = GraphqlExecuteInput;
    type Needs = (Settings<GhSettings>, Http);
    type Error = ProviderError;

    fn run(
        input: Self::Input,
        (settings, http): Self::Needs,
        out: &mut Stdout,
    ) -> Result<(), Self::Error> {
        crate::graphql_api::execute(
            input.0,
            settings.into_inner().base()?,
            &mut |request| http.send(request),
            out,
        )
    }
}

capability!(
    UserSelfRead,
    UserSelfReadInput,
    crate::ids::USER_SELF_READ,
    "user-self.read",
    "Reads the credential's bounded GitHub user identity",
    crate::repos::self_user,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    UserRead,
    UserReadInput,
    "gh.user.read",
    "user.read",
    "Reads one user's bounded GitHub API response",
    crate::repos::user,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    IssueRead,
    IssueReadInput,
    "gh.issue.read",
    "issue.read",
    "Reads one issue with a bounded body",
    crate::issues::read,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    IssueList,
    IssueListInput,
    "gh.issue.list",
    "issue.list",
    "Lists issues (GitHub includes pull requests; each item is flagged)",
    crate::issues::list,
    EffectKind::ReadOnly,
    RiskLevel::Low
);
capability!(
    IssueCreate,
    IssueCreateInput,
    crate::ids::ISSUE_CREATE,
    "issue.create",
    "Open an issue in one POST and print its URL",
    crate::issues::create,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);
capability!(
    IssueComment,
    IssueCommentInput,
    "gh.issue.comment",
    "issue.comment",
    "Posts one comment on an issue or pull request",
    crate::issues::comment,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);

capability!(
    IssueCommentEdit,
    IssueCommentEditInput,
    crate::ids::ISSUE_COMMENT_EDIT,
    "issue.comment-edit",
    "Edits the current user's last issue comment",
    crate::issue_comments::edit,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);
capability!(
    IssueCommentDelete,
    IssueCommentDeleteInput,
    crate::ids::ISSUE_COMMENT_DELETE,
    "issue.comment-delete",
    "Deletes the current user's last issue comment",
    crate::issue_comments::delete,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);
capability!(
    IssueCommentEditOrCreate,
    IssueCommentEditOrCreateInput,
    crate::ids::ISSUE_COMMENT_EDIT_OR_CREATE,
    "issue.comment-edit-or-create",
    "Edits the current user's last issue comment or creates one",
    crate::issue_comments::edit_or_create,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);

pub(crate) fn proposal(id: &str, input: Value) -> Proposal<Gh> {
    match id {
        crate::ids::CACHE_DELETE => Proposal::to::<CacheDelete>(CacheDeleteInput(input)),
        crate::ids::CACHE_LIST => Proposal::to::<CacheList>(CacheListInput(input)),
        crate::ids::WORKFLOW_DISABLE => {
            Proposal::to::<WorkflowDisable>(WorkflowDisableInput(input))
        }
        crate::ids::WORKFLOW_ENABLE => Proposal::to::<WorkflowEnable>(WorkflowEnableInput(input)),
        crate::ids::WORKFLOW_RUN => Proposal::to::<WorkflowRun>(WorkflowRunInput(input)),
        crate::ids::WORKFLOW_READ => Proposal::to::<WorkflowRead>(WorkflowReadInput(input)),
        crate::ids::WORKFLOW_LIST => Proposal::to::<WorkflowList>(WorkflowListInput(input)),
        crate::ids::RUN_DELETE => Proposal::to::<RunDelete>(RunDeleteInput(input)),
        crate::ids::RUN_RERUN => Proposal::to::<RunRerun>(RunRerunInput(input)),
        crate::ids::RUN_FORCE_CANCEL => Proposal::to::<RunForceCancel>(RunForceCancelInput(input)),
        crate::ids::RUN_CANCEL => Proposal::to::<RunCancel>(RunCancelInput(input)),
        crate::ids::RUN_LIST => Proposal::to::<RunList>(RunListInput(input)),
        crate::ids::RUN_READ => Proposal::to::<RunRead>(RunReadInput(input)),
        crate::ids::LOGS_READ => Proposal::to::<LogsRead>(LogsReadInput(input)),
        crate::ids::AUTH_STATUS => Proposal::to::<AuthStatus>(AuthStatusInput(input)),
        "gh.content.read" => Proposal::to::<ContentRead>(ContentReadInput(input)),
        crate::ids::BRANCH_CREATE => Proposal::to::<BranchCreate>(BranchCreateInput(input)),
        crate::ids::COMMIT_CREATE => Proposal::to::<CommitCreate>(CommitCreateInput(input)),
        crate::ids::PR_CREATE => Proposal::to::<PrCreate>(PrCreateInput(input)),
        crate::ids::CONTENT_WRITE => Proposal::to::<ContentWrite>(ContentWriteInput(input)),
        "gh.pull-request.list" => Proposal::to::<PrList>(PrListInput(input)),
        "gh.pull-request.read-linked" => Proposal::to::<PrLinked>(PrLinkedInput(input)),
        "gh.pull-request.read" => Proposal::to::<PrRead>(PrReadInput(input)),
        "gh.pull-request.diff" => Proposal::to::<PrDiff>(PrDiffInput(input)),
        "gh.pull-request.status" => Proposal::to::<PrStatus>(PrStatusInput(input)),
        crate::ids::PR_LABEL_ADD => Proposal::to::<PrLabelAdd>(PrLabelAddInput(input)),
        crate::ids::PR_LABEL_REMOVE => Proposal::to::<PrLabelRemove>(PrLabelRemoveInput(input)),
        "gh.pull-request.approve" => Proposal::to::<PrApprove>(PrApproveInput(input)),
        "gh.pull-request.comment" => Proposal::to::<PrComment>(PrCommentInput(input)),
        "gh.pull-request.request-changes" => {
            Proposal::to::<PrRequestChanges>(PrRequestChangesInput(input))
        }
        "gh.pull-request.merge" => Proposal::to::<PrMerge>(PrMergeInput(input)),
        "gh.repo.read" => Proposal::to::<RepoRead>(RepoReadInput(input)),
        crate::ids::REPO_LIST => Proposal::to::<RepoList>(RepoListInput(input)),
        crate::ids::RELEASE_LIST => Proposal::to::<ReleaseList>(ReleaseListInput(input)),
        crate::ids::SEARCH_PRS => Proposal::to::<SearchPrs>(SearchPrsInput(input)),
        crate::ids::SEARCH_ISSUES => Proposal::to::<SearchIssues>(SearchIssuesInput(input)),
        crate::ids::SEARCH_REPOS => Proposal::to::<SearchRepos>(SearchReposInput(input)),
        crate::ids::SEARCH_CODE => Proposal::to::<SearchCode>(SearchCodeInput(input)),
        crate::ids::SEARCH_COMMITS => Proposal::to::<SearchCommits>(SearchCommitsInput(input)),
        "gh.branch.read" => Proposal::to::<BranchRead>(BranchReadInput(input)),
        "gh.commit.read" => Proposal::to::<CommitRead>(CommitReadInput(input)),
        "gh.user.read" => Proposal::to::<UserRead>(UserReadInput(input)),
        crate::ids::GRAPHQL_EXECUTE => Proposal::to::<GraphqlExecute>(GraphqlExecuteInput(input)),
        crate::ids::USER_SELF_READ => Proposal::to::<UserSelfRead>(UserSelfReadInput(input)),
        "gh.issue.read" => Proposal::to::<IssueRead>(IssueReadInput(input)),
        "gh.issue.list" => Proposal::to::<IssueList>(IssueListInput(input)),
        crate::ids::ISSUE_COMMENT_EDIT => {
            Proposal::to::<IssueCommentEdit>(IssueCommentEditInput(input))
        }
        crate::ids::ISSUE_COMMENT_DELETE => {
            Proposal::to::<IssueCommentDelete>(IssueCommentDeleteInput(input))
        }
        crate::ids::ISSUE_COMMENT_EDIT_OR_CREATE => {
            Proposal::to::<IssueCommentEditOrCreate>(IssueCommentEditOrCreateInput(input))
        }
        crate::ids::ISSUE_CREATE => Proposal::to::<IssueCreate>(IssueCreateInput(input)),
        "gh.issue.comment" => Proposal::to::<IssueComment>(IssueCommentInput(input)),
        _ => unreachable!("the command dispatch uses only declared IDs"),
    }
}

capability!(
    RunCancel,
    RunCancelInput,
    crate::ids::RUN_CANCEL,
    "run.cancel",
    "Bounded run.cancel (at most 4 requests)",
    crate::action_writes::unused,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);

capability!(
    RunForceCancel,
    RunForceCancelInput,
    crate::ids::RUN_FORCE_CANCEL,
    "run.force-cancel",
    "Bounded run.force-cancel (at most 4 requests)",
    crate::action_writes::unused,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);

capability!(
    RunRerun,
    RunRerunInput,
    crate::ids::RUN_RERUN,
    "run.rerun",
    "Bounded run.rerun (at most 5 requests)",
    crate::action_writes::unused,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);

capability!(
    RunDelete,
    RunDeleteInput,
    crate::ids::RUN_DELETE,
    "run.delete",
    "Bounded run.delete (at most 3 requests)",
    crate::action_writes::unused,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);

capability!(
    WorkflowList,
    WorkflowListInput,
    crate::ids::WORKFLOW_LIST,
    "workflow.list",
    "Bounded workflow.list (at most 11 requests)",
    crate::workflows::unused,
    EffectKind::ReadOnly,
    RiskLevel::Low
);

capability!(
    WorkflowRead,
    WorkflowReadInput,
    crate::ids::WORKFLOW_READ,
    "workflow.read",
    "Bounded workflow.read (at most 3 requests)",
    crate::workflows::unused,
    EffectKind::ReadOnly,
    RiskLevel::Low
);

capability!(
    WorkflowRun,
    WorkflowRunInput,
    crate::ids::WORKFLOW_RUN,
    "workflow.run",
    "Bounded workflow.run (at most 3 requests)",
    crate::workflows::unused,
    EffectKind::ExternalWrite,
    RiskLevel::High
);

capability!(
    WorkflowEnable,
    WorkflowEnableInput,
    crate::ids::WORKFLOW_ENABLE,
    "workflow.enable",
    "Bounded workflow.enable (at most 3 requests)",
    crate::workflows::unused,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);

capability!(
    WorkflowDisable,
    WorkflowDisableInput,
    crate::ids::WORKFLOW_DISABLE,
    "workflow.disable",
    "Bounded workflow.disable (at most 3 requests)",
    crate::workflows::unused,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);

capability!(
    CacheList,
    CacheListInput,
    crate::ids::CACHE_LIST,
    "cache.list",
    "Bounded cache.list (at most 11 requests)",
    crate::caches::unused,
    EffectKind::ReadOnly,
    RiskLevel::Low
);

capability!(
    CacheDelete,
    CacheDeleteInput,
    crate::ids::CACHE_DELETE,
    "cache.delete",
    "Bounded cache.delete (at most 31 requests)",
    crate::caches::unused,
    EffectKind::ExternalWrite,
    RiskLevel::Medium
);

#[test]
fn native_missing_or_malformed_schemas_reject_all_inputs_and_name_the_cause() {
    for (schema, cause) in [
        (
            declared_schema("gh.missing")
                .expect_err("missing capability")
                .reject(),
            "Missing gh capability: gh.missing",
        ),
        (
            input_schema(Value::Null),
            "Invalid gh input schema, expected an object",
        ),
    ] {
        let value = serde_json::to_value(schema).expect("schema");
        assert_eq!(value["not"], serde_json::json!({}));
        assert_eq!(value["description"], cause);
    }
}
