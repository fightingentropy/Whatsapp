# Copilot instructions

Read and follow `AGENTS.md` before reviewing or changing this repository. It
is the canonical architecture, product-boundary, privacy, testing, and release
guide. Keep changes narrowly scoped and preserve existing behavior unless the
task explicitly changes it.

## Review priorities

- Treat privacy and local data integrity as release blockers. Never log message
  contents, phone numbers, device keys, authorization material, or QR payloads.
  Preserve the linked-device session, the message archive, raw attachment
  protobufs, and backward compatibility of settings and state files.
- Review the Mac Blood app, the iPhone Blood library and SwiftUI app, and the
  shared Go adapter as separate targets. Keep blocking work off UI threads.
  Preserve the read-only agent and isolate account keys from archive imports.
- Require synthetic offline tests and clear disclosure of any unverified live
  behavior. See `blood/README.md` and `ios/README.md` for the current commands.
