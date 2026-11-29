"""A narrowly recognized public model page is a reference, not a download URL."""

import re
import unicodedata
from dataclasses import dataclass
from urllib.parse import quote, unquote, urlencode

from .egress import ExternalFailure, split_url

DOC_DATE = '2026-11-28'


@dataclass(frozen=True)
class Provider:
    name: str
    host: str
    documentation: str
    automation: str
    native: bool = False


PROVIDERS = {
    'makerworld': Provider('MakerWorld', 'makerworld.com', 'https://makerworld.com/',
                           'No verified supported public catalogue API. Use the model page.'),
    'printables': Provider('Printables', 'www.printables.com', 'https://www.printables.com/terms',
                           'Prusa MCP is not enabled: integration terms and tool scope need review.'),
    'thingiverse': Provider('Thingiverse', 'www.thingiverse.com', 'https://www.thingiverse.com/developers/rest-api-reference',
                            'The official client documents API authentication, but the current search contract was not verified.'),
    'cults3d': Provider('Cults3D', 'cults3d.com', 'https://cults3d.com/en/api',
                        'The current GraphQL schema could not be checked; catalogue automation remains off.'),
    'myminifactory': Provider('MyMiniFactory', 'www.myminifactory.com',
                              'https://github.com/MyMiniFactory/api-documentation/blob/master/myminifactory-api.yaml',
                              'Documented catalogue search. No automated entitlement or file acquisition.', native=True),
    'thangs': Provider('Thangs', 'thangs.com', 'https://thangs.com/terms',
                       'No scraping or automated bulk download. Use the model page.'),
}
_HOSTS = {host: key for key, provider in PROVIDERS.items()
          for host in {provider.host.removeprefix('www.'), 'www.' + provider.host.removeprefix('www.')}}
_ID = r'[1-9][0-9]{0,17}'
_SLUG = r'[A-Za-z0-9][A-Za-z0-9_-]{0,299}'
_LANG = r'(?:en|de|es|fr|it|ja|ko|pt|ru|zh|zh-cn|zh-tw|cs|pl)'
_THANGS_DESIGNER_BYTES, _THANGS_MODEL_BYTES = 240, 700


def model_reference(url):
    """Canonicalize model-page variants locally; never even resolve the hostname."""
    try:
        parsed = split_url(url, allow_http=True)
        provider = _HOSTS.get(parsed.hostname)
        path = parsed.path.removesuffix('/')
        source_id = canonical_path = None
        if provider == 'makerworld':
            match = re.fullmatch(rf'/{_LANG}/models/({_ID})(?:-{_SLUG})?', path)
            if match:
                source_id = match[1]
                canonical_path = f'/en/models/{source_id}'
        elif provider == 'printables':
            match = re.fullmatch(rf'(?:/{_LANG})?/model/({_ID})(?:-{_SLUG})?(?:/(?:files|comments|makes|remixes))?', path)
            if match:
                source_id = match[1]
                canonical_path = f'/model/{source_id}'
        elif provider == 'thingiverse':
            match = re.fullmatch(rf'/thing:({_ID})(?:/(?:files|comments|makes|remixes))?', path)
            if match:
                source_id = match[1]
                canonical_path = f'/thing:{source_id}'
        elif provider == 'cults3d':
            match = re.fullmatch(rf'/{_LANG}/3d-model/([a-z]{{2,24}})/({_SLUG})', path)
            if match:
                source_id = match[2].lower()
                canonical_path = f'/en/3d-model/{match[1]}/{source_id}'
        elif provider == 'myminifactory':
            match = re.fullmatch(rf'/object/3d-print-({_SLUG}-)?({_ID})', path)
            if match:
                source_id = match[2]
                canonical_path = f'/object/3d-print-{(match[1] or "").lower()}{source_id}'
        elif provider == 'thangs':
            # Percent encoding can take three characters per decoded byte. The
            # canonical URL must be accepted again by this same offline parser.
            match = re.fullmatch(rf'/designer/([^/]{{1,{3 * _THANGS_DESIGNER_BYTES}}})'
                                 rf'/3d-model/([^/]{{1,{3 * _THANGS_MODEL_BYTES}}})-({_ID})', path)
            if match:
                handle = _thangs_segment(match[1], _THANGS_DESIGNER_BYTES)
                slug = _thangs_segment(match[2], _THANGS_MODEL_BYTES)
                source_id = match[3]
                canonical_path = f'/designer/{handle}/3d-model/{slug}-{source_id}'
        if canonical_path is None:
            raise ValueError
        return {'provider': provider, 'sourceId': source_id, 'canonicalUrl': f'https://{PROVIDERS[provider].host}{canonical_path}'}
    except (ExternalFailure, ValueError):
        raise ExternalFailure('UNSUPPORTED_MODEL_URL') from None


