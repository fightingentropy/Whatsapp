import Foundation

/// Only explicit picker actions reach GIPHY. Session cookies and URL caches
/// are disabled. Neither an API response nor a redirect can select a new host.
enum Giphy {
    private final class NoRedirect: NSObject, URLSessionTaskDelegate {
        func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
            completionHandler(nil)
        }
    }

    static func media(_ value: String) -> URL? {
        guard let url = URL(string: value), url.scheme == "https", url.user == nil, url.password == nil, url.port == nil,
              let host = url.host?.lowercased(), host.hasSuffix(".giphy.com") else { return nil }
        return url
    }

    private static func read(_ url: URL, maximum: Int) async throws -> Data {
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil
        config.httpCookieStorage = nil
        config.timeoutIntervalForResource = 25
        let session = URLSession(configuration: config, delegate: NoRedirect(), delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        let (bytes, response) = try await session.bytes(from: url)
        guard (response as? HTTPURLResponse)?.statusCode == 200, response.expectedContentLength <= maximum else {
            throw URLError(.badServerResponse)
        }
        var data = Data()
        for try await byte in bytes {
            guard data.count < maximum else { throw URLError(.dataLengthExceedsMaximum) }
            data.append(byte)
        }
        return data
    }

    private static func folder(_ account: String) throws -> URL {
        guard PhoneCore.address(account) == 1, account.hasSuffix("@s.whatsapp.net") else { throw URLError(.badURL) }
        let folder = try CoreEngine.storageDirectory().appendingPathComponent("accounts")
            .appendingPathComponent(account).appendingPathComponent("cache/gifs", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder
    }

    static func video(_ value: String, account: String) async throws -> URL {
        guard let url = media(value) else { throw URLError(.badURL) }
        let data = try await read(url, maximum: 16 << 20)
        guard data.count > 12, data[4..<8].elementsEqual("ftyp".utf8) else { throw URLError(.cannotDecodeContentData) }
        let file = try folder(account).appendingPathComponent(UUID().uuidString + ".mp4")
        try data.write(to: file, options: .atomic)
        return file
    }

    static func search(_ text: String, key: String, account: String) async throws -> [GifItem] {
        let query = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard key.utf8.count <= 512, query.utf8.count <= 1024,
              var parts = URLComponents(string: "https://api.giphy.com/v1/gifs/" + (query.isEmpty ? "trending" : "search"))
        else { throw URLError(.badURL) }
        var fields = [URLQueryItem(name: "api_key", value: key), URLQueryItem(name: "limit", value: "24"),
                      URLQueryItem(name: "rating", value: "pg-13")]
        if !query.isEmpty { fields.append(URLQueryItem(name: "q", value: query)) }
        parts.queryItems = fields
        guard let url = parts.url else { throw URLError(.badURL) }
        let data = try await read(url, maximum: 4 << 20)
        guard let result = try JSONSerialization.jsonObject(with: data) as? PhoneFields,
              let records = result["data"] as? [PhoneFields] else { throw URLError(.cannotDecodeContentData) }
        let cache = try folder(account)
        return await withTaskGroup(of: (Int, GifItem).self) { group in
            for (i, entry) in records.prefix(24).enumerated() {
                let id = entry.text("id")
                guard !id.isEmpty, id.utf8.count <= 80, id.utf8.allSatisfy({ (48...57).contains($0) ||
                    (65...90).contains($0) || (97...122).contains($0) }),
                    let images = entry["images"] as? [String: PhoneFields],
                    let mp4 = ["fixed_width", "downsized_small", "original"].compactMap({ media(images[$0]?.text("mp4") ?? "") }).first
                else { continue }
                let still = ["fixed_width_small_still", "fixed_width_still", "original_still"]
                    .compactMap { media(images[$0]?.text("url") ?? "") }.first
                let width = Int(images["fixed_width"]?.text("width") ?? "") ?? 200
                let height = Int(images["fixed_width"]?.text("height") ?? "") ?? 200
                group.addTask {
                    let preview = cache.appendingPathComponent(id + ".gif")
                    if let still, !FileManager.default.fileExists(atPath: preview.path) {
                        try? await read(still, maximum: 512 << 10).write(to: preview, options: .atomic)
                    }
                    let local = CachedMedia.readableFile(preview, root: cache)
                    return (i, GifItem(id: id, still: local?.path, mp4: mp4.absoluteString, width: width, height: height))
                }
            }
            var output: [(Int, GifItem)] = []
            for await entry in group { output.append(entry) }
            return output.sorted { $0.0 < $1.0 }.map(\.1)
        }
    }
}
