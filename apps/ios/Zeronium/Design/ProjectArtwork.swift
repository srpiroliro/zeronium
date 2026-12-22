import UIKit

/// Projects' own pictures (their repository's app icon or logo, as desktop shows
/// them), read from each project's device once a launch and kept on disk, so a list
/// draws them at once next time. Used on the main thread only.
final class ProjectArtwork {
    static let shared = ProjectArtwork()

    /// Reads a project's picture: nil when its folder has none; throws when its
    /// device can't be asked (it is asked again a minute later).
    var fetch: ((String) async throws -> Data?)?
    /// Called once a burst of pictures has come in or gone.
    var onChange: (() -> Void)?

    private var images: [String: UIImage] = [:]
    private var revisions: [String: Int] = [:]
    private var settled = Set<String>()
    private var failedAt: [String: Date] = [:]
    private var waiting: [String] = []
    private var asking = Set<String>()
    private var changeScheduled = false
    private static let parallel = 3
    private static let side: CGFloat = 48

    private static var dir: URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent("project-artwork", isDirectory: true)
    }

    /// The picture of a project, when it has one; asks its device for it the first time.
    func image(_ id: String) -> UIImage? {
        want(id)
        return images[id]
    }

    /// Changes whenever the project's picture does, so a row drawn with it is redrawn.
    func revision(_ id: String) -> Int {
        want(id)
        return revisions[id, default: 0]
    }

    /// Forgets what was asked, so every project is asked again (a new client).
    func reset() {
        settled.removeAll()
        failedAt.removeAll()
        waiting.removeAll()
    }

    private func want(_ id: String) {
        if images[id] == nil, revisions[id] == nil {
            revisions[id] = 0
            if let data = try? Data(contentsOf: file(id)), let image = UIImage(data: data, scale: 3) {
                images[id] = image
                revisions[id] = 1
            }
        }
        guard fetch != nil, !settled.contains(id), !asking.contains(id), !waiting.contains(id) else { return }
        if let at = failedAt[id], Date().timeIntervalSince(at) < 60 { return }
        waiting.append(id)
        pump()
    }

    private func pump() {
        while asking.count < Self.parallel, !waiting.isEmpty, let fetch {
            let id = waiting.removeFirst()
            asking.insert(id)
            Task { @MainActor [weak self] in
                let result: Result<Data?, Error>
                do { result = .success(try await fetch(id)) } catch { result = .failure(error) }
                self?.finish(id, result)
            }
        }
    }

    private func finish(_ id: String, _ result: Result<Data?, Error>) {
        asking.remove(id)
        defer { pump() }
        switch result {
        case let .failure(error):
            NSLog("project artwork \(id): \(error)")
            failedAt[id] = Date()
        case let .success(data):
            settled.insert(id)
            failedAt[id] = nil
            if let data, let image = Self.fitted(data) {
                if let png = image.pngData() {
                    try? FileManager.default.createDirectory(at: Self.dir, withIntermediateDirectories: true)
                    try? png.write(to: file(id), options: .atomic)
                }
                if let old = images[id], old.pngData() == image.pngData() { return }
                images[id] = image
            } else {
                try? FileManager.default.removeItem(at: file(id))
                guard images.removeValue(forKey: id) != nil else { return }
            }
            revisions[id, default: 0] += 1
            changed()
        }
    }

    private func changed() {
        guard !changeScheduled else { return }
        changeScheduled = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { [weak self] in
            self?.changeScheduled = false
            self?.onChange?()
        }
    }

    private func file(_ id: String) -> URL {
        let safe = id.unicodeScalars.map { CharacterSet.alphanumerics.contains($0) || $0 == "-" ? String($0) : "_" }.joined()
        return Self.dir.appendingPathComponent(safe + ".png")
    }

    /// Shrinks a picture to fit a square of `side` points at 3x, keeping its shape.
    private static func fitted(_ data: Data) -> UIImage? {
        guard let source = UIImage(data: data), source.size.width > 0, source.size.height > 0 else { return nil }
        let k = min(1, side / max(source.size.width, source.size.height))
        let size = CGSize(width: (source.size.width * k).rounded(), height: (source.size.height * k).rounded())
        let format = UIGraphicsImageRendererFormat()
        format.scale = 3
        return UIGraphicsImageRenderer(size: size, format: format).image { _ in
            source.draw(in: CGRect(origin: .zero, size: size))
        }
    }
}
