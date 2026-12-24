---
name: gh-red-check
description: A GitHub check failed. Read this before you say why, call a test flaky, or rerun a job. It tells a flaky test from a real failure, allows one rerun, and says how to report it.
---

# A red check

A flaky test fails and passes on the same commit. It is a bug in the test or in the code, so it gets reported. A rerun only unblocks the pull request.

## 1. Read the failure

```sh
gh run view RUN -R OWNER/REPO --log-failed | grep -nE 'FAILED|panicked|Failure|##\[error\]' | head -40
```

Name the first test or step that failed and its own message. A job that only collects results from other jobs is not the cause. After a rerun, add `--attempt 1` to see the first failure.

## 2. Decide

- **Broken on the default branch.** `gh run list -R OWNER/REPO --branch main --workflow ci.yml -L 10`, then the failed log of a red one. The same test fails there every time: it isn't this pull request, and a rerun won't help.
- **Real.** The failing test or the code it covers is in `gh pr diff N -R OWNER/REPO --name-only`, or the message names something the change did. Say what to fix. No rerun.
- **The machine.** The runner was lost, a download timed out, a service answered 5xx. No test failed.
- **Maybe flaky.** Nothing links the failure to the change. The same test red now and then on other branches makes it likelier.

Only a pass on the same commit proves a flake. Without one, say "probably flaky" and what points to it.

## 3. Rerun once

For the last two only, when someone wants the check green, and only the failed jobs:

```sh
gh run rerun RUN -R OWNER/REPO --failed
```

- Look at the run's `attempt` first. Above 1, it has had its rerun: read that result instead.
- Refused, by the owner's policy or by GitHub: don't try another way. Give the run's link and ask for "Re-run failed jobs".
- Fails the same way again: treat it as real.
- Never rerun or start a workflow that deploys, publishes or releases.

## 4. Say it

A pass after a rerun is not "all green". Say all of this, in two or three sentences:

- the flaky test's full name and its message
- that it failed and then passed on the same commit, with the link to the run
- that it is a bug to fix, and the likely cause if the log or the test shows one: two things racing, a fixed wait, shared state, the order of tests, the clock

Then look for an open issue on it, `gh search issues "TEST NAME" -R OWNER/REPO`, and link it. If there is none, offer to open one. Don't open it unasked.
