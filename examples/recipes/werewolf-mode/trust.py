# Approves a library the way you would: on a terminal, with a keypress.
# The test runs `comb trust` through this because comb refuses without a terminal.
import os
import pty
import sys
import time

pid, fd = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])
out = b""
sent = False
while True:
    try:
        chunk = os.read(fd, 4096)
    except OSError:
        break
    if not chunk:
        break
    out += chunk
    if not sent and b"[y/N]" in out:
        time.sleep(0.3)  # comb switches the terminal to raw mode, which drops earlier input
        os.write(fd, b"y")
        sent = True
_, status = os.waitpid(pid, 0)
sys.stdout.write(out.decode(errors="replace"))
sys.exit(os.waitstatus_to_exitcode(status))
