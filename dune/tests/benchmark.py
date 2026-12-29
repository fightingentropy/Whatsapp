#!/usr/bin/env python3
"""Compare two Blood Dune launchers and their own detached demo libraries."""
import argparse
from contextlib import contextmanager
import json
import hashlib
import math
import os
from pathlib import Path
import platform
import runpy
import select
import shutil
import statistics
import subprocess
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
SCENES = ("chat", "chat-search", "dune-flow", "many-chats")
COMPOSER = ("typing", "emoji-complete", "picker", "staged")
# Only scenes identical on both sides of the history migration. The replay
# probes run additional assertions and are unsuitable for paired timing.
HISTORY = ("long", "photos", "chat-search", "chat-search-day")
DIRECTORY = ("info", "shortcuts", "dune-archive", "many-chats,dune-pages")
DELAY = "50"


def isolated(home):
    return dict(HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=str(home)+"/",
                PATH="/usr/bin:/bin", LANG="en_US.UTF-8")


def stage(source, folder, optimized):
    folder.mkdir()
    checksums = {}
    for filename in ["whatsapp", "libwhatsapp_fixture.dylib"]:
        # Both launchers resolve the same detached fixture name. Preserve
        # their private directory layout when selecting the optimized build.
        path = source / ("libwhatsapp_fixture_release.dylib"
                         if optimized and filename.endswith(".dylib") else filename)
        if path.is_symlink() or not path.is_file():
            raise RuntimeError(f"Missing or linked benchmark input {path}")
        copy = folder / filename
        shutil.copy2(path, copy)
        # Preserve the identity of each input before the temporary signature.
        with copy.open("rb") as handle:
            digest = hashlib.sha256()
            for block in iter(lambda: handle.read(1024 * 1024), b""):
                digest.update(block)
            checksums[path.name] = digest.hexdigest()
        subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", copy],
                       env=isolated(folder), cwd=folder, check=True, capture_output=True)
    return folder / "whatsapp", checksums


def measure(command, folder):
    # Darwin returns maximum resident size in bytes. wait4 accounts for this
    # process only, unlike the cumulative RUSAGE_CHILDREN high-water mark.
    with tempfile.TemporaryFile(dir=folder) as stdout:
        start = time.perf_counter_ns()
        proc = subprocess.Popen(command, cwd=folder, env=isolated(folder),
                                stdout=stdout, stderr=subprocess.DEVNULL)
        timer = threading.Timer(60, proc.kill)
        timer.start()
        try:
            _, status, usage = os.wait4(proc.pid, 0)
            end = time.perf_counter_ns()
            proc.returncode = os.waitstatus_to_exitcode(status)
        finally:
            timer.cancel()
        if proc.returncode:
            raise RuntimeError(f"Detached demo returned {proc.returncode}")
        stdout.seek(0)
        result = stdout.read()
    return {"wall_ms":(end-start)/1e6, "cpu_ms":(usage.ru_utime+usage.ru_stime)*1000,
            "peak_mib": usage.ru_maxrss/(1024*1024)}, result


def shots(programs, folder, rounds, scenes):
    verify = runpy.run_path(str(ROOT/"tests/smoke.py"))["image_test"]
    rows = []
    for scene in scenes:
        for trial in range(rounds + 1):
            names = list(programs)
            if trial % 2 == 0:
                names.reverse()
            for name in names:
                with tempfile.TemporaryDirectory(dir=folder) as work:
                    home = Path(work)
                    image = home/"window.png"
                    command = [programs[name],"--demo","--demo-page",scene,"--demo-shot",image,
                               "--demo-shot-delay",DELAY]
                    values, _ = measure(command,home)
                    verify(image)
                    assert not list(home.rglob("session.db"))
                    if trial:
                        rows.append(dict(version=name,case=scene,trial=trial,**values))
            if trial:
                print(f"{scene} pair {trial}/{rounds}",flush=True,file=os.sys.stderr)
    return rows


@contextmanager
def mcp(command,folder):
    proc = subprocess.Popen([*command,"mcp"], cwd=folder,env=isolated(folder),
                            stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL)
    try:
        def exchange(key,method,params):
            frame = dict(jsonrpc="2.0",method=method,params=params)
            if key is not None:
                frame["id"]=key
            line = json.dumps(frame).encode()+b"\n"
            start = time.perf_counter_ns()
            proc.stdin.write(line)
            proc.stdin.flush()
            if key is None:
                return
            while select.select([proc.stdout],[],[],12)[0]:
                raw = proc.stdout.readline()
                elapsed = (time.perf_counter_ns()-start)/1e6
                if not raw:
                    break
                response = json.loads(raw)
                if response.get("id")==key:
                    return response["result"], elapsed
            raise RuntimeError("MCP read timed out")
        exchange(1,"initialize",dict(protocolVersion="2025-11-25",capabilities={},
                                     clientInfo=dict(name="offline-timing",version="1")))
        exchange(None,"notifications/initialized",{})
        yield exchange
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
        proc.stdout.close()


