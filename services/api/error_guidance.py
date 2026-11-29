"""Operator guidance for public faults, separate from durable error receipts."""

_REVIEW_FIRST = ('Review the current state and any saved receipt before taking another action. '
                 'If the outcome is unclear, do not retry.')
_PROFILE = 'Open Prepare and review the installed, approved profile for this plate before requesting a new slice.'
_ANNOTATIONS = 'Review the annotations in Workspace and resolve missing or unsupported face mappings before slicing.'
_RESELECT = 'Select the faces or objects again on the current geometry revision.'
_PROVIDER_SHAPE = 'Check for an existing task, then review provider compatibility in Settings → Diagnostics. Use an assisted workflow where available.'
_EXPIRED_FILES = 'Check the existing provider task and any retained files. Do not approve another task just to retrieve an expired link.'
_RESOURCES = 'Review Settings → Diagnostics and check the input and available resources before starting another local job.'
_FRESH_PRINTER = 'Open Printer and wait for a fresh, verified observation before reviewing or taking another action.'
_PRIOR_START = 'Check the saved attempt in Printer and inspect the printer and plate. Reconcile the outcome before requesting another start.'
_PRIOR_CONTROL = 'Check the action receipt and the originally targeted job in Printer. Do not repeat the command while its outcome is unclear.'
_PAID_TASK = 'Check Generation jobs and the provider’s task history. Resolve any unknown submission before approving another task.'
_SPACE = ('Free space on Studio’s state volume, then check the saved receipt. '
          'Do not repeat an operation with an unclear outcome.')

