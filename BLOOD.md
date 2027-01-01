# Building with Anomaly Blood

These builds use [Anomaly Blood 0.0.29](https://github.com/anomalyco/blood/releases/tag/v0.0.29).
Install the official toolchain and stage the matching library sources once per machine.
The release includes the compiled standard library store. This project also needs the
`std` and `pkg` directories from the same commit to prepare its local workspace.

Run the following in Bash with the platform's compiler tools installed.

```bash
(
    set -euo pipefail
    sdk="$HOME/.blood/toolchains/v0.0.29"
    commit=e81cbcb1b714fe58b5f7105029795fb684385674
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    cd "$tmp"
    if [[ ! -x "$sdk/blood" ]]; then
        curl -fsSL https://blood-lang.org/install.sh -o install.sh
        sh install.sh --version 0.0.29
    fi
    if [[ ! -d "$sdk/src" ]]; then
        curl -fsSL "https://codeload.github.com/anomalyco/blood/tar.gz/$commit" -o sources.tgz
        echo '90adacb565a097a8334c38196e44e5acce0dad83fdae1f8d8205342981e063e9  sources.tgz' | shasum -a 256 -c -
        mkdir src
        tar -xzf sources.tgz -C src --strip-components=1 "blood-$commit/std" "blood-$commit/pkg"
        mv src "$sdk/src"
    fi
    test -s "$sdk/src/std/package.blood"
    test -s "$sdk/src/pkg/ui/package.blood"
    BLOOD_TOOLCHAIN=local "$sdk/blood" version
)
export PATH="$HOME/.blood/bin:$PATH"
```

The build scripts select the pinned compiler directly. To use a separate installation,
set `BLOOD_ROOT` to the directory containing `blood`, `std-store` and `src` for
that command. Keep the compiler and sources at the same version. Blood manages its
object cache across projects.
