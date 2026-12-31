"""Compare both CPU schedulers and hardware decoders on synthetic fixtures."""
from pathlib import Path
import argparse
import json
import runpy
import subprocess
import tempfile

TESTS = Path(__file__).resolve().parent
BENCH = runpy.run_path(str(TESTS / "benchmark.py"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="?", type=Path, default=TESTS.parent / "dist")
    parser.add_argument("--debug", action="store_true", help="Run checks on the debug fixture")
    parser.add_argument("--require-hardware", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="wa-playback-") as temp:
        base = Path(temp)
        exe, hashes = BENCH["stage"](args.directory.resolve(), base / "fixture", not args.debug)
        home = base / "profile"
        home.mkdir()
        output = subprocess.check_output(
            [exe, "--demo", "--demo-page", "blood-preview"], cwd=home,
            env=BENCH["isolated"](home), timeout=90, text=True)
        result = json.loads(output)
        assert not list(home.rglob("session.db"))
        assert [c["frames"] for c in result["clips"]] == [12, 12, 144]
        for example in result["clips"]:
            if args.require_hardware and not example["hardware"]:
                raise SystemExit("Hardware decoding was unavailable for this fixture")
        result["inputs"] = hashes
        print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
