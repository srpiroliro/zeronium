import Network
import Security
import UIKit

final class AppModel {
    struct FrontPage: Equatable {
        var folders: [FolderRowVM] = []
        var sessions: [SessionRowVM] = []
        var sectionSessions: [String: [SessionRowVM]] = [:]
        var projectGroups: [ProjectGroupVM] = []
    }

    struct ProjectGroupVM: Equatable {
        let id: String
        var name: String
        var look: ProjectLook?
        var sessions: [SessionRowVM]
    }

    var groupByProject: Bool {
        get { UserDefaults.standard.bool(forKey: "groupByProject") }
        set {
            guard newValue != groupByProject else { return }
            UserDefaults.standard.set(newValue, forKey: "groupByProject")
            observers.values.forEach { $0() }
        }
    }

    var activityOn: Bool {
        get { UserDefaults.standard.bool(forKey: ActivityList.Keys.on) }
        set {
            guard newValue != activityOn else { return }
            UserDefaults.standard.set(newValue, forKey: ActivityList.Keys.on)
            settingsChanged()
        }
    }

    var activityWorkingShelf: Bool {
        get { UserDefaults.standard.object(forKey: ActivityList.Keys.workingShelf) as? Bool ?? true }
        set {
            guard newValue != activityWorkingShelf else { return }
            UserDefaults.standard.set(newValue, forKey: ActivityList.Keys.workingShelf)
            settingsChanged()
        }
    }

    var activityArchiveAfter: Int {
        get { UserDefaults.standard.integer(forKey: ActivityList.Keys.archiveAfter) }
        set {
            guard newValue != activityArchiveAfter else { return }
            UserDefaults.standard.set(newValue, forKey: ActivityList.Keys.archiveAfter)
            settingsChanged()
        }
    }

    private func settingsChanged() {
        lastSweep = nil
        refreshWorkspace()
        observers.values.forEach { $0() }
    }

    var openChatIds = Set<String>()
    private var lastSweep: Date?
    private var sweptArchived: Set<String>?

    struct LiveCounts: Equatable {
        var working = 0
        var awaiting = 0
    }

    @MainActor lazy var voice = RemoteVoiceController(app: self)
    @MainActor lazy var terminals = TerminalStore(app: self)
    private(set) var client: CoreClient?
    private(set) var frontPage = FrontPage()
    private(set) var archived: [SessionRowVM] = []
    private(set) var connectivity: Connectivity?
    private(set) var live = LiveCounts()
    private var rows: [String: SessionRow] = [:]
    private var rawProjects: [ProjectView] = []
    private var lastHosts: [HostOption] = []
    private var workspaceRevision: UInt64 = 0
    /// A project's picture came in or went: rows are rebuilt though the workspace didn't change.
    private var looksChanged = false
    private var observers: [UUID: () -> Void] = [:]
    private var sessionObservers: [String: [UUID: () -> Void]] = [:]
    private var composerObservers: [String: [UUID: () -> Void]] = [:]
    private var workspaceObservers: [UUID: () -> Void] = [:]
    private lazy var bridge = ListenerBridge(app: self)
    private var refreshScheduled = false
    private var lastRefresh: CFTimeInterval = 0
    private var clock: Timer?
    private var saverToken: AnyObject?
    private let path = NWPathMonitor()
    private var pathShape: String?

    var onSignOut: (() -> Void)?
    var lastDraft: NewSessionDraft = {
        var d = !AppModel.persistsNewSession ? NewSessionDraft() : UserDefaults.standard.data(forKey: "newSessionDraft").flatMap { try? JSONDecoder().decode(NewSessionDraft.self, from: $0) } ?? NewSessionDraft()
        let args = ProcessInfo.processInfo.arguments
        if let i = args.firstIndex(of: "-harness"), i + 1 < args.count { d.harness = args[i + 1] }
        return d
    }() {
        didSet {
            guard Self.persistsNewSession else { return }
            UserDefaults.standard.set(try? JSONEncoder().encode(lastDraft), forKey: "newSessionDraft")
        }
    }

    private static let persistsNewSession = !ProcessInfo.processInfo.arguments.contains("-demo")
    private var volatileNewSessionText = ""

    var newSessionText: String {
        get { Self.persistsNewSession ? Drafts.load(Self.newSessionDraftKey) : volatileNewSessionText }
        set {
            if Self.persistsNewSession { Drafts.save(Self.newSessionDraftKey, newValue) } else { volatileNewSessionText = newValue }
        }
    }

    var newSessionImages: [StagedImage] = []

    private static let newSessionDraftKey = "new-session"

    var isSignedIn: Bool { client != nil }
    var isDemo: Bool { client?.isDemo() ?? false }

