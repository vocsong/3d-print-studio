"""Meshy OpenAPI subset verified against the published docs. No account usage API."""

import base64
import re
import struct
from dataclasses import dataclass
from hashlib import sha256

from services.api.adapters.sources.egress import ExternalFailure
from services.api.core import file_hash

API_HOST = 'api.meshy.ai'
ASSET_HOST = 'assets.meshy.ai'
PRICING_VERSION = 'meshy-api-2026-11-28-v1'
PRICING_URL = 'https://docs.meshy.ai/en/api/pricing'
CHECKED = '2026-11-28'
# Standard geometry, default texture model, 2K textures; pinned names, never the drifting `latest` alias.
GENERATION_MODELS = {'meshy-7.1': (20, 30), 'meshy-6': (20, 30), 'meshy-6-lite': (5, 15)}
REFINE_MODELS = ('meshy-6', 'meshy-6-lite')
IMAGE_MAX = 10 * 1024 * 1024
MODEL_MAX = 100 * 1024 * 1024
PREVIEW_MAX = 16 * 1024 * 1024
_TASK_ID = re.compile(r'[A-Za-z0-9][A-Za-z0-9_-]{0,127}')
_TEXTURES = ('base_color', 'metallic', 'normal', 'roughness', 'emission')


def cost(request):
    if request['kind'] == 'refine':
        credits = 10
    else:
        credits = GENERATION_MODELS[request['model']][int(request['kind'] == 'image' and request['texture'])]
    return {'credits': credits, 'currency': 'credits', 'pricingVersion': PRICING_VERSION, 'source': PRICING_URL,
            'checkedAt': CHECKED, 'model': request['model'], 'kind': request['kind'], 'texture': request['texture'],
            'options': {'targetFormats': ['glb'], 'textureResolution': '2k' if request['texture'] else None},
            'note': 'Published credit estimate, not a provider quote. Pricing may change; no currency conversion.'}


def _dimensions(data):
    if (len(data) >= 33 and data.startswith(b'\x89PNG\r\n\x1a\n\0\0\0\rIHDR')
            and data[-12:] == b'\0\0\0\0IEND\xaeB`\x82'):
        return ('png', 'image/png', *struct.unpack('>II', data[16:24]))
    if data.startswith(b'\xff\xd8\xff') and data.endswith(b'\xff\xd9'):
        # Bounded scan of JPEG header segments; no image decoding in the API worker.
        pos = 2
        for _ in range(512):
            if pos + 4 > len(data) or data[pos] != 255:
                break
            if data[pos + 1] == 255:
                pos += 1
                continue
            marker = data[pos + 1]
            size = int.from_bytes(data[pos + 2:pos + 4], 'big')
            if size < 2 or pos + 2 + size > len(data) or marker in (0xda, 0xd9):
                break
            if marker in (0xc0, 0xc1, 0xc2) and size >= 8:
                height, width = struct.unpack_from('>HH', data, pos + 5)
                return 'jpg', 'image/jpeg', width, height
            pos += 2 + size
    raise ExternalFailure('GENERATION_IMAGE_INVALID')


def image_bytes(path, *, maximum=IMAGE_MAX, minimum_dim=32):
    with path.open('rb') as file:
        data = file.read(maximum + 1)
    if len(data) > maximum:
        raise ExternalFailure('GENERATION_IMAGE_TOO_LARGE')
    ext, mime, width, height = _dimensions(data)
    if not (minimum_dim <= width <= 8192 and minimum_dim <= height <= 8192 and width * height <= 32_000_000):
        raise ExternalFailure('GENERATION_IMAGE_INVALID')
    return ext, mime, data


def checked_asset(path, role):
    if role == 'model':
        # Structural safety only. The isolated project importer performs full geometry validation.
        from services.workers.geometry._core import GeometryError
        from services.workers.geometry._gltf import glb_container

        try:
            with path.open('rb') as file:
                data = file.read(MODEL_MAX + 1)
            if len(data) > MODEL_MAX:
                raise ExternalFailure('PROVIDER_RESPONSE_TOO_LARGE')
            glb_container(data)
        except (GeometryError, RecursionError, ValueError):
            raise ExternalFailure('GENERATION_MODEL_INVALID') from None
        return 'glb', 'model/gltf-binary', file_hash(path)
    try:
        ext, mime, _ = image_bytes(path, maximum=PREVIEW_MAX, minimum_dim=1)
    except ExternalFailure:
        raise ExternalFailure('GENERATION_PREVIEW_INVALID') from None
    return ext, mime, file_hash(path)


