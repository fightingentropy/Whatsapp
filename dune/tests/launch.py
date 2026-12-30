#!/usr/bin/env python3
"""Test the desktop launch grammar without a window, linked session or real archive."""
import argparse
import json
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
POLICY = """(version 1)(allow default)(deny network*)(deny process-fork)(deny file-write*)
(deny file-read* (regex #"/Library/Keychains/"))
(allow file-write* (subpath (param "Scratch")) (literal "/dev/null"))"""

# Accept the launch plan and stop before AppKit. Test both directions of the
# loader's ABI guard and ensure argument errors never reach this stub.
STUB = r"""
#import "Host.h"
uint32_t wa_abi(void) { return ABI; }
uint32_t wa_prepare(WAEngine engine, WAWorker worker, const uint8_t *data, size_t size) {
    return fwrite(data, 1, size, stdout) == size ? 0 : 1;
}
void wa_start(void) { abort(); }
void wa_input(void) { abort(); }
void wa_step(void) { abort(); }
void wa_stop(void) { abort(); }
void wa_index(void) { abort(); }
void wa_lookup(void) { abort(); }
void wa_project(void) { abort(); }
"""


def run(binary, home, cmd, expected):
    env = dict(HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=str(home)+"/",
               PATH="/usr/bin:/bin", LANG="en_US.UTF-8", NO_COLOR="1")
    proc = subprocess.run(
        ["/usr/bin/sandbox-exec", "-D", f"Scratch={home}", "-p", POLICY, binary, *shlex.split(cmd)],
        env=env, cwd=home, stdin=subprocess.DEVNULL, capture_output=True, timeout=10, text=True)
    assert proc.returncode == expected, (cmd, expected, proc.returncode, proc.stdout, proc.stderr)
    return proc.stdout, proc.stderr


def stub(path, abi):
    subprocess.run(
        ["xcrun", "clang", "-fobjc-arc", "-std=c23", "-arch", "arm64", "-framework", "AppKit",
         "-I", ROOT/"native", f"-DABI={abi}", "-dynamiclib", "-x", "objective-c", "-", "-o", path],
        input=STUB, text=True, check=True)


def diagnostics(binary, home, reference):
    cases = []
    for flag in ("-h", "--help"):
        for prefix in ("", "--demo", "-v", "--renderer=metal", "--renderer open-gl",
                       "--renderer=open-gl --demo", "--demo-tour", "agent", "agent call",
                       "agent status", "agent mcp", "agent tools", "agent --data-dir profile call"):
            cases.append((f"{prefix} {flag}", 0, "Usage: whatsapp"))
    for cmd in ("help", "help agent", "help agent call", "agent help", "agent help mcp", "agent help tools"):
        cases.append((cmd, 0, "Usage: whatsapp"))
    for cmd in ("-V", "--version", "--demo --version", "-vV", "--renderer open-gl -V"):
        cases.append((cmd, 0, "whatsapp "))
    for cmd in ("agent", "agent call", "agent --data-dir", "agent --version", "agent status extra",
                "agent call --bad", "agent call a b c", "agent --bad", "agent tool", "agent satus",
                "agnt", "--verbo", "--not-a-command", "--renderer", "--renderer bad", "--verbose -v",
                "--demo-shot-delay invalid", "--demo-tour --demo-page chat", "--demo-page chat --demo-tour",
                "--demo-shot-delay ++1", "--demo-shot-delay 18446744073709551616", "--demo --demo",
                "--demo --demo-benchmark-scroll", "--demo-tour --demo-benchmark report", "agent call --",
                "--demo-macos --demo-tour", "--demo --demo-tour-delay 1", "--demo-page --help",
                "--demo --demo-page chat --demo-page x", "--renderer mistal", "agent --data-dir= tools",
                "--renderer open-gl --renderer metal", "agent --data-dir first --data-dir second tools"):
        cases.append((cmd, 2, "Usage:" if cmd == "agent" else "error:"))
    for cmd in ("--demo-page", "--demo-size 719x480", "--demo-size 1000x2161", "--demo-size 3841x600",
                "--demo-size=720x479", "--demo-shot=", "--demo-shot-delay", "--demo-tour-delay 10",
                "--renderer open-gl --demo-page chat"):
        cases.append((cmd, 64, ""))
    for cmd, code, expected in cases:
        actual = run(binary, home, cmd, code)
        assert not actual[0 if code else 1], (cmd, actual)
        assert expected in actual[1 if code else 0], (cmd, actual)
        if reference:
            before = run(reference/"whatsapp", home, cmd, code)
            assert actual == before, (cmd, before, actual)
    return len(cases)