    init() {
        path.pathUpdateHandler = { [weak self] p in
            let shape = p.status == .satisfied
                ? p.availableInterfaces.map { "\($0.type)/\($0.name)" }.joined(separator: ",") + (p.isExpensive ? "!" : "")
                : ""
            DispatchQueue.main.async {
                guard let self else { return }
                #if DEBUG
                if ProcessInfo.processInfo.arguments.contains("-network-offline") {
                    self.client?.setNetworkOnline(online: false)
                    return
                }
                #endif
                self.client?.setNetworkOnline(online: p.status == .satisfied)
                if let last = self.pathShape, last != shape, !shape.isEmpty {
                    self.client?.networkPathChanged()
                }
                self.pathShape = shape
            }
        }
        path.start(queue: DispatchQueue(label: "sh.zeronium.path"))
        let args = ProcessInfo.processInfo.arguments
        if args.contains("-demo") {
            let i = args.firstIndex(of: "-activity")
            let on = i.map { $0 + 1 < args.count && args[$0 + 1] == "on" } ?? false
            UserDefaults.standard.set(on, forKey: ActivityList.Keys.on)
            for key in [ActivityList.Keys.workingShelf, ActivityList.Keys.archiveAfter, ActivityList.Keys.unarchived, ActivityList.Keys.openShelves] {
                UserDefaults.standard.removeObject(forKey: key)
            }
            if i != nil { UserDefaults.standard.removeObject(forKey: "collapsedSections") }
        }
        if args.contains("-demo") || args.contains("-route") {
            start(.demo(options: Self.demoOptions()))
        } else {
            start(.peer)
        }
        saverToken = PowerPolicy.shared.observeSaver { [weak self] on in
            self?.client?.setEnergySaver(on: on)
        }
        VoiceNoteController.callActive = { [weak self] in self?.voice.live ?? false }
    }

    static func demoOptions() -> DemoOptions {
        let args = ProcessInfo.processInfo.arguments
        let scale: TranscriptScale = args.contains("-huge") ? .huge : args.contains("-big") ? .big : .normal
        return DemoOptions(
            fixture: args.contains("-no-projects") ? .noProjects : args.contains("-ios-only") ? .iosOnly : .standard,
            transcriptScale: scale,
            streamSpeed: args.contains("-fast") ? .fast : .realistic,
            longReply: args.contains("-longreply")
        )
    }

    private static var coreDir: URL {
        FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("core", isDirectory: true)
    }

    private static func claimCoreDir(for credentials: Credentials) {
        guard case .peer = credentials else { return }
        let owner = "peer"
        let marker = coreDir.appendingPathComponent(".owner")
        if (try? String(contentsOf: marker, encoding: .utf8)) != owner {
            try? FileManager.default.removeItem(at: coreDir)
        }
        try? FileManager.default.createDirectory(at: coreDir, withIntermediateDirectories: true)
        try? owner.write(to: marker, atomically: true, encoding: .utf8)
    }

    @discardableResult
    private func start(_ credentials: Credentials) -> Bool {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        let dir = credentials.isDemo ? support.appendingPathComponent("demo", isDirectory: true) : Self.coreDir
        if !credentials.isDemo { Self.claimCoreDir(for: credentials) }
        if credentials.isDemo, ProcessInfo.processInfo.arguments.contains("-fresh-demo") {
            try? FileManager.default.removeItem(at: dir)
        }
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let config = CoreConfig(
            dataDir: dir.path,
            deviceId: Self.deviceId,
            deviceName: UIDevice.current.name,
            platform: "ios",
            appVersion: Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0"
        )
        do {
            let core = try CoreClient(config: config, credentials: credentials, listener: bridge)
            client = core
            client?.setEnergySaver(on: PowerPolicy.shared.saver)
            ProjectArtwork.shared.fetch = { [weak core] id in try await core?.projectArtwork(spaceId: id) }
            ProjectArtwork.shared.onChange = { [weak self] in
                self?.looksChanged = true
                self?.refreshWorkspace()
            }
            ProjectArtwork.shared.reset()
            refreshWorkspace()
            client?.preloadSessions()
            startClock()
            return true
        } catch {
            NSLog("core start failed: \(error)")
            client = nil
            return false
        }
    }

    /// A slow safety-net refresh while the app is on screen (workspace
    /// events do the real work); stopped in the background.
    private func startClock() {
        clock?.invalidate()
        let timer = Timer(timeInterval: 30, repeats: true) { [weak self] _ in self?.refreshWorkspace() }
        timer.tolerance = 10
        RunLoop.main.add(timer, forMode: .common)
        clock = timer
    }

