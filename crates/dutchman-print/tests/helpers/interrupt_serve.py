"""Real serve process, loopback HTTP, synthetic archive and slicer only."""
import http.client
import io
import json
import os
import pathlib
import signal
import socket
import subprocess
import sys
import time
import zipfile

binary, case, number, directory = sys.argv[1:]
root = pathlib.Path(directory)
data = root / 'data'
marker = root / 'slicer-pid'
release = root / 'release'
slicer = root / 'slicer.py'
slicer.write_text(
    '#!/usr/bin/env python3\nimport os, pathlib, sys, time\n'
    + 'root = pathlib.Path(' + repr(str(root)) + ')\n'
    + 'if "--info" in sys.argv: sys.exit(print("size_x = 1"))\n'
    + 'if not (root / "release").read_text() == "go":\n'
    + '    (root / "slicer-pid").write_text(str(os.getpid()))\n'
    + '    while not (root / "release").read_text() == "go": time.sleep(0.05)\n'
    + 'out = next(a.split("=", 1)[1] for a in sys.argv if a.startswith("--output="))\n'
    + 'pathlib.Path(out).write_text("; synthetic\\nG1 X0\\n")\n')
slicer.chmod(0o700)
config = root / 'config.toml'
config.write_text('[backend]\nkind="simulated"\nslice=true\n'
                  + '[slicer]\nkind="prusaslicer"\npath=' + json.dumps(str(slicer))
                  + '\n[[printers]]\nid="demo"\nname="Demo"\nmodel="Synthetic"\n')
config.chmod(0o600)
archive = io.BytesIO()
with zipfile.ZipFile(archive, 'w') as z:
    z.writestr('3D/synthetic.model', '<model/>')
body = archive.getvalue()
env = os.environ.copy()
env.pop('DUTCHMAN_PRINT_PASSWORD', None)
# Reserve only a loopback address, then let the real service bind it.
with socket.socket() as reservation:
    reservation.bind(('127.0.0.1', 0))
    port = reservation.getsockname()[1]
base = [binary, '--config', str(config), '--data-dir', str(data),
        'serve', '--listen', '127.0.0.1:' + str(port)]
children = []
connections = []


def wait_for(predicate, message, seconds=30):
    deadline = time.monotonic() + seconds
    while not predicate():
        assert time.monotonic() < deadline, message
        time.sleep(0.02)


def request(method, path, payload=None):
    c = http.client.HTTPConnection('127.0.0.1', port, timeout=10)
    try:
        c.request(method, path, payload, {'Content-Type': 'model/3mf'})
        response = c.getresponse()
        return response.status, response.read()
    finally:
        c.close()


def start():
    child = subprocess.Popen(base, env=env, stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    children.append(child)

    def ready():
        assert child.poll() is None, 'serve exited before readiness'
        try:
            return request('GET', '/api/v1/printers')[0] == 200
        except OSError:
            return False
    wait_for(ready, 'serve did not become ready')
    return child


def folders():
    return {p.name for p in data.iterdir()
            if p.is_dir() and len(p.name) == 32
            and all(c in '0123456789abcdef' for c in p.name)}


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


try:
    release.write_text("go")
    child = start()
    status, result = request('POST', '/api/v1/jobs?printer=demo', body)
    assert status == 201, (status, result)
    finished = json.loads(result)
    assert finished['state'] == 'ready', finished
    kept = data / finished['id']
    assert kept.is_dir()
    snapshot = {str(p.relative_to(kept)): p.read_bytes()
                for p in kept.rglob('*') if p.is_file()}
    before = folders()
    if case == 'slice':
        release.write_text("hold")
    stream = socket.create_connection(('127.0.0.1', port), timeout=10)
    connections.append(stream)
    length = len(body) * (2 if case == 'upload' else 1)
    stream.sendall(('POST /api/v1/jobs?printer=demo HTTP/1.1\r\n'
                    'Host: localhost\r\nContent-Type: model/3mf\r\n'
                    'Connection: close\r\nContent-Length: ' + str(length)
                    + '\r\n\r\n').encode() + body)
    # For upload the advertised body is only half sent. Observe actual disk work
    # before signalling, rather than guessing when the handler started.
    wait_for(lambda: bool(folders() - before), 'unfinished folder not created')
    pending = folders() - before
    if case == 'slice':
        wait_for(lambda: marker.exists() and marker.read_text(),
                 'synthetic slicer did not start')
        pid = int(marker.read_text())
        assert alive(pid)
    else:
        wait_for(lambda: any((data / p / 'input.3mf').exists()
                            and (data / p / 'input.3mf').stat().st_size > 0
                            for p in pending), 'upload never reached disk')
    os.kill(child.pid, int(number))
    assert child.wait(timeout=15) == 0, 'serve did not exit gracefully'
    if case == 'slice':
        wait_for(lambda: not alive(pid), 'slicer survived service shutdown', 10)
    # Drain the socket after shutdown, before closing it.
    stream.settimeout(5)
    try:
        while stream.recv(4096):
            pass
    except ConnectionResetError:
        pass
    stream.close()
    release.write_text("go")
    restarted = start()
    status, result = request('GET', '/api/v1/jobs/' + finished['id'])
    assert status == 200, (status, result)
    assert json.loads(result)['state'] == 'ready', result
    assert snapshot == {str(p.relative_to(kept)): p.read_bytes()
                        for p in kept.rglob('*') if p.is_file()}, 'completed files changed'
    for job in pending:
        status, result = request('GET', '/api/v1/jobs/' + job)
        assert status == 404, (status, result)
    status, result = request('GET', '/api/v1/printers')
    assert status == 200, (status, result)
    assert all(p['state'] == 'idle' for p in json.loads(result)), result
    os.kill(restarted.pid, signal.SIGTERM)
    assert restarted.wait(timeout=15) == 0
finally:
    release.write_text("go")
    for c in connections:
        c.close()
    for child in children:
        if child.poll() is None:
            child.kill()
        child.wait(timeout=15)
