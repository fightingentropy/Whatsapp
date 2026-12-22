#!/usr/bin/env python3
"""Measure the offline demo app: launch, idle, a playing GIF, and scrolling many photos.

  python3 scripts/perf.py                      build this checkout and measure it
  python3 scripts/perf.py --against OLD        also measure OLD, an earlier release
                                               build made with --features demo
  python3 scripts/perf.py --binary NEW --against OLD     compare without building

With --against, runs alternate between OLD, a second copy of OLD and the new
build. The two OLD columns show how much a figure moves on its own. Demo windows
open on screen and must stay in front: macOS gives a window behind another app
far less work, so figures from a run that lost the front are left out. Nothing
touches a linked account; every run gets an empty temporary home folder, deleted
afterwards.
"""

import argparse
import ctypes
import json
import os
import pathlib
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
LIBC = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)


class Usage(ctypes.Structure):
    # rusage_info_v6 from the macOS SDK's sys/resource.h.
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [
        (name, ctypes.c_uint64)
        for name in (
            "user_time", "system_time", "pkg_idle_wkups", "interrupt_wkups",
            "pageins", "wired_size", "resident_size", "phys_footprint",
            "proc_start_abstime", "proc_exit_abstime", "child_user_time",
            "child_system_time", "child_pkg_idle_wkups", "child_interrupt_wkups",
            "child_pageins", "child_elapsed_abstime", "diskio_bytesread",
            "diskio_byteswritten", "cpu_time_qos_default",
            "cpu_time_qos_maintenance", "cpu_time_qos_background",
            "cpu_time_qos_utility", "cpu_time_qos_legacy",
            "cpu_time_qos_user_initiated", "cpu_time_qos_user_interactive",
            "billed_system_time", "serviced_system_time", "logical_writes",
            "lifetime_max_phys_footprint", "instructions", "cycles",
            "billed_energy", "serviced_energy", "interval_max_phys_footprint",
            "runnable_time", "flags", "user_ptime", "system_ptime",
            "pinstructions", "pcycles", "energy_nj", "penergy_nj",
            "secure_time_in_system", "secure_ptime_in_system", "neural_footprint",
            "lifetime_max_neural_footprint", "interval_max_neural_footprint",
        )
    ] + [("reserved", ctypes.c_uint64 * 9)]


def usage(pid):
    out = Usage()
    if LIBC.proc_pid_rusage(pid, 6, ctypes.byref(out)) != 0:
        raise RuntimeError(f"no usage counters for process {pid}")
    return out


def tick_ms():
    numbers = (ctypes.c_uint32 * 2)()
    LIBC.mach_timebase_info(numbers)
    return numbers[0] / numbers[1] / 1e6


TICK_MS = tick_ms()
MIB = 1048576


def start(binary, home, *arguments):
    # Only what a window needs: no account folders, proxies or tokens leak in.
    environment = {
        "HOME": str(home), "TMPDIR": f"{home}/", "PATH": "/usr/bin:/bin",
        "LANG": "en_GB.UTF-8", "RUST_LOG": "eframe::native::run=trace",
    }
    with open(home / "log", "wb") as log:
        return subprocess.Popen(
            [str(binary), "--demo", *arguments], env=environment, cwd=home,
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=log,
        )


def front(detail):
    """What macOS says about the app in front: its "name" or "pid"."""
    def ask(*arguments):
        return subprocess.run(["/usr/bin/lsappinfo", *arguments], capture_output=True, text=True).stdout
    return ask("info", "-only", detail, ask("front").strip())


def in_front(pid):
    return f"pid = {pid} " in front("pid")


def watch(process, home, settle, seconds):
    """What the process used up to `settle` seconds, and per second after that."""
    def redraws():
        return (home / "log").read_bytes().count(b"request_redraw for")
    try:
        time.sleep(settle)
        seen = in_front(process.pid)
        first, drawn, began = usage(process.pid), redraws(), time.monotonic()
        time.sleep(seconds)
        last, drawn, seconds = usage(process.pid), redraws() - drawn, time.monotonic() - began
        seen = seen and in_front(process.pid)
    finally:
        process.send_signal(signal.SIGKILL)
        process.wait()
    before, after = totals(first), totals(last)
    rates = {
        "redraws/s": drawn / seconds,
        "CPU %": (after["CPU ms"] - before["CPU ms"]) / seconds / 10,
        "power mW": (after["energy mJ"] - before["energy mJ"]) / seconds,
        "footprint MiB": last.phys_footprint / MIB,
    }
    return before, rates if seen else dict.fromkeys(rates)