    static var deviceId: String {
        if let id = UserDefaults.standard.string(forKey: "deviceId") { return id }
        let id = "ios-" + UUID().uuidString.lowercased().prefix(8)
        UserDefaults.standard.set(id, forKey: "deviceId")
        return id
    }

    @MainActor func signOut() {
        voice.stop()
        onSignOut?()
    }

    @MainActor func leaveDemo() {
        voice.stop()
        terminals.signOut()
        endDeliveryBackgroundTask()
        lastDeliveryActivity = .distantPast
        client?.shutdown()
        client = nil
        clock?.invalidate()
        frontPage = FrontPage()
        archived = []
        rows = [:]
        rawProjects = []
        lastHosts = []
        connectivity = nil
        live = LiveCounts()
        workspaceRevision = 0
        lastDraft = NewSessionDraft()
        newSessionText = ""
        newSessionImages = []
        start(.peer)
    }

    private var lastDeliveryActivity = Date.distantPast

    func noteDeliveryActivity() { lastDeliveryActivity = Date() }

    private var deliveryBackgroundTask: UIBackgroundTaskIdentifier = .invalid
    private var deliveryBackgroundDeadline: DispatchWorkItem?

    private func endDeliveryBackgroundTask() {
        deliveryBackgroundDeadline?.cancel()
        deliveryBackgroundDeadline = nil
        guard deliveryBackgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(deliveryBackgroundTask)
        deliveryBackgroundTask = .invalid
    }

    /// The delivery grace period is over (or there was none): let the core
    /// rest until the app comes back.
    @MainActor private func settleInBackground() {
        endDeliveryBackgroundTask()
        restWhenQuiet()
    }

    private var voiceRestToken: AnyObject?

    /// `onBackgroundIdle` pauses the peer mesh (every link closed until
    /// `onForeground`), so it waits while a voice call is live in the
    /// background (it needs its host) and runs once the call ends.
    @MainActor private func restWhenQuiet() {
        guard UIApplication.shared.applicationState == .background else { return }
        if voice.live {
            voiceRestToken = voice.observe { [weak self] in
                MainActor.assumeIsolated {
                    guard let self, !self.voice.live else { return }
                    self.voiceRestToken = nil
                    self.restWhenQuiet()
                }
            }
            return
        }
        voiceRestToken = nil
        client?.onBackgroundIdle()
    }

    @MainActor func didEnterBackground() {
        endDeliveryBackgroundTask()
        clock?.invalidate()
        clock = nil
        var delivering = false
        if client != nil, !isDemo,
           Date().timeIntervalSince(lastDeliveryActivity) < 120 || rows.values.contains(where: { $0.sendState == .sending || $0.sendState == .queued }) {
            delivering = true
            deliveryBackgroundTask = UIApplication.shared.beginBackgroundTask(withName: "Finish message delivery") { [weak self] in
                MainActor.assumeIsolated { self?.settleInBackground() }
            }
            let deadline = DispatchWorkItem { [weak self] in
                MainActor.assumeIsolated { self?.settleInBackground() }
            }
            deliveryBackgroundDeadline = deadline
            DispatchQueue.main.asyncAfter(deadline: .now() + 25, execute: deadline)
        }
        client?.onBackground()
        if !delivering { restWhenQuiet() }
    }
    @MainActor func willEnterForeground() {
        voiceRestToken = nil
        endDeliveryBackgroundTask()
        client?.onForeground()
        if client != nil { startClock() }
        refreshWorkspace()
    }

    func refresh(minimum: TimeInterval = 0.6, maximum: TimeInterval = 3, completion: @escaping () -> Void) {
        let started = Date()
        var finished = false
        var token: AnyObject?
        let finish = {
            guard !finished else { return }
            finished = true
            token = nil
            let wait = max(0, minimum - Date().timeIntervalSince(started))
            DispatchQueue.main.asyncAfter(deadline: .now() + wait, execute: completion)
        }
        token = observe { [weak self] in
            if let state = self?.connectivity?.state, state == .reconnecting || state == .offline { return }
            finish()
        }
        client?.onForeground()
        refreshWorkspace()
        DispatchQueue.main.asyncAfter(deadline: .now() + maximum) {
            finish()
            _ = token
        }
    }

    @discardableResult
    func observe(_ handler: @escaping () -> Void) -> AnyObject {
        let id = UUID()
        observers[id] = handler
        return Token { [weak self] in self?.observers[id] = nil }
    }

    func observeWorkspace(_ handler: @escaping () -> Void) -> AnyObject {
        let id = UUID()
        workspaceObservers[id] = handler
        return Token { [weak self] in self?.workspaceObservers[id] = nil }
    }

