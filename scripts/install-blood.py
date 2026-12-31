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
import sys

ROOT = Path(__file__).resolve().parents[1]
BUILT = ROOT/"dist/Whatsapp Blood.app"
ID = "org.erlin.whatsapp.blood"


def install_target(folder):
    """Follow an in-place migration only when the shorter path is already Blood."""
    standard = folder / BUILT.name
    existing = folder / "Whatsapp.app"
    if os.path.lexists(standard) or existing.is_symlink() or not existing.is_dir():
        return standard
    try:
        data = plistlib.loads((existing / "Contents/Info.plist").read_bytes())
    except (OSError, plistlib.InvalidFileException, ValueError):
        return standard
    if (isinstance(data, dict) and data.get("CFBundleIdentifier") == ID
            and data.get("CFBundleExecutable") == "whatsapp"):
        return existing
    return standard


APP = install_target(Path.home() / "Applications")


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
    if not (app/"Contents/MacOS/whatsapp").is_file():
        raise SystemExit("Missing executable")


def smoke(app):
    verify(app)
    subprocess.run([sys.executable, "-IB", ROOT/"blood/tests/standalone.py", app],
                   check=True, timeout=320)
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
    parser.add_argument("--print-install-path", action="store_true", help="Show the local update destination and exit")
    parser.add_argument("--dist", action="store_true", help="Publish to the project's dist directory")
    parser.add_argument("--install", action="store_true", help="Install in ~/Applications")
    parser.add_argument("--source", type=Path, default=BUILT, help="Newly signed bundle")
    args = parser.parse_args()
    if args.print_install_path:
        if args.install or args.dist:
            parser.error("--print-install-path cannot publish a bundle")
        print(APP)
        return
    if not args.dist and not args.install:
        smoke(args.source)
    if args.dist:
        dist = ROOT/"dist"
        publish(args.source, dist/BUILT.name)
    if args.install:
        publish(args.source, APP)


if __name__ == "__main__":
    main()
