# Architecture decisions — personal release

The first ten records cover [plan §5.5](../vocs-3d-studio-implementation-plan.md#55-required-architecture-decision-records). They describe the chosen boundaries, not blanket release approval. Evidence labelled Windows, simulated, or documentation-only does not qualify a Mac installation, live printer, or provider account.

## ADR-001 — Run the personal service natively on macOS

**To be replaced by [ADR-011](#adr-011--replace-the-service-and-web-ui-with-a-rust-desktop-app)** when the Rust app takes over. It still describes the Python version until then.

- **Decision:** Use a native Python service and a non-root, logged-in owner's `launchd` LaunchAgent. Build from the Python and npm locks, serve the web UI from the application, and run heavy computation in supervised child processes. Start with the existing Mac mini; don't buy a discrete GPU based on the server-side work.
- **Alternatives:** Docker/VM as a requirement, a privileged pre-login LaunchDaemon, or tying worker lifetime to a browser tab. None solves native slicer and per-user Keychain compatibility for the first installation.
- **Evidence:** [`scripts/install-macos`](../../scripts/install-macos) targets `gui/<uid>`, configures trusted HTTPS, and loads only on request. [`compute`](../../services/api/domain/computation.py) bounds subprocesses. The [environment report](../compatibility/environment-windows.json) and [benchmarks](../compatibility/benchmarks.md) are Windows evidence only; the [slicer record](../compatibility/slicer.md) does not qualify any Mac engine.
- **Consequences:** Closing a browser isn't logout. Before login and after logout the initial service is unavailable; behavior under screen lock, sleep/wake, and native Mac slicing still needs validation. Scene rendering uses the viewing device's browser/GPU, not the worker's GLB serializer.
- **Revisit when:** The intended Mac service account passes clean install, relaunch, Keychain and slicer checks and there is measured evidence of a resource bottleneck, or a concrete pre-login requirement with its own permissions and credential design.

## ADR-002 — Keep the authoritative scene separate from previews

- **Decision:** Persist workspace-scoped, immutable originals and derived binary assets by content hash; use server-owned, versioned scene snapshots with parent and operation history. Project coordinates are right-handed Z-up millimetres. Ordered object-local STL and its hash bind the printable mesh and face identity. Preserve parametric values or a supported imported BREP separately; GLB is Y-up metres and for display.
- **Alternatives:** Make a GLB, a mutable vendor project ZIP, or browser in-memory state authoritative; use command replay alone instead of retaining snapshots through engine upgrades.
- **Evidence:** [`Db`/`AssetStore`](../../services/api/core.py), `Studio.append` and `Studio.apply` in [`studio.py`](../../services/api/domain/studio.py), and the [geometry contract and synthetic tests](../compatibility/geometry.md) cover hashes, unit/face correspondence, and invalidation rules.
- **Consequences:** User and AI edits share preview/apply against an expected revision; undo appends a new revision. A topology change can invalidate annotations instead of inventing correspondence. Preview optimization must not replace printable geometry or silently break face selection.
- **Revisit when:** Revision/storage growth demands compaction, geometry kernels require a new authoritative representation, or a migration can preserve asset lineage, transforms, and selection identity with regression fixtures.

## ADR-003 — Advertise per-source capabilities and separate discovery from acquisition

- **Decision:** Recognize model links for MakerWorld, Printables, Thingiverse, Cults3D, MyMiniFactory and Thangs. Keep all six on assisted acquisition (open on source site, then upload). Report local bookmarks, opt-in documented MyMiniFactory native search, and optional Brave domain index separately, including partial or unavailable coverage.
- **Alternatives:** Claim universal native search, scrape sites as a fallback, or use indexed results and credentials as if they granted download or purchase entitlement.
- **Evidence:** [`catalogue.py`](../../services/api/adapters/sources/catalogue.py) recognizes exact model hosts/paths without fetching the URL; [`discovery.py`](../../services/api/routes/discovery.py) exposes coverage and provenance. The [source matrix](../compatibility/providers.md#source-compatibility) distinguishes documented endpoints, unverified onboarding, and blocked documentation.
- **Consequences:** Results may be incomplete even when a link works. Store nullable creator/licence evidence and actual imported file hashes, not inferred rights. No background downloads, purchases, mirrors, or automatic MCP entitlement reuse.
- **Revisit when:** A provider's documented contract and terms are confirmed for the intended deployment and credentialed opt-in checks prove the specific capabilities and failure modes.

## ADR-004 — Select slicers by pinned, verified recipe

- **Decision:** Invoke an operator-installed native slicer through a versioned adapter, with no automatic fallback. Enable only Bambu Studio `02.09.01.70` Windows x64 for the verified P2S 0.4 mm Textured PEI PLA Basic/PETG HF profiles: one reviewed plate and one logical filament. Orca remains a candidate, not a default that can run on an unverified build.
- **Alternatives:** Build a slicer, bundle or fork an engine now, copy GUI settings, or reuse Bambu flags/parsers and trust a successful exit on other builds/platforms.
- **Evidence:** The [allowlist](../../profiles/slicer-capabilities.json), [adapter](../../services/api/adapters/slicers/bambu.py) and [Windows fixture results](../compatibility/slicer.md#windows-fixture-evidence-and-open-gates) pin the binary, DLL and profile hashes, use a no-network AppContainer, and verify archive and toolpaths. The CLI can initialize hidden OpenGL.
- **Consequences:** Pin changes or unavailable hosts fail closed; archive validation is not parity with the GUI, firmware acceptance, or authorization to start a print. Don't feed native project presets, paint or assemblies through the geometry-only recipe as if they were verified.
- **Revisit when:** A candidate passes exact binary/profile checks, usable sandbox and service-session tests, geometry/artifact/preview fixtures and same-build GUI profile comparison. Qualify Mac Orca or Bambu independently.

## ADR-005 — Own the printer safety boundary; reuse references, not a coordinator

- **Decision:** Use the app's versioned P2S LAN adapter and coordinator. Ship the simulator for exercising dispatch; the P2S adapter is a passive, pinned-TLS MQTT candidate. Keep upload/start/control and live camera disabled; reviewed artifacts can be handed off manually to an official tool.
- **Alternatives:** Embed Bambuddy or ha-bambulab, hand the browser transport credentials, or impersonate an official cloud client. Bambuddy and ha-bambulab are reference/reuse candidates, not drop-in safety guarantees.
- **Evidence:** [`p2s_lan.py`](../../services/api/adapters/printers/p2s_lan.py) refuses physical operations. The [printer compatibility record](../compatibility/printer.md) identifies the documented LAN direction, the reviewed Bambuddy commit for candidate observation fields, Paho connect ordering, and the simulator/offline proof. No target firmware or physical action is verified.
- **Consequences:** The app owns freshness, approval, unknown outcomes, reconciliation and maintenance holds. Observations are not authorization; even a future transport acknowledgement cannot establish exactly-once printing. The adapter uses Paho as its MQTT client without importing either referenced project's transport implementation.
- **Revisit when:** Target-firmware observations and supervised tests validate each capability. Before adopting a dependency, verify its licence, release pin, secret handling, and compatibility with the coordinator's identity and no-replay invariants.

## ADR-006 — Store secrets in Keychain; keep dev credentials ephemeral

- **Decision:** Use macOS Security.framework through `MacKeychain` for production. The API persists generated references, not provider keys or printer access codes. Non-Mac development defaults to `MemorySecrets` on loopback; no plaintext fallback.
- **Alternatives:** SQLite plaintext or co-located encryption keys, browser storage, environment secrets, or passing secret values in `security` CLI argv.
- **Evidence:** The adapter, state-root namespace and `KEYCHAIN_UNAVAILABLE` path are in [`auth.py`](../../services/api/auth.py); [`create_app`](../../services/api/app.py) selects the backend and accepts test injection. The [provider contract](../compatibility/providers.md#credentials-and-egress) documents write-only configuration and reference storage.
- **Consequences:** Dev restart drops keys; credentials are not backed up with the project database. A different Keychain or state root can require re-entry. Keychain denial blocks dependent features rather than degrading to plaintext. LaunchAgent Keychain access under screen lock is still a Mac test gate.
- **Revisit when:** A supported non-Mac production or pre-login service needs a reviewed OS-backed store, or Mac ACL testing shows an explicit access/configuration change is needed.

## ADR-007 — Recover computation; reconcile ambiguous side effects

- **Decision:** Persist jobs, state and associated events transactionally in SQLite WAL. Gate heavy computation with one OS worker lock plus a renewable, fenced lease; safely requeue interrupted local computations from immutable inputs within the attempt cap. Give printer transport its own lifetime OS locks; persist submission markers before potentially irreversible sends. Resume a known generation task by polling, never by replaying ambiguous creation or a physical start.
- **Alternatives:** An in-memory task queue; a remote broker for one host; or generic at-least-once retry/heartbeat-only ownership for all jobs.
- **Evidence:** [`Jobs`](../../services/api/domain/jobs.py) and the [subprocess supervisor](../../services/api/domain/computation.py) implement fencing, checks and cancellation. The [slice publication tests](../../tests/integration/test_slice_publication.py) show that verified archive and preview bytes are registered together with job completion, never after cancellation or storage failure. The [printer record](../compatibility/printer.md#runtime-and-restore) and [Meshy record](../compatibility/providers.md#meshy-cost-retention-and-restore) document durable unknown and restore holds.
- **Consequences:** Browser disconnect doesn't stop the worker. Restart/restore may leave actions requiring owner reconciliation, not automatic resend. Transactional event IDs back reconnectable SSE; acknowledgements and observed execution remain separate. Run one server process per state directory. The [state gate](../../services/api/state_gate.py) fences startup and HTTP/worker lifetime from offline scratch cleanup; timed or unverified shutdown keeps ownership until process exit. It does not fence older binaries or external writers. The [storage runbook](../runbooks/recovery.md#backup-and-storage) keeps unregistered blob inspection separate from deletion.
- **Replay retention:** Detailed events expire separately from saved revisions, job/print history, and recovery holds. The [sweep](../../services/api/domain/event_retention.py) deletes expired rows and records per-workspace watermarks in the same transaction. An expired resume cursor returns `409 EVENT_RESYNC_REQUIRED`; if an open stream misses pruned rows, it sends an ID-less `resync_required` control frame and closes without sending later events. Reset the cursor and refetch authoritative snapshots; do not replay a mutation. Request correlation IDs are generated by Studio, not copied from an inbound header.
- **Revisit when:** Measured backlog justifies more compute capacity, or a verified upstream idempotency/reconciliation protocol permits a narrower retry policy without risking paid or physical duplicates.

## ADR-008 — Preserve original 3MF bytes and declare derived interchange losses

- **Decision:** Keep the source archive immutable. Parse a bounded declarative subset (geometry, internal placements/components, standard units/materials and selected vendor metadata). Export a newly generated safe 3MF and an inert versioned Studio metadata part for representable fields. Keep workspace-only assets in the separate Studio project package and build reviewed slicer input separately.
- **Alternatives:** Flatten every import to STL and discard source information, or copy arbitrary vendor members and promise lossless round trips or execution.
- **Evidence:** [`_three_mf.py`](../../services/workers/geometry/_three_mf.py), [`slice_input.py`](../../services/workers/slice_input.py) and the [geometry compatibility contract](../compatibility/geometry.md#3mf-re-export-and-slicing-are-separate) cover bounded archive parsing, preservation findings, topology-hash checks and synthetic round-trip fixtures.
- **Consequences:** Unsupported extensions may remain original-only. Other tools may ignore Studio metadata. Settings and face annotations retained for inspection are not proof of toolpath routing; no raw G-code, executable configuration or external relationships are carried into the derived export.
- **Revisit when:** An original/permissively licensed representative corpus and exact-engine tests prove a new feature's import, edit, export and print semantics with clear loss reporting.

## ADR-009 — Separate conversational proposals from paid geometry generation

- **Decision:** Use opt-in OpenAI-compatible JSON conversation for typed edit proposals, separately from opt-in Meshy text/image/refine jobs. Require per-proposal data-sharing approval and normal preview/apply. For Meshy, bind submission to an expiring, explicitly approved estimate and local caps; save results as hashed originals and run ordinary local import validation.
- **Alternatives:** Run local models first, let one chat client directly edit/call arbitrary tools, or use generation with automatic refinement and unbounded retry/spend.
- **Evidence:** [`routes/ai.py`](../../services/api/routes/ai.py), [generation](../../services/api/adapters/ai/generation.py) and [egress](../../services/api/adapters/sources/egress.py) isolate proposal/paid paths; [provider compatibility](../compatibility/providers.md) distinguishes doc checks and synthetic responses from a credentialed account test.
- **Consequences:** Provider availability, model behavior, output rights, cost and retention are not guaranteed by the adapter. Conversations disclose only approved, bounded inputs; proposals cannot commit changes. An ambiguous paid create is not resent; retained geometry is not necessarily dimensioned or printable.
- **Revisit when:** A provider or on-device option meets data, cost, reliability, rights and documented interface requirements, and separately approved account/model checks verify the intended use.

## ADR-010 — Defer distribution and hosted operation

- **Decision:** Target one private owner/household. Retain workspace scoping, replaceable adapters, and versioned project export; prefer operator-installed slicers without bundling engines, vendor plug-ins, private profiles, or catalogues. Review self-hosted distribution separately from a hosted product.
- **Alternatives:** Bundle native engines now, design a public multi-tenant service up front, or treat subprocess separation as an automatic licence exemption.
- **Evidence:** Single-owner setup in [`auth.py`](../../services/api/auth.py), export/backup versioning in [`portability.py`](../../services/api/domain/portability.py), [plan §24](../vocs-3d-studio-implementation-plan.md#24-future-self-hosted-distribution-and-public-product), and the [licence inventory](../licences.md). No public distribution or licence clearance is inferred from these seams.
- **Consequences:** Before sharing a build, review the actual packaged binaries, profiles, source/notice obligations, upstream terms, trademarks and model rights. A hosted release also needs real tenant isolation and a locally enforcing printer connector; the personal design does not claim those properties.
- **Revisit when:** There is a defined release audience, artifact/dependency list, support and migration policy, and an approved licensing plan; require a separate threat model and connector validation before public hosting.

## ADR-011 — Replace the service and web UI with a Rust desktop app

- **Decision:** Build one standalone Rust app for Windows and macOS, with a Rust interface (`egui`) and OCCT through `cadrum`. Keep product rules in crates that don't depend on the window. The Python version stays as the reference until the Rust app matches every current feature.
- **Alternatives:** Port only the backend and keep the React web app, or show the React UI in a Rust shell (Tauri). The owner was offered both and chose a fully Rust app.
- **Evidence:** The [spec](../specs/2026-12-23-rust-desktop-app.md#trial-results) records the Windows trials: 35 of 35 CAD checks matched the Python version, and a scripted test drew and selected objects in a 161,616-triangle scene. Nothing has run on a Mac yet.
- **Consequences:** No phone or other-device access, and no separate login. Jobs run only while the app runs. OCCT and Bambu Studio stay C++. `cadrum` is a small project that doesn't verify its OCCT download, so Studio must pin its source and check the download's SHA-256. Mac slicing remains unverified.
- **Revisit when:** The owner wants phone or remote access, `cadrum` or `egui` stops being maintained, or a platform can't pass the match check.
