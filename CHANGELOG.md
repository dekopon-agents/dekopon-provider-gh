# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.62.0] - 2027-01-01

- Open GitHub issues from text or stdin with gh issue create (#145)

## [0.61.0] - 2027-01-01

- Write the full filtered patch to gh pr diff stdout from one fetch (#144)

## [0.60.0] - 2027-01-01

- Add the workflow file's path to gh run view and gh run list (#142)
- Fix the single-file write example to use the agent’s GitHub login (#143)

## [0.59.0] - 2027-01-01

- Build the gh command tree once when packaging the provider (#141)

## [0.58.0] - 2027-01-01

- Diagnose failed checks at the commit the run tested (#140)

## [0.57.0] - 2027-01-01

- Show earlier failures as pending during a workflow retry in gh pr checks (#139)

## [0.56.0] - 2027-01-01

- Skip job and annotation requests for run-only JSON in gh run view (#138)

## [0.55.0] - 2026-12-31

- Judge the selected job in gh run view --exit-status and keep jq usable (#137)

## [0.54.0] - 2026-12-31

- Respect merged and closed searches in gh pr list and issue list (#136)

## [0.53.0] - 2026-12-31

- Use the current Slack DM route and model maps in the PR reviewer example (#133)
- Keep comment links, node IDs and author associations in gh issue view JSON (#134)
- fix: keep author and label identities consistent across PR and issue reads (#135)

## [0.52.0] - 2026-12-31

- Close the GraphQL page array when a later request fails (#132)

## [0.51.0] - 2026-12-31

- Keep one gh search commits result per repository and SHA (#131)

## [0.50.0] - 2026-12-31

- Keep failing PR checks visible when another app passes a check with the same name (#130)

## [0.49.0] - 2026-12-31

- Show all three paths for gh registry upgrades (#128)
- Warn when gh pr view lists fewer or more files than reported (#129)

## [0.48.0] - 2026-12-30

- Make the README an installation guide and test the example Cedar policies directly (#127)

## [0.47.0] - 2026-12-30

- Allow list queries and file reads at a ref in the reviewer example (#126)

## [0.46.0] - 2026-12-29

- List GitHub releases with their publication times (#125)

## [0.45.0] - 2026-12-29

- fix: accept shell paths in gh repo read-dir and read-file (#124)

## [0.44.0] - 2026-12-29

- fix: accept workflow paths in gh run list and gh workflow (#123)

## [0.43.0] - 2026-12-29

- Start the PR reviewer read-only with a scoped GitHub App or file-backed PAT (#122)

## [0.42.0] - 2026-12-29

- docs(examples): use one agent login for proposal writes alongside a reader (#121)

## [0.41.0] - 2026-12-29

- fix: reject issue views that would hide requested comments (#120)

## [0.40.0] - 2026-12-29

- Fix merged PR states and explain missing GitHub data (#117)

## [0.39.0] - 2026-12-29

- Explain gh argument limits, search scope and job log failures (#118)

## [0.38.0] - 2026-12-29

- Explain gh read failures and preserve complete PR and GraphQL results (#119)

## [0.37.0] - 2026-12-29

- Report when gh lists are partial, empty or limited in scope (#116)

## [0.36.0] - 2026-12-29

- Distinguish unconfirmed GitHub writes from refusals and report partial cache deletes (#115)

## [0.35.0] - 2026-12-29

- Report GitHub’s refusal reason and wait time across pages (#113)

## [0.34.0] - 2026-12-29

- Support --jq and -q on gh JSON and API output, including @tsv and @csv (#114)

## [0.33.0] - 2026-12-28

- fix: edit each pull request label once so cleanup reaches the last label (#112)

## [0.32.0] - 2026-12-28

- feat: grant pull request label adds and removals separately (#111)

## [0.31.0] - 2026-12-28

- Preserve GitHub command results under the shared panic checks (#110)

## [0.30.0] - 2026-12-27

- Include `.github` in the fallback advice for incomplete code searches (#109)

## [0.29.0] - 2026-12-26

- Explain what --name-only can miss after a cut gh pr diff --patch (#108)

## [0.28.0] - 2026-12-26

- feat: say GitHub's reason when it refuses a pull request, branch or commit (#107)

## [0.27.0] - 2026-12-26

- fix: `gh search --json url` gives the web page, and the search advice works as typed (#105)
- fix: a cut `gh pr diff` says newer work on the base can show as removed (#106)

## [0.26.0] - 2026-12-26

- fix: print failed jobs' logs while other jobs of the run still run (#104)

## [0.25.0] - 2026-12-25

- feat!: `gh pr diff` names the guides above the changed files (#103)

## [0.24.0] - 2026-12-25

- feat: say what to do when GitHub cannot search a repository's code (#102)

## [0.23.0] - 2026-12-25

- feat: describe every working gh command, and answer an absent one with one line (#97)
- feat: say in gh pr view --help which --json fields need a second permission (#98)
- fix: start `gh search` text with the repository, not the caller's words (#100)
- feat!: `gh pr diff` prints the diff as text (#99)
- Release from main, without a pull request (#101)

## [0.22.0] - 2026-12-25

### Removed

- **Breaking:** `gh pr merge --queue` and its capability `gh.pull-request.enqueue`. The flag is now refused as not built, like `--auto`.
- **Breaking:** the capabilities `gh.pin.update` and `gh.pin.merge`, with their settings `providerSettings.gh.pins` and `providerSettings.gh.pinBotLogin`. While a deployment still sets either one, every call fails with an error that names the key, as it now does for any unknown key.
- **Breaking:** take the grants for `gh.pull-request.enqueue`, `gh.pin.update` and `gh.pin.merge` out of the policy, and their entries out of the broker's `capabilities`, in the same change that takes this version. The broker does not start on a `capabilities` entry for a capability that is gone, nor, with `strict: true`, on a policy that names one.

### Added

- `gh run rerun` and `gh run cancel` first read the run under its workflow file, so a policy can allow rerunning tests without allowing a release. A policy that lists the allowed reads needs `GET /repos/OWNER/REPO/actions/workflows/FILE/runs`, and each command makes one more request.
- The `gh-red-check` skill, which `gh help actions` and `gh actions` point to, says how to judge a failed check and when a rerun is right.
- A rerun's answer names the attempt it started.

## [0.21.0] - 2026-12-23

### Added

- `gh api repos/OWNER/REPO/branches` lists branches, with `?page=` and `?per_page=`, under the existing `gh.branch.read` capability.

### Changed

- A `gh api` route the provider does not have names the routes it has, and no longer says it is refused by policy.

### Fixed

- A run with a skipped job that ends before it starts can be read, instead of failing with `endpoint returned an invalid resource`.

## [0.20.0] - 2026-12-23

### Added

- Create a branch, commit several files at once and open a pull request, each under its own grant.

### Changed

- `gh run view --log` and `--log-failed` print each job's lines in file order, prefixed by the job's name, so they can be searched. Commands for reading earlier lines go to stderr. Older `--log-cursor` values are refused.
- `gh search prs`, `issues` and `repos` run with only a scope, and `commits` with a scope and `--author`. A search that still needs words says what to add, and a second `--owner` is refused with a line that says to run the search once for each.
- A write that got no answer exits 5 and says to read the state first. One that was never sent exits 3.

### Fixed

- A failed request says why: GitHub's first GraphQL error and how many more there were, a time limit, or a failed connection.

## [0.19.0] - 2026-12-22

### Changed

- `gh search code` prints each matching line as `OWNER/REPO:PATH: LINE`, and the path alone when GitHub sends no text. `--json textMatches` has the fragments.
- Code and commit searches print only the repository fields the real `gh` does, so results are much shorter.

## [0.18.0] - 2026-12-22

### Changed

- `gh pr diff` says first when a diff was cut. The result opens with a `notice`, ends at a file boundary, and lists every file with its size and whether it was shown, so a reviewer can read what is missing. An uncut diff is unchanged.
- `gh repo read-file` and `gh repo read-dir` say whether the path or the repository is missing. A 404 is followed by one lookup of the repository under the same grant, so `gh.content.read` needs `maxRequests: 2`.

## [0.17.0] - 2026-12-15

### Changed

- `gh --help` states where each command differs from the real gh and how to find pull requests waiting on review. No command's behaviour, output or error changes.
- Reading a command line no longer builds every command first, so command reads are faster.
- The plugin ships as a smaller component, built with size-optimized release settings.

## [0.16.0] - 2026-12-11

### Added

- Run agent-written queries and mutations with `gh api graphql`, including variables, piped input and cursor pagination. The opt-in `gh.graphql.execute` grant gives full GraphQL read and write access within the bound credential’s permissions. It bypasses per-feature checks.

## [0.15.0] - 2026-12-11

### Added

- Support all 46 upstream `gh pr view --json` fields, including pending user and team review requests. Selections with commit details, linked issues, projects or check rollups use the separately grantable `gh.pull-request.read-linked` capability.

## [0.14.2] - 2026-12-09

### Changed

- `gh run view --log-failed --log-cursor` pages carry twice as much log text, so a long failed job takes half as many calls.

## [0.14.1] - 2026-12-08

### Fixed

- `gh run view --log` skips jobs GitHub skipped instead of failing at the first one.
- `gh run list -w` lists the runs of a disabled workflow it names.
- `gh repo read-dir` lists up to GitHub's 1,000 entries and marks a listing GitHub may have cut, instead of silently stopping at 200.
- `gh pr list --head` filters by head branch instead of returning every open pull request.
- `gh pr diff` names GitHub's oversized-diff refusal and the files fallback instead of an unexpected status.
- `gh repo read-file` names the size of a file over GitHub's 1 MB contents limit instead of reporting an invalid resource.
- `gh issue comment --edit-last` and `--delete-last` find comments written by a GitHub App credential, so `--create-if-none` no longer posts a duplicate every run.
- `gh search code` quotes a multi-word query so it matches as a phrase, and `gh api` accepts a leading slash on the route.
- serde_json 1.0.157 clears RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659 in the provider and fixture locks.

## [0.14.0] - 2026-12-05

### Added

- Select a broker-authorized GitHub credential with `gh --secret DRN`, retaining the configured default when omitted.

## [0.13.1] - 2026-11-20

### Fixed

- The pr-summarizer-linter example uses generic /home/you paths and no longer carries notes about a private deployment.

## [0.13.0] - 2026-11-02

### Added

- create or update one UTF-8 file on an explicit branch with gh repo write-file (gh.content.write).

### Fixed

- `gh pr list`, `gh repo list` and search request only as many rows per page as `--limit` needs when no client-side filter applies, so `gh pr list --limit 1` no longer fails `byte-limit` under a small `maxResponseBytes`; filtered lists still page at 100 rows.

## [0.12.0] - 2026-10-28

### Added

- Cancel Actions runs with a separately granted force-cancel operation.
- Delete Actions caches by id, exact key or a bounded complete collection.
- Delete completed Actions runs after checking their identity and state.
- Disable workflows after checking their current state.
- Discover Actions writes, workflow controls and caches from gh actions help.
- Dispatch active workflows with bounded fields or JSON stdin inputs.
- Enable workflows after checking their current state.
- Inspect workflow metadata, recent runs and bounded YAML at a selected ref.
- List Actions caches with typed filters and bounded coverage.
- List workflows with bounded coverage and closed JSON fields.
- Rerun completed Actions runs or selected jobs with optional debug logging.
- Read bounded Actions job logs with --log, --log-failed and source-byte continuation.
- Read Actions run history with typed filters and explicit coverage.
- Inspect run attempts, jobs, failed steps and bounded check annotations without fetching logs.

### Fixed

- Invalid gh JSON selections now name the valid command fields, and leaf help explains field discovery.
- Report an API 401 on Actions job logs as unauthorized and other unexpected statuses as unexpected-status.
- Find repeated error markers and long failing-step names that cross a log read chunk.

## [0.11.1] - 2026-10-26

### Fixed

- Keep gh root help complete within the core cache limit and expose exclusions on focused help pages.

## [0.11.0] - 2026-10-25

### Added

- Inventory-backed unavailable command and flag refusals with matching help and preserved clap typo errors.
- Upstream flag shorthands and closed JSON selection for auth status.
- Local version, licenses, actions and accessibility output.

### Changed

- Document POST grants for fixed-document GraphQL reads.
- Identify unavailable flags and scopes while preserving required arguments, readable help and base clap errors.
- Preserve upstream flag arity, option values, shorthand clusters and usage errors in gh refusal handling.
- Add scoped PR and issue list filters and state all.
- Add all typed search qualifier flags with closed validation.
- Add public-endpoint repository filters and escape-sequence no-op flags.
- Add single-request patch, name-only and glob exclusions to PR diffs.
- Render PR and issue comments in text.
- Support review head guards, bounded line comments and merge commit text.
- Add separate issue comment edit, delete and edit-or-create capabilities.
- Keep a typed issue label containing a comma as one scoped search term.
- Preserve legacy search query errors and accounting while bounding complete typed queries on new search paths.

### Fixed

- Read complete pull-request file lists through validated GitHub pagination without partial output on failure.

## [0.10.0] - 2026-10-16

### Changed

- gh now refuses removed CLI words and routes finite API reads and numbered checks through existing capabilities.
- Finite read commands support closed `--json` selections and non-TTY text output.
- Pull request and issue reads print upstream-shaped selected JSON or command-specific text, with bounded view details.
- Repository content commands refuse mismatched file and directory responses.
- `gh pr list` and `gh issue list` collect up to 100 matching rows across bounded pages without partial output.
- `gh repo list OWNER` enumerates public repositories through a separate read grant.
- `gh search prs`, `issues`, `repos`, `code` and `commits` accept explicit owner or repository scope with bounded results.
- `gh pr checks` now reports third-party checks and exits 8 while pending, 1 on failure or no checks, and 3 on provider-observed errors.
- `gh api user` returns the authenticated GitHub identity under its own read grant.
- Pull request merge requires an explicit merge method.
- Three redundant read grants are no longer declared.

### Fixed

- Finite `gh api` user, branch and commit reads now return upstream-shaped JSON.
- Build with patched rustls 0.23.46 and Wasmtime 49.0.3.

## [0.9.0] - 2026-10-12

### Added

- Inspect credential quota, expiration, and scopes with `gh auth status`.

### Changed

- Move to provider SDK and testkit 0.45.0 to support additional GitHub capabilities.

### Fixed

- Explain rejected credentials, required permissions or scopes, and ambiguous not-found responses.
- Reject `providerSettings.gh.baseUrl: null` as invalid settings instead of using the default.

## [0.8.0] - 2026-10-08

### Added

- Owner setting `providerSettings.gh.baseUrl` for GitHub Enterprise Server or a recording proxy, defaulting to `https://api.github.com`.

### Changed

- Move to provider SDK and testkit 0.38.0.

### Removed

- The model-facing `endpoint` input on every capability; a call can no longer choose its origin.

## [0.7.0] - 2026-10-04

### Changed

- Move to provider SDK and testkit 0.33.0 and HTTP 1.1.0 imports; preserve all nineteen GitHub capabilities and their authorization boundaries.

## [0.6.0] - 2026-10-03

### Changed

- Move to provider SDK and testkit 0.31.0 with typed stdio streams and brokered HTTP 1.2.0; retain the nineteen GitHub capabilities and their authorization boundaries.

## [0.5.0] - 2026-09-20

### Changed

- Move to provider SDK 0.18.0 and HTTP 1.1.0 bindings; no caller-facing behavior changes.
