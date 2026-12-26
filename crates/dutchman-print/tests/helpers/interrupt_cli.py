"""Synthetic Unix CLI interruption probes; no external hosts or printers."""
import os
import pathlib
import pty
import select
import signal
import socket
import subprocess
import sys
import time
import zipfile

binary, case, number, directory = sys.argv[1:]
sig = int(number)
root = pathlib.Path(directory)
config = root / 'config.toml'
data = root / 'data'
base = [binary, '--config', str(config), '--data-dir', str(data)]
listener = socket.socket()
listener.bind(('127.0.0.1', 0))
listener.listen()
listener.settimeout(30)
url = 'http://127.0.0.1:' + str(listener.getsockname()[1])
printer = '[[printers]]\nid="demo"\nname="Demo"\nmodel="Synthetic"\n'
text = '[backend]\nkind="simulated"\n' + printer
if case == 'prompt':
    text += 'external_job="synthetic.gcode"\n'
marker = root / 'slicer-entered'
if case == 'status':
    text = ('[backend]\nkind="printers"\n[slicer]\nkind="prusaslicer"\npath=' + repr(str(pathlib.Path(binary).with_name('dutchman-fake-slicer'))) + '\n' + printer
            + 'printer_profile="Machine"\nprint_profile="Draft"\nfilament_profile="PLA"\n'
            + 'kind="moonraker"\nurl="' + url + '"\n')
if case == 'prepare':
    slicer = root / 'slicer.sh'
    slicer.write_text(
        '#!/usr/bin/env python3\nimport pathlib, time\n'
        + 'pathlib.Path(' + repr(str(marker)) + ').touch()\n'
        + 'while not pathlib.Path(' + repr(str(root / 'release')) + ').exists():\n'
        + '    time.sleep(0.05)\n')
    slicer.chmod(0o700)
    text = '[backend]\nkind="simulated"\nslice=true\n[slicer]\nkind="prusaslicer"\npath="' + str(slicer) + '"\n' + printer
if case == 'prepared-prompt':
    slicer = root / 'slicer.sh'
    slicer.write_text(
        '#!/bin/sh\nfor a in "$@"; do case "$a" in --info) echo "size_x = 1"; exit;; --output=*) out=${a#--output=};; esac; done\n'
        + 'printf "%s\\n" "; synthetic" "G1 X0" > "$out"\n')
    slicer.chmod(0o700)
    text = '[backend]\nkind="simulated"\nslice=true\n[slicer]\nkind="prusaslicer"\npath="' + str(slicer) + '"\n' + printer
config.write_text(text)
config.chmod(0o600)
part = root / 'part.3mf'
with zipfile.ZipFile(part, 'w') as archive:
    archive.writestr('3D/test.model', '<model/>')
args = {'prepare': ['check', 'demo', '--prepare', str(part)],
        'prompt': ['stop', 'demo'], 'status': ['pause', 'demo', '--yes'],
        'queue': ['queue', '--server', url, 'list'],
        'prepared-prompt': ['print', str(part), '--printer', 'demo']}[case]
master, slave = pty.openpty()
env = os.environ.copy()
env.pop('DUTCHMAN_PRINT_PASSWORD', None)
def reset_signals():
    # A launcher may ignore terminal signals; exec preserves ignored dispositions.
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    signal.signal(signal.SIGTERM, signal.SIG_DFL)

child = subprocess.Popen(base + args, stdin=slave, stderr=slave,
                         stdout=subprocess.PIPE, env=env, preexec_fn=reset_signals)
os.close(slave)
connection = None
held = []
transcript = b''
try:
    deadline = time.monotonic() + 30
    if case in ('status', 'queue'):
        connection, _ = listener.accept()
        connection.settimeout(30)
        request = b''
        while not request.endswith(b'\r\n\r\n'):
            byte = connection.recv(1)
            assert byte, 'CLI closed before sending headers'
            request += byte
            assert len(request) < 65536
        assert request.startswith(b'GET '), request
        # A printer client may open its connections together: take every connection made
        # before the signal, so only a request made after it counts as extra.
        held = [connection]
        listener.settimeout(0.5)
        while True:
            try:
                other, _ = listener.accept()
            except socket.timeout:
                break
            other.settimeout(30)
            seen = b''
            while not seen.endswith(b'\r\n\r\n'):
                byte = other.recv(1)
                assert byte, 'CLI closed before sending headers'
                seen += byte
            held.append(other)
        listener.settimeout(30)
        # Hold the response so the signal lands during a real pending read.
    else:
        while not (marker.exists() if case == 'prepare' else b'[y/N]' in transcript):
            assert child.poll() is None, transcript
            assert time.monotonic() < deadline, transcript
            if select.select([master], [], [], 0.05)[0]:
                transcript += os.read(master, 4096)
    if case == 'status':
        competing = subprocess.run(base + ['history', '--json'],
                                   stdin=subprocess.DEVNULL, capture_output=True,
                                   timeout=30, env=env)
        assert competing.returncode != 0, 'Two live commands acquired the lock'
        assert b'Another CLI command is using these printers.' in competing.stderr
    # Signal only the CLI PID, never its process group.
    os.kill(child.pid, sig)
    code = child.wait(timeout=15)
    if case == 'prepared-prompt':
        assert code == 130, ('post-preparation interruption', code, transcript)
    assert code != 0, ('interruption reported success', code)
    if case != 'prepared-prompt':
        assert code in (-sig, 1, 128 + sig), code
    if connection is not None:
        # Drain the request sockets before closing and reject additional requests.
        for held_connection in held:
            held_connection.settimeout(5)
            remainder = b''
            while True:
                chunk = held_connection.recv(4096)
                if not chunk:
                    break
                remainder += chunk
            assert not remainder, remainder
        listener.settimeout(0.2)
        try:
            extra, _ = listener.accept()
        except socket.timeout:
            pass
        else:
            extra.settimeout(1)
            try:
                seen = extra.recv(200)
            except OSError:
                seen = b''
            extra.close()
            raise AssertionError('Interrupted command sent another request', request[:80], seen)
    # History uses the same CLI lock, without needing a printer status reply.
    follow = subprocess.run(base + ['history', '--json'], stdin=subprocess.DEVNULL,
                            capture_output=True, timeout=30, env=env)
    assert follow.returncode == 0, follow.stderr.decode(errors='replace')
    if case == 'prompt':
        assert not list(data.rglob('*.gcode')), 'Prompt unexpectedly prepared a job'
finally:
    # Release the synthetic slicer even when an assertion fails.
    (root / 'release').touch()
    if child.poll() is None:
        child.kill()
        child.wait(timeout=15)
    for held_connection in held:
        held_connection.close()
    if connection is not None:
        connection.close()
    listener.close()
    os.close(master)
