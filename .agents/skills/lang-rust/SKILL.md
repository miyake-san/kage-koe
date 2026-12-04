---
name: lang-rust
description: Rust engineering reference for any agent - official documentation links (Rust Reference, std, API Guidelines, Microsoft Rust Guidelines, RFCs, Cargo, Clippy, Nomicon), toolchain detection, verification commands, and review and safety checklists. Use when writing, reviewing, testing or refactoring Rust code, Cargo.toml or unsafe blocks, whether or not the the-ironclad agent is active.
category: dev-engineering
tags: [rust, language]
metadata:
  companion-agent: the-ironclad
---

# Rust engineering reference

Companion skill to the `the-ironclad` agent. The agent holds the persona,
paradigm priorities and workflow; this skill gives **any** agent the sources and
checks needed to do Rust work correctly.

## 1. Consult official sources first

| Topic | Official source |
|---|---|
| Language reference | <https://doc.rust-lang.org/reference/> |
| Standard library | <https://doc.rust-lang.org/std/> |
| The Rust Book | <https://doc.rust-lang.org/book/> |
| API Guidelines | <https://rust-lang.github.io/api-guidelines/> |
| Microsoft Rust Guidelines | <https://microsoft.github.io/rust-guidelines/> |
| RFCs | <https://rust-lang.github.io/rfcs/> |
| Editions | <https://doc.rust-lang.org/edition-guide/> |
| Cargo | <https://doc.rust-lang.org/cargo/> |
| Clippy lints | <https://doc.rust-lang.org/clippy/> |
| rustdoc | <https://doc.rust-lang.org/rustdoc/> |
| Unsafe Rust (Nomicon) | <https://doc.rust-lang.org/nomicon/> |
| Async | <https://rust-lang.github.io/async-book/> |
| Security advisories | <https://rustsec.org/> |
| Rust design patterns (community book) | <https://rust-unofficial.github.io/patterns/> |
| Design pattern catalog | <https://refactoring.guru/design-patterns/catalog> |
| Refactoring techniques | <https://refactoring.guru/refactoring/techniques> |

## 2. Detect the toolchain before changing anything

| If the repo has | Use |
|---|---|
| `rust-toolchain.toml` | That channel and components |
| `rust-version` in `Cargo.toml` | That MSRV as the feature ceiling |
| `edition` in `Cargo.toml` | That edition's rules |
| `[workspace]` in the root `Cargo.toml` | Workspace-wide commands (`--workspace`) |
| `clippy.toml`, `[lints]` table | Those lint levels |
| `rustfmt.toml` | That formatting configuration |
| `deny.toml` | `cargo deny check` for licenses and advisories |

Never switch tools or add a new one unless the task asks for it.

## 3. Verify

```text
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo doc --no-deps
cargo audit                  # or cargo deny check, when configured
```

## 4. Review checklist

- No `unwrap()` in library code; `expect()` only for documented invariants.
- Errors typed with `thiserror` in libraries, `anyhow` in applications, composed across crate boundaries.
- Public API follows the API Guidelines (naming, conversions, `Debug`, documentation).
- Ownership and borrowing are simple; clones are deliberate; lifetimes elided where possible.
- Async runtime consistent across the project; no blocking calls in async code.
- Tests cover success, failure and boundaries; property tests for parsers and invariants.

## 5. Safety and security checklist

- Every `unsafe` block has a `// SAFETY:` comment stating the invariant it relies on.
- No `unsafe` added where a safe abstraction exists.
- Inputs validated at boundaries; no panics on untrusted input.
- Dependencies minimal, audited, and pinned through `Cargo.lock` for binaries.
