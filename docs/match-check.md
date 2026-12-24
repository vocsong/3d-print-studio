# Match check: the Rust app against the Python version

The Rust app replaces the Python version once it does everything that one does. This lists every test file of the Python version, with the tests that check the same thing now, or why nothing has to. It was made on 2026-12-24 by going through all 77 files with backend tests, 53 with browser tests and 3 with unit tests, every route of the service and every edit in its catalogue.

Names of tests are after the file that they're in, which is under `rust/`.

## What was asked for

| ID | Asked for | How it's shown |
| --- | --- | --- |
| A1 | It installs and opens without Python, Node or a browser | The workflow **Package Studio** installs what it made on Windows and on a Mac, opens it while it only sees what every computer has, and removes it again |
| A2 | Imports match | 55 recorded models: `crates/import/tests/import.rs` `every_recorded_model_imports_as_in_python`, and the same for each format in `crates/mesh/tests` |
| A3 | Edits match, undo works, originals never change | 28 recorded edits and 178 recorded steps: `every_recorded_edit_matches_python` in `crates/mesh/tests/edits.rs`; `every_recorded_shape_matches_python`, `every_recorded_placement_matches_python` and `every_recorded_filament_change_matches_python` in `crates/edit/tests`; `crates/core/tests/store.rs` `undo_and_redo_walk_through_the_changes_and_survive_a_restart`, `stored_files_keep_their_bytes_and_damage_is_noticed` |
| A4 | The second of two edits of the same version is refused | `crates/core/tests/store.rs` `the_second_of_two_edits_from_one_revision_is_refused`, `many_edits_at_once_let_exactly_one_through` |
| A5 | Bambu Studio slices in a closed box, and what it makes is checked | `crates/slicer/tests/sandbox.rs`; `crates/slicer/src/archive.rs`; with the real Bambu Studio 2.9.1 `crates/slicer/tests/slicer.rs`, which is run by hand |
| A6 | Ending the program at any moment leaves all or nothing | `crates/core/tests/crash.rs`, `crates/ops/tests/crash.rs`, `crates/core/src/replace.rs` `an_exchange_that_was_interrupted_goes_on`, `crates/import/tests/import.rs` `a_worker_stops_when_the_app_is_gone`. An edit is only in memory until it's saved in one step |
| A7 | Printer rules hold, and an uncertain start is never sent again | `crates/printer/tests/printers.rs`, `crates/printer/tests/watching.rs` |
| A8 | Consent, cost and no second order | `crates/providers/tests/made.rs`, `crates/providers/tests/chat.rs`, `crates/providers/tests/search.rs` |
| A9 | A backup of one system restores on the other | `crates/ops/tests/backup.rs` `a_backup_from_the_other_system_is_restored`, with one made on Windows and one made on a Mac |
| A10 | No keys or codes in logs, exports, backups or reports | `crates/ops/tests/backup.rs` `no_key_is_in_a_backup`, `crates/ops/tests/report.rs` `a_report_says_nothing_about_the_user`. Exports are made from a project, which has no keys |
| A11 | Turning a model of 161,604 triangles stays smooth | `app/src/view/mod.rs` `turning_a_large_model_is_smooth`, run by hand: 0.6 ms per frame (95th percentile) on the owner's graphics card |
| A12 | The Mac mini, the P2S and live services | Not checked yet. That's for the owner, once they're there |

## Backend tests

