# P2S verification and maintenance

**Never substitute simulator evidence for a real printer result.** Do not update firmware for a compatibility test, send an unsolicited start, or enable unattended queue dispatch. This build has no live physical command path.

## Read-only target evidence first

1. Use the official P2S manual's LAN Only and Developer Mode instructions via the printer touchscreen. Confirm the owner has authorised a local setup. The Mac's internet connectivity is independent of the printer's mode. Start with exactly one P2S, one AMS 2 Pro, the actual plate, 0.4 mm nozzle and approved material.
2. Confirm serial, private LAN address and correct TLS leaf fingerprint over a separately trusted setup path. Do not blindly accept an observed fingerprint. Add the device via Printer, then enter the access code in its password field. Do not post it in a ticket, transcript, shell command or fixture file.
3. Inspect status/identity, firmware version (if present), freshness timestamps, and AMS slots. Record sanitized evidence for expected observations, incomplete deltas, reconnect, tray change, external job and stale state. If no complete report arrives, keep affected capabilities unknown. A missing stream is not evidence of cloud mode, successful update, or stopped print.
4. Use these observations to evaluate a versioned P2S adapter, bounded FTPS destinations/receipts, exact wire mapping, start acknowledgement/job identity and authenticated camera relay. Treat commands and transport semantics as unverified until separately tested. Do not infer a printer job from its filename alone or reuse another model's indexes. Update the capability matrix only for the observed firmware.

## Supervised acceptance after adapter/engine verification

- Select a small original synthetic model. Confirm artifact integrity, layer paths and expected PLA/PETG profile, then check the real plate, nozzle and spool. The owner must be present, ready, and take the explicit start action for the reviewed artifact; no approval carries over after expiry or changed bindings.
- Test a known non-first AMS tray, then optional multi-colour intent with unused project entries only after an actual supported recipe and real firmware mapping exist. Capture the selected tray identity, input artifact hash, fresh telemetry, receipt, acknowledgement and matching observed job. Completion from firmware is not the owner's physical quality assessment.
- Verify pause/resume/stop only with a known supervised target job when each command is authorised. Do not induce failures on live hardware just to reproduce simulator coverage. Camera testing requires at least two authorised viewers and one recoverable loss; use a backend relay or accurately label a snapshot-only outcome.

## Manual maintenance

The Printer wizard takes a hold before it offers any instructions. If it reports an active, unresolved or busy job, **do not switch modes**. Leave the current print undisturbed. Once the wizard records the baseline and the owner confirms the printer is ready, follow only the linked model-specific official guidance at the touchscreen. Mark steps after doing them, not before. There is no remote mode-switch button. Online firmware installation is optional for return verification. Leave offline USB guidance disabled until an applicable official P2S package and procedure have been verified.

Restore LAN Only, Developer Mode, and local viewing permissions (if supported) at the touchscreen. Let the app compare live identity, firmware, capabilities and AMS against its baseline; review any re-entry of credentials or unfamiliar capability changes. Release the hold explicitly. A restored queue entry still needs its own reviewed start.

An exported archive can be opened manually in a compatible official workflow when the local adapter isn't capable. No Bambu Connect automation or installed-version handoff is claimed.