    /// Any change to a chat: its transcript or its composer state.
    func observeSession(_ chatId: String, _ handler: @escaping () -> Void) -> AnyObject {
        let id = UUID()
        sessionObservers[chatId, default: [:]][id] = handler
        return Token { [weak self] in self?.sessionObservers[chatId]?[id] = nil }
    }

    /// Composer state only (send state, queue, live status, questions): not
    /// woken by every streamed transcript delta.
    func observeComposer(_ chatId: String, _ handler: @escaping () -> Void) -> AnyObject {
        let id = UUID()
        composerObservers[chatId, default: [:]][id] = handler
        return Token { [weak self] in self?.composerObservers[chatId]?[id] = nil }
    }

    fileprivate final class Token {
        let cancel: () -> Void
        init(cancel: @escaping () -> Void) { self.cancel = cancel }
        deinit { cancel() }
    }

    fileprivate struct EventBatch {
        var workspace = false
        var sessions = Set<String>()
        var composers = Set<String>()
        var connectivity: Connectivity?
    }

    fileprivate func handle(_ batch: EventBatch) {
        if let c = batch.connectivity {
            connectivity = c
            observers.values.forEach { $0() }
        }
        if batch.workspace { scheduleRefresh() }
        for chatId in batch.sessions.union(batch.composers) {
            sessionObservers[chatId]?.values.forEach { $0() }
        }
        for chatId in batch.composers {
            composerObservers[chatId]?.values.forEach { $0() }
        }
    }

    /// Workspace events refresh at most four times a second (once a second
    /// under the energy saver); the first one after a quiet spell is immediate.
    private func scheduleRefresh() {
        guard !refreshScheduled else { return }
        refreshScheduled = true
        let gap: CFTimeInterval = PowerPolicy.saverNow ? 1 : 0.25
        let wait = max(0, lastRefresh + gap - CACurrentMediaTime())
        DispatchQueue.main.asyncAfter(deadline: .now() + wait) { [weak self] in
            self?.refreshScheduled = false
            self?.refreshWorkspace()
        }
    }

    func workspaceDidChange() { refreshWorkspace() }

    private func refreshWorkspace() {
        guard let client else { return }
        lastRefresh = CACurrentMediaTime()
        let ws = client.workspace()
        let hosts = hostOptions
        let revisionChanged = ws.revision != workspaceRevision
        if !revisionChanged && workspaceRevision != 0 && hosts == lastHosts && !looksChanged {
            if !freshSideChats.isEmpty { sweepFreshSideChats() }
            sweepIdle(pinsReady: ws.pinsReady)
            return
        }
        looksChanged = false
        workspaceRevision = ws.revision
        var all: [String: SessionRow] = [:]
        func vm(_ r: SessionRow) -> SessionRowVM {
            all[r.id] = r
            return Self.vm(r)
        }
        var page = FrontPage()
        let pinned = ws.front.pinned.map(vm)
        if !pinned.isEmpty {
            page.folders.append(FolderRowVM(id: "pinned", name: "Pinned", count: pinned.count, symbol: "pin"))
        }
        page.sectionSessions["pinned"] = pinned
        for s in ws.front.sections {
            let list = s.sessions.map(vm)
            page.folders.append(FolderRowVM(id: s.id, name: s.name, count: list.count, symbol: "folder"))
            page.sectionSessions[s.id] = list
        }
        page.sessions = ws.front.recent.map(vm)
        page.projectGroups = Self.projectGroups(ws.front.recent, page.sessions, projects: ws.projects)
        rawProjects = ws.projects
        for p in ws.projects {
            for r in p.sessions where all[r.id] == nil { all[r.id] = r }
        }
        let archivedVMs = ws.archived.map(vm)
        var counts = LiveCounts()
        var seen = Set<String>()
        for row in page.sessions + page.sectionSessions.values.flatMap({ $0 }) where seen.insert(row.id).inserted {
            if row.status == .working { counts.working += 1 }
            if row.status == .awaiting { counts.awaiting += 1 }
        }
        let rowsChanged = all.count != rows.count || all.contains { rows[$0.key]?.revision != $0.value.revision }
        rows = all
        let changed = rowsChanged || page != frontPage || archivedVMs != archived || counts != live || hosts != lastHosts
        lastHosts = hosts
        live = counts
        if !freshSideChats.isEmpty { sweepFreshSideChats() }
        frontPage = page
        archived = archivedVMs
        if changed { observers.values.forEach { $0() } }
        // Open transcripts re-lay out on these; skip it when nothing moved.
        if changed || revisionChanged { workspaceObservers.values.forEach { $0() } }
        sweepIdle(pinsReady: ws.pinsReady)
    }

