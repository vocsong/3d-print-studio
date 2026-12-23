//! The real program reading a model file for itself.

use std::fs;
use studio_core::{JobState, Store};
use studio_import::{import, queue_import, save_import};
use studio_mesh::Unit;
use studio_reference::repository;
use studio_worker::{Limits, Worker};

#[test]
fn the_app_reads_models_in_a_second_copy_of_itself() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let worker = Worker {
        program: env!("CARGO_BIN_EXE_vocs-3d-studio").into(),
        limits: Limits::default(),
    };
    for name in ["solid-bounds-cylinder.step", "part-assignment.3mf"] {
        let path = repository().join("tests/fixtures").join(name);
        let mut file = fs::File::open(path).unwrap();
        queue_import(&store, &mut file, name, Unit::Millimetre, None).unwrap();
        let job = store.run_next_job(|job| import(&store, job, &worker), save_import);
        let job = job.unwrap().unwrap();
        assert_eq!(job.state, JobState::Completed, "{name}: {:?}", job.error);
    }
    let titles: Vec<_> = store
        .projects()
        .unwrap()
        .into_iter()
        .map(|p| p.title)
        .collect();
    assert_eq!(titles, ["part-assignment", "solid-bounds-cylinder"]);
}