def finished(process, limit):
    """Waits for the exit but leaves the process readable, for its counters."""
    siginfo = ctypes.create_string_buffer(256)
    deadline = time.monotonic() + limit
    while time.monotonic() < deadline:
        # WNOHANG | WEXITED | WNOWAIT; the pid is filled in once it has exited.
        LIBC.waitid(1, process.pid, siginfo, 1 | 4 | 0x20)
        if ctypes.c_int.from_buffer(siginfo, 12).value == process.pid:
            totals = usage(process.pid)
            if process.wait() != 0:
                raise RuntimeError(f"the demo failed with status {process.returncode}")
            return totals
        time.sleep(0.01)
    process.kill()
    process.wait()
    raise RuntimeError("the demo did not finish; is its window covered or the display asleep?")


def totals(counters):
    return {
        "CPU ms": (counters.user_time + counters.system_time) * TICK_MS,
        "instructions M": counters.instructions / 1e6,
        "energy mJ": counters.energy_nj / 1e6,
        "peak footprint MiB": counters.lifetime_max_phys_footprint / MIB,
    }


def photos(binary, home):
    """Scrolls up through 60 downloaded photos, 240 frames of 80 points."""
    report = home / "report.json"
    process = start(binary, home, "--demo-page", "photos", "--demo-benchmark", str(report),
                    "--demo-benchmark-scroll")
    result = totals(finished(process, 60))
    frames = json.loads(report.read_text())
    result |= {
        "start to first frame ms": frames["first_ui_frame_ms"],
        "frame CPU ms, median": frames["cpu_frame_ms"]["median"],
        "frame CPU ms, 95th percentile": frames["cpu_frame_ms"]["p95"],
    }
    # A window that is covered draws too few frames to scroll the whole way.
    scrolled = frames["first_scroll_offset"] - frames["last_scroll_offset"] > 5000
    return result if scrolled else dict.fromkeys(result)


def launch(binary, home):
    """Opens the ordinary demo chat, then leaves it alone with the caret blinking."""
    spent, idle = watch(start(binary, home), home, 2, 2)
    return {f"{name}, first 2 s": spent[name] for name in ("CPU ms", "instructions M", "energy mJ")} | {
        f"idle {name}": value for name, value in idle.items()}


def gif(binary, home):
    """Shows a chat with a short GIF clip playing in it."""
    return watch(start(binary, home, "--demo-page", "video"), home, 1, 1.8)[1]


SCENARIOS = {"launch": launch, "gif": gif, "photos": photos}


def spread(values):
    if len(values) < 2:
        return 0.0
    low, _, high = statistics.quantiles(values, n=4, method="inclusive")
    return high - low


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--binary", type=pathlib.Path, help="a demo build to measure instead of building")
    parser.add_argument("--against", type=pathlib.Path, help="an earlier demo build to compare with")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--only", choices=SCENARIOS, action="append", help="may be repeated")
    options = parser.parse_args()
    if sys.platform != "darwin" or options.runs < 1:
        parser.error("requires macOS and at least one run")
    if "loginwindow" in front("name"):
        parser.exit(1, "The screen is locked, so no window can be measured. Unlock it first.\n")
    binary = options.binary
    if binary is None:
        environment = dict(os.environ, CARGO_TARGET_DIR=os.environ.get("CARGO_TARGET_DIR", str(ROOT / "target")))
        subprocess.run(
            ["cargo", "build", "--locked", "--release", "--features", "demo", "--bin", "whatsapp"],
            cwd=ROOT, env=environment, check=True,
        )
        binary = pathlib.Path(environment["CARGO_TARGET_DIR"]) / "aarch64-apple-darwin/release/whatsapp"
    builds = {"this build": binary.resolve(strict=True)}
    if options.against:
        old = options.against.resolve(strict=True)
        builds = {"old": old, "old again": old} | builds
    for name, scenario in SCENARIOS.items():
        if options.only and name not in options.only:
            continue
        samples = {build: [] for build in builds}
        for run in range(options.runs):
            order = list(builds)
            order = order[run % len(order):] + order[:run % len(order)]
            for build in order:
                home = pathlib.Path(tempfile.mkdtemp(prefix="whatsapp-perf-"))
                try:
                    samples[build].append(scenario(builds[build], home))
                finally:
                    shutil.rmtree(home, ignore_errors=True)
        print(f"\n{name}: {scenario.__doc__.strip()}  Median ± interquartile range of {options.runs} runs, or of the number in brackets.")
        print(f"{'':32}" + "".join(f"{build:>22}" for build in builds))
        for metric in samples["this build"][0]:
            cells = []
            for build in builds:
                values = [row[metric] for row in samples[build] if row[metric] is not None]
                cell = f"{statistics.median(values):.4g} ± {spread(values):.2g}" if values else "not in view"
                cells.append(cell + (f" ({len(values)})" if 0 < len(values) < options.runs else ""))
            print(f"{metric:32}" + "".join(f"{cell:>22}" for cell in cells))


if __name__ == "__main__":
    main()
