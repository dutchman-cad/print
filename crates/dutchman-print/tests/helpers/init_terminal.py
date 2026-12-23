"""Answers a command's questions on a private terminal; no printer connections.

Arguments: a JSON list of [prompt, answer] pairs, then the command. A null answer sends the
interrupt that Ctrl-C sends. Prints what the terminal showed and exits as the command did.
"""
import errno
import json
import os
import pty
import select
import signal
import subprocess
import sys
import termios
import time

steps = json.loads(sys.argv[1])
master, slave = pty.openpty()
saved = termios.tcgetattr(slave)


def reset_signals():
    # A launcher may ignore terminal signals; exec preserves ignored dispositions.
    signal.signal(signal.SIGINT, signal.SIG_DFL)


child = subprocess.Popen(sys.argv[2:], stdin=slave, stdout=slave, stderr=slave,
                         preexec_fn=reset_signals)
shown = b''
used = 0


def read(wait):
    global shown
    if not select.select([master], [], [], wait)[0]:
        return False
    try:
        shown += os.read(master, 4096)
    except OSError as error:
        if error.errno != errno.EIO:
            raise
        return False
    assert len(shown) < 65536, shown
    return True


try:
    deadline = time.monotonic() + 60
    for prompt, answer in steps:
        while (found := shown.find(prompt.encode(), used)) < 0:
            assert time.monotonic() < deadline, (prompt, shown)
            assert child.poll() is None or read(0.1), (prompt, shown)
            read(0.1)
        used = found + len(prompt)
        if answer is None:
            # Let the runtime register its Ctrl-C listener before sending it.
            time.sleep(0.2)
            child.send_signal(signal.SIGINT)
        else:
            os.write(master, answer.encode() + b'\n')
    while child.poll() is None:
        assert time.monotonic() < deadline, shown
        read(0.1)
    while read(0):
        pass
    assert termios.tcgetattr(slave) == saved, shown
    sys.stdout.buffer.write(shown)
finally:
    if child.poll() is None:
        child.kill()
        child.wait()
sys.exit(child.returncode if child.returncode >= 0 else 128 - child.returncode)
