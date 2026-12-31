# Apple Silicon packaging

Whatsapp builds `aarch64-apple-darwin` only. `native-packages.macos.yaml`
pins the packaging CLI and describes the `macos-arm64` DMG for
`fightingentropy/Whatsapp`. `packaging/macos/Info.plist` sets the independent
application identifier and macOS 15 deployment target.
The artifact is `whatsapp-vX.Y.Z-macos-arm64.dmg` and contains
`Whatsapp Blood.app` with the separate `org.erlin.whatsapp.blood` identifier.

## Local build

Install the [standalone build tools](blood/desktop/README.md). The app uses a pinned Go protocol module, the default Blood launcher and its shared cache. Run on Apple Silicon with Ruby and Python 3.

```sh
bash packaging/macos/build-local.sh
```

The helper packages only the verified standalone app and notices in `dist/Whatsapp-Blood-VERSION-local-arm64.dmg`. An optional first argument selects another DMG output path. The signed app includes its own Blood runtime when required. The original linked account remains separate.

Temporary staging supports checkouts in iCloud Drive. File Provider can
immediately re-add Finder metadata to a synced `.app`, causing signing to fail.
The finished DMG encloses the signed app, so it can be stored in iCloud.
`bundle.sh` also strips inherited attributes from its freshly generated bundle.

Local test packages use ad hoc signing and have no notarization. For a local
Developer ID installation, set `CODESIGN_IDENTITY` and explicitly run
`bash packaging/macos/build-app.sh --install`. The installer defaults to `~/Applications/Whatsapp Blood.app`. If an in-place
migration already installed the Blood client at `~/Applications/Whatsapp.app`
and the default name is absent, updates use that path. The installer checks
the bundle identity and signing team and restores the previous bundle if the
self-test fails. It leaves older clients with a different bundle ID alone.
Quit the app before updating.
The public release workflow below uses the native-packages CLI at version 0.5.1.

## Release workflow

After all CI checks pass, update `blood/desktop/VERSION` and tag `vX.Y.Z` when a
release is wanted. `.github/workflows/release.yml` builds the standalone ARM64 executable,
creates a DMG, verifies its signature and notarization, then publishes it and
`checksums.txt` to Whatsapp's GitHub release. Missing signing credentials do
not produce a successful public release because the final notarization check fails.
No Linux/Windows packages, AUR recipes, upstream tap or website are published.

Set BLOOD_SDK_URL and BLOOD_SDK_SHA256 as repository variables. Both the
release and the optional packaged CI checks use a pinned HTTPS tar.gz
containing `blood`, `std-store`, license notices and `src/` at the archive root.
The SDK setup adds that directory to PATH for subsequent steps. The
release job requires both variables. Protocol adapter tests also run without the SDK.

The packaging tool needs this repository's own secrets.

- `APPLE_CERTIFICATE_P12`: base64 Developer ID Application certificate/private key.
- `APPLE_CERTIFICATE_PASSWORD`: export password.
- `APPLE_SIGNING_IDENTITY`: exact Developer ID Application identity.
- `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD`: notarization credentials.

Never commit these values. The package tool signs its owned input copy and
manages a temporary keychain. `verify.sh` checks the final DMG's stapled ticket,
Gatekeeper acceptance, ARM64-only architecture, dependencies and offline scenarios.
See the pinned tool's
[Apple setup instructions](https://github.com/crmne/native-packages/blob/v0.5.1/docs/apple-notarization.md).

`native-packages.yaml` links to the same Mac configuration so the CLI default
also targets Whatsapp. Unused non-Mac installers and the inherited website have
been removed. The icon inputs are the committed PNGs in `packaging/macos`.
