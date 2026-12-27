"""Synthetic PTY lifecycle test; never contacts a service or a printer."""
import errno
import fcntl
import os
import pty
import select
import signal
import struct
import subprocess
import sys
import termios
import time

exe, case, root = sys.argv[1:]
master, slave = pty.openpty()
before = termios.tcgetattr(slave)
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 10, 40, 0, 0))
# An invalid URL avoids even a local HTTP read for error restoration. For other
# cases an invalid port gives a quick unavailable snapshot and the UI stays open.
url = 'invalid' if case == 'error' else 'http://127.0.0.1:0'
def child_signals():
    signal.signal(signal.SIGINT, signal.SIG_DFL)
    signal.signal(signal.SIGTERM, signal.SIG_DFL)
    signal.signal(signal.SIGHUP, signal.SIG_DFL)
    if case == 'suspend':
        os.setpgrp()

if case == 'suspend':
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    os.setsid()
    fcntl.ioctl(slave, termios.TIOCSCTTY, 0)
    signal.signal(signal.SIGTTOU, signal.SIG_IGN)

env = os.environ.copy()
if case == 'no-color':
    env['NO_COLOR'] = '1'
options = [] if case == 'no-color' else ['--no-color']
child = subprocess.Popen([exe, 'watch', '--server', url] + options, stdin=slave, stdout=slave, stderr=slave, cwd=root, env=env, preexec_fn=child_signals, start_new_session=(case != 'suspend'))
if case == 'suspend':
    os.tcsetpgrp(slave, child.pid)
seen = bytearray()

def read_until(token, timeout=10):
    end = time.monotonic() + timeout
    while token not in seen and time.monotonic() < end:
        if select.select([master], [], [], 0.1)[0]:
            try:
                seen.extend(os.read(master, 65536))
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                break
        if child.poll() is not None:
            break
    assert token in seen, (case, bytes(seen))

try:
    if case != 'error':
        read_until(b'Dutchman Print')
        assert termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON) == 0
        if case in ('quit', 'no-color'):
            os.write(master, b'q')
        elif case == 'resize':
            for rows, columns, token in [(9, 39, b'Resize'), (16, 80, b'Dutchman Print'), (10, 40, b'Dutchman Print')]:
                seen.clear()
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', rows, columns, 0, 0))
                read_until(token)
                assert b'\x1b[2J' in seen, ('Resize left the previous screen', bytes(seen))
            os.write(master, b'q')
        elif case == 'interrupt':
            child.send_signal(signal.SIGINT)
        elif case == 'terminate':
            child.send_signal(signal.SIGTERM)
        elif case == 'hangup':
            child.send_signal(signal.SIGHUP)
        elif case == 'suspend':
            child.send_signal(signal.SIGTSTP)
            deadline = time.monotonic() + 10
            while True:
                pid, status = os.waitpid(child.pid, os.WUNTRACED | os.WNOHANG)
                if pid:
                    assert os.WIFSTOPPED(status), status
                    break
                assert time.monotonic() < deadline, 'Watch did not suspend'
                time.sleep(0.02)
            assert termios.tcgetattr(slave) == before, 'Suspend left terminal modes changed'
            read_until(b'\x1b[?1049l')
            seen.clear()
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 16, 80, 0, 0))
            child.send_signal(signal.SIGCONT)
            read_until(b'Dutchman Print')
            assert termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON) == 0
            os.write(master, b'q')
    status = child.wait(timeout=10)
    assert status == {'quit': 0, 'interrupt': 130, 'terminate': 143, 'hangup': 129, 'error': 1, 'suspend': 0, 'no-color': 0, 'resize': 0}[case], (case, status, bytes(seen))
    assert termios.tcgetattr(slave) == before, case
    # Collect the flushed screen restoration sequence after the child exits.
    while select.select([master], [], [], 0.1)[0]:
        seen.extend(os.read(master, 65536))
    assert b'\x1b[?1049l' in seen, (case, bytes(seen))
    assert b'\x1b[36m' not in seen, 'Color was not disabled'
finally:
    if child.poll() is None:
        child.kill()
        child.wait()
    os.close(master)
    os.close(slave)
