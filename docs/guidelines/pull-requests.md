# Pull requests and CI workflow changes

All changes — including those by AI agents and maintainers — land through a pull request. Never merge a branch directly or push to `main`.

1. Work on a feature branch (`wave2-mixer`, `docs/...`, `fix/...`) cut from `main`.
2. Open a PR into `main` with `gh pr create --base main`. `rust.yml` (the fast pull-request gate: fmt, clippy, the `web` job with front-end build, `npm test` and `npm run check`, `cargo deny` and the legal guards: no ASIO SDK and `THIRD-PARTY-NOTICES.txt` current) runs on every pull request. The heavy tests — the workspace `test` job, the `window` job (`gui-tauri` window tests under Xvfb), the `onnx` job and the 10-minute `soak` job — are in `pre-release.yml`: it runs the workspace `test` job on every push to `main` (so `main` is tested without a PR), all the heavy jobs on a `v*` tag beside `package.yml` and by hand before tagging, and the `soak`, `cargo deny` and `legal guards` jobs weekly on the schedule. The `main` ruleset requires the `lint (ubuntu-24.04)`, `web (linux)`, `cargo deny (licences and bans)` and `legal guards (no ASIO SDK)` checks (the legal guards job also checks `THIRD-PARTY-NOTICES.txt`). `package.yml` (installers on Linux, Windows and macOS through `tools/package.sh`) runs on a pull request only when the packaging changes, on a `v*` tag or by hand; its Windows/macOS window smoke is skipped on pull requests (`package.yml` sets `OPENMIXER_SMOKE=0`) and runs on tags and by hand, and its post-build checks verify licence files, runtime version floors and Windows DLL imports. A draft release from a tag is published by hand after the `Pre-release` and `Package` runs pass and the install checks in [docs/releasing.md](../releasing.md) are done. The description must include:
   - **Summary:** what changed and why (link the issue).
   - **Changes:** key crates/modules added or modified.
   - **Testing:** commands run and results (`cargo test --workspace`, manual checks).
   - **Follow-ups / known gaps:** anything left undone.
   - **Extension points:** whether it adds, changes or could block one ([extensibility.md](extensibility.md)).
3. Docs match the repo before the PR opens: check `README.md` (status, screenshots, build notes), and any doc the change touches against the current code, and fix stale claims in the same PR. Outdated docs send people to rebuild or fix what already exists or is in flight.
4. Merge the PR (`gh pr merge --merge`) once the build and tests pass, so history stays traceable to a PR.
5. Stack dependent work: when a PR builds on or touches the same files as an open PR, branch from that PR's branch and set `--base <that-branch>`. Keep the stack current by merging the parent branch into the child (merge commits, never force-push), so merging in order needs no rebase. After the parent merges, retarget the child with `gh pr edit --base main`. Use plain merge commits, not squash, so stacked history stays intact.

## Releasing

The full release procedure (versions to bump, pre-tag run, install checks per system, signing and legal gate) is in [docs/releasing.md](../releasing.md).

## CI Workflow Changes (required)

Any change to `.github/workflows/` must be tested locally with [`act`](https://github.com/nektos/act) before opening the PR.

1. Run the affected job(s): `act -j <job> [-W .github/workflows/<file>.yml]` (add `--container-architecture linux/amd64` if needed). List jobs with `act -l`.
2. Fix failures locally; don't push to find out.
3. Put the `act` command and result in the PR's Testing section. Note anything `act` can't cover (e.g. macOS/Windows runners, secrets).
