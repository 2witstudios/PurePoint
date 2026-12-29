"""What this program was given: each open descriptor, what it is, and for a connection whose it is."""
import os
import socket
import stat
import sys
import time

given = []
for number in range(1024):
    try:
        mode = os.fstat(number).st_mode
    except OSError:
        continue
    kind = next((name for name, has in (("connection", stat.S_ISSOCK), ("pipe", stat.S_ISFIFO), ("terminal", stat.S_ISCHR),
                                        ("file", stat.S_ISREG), ("folder", stat.S_ISDIR)) if has(mode)), "other")
    if kind == "connection":
        with socket.socket(fileno=os.dup(number)) as one:
            kind += f"<{one.getsockname()!r}-{one.getpeername()!r}>".replace(" ", "")
    given.append(f"{number}:{kind}")
print("GIVEN", *given, "END", flush=True)
if "stay" in sys.argv:
    time.sleep(600)
