import UIKit

/// One terminal of a chat. It's attached to its host (streaming output into
/// the emulator) only while something uses `session` — a terminal on
/// screen; `park()` lets go of the link, and the next use reattaches and the
/// host replays the screen.
final class TerminalTab: TerminalListener, @unchecked Sendable {
    let chatId: String
    private let client: CoreClient
    private var live: TerminalSession?
    private var savedRef: TerminalRef
    private var size: (cols: UInt16, rows: UInt16) = (80, 24)
    private var dark = UITraitCollection.current.userInterfaceStyle == .dark
    var ordinal: Int
    private var observers: [UUID: () -> Void] = [:]
    private let lock = NSLock()
    private var scheduled = false
    private(set) var phase: TerminalPhase = .connecting
    private(set) var title: String?
    private(set) var direct = false
    private(set) var latestFrame: TerminalFrame?
    var onPhaseChange: (() -> Void)?

    init(chatId: String, client: CoreClient, session: TerminalSession?, ref: TerminalRef, ordinal: Int) {
        self.chatId = chatId
        self.client = client
        self.live = session
        self.savedRef = ref
        self.ordinal = ordinal
        session?.setDark(dark: dark)
    }

    /// The live terminal; attaches it (and its host's replay) on first use.
    var session: TerminalSession {
        if let live { return live }
        let relay = ListenerRelay()
        relay.target = self
        let s = client.attachTerminal(terminal: savedRef, cols: size.cols, rows: size.rows, listener: relay)
        s.setDark(dark: dark)
        live = s
        return s
    }

    var isAttached: Bool { live != nil }

    /// Drop the link while nothing shows this terminal; the PTY keeps running
    /// on its host.
    func park() {
        guard let live else { return }
        savedRef = live.info()
        live.detach()
        self.live = nil
        latestFrame = nil
    }

    func resize(cols: UInt16, rows: UInt16) {
        size = (cols, rows)
        session.resize(cols: cols, rows: rows)
    }

    func setDark(_ dark: Bool) {
        self.dark = dark
        live?.setDark(dark: dark)
    }

    var ref: TerminalRef { live?.info() ?? savedRef }

    var name: String {
        if let title, !title.isEmpty { return title }
        let shell = ref.shell.isEmpty ? "Terminal" : ref.shell
        return ordinal > 1 ? "\(shell) \(ordinal)" : shell
    }

    var folder: String {
        let cwd = ref.cwd
        for home in ["/Users/", "/home/"] where cwd.hasPrefix(home) {
            let rest = cwd.dropFirst(home.count)
            if let slash = rest.firstIndex(of: "/") { return "~" + rest[slash...] }
            return "~"
        }
        return cwd == "/root" ? "~" : cwd
    }

    var isLive: Bool {
        switch phase {
        case .exited, .gone: false
        default: true
        }
    }

    func observe(_ handler: @escaping () -> Void) -> AnyObject {
        let id = UUID()
        observers[id] = handler
        return Token { [weak self] in self?.observers[id] = nil }
    }

    func applyFrame(_ frame: TerminalFrame) {
        latestFrame = frame
        direct = frame.direct
        if frame.phase != phase || frame.title != title {
            phase = frame.phase
            title = frame.title
            onPhaseChange?()
        }
    }

    func changed() {
        lock.lock()
        let schedule = !scheduled
        scheduled = true
        lock.unlock()
        guard schedule else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            lock.lock()
            scheduled = false
            lock.unlock()
            guard let session = live else { return }
            let frame = session.frame()
            applyFrame(frame)
            observers.values.forEach { $0() }
        }
    }

    func bell() {
        DispatchQueue.main.async { UIImpactFeedbackGenerator(style: .soft).impactOccurred(intensity: 0.6) }
    }

    private final class Token {
        let cancel: () -> Void
        init(cancel: @escaping () -> Void) { self.cancel = cancel }
        deinit { cancel() }
    }
}

@MainActor
final class TerminalStore {
    private weak var app: AppModel?
    private var tabs: [String: [TerminalTab]] = [:]
    private var restored = Set<String>()
    private var observers: [UUID: (String) -> Void] = [:]
    private static let key = "terminals"

