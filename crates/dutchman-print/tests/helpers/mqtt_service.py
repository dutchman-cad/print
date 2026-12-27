"""Exercise the service with simulated printers and loopback brokers; no external hosts."""
import http.client
import io
import json
import os
import pathlib
import signal
import socket
import subprocess
import sys
import threading
import time
import zipfile

binary, mode, directory = sys.argv[1:]
root = pathlib.Path(directory)
data = root / 'data'
data.mkdir()
manifest = data / 'mqtt-discovery.json'
manifest.write_bytes(b'{damaged mqtt discovery')
manifest.chmod(0o600)
broker = socket.socket()
broker.bind(('127.0.0.1', 0))
broker_port = broker.getsockname()[1]
broker.listen()
broker.settimeout(15)
reached = threading.Event()
finished = threading.Event()


def broken_broker():
    try:
        with broker.accept()[0] as peer:
            if mode == 'close':
                reached.set()
                return
            peer.settimeout(10)
            assert peer.recv(4096), 'MQTT did not send CONNECT'
            if mode == 'partial':
                # The broker stops after three of the four bytes of CONNACK.
                peer.sendall(bytes([0x20, 2, 0]))
            reached.set()
            if mode != 'close':
                finished.wait(20)
    finally:
        broker.close()


if mode == 'absent':
    broker.close()
    reached.set()
else:
    threading.Thread(target=broken_broker, daemon=True).start()
with socket.socket() as reservation:
    reservation.bind(('127.0.0.1', 0))
    port = reservation.getsockname()[1]
config = root / 'config.toml'
config.write_text('[backend]\nkind="simulated"\nslice=false\n'
                  '[[printers]]\nid="stopper"\nname="Stopper"\nmodel="Test"\n'
                  'external_job="part.gcode"\n'
                  '[[printers]]\nid="canceller"\nname="Canceller"\nmodel="Test"\n'
                  '[mqtt]\nhost="127.0.0.1"\nport=' + str(broker_port) + '\ndiscovery=true\n')
config.chmod(0o600)
env = os.environ.copy()
env.pop('DUTCHMAN_PRINT_PASSWORD', None)
log = root / 'serve.log'


def request(method, path, payload=None, content='application/json', confirmation=None):
    headers = {'Content-Type': content}
    if confirmation:
        headers['Plugin-Confirmation'] = confirmation
    connection = http.client.HTTPConnection('127.0.0.1', port, timeout=3)
    try:
        connection.request(method, path, payload, headers)
        response = connection.getresponse()
        body = response.read()
        assert response.status in (200, 201, 204), (path, response.status, body)
        return json.loads(body) if body else None
    finally:
        connection.close()


with log.open('wb') as output:
    child = subprocess.Popen([binary, '--config', str(config), '--data-dir', str(data),
                              'serve', '--listen', '127.0.0.1:' + str(port)],
                             env=env, stdin=subprocess.DEVNULL, stdout=output, stderr=output)
    try:
        deadline = time.monotonic() + 15
        while True:
            assert child.poll() is None, log.read_text()
            try:
                request('GET', '/healthz')
                break
            except OSError:
                assert time.monotonic() < deadline, 'service did not become ready'
                time.sleep(0.02)
        assert reached.wait(10), 'service did not reach the broken broker'
        deadline = time.monotonic() + 10
        while not list(data.glob('mqtt-discovery.damaged-*.json')):
            assert time.monotonic() < deadline, 'MQTT did not preserve the damaged manifest'
            time.sleep(0.02)
        # The broker remains broken during both confirmation and dispatch.
        began = time.monotonic()
        challenge = request('POST', '/api/v1/confirmations', json.dumps(
            {'action': 'stop', 'printer': 'stopper'}))
        stopped = request('POST', '/api/v1/printers/stopper/stop', json.dumps(
            {'confirmation': challenge['id']}), confirmation='1' * 64)
        assert stopped['state'] == 'idle', stopped
        assert time.monotonic() - began < 3, 'MQTT delayed Stop'
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, 'w') as z:
            z.writestr('3D/test.model', '<model/>')
        job = request('POST', '/api/v1/jobs?printer=canceller', archive.getvalue(), 'model/3mf')
        began = time.monotonic()
        challenge = request('POST', '/api/v1/confirmations', json.dumps(
            {'action': 'cancel', 'printer': 'canceller', 'job': job['id']}))
        cancelled = request('POST', '/api/v1/jobs/' + job['id'] + '/cancel', json.dumps(
            {'confirmation': challenge['id']}), confirmation='2' * 64)
        assert cancelled['state'] == 'cancelled', cancelled
        assert time.monotonic() - began < 3, 'MQTT delayed Cancel'
        began = time.monotonic()
        child.send_signal(signal.SIGTERM)
        assert child.wait(timeout=5) == 0, log.read_text()
        assert time.monotonic() - began < 5, 'MQTT delayed shutdown'
        saved = list(data.glob('mqtt-discovery.damaged-*.json'))
        assert len(saved) == 1, saved
        assert saved[0].read_bytes() == b'{damaged mqtt discovery'
        text = log.read_text()
        assert text.count('Cannot read mqtt-discovery.json.') == 1, text
    finally:
        finished.set()
        if child.poll() is None:
            child.kill()
            child.wait(timeout=5)
