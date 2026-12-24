# Vocs 3D Studio

One app for 3D printing: find models, change them, slice them, and keep track of your printer. It's a desktop app for Windows and Mac, written in Rust.

**[Install it](docs/runbooks/install.md)** · [Backups, and what to do if something is wrong](docs/runbooks/recovery.md) · [What it does, in detail](docs/specs/2026-12-23-rust-desktop-app.md)

## What it does

- **Library.** Import STL, STEP, 3MF, GLB and glTF files, or drop them on the window. Studio keeps the original and every version of your changes, so you can always go back. Projects have collections and tags, and can be searched.
- **Edit.** Move, turn, resize, copy and arrange parts on plates. Make parts from dimensions, text or a picture. Cut, drill, join, repair and simplify them. Give parts filaments, and paint them with a brush or from the picture that came with a model.
- **Check and measure.** **Check** finds overlapping parts, walls thinner than a printed line, and faces that hang in the air. **Measure** tells distances, hole widths and areas, exactly for CAD shapes.
- **Slice.** Turns a plate into a file for the printer, with how long it takes, what it needs and what it costs. Then you can look at it layer by layer in 3D.
- **Print.** Each printer has a queue. A print only starts after you've looked at the plate and the spool, and an order that may have reached the printer is never sent twice.
- **Filament.** Keeps account of your spools: what's left on each, what every print took and cost, and how much that is in a month or a year.
- **Find a model.** Searches six model sites with a search service of your choice, and remembers where a file came from. Meshy can make a model from words or a picture, for credits that you buy there.
- **Ask.** Say in your own words what should change. A language model of your choice suggests an edit, and you see what it does before you apply it.
- **Take it with you.** Export 3MF, STL, STEP and GLB files, or a whole project with all its versions. Back up the library to one file, and restore it on the other system.

Press Ctrl+K (⌘K on a Mac) to find anything you can do, and any project. **Settings** lists the other keys.

Nothing goes to a service until you turn it on with a key of your own. Keys are kept in the system's password store.

## What it can't do yet

- **Control a real printer.** A Bambu Lab P2S can be watched, but Studio can't send it anything, and that hasn't been tried with a real one yet. Printing works with a simulated printer.
- **Slice on a Mac.** On Windows it needs Bambu Studio 2.9.1.
- **Slice with several filaments or with supports.** A plate uses one filament. Paint and supports are kept in the project.

## Build it

Install [rustup](https://rustup.rs) and a C++ compiler. Then, from `rust/`:

```sh
cargo run              # start Studio
cargo test --locked    # run the tests
```

Set `STUDIO_DATA_FOLDER` to keep the library of a build you're trying out away from your own. Tests never reach a real printer or a paid service. Those that need Bambu Studio only run with `-- --ignored`.

| Folder in `rust/` | What's in it |
| --- | --- |
| `app` | The window |
| `crates/core` | The library on the drive: projects, versions, files, jobs and keys |
| `crates/mesh`, `crates/cad`, `crates/scene` | Shapes, and what's on the plates |
| `crates/import`, `crates/export`, `crates/edit`, `crates/inspect` | Reading, writing, changing and checking models |
| `crates/worker` | Runs risky work in a second copy of the app |
| `crates/slicer`, `crates/printer`, `crates/providers`, `crates/ops` | Bambu Studio, printers, services on the web, and backups |
| `packaging` | Makes the setup program and the disk image |
| `reference` | Test models, and what the earlier Python version made of them |
| `vendor` | Two libraries, copied and changed |

Studio began as a Python service with a web page. The Rust app replaced it on 2026-12-24, after a [match check](docs/match-check.md). [Licences](docs/licences.md) says what Studio is made with.
