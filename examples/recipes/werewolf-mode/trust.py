# Approves a file or library the way you would: on a terminal, with keypresses.
# The test runs `comb trust` through this because comb refuses without a terminal.
import os
import pty
import sys
import time

pid, fd = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])
out = b""
stage = 0
while True:
    try:
        chunk = os.read(fd, 4096)
    except OSError:
        break
    if not chunk:
        break
    out += chunk
    if stage == 0 and b"[y/N]" in out:
        time.sleep(0.3)  # comb switches the terminal to raw mode, which drops earlier input
        os.write(fd, b"y")
        stage = 2
    elif stage == 0 and b"pprove all" in out:
        time.sleep(0.3)
        os.write(fd, b"A")
        stage = 1
    elif stage == 1 and b"[Enter] apply" in out:
        time.sleep(0.1)
        os.write(fd, b"\r")
        stage = 2
_, status = os.waitpid(pid, 0)
sys.stdout.write(out.decode(errors="replace"))
sys.exit(os.waitstatus_to_exitcode(status))