def routing(binary, home):
    live = binary.parent/"libwhatsapp_core.dylib"
    demo = binary.parent/"libwhatsapp_fixture.dylib"
    stub(live, 141)
    stub(demo, 142)
    defaults = dict(fixture=False, recovery=False, demo=False, verbose=False, demo_macos=False,
                    width=1180, height=780, delay=1000, demo_shot_delay=1500, demo_size=None,
                    demo_shot=None, demo_page=None, demo_tour=False, demo_tour_events=None,
                    demo_tour_delay=None, demo_benchmark=None, demo_benchmark_scroll=False,
                    demo_full_layout=False)
    cases = [
        ("", {}),
        ("--renderer metal -v", dict(verbose=True)),
        ("--renderer=open-gl", dict(recovery=True)),
        ("--verbose --demo --demo-macos", dict(fixture=True, demo=True, verbose=True, demo_macos=True)),
        ("--demo-page agent", dict(fixture=True, demo_page="agent")),
        ("--demo --demo-size=720x480 --demo-shot-delay=0 --demo-shot 'file 📷 =1.png'",
         dict(fixture=True, demo=True, width=720, height=480, demo_size="720x480",
              demo_shot_delay=0, delay=50, demo_shot="file 📷 =1.png")),
        ("--demo-page=chat,light --demo-size 3840x2160 --demo-shot-delay +32000",
         dict(fixture=True, demo_page="chat,light", width=3840, height=2160,
              demo_size="3840x2160", demo_shot_delay=32000, delay=30000)),
        ("--demo-tour --demo-tour-delay 500 --demo-tour-events 'events log'",
         dict(fixture=True, recovery=True, demo_tour=True, demo_tour_delay=500, demo_tour_events="events log")),
        ("--demo-benchmark report --demo-benchmark-scroll --demo-full-layout --demo",
         dict(fixture=True, demo=True, recovery=True, demo_benchmark="report",
              demo_benchmark_scroll=True, demo_full_layout=True)),
        ("--renderer open-gl --demo-shot capture.png",
         dict(fixture=True, recovery=True, demo_shot="capture.png")),
    ]
    for cmd, updates in cases:
        out, err = run(binary, home, cmd, 0)
        assert not err and json.loads(out) == defaults | updates, (cmd, out, err)
    for cmd in ("--demo --demo-benchmark-scroll", "--demo-tour --demo-benchmark report",
                "--demo --demo-tour-events file", "--demo-shot-delay 18446744073709551616",
                "--demo-page chat --demo-page light", "--renderer=open-gl --renderer=metal",
                "agent --data-dir profile --data-dir other tools", "agent --data-dir --help",
                "agent --data-dir= tools", "agent tools --data-dir=", "--demo-size=720x480 agent --bad"):
        out, err = run(binary, home, cmd, 2)
        assert not out and "error:" in err, cmd
    tools = json.loads(run(binary, home, "agent tools", 0)[0])
    for prefix in ("-v", "--renderer=open-gl", "--demo --demo-macos",
                   "--demo-page=chat --demo-shot-delay=0 --demo-size 720x480 --demo-shot out.png"):
        assert json.loads(run(binary, home, f"{prefix} agent tools", 0)[0]) == tools
    swapped = binary.parent/"swap"
    live.rename(swapped)
    demo.rename(live)
    swapped.rename(demo)
    for cmd in ("", "--demo", "--renderer=open-gl", "--demo-tour"):
        assert run(binary, home, cmd, 70) == ("", "")
    assert not list(home.iterdir())
    return len(cases)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("launcher", type=Path, nargs="?", default=ROOT/"dist/whatsapp")
    parser.add_argument("--reference", type=Path, help="Previous release directory for diagnostic comparisons")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="wa-launch-") as scratch:
        base = Path(scratch).resolve()
        home = base/"home"
        home.mkdir()
        binary = base/"whatsapp"
        shutil.copy2(args.launcher, binary)
        subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", binary],
                       capture_output=True, check=True)
        count = diagnostics(binary, home, args.reference.resolve() if args.reference else None)
        plans = routing(binary, home)
        print(f"{count} diagnostics, {plans} launch plans, invalid inputs, agent flags and swapped ABIs passed.")


if __name__ == "__main__":
    main()
