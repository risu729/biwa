# Plan

Status on 2026-11-16 (main
[4c6bcac](https://github.com/risu729/biwa/commit/4c6bcac)): biwa
[v1.0.0](https://github.com/risu729/biwa/releases/tag/v1.0.0) is released. The
CLI runs commands on UNSW CSE servers over SSH (`biwa run`), synchronizes the
project (`biwa sync`, `biwa pull`), sets up SSH keys (`biwa setup-ssh`),
forwards environment variables, dispatches configured
[direct commands](src/direct-commands.md) such as `1511 autotest lab01` without
typing `biwa run`, and cleans stale remote projects (`biwa clean`). The user
docs site is deployed at [biwa.takuk.me](https://biwa.takuk.me/). Releases are
cut by release-plz and binaries published by cargo-dist; dependency updates come
from Renovate.

## Work tracking

There are no roadmap phases. Work is tracked in
[GitHub issues](https://github.com/risu729/biwa/issues) (owner, 2026-11-16 17:27
UTC, translated: "No need for phases. We'll use issues."). This page does not
keep a second list of them.

Follow the [issue label rules](../AGENTS.md#issue-labels) when opening or
triaging issues. Classify work by type and affected area. Leave priority
out of the label set (owner decision recorded 2026-12-20 17:37 UTC).

## Real UNSW CSE account checks

Agents do not test against a real UNSW CSE account for now (owner, 2026-11-16
17:27 UTC, translated: "No need to check with a UNSW CSE account right now.").
Tests run against the Docker SSH servers in `docker-compose.yml`, in CI and in
cloud sessions.

## Held dependency updates

- confique 0.5.0 ([#1686](https://github.com/risu729/biwa/pull/1686)) waits
  for an upstream fix (owner, 2026-12-23 10:11 UTC, translated: "Wait for the
  upstream fix.").
  The API change is one rename (`Builder::preloaded` to `Builder::layer`), but
  confique-macro 0.0.15 splits doc comments with `str::lines`, which drops empty
  `///` lines. The templates that `biwa init` writes then lose the blank `//`
  line between each field's summary and its details, in all five formats.
  Reported upstream on 2026-12-25 as
  [LukasKalbertodt/confique#54](https://github.com/LukasKalbertodt/confique/issues/54),
  which asks whether the change is intended. Update once a confique release
  keeps empty doc lines.

## Open questions

Questions for the owner. Each one moves into the owning page or an ADR once the
owner answers it.

None.
