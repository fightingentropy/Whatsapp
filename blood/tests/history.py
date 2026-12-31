"""Exercise both SQLite engines in one synthetic, detached desktop fixture."""
import argparse
import json
from pathlib import Path
import runpy
import subprocess
import tempfile

TESTS = Path(__file__).resolve().parent
BENCH = runpy.run_path(str(TESTS / "benchmark.py"))


def exercise(exe, home):
    policy = """(version 1)(allow default)(deny network*)(deny process-fork)
                (deny file-read* (regex #"/Library/Keychains/"))
                (deny file-write*)(allow file-write* (subpath (param "Scratch")) (literal "/dev/null"))"""
    output = subprocess.check_output(
        ["/usr/bin/sandbox-exec", "-D", f"Scratch={home}", "-p", policy, exe,
         "--demo", "--demo-page", "blood-history-db"],
        cwd=home, env=BENCH["isolated"](home), timeout=120, text=True)
    result = json.loads(output)
    assert not list(home.rglob("*.db"))
    assert result["catalog"] == {"wake_frames": 33, "templates": 37, "migrations": 15, "identity_transitions": 64}
    assert result["history_comparisons"] == 3247
    assert result["worker_comparisons"] == 144
    assert result["group_comparisons"] == 283
    assert result["replay_comparisons"] == 433
    assert result["term_comparisons"] == 3645
    assert len(result["indexes"]) == 6
    assert set(result["timing"]) == {"oldest", "single", "page", "range", "recent",
                                     "older", "scope", "unread", "status", "batch",
                                     "existing_schema", "identity_merge", "identity_replay", "pending_aliases"}
    for case in result["timing"].values():
        for i, key in enumerate(("rust_ns", "blood_ns")):
            assert len(case[key]) == 11
            assert sorted(case[key])[5] == case["median_ns"][i]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="?", type=Path, default=TESTS.parent / "dist")
    parser.add_argument("--debug", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="wa-history-") as directory:
        base = Path(directory).resolve()
        exe, inputs = BENCH["stage"](args.directory.resolve(), base / "fixture", not args.debug)
        home = base / "profile"
        home.mkdir()
        result = exercise(exe, home)
        result["inputs"] = inputs
        print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
