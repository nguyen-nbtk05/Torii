---
name: feature-pr
description: Workflow for creating, implementing, validating, and merging an optional feature branch into main for Torii.
---

# Feature PR Skill

## Purpose

Use this workflow when isolating a larger feature, risky refactor, or shared contract change on a branch targeting `main` in Torii.

---

## Start From Main

Before starting new branch work:

```bash
git switch main
git pull --ff-only origin main
```

Create a dedicated branch:

```bash
git switch -c <type>/<feature>
```

Do not start a new feature from an old completed feature branch.

---

## Branch Scope

One branch should represent one coherent feature or checkpoint.

Good examples:

```text
feat/ssh-connection-pool
feat/sftp-browser
feat/agentless-monitor
feat/built-in-editor
fix/conpty-resize
```

Avoid broad branches such as `feat/backend`, `feat/ui`, or `feat/everything`, and avoid person-based branch names.

---

## Before Implementation

Read [AGENTS.md](../../AGENTS.md), then read the relevant contract under `docs/contracts/` and the current source code in the repository rather than assuming interfaces from memory.

Identify:

- files owned by the feature
- shared-contract files that must not be modified casually
- dependencies already available in `main`
- dependencies not yet available

Do not silently recreate a missing shared abstraction inside an unrelated feature branch.

---

## During Development

Keep changes scoped to the feature's responsibility.

Commit only after a coherent checkpoint with passing relevant tests.

If the feature exposes a missing shared abstraction, decide whether the logic can stay local or whether a shared contract genuinely needs to evolve in a separate commit or PR.

---

## Before Commit

Run targeted tests first, check any documentation changes against [the documentation editorial skill](../documentation-editorial/SKILL.md), and run the full local gate:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace
```

Review `git status` and `git diff` to ensure there is no debug code, leftover `dbg!`/`println!`, unrelated formatting churn, accidental generated file, secret value, or unintended shared-contract change.

---

## Commit

Stage only the files belonging to the checkpoint and write a concise behavior-oriented commit message.

Examples:

```text
Implement SSH connection pooling and keepalive
Add SFTP recursive transfer pipeline with traversal guard
Implement Linux and macOS agentless monitor parsers
Add GPUI split-pane workspace shell
```

Push the feature branch.

---

## Before Pull Request

Check whether `main` changed materially while the feature was in progress and rebase when appropriate:

```bash
git fetch origin
git rebase origin/main
```

After resolving any conflicts, re-run the full local gate and push safely:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask quality
cargo test --workspace
git push --force-with-lease
```

Never use plain `--force` when updating a rebased remote feature branch.

---

## Pull Request and Merge

Open `<feature branch> -> main` containing one coherent feature.

Before merge, confirm that CI is green (quality, Linux tests, Windows tests, and aggregate checks), feature scope is complete, no unrelated files changed, and no shared contract changed accidentally.

Do not merge a partially implemented feature merely because existing tests pass.

After merge, update local `main` and delete the completed feature branch:

```bash
git switch main
git pull --ff-only origin main
```

---

## Parallel Work

Prefer independent branches targeting `main` rather than stacking feature branches on top of each other.

When feature B depends on a shared contract introduced by feature A, merge feature A into `main`, update local `main`, and then create or rebase feature B from the updated `main`.