| Python | Rust |
| --- | --- |
| `test_advanced_profile_review` | `crates/slicer/src/facts.rs` `plain_values_are_shown_and_others_are_not_guessed`; `crates/slicer/src/presets.rs` |
| `test_appended_preservation` | `crates/import/tests/import.rs` `a_file_can_be_added_to_a_project`; `crates/slicer/src/plan.rs` `what_the_print_leaves_out_is_said_first`; `app/tests/slice.rs` `what_the_print_leaves_out_has_to_be_agreed_with` |
| `test_backup_cleanup`, `test_backup_limits` | `crates/ops/tests/backup.rs`; `crates/ops/src/pack.rs`; `crates/core/src/lib.rs` `projects_from_before_the_library_are_kept`. There's no command line |
| `test_benchmark_slicer` | A tool for measuring, not a part of Studio. Its numbers were compared in `crates/slicer/tests/slicer.rs` `a_cube_is_sliced_as_in_python` |
| `test_completed_print_remap` | `app/tests/printers.rs` `anything_new_about_the_printer_means_looking_again`; `crates/printer/tests/printers.rs` `the_right_spool_has_to_be_there_until_the_end`, `a_damaged_file_is_noticed_before_anything_is_sent` |
| `test_completed_print_slice` | `app/tests/history.rs` `what_was_done_is_listed_with_a_way_back_to_it`; `app/tests/layers.rs` `a_slice_that_was_changed_is_refused`; `crates/printer/tests/printers.rs` `a_print_from_elsewhere_is_never_taken_for_ours` |
| `test_diagnostics` | `crates/ops/tests/report.rs`; `app/tests/settings.rs` `a_report_can_be_made_and_saved` |
| `test_edit_preview_recovery` | Not needed. Trying out an edit saves nothing, and an edit that's applied is a version: `crates/edit/tests/preview.rs` `trying_leaves_nothing_behind_and_saving_keeps_it_all` |
| `test_error_guidance` | Each message says what to do. `app/tests/window.rs` `a_file_that_cannot_be_used_is_explained_and_can_be_dismissed`; `crates/core/tests/store.rs` `a_failed_job_never_saves_text_from_other_libraries` |
| `test_event_retention` | Not needed. There's no service that sends events |
| `test_external` | `crates/providers/tests/pages.rs` `the_same_links_lead_to_a_model`; `crates/providers/tests/search.rs`; `crates/providers/tests/chat.rs`; `crates/providers/tests/made.rs`; `crates/ops/tests/backup.rs` `nothing_goes_on_by_itself_after_that` |
| `test_external_egress` | `crates/providers/src/public/tests.rs` |
| `test_fit_coupon` | `crates/edit/tests/shape.rs` `every_recorded_shape_matches_python`, `every_kind_of_part_starts_out_buildable_and_impossible_ones_are_refused` |
| `test_generated_print_workflow` | `app/tests/made.rs` `a_wish_becomes_a_part_of_the_right_size`; `crates/edit/tests/place.rs` `an_unknown_size_stays_until_it_is_accepted` |
| `test_geometry_edits` | `crates/edit/tests/shape.rs`; `crates/edit/tests/place.rs`; `crates/mesh/tests/edits.rs`; `crates/cad/tests/solids.rs` |
| `test_geometry_formats` | `crates/mesh/tests/stl.rs`; `crates/mesh/tests/gltf.rs`; `crates/mesh/tests/threemf.rs`; `crates/cad/tests/step.rs` |
| `test_interrupted_staging`, `test_interrupted_staging_process` | Not needed. What was half stored is deleted at every start: `crates/core/src/assets.rs` `oversized_and_empty_files_leave_nothing_behind`, `crates/core/tests/crash.rs` |
| `test_job_history` | `app/tests/history.rs` `a_long_history_comes_in_pieces` |
| `test_job_restart_limits` | `crates/core/tests/crash.rs` `a_job_that_keeps_stopping_the_app_is_not_retried_forever`; `crates/core/tests/store.rs` `closing_puts_the_running_job_back_without_using_up_an_attempt` |
| `test_library_pages` | `crates/core/tests/library.rs` |
| `test_local_slice_retry` | `app/tests/slice.rs` `a_slice_that_fails_says_why`; `app/tests/history.rs`. A slice that failed is tried again from its plate, where its settings can be seen first |
| `test_macos_launchagent_config` | Not needed. There's no service to start |
| `test_mesh_contact`, `test_mesh_coplanar`, `test_mesh_noncoplanar_contact`, `test_mesh_transverse` | `crates/inspect/src/relation.rs` `it_agrees_with_fractions_on_a_million_pairs`; `crates/inspect/src/surface.rs` |
| `test_mesh_placed_coplanar`, `test_mesh_placed_crossing`, `test_mesh_placed_noncoplanar` | `crates/inspect/src/relation.rs` `the_smallest_difference_counts`; `crates/inspect/src/surface.rs` `two_parts_in_each_others_way_are_found_where_they_stand`; `crates/inspect/tests/plate.rs` |
| `test_native_planar_face_receipts`, `test_native_planar_faces` | `crates/inspect/tests/exact.rs` `sizes_and_flat_sides_match_python`, `holes_and_roundings_have_the_sizes_they_were_made_with`. A measurement isn't saved, so there's nothing that could be out of date: `app/tests/measure.rs` `a_change_clears_what_was_measured` |
| `test_original_attribution` | `crates/import/tests/import.rs` `a_file_stays_with_where_it_is_from`; `app/tests/discover.rs` `a_model_from_the_web_stays_with_where_it_is_from` |
| `test_part_filament_assignment` | `app/tests/paint.rs` `filaments_are_added_changed_and_given_to_parts`; `crates/slicer/src/plan.rs` `everything_in_the_way_is_listed_at_once` |
| `test_print_archive` | `app/tests/history.rs` `print_files_from_elsewhere_are_kept_as_they_are`, `a_sliced_file_is_not_a_model` |
| `test_printability_contact`, `test_printability_coplanar`, `test_printability_noncoplanar_contact` | `crates/inspect/tests/inspect.rs` `it_finds_what_python_finds`; `crates/inspect/src/surface.rs` `pieces_that_cross_lie_on_each_other_or_touch_are_found` |
| `test_printability_horizontal_centroid` | `crates/inspect/tests/plate.rs` `a_face_hangs_as_far_as_nothing_is_below_it`, `a_face_that_nearly_is_level_hangs_too` |
| `test_printability_jobs`, `test_printability_mesh` | `crates/inspect/tests/inspect.rs`; `crates/inspect/tests/plate.rs`; `app/tests/checks.rs` |
| `test_printability_placed_coplanar`, `test_printability_placed_crossing`, `test_printability_placed_noncoplanar` | `crates/inspect/tests/plate.rs` `parts_in_each_other_overlap_even_if_no_surface_goes_through_another`, `blocks_overlap_or_touch_as_their_sizes_say` |
| `test_printability_profile` | `crates/slicer/src/facts.rs`; `app/tests/checks.rs` `thin_walls_and_loose_ends_are_found_where_they_are` |
| `test_printability_residual`, `test_printability_section_separation` | `crates/inspect/tests/inspect.rs` `it_finds_what_python_finds`; `crates/inspect/tests/plate.rs` `what_starts_in_the_air_is_found_where_it_starts` |
| `test_printer_p2s` | `crates/printer/src/p2s.rs`; `crates/printer/src/report.rs`; `crates/printer/tests/watching.rs`; `app/tests/p2s.rs` |
| `test_printer_workflows` | `crates/printer/tests/printers.rs`; `app/tests/printers.rs` |
| `test_progressive_search` | `crates/providers/tests/search.rs` `answers_show_as_they_come` |
| `test_queued_slice` | `crates/printer/tests/printers.rs` `the_queue_can_be_put_in_order`, `the_right_spool_has_to_be_there_until_the_end`, `a_damaged_file_is_noticed_before_anything_is_sent`; `app/tests/layers.rs` `a_slice_that_was_changed_is_refused` |
| `test_runtime_diagnostics`, `test_runtime_log_expiry` | `crates/ops/src/log.rs`; `crates/ops/tests/report.rs` |
| `test_service_timing` | Not needed. There's no service that could miss time while the computer sleeps, and old news from a printer never counts: `crates/printer/tests/printers.rs` `old_news_and_anything_new_mean_looking_again` |
| `test_slice_profile_review` | `crates/slicer/tests/slicer.rs` `what_cannot_be_sliced_says_why` |
| `test_slice_publication` | `crates/core/tests/store.rs` `a_job_that_fails_or_panics_saves_nothing_and_the_next_one_runs`; `crates/slicer/tests/slicer.rs` `a_slice_can_be_cancelled` |
| `test_slicer` | `crates/slicer/src/engine.rs`; `crates/slicer/src/presets.rs`; `crates/slicer/src/plan.rs`; `crates/slicer/src/run.rs`; `crates/slicer/src/toolpath.rs`; `crates/slicer/tests/slicer.rs` |
| `test_slicer_parity`, `test_slicer_parity_native` | `crates/slicer/src/archive.rs` `a_file_with_anything_wrong_is_refused`; `crates/slicer/tests/slicer.rs` `a_cube_is_sliced_as_in_python` |
| `test_slicer_bridge_overhang`, `test_slicer_colour`, `test_slicer_colour_reference`, `test_slicer_wall_count_probe`, `test_stock_quality_probe`, `test_stock_quality_worker`, `test_wall_calibration_worker` | Not needed. These were experiments with settings that Studio never offered |
| `test_solid_measurement` | `crates/inspect/tests/exact.rs`; `crates/cad/tests/solids.rs` `bounds_of_a_tilted_cylinder_match_python` |
| `test_source_attribution_privacy` | `crates/providers/tests/pages.rs` `notes_are_plain_words`; `crates/ops/src/project/tests.rs` |
| `test_staging_mount_linux`, `test_storage_mount_linux` | Not needed. Studio is for Windows and Macs |
| `test_state_maintenance` | Not needed. There's no command line that could work on a library in use: `crates/core/tests/store.rs` `a_second_app_cannot_open_the_same_folder` |
| `test_storage_cleanup`, `test_unregistered_assets` | `crates/core/src/unused.rs`; `app/tests/settings.rs` `files_that_nothing_uses_can_be_deleted` |
| `test_studio` | `crates/core/tests/store.rs`; `crates/import/tests/import.rs`; `crates/export/tests/export.rs`; `crates/ops/tests/backup.rs`. There's no login: the computer's account protects Studio |
| `test_texture_palette`, `test_texture_palette_workflow` | `crates/edit/tests/paint.rs` `painting_from_a_picture_says_how_much_it_did`; `app/tests/paint.rs` `colours_and_pictures_from_a_file_become_filaments` |

