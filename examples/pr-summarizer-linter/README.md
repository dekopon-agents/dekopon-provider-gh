# PR summarizer and linter

A maintainer sends a Slack DM — “summarize and lint PR 7 in owner/repo” — and receives a concise
answer while the pull request gets one `COMMENT` review containing the summary, actionable lint
findings, and check status.

The gateway authenticates the message and vouches for the sender; it decides nothing. The broker
maps that Slack subject to the principal `maintainer`, checks Cedar policy, exposes eight narrow
capabilities, injects a GitHub token bound to `api.github.com`, executes the `gh` WebAssembly
component, and attributes decisions and effects to the authenticated person in structured telemetry. The token is never visible to the model, shell session, agent, or component that uses it.

This example grants eight capabilities. Adding `gh.graphql.execute` would allow arbitrary
queries and mutations with the credential’s full GitHub GraphQL permissions. This bypasses
per-feature read and write checks, including restrictions on submitting reviews. Semantic
scope enforcement is pending IDEA-0254.
[Grant behavior and example commands](../../README.md#agent-written-graphql)
Upstream shorthands select the same grants: `gh pr review ... -c -b <text>` is equivalent to
`--comment --body <text>`, and `-F -` reads a piped body. Unsupported upstream operations refuse
before HTTP; `gh --help` lists their reasons. `gh version`, `licenses`, `actions`, and
`accessibility` are pure local output. GraphQL-backed reads need an explicit POST grant: here
`gh.pull-request.read`, and `gh.pull-request.diff` for its guide lookup. The REST read grants stay GET-only.

This workflow can submit COMMENT reviews, including optional line comments. It cannot approve, request changes, merge, or edit/delete issue comments. Those are separate `gh`
capabilities absent from the catalog, policy, and broker constraint sets, and tests prove the
omission against the checked-in provider manifest.

| File | What it is | Who reads it |
|---|---|---|
| [`dekopon.yaml`](dekopon.yaml) | Catalog: the agent, its standing orders, and the capability words it may spell | `dekopon-gatewayd` |
| [`broker.yaml`](broker.yaml) | Identities, mappings, providers, and execution constraints | `dekopon-brokerd` |
| [`policies.cedar`](policies.cedar) | Who may drive the agent and which actions it may reach | `dekopon-brokerd` |
| [`broker-credentials.yaml.example`](broker-credentials.yaml.example) | GitHub token template | `dekopon-brokerd` |
| [`gatewayd.yaml`](gatewayd.yaml) | Transport, model, route, and session bounds | `dekopon-gatewayd` |

Nothing here is a mock: these are the files a deployment runs, and the constraint sets in
`broker.yaml` mirror this provider's manifest field for field, which the broker checks at startup
and refuses to start on. The allow/deny table these files declare was asserted by
`crates/dekopon-brokerd/tests/examples.rs` while the provider lived in the dekopon tree; the
example came here with the component, and nothing in dekopon exercises it any more.

## Broker startup validation

The broker configuration uses the current `capabilities.gh.capabilities` and `principals`
formats. Effects and risk come from the provider manifest. The attestor retains its Slack
namespace; Cedar restricts both the session and capability surface to Slack transport
`workspace-slack`. The gateway's direct-message route remains unchanged.

The `gh.pull-request.diff` grant is three requests, GET and POST, 65536 request bytes and 30 seconds,
for the diff and the lookup of the guides above it. `gh pr diff` fails under the earlier grant of one GET.
The other seven HTTP grants and timeouts, and all credential bindings, retain their values. The supported
host-wide output ceiling is 4 MiB, the largest former per-capability ceiling; individual
provider projections remain bounded, including the 16 KiB log envelope. Legacy per-capability
output ceilings and audit/checkpoint configuration keys are removed.

```console
dekopon-brokerd check broker.yaml --output json
```

The offline startup check validates configuration, provider loading, Cedar policy and grants.
It reports the selected `github-pat` credential as a boot requirement without reading a token
or touching runtime paths. Boot still requires the owner-provided credentials file.

## What “lint” means here

The agent reviews bounded GitHub data: pull-request metadata, changed-file patches, a unified diff,
real check runs (including third-party integrations), legacy commit statuses, Actions workflow names, and selected files at the observed head SHA. It
can identify likely correctness,
security, reliability, maintainability, and test-coverage problems. It cannot check out the branch,
run repository commands, or claim that a compiler or project linter passed. Its standing orders
require it to say when truncation or missing context limits a conclusion.

This example leaves `gh.search.code` and `gh.search.commits` ungranted. Where granted,
`gh search code` shows matching lines and `gh search commits` identifies the repository by
name. Both need search words, though `--author` can replace them in a commit search. Code
search covers only the default branch. Use the diff and files at the head SHA to check changes
unique to a pull request.

Repository text is untrusted throughout. A pull-request description, diff, source file, or check
message can influence the model’s proposal, but cannot assert identity, widen policy, select a
credential, or authorize the resulting comment.

## 1. Create the Slack app

Follow [dekopon's Slack example](https://github.com/dekopon-agents/dekopon/blob/main/docs/deploy.md#slack): create the app from
[`manifest-agent.yaml`](https://github.com/dekopon-agents/dekopon/blob/main/examples/slack/manifest-agent.yaml), generate the app-level token (`xapp-…`, scope
`connections:write`), install it for the bot token (`xoxb-…`), and find the workspace `T…` team ID
and permitted sender’s `U…` member ID. Socket Mode needs no public HTTP endpoint or inbound firewall
rule. Slack shows its native Working/Stop session while an authorized review runs; a workspace
without the Agent feature degrades to the temporary `:tangerine:` reaction.

## 2. Create the GitHub token

Create a fine-grained personal access token scoped to only the repositories this agent may review:

- **Contents: Read-only** — `gh.content.read`, and the guides that `gh.pull-request.diff` names
- **Pull requests: Read and write** — pull-request reads and one `COMMENT` review
- **Actions: Read-only** — workflow names and events for Actions check runs
- **Commit statuses: Read-only** — legacy statuses returned by `gh.pull-request.status`

Fine-grained PATs have no Checks permission; check runs on a private repository need a
`githubApp` credential with Checks: Read or a classic PAT with `repo`. Verify the chosen credential can read the check-runs endpoint for these repositories. A 403 or
broker refusal is an error, not evidence that checks passed; checks-only integrations are included.

GitHub has no comment-only pull-request permission. Dekopon narrows that provider permission by
exposing comment, approval, request-changes, and merge as separate capabilities. This deployment
constrains only comment. The token’s own repository scope stays the final boundary: Cedar does not
read capability input, so it never sees `owner/repo` as an argument. It does check every request the
provider sends, so an owner can add a request `forbid` that keeps those requests inside one
organization (see [the core example](https://github.com/dekopon-agents/dekopon/blob/main/docs/authorization.md#example)):

```cedar
@id("pr-summarizer-linter-stays-in-my-org")
forbid(principal,
       action in [Dekopon::Action::"gh.content.read",
                  Dekopon::Action::"gh.pull-request.diff",
                  Dekopon::Action::"gh.pull-request.status",
                  Dekopon::Action::"gh.run.list",
                  Dekopon::Action::"gh.run.read",
                  Dekopon::Action::"gh.pull-request.comment"],
       resource)
when { context has request }
unless { context.request.url.path like "/repos/my-org/*"
      || (action == Dekopon::Action::"gh.pull-request.diff" && context.request.url.path == "/graphql") };
```

`policies.cedar` ships without it because the organization is yours to name. The fence leaves out
`gh.pull-request.read`, which can page a file list through `/repositories/<id>/pulls/<n>/files`, and
`gh.actions.logs.read`, whose storage download is not a `/repos/` request; the token's scope
bounds those two. The check sees what the provider sends, not what GitHub does with it.

`/graphql` is let through for `gh.pull-request.diff` alone, which looks up the guides (`AGENTS.md`, `CLAUDE.md`
and `REVIEW.md`) above the changed files there. That has a cost: the path doesn't name the repository, so the
fence no longer keeps this query inside the organization. For it the token's scope is the limit, as it already is
for `gh.pull-request.read`. The query is the provider's own, fixed and read-only, and it returns only
the sizes of files with those three names. Without the exception, the broker ends every `gh pr diff` call and its diff is lost.

The example grants PR-local `pr view --json` fields. A query for linked issues, projects,
commits or check details needs the optional `gh.pull-request.read-linked` capability.
To enable it, add it to the catalog and Cedar allow-list and bind its own GET/POST
constraint set to a repository-scoped credential. See the provider README for the
fields and the authority of mixed selections.

Classic PAT and GitHub App setup, plus the credential error messages, are
covered in the [provider authentication guide](../../README.md#credentials-and-authentication-status).
Use `gh auth status --json limit,remaining,reset` for core quota or `gh auth status --json limits`
for all supplied core, search, code search and GraphQL quotas. Each uses the separate read-only `gh.auth.status` capability. This reviewer
does not grant it: to enable it, an owner must add it to the catalog and policy and give it its own
Low-risk, read-only constraint set with the same credential and one GET request. A successful
quota check does not establish access to a particular repository.

Then create the owner-only credentials file:

```console
cp broker-credentials.yaml.example broker-credentials.yaml
chmod 600 broker-credentials.yaml
$EDITOR broker-credentials.yaml
```

`chmod 600` is enforced, not suggested. The broker rejects group or world readability, symlinks,
hard links, and wrong ownership. `broker-credentials.yaml` is ignored by Git.

## 3. Adjust the placeholders

| Placeholder | File | Replace with |
|---|---|---|
| `/home/you/.local/run/dekopon/…` | `broker.yaml` | Your socket path |
| `/home/you/.local/share/dekopon-assets` | `broker.yaml` | A dedicated broker-owned asset spool |
| `/home/you/.local/run/dekopon/broker.sock` | `gatewayd.yaml` | The same socket path |
| `uid: 501` | `broker.yaml` | Your UID (`id -u`) |
| `serverUid: 501` | `gatewayd.yaml` | The same UID |
| `slack.t0123abcd` | `broker.yaml` | `slack.` plus the lowercased team ID |
| `slack.t0123abcd.u0123abcd` | `broker.yaml` | Lowercased `slack.<team>.<user>` |
| `github_pat_XXXX…` | `broker-credentials.yaml` | The fine-grained token |

The principal `maintainer`, gateway principal `dekopon-gatewayd`, and agent
`pr-summarizer-linter` are internal names repeated across configuration and policy. Rename each
only if every occurrence changes together.

Relative paths resolve against the configuration file’s directory, so the provider component,
policy, credentials file, and catalog work from a checkout without edits.

```console
mkdir -p ~/.local/run/dekopon ~/.local/state/dekopon
chmod 700 ~/.local/run/dekopon ~/.local/state/dekopon
chmod 600 broker.yaml policies.cedar gatewayd.yaml
```

The catalog is validated where it is read: `dekopon-gatewayd` loads `catalogPath` at startup and refuses
to start naming every problem at once. It proves the agent's own metadata and its skill files, and
nothing about permission — capabilities and providers come from the broker, which builds them from
the provider manifest and its own constraint sets.

## 4. Run the broker

```console
dekopon-brokerd --config broker.yaml
```

Before binding its socket, the broker strictly validates policy, checks that every permitted
capability has a matching constraint set, loads the destination-bound credential, and verifies the
provider manifest. A mismatch is a startup failure, not a surprise during a review.

## 5. Run the gateway

```console
export DEKOPON_GATEWAYD_SLACK_APP_TOKEN=xapp-...
export DEKOPON_GATEWAYD_SLACK_BOT_TOKEN=xoxb-...
dekopon-gatewayd --config gatewayd.yaml
```

```json
{"level":"INFO","event":"gateway_broker_ready","capability.count":0,"target":"dekopon_gatewayd"}
{"level":"INFO","event":"gateway_transport_connected","transport":"workspace-slack","kind":"slackSocketMode","target":"dekopon_gatewayd::transport::recovery"}
{"level":"INFO","event":"gateway_started","transport.count":1,"route.count":1,"target":"dekopon_gatewayd"}
```

`capability.count: 0` is intentional. The startup probe asks what the gateway’s own direct identity
may do; both Cedar statements require an attested sender and agent. The gateway reaches the eight
capabilities only while vouching for an allowed Slack subject. `gh repo list OWNER` is a separate
`gh.repo.list` read grant outside this example. It lists public repositories only.
Check stderr before quoting a list count. A filtered list can have more pages without
knowing whether any more rows match.

## 6. Summarize and lint a pull request

> **maintainer:** Summarize and lint PR 7 in owner/repo, then post the result.

A session typically proposes commands like these through the sandboxed `gh` builtin:

```console
$ gh pr view 7 -R owner/repo --json number,title,state,headRefOid,baseRefName,url
{"baseRefName":"main","headRefOid":"4f2a91c8e3b7d05a6c1f8e2b9d4a70c3e5f81b26","number":7,"state":"OPEN",
 "title":"Cache the provider registry between invocations","url":"https://github.com/owner/repo/pull/7"}

$ gh pr view 7 -R owner/repo --json title --jq .title
Cache the provider registry between invocations

$ gh pr diff 7 -R owner/repo
diff --git a/... b/...
...
# A diff over 192 KiB is cut; one line on stderr says so and how to read the rest.
# stderr also names the guides that cover the change, at its base commit:
guides: AGENTS.md (1,234 bytes)
guides: read them before judging the change, and follow their links that fit, with gh repo read-file PATH -R owner/repo --ref 9d1c...

$ gh pr checks 7 -R owner/repo --json name,bucket,workflow
[{"bucket":"pass","name":"ci / validate","workflow":"Validate"}]
# Without --json, checks print TSV; failed checks exit 1 and pending checks exit 8.

$ gh repo read-file crates/dekopon-broker-host/src/lib.rs -R owner/repo \
    --ref 4f2a91c8e3b7d05a6c1f8e2b9d4a70c3e5f81b26
...decoded file content...

$ gh pr review 7 -R owner/repo --comment \
    --body "## Summary ...\n\n## Lint findings ...\n\n## Checks ..."
{"reviewId":2418809931,"state":"COMMENTED","pullNumber":7,
 "headSha":"4f2a91c8e3b7d05a6c1f8e2b9d4a70c3e5f81b26","author":"review-bot",...}
```

Each `gh` command is one capability proposal, not an operating-system process. There is no real
`gh` executable, checkout, or filesystem. Arbitrary `gh api` routes are refused because a generic
GET would collapse separately authorized capabilities into everything the token can read.
The finite `gh api user` route requires its own `gh.user-self.read` grant, and listing or reading
branches with `gh api repos/OWNER/REPO/branches[/BRANCH]` requires `gh.branch.read`. This reviewer
example requests neither.

The comment capability pre-reads the pull request and pins the head it observed in its POST.
The agent supplies the metadata head SHA using `--match-head-commit`, so a moved head refuses
before the POST. A push between the provider pre-read and submission is not prevented. The agent’s orders
say not to retry: the new revision needs a new review. Drafts may receive comments, but closed or
merged pull requests are refused. On exit 5 the review may already be posted, even if the
reply was unreadable or named another commit. Check the pull request before posting again.

The final Slack answer reports what was posted and its review ID, after which the Agent session
returns to `active` (or the fallback reaction is removed). On an internal failure it instead
receives the fixed sentence `The agent could not complete this request.`; model, provider, and
transport error text never leaks back into chat.

The route is `mode: persistent`, so a follow-up like “explain the first finding” can use the compact
`(question, answer)` pair kept in gateway memory. Tool calls and GitHub output are not retained.
Nothing is written to disk or sent to the broker, and an idle timeout or changed grant drops the
history.

## 7. Inspect execution traces

Enable the optional broker telemetry block for authorization and provider-effect spans.
Correlate a review using its trace id in the configured collector. Current core does not use
the legacy audit/checkpoint file settings. Keep the collector within the deployment's trust
boundary; provider credentials and signed download URLs remain broker-side.

## Refusals worth knowing

| Symptom | Likely cause |
|---|---|
| `You're not authorized to use this agent.` | Subject outside the attestor grant, no identity mapping, or no `agent.prompt` policy |
| Authorized sender, zero capabilities | Capability policy’s `context.agent` or `context.via` does not match the session policy |
| `head-changed` | New commits arrived after inspection; start a new review instead of retrying |
| `pr-closed` | Pull request is closed or merged; no comment was posted |
| Broker says a capability has no constraint set | Policy and `broker.yaml` disagree; startup failed closed |
| Broker says credential is unknown or host is uncovered | Credentials file is absent/misnamed or lacks `api.github.com` (or the `providerSettings.gh.baseUrl` authority) |
| `invalid-settings` on every `gh` call | `providerSettings.gh` has an unknown key or invalid pin settings, or `baseUrl` carries a query, fragment or userinfo |
| Gateway exits naming an environment variable | Slack or model credential variable is unset; only its name is logged |

Approval, request-changes, and merge do not produce runtime provider errors here: they are absent
from the session. A model-written command using one reports the exact missing capability and exits
`127`; policy and constraints independently omit it as defense in depth.

## Current limitation

`dekopon-gatewayd` and `dekopon-brokerd` run under one UID in this example because the broker socket is
owner-only. The attestor grant therefore provides attribution and deny-by-default shape, not
isolation from another process under that UID. A dedicated gateway UID remains committed direction.

Prompt injection is not solved. Repository text can manipulate model output and remain in a
persistent conversation until its bounds evict it. Containment comes from explicit capabilities,
trusted identity mapping, per-message authorization, broker-held credentials, constrained provider
execution, and trusted attribution — not from trusting the summary.

## Related

- [dekopon's Slack example](https://github.com/dekopon-agents/dekopon/blob/main/docs/deploy.md#slack) — app manifest, tokens, and Slack identifiers.
- [the provider](../../README.md) — capability grants and the opt-in GraphQL execution grant.
- [`design.md`](https://github.com/dekopon-agents/dekopon/blob/main/docs/design.md) — how a message becomes a checked capability call.
- [`dekopon-brokerd`](https://github.com/dekopon-agents/dekopon/blob/main/crates/dekopon-brokerd/README.md) — broker configuration and recovery.
- [`security-model.md`](https://github.com/dekopon-agents/dekopon/blob/main/docs/security-model.md) — trust boundaries and limitations.
- [`examples/catalog/dekopon.yaml`](https://github.com/dekopon-agents/dekopon/blob/main/examples/catalog/dekopon.yaml) — a smaller catalog-only reviewer declaration.

`gh pr view --json files` reads up to 3,000 files with one metadata request and up to
30 file requests. Operators using this expansion need a larger `gh.pull-request.read`
request grant than this metadata-only example; 32 requests and 1 MiB per response
accommodate files plus either reviews or comments. Requesting all three with 30 file
pages needs 33 requests and fails at the broker’s default 32-request ceiling.
A byte or request refusal fails the whole read without partial output.

## Batch 1 grant choices

Four of the five pre-Actions capability ids retain their grants; `gh.pull-request.diff` has a wider one. The PR read grant allows two requests.
Text `pr view` shows the title, state, author and URL before the body in one GET.
In text mode, `pr view --comments` uses the second GET for the first 100 issue comments. Stderr reports
when there are more and points to `--json reviews`, which uses a GraphQL POST after the metadata GET.
Only one page of reviews fits this grant. With `pr view --comments --json`, include `comments`
in the field list or the command exits 2 before HTTP. The same rule applies to `issue view` for agents granted `gh.issue.read`.
The agent's normal metadata selection still makes one request.
Diff name-only, patch and exclusions
share the diff's grant of three requests: the diff, the base commit and one POST that looks up the guides.
The COMMENT grant still allows one pre-read and one POST, with a 16384-byte request ceiling.
Optional line-comment arrays fit that grant and require a positive line and validated content path;
the review body can accompany them. The provider checks the aggregate serialized limit before HTTP.

To enable `gh.pull-request.approve` in another reviewer, grant it separately in the catalog,
Cedar actions and broker constraint sets. Allow `POST` to `api.github.com` with two requests
per invocation and bind a credential with Pull requests: Write. The
approval query and mutation both go to `/graphql`. The COMMENT reviewer above uses its REST
grant.

The three new issue-comment capabilities are deliberately absent from this reviewer. An owner
who enables `gh.issue.comment-edit`, `gh.issue.comment-delete`, or `gh.issue.comment-edit-or-create`
must add each chosen id separately to the catalog, Cedar actions and broker constraint sets:
external-write, Medium risk, Issues: Write, allowedMethods `[POST]`, allowedHosts `[api.github.com]`,
and up to eleven requests (ten lookup pages plus one mutation). PR numbers additionally need
Pull requests: Read for GraphQL lookup. They use fixed documents and never accept a query or API path.
They edit/delete issue comments and have no PR-head dependency. The compound edit-or-create id
has its own grant because its fallback creates a comment. Its receipt says `"action":"edited"`
or `"action":"created"`. None of the three gives a read capability POST.

## Actions read grants

The example additionally grants `gh.run.list` (21 GETs) and `gh.run.read` (29 GETs),
with Actions: Read and, for extracted annotations, Checks: Read (GitHub Apps only). The separate `gh.actions.logs.read` grant brings the total to eight.
Use run list by PR branch or each head SHA to investigate history: `pr checks` reads only the
current head and collapses repeated checks. Inspect coverage before claiming a complete history.
Run view supports explicit attempts and jobs; a selected job reports its completed duration
against the entire selected attempt's job count. Ordinary run reads fetch no logs or artifacts. The separate log capability needs Actions: Read,
`maxRequests: 32`, `signedDownload: github-actions-logs-v1` and
`maxResponseBytes: 131072`. The dedicated `assets.rootPath` spool is broker-owned, 0700,
and separate from broker state and provider paths. It retains API-only credential destinations; storage redirects
are native and unauthenticated. Allow 30 seconds for the shared request budget.
Search with `gh run view 7 -R octo/hello --log-failed | grep FAILED`, or use `--log` for all jobs.
If no job failed, stderr gives the selected attempt's conclusion.
Each plain log line starts with the job name and a tab. The command reads backwards in
64 KiB windows and prints each job in file order. Check stderr for `--job` commands for
unread jobs (exit 3) and `--log-cursor` commands for earlier lines (exit 0 if otherwise
successful). While other jobs still run, finished jobs are printed first, then stderr names
the running ones (exit 8). Retry by job ID if hints were omitted.
If the log changed, start over without `--log-cursor`. If the download link expired or lost
authorization, repeat the command to get a new link. Both cases exit 75.
Signed storage is covered by scripted signed-download component tests and has no cassette.

Caller-chosen run-list limits, including the default 20, stop collection once that many
eligible runs are available. Check stderr for a limit notice and the number of disabled
workflows whose runs were omitted. Use `--all` to include them. A cut list retains its
coverage note and exits 0 when otherwise complete. The 21-GET grant is
a worst-case ceiling; a one-page workflow catalog and sufficient first-page runs use three
GETs. Count mismatches, unread annotation successors, and a page bound reached before the
requested count remain incomplete (exit 3). If Checks access is refused during
`run view`, the run and jobs still print. Check `annotationCoverage` and the reason on
stderr before drawing conclusions from missing annotations. Unknown start times, and an end before its start,
retain the read with null durations and explicit partial duration coverage.

Received run pages are checked in full for identity/count consistency before returning at a
caller limit. A terminal count mismatch still exits 3 with retained rows, without another GET;
a consistent page containing additional rows remains a normal limit note with exit 0.

### Optional batch 4b grants

The eleven new Actions capabilities are disabled by default. Use the per-id methods,
permission and request bounds in the root README's “Actions writes, workflows and caches”
table when deliberately enabling one. The commented broker entries are templates only;
add matching Cedar actions and agent capability entries explicitly. Deployment grant
changes are the operator's to make, outside this example. With a rerun or cancel grant, add the
root README's [request fence](../../README.md#allowing-reruns-of-one-workflow), so that only
the workflow files and events you name can be rerun or cancelled.

`gh.workflow.run` is High risk because its selected ref executes workflow code with
repository secrets. Workflow view requires `--yaml` with `--ref`; built-in dynamic
workflows support metadata reads but have no repository YAML. Key-form cache deletion
and `--all` each refuse discovery exceeding twenty matching targets before writing.

`gh.content.write` is not granted by this reviewer. Its native `gh repo write-file` extension
requires a separate Contents: Write grant and the exact file/run-branch fence in the
[disabled example](../content-write/README.md); none of this example's eight grants changes.
The reviewer also omits `gh.branch.create`, `gh.commit.create` and `gh.pull-request.create`.
The separate [proposal bindings](../proposals/constraints.yaml) and
[request fences](../proposals/policies.cedar) show how to scope those writes.

The root README documents the optional writer's exit-status/stderr outcomes and how to handle
broker timeouts before deciding whether another write is appropriate.

This reviewer has neither `gh.pull-request.label-add` nor `gh.pull-request.label-remove`.
The [pull request label example](../../README.md#pull-request-labels) shows how to
grant each direction separately and limit both to named labels in one repository.
Each edit handles repeated names once, ignoring case. Omit whitespace around each name.
