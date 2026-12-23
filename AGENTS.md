# AGENTS.md — SigmaOS-hexdump

## Build & Test

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

## Rules

- No unsafe code (`#![forbid(unsafe_code)]`).
- No hardcoded secrets — env vars or secret manager only.
- GPL-3.0-or-later. SigmaOS identity only; no upstream project references.
- Single `main` branch; feature branches only for work needing tests.
- Tests follow AAA pattern.
- Component manifest: `COMPONENT.toml`. Interconnect: `tools-sigmaos.sh`.
- NO DEMO & NO STUB — real working code only.

## Component notes

- Faithful port of the util-linux `hexdump` engine: BSD `-e`/`-f`
  format-string parser (`count/size "fmt"` units), presets
  `-b/-c/-C/-d/-o/-x`, identical-block suppression (`*` lines, `-v`),
  end-address trailer, `-n`/`-s`/`-v`, strtosize suffixes (KiB..YiB).
- `src/lib.rs` is the format engine (`add_fmt`, `add_preset`,
  `add_default`, `dump`/`dump_chunk`); `src/main.rs` is the CLI
  (arg parsing faithful to util-linux, multi-file + stdin handling,
  `doskip` semantics).
- Differential contract: output must stay byte-identical to the
  reference `hexdump` for the supported option surface; extend the
  `tests/` fixtures (captured from the reference) when adding specs.

## Repository Skill

- Read `.agents/skills/sigmaos-hexdump-maintenance/SKILL.md` before changing code, tests, manifests, or documentation.
- Also load `~/.agents/skills/sigmaos-universal-component-maintenance/SKILL.md` (universal rules for all SigmaOS repos).
- Also load `~/.agents/skills/sigmaos-engineering-principles-extended/SKILL.md` (domain-specific rules).
- Also load `.agents/skills/sigmaos-debian-mint-parity/SKILL.md`, `.agents/skills/sigmaos-testing-and-verification/SKILL.md`, and `.agents/skills/sigmaos-docs-wiki-and-security/SKILL.md`.
