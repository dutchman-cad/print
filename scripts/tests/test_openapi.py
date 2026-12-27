"""Offline regressions for route extraction and the supported schema vocabulary."""
import copy
import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace('-', '_'), ROOT / 'scripts' / (name + '.py'))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


check = load('check-openapi')
generate = load('generate-openapi-skeleton')


class OpenAPI(unittest.TestCase):
    def setUp(self):
        self.spec = check.read_json(ROOT / 'docs/openapi.json')
        self.docs = (ROOT / 'docs/print-api.md').read_text()
        self.server = (ROOT / 'crates/dutchman-print/src/server.rs').read_text()

    def test_description_matches_docs_and_server(self):
        check.check(self.spec, self.docs, self.server)

    def test_declared_maps_validate_values_and_ordinary_objects_stay_strict(self):
        schema = {'type': 'object', 'additionalProperties': {'type': 'integer'}}
        check.validate(self.spec, schema, {'alpha': 1, 'beta': 2})
        with self.assertRaises(ValueError):
            check.validate(self.spec, schema, {'alpha': 'wrong type'})
        with self.assertRaises(ValueError):
            check.validate(self.spec, {'type': 'object', 'properties': {}}, {'undeclared': 1})
        with self.assertRaises(ValueError):
            check.schema_nodes(self.spec, {'type': 'object', 'additionalProperties': {'unsupported': True}})

    def test_slicer_head_is_refused_before_key_authentication(self):
        head = self.spec['paths']['/slicer/api/version']['head']
        self.assertIn('404', head['responses'])
        self.assertNotIn('200', head['responses'])
        self.assertIn({}, head['security'])

    def test_embedded_examples_obey_their_schemas(self):
        count = 0
        for schema in self.spec['components']['schemas'].values():
            for example in schema.get('examples', []):
                check.validate(self.spec, schema, example)
                count += 1
        self.assertGreaterEqual(count, 5)

    def test_start_intent_requires_a_job_and_printer_actions_cannot_bind_one(self):
        schema = self.spec['components']['schemas']['Intent']
        for intent in [{'action':'start','printer':'demo','job':'opaque'}, {'action':'stop','printer':'demo'}]:
            check.validate(self.spec, schema, intent)
        for intent in [{'action':'start','printer':'demo'}, {'action':'start','printer':'demo','job':None}, {'action':'stop','printer':'demo','job':'opaque'}]:
            with self.assertRaises(ValueError):
                check.validate(self.spec, schema, intent)

    def test_generator_extracts_all_tables_without_clobbering_completion(self):
        skeleton = generate.skeleton(self.docs)
        self.assertEqual(check.operations(skeleton), generate.routes(self.docs))
        self.assertIn(('post', '/api/v1/queue/{id}/dispatch'), check.operations(skeleton))
        self.assertNotIn('components', skeleton)
        with self.assertRaises(ValueError):
            generate.routes('| `GET /a` | x | y |\n' * 2)

    def test_chained_methods_and_composition_fail_closed(self):
        self.assertEqual(check.server_routes('Router::new().route("/a", get(a).post(b)).route("/b", axum::routing::delete(c))'),
                         {('get', '/a'), ('post', '/a'), ('delete', '/b')})
        for source in ['Router::new().nest("/a", b)', '.route(dynamic, get(a))', '.route("/a", handler)', '']:
            with self.assertRaises(ValueError):
                check.server_routes(source)

    def test_missing_routes_and_methods_are_detected(self):
        for method in ['get', 'head']:
            spec = copy.deepcopy(self.spec)
            del spec['paths']['/api/v1/printers'][method]
            with self.assertRaises(ValueError):
                check.check(spec, self.docs, self.server)
        with self.assertRaises(ValueError):
            check.check(self.spec, self.docs, self.server.replace('get(printers)', 'get(printers).post(printers)'))

    def test_unknown_fields_and_required_fields_are_checked_recursively(self):
        schema = check.response_schema(self.spec, 'GET', '/api/v1/jobs/opaque', 200)
        job = {'id':'opaque', 'printer':'demo', 'name':'Part', 'state':'ready', 'estimate':{}, 'progress':None, 'seconds_left':None}
        check.validate(self.spec, schema, job)
        for modified in [{**job, 'new_field':1}, {**job, 'estimate':{'vendor_field':1}}, {k:v for k,v in job.items() if k != 'progress'}, {**job, 'progress':2}]:
            with self.assertRaises(ValueError):
                check.validate(self.spec, schema, modified)
        # Consumers must remain tolerant of future additions.
        check.validate(self.spec, schema, {**job, 'new_field':1}, strict=False)

    def test_error_sent_is_optional_false_only(self):
        schema = check.response_schema(self.spec, 'POST', '/api/v1/printers/demo/stop', 409)
        for reply in [{'error':'Read fresh status.'}, {'error':'Read fresh status.', 'sent':False}]:
            check.validate(self.spec, schema, reply)
        for reply in [{'error':'x', 'sent':True}, {'error':'x', 'sent':None}, {'sent':False}, {'error':3}]:
            with self.assertRaises(ValueError):
                check.validate(self.spec, schema, reply)

    def test_references_vocabulary_and_path_parameters_fail_closed(self):
        for mutation in ['external', 'missing', 'keyword', 'parameter']:
            spec = copy.deepcopy(self.spec)
            if mutation == 'external':
                spec['components']['schemas']['Estimate'] = {'$ref':'https://invalid.example/schema'}
            elif mutation == 'missing':
                spec['components']['schemas']['Estimate'] = {'$ref':'#/components/schemas/Missing'}
            elif mutation == 'keyword':
                spec['components']['schemas']['Estimate']['oneOf'] = []
            else:
                spec['paths']['/api/v1/jobs/{id}']['get']['parameters'] = []
            with self.assertRaises((ValueError, KeyError)):
                check.check(spec, self.docs, self.server)

    def test_real_response_validation_uses_status_and_media(self):
        sample = {'method':'GET', 'path':'/healthz', 'status':200, 'media':'application/json',
                  'value':{'service':'dutchman-print','api':1}}
        check.validate_response(self.spec, sample)
        for changed in [{**sample,'status':503}, {**sample,'media':'text/plain'},
                        {**sample,'value':{'api':1}}]:
            with self.assertRaises(ValueError):
                check.validate_response(self.spec, changed)
        check.validate_response(self.spec, {**sample,'method':'HEAD','value':None})
        with self.assertRaises(ValueError):
            check.validate_response(self.spec, {**sample,'method':'HEAD'})

    def test_bounds_nulls_and_type_confusion(self):
        for schema, good, bad in [
            ({'type':'integer','minimum':0}, 0, -1),
            ({'type':'integer'}, 2, True),
            ({'type':'boolean','const':False}, False, 0),
            ({'type':'array','items':{'type':'string'},'maxItems':1}, ['x'], ['x','y']),
            ({'type':'string','pattern':'^[0-9a-f]{64}$'}, 'a'*64, 'A'*64),
            ({'type':'string','format':'date-time'}, '2026-12-01T00:00:00Z', '2026-12-01'),
        ]:
            check.validate(self.spec, schema, good)
            with self.assertRaises(ValueError):
                check.validate(self.spec, schema, bad)


if __name__ == '__main__':
    unittest.main()
