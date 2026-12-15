"""Bound the lifetime of a CLI launcher and all processes inheriting its pipes."""

from contextlib import contextmanager
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading

if os.name == "nt":
    import ctypes
    from ctypes.wintypes import HANDLE
    import uuid

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.restype = HANDLE
    kernel.OpenJobObjectW.restype = HANDLE


def _launch_in_job(name, command):
    # Join before launching anything. Assigning an already running launcher
    # can miss a child spawned before the parent gets scheduled again.
    job = kernel.OpenJobObjectW(0x0001, False, name)  # JOB_OBJECT_ASSIGN_PROCESS
    if not job or not kernel.AssignProcessToJobObject(HANDLE(job), HANDLE(-1)):
        raise ctypes.WinError(ctypes.get_last_error())
    kernel.CloseHandle(HANDLE(job))
    return subprocess.call(command, stdin=sys.stdin, stdout=sys.stdout, stderr=sys.stderr)


@contextmanager
def process_tree(command, *, cwd, env, timeout, stderr=subprocess.PIPE):
    """Keep stdio live for RPC while enforcing the same deadline as batch calls."""
    job = None
    args = command
    if os.name == "nt":
        name = f"guildrelay-{uuid.uuid4()}"
        job = kernel.CreateJobObjectW(None, name)
        if not job:
            raise ctypes.WinError(ctypes.get_last_error())
        args = [sys.executable, "-B", str(Path(__file__).resolve()), name, *command]

    expired = threading.Event()
    try:
        with subprocess.Popen(args, cwd=cwd, env=env, encoding="utf-8", start_new_session=os.name != "nt",
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr) as process:
            def stop():
                if job:
                    kernel.TerminateJobObject(HANDLE(job), 1)
                    # The deadline may have elapsed before the helper joined.
                    if process.poll() is None:
                        process.kill()
                else:
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass

            def expire():
                expired.set()
                stop()

            timer = threading.Timer(timeout, expire)
            timer.start()
            try:
                yield process
                if not process.stdin.closed:
                    process.stdin.close()
                process.wait()
            except BaseException:
                if not expired.is_set():
                    stop()
                raise
            finally:
                timer.cancel()
                timer.join()
                if expired.is_set():
                    raise subprocess.TimeoutExpired(command, timeout)
    finally:
        if job:
            kernel.CloseHandle(HANDLE(job))


if __name__ == "__main__":
    sys.exit(_launch_in_job(sys.argv[1], sys.argv[2:]))
