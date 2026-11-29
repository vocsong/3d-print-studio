# Backup, restore, and recovery

## Backup and storage

- From Settings, create a backup, wait for the completed job, and download it to a private external location. On the Mac you can also run `bash scripts/backup --state '/path/to/state' '/private/backup/studio-YYYY-MM-DD.zip'`. Use a new destination outside `jobs` and `assets`. The SQLite backup API snapshots committed state while Studio is running, strips login sessions, and packs checked registered blobs. CLI backup can read a compatible pre-upgrade database without migrating it; committed WAL rows are included. Backup archives and ordinary project exports are **not encrypted**. They can contain private models, provenance, prompts and history. Store only where the household expects them.
- Backup and restore share the same format limits: 100,000 archive members, a 32 MiB manifest, and 24 GiB of expanded bytes including SQLite and the manifest. An oversized backup returns `BACKUP_TOO_LARGE` before publication; it does not omit assets to fit. A job download can also be subject to a lower asset storage limit. Studio hashes and counts the SQLite and asset bytes as it writes them into the ZIP. If either copy no longer matches, `BACKUP_INTEGRITY` or `ASSET_INTEGRITY` stops publication. Keep the existing state and use individual Studio project exports if useful; project exports are not complete backups.
- Full state backups include files in the [private print file archive](../compatibility/print-archive.md); ordinary project exports do not. After restoring, check the files in History. They remain download-only and cannot be queued for printing.
- Credentials live in the macOS Keychain and are not included. A person must re-enter them after restoring into a new state location. Development's memory-only credentials are lost on restart. Backups are not a credential-migration tool.
- Storage → cleanup preview lists only approved scratch directories under `jobs` that are at least 24 hours old, including every descendant. Queued or running jobs are excluded. A linked/reparse-point `jobs` root is refused; candidate trees with links, mount boundaries, additional state directories, hardlinked files, or special files are skipped. Preview cannot apply cleanup over HTTP.
- For CLI apply, stop Studio and any older binaries or independent writers first. On macOS [boot out the LaunchAgent](macos.md#upgrade-and-rollback) so it cannot respawn during maintenance. Point the command at the **existing, private local state directory**, using its direct path (no symlinks or junctions). Preview with `uv run --locked python -m services.api.cli cleanup --state '/path/to/state'`; add `--apply` only for scratch. Apply verifies the existing SQLite state and rechecks eligible files under the service gate and both worker locks; it does not create or migrate the database. `CLEANUP_BUSY` means a writer still owns one of those locks. Never remove the lock files. In a partial filesystem failure, the CLI reports the number of files, directories and logical bytes it removed; preview again before retrying.
- `cleanup --include-unregistered` is a **local, read-only inventory**, not a statement that those files are disposable. It counts aged, hash-verified blobs with no row in the selected registry, across all workspaces. SQLite may still manage WAL coordination sidecars when reading existing state. This is a point-in-time observation: a running writer may still be about to register bytes, and an older or salvaged database may lack rows that once existed. `--include-unregistered --apply` is refused. Normal backups do not recover rowless bytes. Cleanup never touches the `assets` tree, revision history or saved previews; no automatic asset retention quota is enabled.

### Inspect interrupted asset staging

With Studio and its workers stopped, run:

```sh
uv run --locked python -m services.api.cli inspect-staging --state '/path/to/state'
```

The offline command checks the existing private state and takes the service gate and both worker locks. `CLEANUP_BUSY` means it returned no inventory; stop the writer instead of removing a lock file. SQLite may manage WAL coordination files and the command can create the ordinary lock files, but it doesn't initialize or migrate state.

The report counts stable, single-link `.incoming-*` staging candidates in the content-addressed asset shards using file metadata only. A crash before linking bytes can leave a partial or empty stage; a crash after linking can leave a second name for the canonical bytes. Those linked entries have a separate count and do not contribute to candidate bytes. Files are not opened, read, renamed, registered, or deleted. The output includes no names, digests, or paths. This is distinct from `cleanup --include-unregistered`, which checks aged hash-named blobs, not staging names.

`complete: false` means the scan reached its 25,000-entry limit or skipped linked, unsafe, changed, or unreadable entries. The limit counts unrelated names too. A complete report is still only a point-in-time count of matching names, not proof of their origin, valid content, or reclaimable disk space. Don't restore or delete bytes based on the count. The command is CLI-only and doesn't run on HTTP requests, at startup, or as a cleanup action.

### Optional Linux storage rehearsal

On Linux with unprivileged user/mount namespaces and the locked environment, run only against disposable local state. Use a temporary volume on a supported local filesystem, not a shared Windows mount in WSL. The test creates and tears down its own private namespace; it does not need sudo or change the host mount table.

```sh
STUDIO_TEST_LINUX_BIND_MOUNT=1 .venv/bin/python -B -m pytest -q -rs -p no:cacheprovider \
  tests/integration/test_storage_mount_linux.py tests/integration/test_storage_cleanup.py \
  tests/integration/test_state_maintenance.py tests/integration/test_backup_cleanup.py \
  tests/integration/test_backup_limits.py tests/integration/test_runtime_diagnostics.py \
  tests/integration/test_macos_launchagent_config.py tests/integration/test_unregistered_assets.py

STUDIO_TEST_LINUX_BIND_MOUNT=1 .venv/bin/python -B -m pytest -q -rs -p no:cacheprovider \
  tests/integration/test_interrupted_staging.py tests/integration/test_interrupted_staging_process.py \
  tests/integration/test_staging_mount_linux.py
```

On Ubuntu WSL2/ext4 these rehearsals refused to enter real same-device bind mounts. Scratch cleanup removed only ordinary stale scratch beside a mount. Staging skipped both a bound directory and a bound regular file before `lstat` and counted ordinary candidates after unmount; all staging bytes were retained. The POSIX FIFO and lock cases ran. These runs do not verify APFS aliases, launchd, or the macOS service login.

## Restore a backup you trust

1. Stop the old service. Make sure the existing state is intact. Run `bash scripts/restore '/private/backup/studio.zip' '/private/new-state'`. Restore verifies the manifest and hashes, checks compatible SQLite metadata, and will not replace an existing directory. Retain the source backup and old state until you verify the result. `INSUFFICIENT_DISK` during restore means it could not stage or activate the new copy, not that the backup is corrupt. Free space and retry the same verified ZIP at an unused destination.
2. Start the service with `STUDIO_STATE` pointing to the new directory. Sign in again; earlier session tokens are not accepted. Open several projects and inspect history, assets, and revision geometry. Incomplete local jobs are cancelled. Reslice from an immutable revision if needed.
3. **Printer:** leave the on-disk `restore-hold` marker in place. Re-enter printer credentials as needed, verify the same serial/firmware/configuration and observe a fresh idle/terminal state. Reconcile any old possibly sent transport attempts by inspecting the intended vs observed job and physical plate. Release the exact hold in Printer only after those checks pass. Never resolve unknown state by trying the old command again. Setup remains read-only for the real P2S adapter until its hardware gate passes.
4. **Generation:** historical files remain available. Unsent paid jobs are not replayed; a job possibly sent remains uncertain. Review the provider account, any known task IDs and estimates. With Studio stopped, run `uv run --locked python -m services.api.cli review-restored-generation --state '/private/new-state' --checked-provider`. This releases only the generation hold for new approvals, records known old unfinished tasks for provider review, and requires reconfiguration of the Meshy key. Do not delete the shared printer restore marker. Uncertain costs remain uncertain.

## Reopen a saved edit or measurement

After a reload or restart, go to **History → Review edit** on the completed preview. This opens the saved draft in its project without rerunning the worker. Studio shows the draft on the affected plate when it can identify it. **Apply edit** is a separate step and is unavailable if the base revision has changed or the draft was already applied. **Dismiss** closes the review without deleting the receipt. **Review measurement** opens a report, never an edit.

The [native planar face list and area](../compatibility/geometry.md#measure-one-native-planar-step-face) are separate measurement receipts. Reopening them doesn't pick a face or queue another measurement. If the project revision changed or the receipt can't be verified, return to Workspace, select the current STEP occurrence and list its planar faces again. Don't infer an area from the displayed mesh.

If an Apply response is lost, Studio rereads the project and saved preview; it does not send Apply again. Look for the applied revision or an older-revision notice before doing more. History lists the latest 100 local jobs with lightweight status and links. It reads the full result when you open an edit, measurement, or toolpath review. An older saved edit link can still work after it leaves the list. A saved link requires sign-in to the same workspace; after restore it works only if that completed preview is in the restored snapshot.

## Retry a local slice after freeing space

If a local slice fails with `INSUFFICIENT_DISK`, free space on Studio's state/scratch volume. In **History**, choose **Retry local slice** on the failed job. Studio rechecks the exact saved project revision, plate, profile and options through the normal slice admission rules. If the project or approved profile changed, open Prepare and review the current inputs instead; the retry never substitutes a newer revision or an override.

This creates one separate local job per failed receipt and preserves the original failure. Hardware is not contacted and no print intent, mapping or Start is prepared. If the response gets lost, Studio reads the original failure to find the linked retry; it does not send another POST. **Local retry recorded** means the receipt exists, not that the retry succeeded. If it can't confirm the result, **Check retry receipt** reads it again. Reloading or restarting Studio never submits a new retry. Ordinary computation recovery can resume a queued or interrupted local job within its three-attempt limit; an explicit Cancel takes precedence. Neither recovery path replays a paid task or printer command.

## Review a queued slice after an AMS change

In **Printer → Print queue**, choose **Review** on the stale item, then **Review saved slice**. This opens that exact slice and revision, even if the project has newer edits or ordinary History no longer lists the slice. Studio checks the saved archive and verifies the preview before offering mapping. If either receipt or the bytes no longer match, no new mapping is offered. Restore a verified backup or slice again if the original can't be recovered.

Reuse the file only if its material and process settings still apply. On an enabled simulator, choose **Review current AMS mapping**, explicitly select the current compatible trays, then choose **Prepare & add to queue**. This creates a separate intent; Studio rechecks the old item and the current inventory before appending it. If the queue item was removed or another inventory change occurred, refresh and review again. The old item stays in the queue unless you remove it. No earlier mapping, preflight token, or command is replayed. Fresh readiness checks, preflight and a separate explicit Start are still required. Physical P2S mapping and dispatch are not enabled by this workflow.

## Review the slice behind a completed print

In **Printer → Local print history → Observed jobs**, choose **Review printed slice** on a matched completion. The saved link opens that printer/job pair directly, even if the slice or matched attempt has dropped out of recent lists or the project has newer revisions. The link is not proof by itself: Studio checks the matched attempt and its exact saved archive and toolpaths before showing the preview. A lost Start reply can still have a verified completion. Your own print result is stored separately and cannot establish that match.

Opening the review is read-only and doesn't need a connected printer. If the evidence is missing or the files are damaged, no other slice is substituted. Restore a trusted backup if the exact record matters.

For a completed job on the enabled local simulator, wait for the verified preview, then choose **Review simulator tray mapping**. Reuse the saved file only if its material and process settings still apply. Select a compatible currently observed tray for each used filament, then choose **Add saved slice to queue**. This appends one new intent for the verified revision on the same simulator. It doesn't run preflight, upload, or start, and it doesn't copy old tray choices or reuse approval. The previous attempt and queue entries remain separate.

If the inventory changed or aged out, choose **Refresh observed trays** and select the trays again. If the enqueue reply is missing or doesn't match, check that simulator's print queue before repeating anything. A queued entry still requires fresh preflight and a separate explicit Start. If the settings no longer apply, slice again in Prepare. This reprint path is not available for physical printers or imported print-file archives.

## Uncertain outcomes or local failure

**Next step** text is local guidance for the current failure, not authorization to retry. History shows it alongside the saved code and correlation ID. If the outcome is unclear, check the existing receipt in History, Printer or Generation before taking another action. A linked slice retry is a separate job to inspect, not an invitation to submit again.

- If Studio runs out of space while collecting a known generation task, free space on the state volume and monitor the same job. Collection can continue after its backoff while the provider still has the files. Do not approve a replacement task just to retrieve them.
- A failed upload does not prove a print happened, and a lost acknowledgement does not prove it did not happen. Check current identity and live job evidence in Printer and the touchscreen. A new intentional retry, if appropriate, is prepared as a new linked intent with a new preflight, not dispatched from reconciliation.
- For a replaced active job, do not use an earlier pause/resume/stop action. Check the actual active job ID and outcome. The app displays command results separately from firmware-observed execution and user print quality.
- A slice isn't ready until both the verified archive and its toolpath preview are registered together. If disk space ran out, use the [local slice retry](#retry-a-local-slice-after-freeing-space) or review changed inputs in Prepare. An interrupted or cancelled job can leave unreferenced bytes, never a downloadable slice or printable intent. Don't delete files under `assets` by hand; only stale scratch can be reclaimed, and the staging and rowless inventories are read-only. Use the job's correlation ID for diagnostics, not a private download or credentials.