def archive(programs,folder):
    db = runpy.run_path(str(ROOT/"tests/smoke.py"))["store"](folder)
    runpy.run_path(str(ROOT/"tests/archive_checks.py"))["populate"](db,folder)
    commands = {k:[exe,"--demo","agent","--data-dir",db.parent.parent] for k,exe in programs.items()}
    before = db.read_bytes()
    rows = []
    params = dict(query="PENCIL")
    for trial in range(16):
        names = list(programs)
        if trial%2==0:
            names.reverse()
        for name in names:
            values, raw = measure([*commands[name],"call","search_messages",json.dumps(params)],folder)
            assert len(json.loads(raw)["messages"])==2
            if trial:
                rows.append(dict(version=name,case="cli_search",trial=trial,**values))
    with mcp(commands["before"],folder) as old, mcp(commands["after"],folder) as new:
        for trial in range(-9,101):
            calls = [("before",old),("after",new)]
            if trial%2==0:
                calls.reverse()
            for name,call in calls:
                value,ms = call(trial+20,"tools/call",dict(name="search_messages",arguments=params))
                assert len(value["structuredContent"]["messages"])==2
                if trial>0:
                    rows.append(dict(version=name,case="mcp_search",trial=trial,wall_ms=ms))
    assert db.read_bytes()==before
    return rows


def summarize(rows):
    result={}
    for scene in sorted({r["case"] for r in rows}):
        pair={}
        for name in ["before","after"]:
            subset=[r for r in rows if r["case"]==scene and r["version"]==name]
            stats={"samples":len(subset)}
            for metric in ["wall_ms","cpu_ms","peak_mib"]:
                if metric in subset[0]:
                    values=sorted(r[metric] for r in subset)
                    stats[metric]=statistics.median(values)
                    if len(values)>=100:
                        stats["p95_ms"]=values[math.ceil(0.95*len(values))-1]
            pair[name]=stats
        pair["elapsed_change_pct"]=(pair["after"]["wall_ms"]/pair["before"]["wall_ms"]-1)*100
        result[scene]=pair
    return result


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before",type=Path,help="Prior dist folder with matching fixture")
    parser.add_argument("after",type=Path,nargs="?",default=ROOT/"dist")
    parser.add_argument("--optimized", action="store_true",
                        help="Require a release fixture in both input folders.")
    parser.set_defaults(scenes=SCENES)
    suite=parser.add_mutually_exclusive_group()
    suite.add_argument("--history", dest="scenes", action="store_const", const=HISTORY,
                       help="Time long text and photo histories and both chat search views.")
    suite.add_argument("--directory", dest="scenes", action="store_const", const=DIRECTORY,
                       help="Time information, help, archive and directory paging scenes.")
    suite.add_argument("--composer", dest="scenes", action="store_const", const=COMPOSER,
                       help="Time multiline input, autocomplete, the picker and staged files.")
    parser.add_argument("--rounds",type=int,default=5,help="Recorded scene pairs after one warm-up pair")
    args=parser.parse_args()
    if args.rounds<1 or platform.system()!="Darwin" or platform.machine()!="arm64":
        parser.error("Use a positive number of rounds on native Apple Silicon")
    with tempfile.TemporaryDirectory(prefix="wa-paired-") as work:
        folder=Path(work)
        programs, inputs = {}, {}
        for label, source in [("before", args.before), ("after", args.after)]:
            programs[label], inputs[label] = stage(source.resolve(), folder/label, args.optimized)
        rows = archive(programs,folder) if args.scenes == SCENES else []
        rows.extend(shots(programs,folder,args.rounds,args.scenes))
        assert not list(folder.rglob("session.db"))
        output=dict(cpu=subprocess.check_output(["/usr/sbin/sysctl","-n","machdep.cpu.brand_string"],
                                                text=True).strip(),
                    os=platform.mac_ver()[0],fixture="release" if args.optimized else "debug",
                    sha256=inputs,hold_ms=int(DELAY),summary=summarize(rows),samples=rows)
        print(json.dumps(output,indent=2))


if __name__=="__main__":
    main()
