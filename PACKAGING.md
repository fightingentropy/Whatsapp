# Apple Silicon packaging

Whatsapp builds `aarch64-apple-darwin` only. `native-packages.macos.yaml`
pins the packaging CLI and describes the `macos-arm64` DMG for
`fightingentropy/Whatsapp`. `packaging/macos/Info.plist` sets the independent
`org.erlin.whatsapp` app identifier and macOS 15 deployment target.
The artifact is `whatsapp-vX.Y.Z-macos-arm64.dmg` and contains
`Whatsapp.app`.

## Local build

Install the matching Blood Dune SDK and Rust toolchain as described in
[Build and run](README.md#build-and-run). Run on an Apple Silicon Mac with
the locked dependencies cached, CMake and Xcode Command Line Tools.

```sh
bash packaging/macos/build-local.sh
```

The helper selects the repository-pinned compiler through rustup, builds the Dune launcher and the in-process ARM64 library, stages and signs the app in a
fresh temporary directory, creates and verifies the DMG, then writes
`dist/Whatsapp-VERSION-local-arm64.dmg`. An optional first argument
chooses another `.dmg` output path. It uses the same bundle and disk-image
recipes as release packaging and requires Ruby and Python 3 in addition to
the build tools. Re-running updates dist/Whatsapp.app and the named output DMG. The fixture library stays outside the app.

Temporary staging supports checkouts in iCloud Drive: File Provider can
immediately re-add Finder metadata to a synced `.app`, causing signing to fail.
The finished DMG encloses the signed app, so it can be stored in iCloud.
`bundle.sh` also strips inherited attributes from its freshly generated bundle.

Local test packages are ad-hoc signed and not notarized. For a Developer ID
bundle, call `bundle.sh` with `CODESIGN_IDENTITY` in an unsynced directory.
The public release workflow below uses the native-packages CLI at version 0.5.1.

## Release workflow

After all CI checks pass, update the package version and tag `vX.Y.Z` when a
release is wanted. `.github/workflows/release.yml` builds the ARM64 executable and library,
creates a DMG, verifies its signature and notarization, then publishes it and
`checksums.txt` to Whatsapp's GitHub release. Missing signing credentials do
not produce a successful public release: the final notarization check fails.
No Linux/Windows packages, AUR recipes, upstream tap or website are published.

Set DUNE_SDK_URL and DUNE_SDK_SHA256 as repository variables. Both the
release and the optional packaged CI checks use a pinned HTTPS tar.gz
containing `blood`, `std-store`, license notices and `src/` at the archive root.
The SDK setup adds that directory to PATH for subsequent steps. The
release job requires both variables. The core tests
also run without the SDK. Packaging signs the nested library first and the
application with its microphone entitlement last.

The packaging tool needs this repository's own secrets.

- `APPLE_CERTIFICATE_P12`: base64 Developer ID Application certificate/private key.
- `APPLE_CERTIFICATE_PASSWORD`: export password.
- `APPLE_SIGNING_IDENTITY`: exact Developer ID Application identity.
- `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD`: notarization credentials.

Never commit these values. The package tool signs its owned input copy and
manages a temporary keychain. `verify.sh` checks the final DMG's stapled ticket,
Gatekeeper acceptance, ARM64-only architecture and microphone metadata.
See the pinned tool's
[Apple setup instructions](https://github.com/crmne/native-packages/blob/v0.5.1/docs/apple-notarization.md).

`native-packages.yaml` links to the same Mac configuration so the CLI default
also targets Whatsapp. Unused non-Mac installers and the inherited website have
been removed. App artwork is generated from `assets/brand/whatsapp-mark.svg`:
run `cargo run --locked --example render_icon` before rebuilding the bundle.
