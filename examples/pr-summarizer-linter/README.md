# PR summarizer and linter

Ask “Summarize and lint PR 7 in example-org/example-config.” The reviewer reads the pull
request, diff, checks and selected files and replies in chat. It cannot run the repository's
tests or post to GitHub. [Enable a COMMENT review](#enable-one-comment-review) separately.

## First offline review

From the repository root, [build `gh-provider.wasm`](../../README.md#building).
Use OpenSSL and `dekopon-brokerd` 0.183.0, the version tested here. If needed, run
`rustup toolchain install 1.100.1 --profile minimal` and
`cargo +1.100.1 install dekopon-brokerd --version 0.183.0 --locked`.
No GitHub account, Slack workspace or model is needed.

This creates two private directories. Only [broker.yaml](broker.yaml) and
[policies.cedar](policies.cedar) go in each `config/`. The [map](secret-map.yaml.example),
material, component and gateway files stay one level above it. Use disposable data only.

```sh
umask 077
src=examples/pr-summarizer-linter
demo=$(mktemp -d)
for mode in app pat; do
  dir="$demo/$mode"
  mkdir -p "$dir/config" "$dir/assets"
  install -m 600 gh-provider.wasm "$src/dekopon.yaml" "$src/gatewayd.yaml" "$dir/"
  install -m 600 "$src/policies.cedar" "$dir/config/"
  sed "s|/run/dekopon-assets|$dir/assets|" "$src/broker.yaml" > "$dir/config/broker.yaml"
  sed "s|/run/dekopon-secrets|$dir|g" "$src/secret-map.yaml.example" > "$dir/secret-map.yaml"
done

openssl genrsa -out "$demo/app/reader.pem" 2048
dekopon-brokerd check --materialized "$demo/app/config"
```

For the PAT variant, replace the entire App source with the `#pat` line. The agent,
destination, bindings and Cedar policy stay the same. This directory has no App key.

```sh
dir="$demo/pat"
sed -e 's/^#pat //' -e '/^    source:$/,/^    bindings:$/ { /^    bindings:$/!d; }' \
  "$dir/secret-map.yaml" > "$dir/pat-map"
mv "$dir/pat-map" "$dir/secret-map.yaml"
printf %s synthetic-reader > "$dir/reader"
dekopon-brokerd check --materialized "$dir/config"
```

Both checks should print the `reader` login, seven read capabilities including
`gh.pull-request.read`, and `ok`. They validate the local material without minting a
token or testing GitHub access. To exercise the decisions, run the component on loopback.

```sh
DEKOPON_PROVIDER_COMPONENT="$PWD/gh-provider.wasm" cargo test --locked --test example_grants reviewer
```

The [tests](../../tests/support/reviewer.rs) check the App scope in the map and exercise
the file-backed login with the repository's pinned test broker. A synthetic Slack DM
can read PR 7 in one GET. A different repository and a comment both stop before HTTP.
With the opt-in below, naming the reader for a comment still fails. The commenter
makes one GET and one POST with the observed head SHA.

Changing the provider's `baseUrl` only redirects provider requests. The broker mints
App tokens separately at GitHub. Testing minting offline requires a broker test build
with its installation endpoint redirected to a second loopback server. Expect
`POST /app/installations/2000001/access_tokens` with exactly the `repositories` and
`permissions` from the map. Never start the App example against a fake provider
endpoint alone.

## Choose a reader

Use the [permission matrix](../../README.md#repository-permissions-by-capability) for
the actions you enable. For the shipped reads, the layers work together as follows.

| Layer | What to set for `example-org/example-config` |
|---|---|
| App registration | Request read access to Pull requests, Contents, Actions, Checks and Commit statuses. Metadata read comes with repository access. |
| Installation | Install on `example-org`, select only `example-config` and approve the permissions. Use that installation's ID and the App's ID and private key. |
| Installation token | In `source.kind: githubApp`, `repositories: [example-config]` uses the bare name. The broker requests `pull_requests`, `contents`, `actions`, `checks` and `statuses` at `read` on each mint. Omitting either field leaves that part of the installation grant in effect. Neither field can expand it. |
| Broker | `agents.pr-summarizer-linter.credentials.gh.default` lists the reader DRN. Its `httpBearer` bindings limit injection to the named actions, destination, methods and paths. Cedar admits the mapped maintainer via the Slack gateway and limits the agent's actions and named secret use. The broker injects the credential after the component prepares the request. |

Alternatively, select only that repository for a fine-grained PAT, grant the same
reads except Checks and use `source: {kind: secureFile, path: /run/dekopon-secrets/reader}`.
The file holds the raw value without a Bearer prefix. Keep material broker-owned, mode
0600, outside the checkout and gateway configuration. A fine-grained PAT has no Checks
permission. For private check runs and annotations use the App with Checks read.
`gh pr checks` also needs Actions for workflow names and Commit statuses for legacy
statuses. Report refusals as unavailable evidence. A failed lookup never proves CI passed.

## Repository scope and GraphQL

The bindings use the full REST prefix `/repos/example-org/example-config`. This also
blocks numeric `/repositories/ID/...` pagination links. Keep both the token selection
and the path rules aligned when changing targets.

Only `gh.pull-request.read` and `gh.pull-request.diff` also allow POST to `/graphql`.
The provider uses fixed read queries for fields such as reviews and for guide files
at the base commit. The diff needs two GETs and that POST, 65536 request bytes and
30 seconds. Blocking the lookup at the broker loses the diff. A REST path fence cannot
see the repository inside a GraphQL query. The credential's scope is the limit there.
Leave [`gh.graphql.execute`](../../README.md#agent-written-graphql) ungranted. It
admits arbitrary queries and mutations with the credential's full GraphQL authority.

For an additional organization fence, replace `my-org` below and install the rule beside
your permits. When posting is disabled, omit the comment action and its preceding
comma. The rule leaves PR metadata and signed log downloads to their own bindings.
Storage downloads use no
GitHub credential. Only the diff needs a GraphQL exception among the listed actions.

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

## Enable release listing

The optional read-only `gh.release.list` grant uses the reader's existing Contents
read permission. In the assembled example, remove the `#release ` prefix in
`config/broker.yaml` and `secret-map.yaml` and the `//release ` prefix in
`config/policies.cedar`. The binding permits one GET on the exact releases path
for this repository. Keep `allowQuery: true` for the provider's `per_page` limit.

```sh
gh release list -R example-org/example-config -L 11 --json tagName,publishedAt
```

The provider checks a 2 MiB page budget inside the broker's 4 MiB limit so it can
suggest a smaller `-L`. If the broker rejects the reply first, reduce `-L` yourself.
See the [command guide](../../README.md#the-gh-command-word) for drafts and prereleases.

## Enable one COMMENT review

Keep the reader unchanged. GitHub has no comment-only pull request permission.
Give a **separate** fine-grained PAT Pull requests write on just the selected repository.
The `commenter` entry binds it only to `gh.pull-request.comment` under the pull request
REST path. No approval, request-changes, merge or arbitrary GraphQL grant is added.

To try the opt-in offline, run this in the same shell after the reader checks. Select
either directory. The commands remove the `#post ` and `//post ` prefixes from the
agent's posting instructions, default login list, two-request constraint, secret map,
Cedar action and `secret.use` permit. Use synthetic material here too.

```sh
dir="$demo/app"
for file in config/broker.yaml config/policies.cedar secret-map.yaml dekopon.yaml; do
  sed -e 's/^#post //' -e 's|^//post ||' "$dir/$file" > "$dir/updated"
  mv "$dir/updated" "$dir/$file"
done
printf %s synthetic-commenter > "$dir/commenter"
dekopon-brokerd check --materialized "$dir/config"
```

Expect a second login with only `gh.pull-request.comment`. Remove the temporary
`$demo` directory when finished. For deployment, make the
same edits in your private copies and point the commenter at its own secure file.
Reload the broker and gateway. Ask explicitly to post the result. For example, if
`gh pr view 7 -R example-org/example-config --json headRefOid` returned
`4f2a91c8e3b7d05a6c1f8e2b9d4a70c3e5f81b26`, the agent can propose

```sh
gh pr review 7 -R example-org/example-config --comment \
  --match-head-commit 4f2a91c8e3b7d05a6c1f8e2b9d4a70c3e5f81b26 \
  --body "Summary, lint findings and checks for this revision"
```

The provider checks the head again before posting and pins the POST to that commit.
A push can still land between those requests. Review a changed head afresh. Drafts
can receive comments, closed or merged pulls cannot. On exit 5 the review may already
exist. Inspect the pull request before considering another submission.

## Connect a Slack DM

For deployment, follow [core's Slack setup](https://github.com/dekopon-agents/dekopon/blob/main/docs/deploy.md#slack).
Use the same directory layout in a private location with real material supplied by
the operator. Replace the sample App IDs, absolute key or PAT paths, repository names
and asset directory. Use a dedicated mode 0700 broker-owned asset spool.
Set the gateway UID in `config/broker.yaml` and broker UID in [gatewayd.yaml](gatewayd.yaml).
The example assumes one account, so processes under that UID share its authority.
Replace `t0123abcd` in the attestor namespace and subject, and `u0123abcd` in the subject,
with the lowercase team and member IDs. Keep the agent name in [dekopon.yaml](dekopon.yaml),
the route and Cedar policy aligned. Set the model endpoint and name.

From that private directory, check both configs before starting the daemons separately.
The gateway reads its Slack environment variables at boot. Its catalog supplies
instructions. All grants come from the broker.

```sh
dekopon-brokerd check --materialized config
dekopon-gatewayd check gatewayd.yaml
dekopon-brokerd --config config
# In another terminal in the same directory
dekopon-gatewayd --config gatewayd.yaml
```

A DM can prompt the agent only through `workspace-slack` as `maintainer`.
Treat repository text and check messages as untrusted, even in follow-up turns.
The agent reads metadata, then `gh pr diff`, `gh pr checks` and, as needed,
`gh repo read-file PATH --ref HEAD_SHA` with the same repository selector.
It should report incomplete evidence and distinguish failing checks from lint findings.

## Request budgets

For `gh pr view --json files`, raise both `gh.pull-request.read`'s `maxRequests`
and the `pr-metadata` binding's `maxInjections`. A limit of 32 and 1 MiB per response
allows metadata, up to 30 file pages and either reviews or comments. Requesting all
three with 30 file pages needs 33 requests and exceeds the broker's default ceiling.
A byte or request refusal fails the whole read without partial output.

The PR read grant allows two requests.
Text `pr view` shows the title, state, author and URL before the body in one GET.
In text mode, `pr view --comments` uses the second GET for the first 100 issue comments. Stderr reports
when there are more and points to `--json reviews`, which uses a GraphQL POST after the metadata GET.
Only one page of reviews fits this grant. With `pr view --comments --json`, include `comments`
in the field list or the command exits 2 before HTTP. The same rule applies to `issue view` for agents granted `gh.issue.read`.
The agent's normal metadata selection still makes one request.
Diff name-only, patch and exclusions
share the diff's grant of three requests: the diff, the base commit and one POST that looks up the guides.
The optional COMMENT grant allows one pre-read and one POST, with a 16384-byte request ceiling.
Optional line-comment arrays fit that grant and require a positive line and validated content path;
the review body can accompany them. The provider checks the aggregate serialized limit before HTTP.

## Actions read grants

The example additionally grants `gh.run.list` (21 GETs) and `gh.run.read` (29 GETs),
with Actions: Read and, for extracted annotations, Checks: Read (GitHub Apps only). Job logs require the separate `gh.actions.logs.read` grant.
Use run list by PR branch or each head SHA to investigate history: `pr checks` reads only the
current head and collapses repeated checks. Inspect coverage before claiming a complete history.
Run view supports explicit attempts and jobs; a selected job reports its completed duration
against the entire selected attempt's job count. Ordinary run reads fetch no logs or artifacts. The separate log capability needs Actions: Read,
`maxRequests: 32`, `signedDownload: github-actions-logs-v1` and
`maxResponseBytes: 131072`. The dedicated `assets.rootPath` spool is broker-owned, 0700,
and separate from broker state and provider paths. It retains API-only credential destinations; storage redirects
are native and unauthenticated. Allow 30 seconds for the shared request budget.
Search with `gh run view 7 -R example-org/example-config --log-failed | grep FAILED`, or use `--log` for all jobs.
If no job failed, stderr gives the selected attempt's conclusion.
Each plain log line starts with the job name and a tab. The command reads backwards in
64 KiB windows and prints each job in file order. Check stderr for `--job` commands for
unread jobs (exit 3) and `--log-cursor` commands for earlier lines (exit 0 if otherwise
successful). While other jobs still run, finished jobs are printed first, then stderr names
the running ones (exit 8). Retry by job ID if hints were omitted.
If the log changed, start over without `--log-cursor`. If the download link expired or lost
authorization, repeat the command to get a new link. Both cases exit 75.
Signed storage is covered by scripted signed-download component tests and has no cassette.

To compare runs on main, use `gh run list -R octo/hello --branch main --workflow .github/workflows/ci.yml`.
The same workflow id, filename or path works with `gh workflow view`, `run`, `enable` and `disable`
when granted.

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

### Optional Actions grants

The eleven additional Actions capabilities are disabled by default. Use the per-id methods,
permission and request bounds in the root README's “Actions writes, workflows and caches”
table when deliberately enabling one. The commented broker entries are templates only;
add the corresponding secret binding, agent login, Cedar action and `secret.use` permission.
Keep writes off the reader. With a rerun or cancel grant, add the
root README's [request fence](../../README.md#allowing-reruns-of-one-workflow), so that only
the workflow files and events you name can be rerun or cancelled.

`gh.workflow.run` is High risk because its selected ref executes workflow code with
repository secrets. Workflow view requires `--yaml` with `--ref`; built-in dynamic
workflows support metadata reads but have no repository YAML. Key-form cache deletion
and `--all` each refuse discovery exceeding twenty matching targets before writing.

## Other writes

For branch creation, commits and pull request creation, use the separate
[proposal writer](../../README.md#proposing-changes-by-pull-request) and its
[App bindings](../proposals/secret-map.yaml.example). For a single file, see the
[file and branch fence](../content-write/README.md). [Label edits](../../README.md#pull-request-labels)
also require independent grants. None of these writes is part of the reviewer.
