# Vocs 3D Studio — Product and Implementation Specification

**Version:** 1.0 planning baseline  
**Prepared:** 28 November 2026, Asia/Singapore  
**Owner:** Vocs  
**Working name:** Vocs 3D Studio; branding is provisional.  
**Purpose:** A complete implementation brief for a coding agent. This document authorizes planning and development of the application; it does not imply that printer commands, purchases, public deployment, or firmware updates have already been performed.

**Quick navigation:** [Confirmed decisions](#1-confirmed-requirements-and-planning-defaults) · [Architecture](#5-architecture-and-major-decisions) · [LAN/cloud maintenance](#15-guided-lancloud-maintenance) · [Implementation backlog](#22-implementation-milestones-and-backlog) · [Acceptance tests](#23-validation-and-release-acceptance) · [Agent kickoff](#26-copy-ready-kickoff-instructions-for-the-implementation-agent) · [Sources](#27-primary-sources-and-verification-notes)

## 0. Read this first

> **Changed on 2026-12-23:** the owner chose a standalone Rust desktop app for Windows and macOS. It replaces the browser application, the Mac mini service and the mobile scope described below. See [the spec](specs/2026-12-23-rust-desktop-app.md) and [ADR-011](adr/architecture-decisions.md#adr-011--replace-the-service-and-web-ui-with-a-rust-desktop-app). The implementation rules in this section still apply. The Rust app replaced the Python version on 2026-12-24, so folders and commands named below are gone.

Build a browser application that brings model discovery, a personal model library, visual editing, AI assistance, slicing, and control of a Bambu Lab P2S into one workflow. Run its backend on the owner's Mac mini. Use mature geometry and slicing engines behind adapters rather than writing a slicing engine.

Normal printer operation uses **LAN Only plus Developer Mode**. Cloud AI and model discovery run through the Mac mini's internet connection independently of the printer's mode. Switching the printer to Bambu cloud for maintenance is a **guided, resumable workflow with touchscreen steps**, followed by verified reconnection to local control.

The initial product is for the owner and household. Keep interfaces and data ownership suitable for later self-hosted distribution and a public product. Do not implement billing, public multi-tenancy, or a marketplace in the first release.

The full requested scope includes all six named model websites, editing downloaded designs, dimension-driven CAD, and text/image-to-3D generation. Deliver this in working increments. The first increment must prove a real import → slice → preview → supervised print workflow on the target hardware.

**Implementation rules that take precedence over convenience:**

1. Never invent an official Bambu cloud API, mode-switch API, website download capability, or working hardware integration.
2. Preserve original files and make edits versioned and undoable.
3. Visual actions and AI actions use the same project, operation API, and revision history.
4. A model preview is not proof of printability; a successful slice process exit is not sufficient proof of a valid print artifact.
5. An uncertain print-start outcome is reconciled, never automatically retried.
6. Each physical print requires an explicit start action and a current preflight.
7. Keep personal credentials and printer access codes on the backend.
8. Verify library licences, source-service terms, and distribution requirements before adopting or shipping integrations.
9. Record unsupported capabilities honestly and provide a useful supported alternative.
10. Do not repeat the completed ten-question discovery interview. Resolve technical unknowns through inspection and experiments, and ask only when implementation is actually blocked.

**Evidence labels used in this document:**

- **Confirmed requirement:** established through the user's answers.
- **Verified external fact:** supported by a numbered primary source.
- **Design decision:** a recommended implementation choice, changeable through a short architecture decision record.
- **Validation gate:** something the implementation agent must prove; it has not been tested on the owner's hardware.

## 1. Confirmed requirements and planning defaults

### 1.1 Decisions from the ten questions

| No. | Topic | Confirmed direction |
| --- | --- | --- |
| 1 | Problems to solve | Improve almost the whole Bambu Studio workflow: discovery, editing, colouring, settings, connection, and printing. |
| 2 | Main interaction | A visual 3D workspace and an integrated AI assistant, both operating on the same project. |
| 3 | Application form | Browser application, accessible from desktop and mobile devices, backed by a local service. **Replaced 2026-12-23:** one standalone Rust desktop app. |
| 4 | Compute host | Start with the owner's Mac mini; determine its actual specifications during setup. **Replaced 2026-12-23:** Windows or macOS, chosen by the owner later. |
| 5 | Model creation and editing | Edit existing models, create functional parametric designs, and generate decorative models from text or images. |
| 6 | AI execution | Cloud APIs using the owner's keys. Local AI inference is not an initial dependency. |
| 7 | Hardware/materials | One Bambu Lab P2S, one AMS 2 Pro, standard 0.4 mm nozzle, mostly PLA and sometimes PETG. |
| 8 | Model sources | MakerWorld, Printables, Thingiverse, Cults3D, MyMiniFactory, and Thangs. |
| 9 | LAN/cloud transition | Guided maintenance: prepare in the app, complete necessary printer-screen steps, update through official mechanisms, return to LAN, and reconnect. |
| 10 | Audience | Personal/household use first, without preventing later self-hosted distribution or a public/commercial product. |

### 1.2 Defaults that are recommendations, not user commitments

Use English, millimetres, a single household workspace, and an owner account initially. Display times in Asia/Singapore while storing timestamps in UTC. Use SGD for user-entered material costs; preserve each AI provider's original billing units and currency.

Start with a native macOS backend, SQLite, one heavy geometry/slicing job at a time, and local disk storage. Enable authenticated LAN access during setup. Remote access is an optional later configuration; no public endpoint is required for core operation.

OrcaSlicer is the primary candidate engine; Bambu Studio CLI is a separately validated fallback. Meshy is the first specialist 3D-generation candidate. The conversational AI provider is configurable; an OpenAI-compatible API or OpenRouter adapter is a reasonable initial option, not a confirmed user purchase or account.

Exact Mac model/RAM, firmware, build plate, filament brands, installed applications, provider credentials, and monthly AI budget remain unknown. Section 25 explains how to resolve them without redesigning the product.

## 2. Feasibility and Bambu integration boundaries

### 2.1 What Bambu expressly permits

The official P2S manual describes Developer Mode as allowing third-party software or devices to control print tasks and process data. It is enabled after LAN Only mode, using the printer touchscreen. This establishes a documented path for the core local integration. [S01]

Bambu's security documentation describes local MQTT over TLS and FTPS channels. Their existence does not constitute a stable, fully documented public application API. The adapter must validate P2S-specific behaviour, firmware compatibility, credentials, and artifact formats. Developer Mode is not a reason to remove authentication or disable TLS globally. [S02]

Bambu separately states that modifying AGPL-licensed software is permitted while impersonating official clients to access its private cloud infrastructure is not. The application must use local communication or an explicitly authorised integration. [S03]

### 2.2 What must remain a capability gate

No official programmatic LAN/cloud toggle was verified in this research. Implement the documented touchscreen workflow. If a supported API appears later, introduce it behind the existing maintenance interface after verification.

Bambu Connect can provide an official handoff route, but it is a separate application/workflow. It is not assumed to be an embeddable, unattended backend SDK. Any macOS handoff support must be tested with the installed version and clearly indicate that another application is involved. [S04]

Do not promise that Bambu Handy remains available in LAN Only mode, that Developer Mode and full Bambu cloud control operate simultaneously, or that all local capabilities work unchanged after a firmware update. Keep custom local history independent of Bambu's cloud history.

### 2.3 LAN Only does not mean the entire application is offline

The printer's connection policy and the Mac mini's internet access are separate. The app can search model services and call cloud AI while the printer remains in LAN Only mode. Only the printer adapter accesses the printer.

When internet access is unavailable, the local library, supported edits, slicing, and LAN printing should continue. External discovery and AI should show their unavailable status without blocking local work.

### 2.4 Firmware maintenance

The P2S manual documents online firmware updating through the touchscreen. Bambu also documents offline updates through model-appropriate removable media; an offline P2S path should be offered only when its current official package and instructions have been verified. The P2S uses USB storage; do not copy SD-card procedures from another model. [S01] [S05]

This plan includes guidance and recovery around firmware updates. It does not implement a replacement updater, forced downgrade, or a guarantee that every release is immediately available offline.

## 3. Product scope and release outcomes

### 3.1 Complete personal release

A complete personal release must provide:

- A unified discovery screen with honest per-source capabilities.
- Source bookmarks, manual file import, immutable originals, collections, tags, and project versions.
- A desktop 3D workspace with visual editing, measurement, object hierarchy, colours, and an AI side panel.
- Parametric templates and a constrained feature-operation system for functional parts.
- Optional cloud text/image-to-3D generation with locally retained results.
- P2S-specific slicing, layer preview, PLA/PETG profiles, AMS mapping, and print estimates.
- Upload, explicit start, progress, camera where validated, pause/resume/stop, and local history.
- A guided LAN/cloud maintenance workflow.
- Durable jobs, restart recovery, authentication, secret storage, backups, diagnostics, and export.
- Extension interfaces for sources, geometry engines, AI providers, slicers, printers, and authentication.

### 3.2 Delivery stages

| Stage | User-visible outcome |
| --- | --- |
| R0 — feasibility | Verified Mac/slicer/printer capability report, fixtures, and a working local integration spike. |
| R1 — useful printing | Import an STL/3MF, transform it, slice with an approved profile, review, print through the intended AMS slot, monitor, and complete maintenance recovery. |
| R2 — editing and library | Durable projects, supported 3MF fidelity, cuts/booleans/text, material assignments, face painting, and all six source workflows. |
| R3 — AI and creation | Shared visual/AI edits, editable functional designs, and cloud text/image generation with cost controls. |
| R4 — complete personal release | Mobile polish, reliable operations, backup/restore, installation documentation, and complete acceptance evidence. |
| Later | Wider distribution, additional printers, public hosting, billing, and broader generative/CAD capabilities. |

R1 is a useful subset, not a declaration that the entire requested application is complete. R4 is complete only when the full personal-release checklist passes.

### 3.3 Explicit scope limits

A universal replacement for every feature of professional CAD, sculpting software, and every slicer is beyond the initial release. Provide common operations and clear editability boundaries, with export/import for specialised external work.

Do not build a new slicer, reverse-engineer Bambu cloud authentication, scrape restricted model catalogues, automatically purchase models, automatically clear the physical build plate, or start queued prints unattended.

Public multi-tenancy, subscriptions, creator payments, a public model mirror, local AI hosting, and arbitrary third-party executable plugins are later work. Those choices preserve a manageable first release while retaining the agreed direction.

## 4. User experience specification

### 4.1 Primary navigation

| Area | Main content | Required action |
| --- | --- | --- |
| Discover | Search, source filters, capability labels, progressive results | Save a source or acquire/import a selected model |
| Library | Models, projects, collections, versions, licence/provenance | Open or create a project |
| Workspace | 3D viewport, object tree, inspector, tools, AI panel | Preview and apply an edit |
| Prepare | Plate layout, quality/material settings, colour mapping | Slice a selected revision/plate |
| Preview | Layer slider, toolpaths, material use, time, warnings | Review and prepare a print |
| Printer | Live state, camera, active job, AMS, queue | Start or control an identified job |
| History | Artifacts, settings, events, user outcomes | Reprint through a new preflight |
| Settings | Providers, printer, service, storage, backups, maintenance | Configure and diagnose |

### 4.2 Main journey: found model to print

1. Search one or more available sources or paste a recognised model link.
2. Show source, creator, price/licence where known, and the supported acquisition route.
3. Import selected files and display units, dimensions, components, and preservation warnings.
4. Open a versioned project. Let the user transform, cut, add text, assign filaments, or request an AI proposal.
5. Select the P2S profile, actual build plate, process preset, and logical materials.
6. Arrange objects, inspect printability findings, slice, and review the toolpaths.
7. Resolve logical filaments to current AMS slots and complete preflight.
8. Show one concise print review: selected plate, dimensions, material/slot mapping, time, material estimate, calibration choices, and readiness findings.
9. The user acknowledges the plate is ready and starts the print.
10. Monitor and record firmware-reported completion separately from the user's quality outcome.

### 4.3 Shared visual and AI editing

The AI panel must understand the selected object and current revision. Example: select a bracket, request “make the mounting holes 4 mm and add 2 mm around their edges,” see a highlighted proposal and dimension changes, then apply or adjust it.

If geometry or selection does not support the requested change, explain the specific limitation and request a useful dimension or selection. Do not pretend that every triangle mesh contains semantic features such as a named hinge or wall.

The same undo history must contain visual and AI edits. Show changed objects, dimensions, invalidated painting/support data, and any new printability findings before application.

### 4.4 Mobile scope

**Out of scope since 2026-12-23.** Kept for a later decision.

Mobile must support browsing, importing files supported by the browser, reviewing projects, simple transforms and settings, AI interaction, starting an explicitly reviewed job, monitoring, and maintenance guidance.

Precision face painting and complicated CAD operations can be desktop-first. The mobile UI must explain this and preserve the same project. Use reduced preview detail for large models; never reduce authoritative geometry merely to improve phone performance.

### 4.5 Feedback and accessibility

Every long operation has a status, elapsed time, cancellation semantics, and a recoverable result. Distinguish “queued,” “working,” “waiting for provider,” “awaiting printer confirmation,” and “needs your action.”

Use keyboard-accessible controls, labelled icons, visible units, numeric alternatives to drag gestures, and messages that do not depend on colour alone. Display unsupported features before the user invests in a workflow.

## 5. Architecture and major decisions

### 5.1 Recommended stack

| Layer | Initial implementation | Reason |
| --- | --- | --- |
| Web client | React, TypeScript, Vite | Browser UI with typed shared contracts |
| 3D viewport | Three.js, optionally React Three Fiber | Scene interaction and GPU-rendered previews |
| Browser state | Server-state query cache plus small ephemeral UI store | Keep the backend authoritative |
| API/service | Python, FastAPI, Pydantic | Geometry ecosystem, typed validation, async integrations |
| Persistence | SQLite in WAL mode, SQLAlchemy, schema migrations | Suitable initial single-host deployment |
| Asset storage | Content-addressed local files with metadata in SQLite | Immutable originals and deduplicated artifacts |
| Heavy processing | Separate bounded Python/native worker processes | Keep requests and printer telemetry responsive |
| Geometry | Trimesh, Manifold, CadQuery; lib3mf where useful | Mesh inspection/booleans, solid modelling, 3MF support |
| Slicing | Versioned Orca CLI adapter; tested Bambu CLI fallback | Reuse mature print-path generation |
| Printer transport | Versioned P2S LAN adapter | Keep firmware details out of product code |
| Browser events | Server-sent events with durable event cursor | Progress and state updates with reconnect |
| AI | Provider adapters for conversational tools and specialist generation | Separate model reasoning from mesh generation |
| Tests | Python tests, browser component tests, Playwright, recorded protocol fixtures | Verify contracts and actual workflows |
| Packaging | Native macOS service with reproducible dependency locks | Avoid making containers a requirement for native slicers |

Pin exact dependency versions after the R0 compatibility experiments. Do not scatter unpinned “latest” dependencies through installation scripts.

### 5.2 Component boundaries

```mermaid
flowchart TD
    UI["Browser workspace"] --> API["Application API"]
    API --> DB["Projects, jobs, events"]
    API --> FILES["Immutable asset store"]
    API --> WORK["Geometry and slicing workers"]
    API --> EXT["Source and AI adapters"]
    API --> PRINT["Printer coordinator"]
    WORK --> FILES
    WORK --> DB
    EXT --> FILES
    PRINT --> DB
    PRINT --> P2S["P2S on local network"]
```

The browser never talks directly to printer MQTT/FTPS endpoints. A request to slice does not have permission to start a print. A discovery connector cannot issue physical commands.

Use a modular monolith initially. Logical modules and worker processes do not require separate deployed microservices. Keep a clean storage interface so SQLite/local disk can later be replaced where justified.

### 5.3 Durable orchestration

Persist long-running jobs in SQLite. Claim computation work with atomic leases, heartbeat timestamps, and explicit recovery rules. Run one coordinator per printer and one heavy worker initially.

For physical-command transport ownership on the initial Mac, also hold a process-lifetime exclusive OS lock at a shared per-printer lock path used by every application instance. A second instance must not acquire command transport while the first still owns that lock. A heartbeat timeout or database fencing number alone cannot prevent a suspended old process from resuming and writing to a printer. Do not pass the lock or command connection to geometry/slicer subprocesses.

Within that transport owner, serialize submission and maintenance decisions through the same printer coordination boundary and transactional state checks. Recheck ownership, holds, intent, and attempt state immediately before command publication. This protects cooperating application instances; it does not claim control over unrelated external printer clients.

Retry policy depends on side effects. A geometry computation can usually be rerun from immutable inputs. A provider task creation or printer-start request can have an unknown outcome and must not be blindly repeated.

All externally visible job events have an event ID, owner/workspace, job ID, timestamp, type, and schema version. Commit state changes and their event/outbox entries in the same transaction.

### 5.4 Reuse before custom protocol work

Review maintained projects such as Bambuddy and ha-bambulab for P2S transport/camera patterns, fixtures, and reusable components. Bambuddy's own repository documents a similar web/backend stack and P2S support; this is useful implementation evidence, not a Bambu support guarantee. [S06] [S07]

Choose reuse only if its licence, versioning, credentials, job semantics, and target firmware behaviour fit this specification. Record the choice in an ADR. Do not silently import a large fork or assume another project's successful upload guarantees this application's submission invariants.

### 5.5 Required architecture decision records

Create short ADRs for: native macOS execution; authoritative project representation; source capability model; slicer selection; printer-adapter implementation/reuse; credential store; durable job semantics; 3MF preservation; cloud AI providers; and future distribution boundaries.

Each ADR states the decision, alternatives, evidence, consequences, and the conditions that would justify revisiting it.

## 6. Mac mini, GPU, and local execution

### 6.1 Hardware decision

Start with the existing Mac mini. **Do not purchase a discrete GPU for this design before benchmarking.** Local geometry processing and the selected slicing workflow are planned as CPU/RAM workloads; text/image generation runs through cloud APIs. Browser 3D rendering uses the GPU of the device displaying the workspace. WebGL is designed for hardware-accelerated browser graphics. [S08]

RAM and model complexity will affect how much work can run concurrently. A proposed comfortable target is 16 GB RAM or more, with 24–32 GB useful for large projects and simultaneous processing. These are planning recommendations, not measured requirements or a claim about the user's Mac. An existing lower-memory machine should be evaluated before recommending replacement.

### 6.2 R0 environment inventory

Collect OS version, CPU architecture, installed RAM, free disk space, available application bundles, and actual dependency compatibility. Record the slicer executable, version, hash, profile resources, and whether it works under the eventual service account/session.

Run representative small, medium, and large fixtures. Record cold/warm slice time, peak memory, preview-generation time, cancellation behaviour, and the effect on printer telemetry. Choose concurrency from evidence.

Do not assume Docker's Linux environment can use a macOS application bundle, that all CAD wheels support the installed Python version, or that a headless CLI works identically from a login shell and a background service.

### 6.3 Service lifecycle

For the first personal deployment, use a launchd LaunchAgent under the dedicated owner/service account. A per-user agent runs while that user is logged in: this initial service is available after login and unavailable after logout or before login following a reboot. Locking the screen is different from logging out. Test the chosen Keychain access configuration with the screen locked. A truly unattended pre-login daemon is a later explicit deployment choice, with its own credential and permission design. [S38]

The service must keep working if the browser closes. Present sleep/wake diagnostics; document a suitable Mac power configuration for reliable availability. The app must reconcile after sleep and never resend a physical start because it missed telemetry.

## 7. Data model and storage

### 7.1 Authoritative representation

Use immutable binary assets, revisioned scene/project snapshots, and an append-only operation history. Store editable CAD parameters/feature graphs separately from their tessellated preview meshes.

The project coordinate system is right-handed, Z-up, in millimetres. Convert explicitly at format boundaries. glTF uses metres and Y-up, so a GLB preview requires tested unit and coordinate conversion. [S09]

Original downloaded files are never overwritten. A repair, generated mesh, or edit produces a derived asset linked to its inputs and producing engine.

### 7.2 Principal entities

| Entity | Important fields and invariants |
| --- | --- |
| Workspace / Owner | Stable ID; personal initially; included in authorization and storage queries |
| SourceReference | Provider, canonical URL, source ID, creator, retrieval time, acquisition method |
| LicenceEvidence | Declared licence, evidence URL/text reference, retrieval time, known/unknown status |
| Asset | SHA-256, byte size, MIME/format, original filename, storage reference, provenance |
| GeometryRevision | Geometry kind, units, bounds, topology identity, engine/version, validation findings |
| Project | Owner, title, current revision, collection/tags, lifecycle state |
| ProjectRevision | Parent, scene manifest, object/instance transforms, logical filaments, operation reference |
| EditOperation | Command ID, expected revision, source user/AI, validated parameters, result, diagnostics |
| AnnotationSet | Paint/support/seam/measurement data bound to geometry revision and selection mapping |
| ProfileSnapshot | Engine-specific resolved configuration, source/version, content hash |
| SliceJob | Immutable inputs, engine, profile hashes, work state, logs, diagnostics |
| SliceArtifact | Verified output, selected plates, estimates, toolpath validation, fingerprint |
| Printer | Serial/model, connection settings, secret reference, last observed firmware/capabilities |
| PrinterObservation | Timestamped normalized state, provenance, freshness, raw report reference |
| FilamentInventory | AMS unit/tray identity, material/colour, spool reference, inventory revision |
| PrintIntent | Slice artifact, selected plate, current mapping, options, preflight state |
| SubmissionAttempt | Idempotency key, intent hash, command state, network ambiguity, reconciliation |
| MaintenanceSession | State, baseline firmware/configuration, queue hold, completed steps, evidence |
| ProviderTask | Provider/model, request fingerprint, external task ID, cost estimate, outputs, ambiguity |
| CredentialReference | Provider/account metadata and secret-store reference; never plaintext secret |
| AuditEvent | Actor, action, entity/revision, outcome, timestamp, correlation ID |

### 7.3 Identity, consistency, and fingerprints

Use opaque IDs for entities and SHA-256 for artifact integrity. Never derive authorization from a guessable file path.

A slice fingerprint includes the scene/geometry revisions, transforms, plate selection, logical filament settings, engine build, complete profile snapshots, relevant annotations, and toolpath-affecting options.

A print-intent fingerprint additionally binds the chosen slice artifact, target printer, selected plate, physical AMS mapping, and start options. A physical spool reassignment may invalidate preflight without requiring reslicing if all toolpath-affecting material settings remain identical. A changed material/process setting invalidates the slice.

Reject stale writes using expected revisions. A second browser tab cannot silently overwrite changes made by the first tab.

### 7.4 File layout and export

Keep configurable application state beneath one state directory, with subdirectories for assets, previews, jobs, profiles, backups, and logs. Development artifacts and source code are separate from user data.

An application project export is a versioned manifest plus referenced assets, original source/licence information, and supported operation/annotation data. It is separate from a printer-ready 3MF. Never include credentials, signed provider URLs, access codes, or session tokens in exports.

### 7.5 Backups and retention

Back up SQLite using a consistent snapshot mechanism, then include all referenced assets and manifests. Do not copy a live SQLite database file casually while ignoring its journal/WAL state.

Keep originals and explicitly saved project versions until the user deletes them. Make disposable previews and scratch jobs reclaimable. Provide a preview of what cleanup will remove.

Restoring a backup must never replay pending physical commands. Printer submission remains held until live state and any unresolved attempts are reconciled. Credential backup is separate and encrypted if supported; otherwise document re-entry after restore.

## 8. File formats and preservation

### 8.1 Supported format roles

| Format | Import role | Required handling |
| --- | --- | --- |
| STL | Mesh geometry | Preserve original; record assumed units; inspect dimensions and mesh defects |
| STEP | Imported CAD solid/assembly | Preserve source and supported assembly structure; derive preview tessellation |
| Standard 3MF | Model objects, instances, units, materials | Parse supported features and produce a preservation report |
| Bambu/Orca project 3MF | Geometry plus application-specific settings/annotations | Versioned extension adapter; original archive retained |
| Sliced 3MF / G-code | Historical or externally prepared print artifact | Separate restricted artifact type; never automatically execute on import |
| GLB/glTF | Generated mesh input and textured preview | Convert units/frame; retain textures; validate printable geometry |
| OBJ with assets | Optional additional mesh import | Bounded archive import, explicit companion textures and units |
| Images | Generation/relief input | Decode and validate; strip unnecessary metadata before cloud transfer where configured |

STL/3MF mesh imports do not restore their original parametric design history. CadQuery's documentation distinguishes its parametric Python representation from imported interchange formats. An imported STEP solid can support solid operations without recovering the original authoring feature tree. [S10]

### 8.2 3MF fidelity contract

Standard 3MF support does not establish preservation of every slicer extension. Bambu's source stores project/model settings and per-triangle attributes for supports, seams, and colour. A plain mesh extraction and re-export can lose these. [S11] [S12]

The importer must classify each feature as:

- **Retained:** supported without loss.
- **Transformed:** converted with a documented equivalent.
- **Unsupported:** retained only in the original, or unavailable in this editor.
- **Invalidated:** previously supported data no longer applies after an edit.

Preserve plates, objects, instances, component relationships, transforms, logical materials, and supported annotations. Unknown archive members remain in the immutable original. Copy them into derived files only when their meaning remains valid.

A geometry-only import is a legitimate fallback, but must be named as such before the user loses access to settings or painted regions. Never present it as a lossless project import.

### 8.3 Sliced files and untrusted configuration

Treat editable projects and executable print artifacts differently. An imported model may contain start/end G-code, machine presets, or embedded commands. Do not automatically trust these because the container is 3MF.

Normal project import preserves supported geometry, instances, transforms, logical materials, and annotations while substituting locally approved P2S machine/process settings and filtering executable content. Preserve imported settings for inspection and allow supported declarative overrides individually. Do not silently adopt a downloaded printer definition or arbitrary custom G-code. Geometry-only import is the explicitly disclosed fallback described in Section 8.2, not the default for supported project features.

Direct use of an externally sliced artifact is an advanced path requiring engine/model identity, supported structure, current preflight, and an explicit user choice. The standard flow reslices locally.

### 8.4 Import validation

Before parsing, enforce size, expansion, entry-count, path, and format limits. Reject archive traversal, external entity expansion, invalid references, unexpected executable files, and unsupported external resource fetching.

Parsing occurs in bounded workers with time/memory limits. A worker process isolates crashes; it is not a sufficient security sandbox for arbitrary executable content. Display actionable errors and retain a quarantined original only when useful and safe.

## 9. Editing, CAD, painting, and printability

### 9.1 Editability states

Every object exposes one of three states: **parametric**, **imported solid**, or **mesh**. Show which operations are available for that state.

Parametric objects retain an application-owned feature graph and named dimensions. Imported solids retain valid solid geometry, with supported downstream features. Meshes expose geometric edits and measurements without implying recovery of original design intent.

Trimesh, Manifold, and CadQuery provide useful building blocks for these operations; the application still has to implement selection, history, validation, and user interaction around them. [S10] [S13] [S14]

### 9.2 Required operation catalogue

| Group | Personal-release operations | Important constraints |
| --- | --- | --- |
| Placement | Move, rotate, scale, mirror, duplicate, centre, drop to bed, arrange | Explicit units; avoid invalid/zero transforms |
| Measurement | Bounding dimensions, point distance, selected feature measurement | Show whether approximate mesh or exact solid measurement |
| Mesh editing | Plane cut, split components, union/difference/intersection, add base, remove selected component | Validate input/output; preserve component identity where possible |
| Customisation | Add hole/cutout, raised/recessed text, simple logo/relief, primitive addition | Font/asset provenance; preview minimum feature size |
| Repair | Normal/orientation fixes, limited hole filling, component cleanup, proposed remesh | Show changes; do not guarantee arbitrary repair |
| CAD | Sketch primitives, constrained dimensions, extrude, cut, patterned holes, selected fillet/chamfer | Supported feature types only; invalid solids rejected |
| Templates | Box/enclosure, tray/divider, bracket, spacer, mounting plate, label | Named parameters, bounds, preview, editable source graph |
| Materials | Assign logical filament by object/part, surface painting, palette reduction | Separate display materials from physical spools |
| Print annotations | Support/seam painting and modifiers supported by the chosen engine | Tested 3MF extension mapping; topology-aware invalidation |

A constrained CAD graph is more useful initially than an unrestricted “run generated Python” endpoint. The AI can compose registered features and fill template parameters. Expand the feature catalogue using concrete examples and tests.

### 9.3 Shared command contract

The following types describe the application's API, not any Bambu protocol:

```typescript
interface SelectionRef {
  objectId: string;
  geometryRevision: string;
  kind: "object" | "part" | "face_set" | "edge_set";
  elementIds?: string[];
}

interface EditCommand {
  commandId: string;
  projectId: string;
  expectedRevision: number;
  source: "user" | "ai";
  operation: string;
  selections: SelectionRef[];
  parameters: Record<string, unknown>;
}

interface EditResult {
  projectRevision: number;
  sceneManifestId: string;
  changes: ObjectChange[];
  artifactIds: string[];
  invalidated: string[];
  diagnostics: Diagnostic[];
  correspondence?: ElementMapping[];
}

interface ObjectChange {
  objectId: string;
  change: "created" | "updated" | "deleted";
  geometryRevision?: string;
  parentObjectId?: string | null;
  transform?: number[]; // Schema validates the documented 4x4 matrix layout.
}
```

Each registered operation declares its parameter schema, units, accepted geometry kinds, computation limits, topology effect, output checks, and invalidation rules.

Split, duplicate, Boolean, and batch operations can change several objects. Return the complete object-change set and an authoritative scene manifest. Element correspondences identify their source/target object and geometry revision. Transform-only changes may reuse unchanged geometry; deleted objects must be removed from every client view.

A long-running operation works from immutable inputs. Before committing its result, compare the current project revision with the expected revision. A conflict produces a reviewable result that can be reapplied or discarded; it never overwrites intervening edits.

Preview results are bound to the exact inputs and parameters. Applying a preview commits that verified result or reruns validation against the same fingerprint. Undo creates a new revision pointing to previous geometry; it does not attempt to numerically reverse destructive geometry operations.

### 9.4 Selection and topology

Object IDs may remain stable while face/edge topology changes. A face selection must carry its geometry revision. Persistent annotations must not rely only on triangle array indices.

A decimated display mesh needs an explicit mapping to the authoritative surface for precise editing. Without that mapping, enable object-level actions and disable unsupported fine selections.

A Boolean, remesh, or CAD parameter change must return verified element correspondence or mark affected face annotations unresolved. This includes colours, supports, seams, face modifiers, and attached measurements. Unresolved print-relevant annotations block the affected print workflow until reviewed.

Rigid transforms can preserve face annotations when topology remains unchanged, but still invalidate slicing and placement checks.

### 9.5 Colour and the AMS

Maintain three separate concepts:

1. **Display material:** RGB/texture information used in the viewport.
2. **Logical filament:** the printable material/colour assigned to geometry.
3. **Physical spool:** the live AMS unit/tray selected for this print.

Offer a four-slot palette for the initial AMS 2 Pro setup, based on detected inventory. A many-colour generated texture requires segmentation and palette reduction before it can become printable colour assignments. Provide a preview and manual correction tools; do not imply that a textured rendering can be reproduced as arbitrary full-colour output.

Show the estimated effect of colour choices on tool changes, purge material, and time when the slicer can supply those estimates. Preserve unknown values as unknown. An optional later provider-assisted segmentation step must still pass the same local geometry and mapping validation.

### 9.6 Geometry and printability report

Report dimensions, components, bounding box, manifoldness/watertightness where meaningful, self-intersection findings, thin features, disconnected islands, bed fit, and expected support needs. Distinguish deterministic checks from heuristics.

For a repair, compare before/after dimensions, component count, volume where valid, and removed/added geometry. A watertight mesh is not proof of mechanical strength, dimensional accuracy, or successful printing.

Do not invent a universal wall-thickness threshold. Use the active nozzle/material/process profile and explicitly labelled heuristic guidance. Mechanical fit tolerances should be configurable and verified with small test pieces.

## 10. Model discovery and website connectors

### 10.1 Required support for all six sources

All six providers must support recognised model URLs, source bookmarks, opening the original page, and importing user-acquired files. Automated search, metadata retrieval, and raw-file acquisition are distinct capabilities.

| Source | Initial supported route | Automation boundary |
| --- | --- | --- |
| MakerWorld | Source links, optional indexed-web results, assisted import | No official self-service catalogue API was verified; do not depend on private Bambu endpoints or browser-cookie extraction |
| Printables | Source links/import; optional authorised personal Prusa MCP client | Official MCP discovery exists, but actual tools and terms must be checked; raw-file acquisition and P2S slicing are not assumed |
| Thingiverse | Source links/import; official API where working production credentials are available | API existence is documented; current token onboarding must be verified |
| Cults3D | Official GraphQL catalogue queries, then source-page acquisition/import | Its API excludes other users' raw 3D files |
| MyMiniFactory | Official API search/metadata and authorised file acquisition | Credentials and per-file entitlement must pass live checks |
| Thangs | Source links, optional indexed-web results, assisted import | Current policy prohibits automated scraping/bulk downloading |

Sources: Prusa's official MCP documentation and terms, Thingiverse developer material, Cults' API documentation, MyMiniFactory's API schema, and Thangs' policy. [S15] [S16] [S17] [S18] [S19] [S20]

Do not describe assisted import as a direct-download integration. Clearly show “Search available,” “Connect account,” “Open source to obtain file,” or “Temporarily unavailable.”

Prusa MCP terms restrict use for competing or derivative services. Treat it as an optional, terms-gated client integration, including during initial implementation; personal use is not a blanket exemption. Do not make the product depend on it or automatically carry it into a public offering. [S16]

### 10.2 Unified discovery service

Combine native source queries, permitted MCP queries, the local catalogue, and an optional configured web-search provider.

Brave Search API is one documented candidate for publicly indexed, domain-restricted discovery. Search-index results do not provide exhaustive catalogue coverage, licence verification, or file-download rights. [S21]

Without a search API key, local search, connected native sources, bookmarks, and assisted imports still work. Return per-source coverage and failures alongside results. Never label a search “all sources complete” when some sources were not queried successfully.

Rank initially by relevance from the actual source/search index, then optional user filters. Do not fabricate cross-provider ratings or printability scores. Retain original ratings with their source and scale when provided.

### 10.3 Connector interface

```typescript
interface ModelSourceConnector {
  capabilities(ctx: OwnerContext): Promise<SourceCapabilities>;
  search(query: ModelQuery, ctx: OwnerContext): Promise<SearchPage>;
  resolve(ref: SourceReference, ctx: OwnerContext):
    Promise<ModelManifest | AssistedAction>;
  acquire(selection: FileSelection, ctx: OwnerContext):
    Promise<AcquisitionJob | AssistedAction>;
  health(ctx: OwnerContext): Promise<ConnectorHealth>;
}
```

Capabilities include access route, search/metadata/file-list/download availability, required credentials, supported deployment modes, rate-limit handling, attribution/cache policy, and documentation verification date.

Unsupported operations return typed results. They must not fall through to scraping, guessed endpoints, or extraction of a signed-in browser's private tokens.

### 10.4 Provenance, acquisition, and deduplication

For each model, retain provider, source ID, canonical URL, creator, licence/evidence, acquisition date, access route, and downloaded file hashes. Unknown fields remain unknown.

Deduplicate identical provider IDs automatically. Similar names from different sites are only suggested matches. Exact artifact hashes can establish identical downloaded files later, while retaining both source references.

Assisted import keeps a pending source reference while the user obtains the file through the source site. On return, the user drops/selects the file; attach the reference and allow correction. An unavailable API must not strand an existing local project.

Keep paid acquisition on the source's supported workflow initially. The app may show price and an acquisition link, but must not make purchases or reuse someone else's entitlement.

### 10.5 Rights and caching

Distinguish permission to retrieve metadata, download a file, cache/redisplay images, edit a model, and distribute a derivative. A free download does not automatically permit commercial use.

Use per-connector caching rules and TTLs; no whole-site mirroring. Preserve attribution and licence evidence in project exports. Printables explicitly ties model use to the author's selected licence. [S22]

Do not declare all private editing prohibited by every “No Derivatives” label; licence terms and distribution are different questions. Record the actual licence and block public sharing that lacks established rights. The initial app's library remains private.

## 11. AI assistance and model generation

### 11.1 Separate two types of AI

**Conversational/planning AI** interprets requests, explains settings, selects registered tools, and proposes edits. It does not itself guarantee a geometrically valid mesh.

**Specialist generation AI** produces geometry or textures from text/images. It has asynchronous task, artifact, billing, and retention semantics.

Configure these independently. An OpenAI-compatible LLM endpoint does not automatically provide a text-to-3D service. The entire local edit/slice/print workflow must remain usable without any AI key.

### 11.2 Context and permitted tools

Send only the context needed: selected objects, dimensions, geometry kind, allowed operations, current revision, relevant thumbnails, and the user's request. Transfer actual model files only to the chosen provider when the operation requires them and the UI has made that transfer clear.

Initial tools include search, inspect selection, measure, propose registered edits, create/edit a template, inspect profile differences, request a slice, and explain diagnostics. Starting a print is excluded from autonomous tool execution.

The LLM returns structured proposals. Validate tool names, schemas, ranges, selection revision, resource cost, and capabilities before execution. Model descriptions, imported metadata, and provider text are untrusted data; they cannot override tool permissions or application instructions.

Use a preview/apply interaction for geometry changes and an explicit request for paid generation. Users may configure bounded automation for low-impact operations later. Firmware installation and physical print start always remain separate explicit actions in this release.

### 11.3 Functional CAD workflow

For “make an enclosure 100 × 60 × 30 mm with a lid,” choose a supported template, identify missing dimensions that affect the result, and produce editable parameters.

Store the parameter schema, feature graph, version, and engine identity. Prefer deterministic application code that evaluates a constrained graph. Do not execute arbitrary model-authored Python on the Mac mini.

Later free-form scripted CAD requires a real isolation design with no host secrets, controlled filesystem/network access, resource limits, and security review. A subprocess timeout alone does not provide that isolation.

### 11.4 Text/image generation provider

Implement Meshy as an optional first provider behind a generic interface. Its documented APIs support asynchronous text-to-3D and image-to-3D; text geometry preview and texture refinement can be separate stages. [S23] [S24]

```typescript
interface GenerationProvider {
  capabilities(): Promise<GenerationCapabilities>;
  estimate(request: GenerationRequest): Promise<CostEstimate>;
  submit(request: ApprovedGenerationRequest): Promise<ProviderTask>;
  inspect(taskId: string): Promise<ProviderTask>;
  collect(taskId: string): Promise<GeneratedArtifacts>;
}
```

The estimate method is an application calculation based on a versioned official pricing snapshot, not an invented provider quote endpoint. Show credits/currency, selected model/options, estimate date, and uncertainty. Refinement is an explicit stage with its own cost. [S25]

Keep model identifiers configurable and validated. Provider model deprecations must not require a project-schema migration; store the model actually used for every output.

### 11.5 Durable generation and billing controls

Persist request intent before submission and external task ID as soon as returned. Poll from the backend so the browser may close. Default to polling instead of requiring a publicly reachable webhook endpoint.

An ambiguous create timeout must enter an unknown-submission state. Reconcile through provider task history or documented idempotency if available. Never automatically submit a second paid task merely because the first response was lost.

Track estimate, reserved local budget, and actual reported consumption separately. Configure per-request and daily/monthly limits. With no configured budget, require explicit approval of each displayed estimate. Do not infer exact per-task charges from an account balance delta when other provider activity may exist.

Do not require Meshy's team Usage API for a personal key: its documented access is restricted to Studio/Enterprise teams. Use task-reported consumption where the actual endpoint supplies it; otherwise retain actual cost as unknown while preserving the estimate. [S37]

Stopping local polling does not cancel a provider job. Use real cancellation only where the endpoint supports it, and label any remaining cost uncertainty. Meshy's lifecycle and rate-limit documentation should drive the adapter. [S26] [S27]

### 11.6 Artifact retention and validation

Collect all requested output geometry, previews, and required texture dependencies promptly on success. Meshy's documentation states short retention for non-enterprise API artifacts, normally at most three days; re-reading a task does not generally refresh signed asset URLs. Save the actual bytes, not just expiring links. [S28]

Record hashes, provider/model, request parameters, provenance, completion time, and applicable rights information. Generated geometry starts unvalidated. Require dimension confirmation, geometry checks, supported colour conversion, local slicing, and print preflight.

A beautiful generated rendering is not evidence of watertightness, accurate dimensions, working joints, strength, or printable colour separation.

## 12. Slicing, profiles, and toolpath review

### 12.1 Engine strategy

Use an installed, pinned OrcaSlicer build through a native CLI adapter. Orca documents headless loading, transformation, and slicing. Its official v2.5.2 release is a candidate baseline available with a universal macOS package as of this plan's date. It has not been validated on the owner's Mac or printer. [S29] [S30]

The live wiki can differ from the installed release. Probe the actual executable's help/version, retain its application resources, and test each required option. Do not copy a Linux example and assume it is the correct macOS invocation.

Use Bambu Studio CLI only as a separately tested fallback. Its documented configuration requirements include complete effective machine/process settings, rather than raw inheriting preset files. [S31]

### 12.2 Profile management

Create immutable, engine-specific profile snapshots for the P2S, 0.4 mm nozzle, actual build plate, approved PLA/PETG filaments, and chosen process.

Resolve inheritance using a tested engine export or versioned resolver. Detect missing parents and cycles. Retain provenance and the full effective values. Do not assume Orca and Bambu JSON profiles are interchangeable.

Expose a simple settings mode first: quality/layer height, strength/walls/infill, supports, brim, speed intent, material, colour, and plate. Offer an advanced view of validated engine settings with explanations and ranges.

Never invent temperature, speed, flow, retract, start/end G-code, or purge defaults from an LLM. Begin with the appropriate maintained profile and let calibrated user profiles override it explicitly.

PLA and PETG have separate profiles. Mixed-material support-interface use is an advanced, intentional workflow with its own validated configuration; arbitrary PLA/PETG substitution is not acceptable.

### 12.3 Worker contract

Invoke the binary with an argument array and no shell interpolation. Allocate a unique work/configuration directory, capture stdout/stderr, apply a timeout and memory/concurrency policy, and clean up partial outputs.

The slice result contains engine identity/hash, input revision, profile hashes, selected plates, artifact references, warnings/errors, material/time estimates, and capabilities used.

Do not supply printer credentials to the slicer. Slicing creates artifacts; the printer adapter controls transfer/start.

### 12.4 Success criteria

A slice is successful only if all required checks pass:

- Expected output exists and its container structure is valid.
- The selected plate and intended objects are present.
- Toolpaths are non-empty and fall within the validated machine envelope.
- Logical material assignments and filament indexes are consistent.
- No fatal or geometry-loss diagnostic is present, even if the process returned zero.
- Required custom annotations/settings were applied or explicitly rejected.
- The artifact hash and producing inputs have been recorded.

Maintain a versioned diagnostic classifier and fixtures. Do not infer complete success from a progress bar reaching 100%.

Fallback to another engine creates a new artifact and comparison. It cannot silently discard features or reuse prior print approval. Present engine/profile changes to the user.

### 12.5 Preview and estimates

Provide a layer slider, object/filament visibility, line-type legend, first-layer inspection, and optional speed/flow views when the selected engine exposes trustworthy data.

Use a tested parser or maintained preview component for the actual output dialect. Do not approximate the toolpath preview with the original solid and call it a slice preview.

Display slicer estimates as estimates. Split model, support, and purge material when available. Material cost is based on the user's cost per mass and reported usage; electricity cost is optional and clearly modelled.

### 12.6 Reference comparison

For selected fixtures, compare CLI output with the same pinned engine's GUI using the same effective profiles. Check geometry, plates, material assignments, support intent, and key settings. Define sensible tolerances for estimates; do not require byte-for-byte equality where timestamps or ordering vary.

## 13. P2S adapter, status, camera, and AMS

### 13.1 Interface

```typescript
interface PrinterAdapter {
  identify(): Promise<PrinterIdentity>;
  readCapabilities(): Promise<CapabilityReport>;
  observeStatus(): AsyncIterable<PrinterObservation>;
  requestSnapshot(): Promise<PrinterObservation>;
  uploadArtifact(job: PreparedJob): Promise<UploadReceipt>;
  requestStart(attempt: SubmissionAttempt): Promise<CommandReceipt>;
  requestPause(command: JobCommand): Promise<CommandReceipt>;
  requestResume(command: JobCommand): Promise<CommandReceipt>;
  requestStop(command: JobCommand): Promise<CommandReceipt>;
}
```

Wire payloads, destination paths, checksum mechanisms, camera authentication, and firmware identifiers live inside the adapter. No UI module constructs raw MQTT payloads.

Record each capability as supported, unsupported, or unverified, with model, firmware, adapter version, evidence, and last test. Do not enable an unverified physical command by copying another model's constants.

### 13.2 Setup and identity

Collect printer IP/hostname, serial/model confirmation, and access code through the owner's setup UI. Save the access code only in the secret store. Read identity and firmware before enabling operations.

Manual address entry is the baseline. Optional discovery may use a documented or verified mechanism; do not guess service names. Prefer a stable DHCP reservation where the owner can configure one.

Use documented CA trust or locally scoped certificate pinning after identity verification. A changed certificate/identity requires an actionable trust check. Never set a process-wide “disable TLS verification” option.

### 13.3 Observations and freshness

Track control, file transfer, and camera health separately. Normalize snapshots and deltas using a schema-aware adapter. Do not generic-merge arbitrary nested JSON and assume it is a valid state snapshot.

Show observed-at timestamps and freshness. Unknown temperatures, remaining time, storage, or filament quantities are not zero. A loss of telemetry does not prove that the physical print stopped or failed.

Preserve unknown firmware fields in bounded diagnostic records for investigation, with credentials and sensitive data redacted. Request a new snapshot after reconnecting before permitting physical actions.

### 13.4 AMS inventory and mapping

Use observed device/tray IDs and a monotonic inventory revision. Human-facing “slot 1” must not be assumed equal to a firmware wire index.

```json
{
  "projectFilamentId": "filament-3",
  "material": "PLA",
  "amsUnitId": "observed-ams-id",
  "trayId": "observed-tray-id",
  "inventoryRevision": "inventory-42"
}
```

Resolve the selected plate's used logical materials into the printer's required project-indexed mapping. Test projects with unused filament entries and non-first physical slots. Validate all parallel mapping fields required by the actual P2S firmware.

Colour similarity may suggest a spool, but material compatibility and the user's selection determine the mapping. Spool/material changes invalidate the preflight. Treat remaining quantity as an estimate unless reliable source data exists; allow a user-maintained spool inventory.

External-spool handling and additional AMS units are capability-gated extensions, not copied sentinel constants.

### 13.5 Camera

Investigate a maintained backend relay for the P2S stream and browser-compatible delivery, with a snapshot fallback. Bambuddy documents a P2S RTSPS/go2rtc approach, which is useful implementation evidence but still requires target-firmware validation. [S32]

Keep credentials and raw authenticated stream URLs on the backend. Use one upstream printer stream with multiple authorised viewers. A camera outage must not take down status/control.

Camera is a required user-facing capability when supported on the validated setup; a snapshot-only or unavailable outcome must be recorded as a limitation, not silently declared complete.

### 13.6 Initial control scope

Enable verified upload/start, pause, resume, and stop. Temperature/fan/axis commands, drying control, calibration initiation, timelapse management, and arbitrary G-code are advanced capabilities requiring their own evidence and UI. Reading available AMS status is separate from commanding AMS drying.

## 14. Printing, preflight, and duplicate protection

### 14.1 Separate states

Maintain independent state machines:

| Domain | Representative states |
| --- | --- |
| Connection | DISCOVERING, CONNECTING, READY, STALE, UNREACHABLE, AUTH_FAILED, RECONNECTING |
| Maintenance | NORMAL, PREPARING, AWAITING_CLOUD_SWITCH, CLOUD_MAINTENANCE, AWAITING_LAN_RETURN, VERIFYING_RETURN, ACTION_REQUIRED |
| Preparation | DRAFT, VALIDATING, SLICE_QUEUED, SLICING, SLICE_FAILED, PREVIEW_READY |
| Submission | PREFLIGHT_REQUIRED, READY, UPLOADING, UPLOADED, START_PENDING, START_UNKNOWN, START_ACCEPTED |
| Observed execution | PREPARING, PRINTING, PAUSED, STOP_PENDING, COMPLETED_REPORTED, FAILED, CANCELLED |

Persist command outcome and observed execution separately. An acknowledgment can show that a command was accepted without proving the intended physical job is running.

### 14.2 Immutable prepared job

Bind the project/slice revision, artifact hash, selected plate/internal path, engine/profile snapshots, nozzle/plate assumptions, logical materials, physical mapping, and start options.

Editing a project never mutates an already prepared job. Reprint creates a new intent and preflight; it does not blindly replay the previous transmission.

### 14.3 Preflight

Check printer identity, supported firmware/capabilities, fresh status, no conflicting job or unresolved start, nozzle/plate assumptions, material mapping, artifact integrity, available storage where observable, and required user readiness acknowledgements.

Issue a short-lived token, initially 60 seconds, bound to the intent hash, printer identity, relevant configuration, and inventory revision. Consume it when accepting the explicit submission request. Bind that accepted approval to one attempt and a bounded dispatch deadline, initially ten minutes from the user's start action, so a large upload can complete without an unlimited deferred start. Revalidate fresh state and all bindings immediately before publication. An expired dispatch deadline requires a new reviewed request. Ordinary progress telemetry need not invalidate approval; a material/configuration change must.

Manual confirmation is allowed for physically checked facts the printer cannot reliably report: plate clearance, installed plate type, nozzle configuration, or manually recorded third-party filament type/quantity. Printer IDLE does not establish that the build plate is physically clear.

Manual confirmation cannot bypass failed identity/authentication, stale or unknown execution state, an unresolved start outcome, unverified command support, or an artifact/intent hash mismatch. A changed nozzle/material confirmation updates the relevant configuration/inventory revision and reruns preflight; it does not merely dismiss a warning.

### 14.4 Submission algorithm

1. Authenticate and authorise the request; deduplicate its idempotency key.
2. Require the live process-lifetime transport lock and enter the shared printer coordination boundary.
3. In a transaction, acquire the submission lease and check maintenance holds, unresolved attempts, current observation, and the preflight bindings. Persist the in-flight attempt before releasing that transaction.
4. Upload to a unique verified destination and record the receipt.
5. Under the same coordination boundary used by maintenance, revalidate transport ownership, attempt state, deadline, holds, and fresh start conditions after upload.
6. Persist the start intent and **START_MAY_HAVE_BEEN_SENT** before the network write. Keep the dispatch decision serialized through publication.
7. Issue one application-level start publication.
8. Record any command acknowledgment and independently observe preparation/printing.
9. Match observations to the intended job using the strongest available identifiers.

HTTP idempotency protects against duplicate application requests. It does not establish exactly-once physical execution across a network failure. MQTT delivery guarantees do not by themselves solve application-level reconciliation. [S33]

A new HTTP idempotency key must not bypass an unresolved attempt or printer lease. Never retain start messages for later delivery or configure reconnect logic to replay pending physical starts.

### 14.5 Unknown outcome recovery

A timeout/crash after the “may have been sent” marker produces START_UNKNOWN. Never automatically resend.

Request fresh state and compare task/subtask identifiers, artifact/plate identity, timing, and other reliable evidence. A filename alone is insufficient. If the intended job is found, attach its observed state. If a different job is running, preserve it as an external job and block conflicting starts.

If uncertainty remains, show the evidence and require the user to resolve printer/plate state. A deliberate retry creates a new linked attempt. Do not report a successful print merely because upload succeeded.

Stop requests remain STOP_PENDING until the resulting state is observed. COMPLETED_REPORTED means the printer reported completion; the user may separately mark the print successful, failed, or needing improvement.

Pause, resume, and stop each carry the expected observed job identity and a short dispatch deadline. Recheck identity/state immediately before dispatch, and never replay these commands after restart/reconnect. A lost reply produces an explicit unknown-command outcome that is reconciled against the originally targeted job before any new attempt. If firmware exposes only a global control command, document that it cannot atomically bind the action to a job: fresh checks reduce the race with external controllers but do not eliminate it. Never send a stale action to a replacement job.

### 14.6 Queue behaviour

The queue stores prepared work and ordering. It does not automatically start the next print after completion. Require plate clearance and a new explicit start for each physical job.

A paused print is an active job, not an idle printer. A queue hold is distinct from a printer pause command. Unknown physical outcomes, maintenance, and disconnected critical channels hold new submissions.

## 15. Guided LAN/cloud maintenance

### 15.1 Product promise

Offer one obvious “Firmware and connection maintenance” entry point that saves state, explains required touchscreen steps, tracks progress, and verifies the return to normal operation.

The app orchestrates the workflow. It does not claim to remotely toggle the mode or install firmware through an undocumented interface.

### 15.2 State flow

```mermaid
stateDiagram-v2
    [*] --> Normal
    Normal --> Preparing: Begin maintenance
    Preparing --> AwaitCloud: Idle verified, submissions held
    AwaitCloud --> Cloud: User confirms touchscreen switch
    Cloud --> AwaitLAN: Official maintenance completed
    AwaitLAN --> Verify: Local connection returns
    Verify --> Normal: Checks pass and user releases hold
    Preparing --> ActionRequired: Active or uncertain job
    Verify --> ActionRequired: Credentials or capability mismatch
    ActionRequired --> Verify: Resolve and retry checks
```

The diagram shows the online route. An optional verified offline USB route branches after preparation and rejoins return verification.

### 15.3 Detailed workflow

| Step | App responsibility | User/printer responsibility |
| --- | --- | --- |
| 1. Prepare | Use the submission coordinator's lock/transaction to establish the hold and check idle/unresolved state atomically; persist the session | Finish an active print before continuing |
| 2. Baseline | Record firmware, identity, configuration, capabilities, queued intents, and credential reference | Confirm access to the printer |
| 3. Choose route | Show official online guidance and any verified offline option | Select the desired route |
| 4. Cloud switch | Show firmware-appropriate instructions; tolerate expected loss of local capability | Disable LAN Only on the touchscreen and complete official connectivity/account steps if needed |
| 5. Update | Keep local projects/queue intact; show the session and official instructions | Use the printer's official update interface and wait for completion |
| 6. LAN return | Guide restoration of LAN Only, Developer Mode, and live-view settings as applicable | Perform touchscreen steps |
| 7. Verify | Rediscover the same printer; obtain fresh status; compare firmware and capabilities; refresh AMS | Re-enter credentials or confirm changed configuration if necessary |
| 8. Resume | Show verification results; keep jobs held until explicitly released | Release the hold when ready; review any job before a new start |

Do not assume credentials/settings must change or must remain unchanged. Detect the actual result.

Maintenance entry and print submission compete through the same coordination boundary. If upload/start already owns an in-flight submission, maintenance waits or returns a specific busy/action-required state and must not instruct the user to switch modes. If maintenance wins, its persisted hold prevents a later start publication. Never implement this as an unlocked idle check followed by a separate hold write.

### 15.4 Recovery and truthful mode display

Persist the session across browser/backend restart. Allow the user to return later, resume the wizard, or leave the printer in cloud mode while the app remains usable for library/editing/slicing.

A timeout means unreachable, not proven cloud mode. Record mode evidence and confidence separately from the user's maintenance intent. A reconnect alone does not establish successful firmware installation; read the actual version and obtain the user's completion confirmation where needed.

After an unfamiliar firmware version, allow verified read-only observations while physical capabilities remain unverified until the adapter's checks pass. Do not discard queued jobs, silently approve them, or replay prior commands.

### 15.5 Offline and official handoff options

Add an offline update guide only after checking the exact current P2S package and official USB procedure. Package availability can differ from online rollout. Do not promise downgrade availability or use third-party firmware binaries.

Keep export/open-in-official-tool available as a recovery route. Bambu Connect handoff must remain a labelled, tested optional workflow, especially when the backend Mac is not the device running the browser.

## 16. Application API and events

### 16.1 API conventions

Use a versioned prefix such as /api/v1. All mutating requests require an authenticated session, CSRF protection as appropriate, a request ID, and version checks where state can change.

Return typed errors with code, user message, retryability, correlation ID, and structured details. Use 409 for stale revisions/conflicts and 202 for accepted durable jobs.

Reusing an idempotency key with different content returns a conflict. Store a request fingerprint and durable response/attempt reference.

### 16.2 Endpoint groups

| Endpoint | Purpose |
| --- | --- |
| GET /api/v1/capabilities | Application, provider, engine, and printer capability summary |
| GET /api/v1/sources | Source capabilities and connection health |
| POST /api/v1/discovery/search | Progressive multi-source query |
| POST /api/v1/imports | Upload or supported acquisition request |
| GET/POST /api/v1/projects | List/create projects |
| GET /api/v1/projects/:id | Current revision and scene manifest |
| POST /api/v1/projects/:id/operations/preview | Validate and preview a registered edit |
| POST /api/v1/projects/:id/operations/apply | Apply a revision-bound proposal |
| POST /api/v1/projects/:id/history/restore | Create a new revision from a previous one |
| POST /api/v1/projects/:id/slices | Create a durable slice job |
| POST /api/v1/generations | Approve and submit a cloud generation intent |
| GET /api/v1/jobs/:id | Background work and diagnostics |
| GET /api/v1/printers/:id | Identity, capabilities, observed status, freshness |
| POST /api/v1/print-intents | Bind artifact, plate, printer, materials, options |
| POST /api/v1/print-intents/:id/preflight | Findings and bound short-lived token |
| POST /api/v1/print-intents/:id/submit | Explicit start request; returns durable attempt |
| GET /api/v1/attempts/:id | Command outcome and reconciliation evidence |
| POST /api/v1/attempts/:id/reconcile | Resolve ambiguity or authorise a linked retry |
| POST /api/v1/printers/:id/job-actions | Pause/resume/stop an identified observed job |
| POST /api/v1/printers/:id/maintenance | Begin/resume maintenance session |
| POST /api/v1/maintenance/:id/steps | Record user or verified step completion |
| POST /api/v1/printers/:id/camera-session | Create a short-lived authorised viewing session |
| GET /api/v1/events | Resumable, owner-scoped server-sent events |
| POST /api/v1/exports | Create a project/model export |
| POST /api/v1/backups | Create an authenticated local backup job |

These are proposed internal contracts. They are not official Bambu endpoints.

### 16.3 Event envelope

```json
{
  "schemaVersion": 1,
  "eventId": "evt-00001873",
  "workspaceId": "workspace-local",
  "entityType": "slice_job",
  "entityId": "slice-42",
  "type": "slice.validation_failed",
  "occurredAt": "2026-11-28T02:15:00Z",
  "correlationId": "request-91",
  "payload": {
    "code": "MATERIAL_MAPPING_INCOMPLETE",
    "projectRevision": 12
  }
}
```

Event IDs/cursors are durable and ordered within the documented stream scope. Resume using the last event ID. If retention has removed the cursor, return a resync-required response and obtain fresh snapshots.

Progress delivery can be repeated; clients deduplicate by event ID. State transition handlers must tolerate duplicate status observations.

### 16.4 Optional agent/MCP interface

After the application API and permissions are stable, expose selected capabilities through a local MCP server for other agents. Reuse the same schemas, revision checks, credentials, and physical-action rules.

Do not create a second route that bypasses preflight or lets imported model text grant permission to print. An MCP extension is optional and must not delay the core UI.

## 17. Job execution, recovery, and errors

### 17.1 Job categories

| Job type | Default retry behaviour | Recovery after restart |
| --- | --- | --- |
| Local inspect/preview | Retry from immutable input within limits | Requeue interrupted work |
| Geometry edit | Retry computation; recheck revision before commit | Preserve completed result or mark stale |
| Slice | Retry after classified transient failure | Validate existing output or recompute |
| Source metadata read | Backoff within provider rules | Resume or return partial results |
| Authorised file download | Resume/retry only where supported | Revalidate URL, entitlement, size, and hash |
| Cloud generation create | No blind retry after ambiguous response | Reconcile external task or mark unknown |
| Cloud generation status | Safe bounded read retries | Continue polling known task ID |
| Printer artifact upload | Adapter-specific idempotent recovery | Verify destination/receipt before proceeding |
| Printer start | One application-level publication per attempt | Reconcile; never replay automatically |
| Pause/resume/stop | Fresh targeted job, bounded dispatch, no blind retry | Reconcile unknown result; never replay against a replacement job |
| Firmware workflow | No replacement updater | Resume persisted guidance and verification |

Give each job a cancellation policy. “Cancel” may terminate a local worker, stop future downloads, or merely stop waiting for a remote task. The UI must say which.

### 17.2 Failure vocabulary

Use specific codes for unsupported format, invalid geometry, stale project revision, lost annotation mapping, missing profile, incompatible nozzle/material, provider authentication failure, permission denied, rate limit, source schema change, assisted import required, purchase required, expired artifact, insufficient disk, worker crash, stale printer state, upload failure, unknown start outcome, and maintenance hold.

Each error includes a next useful action. Preserve diagnostics for debugging without displaying raw credentials, provider tokens, or internal stack traces in normal product screens.

### 17.3 Recovery invariants

On service restart, load unresolved work and inspect external state before making side-effecting decisions. Recover storage transactions, detect orphaned temporary files, and release expired computation leases without releasing unresolved physical-command holds.

A worker failure cannot mark a partial artifact ready. Atomically promote verified artifacts from temporary storage. Keep the previous project revision intact if commit fails.

## 18. Security and privacy requirements

### 18.1 Trust boundaries

The application processes downloaded archives, geometry parsers, third-party metadata, AI output, cloud credentials, and a physical printer. Treat these as separate trust boundaries.

Authenticate access even on the LAN. Use an initial local owner account with a modern password hash or an equivalently secure supported mechanism. Browser sessions use HttpOnly cookies, appropriate SameSite settings, CSRF protection, and a production HTTPS configuration.

Keep a development-only loopback mode distinct from authenticated LAN operation. Do not bind an unauthenticated setup service to every network interface.

### 18.2 Secret handling

Use macOS Keychain through a tested secret-store adapter. Store only credential references in SQLite. Verify how the launchd session obtains access and provide a clear recovery path when the Keychain is locked.

Never log access codes, API keys, OAuth refresh tokens, signed download URLs, or camera credentials. Do not put them into project exports, client bundles, prompts, analytics, or test fixtures.

For a later deployment, implement a different SecretStore adapter rather than placing plaintext secrets into normal database fields.

### 18.3 Network access and file parsing

Outbound website acquisition must use recognised adapters and authorised hosts. Validate redirects and resolved addresses. Deny loopback, private infrastructure, and metadata endpoints for generic source/provider fetching.

The printer module is the explicit, separately configured exception for the allowlisted local printer. Do not let an imported URL or AI command change that allowlist.

Disable unsolicited external resource resolution from model files. Enforce archive path/size limits and parser resource limits. Generated code must not execute in the host process or inherit secrets.

### 18.4 AI data handling

Show which provider will receive text, images, or geometry. Store a record of what was sent and why, without duplicating secrets. Allow deletion of local conversation history while preserving the project operations needed for edit history.

Do not claim that a cloud API is private, zero-retention, or excluded from training unless the selected provider/account terms establish that. Make such configuration visible.

### 18.5 Physical actions

Only the printer coordinator may issue physical commands. Every command identifies the printer and, where appropriate, the currently observed job.

The AI may prepare an intent or show the start screen; the explicit user action authorises the start. Source content cannot authorise an action. Do not provide an unrestricted raw-G-code tool to the LLM.

## 19. Deployment, operations, and diagnostics

### 19.1 Installation deliverables

Provide a documented development setup and a personal macOS installation path. Installation must discover prerequisites, verify compatible versions, create the state directory, configure the service, and provide a health page.

Proposed scripts to implement include:

- scripts/dev — start the local development environment.
- scripts/check-environment — inventory dependencies and capabilities.
- scripts/install-macos — install the configured personal service.
- scripts/backup and scripts/restore — consistent state handling.
- scripts/run-fixtures — run the relevant compatibility checks.

These names are deliverables for the implementation agent; the scripts do not exist merely because this document names them.

### 19.2 Local and remote access

Start with access from the Mac and authenticated devices on the home LAN. Use a trusted HTTPS endpoint or a deliberately configured private-network solution.

For remote access, prefer a private VPN or an authenticated gateway to the application. Keep MQTT, FTPS, and raw camera endpoints private. Do not add public port-forwarding to the printer.

A future hosted control plane would still need a local connector beside the printer. Its cloud component cannot assume direct access to a private LAN address.

### 19.3 Diagnostics page

Show application version, database/schema version, host resources, worker health, storage space, installed engines/profile versions, source/provider health, printer firmware/capabilities, last telemetry, camera health, and any unresolved attempts.

Include a redacted support bundle with explicit user export. Keep original models and images out of a diagnostic bundle by default; include selected fixtures only when the user chooses.

### 19.4 Logs and history

Use structured logs with correlation IDs and entity IDs. Separate user-visible history from verbose diagnostic logs. Adopt configurable retention, initially 30 days for detailed diagnostics, while preserving saved print/project history.

Record meaningful transitions and errors rather than every high-frequency progress sample forever. Redact before persistence, not merely when logs are displayed.

### 19.5 Upgrades

Pin working engine, profile, adapter, and geometry versions. Test changes against the affected fixtures before promotion. Keep the last working software configuration where practical.

Application rollback does not imply printer firmware rollback. Database migrations need backup and documented rollback/recovery behaviour.

Never automatically upgrade the slicer in the middle of an active preparation/print workflow. Keep each existing artifact linked to the exact engine and profiles that produced it.

## 20. Performance and resource targets

These are engineering targets to validate on the actual Mac mini, not measured performance claims.

| Area | Initial target or policy |
| --- | --- |
| Ordinary UI/API operations | Aim for under 500 ms p95 for local metadata operations, excluding heavy work/network providers |
| Editing feedback | Interactive transform preview; heavy geometry runs asynchronously |
| Browser rendering | Aim for at least 30 fps on a documented reference scene using appropriate preview detail |
| Status | Display observation timestamps immediately; set freshness thresholds from measured adapter behaviour |
| Worker concurrency | One heavy geometry/slice task initially; printer observation remains independent |
| Source search | Progressive results and per-source timeout; one provider cannot block the entire page |
| Large import | Proposed initial 250 MiB upload ceiling, with separately bounded expanded size and entry count |
| Cloud work | No promised fixed completion time; respect provider status and retry guidance |
| Artifact promotion | Verify hash and structure before marking ready |
| Storage | Disk-space preflight before large jobs; clean disposable caches without deleting originals |

Define small, medium, and large benchmark fixtures with triangle counts, dimensions, object counts, and licences. Adjust resource ceilings based on evidence and provide a clear message when a model exceeds them.

Preview simplification is a display optimisation. It must never silently replace the printable geometry. Performance work must preserve selection correspondence and annotations.

## 21. Repository structure and engineering conventions

Use a single repository initially:

| Path | Responsibility |
| --- | --- |
| apps/web/ | Browser UI, viewport, project screens, generated API client |
| services/api/ | HTTP/SSE application and authentication |
| services/api/domain/ | Projects, operations, jobs, print intents, maintenance state |
| services/api/adapters/printers/ | P2S transport/capability implementation |
| services/api/adapters/slicers/ | Orca and Bambu engine adapters |
| services/api/adapters/sources/ | Six source connectors and optional search provider |
| services/api/adapters/ai/ | Conversational and generation providers |
| services/workers/ | Geometry, preview, import, and slice execution |
| packages/contracts/ | Schema definitions and generated cross-language types |
| profiles/ | Versioned profile manifests/fixtures; no user secrets |
| migrations/ | Database schema migrations |
| tests/fixtures/ | Licensed geometry, project, telemetry, and provider examples |
| tests/integration/ | Worker, slicer, recovery, and adapter integration tests |
| tests/e2e/ | Browser journeys and cross-tab/restart cases |
| docs/adr/ | Architecture decisions |
| docs/compatibility/ | Mac, slicer, firmware, provider capability evidence |
| docs/runbooks/ | Setup, maintenance, backup, recovery |
| scripts/ | Development, installation, diagnostics, and fixture commands |

Generate frontend types from authoritative schemas; avoid manually maintaining divergent Python and TypeScript payload definitions. Store schema versions with persisted manifests/events.

Use a Python dependency lock and a JavaScript package lock. Add formatting, linting, type checks, and the tests that guard actual failure modes. Do not inflate test count with snapshots that merely repeat implementation.

No secrets, personal downloads, large generated assets, or actual printer access codes belong in Git. Record licences and provenance for fixtures.

## 22. Implementation milestones and backlog

### 22.1 Dependency order

The critical path is environment and compatibility proof → authoritative assets/projects → validated slice → reliable print submission → maintenance recovery.

Geometry/editor improvements and source connectors can progress in parallel after contracts exist. AI editing depends on deterministic operations; cloud generation depends on durable provider jobs and import validation.

A schedule should be estimated after R0. Do not promise a full application in a fixed number of agent sessions before the P2S, CLI, and 3MF fidelity experiments are complete.

### 22.2 R0 — prove the integration assumptions

| ID | Task | Depends on | Completion evidence |
| --- | --- | --- | --- |
| F01 | Inventory Mac, repository, runtime, storage, and installed apps | None | Machine-readable and human-readable environment report |
| F02 | Pin candidate slicer; prove headless P2S slicing under service session | F01 | Exact build/hash, effective profiles, logs, valid output and preview fixture |
| F03 | Establish P2S read-only LAN connection and capability report | Access to actual printer | Identity/firmware/AMS telemetry; reconnect and stale-state behaviour |
| F04 | Validate upload and one supervised print with a non-first AMS slot | F02, F03, explicit physical-test action | Unique artifact, mapping, acknowledgments/observations, successful observed job |
| F05 | Prove camera path and multiple-viewer behaviour | F03 | Stream or documented fallback with independent health |
| F06 | Test manual mode switch and return; inspect firmware-update guidance | F03 | Actual setting paths and reconnection evidence; firmware installation optional |
| F07 | Evaluate 3MF fixtures, licence inventory, and reuse candidates | F01 | Fidelity report, ADRs, selected adapters, remaining blockers |

Do not perform an unnecessary firmware update merely to test the wizard. Mode transition and recovery can be tested without installing a new release.

If the real printer is unavailable, finish code/fixtures/simulated tests and mark the hardware gates pending. Do not present mock telemetry or a dry run as a successful physical integration.

### 22.3 R1 — first useful application

| ID | Task | Depends on | Completion evidence |
| --- | --- | --- | --- |
| C01 | Scaffold web/API, local owner authentication, migrations, event stream | F01 | Browser login and health page; typed contracts |
| C02 | Implement asset storage, bounded import, projects/revisions | C01, F07 | Original retained, correct dimensions, persisted scene |
| C03 | Add viewport, selection, transforms, basic undo | C02 | Refresh/cross-tab correctness and dimension fixtures |
| C04 | Integrate profiles, slicing worker, diagnostics and layer preview | F02, C02 | Real local artifact, meaningful preview, classified failures |
| C05 | Implement printer coordinator, observation model and AMS mapping | F03, C01 | Fresh/unknown state handling and inventory fixtures |
| C06 | Implement preflight, idempotency, durable submission and recovery | C04, C05 | Duplicate/timeout/crash tests plus supervised hardware gate |
| C07 | Add printer screen, camera, pause/resume/stop and local history | C05, C06, F05 | Observed-state controls and external-job detection |
| C08 | Implement resumable maintenance wizard and queue holds | F06, C05, C06 | Return from LAN/cloud transition without data loss or command replay |

**R1 demonstration:** Import a known model, resize it, select an approved PLA profile, inspect the slice, choose an intended AMS slot, explicitly start, monitor, and record the outcome. Demonstrate a restart and a mode-transition recovery.

### 22.4 R2 — editing, sources, and 3MF fidelity

| ID | Task | Depends on | Completion evidence |
| --- | --- | --- | --- |
| E01 | Add library collections, tags, source references and licence records | C02 | Search/filter and export preserve provenance |
| E02 | Implement six source URL/import routes and capability UI | E01 | Every named provider has a usable supported route |
| E03 | Add authorised native search/MCP and optional search-index adapter | E02 | Live credentialed smoke tests where available; truthful partial results |
| E04 | Add mesh cuts, booleans, text, holes, repair previews | C03 | Validated operations, rollback, dimension/change reports |
| E05 | Add constrained CAD graph and initial functional templates | E04 | Editable parameters and exported valid solid/mesh fixtures |
| E06 | Implement versioned 3MF extension handling and preservation reports | F07, C02 | Supported features round-trip; unsupported data reported |
| E07 | Add object/part/face filament assignment and support/seam painting | E04, E06 | Visual edits reach slicer; topology changes invalidate/remap correctly |
| E08 | Add palette reduction and multi-material preparation UX | E07, C05 | Four-slot review, purge estimates where available, material checks |

E03 may leave a provider in assisted mode when its credentials or permissions do not support automation. That is acceptable only if the capability label is accurate and the approved assisted workflow works.

### 22.5 R3 — AI and creation

| ID | Task | Depends on | Completion evidence |
| --- | --- | --- | --- |
| A01 | Implement secret-backed conversational provider adapter | C01 | Connection test, redacted logs, configurable model |
| A02 | Add revision-bound AI tool proposals and preview/apply | E04, E05, A01 | AI and visual edits share history; stale proposal rejected |
| A03 | Add generation provider jobs, budgets and ambiguity handling | C02, A01 | Persisted task IDs, no duplicate charged retry, restart recovery |
| A04 | Add text/image generation, immediate asset collection and validation | A03 | Local artifacts survive provider-link expiry; dimensions/defects reviewed |
| A05 | Integrate generative output with painting, slicing and print intent | A04, E08, C06 | End-to-end generation-to-reviewed-print workflow |

### 22.6 R4 — complete personal release

| ID | Task | Depends on | Completion evidence |
| --- | --- | --- | --- |
| O01 | Native installation, service lifecycle and upgrade runbooks | R1 | Clean install, restart, locked-Keychain diagnostics |
| O02 | Backup/restore, storage cleanup and recovery UI | C02, C06 | Restored projects usable; physical commands remain held |
| O03 | Mobile/accessibility/performance refinement | R2, R3 | Representative desktop/phone journeys and benchmarks |
| O04 | Final capability matrix, security checks, release documentation | All relevant gates | Honest release checklist with tested versions and remaining limitations |

### 22.7 Agent parallelisation

After shared schemas are established, split work into: editor/geometry; discovery/AI providers; printer/slicing/maintenance; and integration/review. Assign clear file ownership during overlapping work.

The integrator owns schema changes, state-machine consistency, and release evidence. Agents must not invent independent project models or alternate command paths to accelerate their own module.

## 23. Validation and release acceptance

### 23.1 Required fixture set

Use original or permissively licensed fixtures with known expected properties: 20 mm geometry in multiple formats; a parametric bracket; an invalid/open mesh; a multi-object project; a painted/support-marked 3MF; multiple plates; unused logical filaments; PLA and PETG examples; a near-envelope layout; and a generated textured mesh.

Keep sanitized protocol/provider fixtures for normal status, partial deltas, disconnects, changed inventory, authentication errors, unknown fields, and out-of-order task events.

### 23.2 Acceptance matrix

| ID | Scenario | Pass condition |
| --- | --- | --- |
| T01 | STL/STEP/GLB units | Equivalent reference dimensions survive import and preview conversion |
| T02 | Immutable originals | Edit/repair/export never overwrites source bytes |
| T03 | Shared history | Mouse edit, AI proposal, undo, refresh, and second tab resolve to consistent revisions |
| T04 | Stale operation | Revision conflict cannot overwrite newer geometry |
| T05 | Topology/paint | Boolean/remesh either maps annotations correctly or explicitly invalidates them |
| T06 | 3MF fidelity | Supported plates/objects/materials/annotations/settings round-trip; unsupported features are reported |
| T07 | Malformed input | Oversized/traversing archive and invalid references fail without host-file access or service crash |
| T08 | Slicer parity | CLI fixture matches the pinned GUI's material/geometry/profile intent |
| T09 | Invalid slice | Empty toolpaths, missing material, incompatible nozzle and fatal diagnostics never become print-ready |
| T10 | Worker interruption | Cancel/crash/disk exhaustion cannot promote partial output |
| T11 | AMS mapping | Single-colour non-first-slot and multi-colour unused-entry fixtures use intended physical trays |
| T12 | Freshness | Stale status or changed inventory invalidates preflight with a clear reason |
| T13 | Duplicate submit | Double clicks, browser retries, and concurrent requests produce one durable attempt |
| T14 | Ambiguous start | Lost response/crash around publication never triggers automatic start replay |
| T15 | External job | A print started elsewhere is observed without attaching it to the wrong local intent |
| T16 | Stop/pause/resume | UI distinguishes request, acknowledgment, observed result and unknown outcome; command has a current target/deadline |
| T17 | Maintenance | Browser/backend restart and manual mode return preserve projects, queue holds, and identity |
| T18 | Firmware change | Unknown capability/version is reported and gated rather than guessed |
| T19 | Camera | Multiple viewers and stream loss do not disrupt printer control |
| T20 | Six sources | Each recognised source URL has an accurate supported acquisition/import route |
| T21 | Partial search | One failing source does not erase other results or invent coverage |
| T22 | Permissions | Unsupported downloads and cross-owner credential/file access are rejected |
| T23 | AI costs | Ambiguous task creation does not automatically create a duplicate paid task |
| T24 | Generated artifacts | Results are retained locally and validated before slicing |
| T25 | Backup restore | Project history restores; pending physical commands are never replayed |
| T26 | Offline internet | Existing local projects can still edit/slice/print over the LAN |
| T27 | macOS service | Browser closure/screen lock preserve operation; logout and pre-login unavailability are documented; login/wake reconcile without replay |
| T28 | Credential leakage | Logs, exports, API responses, prompts, and browser bundles contain no reusable secrets |
| T29 | Stale coordinator | Suspend transport owner before publication, expire its lease, start another instance, then resume: no second owner or duplicate start |
| T30 | Maintenance race | Concurrent submit/maintenance has one winner; the other is held/busy and no start follows a winning maintenance hold |
| T31 | Replaced active job | Lose a stop/resume reply, start another job externally, reconnect: no old command reaches the new job |
| T32 | Manual confirmation | Plate/material checkboxes cannot clear stale state, wrong identity, unknown start, or artifact-mismatch blocks |

### 23.3 Test levels

Use unit tests for revision invariants, profile resolution, schema validation, state transitions, mapping, and fingerprinting. Use integration tests for real local engines and file formats. Use browser tests for complete journeys and conflicts.

Use a printer simulator/recorded protocol fixtures for failure injection, then a small supervised hardware suite for model/firmware-specific claims. CI must not automatically start a physical print or create paid provider tasks.

Credentialed source/API smoke tests are opt-in and limited. A source failure should be diagnosable without scraping production sites as a fallback.

### 23.4 Release evidence

For each supported combination, record Mac OS/architecture, slicer build/hash, profile bundle, printer/AMS firmware, adapter version, fixture results, and last validation date.

A feature is complete only when the implementation, working user flow, meaningful checks, and operating documentation agree. “Endpoint exists,” “mock passed,” and “dependency has this feature” are not sufficient completion evidence.

## 24. Future self-hosted distribution and public product

### 24.1 Preserve extension seams now

Include owner/workspace context in contracts, storage interfaces, provider credentials, background jobs, and audit events. Support dependency injection for source, printer, slicer, geometry, AI, secret-store, and authentication adapters.

Keep a versioned public project format and export path. Avoid hardcoding the owner's printer serial, directory, provider model, or domain into business logic.

These seams make expansion possible; they do not make the personal deployment a secure multi-tenant service by themselves.

### 24.2 Stage B — distributable self-hosted application

Add installation profiles, supported OS/hardware matrix, migration/update tooling, licence notices, diagnostics, account setup, and documented dependency management.

Default to users' own printer and provider credentials. Validate source permissions for distribution. Establish a release and compatibility policy rather than automatically tracking every upstream release.

### 24.3 Stage C — public/commercial offering

Before public hosting, design tenant isolation, per-tenant secret handling, quotas, billing, abuse controls, support, backups, data deletion, and operational monitoring.

Separate a hosted control plane from a local printer connector. The local connector must authenticate commands, enforce printer/intent identity, and maintain the same physical-action safeguards even if the cloud is unavailable.

Reassess source licences and API agreements. Do not redistribute privately acquired paid models, mirror catalogues, or assume a personal MCP/API account permits service resale.

### 24.4 Software licensing

Bambu Studio and OrcaSlicer use AGPL-3.0; Bambu's repository also distinguishes optional networking components with separate licensing. Record the licence of every dependency and copied component. [S34] [S35] [S36]

Commercial use and open source are not inherently incompatible, but distribution and network use of modified software can create specific obligations. A separate process boundary is not an automatic exemption. Review the actual packaging, modifications, linking, and service architecture before distribution.

For the personal prototype, prefer installed engines and explicit adapters. Before Stage B/C, choose a licensing strategy and meet the corresponding source, notice, and other obligations. Do not promise a proprietary product architecture while casually incorporating code under incompatible assumptions.

### 24.5 Later feature candidates

Additional printers/AMS units, calibration assistants, advanced sculpting, arbitrary scripted CAD with proper isolation, provider-assisted mesh segmentation, local AI workers, collaborative workspaces, remote notifications, farm scheduling, inventory integrations, and a local MCP interface are plausible extensions.

Schedule these from actual user demand and validated hardware/provider support. They are not prerequisites for the first personal release.

## 25. Remaining implementation checks and risk register

### 25.1 Checks to resolve through inspection

| Unknown | How to resolve | Default until resolved |
| --- | --- | --- |
| Mac model/RAM/OS | Environment inventory and benchmark | One heavy worker; no hardware purchase |
| P2S/AMS firmware | Read actual device identity/versions | Physical capabilities unverified |
| Build plate and nozzle details | Read supported telemetry and confirm during setup | Use only matching approved profile |
| Slicer binary/profile support | Installed help/version plus representative fixtures | Candidate engine, not assumed working |
| P2S upload path and start fields | Versioned adapter investigation and supervised test | Printing disabled until validated |
| Camera authentication/stream | Actual firmware test with relay/snapshot | Separate unverified camera capability |
| Provider/API credentials | User's setup UI connection tests | Local/assisted routes remain available |
| API onboarding and source permissions | Current official docs and authenticated smoke test | No unsupported automation |
| AI model/cost budget | Provider setup and current official pricing | Explicit per-request cost review |
| Remote access | Owner-selected deployment configuration later | Local/authenticated LAN only |
| Existing repository conventions | Inspect repository and applicable AGENTS.md | Do not invent project constraints |
| Future business model | Revisit before distribution/public hosting | Personal application with extension seams |

### 25.2 Main risks and mitigation

| Risk | Consequence | Mitigation / release gate |
| --- | --- | --- |
| Firmware/protocol change | Printing or camera breaks | Capability/version records, adapter isolation, maintenance verification |
| Missing headless behaviour on macOS | Backend cannot slice reliably | R0 service-session test, pinned candidate, tested fallback |
| 3MF data loss | Colour/support/setting changes silently disappear | Preservation report, immutable original, extension fixtures |
| Mesh semantic limits | AI promises edits the source cannot support | Editability states, constrained operations, preview and dimensions |
| Unknown physical start outcome | Duplicate or mismatched execution | Durable attempt marker, no automatic replay, reconciliation |
| Wrong AMS mapping | Wrong material/colour used | Live inventory revision and explicit selected-plate mapping |
| Website/API restrictions | Incomplete discovery/download automation | Capability-based connectors and assisted import |
| Cloud generation billing ambiguity | Duplicate charges or missing result | Durable task state, no blind submit retries, immediate collection |
| Limited Mac resources | Slow UI and unstable processing | Measured concurrency, preview detail, independent telemetry |
| Unsafe executable inputs | Host or credential exposure | Data-only operations, bounded parsers, no arbitrary host code |
| Public-product assumptions | Licensing or account-use conflict | Early inventory, per-connector terms gates, Stage B/C review |

## 26. Copy-ready kickoff instructions for the implementation agent

> Implement the personal version of Vocs 3D Studio from this specification. Treat the ten user decisions in Section 1 as settled. Use the recommended stack unless repository constraints or a documented experiment justify a change.
>
> First inspect the existing repository, applicable AGENTS.md instructions, and the available development environment. Preserve unrelated work. Do not assume this environment is the owner's Mac mini or has access to the printer.
>
> Begin with R0. Produce an environment report, capability matrix, initial ADRs, and a minimal import/slice/preview path. Verify the actual installed slicer CLI and P2S profiles before building the larger UI. Record exact versions and evidence.
>
> If actual printer access is available, establish read-only identity/status/AMS observations first. Physical print tests require a concrete reviewed artifact and the owner's explicit action. If access is unavailable, continue with recorded/simulated tests and list hardware validation as pending; do not claim it passed.
>
> Build R1 end to end before adding broad AI features: durable projects, basic transforms, validated profiles, real slice preview, preflight, idempotent submission, uncertain-outcome recovery, monitoring, and the resumable LAN/cloud maintenance workflow.
>
> Use the backend as the authoritative project state. Visual and AI edits must share registered operations, revision checks, and undo. Keep original assets immutable. Never silently lose 3MF painting/support/settings.
>
> Implement all six websites at their actual supported capability level. Do not scrape restricted services, copy private browser tokens, impersonate Bambu cloud clients, or invent API endpoints.
>
> Use cloud AI through the owner's configured keys. Separate conversational tools from specialist 3D generation. Show and bound costs, persist external task IDs, collect outputs promptly, and avoid duplicate charged submissions.
>
> Implement Sections 22 and 23 as the backlog and release gates. Keep docs/compatibility and a concise progress file current. Report completed behaviour, validation evidence, remaining blockers, and the next concrete increment.
>
> Do not publish a site, release a repository, buy services/models/hardware, send messages, change printer firmware, or enable unattended printing merely because this specification describes future capabilities. Continue all authorised reversible implementation work without unnecessary confirmation.
>
> When blocked on a real account, device, or business decision, complete everything possible first and ask for the smallest specific input needed. Do not restart the ten-question interview.

### First concrete delivery from the agent

The first delivery should contain a runnable skeleton, dependency locks, environment/capability report, a real locally sliced reference fixture where the host supports it, a preview screen, and an evidence-based list of unresolved hardware/provider checks.

It should also contain the selected adapter contracts and tests for at least revision conflicts, invalid slice output, and ambiguous print-start recovery. This makes later parallel work build on proven behaviour.

## 27. Primary sources and verification notes

Research was checked on **28 November 2026**. The following sources support external facts and implementation candidates; the architecture, contracts, targets, and backlog are design proposals.

Documentation is not a substitute for a successful test on the owner's hardware. Some official sites block automated page retrieval; in those cases, official indexed documentation was used and the live schema/account capability remains an implementation gate. “No verified API” means this research did not establish an authorised public integration, not that no private or future API could exist.

### Printer, formats, and engines

| ID | Primary source | What it establishes |
| --- | --- | --- |
| [S01] | Bambu Lab P2S user manual, v1.0, May 2026 | Model-specific LAN Only/Developer Mode, USB storage, and touchscreen firmware guidance; see sections 7.3–7.5 |
| [S02] | Bambu Lab Security White Paper | Local/cloud communication and security architecture |
| [S03] | Bambu Lab: Setting the record straight on Cloud Access and Community | Boundary between open-source modification and cloud-client impersonation |
| [S04] | Bambu Lab: Updates and Third-Party Integration with Bambu Connect | Official third-party handoff/developer-mode direction; current capabilities still require testing |
| [S05] | Bambu Lab Trust Center announcement | Model-dependent offline firmware-update capability |
| [S06] | Bambuddy repository | Maintainer-documented P2S/web-stack implementation reference; not a Bambu protocol guarantee |
| [S07] | ha-bambulab command implementation | Maintained third-party command examples for investigation |
| [S08] | MDN WebGL API | Hardware-accelerated browser rendering |
| [S09] | Khronos glTF 2.0 specification | Coordinate system, units, and asset semantics |
| [S10] | CadQuery import/export documentation | Supported interchange formats and parametric-history distinction |
| [S11] | Bambu Studio 3MF implementation | Application-specific project settings and painted attributes |
| [S12] | 3MF Consortium lib3mf | Standard 3MF implementation reference |
| [S13] | Trimesh documentation | Mesh processing, inspection, and available operation building blocks |
| [S14] | Manifold repository | Boolean geometry implementation candidate |
| [S29] | OrcaSlicer CLI mode documentation | Headless CLI workflow; validate against installed build |
| [S30] | OrcaSlicer v2.5.2 tagged release | Candidate macOS release baseline, not hardware validation |
| [S31] | Bambu Studio command-line documentation | CLI settings/profile and export behaviour |
| [S32] | Bambuddy camera documentation | P2S camera-relay implementation candidate |
| [S33] | OASIS MQTT 3.1.1 specification | Transport semantics; application-level physical reconciliation is this plan's design inference |

### Model sources and AI

| ID | Primary source | What it establishes |
| --- | --- | --- |
| [S15] | Prusa MCP official product/setup documentation | Official discovery/client integration and supported service boundaries |
| [S16] | Prusa MCP terms dated 1 November 2026 | Use restrictions, including competing/derivative services |
| [S17] | Thingiverse API libraries/developer material | Official API ecosystem; current credential onboarding remains unverified |
| [S18] | Cults GraphQL API documentation | Catalogue API and exclusion of raw files from other users |
| [S19] | MyMiniFactory official OpenAPI schema | Search/object/file contract candidate, subject to credentials/entitlements |
| [S20] | Thangs content policy | Current anti-scraping/bulk-download restrictions |
| [S21] | Brave Search API documentation | Optional indexed-web discovery |
| [S22] | Printables terms of service | Creator-selected model licensing |
| [S23] | Meshy Text to 3D API | Text generation and separate preview/refine tasks |
| [S24] | Meshy Image to 3D API | Image generation contract candidate |
| [S25] | Meshy API pricing | Current credit-based pricing structure; no fixed price promised here |
| [S26] | Meshy task lifecycle | Asynchronous status and completion behaviour |
| [S27] | Meshy rate limits | Request/concurrency constraints and response handling |
| [S28] | Meshy asset retention | Artifact expiry and need to retain output bytes |
| [S37] | Meshy Usage API | Team-plan limitation; personal operation must not depend on this endpoint |

### Licensing and follow-up references

| ID | Primary source | What it establishes |
| --- | --- | --- |
| [S34] | GNU AGPL version 3, as shipped with Bambu Studio | Licence text to assess against actual modifications/distribution |
| [S35] | Bambu Studio repository | Engine licensing and separately described networking components |
| [S36] | OrcaSlicer repository | Engine licence and project information |
| [S38] | Apple: Creating Launch Daemons and Agents | Per-user LaunchAgent login-session lifetime |

Useful follow-up pages, whose availability and exact current instructions must be checked during implementation:

- [Official P2S offline firmware guide](https://wiki.bambulab.com/en/p2s/manual/offline-firmware-update).
- [Official P2S firmware downloads](https://bambulab.com/en/support/firmware-download/p2s).
- [Bambu Connect documentation](https://wiki.bambulab.com/en/software/bambu-connect).
- [Cults API overview](https://cults3d.com/en/api).
- [MyMiniFactory API repository](https://github.com/MyMiniFactory/api-documentation).
- [Meshy balance API](https://docs.meshy.ai/en/api/balance).
- [Meshy usage API](https://docs.meshy.ai/en/api/usage), whose access is plan-dependent.
- [Meshy model deprecations](https://docs.meshy.ai/en/api/deprecations).

[S01]: https://csm.bblcdn.com/hub/9425242c00344b0e801b6179f9a243aa.pdf "Bambu Lab P2S user manual"
[S02]: https://cdn1.bambulab.com/trust-center/file/Security-White-Paper%28en%29.pdf "Bambu Lab Security White Paper"
[S03]: https://blog.bambulab.com/setting-the-record-straight-on-cloud-access-and-community/ "Bambu cloud access statement"
[S04]: https://blog.bambulab.com/updates-and-third-party-integration-with-bambu-connect/ "Bambu Connect integration"
[S05]: https://blog.bambulab.com/the-bambu-lab-trust-center-for-complete-security-and-privacy-transparency/ "Bambu Trust Center"
[S06]: https://github.com/maziggy/bambuddy "Bambuddy"
[S07]: https://github.com/greghesp/ha-bambulab/blob/main/custom_components/bambu_lab/pybambu/commands.py "ha-bambulab command implementation"
[S08]: https://developer.mozilla.org/en-US/docs/Web/API/WebGL_API "WebGL API"
[S09]: https://registry.khronos.org/glTF/specs/2.0/glTF-2.0.html "glTF 2.0 specification"
[S10]: https://cadquery.readthedocs.io/en/latest/importexport.html "CadQuery importing and exporting"
[S11]: https://github.com/bambulab/BambuStudio/blob/master/src/libslic3r/Format/bbs_3mf.cpp "Bambu Studio 3MF implementation"
[S12]: https://github.com/3MFConsortium/lib3mf "lib3mf"
[S13]: https://trimesh.org/ "Trimesh"
[S14]: https://github.com/elalish/manifold "Manifold"
[S15]: https://www.prusa3d.com/p/prusa-mcp/ "Prusa MCP"
[S16]: https://www.prusa3d.com/p/prusa-mcp/prusa-mcp-terms-and-conditions-2026-11-01/ "Prusa MCP terms"
[S17]: https://www.thingiverse.com/developers/libraries "Thingiverse developer API libraries"
[S18]: https://cults3d.com/en/pages/graphql "Cults GraphQL API"
[S19]: https://github.com/MyMiniFactory/api-documentation/blob/master/myminifactory-api.yaml "MyMiniFactory API schema"
[S20]: https://thangs.com/resources/legal/content-policy "Thangs content policy"
[S21]: https://api-dashboard.search.brave.com/app/documentation/web-search "Brave Search API"
[S22]: https://www.prusa3d.com/page/terms-of-service-of-printables-com_231249/ "Printables terms"
[S23]: https://docs.meshy.ai/en/api/text-to-3d "Meshy Text to 3D"
[S24]: https://docs.meshy.ai/en/api/image-to-3d "Meshy Image to 3D"
[S25]: https://docs.meshy.ai/en/api/pricing "Meshy pricing"
[S26]: https://docs.meshy.ai/en/api/task-lifecycle "Meshy task lifecycle"
[S27]: https://docs.meshy.ai/en/api/rate-limits "Meshy rate limits"
[S28]: https://docs.meshy.ai/en/api/asset-retention "Meshy artifact retention"
[S29]: https://github.com/OrcaSlicer/OrcaSlicer/wiki/cli_mode "OrcaSlicer CLI"
[S30]: https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.5.2 "OrcaSlicer v2.5.2"
[S31]: https://github.com/bambulab/BambuStudio/wiki/Command-Line-Usage "Bambu Studio CLI"
[S32]: https://github.com/maziggy/bambuddy-wiki/blob/main/docs/features/camera.md "Bambuddy camera documentation"
[S33]: https://docs.oasis-open.org/mqtt/mqtt/v3.1.1/os/mqtt-v3.1.1-os.html "MQTT 3.1.1"
[S34]: https://github.com/bambulab/BambuStudio/blob/master/LICENSE "GNU AGPL v3 as shipped with Bambu Studio"
[S35]: https://github.com/bambulab/BambuStudio "Bambu Studio repository"
[S36]: https://github.com/OrcaSlicer/OrcaSlicer "OrcaSlicer repository"
[S37]: https://docs.meshy.ai/en/api/usage "Meshy Usage API"
[S38]: https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html "Apple launchd agents and daemons"







