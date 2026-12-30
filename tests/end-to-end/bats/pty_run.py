"""Run a shell command in a pseudo console on Windows (pty_run in setup.bash).

Windows has no script(1). pywinpty gives the command a console of its own,
so joy sees a terminal on its input and its output. What the command
wrote goes to standard output without the console's control sequences,
and its exit code is the exit code of this program.

Usage: python pty_run.py <path of bash.exe> <shell command>
"""

import re
import sys
import threading

from winpty import PtyProcess

# A case never waits longer than this for its command.
LIMIT_SECONDS = 120

CONTROL = re.compile(
    r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)"  # title and the like
    r"|\x1b\[[0-?]*[ -/]*[@-~]"  # colours, cursor, erase
    r"|\x1b[@-Z\\-_=>]"  # single-character sequences
)


def main() -> int:
    bash, command = sys.argv[1], sys.argv[2]
    # wide, so that the console wraps no line a case looks for
    process = PtyProcess.spawn([bash, "-c", command], dimensions=(50, 400))
    timed_out = threading.Event()

    def stop() -> None:
        timed_out.set()
        process.terminate(force=True)

    watchdog = threading.Timer(LIMIT_SECONDS, stop)
    watchdog.daemon = True
    watchdog.start()
    said = []
    while True:
        try:
            said.append(process.read(4096))
        except EOFError:
            break
    process.wait()
    watchdog.cancel()
    text = CONTROL.sub("", "".join(said)).replace("\r\n", "\n").replace("\r", "")
    sys.stdout.buffer.write(text.encode("utf-8"))
    sys.stdout.buffer.flush()
    if timed_out.is_set():
        sys.stderr.write(f"pty_run: no end after {LIMIT_SECONDS} seconds\n")
        return 124
    return process.exitstatus or 0


if __name__ == "__main__":
    sys.exit(main())
