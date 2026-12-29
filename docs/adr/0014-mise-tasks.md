# ADR 0014: mise runs the tasks and pins the tools

- Status: accepted
- Date: 2026-10-29
- Amended: 2026-12-27 (#168: CI's `vibe-check` job runs every check it can,
  some with its own commands); 2026-12-28 (#212: CI no longer runs the
  report-only `cargo audit`)

## Context

Every dev, hook, CI and release command lived in a `Justfile`, while the
tools those commands need came from several separate places. Contributors
installed Bun, Lefthook, convco and cargo-llvm-cov by hand, and CI got them
from `oven-sh/setup-bun` (on `latest`), `taiki-e/install-action` and
`extractions/setup-just`. Nothing tied the versions a contributor ran to the
versions CI ran.

## Decision

[`mise.toml`](../../mise.toml) replaces the `Justfile`. It is the single
source of truth for every command and the tools they need:

- **`[tools]`** pins exact versions of Bun, Lefthook, convco,
  cargo-llvm-cov, cargo-deny, cargo-audit and cargo-mutants. `mise install`
  sets up a contributor's machine. Rust stays with rustup and
  `rust-toolchain.toml` (latest stable; every crate's `rust-version` is the
  floor, and the API image builds on the matching `rust:1` tag).
- **`[tasks]`** carries every former recipe, with names namespaced by colon
  (`format:api`, `check:openapi`, `e2e:up`). Aggregates (`check`, `lint`,
  `test`, …) list their dependencies explicitly, not through `foo:*`
  wildcards. mise runs a task's dependencies in parallel.
- **CI installs mise with `jdx/mise-action`**. Each job installs only the
  tools it needs (`install_args`) and sets `MISE_TASK_RUN_AUTO_INSTALL=false`,
  so `mise run` never fetches the rest. Steps call `mise run <task>`, as the
  hooks in `lefthook.yml` do, with the exception below.
- **vibe-check runs CI's checks.** The action in CI's `vibe-check` job runs
  the checks [`vibe-check.toml`](../../vibe-check.toml) lists. Where it has a
  check of its own it uses that, with the tool versions it pins or the
  project's lockfile does, instead of the task; the tasks remain what
  contributors and the hooks run, so a change to one of them may need the same
  change there. Every other gate is a `[[repo.command]]` that calls its task. A
  check moves there only when it blocks on everything its task blocks on.
  Outside it stay the PR title (linted again on an edit, without a full run),
  the composed stack, and the `ci-ok` aggregate. CI does not run `cargo audit`:
  `mise run audit:vuln` reports without failing, and `rust.advisories` blocks
  on every advisory `deny.toml` does not ignore, transitive and unsound ones
  included, in the crates the build's dependency graph reaches.
- **Bash lives in `scripts/`.** mise renders inline `run` strings as Tera
  templates, so bash syntax such as `${#x}` cannot appear there. A task
  whose body needs more than a short POSIX command calls a script, as the
  `check-*` gates already did. `scripts/compose` picks podman or docker for
  every compose task (`CONTAINER_ENGINE` overrides it), replacing just's
  `container_engine` variable; `scripts/up` holds the `up` task's Dex check.
- **`api/.env` is loaded by `scripts/with-dotenv`** in front of every task
  that runs the API, its tests or compose. As with just's `set
  dotenv-path`, a variable the shell already set wins over the file, so
  `DATABASE_URL=… mise run coverage` reaches the database it names. Its
  parser reads plain `KEY=value` lines (quotes, `export` and comments
  included) but, unlike dotenvy, does not expand `${VAR}`. Tasks that read
  no environment (format, lint, codegen, `dev:web`) skip it. mise's
  own `env._.file` is not used: it lets the file override the shell, and in
  a top-level `[env]` it would also export the file into any shell where
  mise is activated.

## Consequences

- Contributors need mise, and a clone's `mise.toml` must be trusted once
  (`mise trust`). Without mise the git hooks fail.
- Dependabot does not update `mise.toml`, so its pins are bumped by hand.
  The GitHub Actions ecosystem still covers `jdx/mise-action` itself.
- `scripts/check-compose` reads the `e2e:down` command from `mise.toml` with
  `mise config get` and fills in its `{{vars.*}}` itself. The command
  `mise run --dry-run` prints is for display: mise shortens it in some
  environments (#187).
