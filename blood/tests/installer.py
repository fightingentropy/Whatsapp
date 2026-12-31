"""Exercise rollback on the current volume without installing or opening the app."""
from pathlib import Path
from unittest.mock import patch
import importlib.util
import plistlib
import shutil
import tempfile

root = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("installer", root/"scripts/install-blood.py")
installer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(installer)
app = installer.BUILT
installer.verify(app)
with tempfile.TemporaryDirectory() as work:
    folder = Path(work)
    target = folder/app.name
    target.symlink_to(app)
    try:
        installer.publish(app, target)
        raise AssertionError("Overwrote symlink")
    except SystemExit:
        assert target.is_symlink()
    target.unlink()
    (target/"Contents").mkdir(parents=True)
    data = dict(CFBundleIdentifier="unrelated", CFBundleExecutable="whatsapp")
    (target/"Contents/Info.plist").write_bytes(plistlib.dumps(data))
    try:
        installer.publish(app, target)
        raise AssertionError("Overwrote unrelated bundle")
    except SystemExit:
        assert target.exists()
    shutil.rmtree(target)
    for existing in (False, True):
        if existing:
            shutil.copytree(app, target)
            inode = target.stat().st_ino
        with patch.object(installer, "smoke", side_effect=RuntimeError("synthetic failure")) as smoke:
            try:
                installer.publish(app, target)
                raise AssertionError("Missing failure")
            except RuntimeError as error:
                assert str(error) == "synthetic failure"
            smoke.assert_called_once_with(target)
        assert target.exists() == existing
        if existing:
            assert target.stat().st_ino == inode
            installer.verify(target)
    assert list(folder.iterdir()) == [target]
print("Passed rollback, symlink and unrelated app checks.")