def _thangs_segment(value, max_bytes):
    if re.search(r'%(?![0-9a-fA-F]{2})', value):
        raise ValueError
    value = unquote(value, errors='strict')
    if (len(value.encode('utf-8')) > max_bytes or not value.strip() or value in {'.', '..'}
            or any(c in '/\\#?%' or unicodedata.category(c).startswith('C') for c in value)):
        raise ValueError
    return quote(value, safe='-._~')


def assisted(ref):
    return {'source': ref, 'action': {'type': 'assisted_import', 'openUrl': ref['canonicalUrl'],
                                     'requiresUpload': True, 'accessRoute': 'assisted_import'}}


def _text(value, key, bound=240):
    if not isinstance(value, str) or key in value:
        return None
    # Return plain text fields only. No HTML, signed links, remote images, or opaque provider data.
    value = re.sub(r'https?://\S+', '', value, flags=re.IGNORECASE)
    return ''.join(c for c in value if not unicodedata.category(c).startswith('C')).strip()[:bound] or None


def _results(rows, provider, route, key, limit):
    if not isinstance(rows, list):
        raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
    results, skipped = [], 0
    for item in rows[:limit]:
        if not isinstance(item, dict):
            skipped += 1
            continue
        link = item.get('url')
        if not isinstance(link, str) or key in link:
            skipped += 1
            continue
        try:
            ref = model_reference(link)
        except ExternalFailure:
            skipped += 1
            continue
        if ref['provider'] != provider:
            skipped += 1
            continue
        if route == 'native':
            # /search by API key is public; do not retain private/unknown model rows.
            if type(item.get('id')) is not int or str(item['id']) != ref['sourceId'] or item.get('visibility') not in (None, '2', 2):
                skipped += 1
                continue
            designer = item.get('designer')
            creator = _text(designer.get('name') or designer.get('username'), key) if isinstance(designer, dict) else None
            title, license_name = _text(item.get('name'), key), _text(item.get('license'), key)
        else:
            title, creator, license_name = _text(item.get('title'), key), None, None
        results.append({**ref, 'title': title, 'creator': creator, 'license': license_name,
                        'licenseEvidence': ref['canonicalUrl'] if license_name else None,
                        'accessRoute': 'assisted_import', 'discoveredVia': route, 'bookmarkId': None})
    return results, skipped


def native_search(transport, provider, key, query, limit):
    if provider != 'myminifactory':
        raise ExternalFailure('NATIVE_SEARCH_NOT_SUPPORTED')
    host = 'www.myminifactory.com'
    params = urlencode({'q': query, 'page': 1, 'per_page': limit, 'key': key})
    data, _ = transport.json('GET', f'https://{host}/api/v2/search?{params}', hosts={host}, timeout=5)
    if not isinstance(data, dict):
        raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
    return _results(data.get('items'), provider, 'native', key, limit)


def indexed_search(transport, provider, key, query, limit):
    # No user-supplied host/origin or Brave operator. Revalidate returned model links locally.
    terms = ' '.join(re.findall(r'\w+', query, re.UNICODE))
    if not terms:
        raise ExternalFailure('SEARCH_NO_TERMS')
    host = 'api.search.brave.com'
    count = min(20, limit)
    params = urlencode({'q': f'site:{PROVIDERS[provider].host.removeprefix("www.")} {terms}', 'count': count})
    data, _ = transport.json('GET', f'https://{host}/res/v1/web/search?{params}', hosts={host}, timeout=5,
                             headers={'X-Subscription-Token': key})
    if not isinstance(data, dict) or data.get('type') != 'search':
        raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
    web = data.get('web', {'results': []})
    if not isinstance(web, dict):
        raise ExternalFailure('PROVIDER_SCHEMA_CHANGED')
    return _results(web.get('results'), provider, 'index', key, count)
