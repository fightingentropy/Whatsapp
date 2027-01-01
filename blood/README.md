# Whatsapp on Blood

For features, linking and archive import, see the [Mac guide](desktop/README.md).
The [iPhone app](../ios/README.md) builds its own Blood library and links the same
Go adapter from `protocol/`.

## Build from the repository root

Use [Anomaly Blood 0.0.29](../BLOOD.md) with the matching standard library and packages. Install the Go version in `protocol/go.mod`, Python 3 and Xcode Command Line Tools.

```sh
(cd blood/protocol && go mod download)
bash blood/scripts/build.sh check
bash blood/scripts/build.sh dev
bash blood/scripts/build.sh release
bash packaging/macos/build-app.sh
```

The development build uses Blood’s `--dev` profile. Release builds use `--release --opt 3`.
The raw development and release executables in `blood/dist/` are `whatsapp-dev`
and `whatsapp-blood`. Use the signed `dist/Whatsapp Blood.app` for distribution.
The package relocates and signs the matching Blood runtime when required.
The iOS static library uses LLVM for its generated C interface.

`scripts/build.sh` stages `src/` and `desktop/` together using `desktop/manifest`,
the AppKit and SQLite bindings in `native/` and the statically linked Go archive.
The SDK object store is shared. The checkout-specific build workspace defaults
to `~/Library/Caches/org.erlin.whatsapp.blood`. Override `WHATSAPP_BLOOD_CACHE`
with a separate absolute path outside the source and SDK trees if needed.

## Offline checks

The app build runs detached rendering, QR, sender/recipient, archive, CLI and
MCP checks. With the modules present locally, these additional checks exercise
the media and notification ports, installer rollback, argument handling,
development/release equivalence and a clean build with networking disabled.

```sh
bash blood/tests/media.sh
bash blood/tests/alerts.sh
python3 -IB blood/tests/installer.py
python3 -IB blood/tests/launch.py "dist/Whatsapp Blood.app"
python3 -IB blood/tests/agent_compare.py blood/dist/whatsapp-dev "dist/Whatsapp Blood.app"
bash blood/tests/clean.sh
(cd blood/protocol && go test -race -tags libsqlite3,sqlite_omit_load_extension ./...)
(cd blood/protocol && go vet -tags libsqlite3,sqlite_omit_load_extension ./...)
```

These checks use synthetic archives. Live pairing, delivery, attachment transfer
and importing personal history require separate verification. See [agent access](../docs/AGENT_ACCESS.md)
for the read-only interface and privacy boundaries.