# Match only canonical codes; provider text, field values, paths and fault details
# never form part of recovery guidance. These are directions, not action grants.
_ACTIONS = {
    'SIGNIN_REQUIRED': 'Sign in as the workspace owner.',
    'INVALID_CREDENTIALS': 'Check your owner name and password before signing in again.',
    'INVALID_REQUEST': 'Correct the fields shown by Studio and review the request before submitting it again.',
    'UNSUPPORTED_FORMAT': 'Choose an editable STL, STEP, 3MF, or self-contained GLB/glTF file.',
    'PRINT_ARCHIVE_REQUIRED': 'Open History → Print file archive to keep the original file. It will not be used for printing.',
    'UNSUPPORTED_ARCHIVE_FORMAT': 'Choose an existing .gcode or .gcode.3mf file for the archive, or open editable geometry in Workspace.',
    'UNSUPPORTED_MODEL_URL': 'Use a recognized model-page link, or import an editable file you already obtained with permission.',
    'UPLOAD_LIMIT': 'Use a smaller file or reduce the request to the documented limit.',
    'GEOMETRY_INVALID': 'Inspect the original for incomplete or invalid geometry, then export a corrected copy.',
    'INVALID_GEOMETRY': 'Open the current project and check the objects on the selected plate before running another review.',
    'invalid_geometry': 'Review the selected plate in Prepare and correct the invalid geometry before slicing again.',
    'geometry_diagnostic': 'Review the slicer refusal and correct any invalid or omitted geometry in Workspace.',
    'STALE_PROJECT_REVISION': 'Open the latest project revision and review the changed geometry before preparing a new request.',
    'STALE_GEOMETRY_SELECTION': _RESELECT,
    'STALE_SELECTION': _RESELECT,
    'STALE_SOLID_REVISION': _RESELECT,
    'SOLID_BOUNDS_UNAVAILABLE': 'Select one supported imported STEP solid in Workspace, or choose the mesh measurement instead.',
    'PLANAR_FACE_UNAVAILABLE': 'Choose a supported STEP solid and placement, or use a separate mesh measurement.',
    'PLANAR_FACE_INVENTORY_REQUIRED': 'List planar faces on the current STEP solid, then choose a face from that list.',
    'UNSUPPORTED_PRINT_ANNOTATIONS': _ANNOTATIONS,
    'PRESERVATION_REVIEW_REQUIRED': 'Review the preservation warnings in Prepare before choosing geometry-only slicing.',
    'PROFILE_UNAVAILABLE': _PROFILE,
    'SLICE_PROFILE_CHANGED': _PROFILE,
    'PRINTABILITY_PROFILE_CHANGED': 'Reopen Prepare and review the current profile and plate before requesting another mesh review.',
    'PROFILE_MATERIAL_MISMATCH': 'In Prepare, select a profile that matches the intended logical filament for the whole plate.',
    'MULTI_MATERIAL_UNVERIFIED': 'Check the selected plate’s logical filaments. Use a verified single-material setup or a compatible external workflow.',
    'profile_changed': _PROFILE,
    'profile_unapproved': _PROFILE,
    'profile_missing': _PROFILE,
    'profile_invalid': _PROFILE,
    'profile_cycle': _PROFILE,
    'engine_unverified': _PROFILE,
    'NOZZLE_MISMATCH': 'Check the installed nozzle in person and choose a matching, approved slice profile in Prepare.',
    'BUILD_PLATE_MISMATCH': 'Check the installed plate in person and choose a matching, approved slice profile in Prepare.',
    'MATERIAL_MISMATCH': 'Refresh the AMS inventory and review the spool material and mapping before preparing another intent.',
    'INVENTORY_CHANGED': 'Review the current AMS inventory before choosing a new tray mapping and preflight.',
    'PROVIDER_NOT_CONNECTED': 'Open Settings and check whether this provider is enabled and connected.',
    'PROVIDER_SECRET_UNAVAILABLE': 'Open Settings and check the connection and secret store. Do not put a key in a prompt or support report.',
    'PROVIDER_AUTH_FAILED': 'Review the provider connection in Settings and update the key there if needed.',
    'AI_MODEL_NOT_AVAILABLE': 'Review the models available to the configured provider account in Settings.',
    'PROVIDER_PERMISSION_DENIED': 'Check the account’s permissions with the provider. Use an assisted import only if you have access to the file.',
    'PROVIDER_RATE_LIMITED': 'Wait for the provider’s rate limit to reset. Check for an existing task before approving any new work.',
    'PROVIDER_PAYMENT_REQUIRED': 'Review the provider’s billing or access requirements. Studio will not purchase or approve anything for you.',
    'PROVIDER_SCHEMA_CHANGED': _PROVIDER_SHAPE,
    'PROVIDER_RESPONSE_INVALID': _PROVIDER_SHAPE,
    'PROVIDER_RESPONSE_TOO_LARGE': _PROVIDER_SHAPE,
    'GENERATION_PREVIEW_UNAVAILABLE': 'Check Generation jobs for a retained, eligible preview from the same provider account.',
    'GENERATION_ESTIMATE_STALE': 'Check Generation jobs for an existing request, then review a current credit estimate before any new approval.',
    'ESTIMATE_APPROVAL_MISMATCH': 'Check Generation jobs for an existing request and review the exact estimate before approving new work.',
    'GENERATION_SUBMISSION_UNKNOWN': _PAID_TASK,
    'GENERATION_ARTIFACT_EXPIRED': _EXPIRED_FILES,
    'GENERATION_RETENTION_WINDOW_ELAPSED': _EXPIRED_FILES,
    'GENERATION_RESTORE_HOLD': 'Reconcile the restored Generation jobs against the provider’s task history before reviewing the restore hold.',
    'INSUFFICIENT_DISK': _SPACE,
    'WORKER_INTERRUPTED': 'Review Settings → Diagnostics and restore stable local service before starting another computation.',
    'WORKER_CRASH': _RESOURCES,
    'WORKER_TIMEOUT': _RESOURCES,
    'WORKER_MEMORY': _RESOURCES,
    'WORKER_FAILED': 'Review Settings → Diagnostics and inspect the saved inputs before starting another local job.',
    'PRINTER_STATUS_STALE': _FRESH_PRINTER,
    'PRINTER_EXECUTION_UNKNOWN': _FRESH_PRINTER,
    'PRINTER_IDENTITY_UNVERIFIED': _FRESH_PRINTER,
    'PRINTER_CHANNEL_UNAVAILABLE': 'Check the required channel and wait for fresh status in Printer. Review any saved attempt or action before continuing.',
    'PRINTER_STORAGE_FULL': 'Check the printer’s storage and the saved attempt, then review current readiness before another preflight.',
    'PRINTER_TARGET_CHANGED': 'Open Printer and review the current job and execution state. Do not send the old command to a new target.',
    'UPLOAD_VERIFICATION_FAILED': 'Inspect the saved attempt and check the printer’s storage and transfer status. Do not start from an unverified upload.',
    'PRINTER_START_UNRESOLVED': _PRIOR_START,
    'PRINTER_CONTROL_UNRESOLVED': _PRIOR_CONTROL,
    'RECONCILIATION_CONFIRMATION_REQUIRED': _PRIOR_START,
    'INTENT_ALREADY_SUBMITTED': _PRIOR_START,
    'PRINTER_MAINTENANCE_HOLD': 'Resume the saved maintenance session in Printer and verify the return to LAN before reviewing its hold.',
    'PRINTER_RESTORE_HOLD': 'Inspect the printer and reconcile its saved attempts before reviewing the restore hold in Printer.',
    'PRINTER_CAPABILITY_UNVERIFIED': 'Review printer identity, firmware and supported capabilities in Settings → Diagnostics. Leave unverified actions disabled.',
    'PRINT_NOT_READY': 'Check the build plate and installed materials in person before reviewing readiness again.',
    'PREFLIGHT_EXPIRED': 'Check Printer for a recorded attempt, then review fresh readiness and mapping before any new preflight.',
    'SERVICE_NOT_READY': 'Check that the local Studio service is running before reopening the current view and reviewing any saved receipt.',
}


def next_action(code: object) -> str:
    return _ACTIONS.get(code, _REVIEW_FIRST) if isinstance(code, str) else _REVIEW_FIRST


def present_error(error: dict, *, job_kind: str | None = None, slice_retry_id: str | None = None) -> dict:
    """Return a new public view; never trust or update action text in a saved error."""
    code = error.get('code')
    action = next_action(code)
    if code == 'GEOMETRY_INVALID' and job_kind == 'edit':
        action = 'Reopen Workspace and review the operation inputs and selected geometry before making a new preview.'
    if code == 'INSUFFICIENT_DISK' and job_kind == 'slice' and error.get('retryable') is True:
        if slice_retry_id:
            action = 'Free space on Studio’s state volume and review the existing retry in History. Do not submit another retry for this failure.'
        else:
            action = 'Free space on Studio’s state volume. If History offers Retry local slice, review that action before using it.'
    return {**error, 'nextAction': action}
