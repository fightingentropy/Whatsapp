"""Include notices from the actual, pinned protocol dependency graph."""
from pathlib import Path
from subprocess import check_output
import sys

protocol = Path(__file__).resolve().parents[1] / 'protocol'
def go(*args):
    return check_output(['go', *args], cwd=protocol, text=True).strip()

fmt = '{{if .Module}}{{if not .Module.Main}}{{.Module.Path}} {{.Module.Version}} {{.Module.Dir}}{{end}}{{end}}'
dependencies = go('list', '-mod=readonly', '-tags', 'libsqlite3,sqlite_omit_load_extension', '-deps', '-f', fmt, '.')
with Path(sys.argv[1]).open('x') as stream:
    goroot = Path(go('env', 'GOROOT')).resolve()
    license_path = next(path for path in (goroot / 'LICENSE', goroot.parent / 'LICENSE') if path.is_file())
    print(go('version'), license_path.read_text(), sep='\n', file=stream)
    for row in sorted(set(dependencies.splitlines()) - {''}):
        module, version, directory = row.split(' ', 2)
        licenses = sorted(p for p in Path(directory).iterdir() if p.name.upper().startswith(('LICENSE', 'COPYING', 'NOTICE')) and p.is_file())
        if not licenses:
            sys.exit(f'No license found for {module}')
        print(f'\n{module} {version}\nhttps://pkg.go.dev/{module}@{version}\n', file=stream)
        for path in licenses:
            print(path.read_text(), file=stream)
