# SigmaOS-hexdump Component Wiki

hexdump(1)-compatible file display tool (-b/-c/-C/-d/-o/-x presets, -e/-f BSD format specs)

## Overview

SigmaOS-hexdump is a SigmaOS component. **Language:** rust · **Tier:** 2 · **Stability:** beta

**Provides:** `hexdump`, `sigmaos-hexdump`

**Depends on:** (none)

**License:** GPL-3.0-or-later · **Maturity:** Implemented

**Test evidence:** cargo test; byte-identical differential vs reference hexdump across presets, -e/-f formats, -n/-s/-v

## Engineering principles

SigmaOS components follow fleet-wide rules: single responsibility,
fail-fast errors, secure defaults, SOLID/GRASP, DRY/KISS/YAGNI,
AAA + FIRST testing, SigmaOS identity only, GPL-3.0-or-later, and
`#![forbid(unsafe_code)]` outside kernel/driver modules.

## Development & verification

Run the build/test/lint gates before committing:

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

See `AGENTS.md` and `COMPONENT.toml` for the full contract and agent rules.

## Roadmap

**Next milestone:** %a floating-point formats, -L color specifier edge cases, hd(1) alias behavior

## See Also

- [Home](Home.md)
- [SigmaOS connector](https://github.com/AaryanSinghChauhan09/SigmaOS) — fleet registry and hub

---

*This page summarizes registry metadata; implementation details are established from the component repository's source, CI, and release evidence.*
