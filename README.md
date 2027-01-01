# GitHub for Dekopon

Gives a [Dekopon](https://github.com/dekopon-agents/dekopon) agent the `gh` command, as far as you
allow. It can read pull requests, issues, files, checks and job logs, and search. With further grants,
one for each kind of change, it can comment, review, merge, label, commit, open pull requests and run
workflows. The agent never sees your token: Dekopon's broker adds it to each request on the way out.

`gh --help` lists the commands. This isn't GitHub's own `gh`, and what it leaves out it refuses by name.

## Install

```sh
git clone --depth 1 https://github.com/dekopon-agents/dekopon-provider-gh
cd dekopon-provider-gh
release=https://github.com/dekopon-agents/dekopon-provider-gh/releases/latest/download
curl -fsSL -O "$release/gh-provider.wasm" -O "$release/gh-provider.wasm.sha256"
shasum -a 256 -c gh-provider.wasm.sha256
```

Then set up [the pull request reviewer](examples/pr-summarizer-linter/README.md), an agent you ask in
Slack to read a pull request. Its broker settings can be checked before you have a GitHub token or a
Slack app, and are the ones to copy for an agent of your own.

If you have GitHub's own `gh`, it can check that the file was built from this repository:

```sh
gh attestation verify gh-provider.wasm --repo dekopon-agents/dekopon-provider-gh \
  --signer-repo dekopon-agents/provider-workflows
```

A broker that installs its plugins from a registry takes `ghcr.io/dekopon-agents/provider-gh`
[by its digest](https://dekopon-agents.github.io/providers/ship/#install).

Before upgrading, read the [release notes](https://github.com/dekopon-agents/dekopon-provider-gh/releases).
A command you already use can need a wider grant than before, and fails until it has it.

For a local file, replace `gh-provider.wasm` and restart the broker.

For a registry upgrade, change only the `gh` digest in your existing provider set. Run this with your
installation's paths for the provider set, activation lock and store, then restart the broker if it succeeds.

```sh
dekopon-brokerd provider sync --provider-set providers.yaml \
  --lock-file providers.lock.yaml --store store
```

## Give it a login

Use one of these, for only the repositories the agent works in:

- **A GitHub App**, best for a team. Register it with the permissions below, install it on your account
  or organization and choose the repositories. The broker needs the App's ID, the installation's ID and
  the private key, and renews the short-lived tokens itself. Only for github.com.
- **A fine-grained personal access token.** Choose the resource owner, the repositories and an
  expiry. An organization may have to approve it.
- **A classic token**, with `repo` for private repositories, and authorized for single sign-on where
  your organization uses it. It reaches every repository you can.

The [secret map](examples/pr-summarizer-linter/secret-map.yaml.example) says where the login is kept and
which commands may use it.

| GitHub permission | What needs it |
|---|---|
| Metadata: read | repository details, and every other permission here |
| Contents: read | files, branches, commits and releases; a workflow's YAML; the diff, to find the repository's guides for agents |
| Contents: write | writing files, branches and commits; [merging](https://docs.github.com/en/rest/pulls/pulls#merge-a-pull-request) |
| Pull requests: read | reading, listing and diffing pull requests, and their checks; labels, unless you gave Contents: read; editing or deleting a comment on one |
| Pull requests: write | opening and reviewing pull requests |
| Issues: read | issues |
| Issues: write | [opening issues](https://docs.github.com/en/rest/issues/issues#create-an-issue), editing or deleting issue comments; [posting comments](https://docs.github.com/en/rest/issues/comments#create-an-issue-comment) and changing labels unless you gave Pull requests: write |
| Actions: read | runs, workflows, caches and job logs; a pull request's checks |
| Actions: write | rerunning, cancelling and deleting runs; starting, enabling and disabling workflows; deleting caches |
| Commit statuses: read | a pull request's checks |
| Checks: read | a pull request's checks, and the notes on a failed job. Only an App can have it. A classic token uses `repo`; with a fine-grained token these fail on a private repository |
| Projects: read | a pull request's project items |

Each command also needs a grant in the broker that allows its HTTP methods and enough requests.
[The reviewer's `broker.yaml`](examples/pr-summarizer-linter/broker.yaml) lists them and points to the
other examples.

**A GitHub Enterprise Server** needs `providerSettings.gh.baseUrl: https://ghe.example.com/api/v3` in the
broker's settings and the same host in each `allowedHosts` and `destinations`. In the secret map and the
policies, paths start with `/api/v3`, and `/graphql` is `/api/graphql`. Job logs, approving, `gh api graphql`
and editing or deleting your last comment don't work there.

## Let it change things

[`examples/proposals`](examples/proposals/) lets an agent make a branch, commit to it and open a pull
request, and nothing else. [`examples/content-write`](examples/content-write/) lets it change one file on
one branch. [`examples/fences`](examples/fences/) has policies that narrow a grant to one organization, to
reruns of one workflow, or to the labels you name.

## What it leaves open

- **`gh.graphql.execute` grants the token's full GraphQL access.** `gh api graphql` runs any query or change the
  agent writes, in every repository and organization the token reaches, whatever else you withheld.
- **A policy can't always see the repository.** Looking up guides for a diff, approving, reading reviews
  and editing or deleting a comment all use `/graphql`. Limit the token itself to the repositories you intend.
- **What it reads can steer it.** Strangers write pull requests, comments and job logs.
- **Somebody can push while a review is on its way.** An approval is for the commit the agent read, but it
  can land on a pull request with a newer one. A merge can't: GitHub refuses it. Reruns and cancels have
  the same gap.
- **A commit can change any file, and a branch can start at any commit.** A policy sees the branch's name,
  not always the files: a list over 16 KiB is hidden from it. Read the whole pull request before you merge.
- **Starting a workflow runs the code on the branch the agent names, with the repository's secrets.** So can
  rerunning one, or adding a label that a workflow waits for.

## Licence

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), as you choose.

Report a security hole [privately, in the main repository](https://github.com/dekopon-agents/dekopon/security/advisories/new),
not in a public issue.