    private func sweepIdle(pinsReady: Bool, now: Date = Date()) {
        if let last = lastSweep, now.timeIntervalSince(last) < 60 { return }
        guard pinsReady else { return }
        lastSweep = now
        let active = frontPage.sessions + frontPage.sectionSessions.values.flatMap { $0 }
        let archivedNow = Set(archived.map(\.id))
        var back = UserDefaults.standard.dictionary(forKey: ActivityList.Keys.unarchived) as? [String: Double] ?? [:]
        let was = sweptArchived
        sweptArchived = archivedNow
        let here = Set(active.map(\.id))
        var changed = false
        if let was {
            for id in here where was.contains(id) {
                back[id] = now.timeIntervalSince1970
                changed = true
            }
        }
        for id in back.keys where !here.contains(id) {
            back[id] = nil
            changed = true
        }
        if changed { UserDefaults.standard.set(back, forKey: ActivityList.Keys.unarchived) }
        guard was != nil, activityOn, activityArchiveAfter > 0 else { return }
        let cutoff = now.addingTimeInterval(-Double(activityArchiveAfter) * 86_400)
        var seen = Set<String>()
        for vm in active where seen.insert(vm.id).inserted {
            let idleSince = max(vm.lastActivity, back[vm.id].map { Date(timeIntervalSince1970: $0) } ?? .distantPast)
            if ActivityList.archivesWhenIdle(vm, open: openChatIds.contains(vm.id)), idleSince < cutoff {
                attempt("auto-archive") { try client?.archiveSession(chatId: vm.id) }
            }
        }
    }

