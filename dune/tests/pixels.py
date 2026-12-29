"""Compare offline window data independently of the timed benchmark."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile
import zlib

TESTS = Path(__file__).resolve().parent
BENCH = runpy.run_path(str(TESTS / "benchmark.py"))
SMOKE = runpy.run_path(str(TESTS / "smoke.py"))
# The two new state-machine replays require the new fixture ABI. Everything
# else was available in the previous distribution at 1b17d66.
SHARED = [s for s in SMOKE["SCENES"] if s not in ("dune-sheets", "dune-inbox")]


def digest(path):
    """Hash the PNG sample layout and uncompressed filtered rows, ignoring metadata."""
    SMOKE["image_test"](path)
    data = path.read_bytes()
    offset = 8
    compressed = bytearray()
    while offset < len(data):
        size = int.from_bytes(data[offset:offset + 4], "big")
        if data[offset + 4:offset + 8] == b"IDAT":
            compressed.extend(data[offset + 8:offset + 8 + size])
        offset += size + 12
    return hashlib.sha256(data[16:29] + zlib.decompress(compressed)).hexdigest()


def render(exe, folder, scene, label, delay):
    home = folder / label
    home.mkdir()
    shot = home / (scene + ".png")
    subprocess.run([exe, "--demo", "--demo-page", scene, "--demo-shot", shot,
                    "--demo-shot-delay", str(delay)], cwd=home, env=BENCH["isolated"](home),
                   timeout=60, stdout=subprocess.DEVNULL, check=True)
    assert not list(home.rglob("session.db"))
    return shot, digest(shot)


def compare(programs, folder, scene, keep, delay):
    pairs = {"before": [], "after": []}
    with tempfile.TemporaryDirectory(dir=folder) as work:
        for version in ("before", "after", "after", "before"):
            name = version + str(len(pairs[version]))
            pairs[version].append(render(programs[version], Path(work), scene, name, delay))
            old, new = [[code for _, code in rows] for rows in pairs.values()]
            if set(old).intersection(new):
                break
        matched = bool(set(old).intersection(new))
        if not matched and keep:
            for rows in pairs.values():
                for shot, _ in rows:
                    shutil.copyfile(shot, keep / (shot.parent.name + "-" + shot.name))
    return dict(match=matched, before=old, after=new)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--keep-differences", type=Path, help="New folder for differing demo frames")
    parser.add_argument("--delay-ms", type=int, default=220, help="Capture delay for animation comparisons")
    parser.add_argument("--scene", action="append", choices=SHARED)
    args = parser.parse_args()
    if not 1 <= args.delay_ms <= 10000:
        parser.error("Use a capture delay from 1 to 10000 ms")
    if args.keep_differences:
        args.keep_differences.mkdir()
    with tempfile.TemporaryDirectory(prefix="wa-rows-") as tmp:
        folder = Path(tmp)
        programs, inputs = {}, {}
        for key, src in [("before", args.before), ("after", args.after)]:
            programs[key], inputs[key] = BENCH["stage"](src.resolve(), folder / key, True)
        rows = {s: compare(programs, folder, s, args.keep_differences, args.delay_ms) for s in args.scene or SHARED}
        different = [name for name, result in rows.items() if not result["match"]]
        print(json.dumps(dict(delay_ms=args.delay_ms, inputs=inputs, differences=different, frames=rows), indent=2))
        if different:
            raise SystemExit("Inspect differing frames: " + ", ".join(different))


if __name__ == "__main__":
    main()
