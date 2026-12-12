"""Bounded PTY driver for isolated terminal tests; no printer connections."""
import errno
import os
import pty
import select
import signal
import subprocess
import sys
import termios
import time


def drive(command, marker, answer=None, interrupt=False):
    master, slave = pty.openpty()
    saved = termios.tcgetattr(slave)
    child = subprocess.Popen(command, stdin=slave, stderr=slave, stdout=subprocess.PIPE)
    transcript = b''
    try:
        deadline = time.monotonic() + 10
        while marker not in transcript:
            assert time.monotonic() < deadline, transcript
            ready, _, _ = select.select([master], [], [], 0.1)
            if ready:
                transcript += os.read(master, 4096)
            assert len(transcript) < 65536, transcript
        if answer is not None:
            quiet = termios.tcgetattr(slave)
            assert not quiet[3] & termios.ECHO, quiet
            assert quiet[3] & termios.ECHONL, quiet
            if interrupt:
                # Let the runtime register its Ctrl-C listener before sending it.
                time.sleep(0.1)
                child.send_signal(signal.SIGINT)
            else:
                os.write(master, answer)
        output, _ = child.communicate(timeout=10)
        while select.select([master], [], [], 0)[0]:
            try:
                transcript += os.read(master, 4096)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                break
        assert termios.tcgetattr(slave) == saved, transcript
        assert b'This terminal shows' not in transcript, transcript
        if interrupt:
            assert child.returncode == 130, (child.returncode, transcript)
            assert b'Stopped. No file was written.' in transcript, transcript
        else:
            assert child.returncode == 0, (output, transcript)
            assert b'1 passed' in output, output
            assert b'synthetic-answer' not in transcript, transcript
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        os.close(master)
        os.close(slave)


if __name__ == '__main__':
    for case in ('answer', 'interrupt'):
        os.environ['PRINT_INIT_TTY_CASE'] = case
        drive([sys.argv[1], '--exact', 'init::tests::terminal_tty_child', '--nocapture'],
              b'Secret: ', b'synthetic-answer\n', case == 'interrupt')
