# ADR 0037: One release check that repairs only generated files

- Status: accepted and implemented.
- Date: 2026-12-26
- Requested by the product owner: before a release, the CLI should make
  checking easy and help to make up for mistakes.

## Problem

`check`, `doctor`, `test --all`, `contract snapshot --check`, `contract
breaking` and `migrate --status` each answer one question. Before a release a
person runs them one after another, stops at the first failure, and decides
what a missing tool or a skipped case means. That decision is where mistakes
pass: a skipped check looks like a green one.

## Decision

`preflight` runs all of them and gives one verdict: `ready`, `not_ready` or
`partially_verified`. It contains no rule of its own; every check is the code
of the existing command.

- **It never stops early.** A check that cannot run is `incomplete`. A missing
  tool, credential, probe or case leads to `partially_verified`, never to
  `ready`.
- **Every problem says** what is wrong, where, how to correct it and which
  arguments check only that problem again.
- **The report names its subject**: the commit, whether the working tree
  differs from it, and the build. A difference is itself a problem, because
  results of uncommitted code do not describe the commit.
- **`--fix` writes only what a tool can derive**: the contract snapshot, the
  TypeScript file and empty test cases. A run without `--fix` shows the exact
  differences first. After writing, the check runs again; only that proves the
  repair.

### Which contract was released

Compatibility is a statement about clients that exist, so the comparison needs
the contract of the last release. The committed snapshot is not that: after a
refresh it describes the current code, and a lost route compares as equal. The
first version of this command used it when nothing else was configured and
called such a change compatible.

`contract.released` therefore names the source: the newest Git tag before the
checked commit (`{"tags": "v*"}`), a file, or `{"first": "v*"}` before the first
release. Without it the snapshot still shows what is certainly broken, but the
contract is `incomplete` and the verdict is never `ready`. A tag on the checked
commit itself is ignored, because it names the release under test. A branch or
`HEAD` cannot be named: both move with the change that is to be found.

The first form of the last one was `"never"`. It was right for one release and
then silently wrong: forgotten in the file, it called every later break ready.
The setting now names the tags the releases will have, so the first of them
contradicts it. Guessing instead which tags look like a release was rejected:
in a repository with several programs the guess would stop a first release or
miss a later one.

### What is never repaired

| Situation | Why |
|-|-|
| Breaking change | Refreshing the snapshot would hide it. It needs `--accept-breaking DIGEST`. |
| Unknown compatibility | Without the comparison tool a changed snapshot may hide a break, so it is not written either. |
| Failed expectation | Only its author knows whether the test or the code is wrong. |
| Data, migrations, secrets, access rules | They have effects outside the checkout. |

The digest covers the released and the current contract. The approval of one
change therefore does not cover the next, also when the option stays in a CI
file. A general "allow breaking changes" switch was rejected for that reason.

A generated case carries `skip` and placeholders. It counts as not run until
both are gone; removing only `skip` is not enough.

### Configuration

`apikit.preflight.json` names the files and migration targets that belong to
the release. `waived` leaves out the contract or the commit check with a written
reason that every report repeats. The other checks cannot be waived: an
application that cannot start or fails its tests is not ready.

## Limits

- The report cannot prove that the running program was built from the named
  commit. Build first, in the same job.
- `preflight` starts the resources of the application factory it is given. Point
  that factory at disposable resources, as for `test`.
- It publishes, tags and deploys nothing.
