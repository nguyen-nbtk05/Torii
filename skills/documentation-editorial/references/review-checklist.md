# Documentation Review Checklist

Run the manual editorial acceptance review first, then run the automated `xtask` gate before staging, committing, or opening a pull request that touches documentation.

---

## 1. Editorial Acceptance Review (Before Automated Checks)

- **Responsibility alignment:** Every added or edited section fits cleanly within the document's role in [document-types.md](document-types.md).
- **Audience-appropriate detail:** `README` stays concise and operator-focused, while deep invariants live in `docs/contracts/` with cross-links.
- **Truthful status:** Documentation never presents planned milestones or draft contracts as already implemented code.
- **Preservation of accurate text:** Existing conforming prose remains intact rather than being rewritten unnecessarily.
- **Bilingual parity:** English and Vietnamese counterparts match in meaning, caveats, heading structure, and localized links.
- **Scope discipline:** Only documentation files required by the task changed.

---

## 2. Automated Gate

```bash
cargo xtask quality
cargo test -p xtask
```

Confirm zero naming or documentation violations and 100% passing `xtask` tests. Any exception added to `xtask/policy.toml` must target one exact `(path, identifier)` or `(path, pattern_id)` pair with a clear reason, never a blanket directory exemption.

---

## 3. Source and Interface Accuracy

- Workspace crate names, commands, and paths match live `Cargo.toml` and `cargo metadata --no-deps --format-version 1`.
- Links and heading anchors resolve across both English and Vietnamese trees.
- Technical terms follow the glossary in [style-and-bilingual.md](style-and-bilingual.md).

---

## 4. Diff Scope Check

Inspect `git status --short` and `git diff --stat` to confirm no unrelated Rust source code, configuration, or frozen test fixture was modified accidentally.
