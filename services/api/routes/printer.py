"""Authenticated printer routes. No device payloads or credentials cross this boundary."""

from typing import Annotated

from fastapi import APIRouter, Query, Request, Response
from fastapi.exceptions import RequestValidationError
from fastapi.routing import APIRoute

from services.api.core import ApiError
from services.api.domain.printer import build_printer as build_printer
from services.api.domain.printer_types import (
    ActionInput, CompletedSliceReview, Confirmations, ConnectionInput, ControlResolution, Id, IntentInput,
    MaintenanceInput, MaintenanceStep, QueuedSliceReview, QueueInput, ReadinessInput, ReconcileInput,
    RestoreRelease, ResultInput, Setup, SubmitInput,
)


class PrivatePrinterRoute(APIRoute):
    def get_route_handler(self):
        handle = super().get_route_handler()

        async def safe(request):
            try:
                return await handle(request)
            except RequestValidationError:
                # Neither invalid credential/token values nor user-defined field names belong in a response/log.
                raise ApiError('INVALID_PRINTER_REQUEST', 'Check the printer request fields and try again.', 422) from None

        return safe


router = APIRouter(prefix='/api/v1', tags=['printer'], route_class=PrivatePrinterRoute)


def _runtime(request):
    return request.app.state.printer


def _scope(request):
    return request.state.workspace_id


def _cid(request):
    return request.state.correlation_id


@router.get('/printers')
def list_printers(request: Request):
    return _runtime(request).list_printers(_scope(request))


@router.post('/printers', status_code=201)
def setup(request: Request, body: Setup):
    return _runtime(request).setup(_scope(request), body, _cid(request))


@router.get('/printers/{printer_id}')
def printer(request: Request, printer_id: str):
    return _runtime(request).get_printer(_scope(request), printer_id)


@router.put('/printers/{printer_id}/connection')
def connection(request: Request, printer_id: str, body: ConnectionInput):
    return _runtime(request).replace_connection(_scope(request), printer_id, body, _cid(request))


@router.put('/printers/{printer_id}/readiness')
def readiness(request: Request, printer_id: str, body: ReadinessInput):
    return _runtime(request).record_readiness(_scope(request), printer_id, body, _cid(request))


@router.get('/printers/{printer_id}/queue')
def queue(request: Request, printer_id: str):
    return _runtime(request).get_queue(_scope(request), printer_id)


@router.put('/printers/{printer_id}/queue')
def queue_order(request: Request, printer_id: str, body: QueueInput):
    return _runtime(request).set_queue(_scope(request), printer_id, body, _cid(request))


@router.get('/printers/{printer_id}/history')
def history(request: Request, printer_id: str, limit: Annotated[int, Query(ge=1, le=200)] = 50):
    return _runtime(request).history(_scope(request), printer_id, limit)


@router.get('/printers/{printer_id}/history/{job_id}/slice', response_model=CompletedSliceReview)
def completed_slice_review(request: Request, printer_id: Id, job_id: Id):
    return _runtime(request).get_completed_slice(_scope(request), printer_id, job_id)


@router.post('/printers/{printer_id}/history/{job_id}/result')
def result(request: Request, printer_id: str, job_id: str, body: ResultInput):
    return _runtime(request).record_result(_scope(request), printer_id, job_id, body, _cid(request))


@router.post('/print-intents', status_code=201)
def create_intent(request: Request, body: IntentInput):
    return _runtime(request).create_intent(_scope(request), body, _cid(request))


@router.get('/print-intents/{intent_id}')
def intent(request: Request, intent_id: str):
    return _runtime(request).get_intent(_scope(request), intent_id)


@router.get('/print-intents/{intent_id}/slice', response_model=QueuedSliceReview)
def queued_slice_review(request: Request, intent_id: str):
    return _runtime(request).get_queued_slice(_scope(request), intent_id)


@router.post('/print-intents/{intent_id}/preflight')
def preflight(request: Request, intent_id: str, body: Confirmations):
    return _runtime(request).preflight(_scope(request), intent_id, body, _cid(request))


@router.post('/print-intents/{intent_id}/submit', status_code=202)
def submit(request: Request, intent_id: str, body: SubmitInput):
    return _runtime(request).submit(_scope(request), intent_id, body, request.headers.get('Idempotency-Key'), _cid(request))


@router.get('/attempts/{attempt_id}')
def attempt(request: Request, attempt_id: str):
    return _runtime(request).get_attempt(_scope(request), attempt_id)


@router.post('/attempts/{attempt_id}/reconcile')
def reconcile(request: Request, attempt_id: str, body: ReconcileInput):
    return _runtime(request).reconcile_start(_scope(request), attempt_id, body, _cid(request))


@router.post('/printers/{printer_id}/job-actions', status_code=202)
def job_action(request: Request, printer_id: str, body: ActionInput):
    return _runtime(request).submit_action(_scope(request), printer_id, body, request.headers.get('Idempotency-Key'), _cid(request))


@router.get('/job-actions/{action_id}')
def get_action(request: Request, action_id: str):
    return _runtime(request).get_action(_scope(request), action_id)


@router.post('/job-actions/{action_id}/reconcile')
def reconcile_action(request: Request, action_id: str, body: ControlResolution):
    return _runtime(request).reconcile_action(_scope(request), action_id, body)


@router.post('/printers/{printer_id}/maintenance')
def begin_maintenance(request: Request, printer_id: str, body: MaintenanceInput):
    return _runtime(request).begin_maintenance(_scope(request), printer_id, body, _cid(request))


@router.get('/maintenance/{maintenance_id}')
def maintenance(request: Request, maintenance_id: str):
    return _runtime(request).get_maintenance(_scope(request), maintenance_id)


@router.post('/maintenance/{maintenance_id}/steps')
def maintenance_step(request: Request, maintenance_id: str, body: MaintenanceStep):
    return _runtime(request).maintenance_step(_scope(request), maintenance_id, body, _cid(request))


@router.post('/printers/{printer_id}/restore-hold/release')
def release_restore(request: Request, printer_id: str, body: RestoreRelease):
    return _runtime(request).release_restore_hold(_scope(request), printer_id, body, _cid(request))


@router.post('/printers/{printer_id}/camera-session', status_code=201)
def camera_session(request: Request, printer_id: str):
    return _runtime(request).camera_session(_scope(request), printer_id)


@router.get('/printers/{printer_id}/camera-session/{session_id}')
def camera_frame(request: Request, printer_id: str, session_id: str):
    frame = _runtime(request).camera_frame(_scope(request), printer_id, session_id)
    return Response(frame, media_type='image/svg+xml', headers={
        'Cache-Control': 'no-store', 'Content-Security-Policy': "default-src 'none'; sandbox", 'X-Content-Type-Options': 'nosniff',
    })