@dataclass(frozen=True)
class Task:
    status: str
    progress: int | None
    actual: int | None
    finished_at: int | None
    expires_at: int | None
    body: dict
    retry_after: int | None


class Meshy:
    def __init__(self, transport):
        self.transport = transport

    @staticmethod
    def _endpoint(kind):
        return 'https://' + API_HOST + ('/openapi/v1/image-to-3d' if kind == 'image' else '/openapi/v2/text-to-3d')

    @staticmethod
    def prepare(request, *, image_path=None, preview_task_id=None):
        kind = request['kind']
        payload = {'ai_model': request['model'], 'target_formats': ['glb']}
        if kind == 'text':
            return {**payload, 'mode': 'preview', 'prompt': request['prompt'], 'moderation': True}
        if kind == 'refine':
            return {**payload, 'mode': 'refine', 'preview_task_id': preview_task_id, 'texture_resolution': '2k'}
        _, mime, data = image_bytes(image_path)
        if sha256(data).hexdigest() != request['imageSha256']:
            raise ExternalFailure('GENERATION_INPUT_CHANGED')
        return {**payload, 'image_url': f'data:{mime};base64,' + base64.b64encode(data).decode('ascii'),
                'should_texture': request['texture'], 'moderation': True,
                **({'texture_resolution': '2k'} if request['texture'] else {})}

    def submit(self, kind, payload, key):
        body, _ = self.transport.json('POST', self._endpoint(kind), hosts={API_HOST},
                                      headers={'Authorization': f'Bearer {key}'}, payload=payload, timeout=20)
        task_id = body.get('result') if isinstance(body, dict) else None
        if not isinstance(task_id, str) or not _TASK_ID.fullmatch(task_id) or key in task_id:
            raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
        return task_id

    def inspect(self, kind, task_id, key):
        if not _TASK_ID.fullmatch(task_id):
            raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
        body, retry = self.transport.json('GET', f'{self._endpoint(kind)}/{task_id}', hosts={API_HOST},
                                          headers={'Authorization': f'Bearer {key}'}, timeout=8)
        if (not isinstance(body, dict) or body.get('id') != task_id
                or body.get('status') not in ('PENDING', 'IN_PROGRESS', 'SUCCEEDED', 'FAILED', 'CANCELED')):
            raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
        values = []
        for field, minimum, maximum in (('progress', 0, 100), ('consumed_credits', 0, 1_000_000),
                                         ('finished_at', 1, 9_999_999_999_999), ('expires_at', 1, 9_999_999_999_999)):
            value = body.get(field)
            values.append(value if type(value) is int and minimum <= value <= maximum else None)
        return Task(body['status'], *values, body, retry)

    @staticmethod
    def outputs(task, textured):
        body = task.body
        models = body.get('model_urls')
        if not isinstance(models, dict) or not isinstance(models.get('glb'), str) or not models['glb']:
            raise ExternalFailure('GENERATION_MODEL_MISSING')
        result = [('model', models['glb'])]
        for field, role in (('thumbnail_url', 'thumbnail'), ('alpha_thumbnail_url', 'alpha_thumbnail')):
            if body.get(field):
                result.append((role, body[field]))
        textures = body.get('texture_urls', [])
        if not isinstance(textures, list) or len(textures) > 3 or any(not isinstance(row, dict) for row in textures):
            raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
        if textured and not any(row.get('base_color') for row in textures):
            raise ExternalFailure('GENERATION_TEXTURE_MISSING')
        for i, row in enumerate(textures):
            for texture in _TEXTURES:
                if row.get(texture):
                    result.append((f'texture_{i}_{texture}', row[texture]))
        if any(not isinstance(url, str) for _, url in result):
            raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
        return result

    def download(self, role, url, path):
        self.transport.download(url, path, hosts={ASSET_HOST}, max_bytes=MODEL_MAX if role == 'model' else PREVIEW_MAX,
                                timeout=18)
