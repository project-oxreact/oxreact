<!-- SPDX-License-Identifier: MIT -->
# Raspberry CI Integration (Nightly & Explicit PR Approval Bot)

Self-hosted [Raspberry CI](https://github.com/project-strange-quark/raspberry-ci) pipelines for Strange Quark, run on the project's own machines over a private Tailscale network.

Going forward, the slow jobs and the macOS jobs move from GitHub Actions (`.github/workflows/ci.yml`) to Raspberry CI. GitHub Actions keeps the fast per-push checks and stays the CI for untrusted pull requests; Raspberry CI runs the deep **nightly** suite and **maintainer-approved PR** checks on dedicated hardware. A job keeps running in GitHub Actions until it has moved.

## Fleet Layout

| Machine | Target | Role | Persistent Workspace / Cache |
| :--- | :--- | :--- | :--- |
| Raspberry Pi | — | Control plane (`rci-server` on `:8443`, private), GitHub App bot (`:8444`) and the nightly timer; runs no jobs | — |
| Linux workstation | `linux/x86_64` | Primary x64 build, JS/WPT/library/shipped-binary, lavapipe & hardware Vulkan GPU | `$HOME/.rci-runner/repos/strange-quark` (NVMe) |
| Mac mini | `darwin/aarch64` | macOS build, Rust/JS tests, Apple M4 Metal GPU | `$HOME/.rci-runner/repos/strange-quark` |
| Mac mini, Debian container | `linux/aarch64` | ARM64 build, Rust tests, JS workspace tests | `/mnt/rci-cache/repos/strange-quark` (Docker volume) |
| Windows desktop | `windows/x86_64` | Windows 11 MSVC build & Rust tests | `C:\rci\repos\strange-quark` |

The web console is reachable only on the private network, at `$RCI_UI_URL`.

## Configuration

Host names and addresses stay out of the repository; the scripts read them from the environment.

| Variable | Used by | Meaning |
| :--- | :--- | :--- |
| `RCI_SERVER` | `run.mjs` (required), `github-bot.mjs` | URL of the `rci-server` control plane, for example `http://<control-plane>:8443`. The bot runs on the control plane and defaults to `http://127.0.0.1:8443`. |
| `RCI_UI_URL` | `github-bot.mjs` | Console URL shown in PR comments. Defaults to `RCI_SERVER`; set it on the control plane, because the bot's own server URL is a loopback address. |
| `SQUARK_GITHUB_REPO` | both | Repository as `owner/name` (default `project-strange-quark/strange-quark`). |
| `GITHUB_TOKEN` | `run.mjs` | Optional token for resolving `--pr` through the GitHub API. |
| `GITHUB_APP_ID`, `GITHUB_INSTALLATION_ID`, `GITHUB_PRIVATE_KEY_PATH`, `GITHUB_WEBHOOK_SECRET` | `github-bot.mjs` | GitHub App credentials (see below). |
| `RCI_BOT_HOST`, `RCI_BOT_PORT`, `RCI_BOT_WEBHOOK_PATH` | `github-bot.mjs` | Where the bot listens (default `127.0.0.1`, `8444`, `/webhook/github`). |
| `RCI_TRUSTED_PR_PIPELINE`, `RCI_NIGHTLY_PIPELINE` | `github-bot.mjs` | Pipeline files to dispatch (default: the TOML files in this directory). |

## Explicit PR Approval Flow (`github-bot.mjs`)

PRs are **never** auto-run without explicit maintainer approval:

1. When a non-draft PR opens or receives a new commit, the GitHub App bot creates a Check Run (`Raspberry CI (4-target cluster)`) in `action_required` state with a native **Approve & Run** button, and posts/updates a sticky PR comment (`<!-- raspberry-ci-pr-bot -->`).
2. A maintainer with `write`, `maintain`, or `admin` permission approves that exact commit SHA in any of three ways:
   - Clicking **Approve & Run** on the Check Run in GitHub's Checks tab.
   - Ticking `- [ ] Approve & run on Raspberry CI for commit <sha>` in the bot's PR comment.
   - Commenting `/rci approve` (or `/rci nightly` for the full nightly suite) on the PR.
3. The bot verifies the `X-Hub-Signature-256` HMAC and the approver's repository permission, dispatches the trusted local pipeline TOML to `http://127.0.0.1:8443/v1/runs`, and live-updates both the sticky PR comment and the Check Run with the 4-target step table and failed-step log tails.
4. Pushing a new commit automatically resets approval for the new SHA.

## GitHub App Setup (on the control plane)

1. Create a GitHub App under `project-strange-quark` (or your account):
   - **Webhook URL**: `https://<control-plane>.<tailnet>.ts.net/webhook/github` (the control plane's Tailscale Funnel address)
   - **Webhook secret**: value in `~/.config/rci-strange-quark/bot.env` on the control plane
   - **Repository permissions**:
     - Checks: **Read and write**
     - Pull requests: **Read and write**
     - Issues: **Read and write** (for PR comments)
     - Metadata: **Read-only**
   - **Subscribe to events**: `Pull request`, `Check run`, `Issue comment`
2. Generate a private key (`.pem`), install the app on `project-strange-quark/strange-quark`, and save the key on the control plane at `~/.config/rci-strange-quark/github-app.pem` (`chmod 600`).
3. Fill in `GITHUB_APP_ID` (and optionally `GITHUB_INSTALLATION_ID`) and `RCI_UI_URL` in `~/.config/rci-strange-quark/bot.env` and restart the bot:
   ```bash
   systemctl --user restart rci-strange-quark-bot.service
   ```
4. Expose **only** the webhook path via Tailscale Funnel (keeping `rci-server` on `:8443` private):
   ```bash
   sudo tailscale funnel --bg --set-path /webhook/github http://127.0.0.1:8444/webhook/github
   ```

## Manual CLI Triggers

```bash
export RCI_SERVER=http://<control-plane>:8443

# Run trusted-pr against a specific GitHub PR and stream live frontier progress
node scripts/rci/run.mjs --pipeline trusted-pr --pr 123 --watch

# Run the full nightly suite manually
node scripts/rci/run.mjs --pipeline nightly --ref main --watch
```

## Nightly Schedule

`rci-strange-quark-nightly.timer` on the control plane dispatches [nightly.toml](nightly.toml) against `main` daily at `03:00` local time.
