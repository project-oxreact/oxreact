<!-- SPDX-License-Identifier: MIT -->
# Reproduce historical desktop sizes

The size command checks the lockfile bytes in the current checkout. The
release gate also checks those bytes and fails the size criterion on drift.
Report mode writes the verdict even when a criterion fails.

To reproduce the [54 measurements](desktop-size-87fe3c6.report.json) from
[run 50512456292](https://github.com/project-oxreact/oxreact/actions/runs/50512456292),
download each platform artifact into its own directory under
`target/aot/gates/final-ci`. Use the original revision's lockfiles for
this historical comparison.

```sh
locks=$(mktemp -d)
git archive 87fe3c603506c9627cff287710a0dbe77624fac4 \
  Cargo.lock package-lock.json rust-toolchain.toml | tar -x -C "$locks"
node scripts/aot/desktop-size.mjs \
  --evidence-dir target/aot/gates/final-ci \
  --repo-root "$locks" \
  --out target/aot/gates/reproduced-size.json
cmp tests/aot/ledger/desktop-size-87fe3c6.report.json target/aot/gates/reproduced-size.json
```

The installed sizes count regular files in each fixture. The compressed
download estimate sums each file's raw DEFLATE level 1 size. It excludes
installer logic and archive overhead.

[Run 50489802904](https://github.com/project-oxreact/oxreact/actions/runs/50489802904)
at `edd0c21b9f992b3df9c422dd018f23543454fd4a` predates the per-file
measurements. Its [report](desktop-size.report.json) counts the executable
and any separate pack. Use `--explain-missing` to inspect the gaps.
The comparison recognizes an exact LF-to-CRLF conversion on Windows.
Current release verification requires byte equality.

Both runs used the same three canonical lockfiles.
`fixtures/historical-locks.json` stores the compressed bytes so tests can
check the two reports without Git history. When the downloaded evidence
is present, tests reconstruct the reports and check that a change in
the current lockfiles still invalidates release evidence.
