# Merge policy — Vocs 3D Studio

## Branches

- **Base / integration branch:** `develop` (default branch on GitHub). All normal feature, bugfix, refactor, redesign, and chore PRs target `develop`.
- **Release branch:** `main`. Reserved strictly for human-approved release PRs (`develop` → `main` or `release/<version>` → `main`). Never push directly to `main` and never auto-merge into `main`.
- **Feature branch naming:** `feat/<slug>`, `fix/<slug>`, `refactor/<slug>`, `redesign/<slug>`, `chore/<slug>`, `docs/<slug>`, or `release/<version>`.

## Commit & PR conventions

- **Titles:** Conventional Commits (`feat:`, `fix:`, `refactor:`, `chore:`, `docs:`, `test:`), concise and outcome-focused.
- **Identity:** Use the user's own git identity; never add co-author or "generated with" trailers.
- **PR body format:**
  - What changed and why (outcome terms).
  - Verdict line: `Verdict: VERIFIED · patch-id <id> · layers <L0 ...> · verifier <family>`.
  - Evidence table or bullet list (exact commands, exit statuses, counts; screenshots for UI changes).
  - Gate-integrity flags (explicitly list any skipped/loosened/removed test or check, or `None`).
  - Blast-radius rung (when touching high-risk paths).
  - What was not verified and why (e.g., Mac mini, physical P2S, native AppContainer, live providers).

## Merge method & policy

- **Into `develop`:**
  - **Method:** Squash merge (`gh pr merge --squash --delete-branch`).
  - **Policy:** `auto` on safe areas **only** after all preconditions pass:
    1. `.vocs-code/playbooks/verdicts/<branch>.json` is `VERIFIED` and matches current `git patch-id --stable`.
    2. Cross-model `vreview` (Standards + Spec) has zero surviving blocker/major findings.
    3. Required CI checks in `.github/workflows/check.yml` are green.
    4. Diff touches **zero** always-hold paths below.
- **Into `main`:**
  - **Method:** Merge commit (preserve release history).
  - **Policy:** Always `hold` for a human.

## Always-hold conditions (never auto-merge)

Leave the PR open for human review and state the reason whenever any of the following holds:

1. The PR targets `main`.
2. The diff touches any high-risk path listed in [`standards.md`](standards.md):
   - `profiles/**`
   - `rust/crates/core/**`, `rust/crates/ops/**`, `rust/crates/printer/**`, `rust/crates/providers/**`, `rust/crates/slicer/**`, `rust/packaging/**`
   - `.github/**`, `.vocs/playbooks/**`
3. Any new dependency is added to a `Cargo.toml` under `rust/`.
4. Any gate-integrity flag was raised during `vreview` (deleted/skipped/loosened test, raised timeout, suppressed lint/type check).
5. `vverify` ran with `"sameFamily": true` (no independent model family available) or left a required layer `INCONCLUSIVE`.

## Post-merge cleanup quirks

- Before removing any git worktree on Windows, unlink any junctions/symlinks first so removal never deletes the target.
- Before deleting a branch, verify no open PR targets it (`gh pr list --base <branch>`). Never delete `develop`, `main`, or branches you did not create.
- Always read back PR state (`gh pr view <n> --json state,mergedAt,mergeCommit`) after merging before claiming it landed.
- Never commit `.vocs-code/` (it is listed in `.gitignore` and `.git/info/exclude`).
