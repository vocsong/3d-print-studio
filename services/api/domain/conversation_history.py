"""Owner-only metadata for conversational transfers; never a transcript or a retry queue."""

import sqlite3

from services.api.core import ApiError, insufficient_disk, is_disk_full, new_id, utcnow

MAX_RECEIPTS = 100
RECENT = 'ORDER BY sequence DESC'


def begin_transfer(db, workspace, project, revision, host, model, selected_count):
    receipt = new_id()
    try:
        with db.tx() as conn:
            conn.execute('''INSERT INTO conversation_transfers
                            (id, workspace_id, project_id, revision, provider_host, model, selected_count, outcome, attempted_at)
                            VALUES (?,?,?,?,?,?,?,'delivery_unconfirmed',?)''',
                         (receipt, workspace, project, revision, host, model, selected_count, utcnow()))
            conn.execute(f'''DELETE FROM conversation_transfers WHERE id IN
                         (SELECT id FROM conversation_transfers WHERE workspace_id=? {RECENT} LIMIT -1 OFFSET ?)''',
                         (workspace, MAX_RECEIPTS))
    except sqlite3.Error as exc:
        if is_disk_full(exc):
            raise insufficient_disk() from None
        raise ApiError('AI_TRANSFER_RECORD_UNAVAILABLE', 'No request was sent. Check local storage and try again.', 503) from None
    return receipt


def provider_replied(db, workspace, receipt):
    try:
        with db.tx() as conn:
            # A concurrent owner clear wins: never recreate a receipt or retry a provider call.
            conn.execute("UPDATE conversation_transfers SET outcome='provider_replied' WHERE workspace_id=? AND id=?",
                         (workspace, receipt))
    except sqlite3.Error:
        # A committed pre-dispatch record still shows that delivery is unconfirmed.
        pass


def list_transfers(db, workspace):
    with db.read() as conn:
        rows = conn.execute(f'SELECT * FROM conversation_transfers WHERE workspace_id=? {RECENT} LIMIT ?',
                            (workspace, MAX_RECEIPTS)).fetchall()
    return [{'id': row['id'], 'projectId': row['project_id'], 'revision': row['revision'], 'providerHost': row['provider_host'],
             'model': row['model'], 'selectedObjectCount': row['selected_count'], 'outcome': row['outcome'],
             'attemptedAt': row['attempted_at'], 'purpose': 'edit_proposal',
             'dataCategories': ['prompt', 'revision_number', 'selected_geometry_summary', 'operation_schemas']}
            for row in rows]


def clear_transfers(db, workspace):
    with db.tx() as conn:
        conn.execute('DELETE FROM conversation_transfers WHERE workspace_id=?', (workspace,))
