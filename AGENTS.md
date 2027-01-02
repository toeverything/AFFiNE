# Working on AFFiNE (for agents)

These rules apply at the repository root. Subdirectory `AGENTS.md` files (for example `packages/backend/AGENTS.md`) give narrower rules beside the code they govern.

## Build and static gates

- **Cargo rustflags isolation:** Root `.cargo/config.toml` adds NAPI linker flags (`-all_load`, `-undefined dynamic_lookup`, `-z nodelete`). Cargo joins these flags into nested workspaces. Always set `CARGO_ENCODED_RUSTFLAGS=""` when you build and test the standalone `packages/backend/` workspace.

- **Static gates:** `node scripts/ci/check-l0-tier-a.mjs` has no dependencies and runs in under a second. It guards the `packages/backend/` layering and hygiene. It also guards workflow references and the `waitForTimeout` / `.skip` ratchet in `scripts/ci/l0-ratchet.json`. The ratchet counts can only go down. To lower the ceiling, run the script with `--update-baseline`.

## Pull requests and evidence

- Open one PR per request from the target base branch. Split a PR only when a maintainer asks. External contributors open one PR per issue.

- Squash each task into one commit before its first PR. After that, append commits without a squash.

- Do not add AI `Co-Authored-By` trailers to commits. Keep the original author on external contributor commits.

- End the PR description with the models you used and the test frameworks you ran.

- For UI changes, attach before and after images. For animation or timing changes, also attach a short video. Upload the evidence to GitHub and link it in the PR. Never commit assets that only the PR needs.

- Bug fixes merge after the latest checks pass. Product changes and changes that users can see need owner approval.

## Commit, comment, and pull request messages

- Follow `.agents/skills/ste-writing/SKILL.md` for commit messages, code comments, review comments, documentation, error messages, and PR titles and descriptions.

- Write PR titles and descriptions in English.

- Use `{type}({scope}): {description}` for commit subjects (for example `feat(server): add sync routes`).

- To check a text, run `python3 .agents/skills/ste-writing/scripts/ste-lint.py <file>`.

## Engineering and testing principles

- **Global optimum over band-aid patches:** Prefer clean structural refactors and bold deletion. Do not add minimal-diff workarounds, defensive clutter or extra abstraction. Delete obsolete helpers, structs and files outright. If a fragment has one caller and adds indirection without clarity, fold it back into its caller.

- **Test names match actual scope:** The name of each test file and test function must match everything that it asserts. Do not add unrelated assertions to a narrowly named test. If you must add them, rename the test to match.

- **Table-driven tests:** Put related scenarios into short table-driven loops. Examples are geometry and hit tests, parsers, key sequences and IME cases. Do not add many near-identical `#[test]` functions.

- **Deterministic tests:** Keep tests deterministic with test clocks and simulated networks. Never add sleeps, retries or longer deadlines. Never rerun a flaky check green. Find and remove the uncontrolled input.

## Keeping rules true

- If a change makes a statement, path, command or invariant in an `AGENTS.md` file false, update that `AGENTS.md` in the same commit.

- A new directory with rules of its own gets an `AGENTS.md` file and a one-line `CLAUDE.md` file that contains `@AGENTS.md`.

- Keep code, comments, workflows, `AGENTS.md` files and commit messages free of internal process-journal jargon.