    private static func projectGroups(_ rows: [SessionRow], _ vms: [SessionRowVM], projects: [ProjectView]) -> [ProjectGroupVM] {
        let byId = Dictionary(projects.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        var groups: [ProjectGroupVM] = []
        var index: [String: Int] = [:]
        for (row, vm) in zip(rows, vms) {
            let id: String
            let name: String
            var look: ProjectLook?
            if let ref = row.project {
                let project = byId[ref.id]
                id = "project:" + (project?.groupKey ?? ref.id)
                name = project?.groupName ?? ref.name
                look = vm.projectLook
            } else {
                id = "home:" + row.deviceId
                name = row.deviceName.map { "Home · \($0)" } ?? "Home"
            }
            if let i = index[id] {
                groups[i].sessions.append(vm)
            } else {
                index[id] = groups.count
                groups.append(ProjectGroupVM(id: id, name: name, look: look, sessions: [vm]))
            }
        }
        return groups
    }

    static func status(_ i: ChatIndicator) -> SessionRowVM.Status {
        switch i {
        case .working, .waiting: .working
        case .awaitingInput: .awaiting
        case .errored: .errored
        case .completed: .completed
        case .idle: .idle
        }
    }

    private static let homeTile = projectTruchetTile(seed: "home", hue: "gray")
    private static let homeColorIndex = Int(projectColorIndex(spacePath: "home"))

    static func vm(_ r: SessionRow) -> SessionRowVM {
        SessionRowVM(
            id: r.id,
            title: r.title,
            projectName: r.project?.name ?? r.deviceName ?? "No project",
            hasProject: r.project != nil,
            colorIndex: r.project.map { Int($0.colorIndex) } ?? homeColorIndex,
            projectLook: r.project.map { ProjectLook(id: $0.id, tile: $0.tile, emoji: $0.emoji) } ?? ProjectLook(id: nil, tile: homeTile, emoji: nil),
            harness: r.harness,
            branch: r.branch,
            pr: r.pullRequest.map { pr in
                switch pr.state {
                case .open: .open
                case .merged: .merged
                case .closed: .closed
                }
            },
            prNumber: r.pullRequest?.number,
            status: status(r.indicator),
            timeLabel: r.timeLabel,
            unseen: r.unseen,
            pinned: r.pinned,
            sendFailed: r.sendState == .failed,
            waiting: r.indicator == .waiting,
            canStopWaiting: r.waitsOnProcess,
            waitingOn: r.waitingOn.first,
            waitingMore: max(0, r.waitingOn.count - 1),
            sleepUntil: r.sleepUntilMs.map { Date(timeIntervalSince1970: TimeInterval($0) / 1000) },
            wokeAt: r.wokeAtMs.map { Date(timeIntervalSince1970: TimeInterval($0) / 1000) },
            lastActivity: Date(timeIntervalSince1970: TimeInterval(r.lastActivityMs) / 1000)
        )
    }

    func session(_ id: String) -> SessionRowVM? {
        rows[id].map(Self.vm) ?? client?.sessionRow(chatId: id).map(Self.vm)
    }

    func row(_ id: String) -> SessionRow? {
        rows[id] ?? client?.sessionRow(chatId: id)
    }

    func sessions(inFolder id: String) -> [SessionRowVM] {
        id == "archived" ? archived : frontPage.sectionSessions[id] ?? []
    }

    func search(_ query: String) -> [SessionRowVM] {
        let q = query.trimmingCharacters(in: .whitespaces)
        guard let client, !q.isEmpty else { return frontPage.sessions }
        return client.search(query: q, limit: 60).map { Self.vm($0.session) }
    }


    private func attempt(_ what: String, _ body: () throws -> Void) {
        do { try body() } catch { NSLog("\(what) failed: \(error)") }
    }

    func setPinned(_ id: String, _ pinned: Bool) {
        attempt("pin") { pinned ? try client?.pinSession(chatId: id) : try client?.unpinSession(chatId: id) }
    }

    func archive(_ id: String) {
        attempt("archive") { try client?.archiveSession(chatId: id) }
        let window = UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first
        Toast.show("Archived", action: "Undo", in: window) { [weak self] in self?.unarchive(id) }
    }
    func unarchive(_ id: String) { attempt("unarchive") { try client?.unarchiveSession(chatId: id) } }

    func sleep(_ id: String, until: Date) {
        do {
            try client?.sleepSession(chatId: id, untilMs: Int64((until.timeIntervalSince1970 * 1000).rounded()))
        } catch {
            NSLog("sleep failed: \(error)")
            Self.toast("Couldn't put this chat to sleep")
        }
    }

    func wake(_ id: String) {
        do {
            try client?.sleepSession(chatId: id, untilMs: nil)
        } catch {
            NSLog("wake failed: \(error)")
            Self.toast("Couldn't wake this chat")
        }
    }

    func stopWaiting(_ id: String) {
        guard let client else { return }
        Task { @MainActor in
            do {
                _ = try await client.stopWaiting(chatId: id)
            } catch {
                NSLog("stop waiting failed: \(error)")
                Self.toast("Couldn't stop waiting")
            }
        }
    }

    private static func toast(_ text: String) {
        let window = UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first
        Toast.show(text, in: window)
    }
    func delete(_ id: String) { attempt("delete") { try client?.deleteSession(chatId: id) } }
    func move(_ id: String, toSection section: String?) { attempt("assign") { try client?.assignSection(chatId: id, sectionId: section) } }
    func movePin(_ id: String, after: String?, before: String?) {
        attempt("move pin") { try client?.movePin(chatId: id, after: after, before: before) }
    }
    func pin(_ id: String, after: String?, before: String?) {
        attempt("pin") { try client?.pinSessionAt(chatId: id, after: after, before: before) }
    }
    func place(_ id: String, inSection section: String, after: String?, before: String?) {
        attempt("assign") { try client?.placeSession(chatId: id, sectionId: section, after: after, before: before) }
    }
    func renameSection(_ id: String, _ name: String) { attempt("rename section") { try client?.renameSection(sectionId: id, name: name) } }
    func deleteSection(_ id: String) { attempt("delete section") { try client?.deleteSection(sectionId: id) } }
    func createSection(_ name: String) { attempt("section") { _ = try client?.createSection(name: name) } }
    func rename(_ id: String, _ title: String) { attempt("rename") { try client?.renameSession(chatId: id, title: title) } }
    func markSeen(_ id: String) { attempt("seen") { try client?.markSeen(chatId: id) } }

    func sessionSource(_ chatId: String) -> SessionSource? {
        guard let client else { return nil }
        do {
            let handle = try client.openSession(chatId: chatId)
            return CoreSessionSource(app: self, client: client, handle: handle, chatId: chatId)
        } catch {
            NSLog("open session failed: \(error)")
            return nil
        }
    }

    func sideChats(of chatId: String) -> [SessionRowVM] {
        (client?.childSessions(parentId: chatId) ?? []).filter { !$0.archived && !$0.delegated }.map(Self.vm)
    }

    func sessionSubagents(_ chatId: String) -> [SubagentRow] {
        guard let client, !chatId.contains("--sub--") else { return [] }
        return (client.session(chatId: chatId) ?? (try? client.openSession(chatId: chatId)))?.subagents() ?? []
    }

    private(set) var freshSideChats = Set(UserDefaults.standard.stringArray(forKey: "freshSideChats") ?? []) {
        didSet { UserDefaults.standard.set(Array(freshSideChats), forKey: "freshSideChats") }
    }

    func forgetFreshSideChat(_ id: String) {
        freshSideChats.remove(id)
    }

    private func sweepFreshSideChats() {
        let now = Int64(Date().timeIntervalSince1970 * 1000)
        for id in freshSideChats {
            guard let row = rows[id] ?? client?.sessionRow(chatId: id) else { continue }
            if row.preview != nil {
                freshSideChats.remove(id)
            } else if SessionViewController.live(id) == nil, now - row.createdAtMs > 60_000 {
                freshSideChats.remove(id)
                delete(id)
            }
        }
    }

    func createSideChat(parentId: String) -> String? {
        do {
            let id = try client?.createSideChat(parentId: parentId)
            if let id { freshSideChats.insert(id) }
            refreshWorkspace()
            return id
        } catch {
            NSLog("side chat failed: \(error)")
            return nil
        }
    }

    func forkSideChat(sourceId: String) async throws -> String {
        guard let client else { throw CoreError.Closed }
        let id = try await client.forkSideChat(sourceId: sourceId)
        await MainActor.run { refreshWorkspace() }
        return id
    }

    var accountName: String {
        if isDemo { return "Demo" }
        guard client != nil else { return "Offline" }
        return UIDevice.current.name
    }

    var accountDetail: String {
        if isDemo { return "Offline demo workspace" }
        return "Direct Peer-to-Peer · No account"
    }

    struct PeerRouteInfo: Decodable, Hashable {
        let id: String
        let kind: String
        let addr: String
        let port: UInt16
        let learned: Bool?
    }

    struct PeerStatusInfo: Decodable, Hashable {
        let state: String
        let routeId: String?
        let routeKind: String?
        let transport: String?
        let addr: String?
        let rttMs: UInt32?
        let lastError: String?

        var isOnline: Bool { state == "online" }

        var summary: String {
            if state == "online" {
                let kindLabel: String = switch routeKind {
                case "lanIp", "mdns": "LAN"
                case "tailscaleMagicDns", "tailscaleIp": "Tailscale"
                default: "Direct"
                }
                let rtt = rttMs.map { " · \($0)ms" } ?? ""
                return "Online · \(kindLabel)\(rtt)"
            }
            if state == "reconnecting" { return "Reconnecting" }
            if state == "connecting" { return "Connecting" }
            return "Offline"
        }
    }

    struct PeerSnapshotInfo: Decodable, Hashable {
        let deviceId: String
        let name: String
        let platform: String
        let fingerprint: String
        let routes: [PeerRouteInfo]
        let enabled: Bool
        let status: PeerStatusInfo
    }

    func pairedPeers() -> [PeerSnapshotInfo] {
        guard let client, !isDemo,
              let json = try? client.listPeersJson(),
              let data = json.data(using: .utf8),
              let list = try? JSONDecoder().decode([PeerSnapshotInfo].self, from: data)
        else { return [] }
        return list
    }

    func redeemPairing(uri: String) async throws {
        guard let client else { throw CoreError.Internal(message: "Client not ready") }
        _ = try await client.redeemPairingJson(uri: uri)
        await MainActor.run {
            refreshWorkspace()
            observers.values.forEach { $0() }
        }
    }

    func addPeerRoute(deviceId: String, addr: String, port: UInt16? = nil) throws {
        guard let client else { return }
        _ = try client.addPeerRouteJson(deviceId: deviceId, addr: addr, port: port)
        observers.values.forEach { $0() }
    }

    func removePeerRoute(deviceId: String, routeId: String) throws {
        guard let client else { return }
        _ = try client.removePeerRouteJson(deviceId: deviceId, routeId: routeId)
        observers.values.forEach { $0() }
    }

    func removePeer(deviceId: String) throws {
        guard let client else { return }
        _ = try client.removePeer(deviceId: deviceId)
        refreshWorkspace()
        observers.values.forEach { $0() }
    }

    func retryPeer(deviceId: String) {
        client?.retryPeer(deviceId: deviceId)
        observers.values.forEach { $0() }
    }

    @MainActor var projectOptions: [ProjectOption] {
        rawProjects.map { ProjectOption(id: $0.id, name: $0.name, path: $0.path, device: $0.deviceId, deviceName: $0.deviceName ?? deviceName($0.deviceId), online: $0.deviceOnline, git: $0.gitDetected, groupKey: $0.groupKey, groupName: $0.groupName, colorIndex: Int($0.colorIndex), tile: $0.tile, emoji: $0.emoji, githubRepo: $0.githubRepo) }
    }

    var hostOptions: [HostOption] {
        (client?.executionDevices() ?? []).map { HostOption(id: $0.id, name: $0.name, online: $0.online) }
    }

    func deviceName(_ id: String) -> String {
        client?.devices().first { $0.id == id }?.name ?? "Unknown device"
    }

    func models(for deviceId: String) async -> [ModelChoice] {
        guard let client else { return [] }
        let harnesses = (try? await client.listHarnesses(deviceId: deviceId)) ?? fallbackHarnesses()
        var out: [ModelChoice] = []
        for h in harnesses where h.offered {
            let models = (try? await client.listModels(deviceId: deviceId, harness: h.id)) ?? fallbackModels(harness: h.id)
            out += models.map { ModelChoice(harness: h.id, harnessLabel: h.label, id: $0.id, label: $0.label, efforts: $0.reasoningLevels, detail: $0.description) }
        }
        return out
    }

    func listFolders(deviceId: String, path: String?) async -> FolderListing? {
        try? await client?.listFolders(deviceId: deviceId, path: path)
    }

    @MainActor
    func createProject(deviceId: String, path: String, gitDetected: Bool) async -> String? {
        guard let client else { return nil }
        do {
            let id = try await client.createProject(deviceId: deviceId, path: path, gitDetected: gitDetected)
            refreshWorkspace()
            return id
        } catch {
            NSLog("create project failed: \(error)")
            return nil
        }
    }

    func searchFiles(deviceId: String, spaceId: String, query: String) async -> [FileMatch] {
        guard let client else { return [] }
        return (try? await client.searchFiles(deviceId: deviceId, chatId: nil, spaceId: spaceId, query: query)) ?? []
    }

    func refs(projectId: String) async -> [String] {
        guard let client, let p = rawProjects.first(where: { $0.id == projectId }) else { return [] }
        let refs = (try? await client.listRefs(deviceId: p.deviceId, repoPath: p.path)) ?? []
        return refs.sorted { $0.current && !$1.current }.map(\.name)
    }

    static func worktreeSpec(draft: NewSessionDraft, project: ProjectView?) -> WorktreeSpec? {
        guard draft.worktree, let project, project.gitDetected else { return nil }
        return WorktreeSpec(repoPath: project.path, base: draft.branch ?? "HEAD", spaceId: project.id)
    }

    func createSession(draft: NewSessionDraft, text: String, images: [StagedImage]) -> String? {
        guard let client else { return nil }
        let target: SessionTarget
        if let p = draft.projectId {
            target = .project(spaceId: p)
        } else if let h = draft.hostId {
            target = .projectless(deviceId: h)
        } else {
            return nil
        }
        let config = ChatConfig(harness: draft.harness, model: draft.model, reasoning: draft.effort, modelOptions: [:], sandbox: .workspaceWrite)
        do {
            let worktree = Self.worktreeSpec(draft: draft, project: rawProjects.first { $0.id == draft.projectId })
            let chatId = try client.createSession(newSession: NewSession(target: target, config: config, branch: worktree == nil ? draft.branch : nil, cwd: nil, title: nil))
            let handle = try client.openSession(chatId: chatId)
            _ = try handle.send(request: SendRequest(text: text, attachments: images.map(\.outgoing), worktree: worktree, busy: .queue))
            noteDeliveryActivity()
            refreshWorkspace()
            return chatId
        } catch {
            NSLog("create session failed: \(error)")
            return nil
        }
    }
}

extension StagedImage {
    var outgoing: OutgoingAttachment { OutgoingAttachment(name: name, mimeType: "image/jpeg", data: data) }
}

/// Collects core events and hands them to the main thread in batches: one
/// main-queue hop per batch, each chat named once, at most ten batches a
/// second (four under the energy saver).
private final class ListenerBridge: ClientListener, @unchecked Sendable {
    weak var app: AppModel?
    private let lock = NSLock()
    private var batch = AppModel.EventBatch()
    private var scheduled = false
    private var lastDrain: CFTimeInterval = 0

    init(app: AppModel) { self.app = app }

    func onEvent(event: ClientEvent) {
        lock.lock()
        switch event {
        case .workspaceChanged: batch.workspace = true
        case let .sessionChanged(chatId, _): batch.sessions.insert(chatId)
        case let .composerChanged(chatId, _): batch.composers.insert(chatId)
        case let .connectivityChanged(c): batch.connectivity = c
        }
        guard !scheduled else {
            lock.unlock()
            return
        }
        scheduled = true
        let gap: CFTimeInterval = PowerPolicy.saverNow ? 0.25 : 0.1
        let wait = max(0, lastDrain + gap - CACurrentMediaTime())
        lock.unlock()
        DispatchQueue.main.asyncAfter(deadline: .now() + wait) { [weak self] in self?.drain() }
    }

    private func drain() {
        lock.lock()
        let ready = batch
        batch = AppModel.EventBatch()
        scheduled = false
        lastDrain = CACurrentMediaTime()
        lock.unlock()
        app?.handle(ready)
    }
}

extension Credentials {
    var isDemo: Bool {
        if case .demo = self { return true }
        return false
    }
}

extension String {
    var nonEmpty: String? { isEmpty ? nil : self }
}
