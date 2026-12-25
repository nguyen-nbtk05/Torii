# Document Types and Repository Architecture

## Responsibility Matrix

Each maintained document owns a narrow slice of facts and serves a clear reader intent. Check this table before adding sections or moving content.

| Document group | Audience | Primary role | Out of scope (cross-link instead) |
| --- | --- | --- | --- |
| `README.md`, `README.vi.md` | Users, evaluators, contributors | Concise product overview, supported platforms, key features, install/build steps, high-level limits, and links to deep docs | Exhaustive database schemas, wire-protocol edge cases, internal module trees |
| `docs/architecture.md`, `docs/vi/architecture.md` | Maintainers, contributors | Layer dependencies, crate boundaries, ownership across domain/protocol/UI layers, and high-level data flow | Per-field wire schemas, step-by-step user tutorials, PR changelogs |
| `docs/contracts/*.md`, `docs/vi/contracts/*.md` | Implementers, reviewers, test authors | Authoritative data schemas, trait/service invariants, security boundaries, failure modes, and cancellation rules | Marketing summaries and milestone checklists |
| `docs/roadmap.md`, `docs/vi/roadmap.md` | Project leads, contributors | Main milestones, sequencing, completion criteria, dependencies, and open gaps | Implementation diaries, commit logs, temporary refactor batches |

---

## Detail-Level Control by Document Type

Detail granularity follows the target document's audience rather than forcing every file to be either ultra-short or exhaustive.

| Document group | Target detail level | Include | Exclude |
| --- | --- | --- | --- |
| `README.md`, `README.vi.md` | Orientation and practical onboarding | Purpose, Windows/Linux focus, feature summary, build/run commands, and links to docs | Internal Rust symbol dumps, SQL schemas, raw internal structs, and developer-only CI scripts |
| `docs/architecture.md`, `docs/vi/architecture.md` | Structural software design | Dependency direction, layer ownership, concurrency/session ownership, and crate layout once finalized | Exhaustive field tables and user onboarding walkthroughs |
| `docs/contracts/*.md`, `docs/vi/contracts/*.md` | Authoritative technical specification | Exact invariants, error/cancellation semantics, security boundaries, persistence/wire schemas, and test expectations | High-level product pitches and milestone tracking |
| `docs/roadmap.md`, `docs/vi/roadmap.md` | Milestone planning and status | Functional capabilities per milestone, current status, dependencies, and remaining acceptance criteria | Temporary work codes, PR numbers, and line-by-line changelogs |

---

## One Fact, One Authoritative Home

Avoid duplicating volatile details across multiple documents:

1. Keep detailed behavioral invariants and schemas in one owning contract under `docs/contracts/` (with its mirror under `docs/vi/contracts/`).
2. Summarize a contract in one or two sentences inside `README.md` or `docs/architecture.md` and link directly to the owning contract section.
3. Distinguish clearly between planned milestones, draft contracts, and currently implemented functionality verified in source code and tests.
