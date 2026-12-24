# AGENTS.md

This file is for agentic coding agents working in this repository. It captures
the commands, conventions, and guardrails that are actually used here.

## Language

Use English consistently for repository documentation, research notes, code
comments, commit messages, and pull request titles and descriptions. Messages to
the owner are in Japanese (see [Owner Conventions](#owner-conventions)).

## Documentation

- Read [docs/README.md](docs/README.md) and the [plan](docs/plan.md) before
  starting work.
- `docs/src/` is the published user docs site; the other Markdown files in
  `docs/` are maintainer docs and are not published.
- The [plan](docs/plan.md) holds the current status and open questions for the
  owner. Work is tracked in
  [GitHub issues](https://github.com/risu729/biwa/issues); there are no roadmap
  phases.
- Record decisions as described in
  [Recording decisions](docs/README.md#recording-decisions); large ones get an
  [ADR](docs/adr/README.md).
- CI, docs deployment, review and merging are in
  [docs/delivery.md](docs/delivery.md).

## Owner Conventions

The owner is risu ([@risu729](https://github.com/risu729)). These are the
owner's standing rules for agents (owner, 2026-11-16 17:07 UTC); the extension
rule in that message is left out because biwa has no browser extension.

- Reply to the owner in Japanese.
- Show the concrete thing, such as a data shape, a real example value, a file or
  code, instead of coining a term and explaining it.
- Write every PR, issue, commit, workflow run and URL shown to the owner as a
  clickable Markdown link, for example
  [#1635](https://github.com/risu729/biwa/pull/1635), never a bare `#1635`, SHA
  or URL.
- Give times to the owner in UTC with JST in parentheses, for example 09:20 UTC
  (18:20 JST).
- Record every design decision the owner makes in the repository: an ADR for a
  large one, otherwise the owning `docs/` page. Nothing lives only in a thread
  or an agent's memory.
- While a design is still under discussion, write no ADR, code or PR for it
  until the owner approves it.
- Have an independent subagent review a plan or proposal before the owner sees
  it.
- One PR per scope. A code PR needs an independent subagent review; after that
  and passing required checks, merge it yourself
  ([merging](docs/delivery.md#merging)).
- Work in cloud sessions and test in cloud Chromium with Playwright first.
- Never request access to the owner's device. Only checks that need the owner's
  real Chrome, profile or real accounts go to a local session: push the branch
  and send the coordinating session what to test and why. Only that local
  session gives the owner hands-on steps.
- That local session opens and prefills every page up to the step only the owner
  can take, and never asks the owner to type into a terminal it opened.

Agent note, not an owner rule: for biwa, testing in the cloud first also covers
the Docker SSH servers that `pitchfork` starts (see
[Test Environment Notes](#test-environment-notes)).

Do not test against a real UNSW CSE account for now (owner, 2026-11-16 17:27
UTC; see
[the plan](docs/plan.md#real-unsw-cse-account-checks)).

## Configuration Defaults

- Do not set a configuration option to the value its tool already uses. Leave it
  unset unless the repository needs a different value. This covers every tool
  configuration here, including `.github/renovate.json`, `mise.toml`, `hk.pkl`,
  `deny.toml`, `release-plz.toml`, `dist-workspace.toml`, `tombi.toml`,
  `docs/tsconfig.json` and the linter and formatter configurations. Check the
  default in the tool's source at the version in use, not in its documentation.
- Keep a value equal to the default when it overrides a different value from an
  extended preset or an earlier rule, such as a Renovate `packageRules` entry
  that restores a default the
  [shared preset](https://github.com/risu729/renovate-config) changes, and say
  in a comment what it overrides.
- The default must be the same in every tool version the repository allows, such
  as each mise version from `min_version`, and on every platform it supports.
  When it differs, raise the minimum in the same change or keep the value with a
  comment that says why.

## Continuing The Work

- Work is tracked in [GitHub issues](https://github.com/risu729/biwa/issues),
  with no roadmap phases (owner, 2026-11-16 17:27 UTC; see
  [work tracking](docs/plan.md#work-tracking)).
- No implementation is in progress. The owner asked only for the repository to
  be ready so work can resume at any time (owner, 2026-11-16 17:28 UTC); start
  an issue when the owner asks for it.
- Once the owner has started work, finishing one PR does not end it (owner,
  2026-11-16 17:07 UTC): continue with the next issue in that scope.

### Issue Labels

Label each issue when opening it. When you encounter an issue missing a
type or an applicable area, infer the missing labels from the report and
discussion and add them without asking. Preserve existing labels. Use only
labels already available in this repository. Keep pull requests unlabeled.

Choose a primary type from `type: bug`, `type: feature`, `type: refactor`,
`type: docs`, `type: task` and `type: security`. Use `type: security` for
security work, including alongside a more specific type such as `type: bug`
when both apply.

Choose the closest applicable area. Use `area: cli` for command behavior,
`area: sync` for file transfers, `area: ssh` for connections and remote
sessions, `area: ci` for builds and releases and `area: dependencies` for
dependency maintenance.

### Picking Up An Issue

1. Read the issue and its comments, [docs/README.md](docs/README.md), the
   [plan](docs/plan.md) and the user docs page for the feature under
   `docs/src/`.
2. If the issue needs a design choice the owner has not made, write a proposal,
   have an independent subagent review it, and ask the owner before writing
   code.
3. Work on a branch from `main`, with tests next to the change (see
   [Testing Conventions](#testing-conventions)) and the owning docs updated in
   the same PR.
4. Run focused tests, then `mise run test` and `mise run check --lint`.
5. Open one PR for the scope, titled as in
   [Commit Message And PR Title Conventions](#commit-message-and-pr-title-conventions),
   with `Closes #N` in the body.
6. Merge as described in [docs/delivery.md](docs/delivery.md#merging).

## Project Overview

- Language: Rust for the CLI in `src/` and tests in `tests/`.
- Tooling: `mise` manages tool versions and task aliases.
- Docs site: VitePress app in `docs/`, using Bun, TypeScript, oxlint, oxfmt, and
  rumdl for Markdown.
- CI entrypoints: see the `[tasks]` of `mise.toml` and
  `.github/workflows/ci.yml`.
- Rust edition: 2024.
- Preferred local runner for common workflows: `mise run <task>`.

## Repository-Specific Instruction Files

- `AGENTS.md`: this file.
- `.github/copilot-instructions.md`: not present.
- `.cursorrules`: not present.
- `.cursor/rules/`: not present.
- If any of those files are added later, treat them as higher-priority repo
  instructions and merge them into your behavior.

## Setup And Environment

- `mise install` and `mise prep` effectively happen as part of normal
  `mise run ...` usage, so you usually do not need to run them manually.
- Rust is pinned in `mise.toml`; CI force-reinstalls Rust through mise.
- Bun is required for docs tasks.
- Use `mise run <task>` for named tasks from `mise.toml`.
- Outside CI, `mise install` also installs the pre-commit hook: the
  `[hooks] postinstall` in `mise.toml` runs `hk install --mise`. Commit through
  the pre-commit hook, which runs the hk checks on the staged files before CI
  does; do not bypass it with `git commit --no-verify` or `HK=0`.
- Define tasks in `mise.toml` under `[tasks]` and put file tasks in
  `mise-tasks/`, which mise loads by default; do not add a `tasks.toml` or
  `[task_config] includes` (owner, 2026-12-18 18:04 UTC).
- Use `mise x -- <command>` when you need mise-managed tools or env vars loaded
  explicitly for an arbitrary command.
- `mise x --` is usually unnecessary, but if a binary is not found or the
  environment looks wrong, retry with it.
- `target/debug/` is added to PATH via `mise.toml`, so local `biwa` builds can
  be invoked directly in a mise environment.
- `pitchfork.toml` enables automatic background daemons when you enter the
  directory.
- The required SSH test servers normally start automatically via `pitchfork`; if
  they are not running, use `pitchfork start --all`.
- Do not run `docker compose up` manually for the test server; prefer
  `pitchfork`.

## High-Value Commands

### Build

- `mise run build` - canonical project build.
- `cargo build` - direct equivalent.
- `cargo build --release` - release build when needed.
- `mise run docs:build` - build the VitePress docs site.

### Test

- `mise run test` - full Rust test suite.
- `cargo test` - direct equivalent.
- `mise run test:coverage` - coverage run with tarpaulin.
- `cargo tarpaulin` - direct equivalent coverage command.

### Run A Single Test

- Single unit test by name: `cargo test cli_run_subcommand`.
- Single integration test function:
  `cargo test --test ssh_e2e_run e2e_run_command`.
- Single test file / integration target: `cargo test --test ssh_e2e_run`.
- Single module-oriented match: `cargo test nested_path_resolution`.
- Preserve test stdout/stderr when debugging:
  `cargo test e2e_run_command -- --nocapture`.
- Run one exact test name if substring matching is risky:
  `cargo test e2e_run_command -- --exact`.

### Snapshots

- `mise run test:update-snapshot` - accept Insta snapshots and remove
  unreferenced ones.
- Snapshot files live under `src/cli/snapshots/`.
- When changing output intentionally, update snapshots in the same change.

### Lint / Format / Check

- `mise run check` - umbrella task for formatters and linters; may autofix when
  `--lint` is omitted.
- `mise run check --lint` - CI-like check mode without formatting/fix writes.
- `hk check --all --step clippy` - run one hk check step.
- `hk fix --all --step rustfmt --no-stage` - run one hk fix step.

### Docs And Rendered Artifacts

- `mise run docs:dev` - VitePress dev server, though `pitchfork` usually keeps
  it running for you.
- `mise run docs:preview` - preview built docs.
- `mise run render` - generate all rendered artifacts.
- `mise run render:schema` - write `schema/config.json`.
- `mise run render:usage` - write `biwa.usage.kdl` and docs CLI reference pages.
- Treat generated files as read-only: `Cargo.lock`, `biwa.usage.kdl`,
  `docs/src/cli/*`, `schema/*`.
- Always prefer regenerating these files instead of hand-editing them.
- The docs dev server is also auto-managed by `pitchfork`; when you need to
  inspect it, just use `xh localhost:5173`.

## Test Environment Notes

- E2E tests use the local SSH containers described in `docker-compose.yml`.
- The default/restrictive SSH server normally listens on port `2222`; the
  capable SSH server for `setenv` and SFTP permission-update tests normally
  listens on port `2223`.
- In a worktree, `pitchfork` bumps both ports together and the mise test tasks
  pass the resolved ports to the integration tests automatically.
- CI starts the same SSH test services through the mise test task's Pitchfork
  dependency.
- Shared integration helpers are in `tests/common/mod.rs`.
- Tests install `color_eyre` globally at startup for improved diagnostics.
- Tests that mutate environment variables use `#[serial]` and cleanup guards;
  preserve that pattern.
- Signal-driven pull tests do not race a phase:
  `BIWA_TEST_PULL_BLOCK_DOWNLOAD_STAGING` and
  `BIWA_TEST_PULL_BLOCK_LOCAL_COMMIT` hold that pull phase open until the pull
  receives a termination signal. Both hooks are debug-build only; use
  `common::PullPhase` and `common::wait_for_pull_phase` instead of polling with
  a timing guess.

## Rust Style Guidelines

### Formatting

- Run `hk fix --all --step rustfmt --no-stage` after Rust edits.
- Match existing layout and let rustfmt own spacing and wrapping.

### Imports

- Keep imports explicit and grouped compactly.
- Prefer crate-local imports like `use crate::Result;` and `use crate::{...};`.
- Alias trait imports with `as _` when imported only for method resolution, e.g.
  `WrapErr as _`, `Digest as _`, `StreamExt as _`.
- Alias conflicting types when it improves clarity, e.g.
  `std::io::Error as IoError`.
- Do not introduce wildcard imports.

### Types And APIs

- Use `crate::Result<T>` for crate code; clippy disallows `eyre::Result` and
  `color_eyre::Result` outside the central alias in `src/main.rs`.
- Integration tests define their own local `Result<T>` alias in
  `tests/common/mod.rs`; follow that existing pattern in test code.
- Prefer strong domain types and enums over stringly typed flags.
- Derive traits liberally when the type is configuration or value-like: `Debug`,
  `Clone`, `Serialize`, `Deserialize`, `JsonSchema`, `PartialEq`, `Eq`,
  `Default` when appropriate.
- Use `Path` / `PathBuf` for filesystem paths.

### Error Handling

- Prefer propagating errors with `?`.
- Add context with `WrapErr` / `wrap_err_with` for IO, parsing, network, and
  subprocess boundaries.
- Use `bail!` for user-facing early exits.
- `expect` and panics are allowed selectively where the code treats failure as
  unrecoverable or test-only; do not remove existing justified uses blindly.
- When parsing user or config input, produce explicit messages like
  `Failed to parse TOML` or `Invalid umask: ...`.

### Clippy Expectations

- This repo opts into aggressive clippy groups: `pedantic`, `nursery`, `cargo`,
  and `restriction`.
- The `clippy` hk step is intentionally strict; do not suppress lints unless it
  is genuinely necessary and you can justify it clearly.
- Many specific lints are intentionally allowed in `Cargo.toml`; do not assume a
  triggered restriction lint means the pattern is always forbidden.
- Prefer targeted `#[expect(..., reason = "...")]` when a lint suppression is
  justified.
- Include a real reason string with each `#[expect]` or `#[allow]`.
- `std::assert_eq!` and `std::assert_ne!` are disallowed; use
  `pretty_assertions::assert_eq!` and `pretty_assertions::assert_ne!` in tests.

### Control Flow And Implementation Style

- Prefer straightforward, idiomatic Rust over clever abstractions.
- Small helper functions are preferred over large monoliths.
- Early returns are common and acceptable.
- Use iterator combinators when they improve clarity, but not at the expense of
  readability.
- Determinism matters: explicitly sort collections before order-sensitive
  iteration when needed.
- Preserve security-sensitive checks, especially around remote paths, symlinks,
  permissions, and shell quoting.

### Comments And Docs

- All items usually have doc comments; follow the existing style.
- Keep comments factual and local to the code.
- Add comments for non-obvious safety, security, or path-resolution behavior.

## Testing Conventions

- Unit tests usually live in `#[cfg(test)] mod tests` within the same file.
- Integration tests live in `tests/` and may share helpers through
  `tests/common/mod.rs`.
- Snapshot tests use `insta`.
- Always use `pretty_assertions` in tests for diff quality.
- For environment mutation in tests, keep `#[serial]` and cleanup guards.
- On `#[rstest]` tests, any attribute that must apply to every case, such as
  `#[serial]` or `#[ignore]`, goes after the last `#[case]`, directly above
  `fn`.
- `rstest` attaches an attribute placed before a `#[case]` to that case alone,
  so `#[rstest] #[serial] #[case]...` silently serializes only case 1.
- `#[serial]` above `#[rstest]` does not compile, because `serial_test` drops
  the function arguments.

## Commit Message And PR Title Conventions

- Use conventional commits: `type(scope): description`.
- Types: `feat`, `fix`, `chore`, `ci`, `docs`, `test`, `refactor`, `style`.
- Scope is optional; use when it clarifies the change (e.g. `deps`, `mise`,
  `clippy`, `schema`).
- Use `ci:` for GitHub Actions and workflow changes, not `chore:`.
- PR titles follow the same format; they are typically merged as-is into the
  commit message.

## Generated And Sensitive Files

- Do not edit generated outputs directly when a render task exists.
- `biwa.toml` is gitignored local config and may contain secrets; do not copy
  its real values into committed docs or code.
- Avoid committing `.env` contents or values from local config files.

## Cloudflare Docs Deployment

- See [Docs deployment](docs/delivery.md#docs-deployment) before changing the
  docs build, the deploy workflow or its Cloudflare token.

## Safe Agent Workflow

- Before editing, inspect nearby code and mirror the local style.
- After Rust edits, at minimum run focused tests plus
  `hk fix --all --step rustfmt --no-stage`.
- Before finishing broader changes, prefer `mise run check --lint` and relevant
  tests.
- If you change generated CLI docs or schema inputs, run the corresponding
  `mise run render:*` task.
- If you change snapshots intentionally, run `mise run test:update-snapshot`.

## Good Defaults For Agents

- Prefer `mise run` tasks when a named task exists.
- Prefer minimal, surgical patches over broad refactors.
- Preserve existing logging, error-context, and lint-suppression patterns.
- When uncertain, align with the surrounding file rather than imposing generic
  style.
