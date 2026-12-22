---
name: gh-content-write
description: Write one file or propose a multi-file change on a new branch and open a pull request.
---

## Propose a change

Use only the steps you have grants for. A single `gh repo write-file` costs one PUT
on an existing branch. A new branch, batch commit and pull request cost seven requests.

1. `gh.branch.create` costs one POST. Use a 40-hex commit SHA, replacing the example
   below. If needed, `gh api repos/example-org/example-config/branches/main` reads it
   with the separate `gh.branch.read` grant. If the branch exists, inspect it or pick
   another name.
2. `gh.commit.create` costs five requests regardless of file count. Pipe JSON up to
   4 MiB with 1–100 distinct repository-relative paths. Supply UTF-8 content up to
   64 KiB each and 512 KiB total, or `"delete":true`. Set `"mode":"100755"` for an
   executable or it becomes `100644`. Use a 1–4096 byte message. This commits against
   the observed branch head. If the final non-force update reports a moved branch,
   read the new head and reconcile the change. Earlier objects can remain unreferenced.
3. `gh.pull-request.create` costs one POST. Name both branches in the same repository.
   Use `--draft` if needed. Give a title of 1–4096 bytes and `--body` or `--body-file -`.
   Keep the entire JSON request within 16 KiB including escaping. Return the number
   and URL for review. The reviewer checks the whole diff, including the starting
   commit and every changed path.

```sh
gh repo create-branch proposals/theme -R example-org/example-config --from 0123456789abcdef0123456789abcdef01234567
echo '{"files":[{"path":"theme","content":"dark"},{"path":"old","delete":true}]}' | gh repo commit -R example-org/example-config --branch proposals/theme --message "Change theme"
gh pr create -R example-org/example-config -B main -H proposals/theme -t "Change theme" -b "Use dark mode"
```

On exit 5 or broker timeout the outcome is unknown. Read state before deciding
what to do next. Never blindly retry. Each step requires its own grant.

## Write one file on an existing branch

Use `gh.content.write` for a small create or blob-pinned update.
It is not an upstream GitHub CLI command or generic API passthrough.

```text
gh repo write-file PATH -R OWNER/REPO --branch BRANCH --message TEXT --create --body-file -
gh repo write-file PATH -R OWNER/REPO --branch BRANCH --message TEXT --sha BLOB_SHA --body-file -
```

Pipe UTF-8 content (0–4096 bytes); local file loading is unavailable. Message is required and
at most 4096 UTF-8 bytes. The serialized JSON request must fit 16 KiB, including escaping.
Exactly one of create and SHA-pinned update is required. Obtain the file blob SHA with the
separately granted `gh repo read-file PATH -R OWNER/REPO --ref BRANCH`; it is not branch HEAD.
Direct invocation requires owner, repo, path, branch, message, mode and body; update additionally
requires sha, which create refuses. Unknown fields refuse.

One PUT changes one path in one commit. It never reads, retries, merges or falls back
from create to overwrite. Unrelated commits may advance the branch.
Success returns owner, repo, path, branch, blobSha and commitSha, never submitted content.
Failures leave stdout empty. Use exit status plus stderr, not a named broker detail code:

- Exit 4: `file write refused: content conflict or repository rule violation` (HTTP 409,
  internal name `content-conflict`). GitHub documents repository-rule violations as well as
  basic conflicts under 409; this does not establish a SHA mismatch.
- Exit 3: definitive API refusals, distinguished by stderr: `credential is not permitted to
  make this call` (403 without permission headers), `not found, or not visible to this credential`
  (404), or `endpoint refused the request as invalid` (422). Other exit-3 messages for 401,
  rate limiting, or permission/scope diagnostics are also definitive API refusals.
- Exit 5: `file write outcome is unknown; read state before deciding what to do next`
  (transport failure or unconfirmed/unreadable HTTP reply, internal name `write-outcome-unknown`).
  This includes HTTP 408/499, every 5xx response such as 500/502/503/504, and unexpected success
  or redirect responses; none establishes the write's final effect. A confirmed 201 create or
  200 update whose reply cannot be decoded or whose path/type/identifiers fail validation is also
  unknown: the commit may have happened even though the provider cannot report it.

A broker-side operation timeout is a broker failure without an exit status and must also be
treated as unknown. Read state before deciding what to do next; never blindly retry an unknown
result. See the [outcome and REST documentation](../../README.md#single-file-writes-on-an-explicit-branch).

A skill grants no authority. The owner must separately grant `gh.content.write`, scoped by
principal and agent, with Contents: Write and an exact file/branch request fence. Existing
read grants remain GET-only and must pin their exact ref query.
