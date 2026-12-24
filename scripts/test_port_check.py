"""port_check unit tests: python scripts/test_port_check.py."""
import subprocess
import sys
import unittest
from unittest.mock import patch

import port_check


class PortCheckTests(unittest.TestCase):
    def test_runs_nightly_fmt_then_dev_check_full(self):
        commands = port_check.commands()
        self.assertEqual(commands[0], ("cargo", "+nightly", "fmt", "--all", "--check"))
        self.assertEqual(commands[1][0], sys.executable)
        self.assertTrue(commands[1][1].endswith("dev_check.py"))
        self.assertEqual(commands[1][2:], ("full",))

    def test_runs_every_check_and_fails_if_one_fails(self):
        ran = []

        def run(*args):
            ran.append(args)
            if "fmt" in args:
                raise subprocess.CalledProcessError(1, args)

        with patch("dev_check.run", side_effect=run), \
                patch("sys.stderr"), patch("sys.stdout"):
            self.assertEqual(port_check.main(), 1)
        self.assertEqual(ran, port_check.commands())

    def test_passes_when_every_check_passes(self):
        with patch("dev_check.run"), patch("sys.stdout"):
            self.assertEqual(port_check.main(), 0)


if __name__ == "__main__":
    unittest.main()
