#!/usr/bin/env python3
"""Test the desktop launch grammar without a window, linked session or real archive."""
import argparse
import json
from pathlib import Path
import shlex
import subprocess
import tempfile

POLICY = """(version 1)(allow default)(deny network*)(deny process-fork)(deny file-write*)
(deny file-read* (regex #"/Library/Keychains/"))
(allow file-write* (subpath (param "Scratch")) (literal "/dev/null"))"""

def run(binary, home, cmd, expected):
    env = dict(HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=str(home)+"/",
               PATH="/usr/bin:/bin", LANG="en_US.UTF-8", NO_COLOR="1")
    proc = subprocess.run(
        ["/usr/bin/sandbox-exec", "-D", f"Scratch={home}", "-p", POLICY, binary, *shlex.split(cmd)],
        env=env, cwd=home, stdin=subprocess.DEVNULL, capture_output=True, timeout=10, text=True)
    assert proc.returncode == expected, (cmd, expected, proc.returncode, proc.stdout, proc.stderr)
    return proc.stdout, proc.stderr


def diagnostics(binary, home):
    cases = []
    for flag in ("-h", "--help"):
        for prefix in ("", "--demo", "--renderer=metal", "agent", "agent call",
                       "agent status", "agent mcp", "agent tools", "agent --data-dir profile call"):
            cases.append((f"{prefix} {flag}", 0, "Usage: whatsapp"))
    for cmd in ("help", "help agent", "help agent call", "agent help", "agent help mcp", "agent help tools"):
        cases.append((cmd, 0, "Usage: whatsapp"))
    for cmd in ("-V", "--version", "--demo --version", "--renderer=metal -V"):
        cases.append((cmd, 0, "whatsapp "))
    for cmd in ("agent", "agent call", "agent --data-dir", "agent --version", "agent status extra",
                "agent call --bad", "agent call a b c", "agent --bad", "agent tool", "agent satus",
                "agnt", "--verbo", "--not-a-command", "--renderer", "--renderer bad",
                "--demo=1", "--demo --demo", "--demo-shot", "--demo-page --help",
                "--demo --demo-page chat --demo-page x", "--renderer mistal", "agent --data-dir= tools",
                "--renderer open-gl", "--renderer metal --renderer metal", "agent call --",
                "agent --data-dir first --data-dir second tools", "--demo-size 719x480",
                "--demo-size 1000x2161", "--demo-size 3841x600", "--demo-size=720x479",
                "--demo-page", "--demo-shot=", "--demo-tour", "--demo-size=720x480 agent --bad"):
        cases.append((cmd, 2, "Usage:" if cmd == "agent" else "error:"))
    for cmd, code, expected in cases:
        actual = run(binary, home, cmd, code)
        assert not actual[0 if code else 1], (cmd, actual)
        assert expected in actual[1 if code else 0], (cmd, actual)
    return len(cases)


def routing(binary, home):
    tools = json.loads(run(binary, home, "agent tools", 0)[0])
    for prefix in ("--renderer=metal", "--demo", "--demo-page agent",
                   "--demo-page=chat --demo-size 720x480 --demo-shot out.png"):
        assert json.loads(run(binary, home, f"{prefix} agent tools", 0)[0]) == tools
    assert not (home / "out.png").exists()
    # A shot alone must never open the live profile even without --demo.
    run(binary, home, "--renderer metal --demo-shot 'file 📷 =1.png' --demo-size=720x480", 0)
    assert (home / "file 📷 =1.png").read_bytes()[16:24] == bytes.fromhex('000005a0000003c0')
    assert not list(home.rglob('*.db')) and not list(home.rglob('session.lock'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("launcher", type=Path)
    binary = parser.parse_args().launcher.resolve()
    if binary.is_dir():
        binary /= "Contents/MacOS/whatsapp"
    with tempfile.TemporaryDirectory(prefix="wa-launch-") as scratch:
        home = Path(scratch).resolve()
        count = diagnostics(binary, home)
        routing(binary, home)
        print(f"{count} diagnostics, agent routing and detached screenshots passed.")


if __name__ == "__main__":
    main()
