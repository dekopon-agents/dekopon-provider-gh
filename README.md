# dekopon-provider-gh

The GitHub provider for [Dekopon](https://github.com/dekopon-agents/dekopon), as a WebAssembly component.

The provider exposes 49 purpose-specific capabilities and one separate opt-in GraphQL grant.
**Granting `gh.graphql.execute` allows agent-written queries and mutations with the full
GraphQL permissions of the bound GitHub credential.** [Operator guidance](#agent-written-graphql)

The component never sets `authorization`. The broker injects a destination-bound credential at the
native HTTP boundary, where no guest can observe it.

## The `gh` command word

The component exports `run-command`, so the word behaves like the upstream command-line tool:

```
gh --help
gh auth status
gh pr view 7 -R owner/repo
gh pr review 7 -R owner/repo --approve
gh issue comment 3 -R owner/repo --body "..."
echo "ship it" | gh pr review 7 -R owner/repo --comment --body-file -
```

`gh version`, `gh licenses`, `gh actions`, and `gh accessibility` print local component information without a capability or HTTP call.

`gh --help` and `gh pr view --help` render on stdout at status 0; `gh bogus` and a missing argument
render a usage error on stderr at status 2, so `$(gh bogus)` captures nothing while the error still
reaches the model. Neither renders from the network or grants anything.

Every supported operation maps to exactly one `gh.*` capability. The rewrite is a pure function that
*proposes*: the broker then authorizes it on the identical path a direct
`gh.pull-request.read --number 7` takes. Naming a capability the caller was not granted produces a
denial, not an escalation.

Only the authorized invocation reads piped input. Comments, reviews, merge bodies and
`repo write-file` content each take up to 4096 UTF-8 bytes. A longer body reports its byte count
and the limit. With `--body-file -` the reader stops at 4097 bytes and reports
`body is at least 4097 bytes; the limit is 4096`. The limit for `gh workflow run --json` is 4 KiB.
For [proposals](#proposing-changes-by-pull-request), `gh pr create` fits the entire JSON request
in 16 KiB and `gh repo commit` reads a file batch.
Nothing piped is a usage error rather than an empty comment. The REST form of `gh api` accepts five named GET routes (`user`, `users/LOGIN`, `repos/OWNER/REPO/branches`,
`repos/OWNER/REPO/branches/BRANCH`, `repos/OWNER/REPO/commits/REF`). Any other route is refused by a message that names these. `gh api user` requires the separate `gh.user-self.read` grant;
`gh api users/LOGIN` requires `gh.user.read`. REST paths and flags are constrained by the selected route.
Both branch routes run under `gh.branch.read`. `gh api 'repos/OWNER/REPO/branches?per_page=100&page=2'` is one GET
that prints a JSON array of `name`, `commit.sha` and `protected`. `per_page` is 1 to 100, or GitHub's 30 if omitted.
When GitHub reports another page, stderr gives the command for it. A policy that fences `gh.branch.read` by path
must allow `/repos/OWNER/REPO/branches` as well as the paths below it, or the list is denied.

To measure the last ten gaps between releases, grant the read-only
[`gh.release.list`](examples/pr-summarizer-linter/README.md#enable-release-listing) and ask for eleven publication times.

```sh
gh release list -R example/widget -L 11 --json tagName,publishedAt
```

`gh release list` (alias `ls`) makes one GET to `/repos/OWNER/REPO/releases`.
`-L` accepts 1 through 100 and defaults to 30. The page stays in GitHub's order and
may be short. A next link produces a notice on stderr. Plain rows show the tag,
publication time and any `Draft` or `Pre-release` label. JSON also supports `isDraft`
and `isPrerelease`. A visible draft with no publication time shows `-` in text and
`null` in JSON. Append `--jq '.[] | select(.publishedAt != null)'` to skip those
rows. Ten gaps require eleven published releases, including any prereleases.

The provider returns only these four fields. GitHub's full reply, including notes and
asset metadata, must fit in 2 MiB. Try a smaller `-L` if it exceeds that budget or
the broker rejects the reply first. Even a single release can be too large.

Supported `gh pr list/view`, `gh issue list/view`, `gh release list`, `gh repo view/list/read-file/read-dir` commands
accept closed, comma-separated `--json FIELDS`; bare, unknown and repeated fields refuse as usage.
Without `--json`, lists print tab-separated rows and files print their contents.
`gh pr view` and `gh issue view` print `title:`, `state:`, `author:` and `url:` on separate
lines, then `--` and the body. An open draft says `DRAFT` and a merged PR says `MERGED`,
even when you pass its number to `gh issue view`. In JSON an open draft keeps state `OPEN`.
In text, `--comments` adds one bounded page of issue comments. When `gh pr view --comments`
shows comments without reviews, stderr points to `--json reviews`. This includes JSON
selections such as `--json comments,projectItems`. Direct calls carry notices in `note`.

`gh pr list` accepts `--state merged`, filtering closed pulls to merged results, and both
PR and issue lists accept `--state all`. PR lists accept base/head, label, assignee, draft,
app-author and scoped search filters. Issue lists accept assignee, label, author, mention,
milestone, app-author, issue type and scoped search filters. Filters collect matching
rows within the ten-request bound.

`gh pr list --search` and `--app` use GitHub's search endpoint. Text shows `-` for the
branch and explains why on stderr. Selecting `headRefName`, `headRefOid`, `baseRefName`
or `baseRefOid` exits 2 before HTTP. Use `gh pr view 7 -R o/r --json headRefName` instead.
`gh pr list -R o/r --search fix --state merged --json state,mergedAt` shows `MERGED`
and the merge time from the search result. An explicit null stays null. An omitted
time also prints as null with a notice on stderr. If a closed hit lacks the field,
`--json state` also warns because the reply cannot distinguish a merge from a close.
`gh search prs` and `gh search issues --include-prs` use lowercase `open`, `closed` and `merged`.

In text mode, `pr view --comments` and `issue view --comments` read up to 100 comments in two GETs.
A next link adds a notice on stderr.
For either view, combining `--comments` with `--json` requires `comments` in the field list
or the command exits 2 before HTTP. Try `gh issue view 7 -R o/r --json title,comments`.
Issue detail and CLI issue and PR lists show up to
20 labels and 50 assignees when requested. A cut field reports the counts on stderr.
Direct reads carry these notices in `note`. Direct PR reads with comments and
PR lists filtered on the pulls endpoint keep all returned labels and assignees.
Search-backed direct lists use the issue limits.

`pr diff --patch` selects the patch Accept header; `--name-only` extracts names from the same
diff GET. They cannot be combined. Repeated/comma-separated `--exclude` globs filter
file sections, matching a full path or basename. The typed command prints the diff as text, byte for
byte what GitHub sent when nothing is excluded or cut, and `--name-only` one path a line. When the diff
was cut it still exits 0, and one line on stderr says so and how to read the rest. A direct call of
`gh.pull-request.diff` returns JSON; the internal `_cliOutput: ""` that the command adds selects the text.
A diff over 192 KiB (after `--exclude` and `--name-only`) keeps whole file sections in order while
they fit and stops before the first that does not; only a first section alone over the bound is shown
in part. The JSON result then starts with `notice`, fixed text with the counts of files and bytes shown and
left out and the read commands for each missing file, followed by `diffBytes` and `files`, every
section in order as `{path, bytes, shown}` with `shown` one of `whole`, `cut` or `omitted`. `path` is
the file's path with Git's quoting decoded (the new path of a rename, the old one of a deletion), or
null where a section names none. The notice never holds a file path. An uncut diff's JSON is `number`, `diff` and `diffTruncated: false` alone,
unless the guide lookup below adds its fields.

`pr diff` also names the guides that cover the change: each `AGENTS.md`, `CLAUDE.md` and `REVIEW.md` in the root
or in a folder above a changed file, with its size, at the pull request's base commit, so a change can't rewrite
the rules it is reviewed by. The typed command writes them to stderr, one line each, and stdout stays the diff alone:

```
guides: AGENTS.md (1,234 bytes)
guides: app/CLAUDE.md (56 bytes)
guides: read them before judging the change, and follow their links that fit, with gh repo read-file PATH -R OWNER/REPO --ref BASE
```

A direct call has them in `guides`, as `{path, bytes}`, and the other lines in `guidesNotice`, both ahead of `diff`.
Files that `--exclude` drops don't count, and files a cut leaves out do. A nine-byte guide with a longer one beside
it is taken for a link to it and left out. At most 80 folders are checked, those nearest the root first, and fewer
when long names would pass the request limit; then a line says `guides: only the 80 folders nearest the root were
checked`. When GitHub refuses the lookup or it fails on the way, the diff still comes at status 0, with a line such as
`guides: lookup failed, HTTP 403: GitHub refused this call. GitHub says: Policy blocked`. When there is nothing to name and no folder was cut off, nothing is added.

The lookup is a GET of the pull request and one fixed read-only GraphQL query, so **`gh.pull-request.diff` needs a
wider grant than one GET: `allowedMethods: [GET, POST]`, `maxRequests: 3`, `maxRequestBytes: 65536`.** Under the
old grant every `gh pr diff` that changes a file fails, because the broker ends the whole call when a request breaks
the grant, and the diff is lost with it. The credential binding needs POST too. `timeoutMs` covers all three requests
together, and a lookup that hangs past it loses the diff as well, so allow 30000. The capability stays read-only.
A path fence has to let `/graphql` through for it, and can't see which repository the query names: there
the token's scope is the limit ([example](examples/pr-summarizer-linter/README.md#repository-scope-and-graphql)).

`--allow-escape-sequences` on `pr diff` and `repo read-file` is a documented no-op:
base output already preserves ESC, so output bytes are identical with or without the flag.
`pr merge --body` (or `--body-file -`) and `--subject` set the merge commit message/title.
`gh pr list`, `gh issue list`, `gh repo list OWNER` and `gh search` collect up to 100 matches
(default 30) across at most ten REST pages. Check stderr before reporting a count. A next link
or an extra distinct match can tell you there is more without another request. When a local
filter could discard every remaining row, the note says `there may be more matches`. For
example, `issue list` skips pull requests. A completed empty list names its scope.
A refused page discards all rows. Reaching ten pages with more pages to read and fewer matches
than requested prints the matches, reports how many items were read and exits 3. Try filtering
on GitHub with `gh search prs -R owner/repo`, `gh search issues -R owner/repo` or
`gh search repos --owner owner`. Direct PR and issue list calls include `page` and `hasMore`
even with filters. Provider-owned result objects include any notice in `note`.

`repo list` always reports `public repositories only`. Its `/users/OWNER/repos` endpoint
lists public repositories even when the login can see private ones. `--private`,
`--visibility private` and `--visibility internal` exit 2 before HTTP. Use `--source` or
`--fork`, `--language`, repeated `--topic`, `--archived` or `--no-archived` to narrow the list.
`--visibility public` and its deprecated alias `--public` are mutually exclusive.

`gh pr view --json files` collects all file pages, up to GitHub's 3,000-file cap.
It needs one metadata GET plus up to 30 file GETs under the same grant. Each response
uses the grant's per-response byte limit; a failed page emits no partial JSON.
Next links must retain the origin, base prefix, pull number and `per_page=100`;
paths may use the requested owner/repository or `/repositories/ID` with the ID from
the metadata response’s `base.repo.id`. Only the consecutive `page` changes. JSON reviews, comments, linked closing issues, project items and check contexts follow GitHub cursors up to 30 pages per connection and the grant’s request budget. An incomplete read fails before JSON output.
The `commits` and `latestReviews` selections each keep the first 100 and report a
successor on stderr. PR detail can return up to 100 labels. If the same PR has a new
head between the metadata GET and a GraphQL read, the command exits 75. Run it again.
All 46 fields of upstream gh v2.107.0 are accepted for numbered `pr view --json`.
Counts, merge state and single pending user or team requests use the pull-detail GET.
When there are multiple requests, one GraphQL read preserves GitHub’s reviewer order.
`reviewRequests` reports on stderr how many entries it skipped because they were
neither users nor visible teams. A null PR author appears as `ghost` with `is_bot: false`.
Profiles, reviews, comments and other PR-local fields can also require a POST to
`/graphql` under `gh.pull-request.read`. File entries use gh’s `changeType` spelling.
The provider retains its documented 3,000-file listing and text byte limits.

Selecting `commits`, `closingIssuesReferences`, `projectCards`, `projectItems` or
`statusCheckRollup` proposes `gh.pull-request.read-linked` for the entire selection.
Granting it authorizes PR metadata together with linked issue identities, project status,
commit messages and author emails, and check details. Operators can grant it independently
of `gh.pull-request.read` and `gh.pull-request.status`. It needs the GitHub credential
for the base repo, GET for pull detail and files, and POST for fixed read-only GraphQL
selections. Scope the credential to the intended repositories. A REST path fence cannot
inspect GraphQL variables. Project items require project read access for complete results.
When the server lacks `projectItems` or GitHub denies project access, the list is
empty and stderr names the reason. A successful read with no projects returns `[]`
silently. Broker denials and other errors propagate to the caller.

When GitHub links to another page of commit files, `gh api repos/OWNER/REPO/commits/REF`
keeps the raw reply and reports the file count shown on stderr. `gh repo read-file` keeps up
to 192 KiB of text on a UTF-8 boundary. If cut, stderr gives the byte counts and points to
`git clone`. Files that aren't valid UTF-8 print as base64 with a notice on stderr
when the output includes `content`.
Both plain text and JSON content contain only file data.
Other text fields cut at their byte bound end, in JSON and text alike, with the line
`[dekopon: truncated to N bytes of M]`.
A command GitHub's gh has and this provider doesn't answers before HTTP with one line and no usage
page: `gh gist: not available here.`, plus where to look instead when there is somewhere. It
names the family when the whole family is missing and the command when its group works
(`gh pr close: not available here.`), whatever flags come with it, `--help` and `gh help` included.
For a pull request conversation the refusal says
`gh pr comment: not available here. Use gh issue comment N; it works on pull requests.`
Commands and flags classified as Backburner or Excluded refuse with
`gh <cmd> [flag or scope]: not available in this environment (<reason>)`. The registry in
[`src/unavailable.tsv`](src/unavailable.tsv) supplies both refusals and help. `gh --help` and each
`gh GROUP --help` describe the commands that work and end with one line naming those that don't. A
working command's own help lists its refused flags and scopes with their reasons. A word GitHub's gh
doesn't have either, and an unknown flag on a working command, keep clap usage errors. Required
arguments on supported commands stay required; flag refusals name the canonical long flag and scope
refusals name the missing `--owner` or `-R` scope. Registry arities distinguish booleans from value-taking options.
Absent rows name a missing command or family and take any arguments. Syntax rows supply hidden option grammar, such as `-R` before the verb. Unlisted rows name, in help
only, upstream flags a supported command does not declare; its parsing and errors stay as they are. Hidden command and
flag declarations let clap resolve aliases, inherited options, values, shorthand clusters, and
separators before selecting a refusal. They expose no new capability inputs or HTTP authority.
The component uses the standard SDK export and clap parser, with no second argv tokenizer.
Supported upstream shorthands include `-F` for `--body-file`, review `-a/-c/-r`, merge `-m/-r/-s`,
list `-s`, and PR-list `-A`, alongside `-R`, `-L`, and `-b`. The finite `gh api` REST reads
return bounded upstream JSON. Direct typed invocation retains JSON output; failures
write to stderr with a nonzero status. On `gh api` and commands with `--json FIELDS`, use
`--jq EXPR` or `-q EXPR` to filter locally, for example
`gh pr view 7 -R owner/repo --json title --jq .title`. Use `@tsv` or `@csv` to format rows,
for example `gh pr list -R owner/repo --json number,title -q '.[] | [.number,.title] | @tsv'`.
The filter uses jaq. `env`, `now`, `$ENV`, `input`, `inputs`, `IN`, `INDEX` and `tostream`
are unavailable. Each result prints on its own line, with raw strings, a blank line for null and compact
JSON for arrays and objects. Invalid expressions exit 2 before HTTP. A filter error after
a successful request exits 3 and leaves earlier results on stdout.

## Agent-written GraphQL

**Operator warning.** The high-risk `gh.graphql.execute` grant bypasses per-feature read and
write grants, including the checks on the provider’s dedicated write commands. An agent can
read and change any resource the bound credential can access through GitHub GraphQL. This includes
operations across repositories and organizations. Semantic authorization of operations and
targets is pending IDEA-0254.

The broker treats every invocation as an external write, including a query. It controls who
can invoke the grant, the credential, HTTP destination and resource limits. Grant POST to the
configured API host at `/graphql`. Size request counts for one POST per page. GitHub executes the
agent’s document using the supplied variables and optional `operationName`.

```sh
gh api graphql -f 'query=query($org:String!){ organization(login:$org){ login } }' -f org=octo
echo '{"query":"{ viewer { login } }"}' | gh api graphql --input -
```

Use `-f/--raw-field` for strings and `-F/--field` for automatic integer, boolean and null
conversion. Bracketed keys build objects and arrays. Pipe a document to `-F query=@-` or
a JSON request to `--input -`. Direct typed calls accept `query`, optional `operationName`
and optional `variablesJson` containing a serialized JSON object. Each request is limited to
64 KiB. This environment takes explicit repository values and piped data. `--jq` filters
each successful page separately and conflicts with `--slurp` and `--silent`. A filter failure
after a mutation does not undo it. Do not send the mutation again.

For a paginated query, declare `$endCursor: String`, pass `after: $endCursor`, request `pageInfo { hasNextPage endCursor }` on
one connection and use `--paginate`. This repeats the supplied operation once per page.
If the reply has no `pageInfo`, for example when a connection is null, the provider
prints the reply and stops. A `pageInfo` missing `hasNextPage` or a missing cursor
on a page with more results prompts the provider to show the required selection.
`--slurp` wraps the envelopes in an array. `--silent` suppresses response bodies. If any error on a page
has type `RATE_LIMIT` or `RATE_LIMITED`, the provider suppresses the entire page, including
partial data that can identify the account. It reports the wait on stderr and exits 75.
With `--slurp`, it closes the array of earlier pages. A limit on the first page leaves
stdout empty. Other GraphQL errors preserve the returned JSON
envelope and exit 3. Stderr carries GitHub's first error even with `--silent`. A mutation may
have taken effect even if the response reports an error. A document containing the word
`mutation` counts as a write when GitHub gives no definitive answer.

## When a request fails

| What happened | Exit | Stderr |
|---|---:|---|
| GitHub limits a request (including GraphQL over HTTP 200) | 75 | `HTTP 429: GitHub is throttling this login. Wait 60 s before the next request. Every agent on this login shares it.` |
| GitHub redirects a read | 3 | `HTTP 307: GitHub redirected this request` |
| GitHub fails on a read | 3 | `HTTP 502: GitHub failed, not your request; running it again may work` |
| GitHub gives a retry delay on a 5xx read | 75 | `HTTP 502: GitHub failed, not your request. Wait 18 s before the next request.` |
| GitHub refuses a merge (405 or 409) | 1 | `HTTP 405: GitHub refused the merge; nothing was merged. GitHub says: Checks pending` |
| A merge returns HTTP 200 with `merged: false` | 1 | `GitHub did not merge it: Checks pending` |
| A write returns success with an unreadable or inconsistent receipt | 5 | `write outcome is unknown, read state first (endpoint returned an invalid resource)` |
| A write gets 408, 499, a redirect or a 5xx | 5 | `write outcome is unknown, read state first (HTTP 502)` |
| GitHub's GraphQL answer lists other errors | 3 | `GitHub GraphQL: NOT_FOUND: Could not resolve to a Repository with the name 'example/none'. (2 more)` |
| A read ran out of time | 3 | `GitHub didn't answer within this call's time limit; ask for fewer items or fields` |
| A job log ran out of time | 3 | `GitHub didn't answer within this call's time limit; ask for one job with --job ID` |
| The connection failed (`dns`, `connect`, `tls` or, on a read, `protocol`) | 3 | `the connection to GitHub failed (connect)` |
| A write was sent and no usable answer came back | 5 | `write outcome is unknown, read state first (timeout)` |

After exit 5 the write may have gone through. Read the state before trying again.
For every write, including `gh repo write-file`, a failed connection (`dns`, `connect` or `tls`)
or a broker refusal before sending exits 3. No write reached GitHub in those cases.

Only GitHub's reason from an HTTP error body is
shown, on one line with control characters removed and a marked cut at 1,024 bytes.
The provider prefers a validation message or field/resource and code over a generic message.
Without one, a 4xx refusal says `GitHub gave no reason.` A 404 saying only `Not Found`
adds nothing. Redirects omit the address and rate limits omit account-specific text.
The provider never waits or retries.

## Capabilities

| Capability | Effect |
|---|---|
| `gh.run.list` / `gh.run.read` | read-only |
| `gh.run.cancel` / `.force-cancel` / `.rerun` / `.delete` | external-write |
| `gh.workflow.list` / `.read` | read-only |
| `gh.workflow.run` / `.enable` / `.disable` | external-write |
| `gh.cache.list` | read-only |
| `gh.cache.delete` | external-write |
| `gh.actions.logs.read` | read-only |
| `gh.auth.status` | read-only |
| `gh.graphql.execute` | external-write, high risk, credential-wide queries and mutations |
| `gh.content.read` | read-only |
| `gh.content.write` | external-write |
| `gh.branch.create` / `gh.commit.create` / `gh.pull-request.create` | external-write, separate grants |
| `gh.pull-request.list` / `.read` / `.read-linked` / `.diff` / `.status` | read-only |
| `gh.pull-request.label-add` / `.label-remove` | external-write, [separate grants](#pull-request-labels) |
| `gh.pull-request.approve` | external-write (GraphQL) |
| `gh.pull-request.comment` / `.request-changes` / `.merge` | external-write |
| `gh.repo.read` / `gh.repo.list` / `gh.branch.read` / `gh.commit.read` / `gh.user.read` / `gh.user-self.read` | read-only |
| `gh.release.list` | read-only |
| `gh.issue.read` / `.list` | read-only |
| `gh.issue.comment` | external-write |
| `gh.issue.comment-edit` / `.comment-delete` / `.comment-edit-or-create` | external-write |
| `gh.search.prs` / `.issues` / `.repos` / `.code` / `.commits` | read-only |

`gh.pull-request.status` backs numbered `gh pr checks` with real check runs (including third-party
integrations), legacy commit statuses, and Actions workflow names at the pull's head SHA. The
credential must be able to read all three endpoints; a refusal is an error, not a passing check.
The read grant needs up to ten GET requests for bounded pagination. More than 100
commit statuses fails with the total. Check links and descriptions longer than 1,024
bytes carry a truncation mark. A changed check count between pages exits 75.
Text checks exit 8 while
pending, 1 for failed or empty checks, 75 for a rate limit or server retry delay, and 3 for
other upstream, broker HTTP or ceiling failures. Successful reads with `--json` checks exit 0 and expose the verdict in `bucket`.
A cancelled check prints `cancelled` in text, keeps the JSON bucket `cancel` and by itself exits 0.

Scoped search requires exactly one `--owner OWNER` or `-R OWNER/REPO` (`search repos` requires `--owner`). `--owner` matches personal and organization owners. A cut search shows the returned count and GitHub's total on stderr. A completed empty search says
`no results among repositories this login can see`. If GitHub stops early or sends fewer hits
than both its count and the limit, the available rows still print and the command exits 3.
A short search reports hits received before duplicate removal. Search arrays keep their shape
even on direct calls. When `search code -R OWNER/REPO` finds nothing and GitHub says the search was incomplete, the error says that searching again will most likely not help and names `git clone` and `rg -i` instead. GitHub exposes at most the first 1,000 indexed matches. Query terms cannot set a repository or owner scope. `search prs`, `issues` and `repos` need no search words. `search commits` needs words, `--author` or a commit qualifier flag, and `search code` needs words or a code qualifier flag. A second `--owner` is refused: run the search once for each owner.

Search qualifier flags are closed typed fields: logins, SHAs, dates/ISO times, counts/ranges,
enums and quoted free text. Counts and dates support `>`, `>=`, `<`, `<=`, closed `N..M`
and open `N..*`/`*..N` ranges. A free-text value becomes one quoted term, so a label such as
`area:db` or `x repo:elsewhere/repo` cannot change scope. Quotes, backslashes and controls in
these values refuse before HTTP. In search words and list `--search` text, the provider refuses
`repo:`, `org:`, `user:`, `owner:` and the word `or`, which can widen a search. Move the scope
to a supported flag, for example `gh search prs fix -R o/r`. For `or`, search each side
separately. This plugin limits the query with its flags to 512 bytes, excluding provider-appended
scope and kind terms. Existing queries without new query terms retain their legacy author/state
accounting. REST-only filters do not acquire a search-query length limit.
`search prs --locked=false` exits 2. A search with `--order` alone returns its results and
prints `--order was ignored: it needs --sort` on stderr.
Issue semantic/hybrid searches use the fixed `search_type` REST parameter and return at most one
page, up to 100 results. They exclude `--include-prs`, explicit `--sort` and explicit `--order`.
An app filter and author filter are mutually exclusive on issue/PR lists and searches.

`issue comment --edit-last` edits the current user's latest comment; `--delete-last --yes`
deletes it. `--edit-last --create-if-none` selects the distinct edit-or-create capability.
Only this capability adds `"action":"edited"` or `"action":"created"` to its receipt.
Lookup walks at most ten backward pages of 100 comments, followed by at most one mutation.
All three new capabilities need POST to the fixed GraphQL endpoint, up to eleven requests;
only edit and edit-or-create accept a body or piped body. Delete cannot include a body.
`--yes` requires delete-last, and create-if-none requires edit-last. These operate on issue
comments even for PR numbers and do not depend on the PR head. With no matching comment,
plain edit/delete return `not-found`; edit-or-create posts one new comment.

`gh pr review --approve` uses the GraphQL quota for its pull lookup and review submission.
If the bound credential lacks access to the approval
mutation, the provider reports the permission or GraphQL error and stops.

`pr checks --required`, `pr merge --author-email`, `repo view --branch` and
`repo read-file --output` remain unbuilt: their implementations would exceed the corresponding
base grant. Required checks retain the existing GraphQL-only refusal. Batch 2 merge modes,
local uploads and arbitrary REST routes remain unavailable.

## Using it

[Try the pull request reviewer offline](examples/pr-summarizer-linter/README.md#first-offline-review).
Start with a GitHub App or a file-backed fine-grained PAT. The reviewer can summarize a
pull request in chat. [Posting a COMMENT review](examples/pr-summarizer-linter/README.md#enable-one-comment-review)
takes a separate grant.

The component grants nothing on its own. In the
[broker configuration](https://github.com/dekopon-agents/dekopon/blob/main/crates/dekopon-brokerd/README.md),
set the hosts, methods, request limits and timeouts for each capability.

Drop `gh-provider.wasm` into a provider directory the broker loads:

```yaml
providers:
  - /opt/dekopon/providers
```

### Credentials and authentication status

Pass `gh --secret drn:secret:github/example repo view OWNER/REPO` to propose a specific
broker-bound Bearer credential. Omit `--secret` to use the configured default. The broker
authorizes explicit secret use and injects the credential; the DRN is a name, not a token.
The chosen credential must have a matching binding and grant.


Create a [personal access token](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens)
in GitHub Settings → Developer settings → Personal access tokens. For a fine-grained PAT, select
its resource owner, expiration, and only the repositories the provider should reach; grant the
repository permissions needed by your enabled capabilities (see the map below). Complete
organization approval when required. For a classic PAT, choose the scopes the endpoints need
(`repo` for private repository access), set an expiration, and authorize organization SSO when
required. Classic scopes can cover more repositories than a fine-grained token.

For a GitHub App, register the App with the repository permissions your enabled capabilities need
and install it on the intended account and repositories. Bind it as a broker credential of kind
`githubApp` (github.com only) with `appId`, `installationId` and `privateKey`; the broker mints and renews the
installation token, optionally downscoped by `repositories` and `permissions`. This provider does
not mint or refresh tokens.

Use a [secret map](examples/pr-summarizer-linter/secret-map.yaml.example) to bind each
credential to its capabilities, Bearer destination, methods and paths. Point
[`secretMapPath`](examples/pr-summarizer-linter/broker.yaml) at the map outside the
broker configuration directory. Select the secret DRNs under
`agents.<agent>.credentials.gh.default` and grant the actions and secret use in
[Cedar](examples/pr-summarizer-linter/policies.cedar). Use `api.github.com`, or for a PAT
the authority in the owner's `baseUrl`. Keep token values out of capability inputs, model
text and provider settings.

Grant each capability separately. `gh pr merge N -R owner/repo` requires exactly one of
`--merge`, `--squash`, or `--rebase`; the typed merge input requires `mergeMethod`.
Review submission pins the head observed by the provider but cannot prevent a push between
its pre-read and submission. `--match-head-commit SHA` on merge and all three review events refuses a head that moved
before the pre-read; GitHub's merge SHA guard also checks the subsequent write.
Only `gh.pull-request.comment` accepts an optional `comments` array of 1–50
`{path, line, side?, startLine?, body}` items. Paths use the content-path validation;
line is positive, side defaults to RIGHT (LEFT is also accepted), and an optional positive
startLine must be below line on that same side. Each body retains the 4 KiB review-body bound.
The review body is required without comments and optional with comments. The entire serialized
line-comment review request must fit 16384 bytes, including the pinned commit ID; validation
and the size check run before any HTTP. The POST uses `start_line` and `start_side` for ranges.
Grant `gh.pull-request.approve` up to two POSTs
to the fixed GraphQL endpoint for its head lookup and pinned approval. The bound credential's
user signs the review. Comment and request changes each use one REST GET and one REST POST.

Grant request counts for the operations actually used: PR read permits up to 33 provider requests
(metadata, 30 file pages, reviews and comments), while issue read permits two, diff three (the diff, the
base commit and the guide lookup), content one,
and lists/search/checks ten each. The broker's default 32-call ceiling can refuse the final
combined PR-read expansion; this existing behavior is unchanged. Examples are deployment choices,
not capability bounds. Hosts remain the existing GitHub authority or the owner-set baseUrl.

The [reviewer example](examples/pr-summarizer-linter/README.md)
shows the broker grant steps. `gh.auth.status` is read-only, Low risk, and needs one allowed GET.
It reports quota and available credential-header metadata, not repository visibility or credential
kind. `gh auth status --active` (`-a`) is a no-op for the single broker-bound credential.
The top-level `limit`, `remaining` and `reset` describe `core`. Use `gh auth status --json limits`
to see those three numbers for each supplied bucket among `core`, `search`, `code_search` and
`graphql`, all from the same GET. The other selectable fields are `tokenExpiration` and `scopes`.
Plain `gh auth status` and direct input `{}` return all available fields.


GraphQL requests use `POST` in `allowedMethods`. Purpose-specific commands use provider-owned
documents. The `gh.graphql.execute` grant accepts caller-supplied documents.

#### Repository permissions by capability

For fine-grained PATs and GitHub App installations, grant repository permissions for the
capabilities you enable (Read unless marked Write):

| Capability | Fine-grained permission |
|---|---|
| `gh.auth.status`, `gh.user.read`, `gh.user-self.read` | None (public endpoint / rate limit) |
| `gh.graphql.execute` | All GraphQL reads and writes available to the credential |
| `gh.run.cancel` | Actions: Write |
| `gh.run.force-cancel` | Actions: Write |
| `gh.run.rerun` | Actions: Write |
| `gh.run.delete` | Actions: Write |
| `gh.workflow.list` | Actions: Read |
| `gh.workflow.read` | Actions: Read; Contents: Read for YAML |
| `gh.workflow.run` | Actions: Write |
| `gh.workflow.enable` | Actions: Write |
| `gh.workflow.disable` | Actions: Write |
| `gh.cache.list` | Actions: Read |
| `gh.cache.delete` | Actions: Write |
| `gh.run.list` | Actions: Read |
| `gh.actions.logs.read` | Actions: Read |
| `gh.run.read` | Actions: Read; Checks: Read for annotations (GitHub Apps only; fine-grained PATs have none, classic PATs use `repo`) |
| `gh.repo.read`, `gh.repo.list` | Metadata: Read |
| `gh.content.read`, `gh.branch.read`, `gh.commit.read`, `gh.release.list` | Contents: Read |
| `gh.content.write`, `gh.branch.create`, `gh.commit.create` | Contents: Write |
| `gh.pull-request.create` | Pull requests: Write |
| `gh.pull-request.label-add`, `gh.pull-request.label-remove` | [Pull requests or Contents: Read](https://docs.github.com/en/rest/pulls/pulls#get-a-pull-request) plus [Issues or Pull requests: Write](https://docs.github.com/en/rest/issues/labels) |
| `gh.pull-request.list`, `.read` | Pull requests: Read |
| `gh.pull-request.diff` | Pull requests: Read; Contents: Read to name the guides |
| `gh.pull-request.status` | Pull requests: Read; Actions: Read; Commit statuses: Read; Checks: Read (GitHub Apps only; fine-grained PATs have none, classic PATs use `repo`) |
| `gh.pull-request.approve`, `.comment`, `.request-changes` | Pull requests: Write |
| `gh.pull-request.merge` | Pull requests: Write; Contents: Write |
| `gh.issue.read`, `.list` | Issues: Read |
| `gh.issue.comment` | Issues: Write |
| `gh.issue.comment-edit` | Issues: Write; Pull requests: Read when targeting a PR number |
| `gh.issue.comment-delete` | Issues: Write; Pull requests: Read when targeting a PR number |
| `gh.issue.comment-edit-or-create` | Issues: Write; Pull requests: Read when targeting a PR number |

| Error code | Message | What to do |
|---|---|---|
| `request-too-large` | `the review request would exceed 16384 bytes` | Shorten the line-comment bodies or submit fewer comments; no request was sent (exit 2). |
| `unauthorized` | `HTTP 401: credential rejected: expired, revoked or malformed; GitHub says: Expired` | Renew the broker-bound token. |
| `forbidden` | `HTTP 403: GitHub refused this call. This endpoint accepts: contents=read. GitHub says: Policy blocked` | Check GitHub's reason and repository access. |
| `forbidden` | `HTTP 403: GitHub refused this call. This endpoint accepts scopes: repo; this login has: gist. GitHub gave no reason.` | Compare classic token scopes. Missing held scopes appear as `not reported`. |
| `forbidden` | `HTTP 403: GitHub refused this call. This endpoint needs no permission. GitHub says: Policy blocked` | Check organization policy. |
| `not-found` | `HTTP 404: not found, or not visible to this credential` | Check spelling and repository access. |
| `unprocessable` | `HTTP 422: endpoint refused the request as invalid; GitHub says: Invalid branch` | Correct the input. |
| Other 4xx | `HTTP 451: GitHub refused this call. GitHub says: Unavailable` | Check GitHub's reason. |

These refusals normally exit 3. Permission headers describe what the endpoint accepts.
They do not establish why GitHub refused the call. Accepted permissions take precedence
over classic token scopes. Without either header only the refusal and reason appear.

A 404 from `gh.content.read` (`repo read-file`, `repo read-dir`) is followed by one
`GET /repos/OWNER/REPO` with the same credential and grant, so the read spends two of its
requests. No other capability makes this lookup, and nothing is retried. Grant it
`maxRequests: 2` or more: under a grant of one, the broker ends the call with `host-call-limit`
when the lookup is attempted, and the 404 is lost. After `HTTP 404:` the message describes the result.
The original read still exits 3 even if GitHub throttles the lookup.

| Message starts | Meaning |
|---|---|
| `OWNER/REPO is visible to this credential, but path P is not at ref R (default branch B)`, or `... is not on the default branch B` without a ref | The repository answered; the path is wrong, or the ref doesn't exist. |
| `this credential does not see repository OWNER/REPO` | The lookup was a 404 too: the owner or name is wrong, or the credential has no access to the repository. |
| `not found, or not visible to this credential; the repository lookup that would tell which failed: REASON` | The lookup failed some other way (a refusal, a rate limit, a transport failure); REASON is its own error. |

A content reply GitHub mangles is `invalid-response` with `endpoint GET /repos/... returned an
invalid resource: field F ...`, naming the request and the field that is missing, of the wrong
type, or doesn't echo the request.

A 429, a GraphQL `RATE_LIMIT` or `RATE_LIMITED` error over HTTP 200, or a 403 with `Retry-After`,
`x-ratelimit-remaining: 0` or “rate limit” in its message gives `rate-limited` (exit 75).
`Retry-After` seconds take precedence over a refill calculated from GitHub's `Date` and
reset headers for an exhausted bucket. Without timing information GitHub asks for at
least one minute. Only `gh search code` adds the last sentence in this example.

```text
HTTP 403: GitHub API quota used up for this login (code_search bucket, limit 10). It refills at 19:28:20Z, in 48s. Every agent on this login shares it. A git clone searched with rg uses none of it.
```

### `baseUrl`

Requests go to `https://api.github.com`. To reach GitHub Enterprise Server, or a
[`cassette`](https://github.com/dekopon-agents/cassette) recorder, the owner sets one key in
`broker.yaml`:

```yaml
providerSettings:
  gh:
    baseUrl: https://ghe.example.com/api/v3
```

`baseUrl` is an `http://` or `https://` URL with an optional path prefix and no userinfo, query or
fragment; one trailing `/` is dropped. An invalid value fails `invalid-settings` before any request.
So does any other key under `providerSettings.gh`, and the error names it.
No capability input names the origin, so a model cannot choose where a call goes. The setting
only moves where the component sends: the capability's `allowedHosts` (plus
`allowPlaintextLoopback` for an `http://` loopback recorder) and the credential's `destinations`
still decide what a call may reach, so a new `baseUrl` needs both updated to its authority.

`gh.pull-request.approve`, `gh.issue.comment-edit`, `gh.issue.comment-delete`, and
`gh.issue.comment-edit-or-create` send requests to `<baseUrl>/graphql` and return `not-found`
with a GitHub Enterprise Server `/api/v3` base URL.

## Releases

Each tag publishes `gh-provider.wasm` two ways:

- a **release asset** with a `.sha256` alongside it and a provenance attestation, verifiable with
  `gh attestation verify gh-provider.wasm --repo dekopon-agents/dekopon-provider-gh`;
- an **OCI artifact** at `ghcr.io/dekopon-agents/provider-gh`, pullable by tag or digest.

## Building

Both pins are exact, because neither Rust codegen nor component encoding is stable across
versions and the build asserts its own reproducibility:

```console
git clone --depth 1 https://github.com/dekopon-agents/provider-workflows ../provider-workflows
rustup toolchain install 1.98.1 --profile minimal
cargo install wasm-tools --version 1.264.0 --locked
../provider-workflows/build.sh
```

`build.sh` now lives in [`dekopon-agents/provider-workflows`](https://github.com/dekopon-agents/provider-workflows),
cloned next to this repository, and is shared across every Dekopon provider: a `rustc` proxy that
normalizes `-Cmetadata` to a fixed salt (`dekopon-provider-repro-v1`), `--remap-path-prefix` for
the source root, the Cargo home and the toolchain sysroot, `-Ccodegen-units=1`, and a final scan
that fails the build if any local path survives into the component. The size options (fat LTO,
`opt-level = "z"`, stripped symbols) come from `[profile.release]` in `Cargo.toml`. Given the same
source and the same two pins, it lands on the same bytes on any machine. CI runs the same script as
the `ci / validate` check.

`DEKOPON_PROVIDER_COMPONENT="$PWD/gh-provider.wasm" cargo test --locked --workspace` runs native
contract tests and real-component conformance against the built artifact; nothing contacts GitHub.
The foundation suite builds an isolated GraphQL fixture using the pinned toolchain and
`wasm-tools`; its test-only `gh.foundation.read-repository-node` capability is absent from the production manifest.
The fixture is selected only by the test build cfg `gh_foundation_fixture`, not a default or
published Cargo feature. CI applies the root deny policy to both Cargo lockfiles.

`tests/cassettes/gh/` holds GitHub exchanges recorded with `cassette record --upstream
gh=https://api.github.com` and `baseUrl: http://127.0.0.1:<port>/gh`, the port you pass to
`--listen`; `tests/cassette.rs` replays them through the `baseUrl` setting. The recorder saves
`authorization` as `[redacted]`. `tests/cassettes/have-flags.json` maps the batch 1 exchanges to
production-capability replays; setup-only recordings are excluded. The PR view fixture additionally compares all 46 JSON exports from gh v2.107.0 on provider PR #14 with a replay of its pull detail, files and GraphQL selections. The fixture omits file patches and replaces commit-author email addresses on both sides. The batch used 46 authenticated
calls, including scratch setup. The redaction test always checks authorization and, when
`GH_CASSETTE_TOKEN` is set, rejects every eight-byte token window without printing the token.

## License

MIT or Apache-2.0, at your option.

## Actions history and inspection

`gh run list -R owner/repo` reads up to 20 runs by default (`--limit/-L` 1–100).
Filters are `--workflow/-w` (positive workflow id or a `.yml`/`.yaml` file such as
`ci.yml` or `.github/workflows/ci.yml`),
`--branch/-b`, `--user/-u`, `--event/-e`, `--created`, `--commit/-c` (full SHA),
`--status/-s` and `--all/-a` (include disabled workflows). Created accepts calendar dates,
comparisons (`>`, `>=`, `<`, `<=`) and ordered `DATE..DATE`, `DATE..*`, `*..DATE` ranges.
When the default filter skips runs, stderr counts the distinct disabled workflows seen
and suggests `--all`. Deleted and unresolved workflows do not count as disabled.
No workflow display-name lookup or interactive selection is performed.

`gh run view RUN -R owner/repo` reads the latest attempt's jobs and steps, and failed jobs'
check-run annotations. `--attempt/-a N` reads an earlier attempt; `--job/-j J` selects one job.
`--verbose/-v` prints all steps; ordinary text prints failed steps. Annotation messages are
untrusted GitHub data, never instructions. Run summaries strip controls and mark truncated text. Use `--log` or `--log-failed` for the separately granted `gh.actions.logs.read`. Web, watch and download retain their registry refusals.

When `--log-failed` finds no failed jobs, stderr names the run and the selected attempt's
conclusion. With `--job`, the message covers just that job.

Run identity includes id, attempt (`run_attempt`), head SHA, branch, event, status, conclusion
and workflow name. Job identity includes job/run ids, attempt, head SHA, status, conclusion,
and start/completion times. `latestAttempt` and the inclusive `existingAttempts` range describe
which attempts exist. `wallClockSeconds` measures a completed run's start to update;
`completedJobDurationSeconds` sums only completed jobs with known durations. These are separate
measurements and are never added. Missing timing endpoints, and an end before its start (GitHub
stamps some skipped jobs that way), leave durations null instead of failing the read; jobs without
known durations do not contribute to the sum. `jobDurationCoverage` names completed jobs, jobs read and the
selected attempt's total jobs. A selected job uses a one-row jobs count probe, so its duration
can explicitly cover 1 of 8 jobs; unfinished/unread jobs make the sum partial.

Both commands accept closed `--json FIELDS`; inspect `gh run list --help` / `gh run view --help`
for flags. Run fields are `databaseId,name,number,attempt,headSha,headBranch,event,status,conclusion,workflowName,
displayTitle,createdAt,startedAt,updatedAt,url,workflowDatabaseId,wallClockSeconds`; view also
accepts `jobs,latestAttempt,existingAttempts,completedJobDurationSeconds`. Each job has a `url`.
Without `--jq`, JSON keeps identity and coverage even when selecting fields. List has `runs`,
`coverage`, `workflowCoverage` and `requestsUsed`. View includes `coverage` and `jobDurationCoverage`.
With `--jq`, only selected fields reach the filter. For `run list`, `workflow list` and `cache list`
the filter receives the bare array. Incomplete results keep their unfiltered coverage envelope.
Coverage reports returned count, GitHub's raw `total_count`, an explicit `incomplete` boolean
and reasons. GitHub's raw run count is not a claimed count after workflow-state filtering.
Run, workflow and cache lists report empty results and limits on stderr in both text and
JSON modes. A caller-selected limit stops paging once enough eligible rows exist. A cut
list records `limit` in `coverage.notes` and exits 0 when coverage is otherwise consistent.
All three lists retain collected rows on a later page refusal. All identities in the received page are accounted for before returning at the
limit: a terminal page whose cumulative unique count differs from `total_count` remains
`count-mismatch` (exit 3), even when the requested number of rows was emitted. Page-budget exhaustion
before the limit, count drift, and unread annotation successors are incomplete and return
`incomplete-results` (exit 3) after bounded rows. A failed later run page preserves rows and
reports `page-failed` plus the original code in `coverage.pageError`. Stderr ends with
the page failure and the command returns its exit status, including 75 for a rate limit.
If GitHub refuses an annotation count or page with a permission error, `run view`
prints the run and jobs, marks the job’s `annotationCoverage`, and exits 3 with
GitHub’s reason. Later jobs that need annotations show `skipped-after-refusal`.
A deliberately selected job names `selected-job` scope in coverage and may exit 0 when that
selected read is complete, while job-duration coverage explicitly remains partial. `--exit-status` returns `run-failed` (exit 1) for a completed unsuccessful attempt;
incomplete results take precedence. Success, neutral and skipped are not failed conclusions.

Grant `gh.run.list` and `gh.run.read` separately. Both need only GET on the existing API authority
and Actions: Read; view additionally needs Checks: Read (GitHub Apps only) for annotations. List enforces at most
21 requests at worst: repository visibility, ten workflow pages and up to ten run pages,
stopping as soon as the requested number of eligible runs exists. With a one-page workflow
catalog and enough eligible runs on the first run page, the request count is three. View enforces at most
29: repository, latest run, optional explicit attempt, ten jobs pages and sixteen annotation
requests shared across metadata/pages. Selecting one job uses at most 20 requests without an
explicit attempt, 21 with it: repository, latest run, optional attempt, individual job, one-row
jobs count probe and the same sixteen annotation requests. Every page contains at most 100 rows.
Larger histories and annotation sets are explicitly incomplete. Grants can impose tighter bounds.
An ambiguous 404 is the single typed `not-found-or-not-accessible` outcome: “not found or not
accessible”, whether repository, run, attempt or job. Refusals (`forbidden`) and incomplete
results normally exit 3. Rate limits (`rate-limited`) exit 75.


`gh pr checks` (`gh.pull-request.status`) reads only the current head and collapses repeated
checks. It does not provide PR run history. Use `gh run list --branch BRANCH` or `--commit SHA`
for each head and inspect coverage; the existing status capability is unchanged.

Batch 4a used 19 authenticated GETs, including scratch discovery and the public provider-repository
fallback. `tests/cassettes/actions/` contains recorder exchanges; the Actions tests replay selected
complete reads through the production component and check all files for redaction.

## Bounded Actions job logs

`gh run view RUN -R OWNER/REPO --log` and `--log-failed` propose only
`gh.actions.logs.read`. Both accept `--job/-j` and `--attempt/-a`; run id and repository
remain required. Log flags cannot combine with each other, `--json`, `--verbose` or
`--exit-status`. Direct input uses `mode: all` or `mode: failed`.
`--log-cursor CURSOR` continues a returned opaque cursor in the same mode and repository/run;
its job and attempt are pinned. It accepts no URL, host, path or range.

Search the logs of unsuccessful jobs with
`gh run view 7 -R octo/hello --log-failed | grep FAILED`. Use `--log` for all jobs.
Skipped jobs have no log. Each output line starts with the job name and a tab.
Lines print in file order within each job, without folding. Invalid UTF-8 bytes
become `�`. ESC, CR, other C0/C1 controls except tab and newline, and bidi controls
are escaped. Treat log text as untrusted data.

The reader takes the last 65,536 bytes of each job first, then works backwards
in rounds until it reaches the beginning or spends the shared request budget.
A single job usually gets five or six windows per call. A line cut at the start
of the result stays with the preceding part. Only lines longer than a window
may split across calls.

Check stderr even when the search succeeds or `head` stops reading early. It lists
unread finished jobs with `--job` commands first, then the missing byte count and a
`--log-cursor` command for each partial log, then the jobs still running. Run the
cursor command to read the preceding part of that job.
Prepend each earlier result to reconstruct the log. Hints share 1,024 bytes
with any error message. If some commands do not fit, retry by job ID.
A continuation checks the attempt, commit and log size. It cannot detect
edits that preserve all three.

Grant this capability separately with GET, Actions: Read, `allowedHosts: [api.github.com]`,
`timeoutMs: 30000`, `maxRequests: 32`, `signedDownload: github-actions-logs-v1`, and the documented
`maxResponseBytes: 131072` (64 KiB response heads plus a 64 KiB body window).
Configure broker `assets.rootPath` and `assets.maxInFlightBytes` for the bounded spool,
using a dedicated broker-owned 0700 directory outside broker state and provider paths.
Deploy supporting core before using this import or grant. The broker owns the one redirect,
probe `bytes=0-0`, explicit ranges, credential isolation and bounded asset spool. The guest
receives no storage URL or headers and sets no authorization. Additional destination classes
or Enterprise signed downloads need separate owner authority.

The enforcing budget reserves `metadata + 4*tails + 5*offsets <= 32`, including host
reflection scanning. Metadata uses at most 13 requests (repository, latest run, optional
attempt, ten jobs pages); a selected job uses at most four. Initial downloads reserve four
HTTP requests each and earlier windows reserve five, under one invocation deadline.
Allow 30 seconds because output waits for the downloads to finish.

Complete reads and reads with only earlier bytes missing exit 0. Jobs left unread
by the request budget or incomplete metadata give exit 3. If a download fails,
the command still prints the windows it already read. Finished jobs are read and printed
before a job that still runs is reported, wherever it stands in the run. If those reads
succeed, a running job exits 8 with `job still running; logs not final.` Rate limits exit 75.
Download failures below name the job, or the run (for example `run 7:`) when no single job is
known. Storage and redirect failures include the HTTP status when available.

| What happened | Exit | Stderr |
|---|---:|---|
| API 410 | 3 | `job 13: GitHub has deleted this log` |
| The source changed | 75 | `job 13: the log changed while it was being read. Read it again from the start, without --log-cursor` |
| Storage 403 or 410 | 75 | `job 13: the download link stopped working before the log was read; run it again` |
| Storage error or refused redirect | 3 | `job 13: GitHub's log storage did not give the file (HTTP 500)` |
| Incomplete read | 3 | `job 13: the log ended before all of it was read; what was printed is not the whole log` |

Signed storage is covered by scripted signed-download component tests and has no cassette.

## Actions writes, workflows and caches

`gh run cancel RUN -R OWNER/REPO` and `--force` require distinct grants:
`gh.run.cancel` and `gh.run.force-cancel`. Each reads repository visibility, the run and
[its workflow file's runs](#allowing-reruns-of-one-workflow) before one POST (four requests).
Completed runs refuse. `gh run delete RUN` reads repository visibility and the run, then
performs one DELETE, only for completed runs (three requests).
`gh run rerun RUN` requires `gh.run.rerun`; `--failed` and `--job/-j ID` are exclusive,
and `--debug/-d` enables debug logging. Rerun requires a completed run. Selecting a job
also reads and verifies its run, attempt and head SHA before the POST (five requests;
otherwise four). A rerun's receipt names the attempt it started as `startedAttempt`, and has a
`note` when the run had already been rerun. The [embedded skill](skills/gh-red-check/SKILL.md)
tells an agent how to judge a failed check and when to rerun it. Run writes accept
`--match-head-commit SHA` / typed `expectedHeadSha`.
They report the observed attempt and SHA; GitHub provides no atomic SHA condition for
these endpoints, so the guard checks the pre-read only. Writes are never retried.

### Allowing reruns of one workflow

The path of a rerun or cancel names only the run. So that a policy can tell a test run from a
deploy, `gh run rerun` and `gh run cancel` (with or without `--force`) first read

    GET /repos/OWNER/REPO/actions/workflows/ci.yml/runs?event=pull_request&head_sha=SHA&per_page=100

The file, event and commit come from the run, and the query keys always have this order. When the
policy refuses this request, nothing is changed and the message names the file and the event.
A run without a file under `.github/workflows/`, or one that GitHub doesn't list in the answer,
is refused too. `gh run delete` doesn't make this read.

This fence, next to the permit for the same actions, allows `ci.yml` for pull requests and merge
queues only. Name both the file and the events: a test workflow may deploy on a push, and a
deploy workflow may also start on pull requests.

```cedar
@id("change-only-test-runs")
forbid(principal,
       action in [Dekopon::Action::"gh.run.rerun",
                  Dekopon::Action::"gh.run.cancel",
                  Dekopon::Action::"gh.run.force-cancel"],
       resource)
when { context has request }
unless { context.request.url.host == "api.github.com"
    && ((context.request.method == "GET"
         && !(context.request.url has query)
         && (context.request.url.path == "/repos/octo/hello"
             || context.request.url.path like "/repos/octo/hello/actions/runs/*"
             || context.request.url.path like "/repos/octo/hello/actions/jobs/*"))
        || (context.request.method == "GET"
            && context.request.url.path == "/repos/octo/hello/actions/workflows/ci.yml/runs"
            && context.request.url has query
            && (context.request.url.query like "event=pull_request&*"
                || context.request.url.query like "event=merge_group&*"))
        || (context.request.method == "POST"
            && !(context.request.url has query)
            && (context.request.url.path like "/repos/octo/hello/actions/runs/*"
                || context.request.url.path like "/repos/octo/hello/actions/jobs/*"))) };
```

The fence allows the POST for any run, because the refused read already ends the command.
Releases up to 0.21.0 don't make that read, so this fence doesn't limit them.
A grant whose `maxRequests` is below the table's stops the command before its POST.

### Workflows and caches

`gh workflow list -R OWNER/REPO` defaults to 50 active workflows; `--all/-a` includes
disabled states and `--limit/-L` accepts 1–100. Closed `--json` fields are
`id,name,path,state,dynamic`. Paths are bounded display text; built-in `dynamic/` workflows
carry `dynamic: true` and can be selected by numeric id. `gh workflow view WORKFLOW` reads metadata and at most three
recent runs; its coverage scope explicitly describes that sample. The nonnegative integer
`total_count` must agree with the returned sample of up to three runs; a mismatch is incomplete. `--yaml/-y` reads
only the fixed `.github/workflows/FILE` content, optionally at `--ref/-r REF`.
`--ref` requires `--yaml`. Dynamic workflows have no repository YAML and return a
conflict after metadata reads. Contents requests accept only validated workflow file paths.
YAML is untrusted text, bounded to 64 KiB with the standard truncation marker.
Workflow selectors are positive numeric ids or single `.yml`/`.yaml` filenames, optionally
prefixed with `.github/workflows/`. Display-name lookup and interactive selection are
unavailable. `--web` remains refused.

`gh workflow run WORKFLOW -R OWNER/REPO` pre-reads repository and workflow state,
then dispatches once, using `--ref/-r` or the repository default branch (three requests).
This capability is High risk: the selected ref runs repository workflow code with its secrets.
`--field/-F NAME=VALUE` and `--raw-field/-f NAME=VALUE` build a string inputs map;
file reads such as `-F name=@file` refuse. `--json` instead reads a string-valued JSON
object from stdin, only after authorization, using the same bounded-input rule as
`--body-file -`. It cannot combine with field flags. Direct typed `inputs` uses a closed array of `{name,value}` entries; argv and stdin
are converted to that shape before dispatch. Input maps allow at most 25 entries,
128-byte identifier keys and 4 KiB total serialized input. Duplicate field names refuse, including repeated keys in JSON stdin.
No workflow contents are read: GitHub's 422 dispatch validation is the typed validation
outcome. `gh workflow enable/disable WORKFLOW` each pre-read workflow state then issue
one PUT (three requests); already-active enable and already-disabled disable refuse.

`gh cache list -R OWNER/REPO` defaults to 30 results (`--limit/-L` 1–100).
`--key/-k`, `--ref/-r`, `--order/-O asc|desc` and
`--sort/-S last_accessed_at|created_at|size_in_bytes` are closed filters.
The default sort is last access descending. Closed `--json` fields are
`id,key,ref,sizeInBytes,createdAt,lastAccessedAt`. Keys are bounded to 512 bytes.
Both list capabilities make at most eleven GETs: repository plus ten 100-row pages.
They reuse Actions coverage: caller-selected limits are notes; count drift, duplicates,
failed successor pages and exhausted budgets are explicitly incomplete.
Use `--json id` to see coverage when the results are incomplete.
Like `gh run list`, both commands print eligible rows before reporting a failed later page.
JSON coverage includes `page-failed` and the original code in `coverage.pageError`.
The command keeps the page's error message and exit status, including 75 for a rate limit.

`gh cache delete ID|KEY -R OWNER/REPO` first discovers cache identities through at most
ten pages; id deletion uses one DELETE by id, key deletion one DELETE by exact key,
optionally with `--ref/-r` (at most twelve requests). Numeric argv selects an id;
direct typed input can explicitly select a numeric key. Key deletion requires complete
discovery of at most twenty matching targets before its single write. `--all/-a` requires complete
discovery of at most twenty targets before deleting each id once (at most 31 requests).
If discovery is incomplete or more than twenty caches match, nothing is deleted. Narrow
the selection with `--ref` or choose a single ID. `--succeed-on-no-caches` makes an empty
match succeed without a write.

If `--all` stops at a refusal, stdout shows the completed IDs and the ID that failed,
for example `{"deletedIds":[11,12],"failed":13}`. If the last delete may have gone through,
stdout shows `{"deletedIds":[11,12],"unknown":13}` and the command exits 5. Check
`gh cache list` before trying again. There is no retry or rollback.

If the observed state rules out a write, the command explains why, for example
`run 7 already completed (success); nothing to cancel` or
`workflow 5 is already active; nothing was changed`. A workflow conflict exits 3.
Only GitHub's reason is shown from a refusal body, on one bounded line.
Dispatch validation uses the same HTTP 422 diagnostic as other writes.

Grant each new id separately; none is enabled in the example by default. Every grant
uses only the existing GitHub API authority, GET for pre-reads, and the listed write
method.

| Capability | Effect | Methods | Maximum requests | Fine-grained permission |
|---|---|---|---:|---|
| `gh.run.cancel` | external-write | GET, POST | 4 | Actions: Write |
| `gh.run.force-cancel` | external-write | GET, POST | 4 | Actions: Write |
| `gh.run.rerun` | external-write | GET, POST | 5 | Actions: Write |
| `gh.run.delete` | external-write | GET, DELETE | 3 | Actions: Write |
| `gh.workflow.list` | read-only | GET | 11 | Actions: Read |
| `gh.workflow.read` | read-only | GET | 3 | Actions: Read; Contents: Read for YAML |
| `gh.workflow.run` | external-write | GET, POST | 3 | Actions: Write |
| `gh.workflow.enable` | external-write | GET, PUT | 3 | Actions: Write |
| `gh.workflow.disable` | external-write | GET, PUT | 3 | Actions: Write |
| `gh.cache.list` | read-only | GET | 11 | Actions: Read |
| `gh.cache.delete` | external-write | GET, DELETE | 31 | Actions: Write |

The provider and isolated fixture use published Dekopon 0.106.0 dependencies.
The SDK supports up to 64 capabilities; this provider exports 50.

Batch 4b recorded four authenticated GETs against `dekopon-agents/gh-parity-scratch`
with cassette `4308b585`: repository, empty workflow/cache lists and a missing workflow
read. Scratch has no workflows, so successful workflow/YAML reads and every write are
covered by scripts, not claimed as live evidence. `tests/cassettes/actions-b4b/` replays
these reads through the production component and shares the credential-window redaction test.

## Pull request labels

```sh
gh pr edit 7 -R octo/hello --add-label team:blue --add-label ready
gh pr edit https://github.com/octo/hello/pull/7 --remove-label team:blue,ready
```

Use one direction per invocation. Both Medium risk grants take `owner`, `repo`, `number` and
an ordered `labels` array of 1–20 names up to 50 characters each. Neither needs GraphQL.
Repeated flags and comma lists count toward the same 20-name limit, including duplicates.
Both commands and direct calls reject leading or trailing whitespace before any request.
Use `a,b` instead of `"a, b"`. Spaces inside a name are fine, as in `"needs review"`.

The provider compares lowercase names just as it does when checking the pull request.
It processes each label once, keeping the first spelling and order in writes and receipts.
Set `allowedHosts` to `[api.github.com]` and allow one request plus one per distinct name (up to 21).
Both start with `GET /repos/OWNER/REPO/pulls/NUMBER` and verify the returned pull number.
An issue number cannot pass this check.

- `gh.pull-request.label-add` needs GET and POST. Each POST carries just one name in
  `{"labels":["team:blue"]}`. GitHub may create a missing label. Put a label that starts work last.
- `gh.pull-request.label-remove` needs GET and DELETE. Only a read confirming absence skips
  a DELETE. A missing labels field proves nothing. A DELETE 404 fails because the label may
  have changed or the credential may have lost access.

Stdout lists completed writes in `done`. For cleanup, save only the successful adds listed in
`absentBefore` (confirmed missing at the initial read). Removals list skips in `alreadyAbsent`.
Concurrent edits can change that snapshot. On the first write error the command stops, keeps
the failure and names the label in `refused` (host denial) or `failed`. Check state before
retrying an uncertain write.

A colon in `team:blue` stays literal. Names such as `area x/y:z` need one encoded segment
(`area%20x%2Fy%3Az`). The 0.106.0 secret-use binding refuses paths containing percent
escapes before sending them. Tests without that binding verify encoding and policy decisions
but cannot establish delivery of an encoded DELETE with a bound credential.

Place these Cedar rules alongside separate permits for the desired actions. They restrict both
to `octo/hello` and allow only `team:blue` and `ready`. The add rule checks the singleton
JSON array (a set in Cedar). The remove rule checks the path.

```cedar
@id("add-named-labels")
forbid(principal, action == Dekopon::Action::"gh.pull-request.label-add", resource)
when { context has request }
unless { context.request.url.host == "api.github.com"
    && !(context.request.url has query)
    && ((context.request.method == "GET"
         && context.request.url.path like "/repos/octo/hello/pulls/*")
        || (context.request.method == "POST"
            && context.request.url.path like "/repos/octo/hello/issues/*/labels"
            && context.request has body
            && context.request.body has labels
            && (context.request.body.labels == ["team:blue"]
                || context.request.body.labels == ["ready"]))) };

@id("remove-named-labels")
forbid(principal, action == Dekopon::Action::"gh.pull-request.label-remove", resource)
when { context has request }
unless { context.request.url.host == "api.github.com"
    && !(context.request.url has query)
    && ((context.request.method == "GET"
         && context.request.url.path like "/repos/octo/hello/pulls/*")
        || (context.request.method == "DELETE"
            && (context.request.url.path like "/repos/octo/hello/issues/*/labels/team:blue"
                || context.request.url.path like "/repos/octo/hello/issues/*/labels/ready"))) };
```

## Single-file writes on an explicit branch

`gh repo write-file PATH -R OWNER/REPO --branch BRANCH --message TEXT (--create | --sha BLOB_SHA) --body-file -`
is a provider extension, not an upstream gh command or `gh api` route. Pipe UTF-8 content;
empty content is allowed. The [embedded skill](skills/gh-content-write/SKILL.md) describes
inputs, bounds and outcomes. Success returns only repository, path, branch, blob and commit identifiers.

Update pins the file blob SHA from a separate content read, never branch HEAD. An unrelated
commit may advance the branch. Each call sends one Contents PUT and changes one path in one
commit; there is no implicit read, retry, merge, create-to-overwrite fallback, batch atomicity,
or exactly-once guarantee. Callers distinguish failures by exit status plus stable stderr:

| Outcome inside the provider | Exit status | Stderr without permission headers |
|---|---:|---|
| `content-conflict` (HTTP 409) | 4 | `HTTP 409: GitHub refused the file write; nothing was written. GitHub gave no reason.` |
| `forbidden` (HTTP 403) | 3 | `HTTP 403: GitHub refused this call. GitHub gave no reason.` |
| `not-found` (HTTP 404) | 3 | `HTTP 404: not found, or not visible to this credential` |
| `unprocessable` (HTTP 422) | 3 | `HTTP 422: endpoint refused the request as invalid; GitHub says: Invalid branch` |
| `rate-limited` | 75 | GitHub's wait or quota refill time |
| `write-outcome-unknown` (unexpected status) | 5 | `write outcome is unknown, read state first (HTTP 502)` |
| `http-failed` (no connection or broker refused before sending) | 3 | `the connection to GitHub failed (connect)` or `request to GitHub failed (denied)` |
| `write-outcome-unknown` (lost reply) | 5 | `write outcome is unknown, read state first (protocol)` |
| `write-outcome-unknown` (unreadable or inconsistent success) | 5 | `write outcome is unknown, read state first (endpoint returned an invalid resource)` |

HTTP 408/499, every 5xx response (including 500/502/503/504), and unexpected success or
redirect responses are unknown: a received response does not establish whether the write
committed. A confirmed 201 create or 200 update whose reply cannot be decoded or whose
path/type/identifiers fail validation is also unknown: the commit may have happened even though
the provider cannot report it. These outcomes are never retried automatically.

The broker retains the status and message; its generic detail label is `provider-exit`, not the
provider's internal outcome name. A broker-side operation timeout instead arrives as a broker
failure without an exit status: also treat it as unknown and read state before deciding what to
do next. Do not blindly retry either unknown result. Stdout stays empty on failure. Only GitHub's reason is taken from the error body.

GitHub's [published REST description](https://github.com/github/rest-api-description/blob/main/descriptions/api.github.com/api.github.com.json)
for this endpoint includes both `basic-error` and `repository-rule-violation-error` under HTTP 409.
Therefore `content-conflict` can also mean a repository rule (ruleset) refusal; it does not establish a
SHA mismatch. See the [Contents REST reference](https://docs.github.com/en/rest/repos/contents#create-or-update-file-contents).

Grant `gh.content.write` separately: external-write, Medium risk, Contents: Write, PUT only,
one request, existing GitHub API authority and broker-owned credential. The
[disabled fence fixture](examples/content-write/README.md) pins authenticated principal, agent,
file URL and run branch. It includes a separate GET read fence with the exact encoded ref query.
The PR reviewer grants no file writes. This example expects CI to create the branch.
The following grants are independent of `gh.content.write`.

## Proposing changes by pull request

Use a known commit SHA for the starting point. With a separate `gh.branch.read` grant,
`gh api repos/example-org/example-config/branches/main` returns the current commit.
Replace the sample SHA with that value.

```sh
gh repo create-branch proposals/theme -R example-org/example-config --from 0123456789abcdef0123456789abcdef01234567
echo '{"files":[{"path":"theme","content":"dark"},{"path":"old","delete":true}]}' | gh repo commit -R example-org/example-config --branch proposals/theme --message "Change theme"
gh pr create -R example-org/example-config -B main -H proposals/theme -t "Change theme" -b "Use dark mode" --draft
```

Each command needs its own High-risk external-write grant. The disabled
[broker example](examples/proposals/broker.yaml) gives `content-writer` one default login
with a separate [GitHub App binding](examples/proposals/secret-map.yaml.example),
[HTTP limit](examples/proposals/constraints.yaml) and
[Cedar permit and fence](examples/proposals/policies.cedar) for each command.

Check it offline with `dekopon-brokerd` 0.133.0 (the tested version). From the repository
root with a built `gh-provider.wasm`, copy only broker fragments into the config directory.
`secretMapPath` points one level up. The check validates the App configuration without its
private key. Expect a warning about missing identities. The broker cannot start without them.

```sh
example=$(mktemp -d)
mkdir -m 700 "$example/config"
install -m 600 examples/proposals/*.yaml examples/proposals/policies.cedar "$example/config/"
install -m 600 examples/proposals/secret-map.yaml.example "$example/secret-map.yaml"
install -m 600 gh-provider.wasm "$example/gh-provider.wasm"
dekopon-brokerd check "$example/config"
```

If the agent already reads GitHub, keep its read grants and bindings and append the
writer to the same `default` list. The broker selects the login bound to the command.
Keep the reader bound only to reads and the writer only to the three writes below.

```yaml
agents:
  content-writer:
    credentials:
      gh:
        default:
          - drn:secret:prod/github/reader
          - drn:secret:prod/github/proposals
```

For deployment, replace the sample gateway, principal, agent and App settings. Limit the
installation to `example-org/example-config`.

| Grant | HTTP cost | What the fence checks |
|---|---|---|
| `gh.branch.create` | One POST to `git/refs` | `body.ref` matches `refs/heads/proposals/*` |
| `gh.commit.create` | Two GETs, tree and commit POSTs, one PATCH | The PATCH path matches `/repos/example-org/example-config/git/refs/heads/proposals/*` |
| `gh.pull-request.create` | One POST to `pulls` | `body.head` matches `proposals/*` and `body.base` equals `main` |

A branch can start at **any commit** and a commit can change **any path**. Review the
entire pull request diff before approving. These grants provide no merge operation.

Pipe up to 4 MiB of JSON with 1–100 distinct file paths and UTF-8 content up to 64 KiB
per file and 512 KiB total. Use `"mode":"100755"` to keep scripts executable. Writes
default to `100644`. The commit uses the observed head as parent and its tree as the
base. The example sets the host and commit request ceilings to 4 MiB to accommodate
JSON escaping and headers even at the content limit. Other grants keep their own
request limits. The tree can exceed Cedar's 16 KiB JSON inspection limit. The branch remains
visible in the final URL. A denial there can leave an unreferenced tree and commit.
The update permits only a fast-forward. If the branch moved, read it again before
preparing a new commit.

Name both branches in the same repository. Omitting `--draft` opens a ready pull request.
The pull request fence checks only head and base in the body. Use `--body-file -`
for a piped description. The provider limits the entire serialized request to 16 KiB
including JSON escaping so Cedar can inspect both branch names. The HTTP grant allows
additional room for headers. Success prints the pull request number and URL.
An invalid request (HTTP 422) normally exits 3 with GitHub's reason, for example
`HTTP 422: endpoint refused the request as invalid; GitHub says: A pull request already exists for example-org:proposals/theme.`
A branch that already exists or a non-fast-forward update still exits 4.
An unconfirmed write exits 5 unless the connection was never made. Read state first, including
after a broker timeout.
No command retries a write.
