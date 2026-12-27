#!/usr/bin/env python3
"""Offline contract checks and strict sample validation; standard library only.

This is a validator for the JSON Schema vocabulary used by docs/openapi.json,
not a general OpenAPI validator. Unsupported schema keywords fail closed.
Response objects remain open for clients; strict samples require every field to
be described so newly emitted fields cannot silently escape documentation.
"""
import argparse
import importlib.util
import json
import math
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
MAX_DOCUMENT = 4 * 1024 * 1024
METHODS = {'get', 'post', 'delete', 'put', 'patch', 'head', 'options', 'trace'}
KEYWORDS = {'$ref', 'type', 'properties', 'required', 'additionalProperties', 'items',
            'anyOf', 'enum', 'const', 'minimum', 'maximum', 'minItems', 'maxItems',
            'minLength', 'maxLength', 'pattern', 'format', 'description', 'default',
            'title', 'examples'}


def read_json(path):
    with Path(path).open('rb') as stream:
        data = stream.read(MAX_DOCUMENT + 1)
    if len(data) > MAX_DOCUMENT:
        raise ValueError('Description exceeds the 4 MiB check limit.')
    return json.loads(data, parse_constant=lambda _: (_ for _ in ()).throw(
        ValueError('JSON numbers must be finite.')))


def resolve(spec, ref):
    if not ref.startswith('#/'):
        raise ValueError('Only local references are supported; nothing is fetched.')
    value = spec
    for part in ref[2:].split('/'):
        value = value[part.replace('~1', '/').replace('~0', '~')]
    return value


def schema_nodes(spec, schema, seen=None):
    """Check references and vocabulary even for schemas with no live samples."""
    seen = set() if seen is None else seen
    unknown = set(schema) - KEYWORDS
    if unknown:
        raise ValueError(f'Unsupported schema keywords: {sorted(unknown)}')
    if '$ref' in schema:
        reference = schema['$ref']
        if reference in seen:
            raise ValueError('Recursive schemas are not supported yet.')
        schema_nodes(spec, resolve(spec, reference), seen | {reference})
    for child in schema.get('properties', {}).values():
        schema_nodes(spec, child, seen)
    if set(schema.get('required', [])) - set(schema.get('properties', {})):
        raise ValueError('Required fields must have properties.')
    extra = schema.get('additionalProperties', True)
    if isinstance(extra, dict):
        schema_nodes(spec, extra, seen)
    elif type(extra) is not bool:
        raise ValueError('additionalProperties must be a schema or boolean.')
    if 'items' in schema:
        schema_nodes(spec, schema['items'], seen)
    for child in schema.get('anyOf', []):
        schema_nodes(spec, child, seen)


def validate(spec, schema, value, where='$', strict=True, depth=0):
    if depth > 64:
        raise ValueError(f'{where}: nesting exceeds 64 levels')
    if '$ref' in schema:
        return validate(spec, resolve(spec, schema['$ref']), value, where, strict, depth+1)
    if 'anyOf' in schema:
        for choice in schema['anyOf']:
            try:
                validate(spec, choice, value, where, strict, depth+1)
                return
            except ValueError:
                pass
        raise ValueError(f'{where}: no anyOf alternative matches: {value!r}')
    kind = schema.get('type')
    matches = {'object': isinstance(value, dict), 'array': isinstance(value, list),
               'string': isinstance(value, str), 'integer': type(value) is int,
               'number': type(value) in (int, float) and math.isfinite(value),
               'boolean': type(value) is bool, 'null': value is None}
    if kind is not None and not matches.get(kind, False):
        raise ValueError(f'{where}: expected {kind}')
    if 'const' in schema and (type(value) is not type(schema['const']) or value != schema['const']):
        raise ValueError(f'{where}: wrong constant')
    if 'enum' in schema and value not in schema['enum']:
        raise ValueError(f'{where}: unknown enum value')
    if isinstance(value, dict):
        props = schema.get('properties', {})
        missing = set(schema.get('required', [])) - set(value)
        unknown = set(value) - set(props)
        extra = schema.get('additionalProperties')
        if missing or (unknown and not isinstance(extra, dict) and (strict or extra is False)):
            raise ValueError(f'{where}: missing {sorted(missing)}, undescribed {sorted(unknown)}')
        if isinstance(extra, dict):
            for key in unknown:
                validate(spec, extra, value[key], f'{where}.{key}', strict, depth+1)
        for key in value.keys() & props.keys():
            validate(spec, props[key], value[key], f'{where}.{key}', strict, depth+1)
    if isinstance(value, list):
        for key, relation in [('minItems', len(value) < schema.get('minItems', 0)),
                              ('maxItems', len(value) > schema.get('maxItems', len(value)))]:
            if relation:
                raise ValueError(f'{where}: {key} exceeded')
        for index, item in enumerate(value):
            validate(spec, schema['items'], item, f'{where}[{index}]', strict, depth+1)
    if isinstance(value, str):
        if len(value) < schema.get('minLength', 0) or len(value) > schema.get('maxLength', len(value)):
            raise ValueError(f'{where}: string length outside bounds')
        if 'pattern' in schema and not re.search(schema['pattern'], value):
            raise ValueError(f'{where}: string pattern mismatch')
        if schema.get('format') == 'date-time':
            from datetime import datetime
            try:
                parsed = datetime.fromisoformat(value.replace('Z', '+00:00'))
                if parsed.tzinfo is None:
                    raise ValueError('Missing offset')
            except ValueError as error:
                raise ValueError(f'{where}: invalid date-time') from error
    if type(value) in (int, float):
        if not math.isfinite(value) or value < schema.get('minimum', value) or value > schema.get('maximum', value):
            raise ValueError(f'{where}: number outside bounds')


