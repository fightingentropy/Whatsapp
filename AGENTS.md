# Whatsapp contributor guide

This independent client derives from ZapFast. Keep both Apple platforms native
and local. Preserve existing behavior outside the requested change. Avoid
telemetry, hosted services and browser engines.

## Architecture

- The Mac app and agent use Blood. The shared code lives in `blood/src/`.
  `blood/desktop/` owns the inbox, actions, composer, archive and offline
  rendering. `blood/native/` provides Apple framework and read-only archive bindings.
  Build with the [Apple Silicon fork](https://github.com/fightingentropy/blood).
  Prefer direct ARM64 in development and release. Keep LLVM as a fallback.
- The iPhone app uses SwiftUI and SQLite. A Blood static library with a generated
  C interface supplies command eligibility, message state and incoming message
  policy. Use LLVM for that library. Keep UI updates on the main actor and
  blocking work on a serial background queue. Keep archive windows, media and
  pending commands bounded. Never merge across gaps in loaded history.
- Both clients link the Go whatsmeow adapter in `blood/protocol/` as a static
  archive. Keep protocol behavior in that adapter. Scope asynchronous results to
  their session, account and target message. Preserve pending writes on failure
  and avoid duplicate sends on retries. Never infer delivery to a group from
  a single reader or historical recipients from current membership.
- The desktop agent is read-only and offline. Never open a session or create
  a profile when reading local history. Preserve SQLite snapshots, attachment
  confinement and [agent privacy rules](docs/AGENT_ACCESS.md).

## Safety and checks

- Never log message contents, phone numbers, keys or pairing payloads.
  Keep separate device stores. Do not inspect personal data, pair a device,
  send messages, replace installed clients or delete an account as a test.
  Use in-memory demos, synthetic archives and temporary profiles.
- Keep device credentials and attachment paths out of history imports. Open
  sources read-only and verify the target account before committing.
- Run the relevant checks in [blood/README.md](blood/README.md) and
  [ios/README.md](ios/README.md). Add focused tests and update documentation
  when user-visible behavior changes. Report what was built and what ran.
- For simulator builds prefer a generic destination. Reuse the shared iPhone
  for local tests. Signed device builds and installs run only when requested on
  the paired Mac mini via `mini-build ios` from the repository root. Keep
  `mini-build.json` and `ios/project.yml` in sync.

## Releases

Collect changes on `main` until a release is warranted. For an explicitly
requested release, update `blood/desktop/VERSION`, run the checks and push
the reviewed commit before tagging `vX.Y.Z`. Follow [PACKAGING.md](PACKAGING.md).
Confirm the DMG, signing, notarization and checksums before writing release
notes. Publish only to fightingentropy/Whatsapp.