    init(app: AppModel) {
        self.app = app
    }

    func observe(_ handler: @escaping (String) -> Void) -> AnyObject {
        let id = UUID()
        observers[id] = handler
        return StoreToken { [weak self] in self?.observers[id] = nil }
    }

    private func notify(_ chatId: String) {
        observers.values.forEach { $0(chatId) }
    }

    func tabs(for chatId: String) -> [TerminalTab] {
        restore(chatId)
        return tabs[chatId] ?? []
    }

    func open(chatId: String, cols: UInt16, rows: UInt16) async throws -> TerminalTab {
        guard let client = app?.client else { throw CoreError.Closed }
        restore(chatId)
        let ordinal = (tabs[chatId]?.map(\.ordinal).max() ?? 0) + 1
        let relay = ListenerRelay()
        let session = try await client.openTerminal(chatId: chatId, cols: cols, rows: rows, listener: relay)
        let tab = adopt(chatId: chatId, client: client, session: session, ref: session.info(), ordinal: ordinal)
        relay.target = tab
        persist(chatId)
        notify(chatId)
        return tab
    }

    func close(_ tab: TerminalTab) {
        tab.session.close()
        forget(tab)
    }

    func forget(_ tab: TerminalTab) {
        tab.park()
        tabs[tab.chatId]?.removeAll { $0 === tab }
        persist(tab.chatId)
        notify(tab.chatId)
    }

    /// Nothing shows this chat's terminals any more: let go of their links.
    func park(chatId: String) {
        for tab in tabs[chatId] ?? [] { tab.park() }
    }

    private func adopt(chatId: String, client: CoreClient, session: TerminalSession?, ref: TerminalRef, ordinal: Int) -> TerminalTab {
        let tab = TerminalTab(chatId: chatId, client: client, session: session, ref: ref, ordinal: ordinal)
        tab.onPhaseChange = { [weak self, weak tab] in
            guard let self, let tab else { return }
            if case .gone = tab.phase { self.forget(tab) } else { self.notify(chatId) }
        }
        tabs[chatId, default: []].append(tab)
        return tab
    }

    /// Saved terminals come back as names only; each one attaches when it's
    /// first shown (opening a chat no longer connects all its terminals).
    private func restore(_ chatId: String) {
        guard restored.insert(chatId).inserted, let client = app?.client else { return }
        let saved = (UserDefaults.standard.dictionary(forKey: Self.key)?[chatId] as? [[String: String]]) ?? []
        for (i, dict) in saved.enumerated() {
            guard let id = dict["id"], let device = dict["device"] else { continue }
            let ref = TerminalRef(id: id, deviceId: device, cwd: dict["cwd"] ?? "", shell: dict["shell"] ?? "zsh", hostReplies: dict["replies"] != "0")
            _ = adopt(chatId: chatId, client: client, session: nil, ref: ref, ordinal: i + 1)
        }
    }

    private func persist(_ chatId: String) {
        var all = UserDefaults.standard.dictionary(forKey: Self.key) ?? [:]
        let list = (tabs[chatId] ?? []).map { tab -> [String: String] in
            let r = tab.ref
            return ["id": r.id, "device": r.deviceId, "cwd": r.cwd, "shell": r.shell, "replies": r.hostReplies ? "1" : "0"]
        }
        all[chatId] = list.isEmpty ? nil : list
        UserDefaults.standard.set(all, forKey: Self.key)
    }

    func setDark(_ dark: Bool) {
        for tab in tabs.values.flatMap({ $0 }) { tab.setDark(dark) }
    }

    func signOut() {
        for tab in tabs.values.flatMap({ $0 }) { tab.park() }
        tabs = [:]
        restored = []
        UserDefaults.standard.removeObject(forKey: Self.key)
    }

    private final class StoreToken {
        let cancel: () -> Void
        init(cancel: @escaping () -> Void) { self.cancel = cancel }
        deinit { cancel() }
    }
}

private final class ListenerRelay: TerminalListener, @unchecked Sendable {
    weak var target: TerminalTab?
    func changed() { target?.changed() }
    func bell() { target?.bell() }
}
