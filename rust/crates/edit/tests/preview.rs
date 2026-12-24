//! Trying out an edit in the helper, and saving it.

use serde_json::json;
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use studio_core::{AssetId, Error, ProjectId, Store};
use studio_edit::{Edit, File, Preview, Side};
use studio_mesh::{Mesh, Unit};
use studio_scene::{Base, Recipe, Scene};
use studio_worker::{Limits, Worker};
use tempfile::TempDir;

struct Studio {
    store: Store,
    project: ProjectId,
    /// Last, because it can only be deleted once nothing in it is open.
    folder: TempDir,
}

impl Studio {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::open(folder.path()).unwrap();
        let blank = serde_json::to_value(Scene::<i64>::blank()).unwrap();
        // Another project's file, which no edit here may touch.
        let secret = store.stage(&mut &b"secret"[..], "other.stl", "mesh");
        let secret = secret.unwrap();
        let project = store.save(|changes| {
            assert_eq!(changes.add_asset(&secret)?.0, 1);
            changes.create_project("Parts", &blank, &json!({ "operation": "create" }))
        });
        Self {
            folder,
            store,
            project: project.unwrap(),
        }
    }

    fn scene(&self) -> (i64, Scene<i64>) {
        let version = self.store.project(self.project).unwrap().current_revision;
        let saved = self.store.revision(self.project, version).unwrap();
        (version, serde_json::from_value(saved.scene).unwrap())
    }

    fn preview(&self, edit: Edit) -> Result<Preview, Error> {
        self.preview_until(edit, || Ok(()))
    }

    fn preview_until(
        &self,
        edit: Edit,
        check: impl Fn() -> Result<(), Error>,
    ) -> Result<Preview, Error> {
        let worker = Worker {
            program: env!("CARGO_BIN_EXE_edit-worker-for-tests").into(),
            limits: Limits::default(),
        };
        Preview::make(&self.store, &worker, self.scene().1, edit, check)
    }

    fn save(&self, preview: &Preview) -> Scene<i64> {
        let version = self.scene().0;
        let saved = preview.save(&self.store, self.project, version).unwrap();
        assert_eq!(self.scene(), (version + 1, saved.scene.clone()));
        // The meshes it hands over are the ones that were saved.
        for (file, mesh) in &saved.meshes {
            let bytes = self.store.read_asset(AssetId(*file)).unwrap();
            assert_eq!(Mesh::from_stl(&bytes, Unit::Millimetre).unwrap(), **mesh);
        }
        saved.scene
    }

    fn files(&self) -> usize {
        fn count(folder: &Path) -> usize {
            let entries = fs::read_dir(folder).unwrap().map(Result::unwrap);
            let size = |entry: fs::DirEntry| match entry.file_type().unwrap().is_dir() {
                true => count(&entry.path()),
                false => 1,
            };
            entries.map(size).sum()
        }
        let folder = |name: &str| self.folder.path().join(name);
        assert_eq!(fs::read_dir(folder("work")).unwrap().count(), 0);
        count(&folder("incoming")) + count(&folder("assets"))
    }
}

fn block(name: &str) -> Edit {
    let size = [20.0, 20.0, 20.0];
    let [width, depth, height] = size;
    Edit::Create {
        recipe: Recipe::new(Base::Block {
            width,
            depth,
            height,
        }),
        name: Some(name.to_owned()),
        at: [0.0; 3],
        plate: "1".to_owned(),
    }
}

#[test]
fn trying_leaves_nothing_behind_and_saving_keeps_it_all() {
    let studio = Studio::new();
    let before = studio.files();
    let preview = studio.preview(block("Cube")).unwrap();
    assert_eq!(preview.changed(), [1]);
    assert_eq!((studio.files(), studio.scene().0), (before, 1));
    let scene = studio.save(&preview);
    assert_eq!(scene.objects[0].name, "Cube");
    assert_eq!(studio.files(), before + 1);

    // The next edit reads what the last one saved.
    let object = scene.objects[0].id;
    let cut = |height: f64| Edit::Cut {
        object,
        point: [0.0, 0.0, height],
        direction: [0.0, 0.0, 1.0],
        keep: Side::Both,
    };
    let preview = studio.preview(cut(5.0)).unwrap();
    let meshes = preview.scene.objects.iter();
    assert!(meshes.clone().all(|o| matches!(o.mesh, File::New(_))));
    assert_eq!((meshes.count(), preview.meshes.len()), (2, 2));
    assert_eq!(studio.scene(), (2, scene));
    let scene = studio.save(&preview);
    assert_eq!(scene.objects.len(), 2);

    // It was made from version 2, so it can't be saved over version 3.
    let late = preview.save(&studio.store, studio.project, 2);
    assert!(matches!(late, Err(Error::Stale { .. })));
    assert_eq!(studio.scene(), (3, scene));

    let missed = studio.preview(cut(500.0)).err().unwrap().to_string();
    assert!(missed.contains("doesn't go through"), "{missed}");
}

#[test]
fn an_answer_that_makes_no_sense_is_refused() {
    let studio = Studio::new();
    let before = studio.files();
    for (name, reason) in [
        ("points at another file", "answer that doesn't make sense"),
        ("is another kind of file", "answer that doesn't make sense"),
        ("says it's larger", "answer that doesn't make sense"),
        ("says it's lighter", "answer that doesn't make sense"),
        ("has no size", "size doesn't make sense"),
    ] {
        let refused = studio.preview(block(name)).err().unwrap().to_string();
        assert!(refused.contains(reason), "{name}: {refused}");
    }
    assert_eq!((studio.files(), studio.scene().0), (before, 1));
}

#[test]
fn stopping_ends_the_helper_at_once() {
    let studio = Studio::new();
    let started = Instant::now();
    let check = || {
        if started.elapsed() > Duration::from_millis(300) {
            return Err(Error::Cancelled);
        }
        Ok(())
    };
    let stopped = studio.preview_until(block("hangs"), check);
    assert!(matches!(stopped, Err(Error::Cancelled)));
    assert!(started.elapsed() < Duration::from_secs(5));
    // Its folder is gone, so the helper isn't using it any more.
    studio.files();
}
