# Delivery

How changes reach `main`, releases and the docs site. The workflows under
`.github/workflows/` and the tasks in `mise.toml` are the authority; update this
page in the PR that changes them.

## Pull requests

Use labels for issues only (recorded 2026-12-20 at 17:02 UTC, 02:02 JST on
December 21). The [release workflow](../.github/workflows/release-plz.yml)
uses [release-plz](../release-plz.toml) without a PR label. Release-plz
[finds open release PRs by branch prefix](https://github.com/release-plz/release-plz/blob/release-plz-v0.5.0/crates/release_plz_core/src/command/release_pr/mod.rs#L142-L146).

- One PR per scope (owner, 2026-11-16 17:07 UTC).
- PR titles use conventional commits (`type(scope): description`), checked by
  the `Lint PR title` job; see
  [AGENTS.md](../AGENTS.md#commit-message-and-pr-title-conventions).
- The optional `Audit mise tools` job runs on PRs that change mise TOML
  files, `mise.lock` or the audit workflow, on every push to `main`, daily
  and on manual dispatch. It checks supported project tools against
  OSV. Review warnings and code scanning alerts when adding or updating
  tools. Findings do not block merging. An incomplete audit fails the job.

The `Build verification` guard covers only the reusable build. It skips on
success or when `Detect changes` excludes the build. Check the selected build
results and the other required jobs separately.

## Merging

A code PR needs an independent subagent review. After that review and passing
required checks on the PR, the agent merges it itself, without waiting for the
owner (owner, 2026-11-16 17:07 UTC).

Plans and proposals get an independent subagent review before the owner sees
them.

## Docs deployment

- Deploy docs through `risu729/wrangler-deploy-action` v4 and pinned cf.
- `docs:build` depends on the shared `docs:render` task, then packages the
  complete site with the Cloudflare Vite plugin. Production restores the
  validated artifact after CI checks pass, then reconciles configured triggers
  after verifying the deployed version.
- Same-repository PRs use named Workers Previews. After `docs:render`, the
  action runs `cf previews deploy`, which packages the site with Preview
  context, as Cloudflare documents; cf has no standalone Preview build. The
  branch ruleset requires this CI job, so a broken Preview build or deployment
  blocks merging. Fork PRs only run validation; runs without Preview
  credentials, such as Dependabot's, skip the Preview. Superseded PR runs are
  cancelled with the rest of CI, and the job checks that the PR is open at the
  tested head, so re-running an old run cannot replace the current Preview.
- Previews of closed PRs are not deleted. Cloudflare evicts the least recently
  deployed Preview once a Worker reaches its Preview limit, and this
  assets-only Worker has no storage bindings whose data would outlive the PR.
  A closed PR's Preview stays reachable only at its unadvertised Preview URL
  until it is evicted. Revisit cleanup if the Worker gains bindings or secrets.
- cf holds the API token while building a Preview, so build-time code from
  same-repository PRs, including dependency updates, can read it.
- `docs:artifact:pack` archives already-validated production output.
  `docs:artifact:restore` requires `EXPECTED_REVISION` and verifies checksums,
  revision, production mode, and Worker name without rebuilding. CI runs these
  with `--no-deps --skip-tools` after tools and dependencies are prepared.
- Preview builds omit production domains. Keep production and Preview output
  separate; never replace the archived production artifact with a Preview.
- Keep the token at `Individual Workers Editor` scoped only to `biwa-docs`
  on account `risu`. This covers production version deployment and named
  Preview creation. Routine production now enables trigger synchronization.
  Verify the same credential against the actual legacy Custom Domain endpoint;
  add only demonstrated necessary permissions. Public account-wide domain API
  permission tables do not establish the legacy endpoint's effective grants.
  The shared action checks domain conflicts before publication and verifies the
  resulting attachment. Existing docs domain and URL settings remain unchanged.
