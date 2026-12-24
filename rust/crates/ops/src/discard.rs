//! Deleting what the user doesn't want any more: projects in the bin, and files that old work left
//! behind. What was printed stays in the history, because that's about the printer.

use crate::{Check, project::files_of, refuse};
use std::collections::{BTreeMap, BTreeSet};
use studio_core::{Amount, AssetId, Changes, Error, Job, JobState, Past, ProjectId, Store};
use studio_import::{IMPORT, import_links};
use studio_printer::records::still_needed;
use studio_scene::Scene;
use studio_slicer::{SLICE, slice_request, slice_result};

#[cfg(test)]
mod tests;

fn files_in(version: Past) -> Result<BTreeSet<i64>, Error> {
    let scene: Scene<i64> = serde_json::from_value(version.scene)?;
    Ok(files_of(&scene).into_iter().map(|(file, _)| file).collect())
}

/// Deletes projects that are in the bin, with all their versions and files, and what was sliced from
/// them. It's all of them or none. Returns how much room that made.
pub fn delete_projects(
    store: &Store,
    ids: &[ProjectId],
    check: Check<'_>,
) -> Result<Amount, Error> {
    // A file only belongs to one project. But what's deleted doesn't come back, so this looks.
    let mut others = BTreeSet::new();
    for other in store.projects()? {
        if !ids.contains(&other.id) {
            for version in store.past(other.id)? {
                check()?;
                others.append(&mut files_in(version)?);
            }
        }
    }
    store.save(|changes| {
        let needed = still_needed(changes)?;
        let mut files = BTreeSet::new();
        for id in ids {
            let title = changes.project(*id)?.title;
            for version in changes.past(*id)? {
                check()?;
                // One that can't be read doesn't keep the project here for good.
                files.append(&mut files_in(version).unwrap_or_default());
            }
            changes.delete_project(*id)?;
            for (job, file) in jobs_of(changes, *id)? {
                if job.is_unfinished() {
                    return Err(refuse(&format!(
                        "{title} is still being imported or sliced. Wait for that, or cancel it."
                    )));
                }
                if job.kind == SLICE && needed.contains(&job.id) {
                    return Err(refuse(&format!(
                        "A print of {title} is waiting or going on. It has to be over first, or \
                         taken out of the queue."
                    )));
                }
                files.extend(file.map(|file| file.0));
                changes.delete_job(job.id)?;
            }
        }
        for file in files.difference(&others) {
            changes.delete_asset(AssetId(*file))?;
        }
        Ok(())
    })?;
    store.delete_unused()
}

/// The imports and slices of a project, each with the file that it brought or made.
fn jobs_of(changes: &Changes<'_>, id: ProjectId) -> Result<Vec<(Job, Option<AssetId>)>, Error> {
    let mut found = Vec::new();
    for job in changes.jobs(IMPORT)? {
        let (file, project) = import_links(&job)?;
        if project == Some(id) {
            found.push((job, Some(file)));
        }
    }
    for job in changes.jobs(SLICE)? {
        if slice_request(&job)?.project == id.0 {
            let file = slice_result(&job).ok().map(|slice| AssetId(slice.file));
            found.push((job, file));
        }
    }
    Ok(found)
}

/// Jobs that ended before this day, such as `2026-12-24`, each with a file that only this job has:
/// what it sliced, or what it couldn't import.
fn old_work(changes: &Changes<'_>, before: &str) -> Result<Vec<(Job, AssetId)>, Error> {
    let needed = still_needed(changes)?;
    let mut found = Vec::new();
    for job in changes.jobs(SLICE)? {
        let done = job.state == JobState::Completed && !needed.contains(&job.id);
        if done && job.updated_at[..] < *before {
            let file = AssetId(slice_result(&job)?.file);
            found.push((job, file));
        }
    }
    for job in changes.jobs(IMPORT)? {
        let failed = matches!(job.state, JobState::Failed | JobState::Cancelled);
        if failed && job.updated_at[..] < *before {
            let (file, _) = import_links(&job)?;
            found.push((job, file));
        }
    }
    Ok(found)
}

/// How much [`delete_old_work`] would delete.
pub fn count_old_work(store: &Store, before: &str) -> Result<Amount, Error> {
    let mut sizes = BTreeMap::new();
    // This changes nothing. But everything has to be from the same moment.
    store.save(|changes| {
        for (_, file) in old_work(changes, before)? {
            let file = changes.asset(file)?;
            sizes.insert(file.sha256, file.size);
        }
        Ok(())
    })?;
    Ok(Amount {
        files: sizes.len(),
        bytes: sizes.values().sum(),
    })
}

/// Deletes files that were sliced or couldn't be imported before this day, and their entries in the
/// history. What a printer still waits for stays.
pub fn delete_old_work(store: &Store, before: &str) -> Result<Amount, Error> {
    store.save(|changes| {
        for (job, file) in old_work(changes, before)? {
            changes.delete_job(job.id)?;
            changes.delete_asset(file)?;
        }
        Ok(())
    })?;
    store.delete_unused()
}