## Browser tests

| Python | Rust |
| --- | --- |
| `advanced-profile-review`, `prepare-review`, `prepare-slice-binding`, `prepare-bed-fit`, `prepare-findings` | `app/tests/slice.rs`; `app/tests/checks.rs`; `crates/slicer/src/plan.rs` |
| `appended-preservation` | `app/tests/slice.rs` `what_the_print_leaves_out_has_to_be_agreed_with` |
| `assistant-consent` | `app/tests/ask.rs`; `crates/providers/tests/chat.rs` `nothing_is_sent_that_the_user_did_not_agree_to` |
| `auth`, `event-resync`, `service-timing` | Not needed. There's no login and no service that a page has to keep up with |
| `completed-print-remap`, `completed-print-slice`, `queued-slice`, `maintenance` | `app/tests/printers.rs`; `app/tests/history.rs`; `app/tests/layers.rs` |
| `coplanar-contact`, `coplanar-overlap`, `noncoplanar-contact`, `placed-coplanar`, `placed-crossing`, `placed-noncoplanar`, `mesh-detail` | `app/tests/checks.rs` `what_is_found_is_listed_and_shown`, `a_part_in_another_one_overlaps_it_also_in_a_group`; `crates/inspect/src/surface.rs` |
| `horizontal-centroid`, `section-residual`, `section-separation` | `app/tests/checks.rs` `what_hangs_is_found_after_turning_and_next_to_a_loose_piece`, `thin_walls_and_loose_ends_are_found_where_they_are` |
| `diagnostics` | `app/tests/settings.rs` `a_report_can_be_made_and_saved` |
| `discover`, `discover-stream`, `original-attribution` | `app/tests/discover.rs`; `crates/providers/tests/search.rs` |
| `edit-preview-recovery` | Not needed. See `test_edit_preview_recovery` |
| `electricity-estimate` | `app/src/layers/costs.rs`; `app/tests/layers.rs` `prices_are_remembered` |
| `feature-layer-review`, `toolpath-preview` | `app/tests/layers.rs` `the_layers_show_what_is_going_to_be_printed`; `crates/slicer/src/layers.rs` `layers_are_listed_by_what_they_have` |
| `fit-coupon` | `app/tests/tools.rs` `a_part_is_made_from_dimensions_and_changed_later` |
| `generation-feedback`, `generation-review` | `app/tests/made.rs`; `crates/providers/tests/made.rs` `only_exactly_what_was_agreed_to_is_ordered` |
| `job-feedback`, `recovery-guidance` | `app/tests/window.rs` `a_file_that_cannot_be_used_is_explained_and_can_be_dismissed`; `app/src/text.rs` |
| `library-details`, `library-pages` | `app/tests/window.rs` `a_model_can_be_imported_tagged_found_and_opened_again_after_a_restart`; `crates/core/tests/library.rs` `details_are_tidied_and_never_overwrite_a_newer_change` |
| `local-slice-retry`, `slice-diagnostics` | `app/tests/slice.rs` `a_slice_that_fails_says_why`; `crates/slicer/src/run.rs` |
| `measure-face-area`, `measure-proxy`, `measure-solid`, `measure-solid-face` | `app/tests/measure.rs` |
| `native` | `crates/slicer/tests/slicer.rs`; `app/tests/slice.rs` `a_plate_is_sliced_and_the_file_is_kept`, both run by hand with the real Bambu Studio |
| `part-filament-assignment`, `texture-palette` | `app/tests/paint.rs` |
| `placement`, `workspace` | `app/tests/window.rs` `a_part_can_be_dragged_and_plates_keep_things_apart`, `parts_are_moved_resized_copied_and_undone` |
| `print-archive` | `app/tests/history.rs` `print_files_from_elsewhere_are_kept_as_they_are` |
| `repair-comparison` | `app/tests/tools.rs` `meshes_are_repaired_and_simplified` |
| `viewport-benchmark` | `app/src/view/mod.rs` `turning_a_large_model_is_smooth` |

## Unit tests

| Python version's web page | Rust |
| --- | --- |
| `electricity-estimate.test.mjs` | `app/src/layers/costs.rs` `costs_are_only_told_for_prices_that_are_known` |
| `layer-gap.test.mjs` | `crates/slicer/src/layers.rs` `only_a_line_without_anything_below_is_in_the_air`, `it_finds_what_comparing_every_pair_finds` |
| `toolpath-feature-ranges.test.mjs` | `crates/slicer/src/layers.rs` `layers_are_listed_by_what_they_have` |

## What's different on purpose

- There's no login, no service and no phone access. The spec settled that.
- Trying out an edit isn't in the history. Each edit that's applied is a version, and **Versions** leads back to it.
- Studio can't be operated from a command line.
- Slicing takes one filament for each plate, as before.
