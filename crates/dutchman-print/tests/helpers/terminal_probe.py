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


def drive(command, case):
    master, slave = pty.openpty()
    saved = termios.tcgetattr(slave)
    # A group of its own, as a shell with job control gives each job. A session of its own has
    # nobody to continue it, like a command run over ssh.
    alone = case == 'ctrl-z-without-job-control'
    child = subprocess.Popen(command, stdin=slave, stderr=slave, stdout=subprocess.PIPE,
                             preexec_fn=os.setsid if alone else os.setpgrp)
    transcript = b''
    deadline = time.monotonic() + 20

    def wait_for(done):
        nonlocal transcript
        while not done():
            assert time.monotonic() < deadline, (case, transcript)
            if select.select([master], [], [], 0.01)[0]:
                transcript += os.read(master, 4096)
            assert len(transcript) < 65536, transcript

    def stopped():
        pid, status = os.waitpid(child.pid, os.WNOHANG | os.WUNTRACED)
        if pid == 0:
            return False
        assert os.WIFSTOPPED(status), (case, status, transcript)
        return True

    def echo():
        return termios.tcgetattr(slave)[3] & termios.ECHO

    try:
        wait_for(lambda: b'Secret: ' in transcript)
        quiet = termios.tcgetattr(slave)
        assert not quiet[3] & termios.ECHO, quiet
        assert quiet[3] & termios.ECHONL, quiet
        ends = {'interrupt': signal.SIGINT, 'quit': signal.SIGQUIT,
                'terminate': signal.SIGTERM, 'hangup': signal.SIGHUP}
        if case in ends:
            child.send_signal(ends[case])
        else:
            if case == 'stop':
                # Twice: the listeners must survive the first round.
                for _ in range(2):
                    child.send_signal(signal.SIGTSTP)
                    wait_for(stopped)
                    assert termios.tcgetattr(slave) == saved, transcript
                    child.send_signal(signal.SIGCONT)
                    wait_for(lambda: not echo())
            elif case == 'continued':
                # Stopped without warning, then a shell that turned echo back on.
                child.send_signal(signal.SIGSTOP)
                wait_for(stopped)
                termios.tcsetattr(slave, termios.TCSANOW, saved)
                child.send_signal(signal.SIGCONT)
                wait_for(lambda: not echo())
            elif alone:
                child.send_signal(signal.SIGTSTP)
            os.write(master, b'synthetic-answer\n')
        output, _ = child.communicate(timeout=10)
        while select.select([master], [], [], 0)[0]:
            try:
                transcript += os.read(master, 4096)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                break
        assert termios.tcgetattr(slave) == saved, (case, transcript)
        assert b'This terminal shows' not in transcript, transcript
        if case in ends:
            assert child.returncode == 128 + ends[case], (case, child.returncode, transcript)
            assert b'Stopped. No file was written.' in transcript, transcript
        else:
            assert child.returncode == 0, (case, output, transcript)
            assert b'1 passed' in output, output
            assert b'synthetic-answer' not in transcript, transcript
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        os.close(master)
        os.close(slave)


if __name__ == '__main__':
    for case in ('answer', 'interrupt', 'quit', 'terminate', 'hangup', 'stop', 'continued',
                 'ctrl-z-without-job-control'):
        os.environ['PRINT_INIT_TTY_CASE'] = case
        drive([sys.argv[1], '--exact', 'init::tests::terminal_tty_child', '--nocapture'], case)
