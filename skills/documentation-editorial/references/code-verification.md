# Code Verification Protocol

## Stable Rules vs Dynamic Project State

Never hardcode volatile crate counts, feature completion claims, CLI flags, schema versions, or test totals inside permanent skill files. Always verify dynamic facts directly from the live workspace before updating documentation.

| Information category | Volatility | Belongs in skill? | Authoritative source to inspect |
| --- | --- | --- | --- |
| Prose tone, Markdown rules, EN-VI glossary | Stable | Yes | This skill's references and `AGENTS.md` |
| Document roles and ownership boundaries | Stable | Yes | `references/document-types.md` |
| Active Cargo workspace members and crate dependencies | Dynamic | No; query live | `Cargo.toml`, `cargo metadata --no-deps --format-version 1` |
| Implemented SSH, SFTP, Monitor, Editor, and Remote Desktop features | Dynamic | No; query live | Actual Rust crate source files and passing unit/integration tests |
| Quality policy, bilingual pairs, and exception entries | Dynamic | No; query live | `xtask/policy.toml` and `xtask/src/` |
| CI jobs and platform matrix | Dynamic | No; query live | `.github/workflows/test.yml` |

---

## Mandatory Read-Only Verification Commands

Before stating or modifying technical facts in documentation, run the relevant checks below and compare observed output against the document being edited:

```bash
cargo metadata --no-deps --format-version 1
cargo xtask quality
cargo test --workspace
```

When documenting a milestone or contract as implemented rather than planned, confirm that the backing Rust types, entry points, and deterministic tests actually exist in the repository.
