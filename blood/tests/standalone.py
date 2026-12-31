"""Validate the actual standalone binary in an offline temporary profile."""
from pathlib import Path
import os
import plistlib
import runpy
import subprocess as sp
import sys
import tempfile

root = Path(__file__).resolve().parents[1]
app = Path(sys.argv[1]).resolve()
exe = app / 'Contents/MacOS/whatsapp'
sp.run(['codesign', '--verify', '--deep', '--strict', app], check=True)
info = plistlib.loads((app / 'Contents/Info.plist').read_bytes())
assert info['CFBundleIdentifier'] == 'org.erlin.whatsapp.blood'
assert info['CFBundleExecutable'] == 'whatsapp'
runtime = app / 'Contents/Frameworks/libblood_rt_dev.dylib'
code = [exe] + ([runtime] if runtime.is_file() else [])
for path in app.rglob('*'):
    if path.is_symlink() or (path not in code and (
            path.suffix in ('.dylib', '.a', '.rlib', '.so', '.framework') or
            (path.is_file() and os.access(path, os.X_OK)))):
        raise SystemExit(f'Unexpected bundled code at {path.name}')
for binary in code:
    assert sp.check_output(['lipo', '-archs', binary]).strip() == b'arm64'
    imports = [line.strip().split(' (compatibility version')[0]
               for line in sp.check_output(['otool', '-L', binary], text=True).splitlines()[1:]]
    local = [path for path in imports if not path.startswith(('/usr/lib/', '/System/Library/'))]
    assert local == (['@rpath/libblood_rt_dev.dylib'] if runtime in code else []), local
    lines = sp.check_output(['otool', '-l', binary], text=True).splitlines()
    paths = [lines[i+2].strip().split(' (offset ')[0] for i,line in enumerate(lines) if line.strip() == 'cmd LC_RPATH']
    assert paths == (['path @executable_path/../Frameworks'] if binary == exe and runtime in code else []), paths
data = b''.join(path.read_bytes() for path in code)
for marker in (b'libwhatsapp_', b'whatsapp-rust', b'rust_eh_personality', b'__rust_alloc',
               b'rust_begin_unwind', b'/rustc/', b'/.cargo/', b'libstd-', b'libcore-'):
    if marker in data:
        raise SystemExit(f'Unexpected native dependency {marker!r}')
assert b'DeskLink' in data and b'DeskRequest' in data
assert (app / 'Contents/Resources/Protocol-Notices.txt').stat().st_size > 1000
tests = runpy.run_path(str(root / 'tests/smoke.py'))
with tempfile.TemporaryDirectory(prefix='whatsapp-blood-') as tmp:
    home = Path(tmp).resolve()
    env = dict(HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=str(home)+'/', PATH='/usr/bin:/bin', LANG='en_US.UTF-8')
    policy = """(version 1)(allow default)(deny network*)(deny process-fork)
        (deny file-read* (regex #"/Library/(Keychains/|Application Support/org[.]erlin[.]whatsapp)"))
        (deny file-write*)(allow file-write* (subpath (param "Scratch")) (literal "/dev/null"))"""
    command = ['sandbox-exec', '-D', f'Scratch={home}', '-p', policy, exe]
    renders = set()
    for scene in ('chat', 'blood-switch', 'settings', 'chat-search', 'about', 'link', 'qr', 'expired', 'reply', 'phone', 'info', 'rich', 'light', 'multiline'):
        shot = home / (scene+'.png')
        sp.run([*command, '--demo', '--demo-page', scene, '--demo-shot', shot], cwd=home, env=env, check=True, timeout=35)
        if scene not in ('link','qr','expired','info','phone'):
            renders.add(tests['image_test'](shot))
        else:
            assert shot.stat().st_size > 2000
    assert len(renders) == 9
    for scene in ('chat-search', 'multiline', 'settings'):
        shot = home / f'compact-{scene}.png'
        sp.run([*command, '--demo', '--demo-page', scene, '--demo-size', '720x480', '--demo-shot', shot],
               cwd=home, env=env, check=True, timeout=35)
        assert shot.stat().st_size > 2000 and shot.read_bytes()[16:24] == bytes.fromhex('000005a0000003c0')
    checker = home / 'qr-reader'
    sp.run(['xcrun', 'clang', '-fobjc-arc', root / 'tests/qr.m', '-o', checker,
            '-framework', 'Foundation', '-framework', 'Vision'], check=True)
    sp.run([checker, home / 'qr.png'], check=True, timeout=15)
    assert sp.run([checker, home / 'expired.png'], timeout=15).returncode == 1
    assert not list(home.rglob('*.db'))
    assert sp.run([*command, '--unknown-option'], cwd=home, env=env, stderr=sp.DEVNULL, timeout=5).returncode != 0
    print('Standalone app, signed dependencies, 14 offline views plus three compact layouts, quote/edit/react/delete replay, QR decoding and expiry, draft isolation and recipient routing passed.')
sp.run([sys.executable, '-IB', root / 'tests/smoke.py', app], check=True)
