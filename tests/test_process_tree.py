"""Regression tests for launchers whose child inherits the test's pipes."""

from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

from process_tree import process_tree


class ProcessTreeTests(unittest.TestCase):
    def test_success_preserves_output_and_exit_status(self):
        with process_tree([sys.executable, "-c", "print('done'); raise SystemExit(3)"],
                          cwd=None, env=None, timeout=10) as child:
            out, err = child.communicate()
        self.assertEqual((out, err, child.returncode), ("done\n", "", 3))

    def test_deadline_closes_inherited_pipes(self):
        # Even an exited wrapper can leave the test waiting for its child's EOF.
        worker = ("from pathlib import Path; import time; "
                  "Path('ready').write_text('ready',encoding='utf-8'); time.sleep(8)")
        for mode in ("rpc", "batch"):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as folder:
                wrapper = "import subprocess,sys; p=subprocess.Popen([sys.executable,'-c',sys.argv[1]])"
                if mode == "batch":
                    wrapper += "; p.wait()"
                start = time.monotonic()
                with self.assertRaises(subprocess.TimeoutExpired):
                    with process_tree([sys.executable, "-c", wrapper, worker],
                                      cwd=folder, env=None, timeout=2) as child:
                        if mode == "rpc":
                            child.stdout.readline()
                        else:
                            child.communicate()
                self.assertTrue((Path(folder) / "ready").is_file())
                self.assertLess(time.monotonic() - start, 6)


if __name__ == "__main__":
    unittest.main()