def server_routes(source):
    source = source.split('async fn guard(')[0]
    if '.nest(' in source or '.merge(' in source:
        raise ValueError('Teach the checker about router composition.')
    found = set()
    for chunk in source.split('.route(')[1:]:
        match = re.match(r'\s*"([^"]+)"([^\"]*)', chunk)
        if not match:
            raise ValueError('Route paths must be literal strings.')
        path, handlers = match.groups()
        methods = set(re.findall(r'\b(get|post|delete|put|patch|head|options|trace)\s*\(', handlers))
        if not methods:
            raise ValueError(f'No route methods for {path}')
        found.update((method, path) for method in methods)
    if not found:
        raise ValueError('No route declarations found.')
    return found


def operations(spec):
    return {(method, path) for path, item in spec['paths'].items()
            for method in item if method in METHODS}


def check(spec, markdown, source):
    loader = importlib.util.spec_from_file_location('skeleton', ROOT / 'scripts/generate-openapi-skeleton.py')
    module = importlib.util.module_from_spec(loader)
    loader.loader.exec_module(module)
    documented = module.routes(markdown)
    actual = server_routes(source)
    if actual != documented:
        raise ValueError(f'Route tables differ from server: {actual ^ documented}')
    implicit = {('head', path) for method, path in actual if method == 'get'}
    if operations(spec) != actual | implicit:
        raise ValueError(f'OpenAPI routes differ: {operations(spec) ^ (actual | implicit)}')
    if spec['openapi'] != '3.1.0':
        raise ValueError('Use OpenAPI 3.1.0.')
    identifiers = set()
    for method, path in operations(spec):
        op = spec['paths'][path][method]
        identifier = op['operationId']
        if identifier in identifiers:
            raise ValueError(f'Duplicate operationId: {identifier}')
        identifiers.add(identifier)
        params = op.get('parameters', [])
        if len({(p['name'], p['in']) for p in params}) != len(params):
            raise ValueError('Duplicate parameters.')
        if {p['name'] for p in params if p['in'] == 'path' and p.get('required')} != set(re.findall(r'\{([^}]+)\}', path)):
            raise ValueError(f'{path}: missing required path parameters')
        if not (method == 'head' and path.startswith('/slicer/')) and not any(status.startswith('2') for status in op['responses']):
            raise ValueError(f'{path}: describe success')
        error = op['responses']['default']
        if '$ref' in error:
            error = resolve(spec, error['$ref'])
        if method != 'head' and error.get('content', {}).get('application/json', {}).get('schema') != {'$ref':'#/components/schemas/Error'}:
            raise ValueError('Describe the shared error including sent.')
    def walk(node):
        if isinstance(node, dict):
            if '$ref' in node:
                resolve(spec, node['$ref'])
            for key, value in node.items():
                if key == 'schema':
                    schema_nodes(spec, value)
                else:
                    walk(value)
        elif isinstance(node, list):
            for child in node:
                walk(child)
    walk(spec)
    for schema in spec['components']['schemas'].values():
        schema_nodes(spec, schema)
        for example in schema.get('examples', []):
            validate(spec, schema, example)
    error_schema = spec['components']['schemas']['Error']
    if error_schema.get('required') != ['error'] or error_schema['properties']['sent'].get('const') is not False or error_schema['properties']['sent'].get('type') != 'boolean':
        raise ValueError('Keep error required and sent optional, boolean and false only.')
    validate(spec, spec['components']['schemas']['Error'], {'error':'Read fresh status.', 'sent':False})


def response_schema(spec, method, path, status, media='application/json'):
    for template, item in spec['paths'].items():
        pattern = re.escape(template)
        pattern = re.sub(r'\\\{[^}]+\\\}', '[^/]+', pattern)
        if re.fullmatch(pattern, path) and method.lower() in item:
            responses = item[method.lower()]['responses']
            response = responses.get(str(status), responses['default'])
            if '$ref' in response:
                response = resolve(spec, response['$ref'])
            return response.get('content', {}).get(media, {}).get('schema')
    raise ValueError(f'No operation for {method} {path}')


def validate_response(spec, sample):
    method, path, status = sample['method'], sample['path'], sample['status']
    schema = response_schema(spec, method, path, status, sample.get('media', 'application/json'))
    if method.lower() == 'head' or status == 204:
        if sample['value'] is not None or schema is not None:
            raise ValueError('Bodyless response has content.')
    elif schema is None:
        raise ValueError(f'Undescribed response media type for {method} {path}')
    else:
        validate(spec, schema, sample['value'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--description', type=Path, default=ROOT / 'docs/openapi.json')
    parser.add_argument('--samples', action='store_true', help='Validate a JSON array of response samples from stdin (at most 4 MiB).')
    args = parser.parse_args()
    specification = read_json(args.description)
    check(specification, (ROOT / 'docs/print-api.md').read_text(),
          (ROOT / 'crates/dutchman-print/src/server.rs').read_text())
    if args.samples:
        payload = sys.stdin.buffer.read(MAX_DOCUMENT + 1)
        if len(payload) > MAX_DOCUMENT:
            raise ValueError('Samples exceed the 4 MiB check limit.')
        samples = json.loads(payload)
        if not isinstance(samples, list) or len(samples) > 10000:
            raise ValueError('Supply at most 10000 response samples in an array.')
        for sample in samples:
            validate_response(specification, sample)
    print('OpenAPI routes, references, vocabulary and error contract checked (offline).')


if __name__ == '__main__':
    main()
