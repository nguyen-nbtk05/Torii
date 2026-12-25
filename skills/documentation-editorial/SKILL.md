---
name: documentation-editorial
description: Write, selectively edit, synchronize bilingual English and Vietnamese documentation, and verify claims against current Rust code, contracts, and tests. Use whenever modifying README files, docs/, contracts/, or skill files.
---

# Documentation Editorial Skill

## Purpose

Use this workflow when authoring, updating, translating, synchronizing, or reviewing any maintained repository documentation (`README.md`, `README.vi.md`, `docs/`, `docs/vi/`, `AGENTS.md`, or `skills/`).

Repository rules in [AGENTS.md](../../AGENTS.md) remain authoritative. This skill turns those rules into operational steps, reference guides, and automated verification through `cargo xtask quality`.

---

## Core Invariants

1. **Verify from the codebase before writing.** Never rely on memory or copy claims from another document without inspecting current `Cargo.toml`, source code, contracts, and tests.
2. **Never hardcode volatile project state.** Query live crate lists, implemented features, configuration options, and test counts directly during the task.
3. **Edit selectively, not mechanically.** Preserve accurate prose and structure; revise only passages with clear technical, terminological, structural, or consistency defects.
4. **Keep one fact in one authoritative home.** Place detailed schemas, protocol invariants, and trait contracts in `docs/contracts/` and cross-link rather than repeating them across `README` and `architecture`.
5. **Protect frozen evidence.** Never alter files matched by `frozen_paths` in `xtask/policy.toml` merely to fit newer edits.
6. **Keep bilingual parity honest.** English and Vietnamese counterparts must align in meaning, heading hierarchy, scope, and limitations using natural technical phrasing.
7. **Surface contract conflicts first.** If documentation and source code disagree on a shared contract invariant, report the discrepancy instead of silently hiding it.

---

## Reference Loading Guide

Read only the references required for the active documentation task:

| Reference file | Purpose | When to load |
| --- | --- | --- |
| [references/document-types.md](references/document-types.md) | Document roles, reader audiences, detail-level boundaries, and anti-duplication rules | Mandatory before editing `README*`, creating a new document, reorganizing sections, or moving misplaced content |
| [references/style-and-bilingual.md](references/style-and-bilingual.md) | Direct engineering prose, Markdown conventions, and EN-VI technical glossary | Drafting prose, fixing tone, formatting Markdown, or synchronizing EN-VI pairs |
| [references/code-verification.md](references/code-verification.md) | Live verification commands and source-of-truth files in the Rust workspace | Checking crate layout, implemented capabilities, CLI options, or contract interfaces |
| [references/review-checklist.md](references/review-checklist.md) | Editorial acceptance review, pre-commit checklist, and automated `xtask` commands | Auditing finished edits before staging, committing, or opening a PR |

---

## Five-Step Workflow

### Step 1: Survey and classify

Read [AGENTS.md](../../AGENTS.md) and [references/document-types.md](references/document-types.md) before modifying scope or structure.

For every section or paragraph you plan to edit, confirm its purpose, target audience, required detail level, owning document, and editorial action (keep, condense, move, or cross-reference).

### Step 2: Verify live system state

Run the read-only verification commands in [references/code-verification.md](references/code-verification.md) for every technical area touched by the edit so documentation never claims unimplemented features as completed.

### Step 3: Edit selectively

Apply focused edits within the document's assigned responsibility, obeying the single-line Markdown prose rule and clear technical tone in [references/style-and-bilingual.md](references/style-and-bilingual.md). Move deep schemas or protocol specifications into `docs/contracts/` and leave a concise cross-link.

### Step 4: Synchronize English and Vietnamese

Update the paired language file so heading counts, nesting levels, supported scope, limitations, and relative links match symmetrically. Resolve relative links inside `docs/vi/` to Vietnamese targets whenever a localized counterpart exists.

### Step 5: Validate before commit

Complete the manual editorial review in [references/review-checklist.md](references/review-checklist.md) first, then run the automated gate:

```bash
cargo xtask quality
cargo test -p xtask
```

Inspect `git status --short` and `git diff` to verify no unintended source files or frozen artifacts changed.
