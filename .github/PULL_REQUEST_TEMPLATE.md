## Summary

- What changed and why?
- Link any related issues (e.g. `Closes #123`).

## Area

Check the primary area(s) touched (see `CONTRIBUTING.md` / `AGENTS.md`):

- [ ] `dom` (`packages/@oxreact/dom`, `crates/oxreact-js`, `oxreact-journal`, `oxreact-net`, `oxreact-native`)
- [ ] `engine` (`crates/oxreact-mirror`, `oxreact-style`, `oxreact-layout`, `oxreact-text`, `oxreact-assets`, `oxreact-a11y`)
- [ ] `gpu` (`crates/oxreact-paint`, `oxreact-compositor`, `oxreact-gpu`, `oxreact-canvas`, `oxreact-host`)
- [ ] `tools` (`crates/oxreact-cli`, `packages/oxreact`, `apps/`, `tests/`, `scripts/`, `.github/`)
- [ ] `docs` (`README.md`, `CONTRIBUTING.md`, `docs/`, `site/`, `skills/`)

## Verification

Paste the commands you ran and their results (or screenshot paths for visual changes):

- [ ] Added or updated tests covering the change
- [ ] `scripts/check.sh` (`node scripts/check.mjs` on Windows) passes
- [ ] New source files start with `SPDX-License-Identifier: MIT`
- [ ] If CSS or Web API support changed, regenerated `docs/support.md`
- [ ] If docs changed, `node site/build.mjs` passes with no broken links

## Open questions

List anything left open or needing a reviewer decision (or remove this section).
