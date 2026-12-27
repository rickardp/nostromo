---
status: Active
date: 2026-12-27
---

# ADR-004: Chain any other rustc wrapper

## Decision

Cargo has one `build.rustc-wrapper`, and nostromo occupies it. An optional `rustc_wrapper` setting
names one more wrapper. After its own hook, nostromo replaces itself with
`<rustc_wrapper> <rustc> <args...>`, exactly as Cargo would have run it. Nostromo knows nothing
about what the wrapper does.

`nostromo init` moves a wrapper found in Cargo's user config into `rustc_wrapper` instead of
refusing to install. `--uninstall` restores the line and removes the copy.

**Applies to:** `src/wrapper.rs`, `src/config.rs`, `src/cli/init.rs`, `src/cli/doctor.rs`.

**Constraints:**
- Pass every call through, including probes, with arguments, stdio, environment, signals and exit
  status intact. The only addition is `NOSTROMO_CHAINED=1`.
- Run rustc directly only when the wrapper cannot be started. Never retry after it has started: a
  failure may be a genuine compile error, and outputs may already be partly written.
- No wrapper-specific code, settings or environment variables.
- A `rustc_wrapper` already in nostromo's config wins over the one in Cargo's config.

**Exceptions:** None.

**Enforced by:** `cargo test --test wrapper_chain`.

## Context

Users of sccache had to choose between it and nostromo. Distributing compilation is also planned as
a separate product: nostromo manages disk space and should gain no network code or service.

## Options Considered

### Option 1: Built-in sccache support
- Pro: Could set safe defaults and account for its cache.
- Con: Ties nostromo to one tool's settings, versions and failure modes.

### Option 2: Pass through to any wrapper
- Pro: Small, and works with current and future tools.
- Con: The wrapper's own quirks and cache size remain the user's concern.

## Consequences

**Positive:**
- Seeding, tracking and cleanup work beside a compiler cache or a distributed compiler.

**Negative:**
- `NOSTROMO_CHAINED` stops loops by making any nostromo below the wrapper run rustc directly. A
  cargo started from inside a compile, such as by a proc macro, is therefore not seeded or tracked.
- Files the wrapper keeps outside the store do not count toward `max_size`.
- A wrapper must finish writing to the build-dir before it exits. Afterwards Cargo may release its
  lock, and cleanup may run.
- Versions before this one reject the setting as an unknown key. Remove it before downgrading.
