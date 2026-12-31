#!/usr/bin/env python3
"""Check the packaged Whatsapp client and publish it on the destination volume."""
import argparse
import ctypes
import os
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BUILT = ROOT/"dist/Whatsapp.app"
APP = Path.home()/"Applications/Whatsapp.app"
ID = "org.erlin.whatsapp"


def identity(app):
    if app.is_symlink() or not app.is_dir():
        raise SystemExit(f"Refusing to update {app}")
    data = plistlib.loads((app/"Contents/Info.plist").read_bytes())
    if data["CFBundleIdentifier"] != ID or data["CFBundleExecutable"] != "whatsapp":
        raise SystemExit(f"Refusing to replace an unrelated bundle at {app}")
    text = subprocess.check_output(["codesign", "-dv", app], text=True, stderr=subprocess.STDOUT)
    match = re.search(r"^TeamIdentifier=(.+)$", text, re.M)
    return match[1] if match else None


def verify(app):
    identity(app)
    subprocess.run(["codesign", "--verify", "--strict", "--deep", app], check=True)
    entitlements = plistlib.loads(subprocess.check_output(
        ["codesign", "--display", "--entitlements", "-", "--xml", app],
        stderr=subprocess.DEVNULL))
    if entitlements.get("com.apple.security.device.audio-input") is not True:
        raise SystemExit("Microphone permission missing from the signed client")
    core = app/"Contents/Frameworks/libwhatsapp_core.dylib"
    if core.is_symlink() or not core.is_file() or list(app.rglob("*fixture*.dylib")):
        raise SystemExit("Expected a production library only")
    if not (app/"Contents/MacOS/whatsapp").is_file():
        raise SystemExit("Missing executable")


def smoke(app):
    verify(app)
    exe = app/"Contents/MacOS/whatsapp"
    with tempfile.TemporaryDirectory(prefix="whatsapp-check.") as folder:
        env = dict(HOME=folder, CFFIXED_USER_HOME=folder, TMPDIR=folder+"/",
                   PATH="/usr/bin:/bin:/usr/sbin:/sbin", LANG="en_US.UTF-8")
        profile = Path(folder)
        rules = ('(version 1)(allow default)(deny network*)(deny file-write*)'
                 '(allow file-write* (subpath (param "WORK")) (literal "/dev/null"))')
        command = ["/usr/bin/sandbox-exec", "-D", f"WORK={profile.resolve()}", "-p", rules, exe]
        result = subprocess.run([*command, "--help"], cwd=folder, env=env, check=True,
                                timeout=20, capture_output=True)
        if b"--renderer" not in result.stdout or b"agent" not in result.stdout:
            raise SystemExit("Unexpected command line in the signed build")
        subprocess.run(["/usr/bin/python3", "-IB", ROOT/"blood/tests/smoke.py", app],
                       check=True, timeout=250)
        print(f"Passed isolated launch of {app}")


def exchange(source, dest, replace):
    # RENAME_EXCL avoids an unexpected overwrite on first install. RENAME_SWAP
    # holds the previous app in the staging directory until smoke tests pass.
    call = ctypes.CDLL(None, use_errno=True).renamex_np
    if call(os.fsencode(source), os.fsencode(dest), 2 if replace else 4):
        err = ctypes.get_errno()
        raise OSError(err, os.strerror(err), dest)


def publish(source, target):
    verify(source)
    if target == APP and identity(source) in (None, "", "not set"):
        raise SystemExit("Select a stable signing identity for installation")
    replace = os.path.lexists(target)
    if replace:
        old_team = identity(target)
        if target == APP:
            if identity(source) in (None, "", "not set") or old_team not in ("not set", identity(source)):
                raise SystemExit("The new app uses a different signing team")
            running = subprocess.check_output(["/bin/ps", "-axo", "comm="], text=True)
            if str(target/"Contents/MacOS/whatsapp") in map(str.strip, running.splitlines()):
                raise SystemExit("Quit Whatsapp after active operations finish and retry.")
    target.parent.mkdir(parents=True, exist_ok=True)
    if target.parent.is_symlink():
        raise SystemExit("Refusing symlinked destination folder")
    scratch = Path(tempfile.mkdtemp(prefix=".whatsapp-install.", dir=target.parent))
    stage = scratch/target.name
    recover = False
    try:
        subprocess.run(["/usr/bin/ditto", "--noextattr", "--noqtn", source, stage], check=True)
        verify(stage)
        exchange(stage, target, replace)
        try:
            smoke(target)
        except BaseException:
            recover = True
            if replace:
                exchange(stage, target, True)
            else:
                exchange(target, stage, False)
            recover = False
            raise
    finally:
        if recover:
            print(f"Rollback incomplete. Recovery bundle retained at {scratch}")
        else:
            shutil.rmtree(scratch)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dist", action="store_true", help="Publish to the project's dist directory")
    parser.add_argument("--install", action="store_true", help="Install in ~/Applications")
    parser.add_argument("--source", type=Path, default=BUILT, help="Newly signed bundle")
    args = parser.parse_args()
    smoke(args.source)
    if args.dist:
        dist = ROOT/"dist"
        publish(args.source, dist/BUILT.name)
    if args.install:
        publish(args.source, APP)


if __name__ == "__main__":
    main()
