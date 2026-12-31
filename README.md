<p align="center"><img src="packaging/macos/icon-1024.png" width="112" alt="Whatsapp icon"></p>

# Whatsapp

A native WhatsApp companion for **Apple Silicon Macs** and **iPhone**.

The [Mac app](blood/desktop/README.md) uses Blood for its window, conversation state,
local archive, command line and read-only MCP service. On [iPhone](ios/README.md)
a Blood library supplies message policy and state transitions alongside SwiftUI
and local SQLite storage. Both targets use the pinned [whatsmeow](https://github.com/tulir/whatsmeow)
adapter in [blood/protocol](blood/protocol). There is no hosted service or browser engine.

## Build for Mac

Use macOS 15 or newer, Xcode Command Line Tools, Python 3, the Go version in
`blood/protocol/go.mod` and our [Apple Silicon Blood SDK](https://github.com/fightingentropy/blood).
The first build fetches the pinned Go dependencies.

```sh
bash packaging/macos/build-app.sh
"dist/Whatsapp Blood.app/Contents/MacOS/whatsapp" --demo
```

The build signs and checks a local copy. The demo uses synthetic conversations
and never opens a session. See [development and tests](blood/README.md),
[packaging](PACKAGING.md) and the [iPhone build guide](ios/README.md).

## Accounts and history

**Each app needs its own linked device.** On the Mac, choose **Connect this Mac**
and authorize it on your phone. The new app lives alongside earlier installations.
It stores local data under `~/Library/Application Support/org.erlin.whatsapp.blood`.
It never transfers account keys automatically.

To copy supported history from an older matching Mac account, use
**Settings → Files → Archive → Import history**. The source stays read-only.
Device credentials and local attachment files stay with the earlier app.
Keep that installation and its data until you have checked the features and history
you need. Review the [Mac features and limits](blood/desktop/README.md#coverage)
and [iPhone guide](ios/README.md) before switching.

## Agent access

The [read-only CLI and MCP server](docs/AGENT_ACCESS.md) query only the local
archive. Run `"dist/Whatsapp Blood.app/Contents/MacOS/whatsapp" agent tools` to
see the supported operations. Grant access only to clients you trust with
private messages and attachments.

## Disclaimer

Whatsapp is an unofficial client and is not affiliated with WhatsApp or
Meta. Using an unofficial client may be against WhatsApp's terms of service
and could get an account suspended. Use it at your own risk.

## License and credit

Whatsapp is independently maintained by Erlin Hoxha. It began from
[ZapFast by Carmine Paolino](https://github.com/crmne/zapfast) and retains the
original MIT copyright and license in [LICENSE](LICENSE). Inter and Noto
Color Emoji are under the SIL Open Font License. Icons are from
[Lucide](https://lucide.dev) (ISC). The handset-and-chat artwork is maintained in this repository. WhatsApp is a trademark of Meta.
