# Rust desktop app

Status: signed off by the owner · 2026-12-23

Rebuild Vocs 3D Studio as one native Rust desktop app for Windows and macOS. It replaces the Python service and the React web UI once it matches every feature they have today.

## Settled decisions

1. The product is a desktop app, not a browser app backed by a service.
2. One standalone app runs on both Windows and macOS. The owner picks the machine later.
3. The interface is Rust too. No web view, React or TypeScript.
4. The Rust app replaces the Python one only after it matches every current feature.
5. Useful extra features may be added. They are listed below so any can be vetoed.
6. Phone and other-device access is out of scope for now.

These replace rows 3 and 4 of the plan's confirmed requirements (browser application, Mac mini host), its mobile scope (§4.4) and ADR-001. The first slice records that in the plan and as ADR-011. Every other rule in plan §0 and §23.4 still applies.

### Defaults

- The Rust code lives in this repo beside the Python version, which stays as the reference until the switch.
- The Python version's CI checks run only when started by hand, because that code no longer changes.
- There is no data to migrate: the owner hasn't started using Studio.
- OCCT (CAD) and Bambu Studio (slicing) remain C++. There is no realistic Rust replacement for either.
- No separate login. The computer account protects the app.
- Secrets go in the macOS Keychain or Windows Credential Manager, never in plain text.
- Closing the window while something is going on asks whether Studio should close once that's done, close now, or stay open. What's stopped recovers safely on the next start. (Until 2026-12-24 this said that jobs go on in the tray. Asking is clearer, and nothing runs that the user can't see.)
- Only one running copy may use a data folder at a time.
- Core logic never depends on the UI, so remote access can be added later without a rewrite.
- Physical printing and paid AI calls stay disabled until the owner approves testing them.

## Trial results

Run on Windows x64 on 2026-12-23 in a scratch folder outside the repo.

| Question | Result |
| --- | --- |
| Can Rust do the CAD work? | Yes. `cadrum` 0.9.3 (OCCT 8.0.2) passed 35 of 35 checks against the Python version: STEP and B-rep round trips, exact bounds, face areas, fillet, chamfer, drilling, closed mesh. |
| Is anything missing from it? | A whole-solid validity check and exact bounds. Both took a few lines in a local copy. No invalid solid was tested, so the check has only been seen to return "valid". |
| Can a Rust UI show the models? | Yes. `egui` 0.38.1 drew 161,616 triangles in 13.4 ms (median) on Windows' software renderer. |
| Can the UI be tested automatically? | Yes. A scripted click selected the right object, and drawing and selection agreed at 187 of 187 points. |
| Will it work on a Mac? | Partly shown. The UI code type-checks for Apple Silicon and prebuilt OCCT exists for it. Nothing has been linked or run on a Mac. |

`cadrum` downloads compiled OCCT libraries without checking their integrity. We keep our own copy of its source and check each download against a pinned SHA-256.

## Behaviour

Owner of every criterion: the lead session, except where a row names the project owner.

| ID | Starting state | Expected outcome |
| --- | --- | --- |
| A1 | Clean Windows PC or Mac | The app installs and opens without Python, Node or a browser |
| A2 | Every fixture in `tests/fixtures` | Import reports match the Python version: units, dimensions, topology, warnings |
| A3 | Any edit in the current catalogue | Preview, apply and undo give geometry within the stated tolerance of the Python result, and originals never change |
| A4 | Two edits based on the same revision | The second is refused and nothing is overwritten |
| A5 | Pinned Bambu Studio on Windows, approved PLA and PETG profiles | Slicing runs in the no-network sandbox and passes the same archive and toolpath checks |
| A6 | App killed during import, edit, slice or backup | No partial result is saved, and the job recovers or fails clearly on restart |
| A7 | Simulated printer | Every current printer, AMS, queue and maintenance test passes, and an uncertain start is never retried |
| A8 | Fake AI, model-site and Meshy responses | Consent, cost and no-duplicate-payment rules match today's |
| A9 | Backup from one OS | It restores on the other with projects and history intact and no pending print replayed |
| A10 | Saved keys and printer codes | None appear in logs, exports, backups or support bundles |
| A11 | 161,604-triangle fixture on the owner's PC | Orbiting stays smooth: p95 frame time at or below 16.7 ms |
| A12 | Mac mini, P2S, live providers | Checked by the project owner when available; until then reported as unverified |

## Extra features

None of these blocks the switch. Each one is its own PR. All of them were built by 2026-12-24.

1. Open STL, 3MF and STEP files by double-clicking or dragging them in.
2. Import automatically from a chosen folder, such as Downloads.
3. Smarter arranging: turn parts to fit and spill over onto more plates. Arranging in rows on one plate exists today, so it is part of the match.
4. Track filament spools automatically: grams left after each print, and a saved cost per print. Today the owner types in an estimate.
5. Desktop notification when a slice or print finishes.
6. Compare two versions of a model side by side.
7. Scheduled automatic backups.
8. Command palette and keyboard shortcuts.
9. Cost and filament totals across print history.
10. Pictures of what's in each project, in the library. Added on 2026-12-24.
11. Delete projects by way of a bin, and files that only take up room. Added on 2026-12-24: the Python version can't delete anything.
12. Models with up to 2,000,000 triangles. Added on 2026-12-24: the Python version stops at 250,000, and much of what people download has more.

New printability warnings are left out on purpose: repo rules require a separate approved spec for those.

A project is deleted in two steps, because there's no undo for the second one. **Put it in the bin** takes it out of the library and changes nothing about it, so it can go back as it was. From the bin it can be deleted for good, with all its versions and files and what was sliced from it. That only happens as a whole, and not while something is being imported or sliced for it or a print of it is waiting or going on. Before a file goes, Studio looks whether any other project names it. What was printed stays in the history. Print files from elsewhere can be deleted there, and **Settings** offers to delete what was sliced or couldn't be imported more than 30 days ago.

A model can be opened from outside, by a double-click or by dropping it on the window. The setup program and the disk image tell the system about it: Studio's own files open with it, and for models it's one of the choices. Only one Studio can use a library, but Windows starts a new one for every file. So Studio takes the library before it has a window, and one that comes too late passes its files on to the one that's there, with a note in the folder where the system keeps what apps save, and ends. On a Mac the system does that itself. What's opened shows its project once it's read, unless the user went somewhere else in the meantime or is in the middle of something. Files that are dropped on a project go on the plate that's shown. **Package Studio** opens a file the way a double-click does, on both systems.

When a slice, a print or a model at Meshy ends while the user is in another program, the system shows a message, and the window's button asks for attention. The same goes for a print that pauses, and for one that may have started or not. Everything is said once, and nothing that was already so when Studio opened. A click on the message leads to Studio. Whoever doesn't want that turns it off under **Settings**. On Windows, only an installed Studio can show messages, because the setup program tells Windows whose they are.

**Search**, or Ctrl+K (⌘K on a Mac), finds everything that can be done on the open page, every page, and every project by its name. What's done often has a key of its own, and **Settings** lists them. Buttons, keys and the search all lead to the same code, so nothing is offered in one place that wouldn't work in another. While a question is open or somebody is typing, a letter is only a letter.

Studio can make backups by itself, every day or every week, in a folder that the user picks. The first one comes at once, and later ones while Studio is open. If nothing changed since the last one, it makes none, because each is a whole copy. It keeps as many as the user wants and only ever deletes ones that this library made in that folder; any other file there is the user's. If the folder isn't there, because its drive isn't connected, Studio says so and tries again later. It also says if the backups are on the same drive as the library.

**Filament** lists the user's spools, with what's left on each. The user says under **Printers** which spool is in which place, and that counts until the printer says something else about that place. When a print is over, Studio notes what it took in the same step in which it saves the end of the print, so nothing counts twice or gets lost. That goes by the slicer's estimate, and by how far the print was if it was stopped. What it cost is saved with it, by the prices of that day: the spool's own, or else the usual one for its material. Printers don't weigh anything, so all of this is an estimate, and the user can fill in what's really left. The simulated printer only says what it would have taken: nothing comes off a spool, and it isn't in the totals.

A print that somebody started without Studio has no grams. The user can say which slice it was, or that they printed a slice somewhere else, and take that back. Totals for this month, this year and all time are on top of the page. Before a print goes in the queue, Studio says if there may be too little on its spool, but that doesn't hold anything up.

The library shows what each project looks like: the first plate with anything on it, with its filaments, paint and pictures. That's drawn by the processor in the background, so it needs no graphics card, and kept in the database. When a project changes, its picture is drawn again the next time the library shows it.

Studio can watch a folder, such as the one for downloads, and import each new model as a project. What's there when the user picks the folder isn't new. A file counts once it stayed the same for two seconds, so nothing half is taken. What came while Studio was closed is taken the next time it opens. The files stay where they are. An STL file counts as millimetres, because nobody is asked.

**Arrange** puts what's on a plate close together in the middle of the bed. Parts are taken for the boxes around them, seen from above, and turned by a quarter where that helps. Groups stay the way they are, and what's cut out of a part goes along with it. What doesn't fit goes on new plates, never on another plate that's in use. **Arrange all** shares out everything there is, with one filament on each plate, because that's what can be sliced. In 60 rounds with random parts, no more than one plate was used beyond what their area needs if they were small, and never more than twice as many plus one if they were large. The Python version puts parts in rows, takes groups apart, and refuses if they don't all fit. Its way is still there for versions that were made with it.

From **Versions**, any version can be compared with the one that's there now. Both are shown in 3D next to each other, turn together, and mark the parts that differ. A list says what's different about each: new or gone, another shape or size, moved, on another plate, another filament, or painted differently. Parts keep their numbers from one version to the next, so nothing has to be guessed.

## Test seams

| Seam | Catches | Misses |
| --- | --- | --- |
| Reference files: the Python version writes expected results for each fixture and the Rust tests compare | Behaviour drift during the port | Bugs both versions share |
| Core command tests (no window) | Revision, job, storage and printer-state errors | Layout and wiring |
| Window tests with `egui_kittest` | Broken journeys, missing labels, 3D selection errors | The real window opening; differences between graphics cards |
| A test that starts the real program and waits for it to draw | An app that builds but never opens | What the window looks like |
| CI on Windows and macOS | Platform build and behaviour gaps | The owner's Mac mini and printer |
| Opt-in pinned slicer run | Real Bambu Studio integration | Mac slicing, which is unverified in either version |

Each Rust area gets its own feature-map row, with formatting, `clippy` and tests as the minimum.

## Prior art

- The 77 pytest files and 53 browser specs list the required behaviour, and each one maps to a Rust test or a recorded reason for dropping it.
- The geometry, slicer, printer and provider compatibility documents define the limits to keep.
- The SQL migrations and `Jobs` fencing rules are the model for storage and job recovery.

## Slices

| id | slice | depends on | owns | acceptance | layers |
| --- | --- | --- | --- | --- | --- |
| S1 | Workspace, Windows and Mac CI, ADR-011, plan and feature-map updates | — | `rust/`, `.github/`, `docs/adr`, `.vocs/playbooks` | The real window opens and draws on both | L0 L1 L2 |
| S2 | CAD crate: pinned OCCT, validity, exact bounds | S1 | `rust/crates/cad` | Trial checks pass on both, plus an invalid solid is rejected | L0 L1 |
| S3 | Storage, assets, revisions, jobs, secrets | S1 | `rust/crates/core` | A4; a killed test job saves nothing partial and recovers; secrets never reach the database or logs | L0 L1 |
| S4 | Reference-file generator and comparer | S1 | `rust/reference` | Python output is repeatable | L0 L1 |
| S5 | Mesh crate: STL, 3MF, glTF, repair, booleans | S4 | `rust/crates/mesh` | A2 for the STL, 3MF and glTF fixtures | L0 L1 |
| S6 | App shell, library, STEP file screening and import | S2, S3, S5 | `rust/app/library`, `rust/crates/import`, `rust/crates/scene` | A2 in full; import, tag and reopen a project | L0 L1 L2 |
| S7 | 3D workspace, edits, parametric parts, painting, and exporting 3MF, STEP, STL and GLB | S6 | `rust/app/project`, `rust/crates/edit`, `rust/crates/export` | A3, A11 | L0 L1 L2 |
| S8 | Measurement and printability checks, as two PRs: checks, then measuring | S7 | `rust/crates/inspect` | Matches reference files | L0 L1 L2 |
| S9 | Slicing, sandbox, Prepare | S7 | `rust/crates/slicer`, `rust/app/prepare` | A5 | L0 L1 L2 |
| S10 | Layer preview and history | S9 | `rust/app/preview`, `rust/app/history` | Changed preview bytes are refused | L0 L1 L2 |
| S11 | Printer simulator, AMS, queue, maintenance, passive P2S | S10 | `rust/crates/printer`, `rust/app/printer` | A7 | L0 L1 L2 |
| S12 | Model search and AI | S7 | `rust/crates/providers`, `rust/app/discover` | A8 | L0 L1 L2 |
| S13 | Backup, restore, cleanup, diagnostics | S11, S12 | `rust/crates/ops`, `rust/app/settings` | A6 and A10 in full, A9 | L0 L1 L2 |
| S14 | Windows and Mac installers | S8, S13 | `rust/packaging` | A1 | L0 L2 |
| S15 | Match check, then switch and remove Python and React | S14 | repo-wide | A1–A11 recorded, every old test mapped | all |
| S16+ | Extra features, one PR each | S15 | per feature | per feature | L0 L1 L2 |

Ready first: S1. Then S2, S3 and S4 in any order.

S5 lands as four PRs to keep each one reviewable: STL and mesh facts, then glTF, then 3MF, then repair and booleans. The data Studio adds to its own 3MF files is read back once S7 can write them. Holes, bases, text and reliefs use the same solid operations and come with the other edits in S7.

S6 lands as two PRs: first importing and the saved form of a scene, then the library screen. Imports run in a second copy of the app that only reads the file. If a damaged file crashes the CAD library, uses more than 6 GB of memory or takes over 200 seconds, only that copy stops.

A part can have 2,000,000 triangles and a project 4,000,000, where Python stops at 250,000 and 500,000. Files can be larger too: 512 MiB for an STL or GLB, and 256 MiB for a 3MF. The second copy may use twice as much memory for that. The other limits are the Python version's. A plate that's too detailed to be sliced can be simplified first. On 2026-12-24 a model of 1,982,320 triangles was imported in 4 seconds on the owner's PC. Each change of its shape took 9 seconds at most, a check of its plate 7, and turning it in 3D 3 ms per frame (95th percentile), or 11 ms on the same computer's Intel graphics. Bambu Studio sliced a plate of 998,000 triangles in 69 seconds.

S7 lands as several PRs: the 3D view, moving and undoing, changing shapes, filaments and painting, then exporting. On 2026-12-23 the 3D view turned a 161,604-triangle model at 1600 × 1200 in 0.6 ms per frame (95th percentile) on the owner's NVIDIA card, and in 2.7 ms on the same computer's Intel graphics. That meets A11.

Edits that change shapes run in the same kind of second copy as imports, with the same limits. A tool shows what it would do as soon as its values stay the same for a moment, and nothing is saved until **Apply**. Until then the result is only in memory, so trying things out leaves no files behind. On 2026-12-24 every shape edit took less than a second on a 161,604-triangle model on the owner's PC.

Paint covers whole triangles, as in the Python version, and a project can have 30,000 painted ones. Support and seam paint is kept in the project, but no slicer gets it until its mapping is checked. Painting that same model took 9 ms per frame (95th percentile).

Exports also run in the second copy. A 3MF has the parts for other programs, with places, names, filaments and colours, and next to that Studio's own notes: plates, all paint, dimensions, and which filament is which. The notes carry the SHA-256 of the model they belong to. If another program changed the model, they're left out and the file is read like any other. Anyone can write such notes, so they only count if they put every part where the model has it, and dimensions only if they give the part's shape. Exact shapes and pictures aren't in a 3MF; STEP and GLB files keep those. An STL, STEP or GLB file can't say that a part doesn't print, so cut-outs and parts that are switched off stay out of those, and Studio says so. On 2026-12-24 Bambu Studio 2.9.1 opened all 25 exported test projects. It only accepts ordinary parts, so supports and surfaces are written as such, and the notes remember what they were.

Projects that Bambu Studio saved come in better than in the Python version. Copies of a part inside one object are read; Python calls such a file damaged. Everything is where it is on its own plate; Python leaves the parts of the second plate next to the first one, where Bambu Studio draws them. And a project can have more than 31 different parts, or more than 16 filaments. On 2026-12-24 that was checked with a project of 60 parts on 15 plates, saved by Bambu Studio 2.9.1.

Checks of a plate find what the Python version's reviews of 31 recorded models found. They look for the same things but don't stop early: every place is listed instead of the first one, a part can have several pieces, and there's no limit of 60,000 triangles. Rounding doesn't decide the outcome:

- Two parts overlap if a ball of 0.1 mm fits in what they have in common. That also finds a part inside another one, which Python doesn't notice. What's closer than 0.01 mm touches.
- A level face can hang although it was turned, and it's looked at in many places instead of only in the middle of each triangle.
- Something only starts in the air if nothing joins it to what's lower. A part that just leans isn't mentioned.
- A part or a piece that starts above the bed is only mentioned if nothing holds it up. Something lower can be below it, or come up into it. What's only beside it or around it doesn't count.

On 2026-12-24 a 161,604-triangle model took half a second with 24 level cuts, and a plate with 3,600 holes twelve seconds. The checks assume lines of 0.42 mm and a first layer of 0.2 mm. Opened from the slicing card, they use the numbers of the settings chosen there.

Measuring takes one or two clicks. A click near a corner or an edge takes that. It tells what kind of side is there, with its area, and for a round one how wide and deep it is. Only what goes all the way around counts as a hole or a rod; the rest is rounded, with a radius. A flat place on a shaft is its own side, and what bends in two directions, such as a ball or a ring, gets no description. Two clicks give the distance, also between two level sides or from the middle of one hole to the next. For CAD shapes and parts made from dimensions the numbers come from the exact shape, and match the Python version's to nine digits. Python only measures CAD shapes with straight edges or plain cylinders, and has no hole widths. It can also add up the area of triangles picked one by one, which a click on the side replaces. If a side can't be found on the exact shape, the card says that only the size of the part is exact. In random comparisons with CAD shapes, about one click in 10,000 on a mesh said something that isn't so, on pieces of a few square millimetres next to holes. On 2026-12-24 a click on a side of 160,000 triangles took a second, and on a ball of that many two seconds at most.

Bambu Studio does the slicing, and only the build of 2.9.1 that the Python version approved. It gets the parts of one plate as plain shapes, with settings put together from its own presets for PLA or PETG. It runs in a closed box: it can't reach the network, other files or other programs, and it ends when Studio does. The file it makes, every move in it and its estimates are checked before the slice is saved. On 2026-12-24 a plate of PLA and one of PETG got the same settings and estimates as in the Python version, and three sliced plates gave the same 35,783 pieces of path, with a difference of 0.00002 mm at most. A plate can now have 1,000,000 triangles and take 20 minutes; Python stops at 250,000 triangles or 95 seconds. What stays the same is that a plate can only use one filament, and that painted parts, supports from a file and open shapes aren't sliced. Studio lists everything that's in the way, with what to do about it.

A slice can be looked at layer by layer in 3D, with every line as wide and as thick as Bambu Studio says. The Python version draws one layer, from above. Lines can be hidden by what they're for or by part, and parts have their own names; Python only knows the slicer's numbers for them. What's shown is read from the sliced file itself, and a file that changed since it was sliced is refused. When asked, Studio looks through all layers for lines that are more than 1 mm from everything below them. Python compares two layers at a time, in steps of 1 mm, so it can miss some. The costs go by prices that are filled in once and then remembered. On 2026-12-24 a slice with 3,000,000 lines turned in 4 ms per frame (95th percentile) on the owner's NVIDIA card, and in 87 ms on the same computer's Intel graphics.

History lists every import and every slice, with a way back to it. A slice that failed is tried again from its plate, where its settings can be seen first. In the Python version, trying out an edit is listed there too. Here an edit is a version of its project, so **Undo** and **Versions** are the way back. Sliced files from elsewhere can be kept next to that, as in Python. Studio doesn't look into them, so it can't show or print them.

Printers follow the Python version's rules, and one of them comes before all others: an order that may have reached a printer is never sent again. Studio notes that it's about to send one before it does. If it isn't clear afterwards what became of it, because an answer got lost or the computer went off, everything else for that printer waits until the printer shows the print or somebody has looked. A print only starts after somebody said that the plate is clear and the spool is the right one, and any change at the printer in the meantime asks again. Studio lists everything that's in the way at once; Python stops at the first thing. The spools for a waiting print can be changed, where Python needs a new entry. If a print ends while Studio isn't looking, it says so; in Python such a print goes on forever. The simulated printer lets time pass, so its prints end by themselves.

A P2S can only be watched, as in the Python version, and that hasn't been tried with a real one. Studio has no code that could send it a file or an order. It connects to a private address only, and to nothing but the one certificate that the user confirmed; the access code isn't sent before that's certain. In the Python version the user types that certificate's fingerprint. Here Studio reads it from the printer, shows it with the serial number that's in it, and waits until the user says that it's their printer. The access code is kept in the system's password store and nowhere else.

Looking for models follows the Python version's rules. Nothing is asked until the user turns on a search service with a key of their own, and then only what they look for goes there. Links are recognized without opening them, and Studio never takes files or pictures from a site: the user gets a file there and imports it, with a note about where it's from. That note belongs to the file from then on, whatever happens to the link. For 90 links and 40 texts, Studio does the same as Python. Its connection to the web is its own: only encrypted, only to public addresses, with a limit on time and size, and each question is asked once.

A language model can suggest changes, if the user turns one on with a key of their own. It hears the user's words, the size, place and origin of the picked parts, and the kinds and colours of the filaments. Names, shapes and files stay on the computer. Python tells it no places, so there it can't know where a hole should go. Its answer has to be one of 25 changes in a fixed form, up to eight in a row, and becomes an ordinary edit that's shown first and only saved with **Apply**. Every question is on a list before it's sent, without its words, and is sent once. If no answer comes, the list says that it may not have arrived. The key only goes to the address that it was filled in for.

Meshy can make models from words or a picture. That costs credits, so its rules are as strict as the printer's: the price is on the button, a second question says what goes there, and an order is sent once. Studio notes that it's about to send one before it does. If it isn't clear afterwards whether it arrived, it says so and never sends it again; it can look in the user's account for it, which is free and which Python can't do. Only a clear refusal, or a question that never left the computer, counts as not ordered. The user can limit what one model, a day and a month may cost. When Studio closes, it waits for an order that's on its way, up to 25 seconds, and goes on with the rest next time. Files are only taken from Meshy's own address, and the links to them are never saved.

This uses version 2 of Meshy's API with the prices of 24 December 2026. The Python version uses version 1, which stops on 15 March 2027, and a model that stops on 28 January. What it calls refining is now giving colours to a finished model, and needs a few words. A generated model has no size that means anything, so it can't be sliced until somebody has said how high it should be. Textures come inside the model's file and aren't kept a second time.

A backup is one compressed file with the database, every stored file, and a list with the size and SHA-256 of each. It's a plain `tar.gz` with another ending. Studio can be used while it's written, and it holds the library as it was at the beginning. Keys and printer codes aren't in it, because the library only knows their names. To restore one, Studio unpacks it next to the library and checks everything. Then it takes the library's place when Studio starts over, in steps that can each be done again after a crash. The old library is kept until the user deletes it, and can be used again the same way. In Python that takes a command and a new folder. In a restored library nothing goes on by itself: jobs are cancelled, printers are held until somebody has looked at them, orders at Meshy that hadn't been sent are dropped, and Meshy is off.

A project can also move on its own. One file has all its versions with the times they were made, its name, collection and tags, and every file that a version uses. Slices and prints stay behind, because those belong to a printer. It's made from **Export** and opened like any model; Python can write such a file, but not open it again. The file can come from anyone, so it's checked like an import. Each file in it has to have the SHA-256 that's written there and be what the versions use it for, nothing else may be in it, every version has to be usable, and undo has to lead somewhere. What a version says about its shapes is measured again. If anything is wrong, nothing is added.

When something is stopped before it's finished, its files can stay behind although nothing uses them. **Settings** counts those and deletes them when asked. Python only lists them, because another program could be about to use one; here Studio knows which files are waited for. Folders for unfinished work are emptied at every start, so nothing has to be cleaned there. On 2026-12-24 a backup, a restore and the moving of a project were ended at each of their steps, and what was there afterwards was always all of it or nothing.

**Make a report** tells what somebody who helps has to know: versions, graphics, room on the drive, and how many projects, files, jobs and prints there are. It has no names, places, addresses or keys, and isn't sent anywhere. A small log next to the library says for 30 days when Studio opened, closed and crashed. Only words that are fixed in the program get in it, because anything else could say too much.

When the window is closed while Studio is importing, slicing or writing a file, it says what's going on and asks. **Close when it's done** minimizes the window, and it closes by itself at the end. If something goes wrong by then, it comes back instead, because nobody would hear about it otherwise. On a Mac, quitting from the menu, the Dock or the system would end the app without asking about unsaved work. There Studio closes its window first, if that would ask something.

The first time it opens, Studio asks where the library should be and says how much room there is. It can move to another drive later. The files are copied while Studio is in use, because they never change. Then Studio starts over, copies what's new and the database, checks all of it, and only then uses the new place. The library that was there stays until the user deletes it. If the library isn't where it was, because its drive isn't connected, Studio says so and never starts an empty one instead. In Python a setting outside the app says where it is.

**Package Studio** makes a setup program for Windows and a disk image for a Mac. Then it installs what it made, opens it while it only sees what every computer has, and removes it again. Everything that comes with Studio is named in `Notices.txt`, with its licence. On Windows it installs for one user, without rights over the whole computer. Neither is registered with Microsoft or Apple, so both systems ask before the first start.

On 2026-12-24 [the match check](../match-check.md) went through all 133 test files of the Python version. Then the Python version was removed, and Studio became version 1.0.

- [x] S1 Workspace and CI
- [x] S2 CAD crate
- [x] S3 Storage and jobs
- [x] S4 Reference files
- [x] S5 Mesh crate
- [x] S6 App shell and library
- [x] S7 3D workspace and edits
- [x] S8 Measurement and checks
- [x] S9 Slicing and Prepare
- [x] S10 Preview and history
- [x] S11 Printer
- [x] S12 Model search and AI
- [x] S13 Backup and diagnostics
- [x] S14 Installers
- [x] S15 Match check and switch
- [x] S16+ Extra features

## Out of scope

- Phone, tablet and remote access.
- A Rust slicer or CAD kernel.
- Real prints and paid AI calls without separate approval.
- Sharing the app with others. Before that, OCCT's LGPL terms require that users can relink it.

## Open

None.
