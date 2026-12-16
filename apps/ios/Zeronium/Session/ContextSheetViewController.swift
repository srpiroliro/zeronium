import UIKit

/// What a chat's agent carries in its context: how full the window is, the
/// MCP servers it is given, and the skills it can load. Display only — the
/// servers and skills are asked of the chat's device when the sheet opens.
final class ContextSheetViewController: UIViewController, UICollectionViewDelegate {
    struct Usage {
        let tokens: UInt64?
        let window: UInt64?
    }

    private enum Item: Hashable {
        case meter
        case loading
        case failed(String)
        case retry
        case zeronium(ToolDelivery)
        case server(ChatContextServer)
        case hint(String)
        case search
        case empty(String)
        case skill(ChatContextSkill)
    }

    private enum Section: Hashable {
        case meter
        case servers
        case skills
        case group(SkillScope, String)
    }

    private let usage: Usage?
    private let agent: String?
    private let load: () async throws -> ChatContextInfo
    private var context: ChatContextInfo?
    private var failure: String?
    private var query = ""
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, Item>!

    /// The sheet, inside its own navigation bar (for the title and the skill filter).
    static func sheet(usage: Usage?, agent: String?, load: @escaping () async throws -> ChatContextInfo) -> UIViewController {
        let root = ContextSheetViewController(usage: usage, agent: agent, load: load)
        let nav = UINavigationController(rootViewController: root)
        nav.modalPresentationStyle = .pageSheet
        if let sheet = nav.sheetPresentationController {
            sheet.detents = [.medium(), .large()]
            sheet.prefersGrabberVisible = true
            sheet.prefersScrollingExpandsWhenScrolledToEdge = true
            sheet.preferredCornerRadius = 34
        }
        return nav
    }

    private init(usage: Usage?, agent: String?, load: @escaping () async throws -> ChatContextInfo) {
        self.usage = usage
        self.agent = agent
        self.load = load
        super.init(nibName: nil, bundle: nil)
        title = "Context"
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        navigationItem.largeTitleDisplayMode = .never
        let title = [NSAttributedString.Key.font: Fonts.ui(.sansSemibold, 17), .foregroundColor: Palette.text]
        let scrolled = UINavigationBarAppearance()
        scrolled.configureWithDefaultBackground()
        scrolled.titleTextAttributes = title
        let edge = UINavigationBarAppearance()
        edge.configureWithTransparentBackground()
        edge.titleTextAttributes = title
        navigationItem.standardAppearance = scrolled
        navigationItem.scrollEdgeAppearance = edge

        var config = UICollectionLayoutListConfiguration(appearance: .insetGrouped)
        config.backgroundColor = .clear
        config.headerMode = .supplementary
        config.footerMode = .supplementary
        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: config))
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = .clear
        collectionView.delegate = self
        collectionView.keyboardDismissMode = .onDrag
        collectionView.accessibilityIdentifier = "context-sheet"
        view.addSubview(collectionView)

        let meter = UICollectionView.CellRegistration<MeterCell, Item> { [weak self] cell, _, _ in
            guard let self else { return }
            cell.show(usage: self.usage, agent: self.agent)
        }
        let row = UICollectionView.CellRegistration<UICollectionViewListCell, Item> { [weak self] cell, _, item in
            self?.configure(cell, item)
        }
        let header = UICollectionView.SupplementaryRegistration<UICollectionViewListCell>(elementKind: UICollectionView.elementKindSectionHeader) { [weak self] view, _, path in
            guard let self, let section = self.dataSource.sectionIdentifier(for: path.section) else { return }
            view.contentConfiguration = self.header(section)
        }
        let footer = UICollectionView.SupplementaryRegistration<UICollectionViewListCell>(elementKind: UICollectionView.elementKindSectionFooter) { [weak self] view, _, path in
            guard let self, let section = self.dataSource.sectionIdentifier(for: path.section) else { return }
            view.contentConfiguration = self.footer(section, last: path.section == self.dataSource.snapshot().numberOfSections - 1)
        }
        let search = UICollectionView.CellRegistration<SearchCell, Item> { [weak self] cell, _, _ in
            cell.onChange = { text in
                guard let self, text != self.query else { return }
                self.query = text
                self.reload()
            }
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { cv, path, item in
            if case .meter = item {
                return cv.dequeueConfiguredReusableCell(using: meter, for: path, item: item)
            }
            if case .search = item {
                return cv.dequeueConfiguredReusableCell(using: search, for: path, item: item)
            }
            return cv.dequeueConfiguredReusableCell(using: row, for: path, item: item)
        }
        dataSource.supplementaryViewProvider = { cv, kind, path in
            kind == UICollectionView.elementKindSectionHeader
                ? cv.dequeueConfiguredReusableSupplementary(using: header, for: path)
                : cv.dequeueConfiguredReusableSupplementary(using: footer, for: path)
        }
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (self: Self, _: UITraitCollection) in
            // The tiles are drawn for one appearance; draw them again for the new one.
            var snap = self.dataSource.snapshot()
            snap.reconfigureItems(snap.itemIdentifiers)
            self.dataSource.apply(snap, animatingDifferences: false)
        }
        reload()
        fetch()
    }

    // MARK: Loading

    private func fetch() {
        failure = nil
        reload()
        Task { @MainActor in
            do {
                let context = try await self.load()
                self.context = context
            } catch {
                self.failure = CloudUI.errorMessage(error)
            }
            self.reload()
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("-context-large") { self.debugShowSkills() }
            #endif
        }
    }

    #if DEBUG
    /// Screenshots: the sheet at full height, scrolled to the skills.
    private func debugShowSkills() {
        navigationController?.sheetPresentationController?.animateChanges {
            navigationController?.sheetPresentationController?.selectedDetentIdentifier = .large
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) { [weak self] in
            guard let self, let skills = self.dataSource.snapshot().indexOfSection(.skills),
                  let header = self.collectionView.layoutAttributesForSupplementaryElement(
                      ofKind: UICollectionView.elementKindSectionHeader, at: IndexPath(item: 0, section: skills))
            else { return }
            let y = header.frame.minY - self.collectionView.adjustedContentInset.top - 8
            self.collectionView.setContentOffset(CGPoint(x: 0, y: max(y, -self.collectionView.adjustedContentInset.top)), animated: false)
        }
    }
    #endif

    // MARK: Snapshot

    private func reload() {
        var snap = NSDiffableDataSourceSnapshot<Section, Item>()
        snap.appendSections([.meter])
        snap.appendItems([.meter], toSection: .meter)
        snap.appendSections([.servers])
        guard let context else {
            if let failure {
                snap.appendItems([.failed(failure), .retry], toSection: .servers)
            } else {
                snap.appendItems([.loading], toSection: .servers)
            }
            dataSource.apply(snap, animatingDifferences: false)
            return
        }
        var servers: [Item] = []
        if context.zeronium != .none { servers.append(.zeronium(context.zeronium)) }
        servers += context.servers.map { .server($0) }
        if context.servers.isEmpty { servers.append(.empty("No MCP servers are set up on that device.")) }
        snap.appendItems(servers, toSection: .servers)

        snap.appendSections([.skills])
        var lead: [Item] = [.hint("Only names and descriptions are in context. A skill's full instructions load when the agent uses it.")]
        if context.skills.count > 6 { lead.append(.search) }
        let shown = context.skills.filter(matches)
        if context.skills.isEmpty {
            lead.append(.empty("This agent found no skills for this chat's folder."))
        } else if shown.isEmpty {
            lead.append(.empty("No skills match “\(query)”"))
        }
        snap.appendItems(lead, toSection: .skills)
        for scope in [SkillScope.project, .personal, .plugin] {
            var groups: [String: [ChatContextSkill]] = [:]
            var order: [String] = []
            for s in shown where s.scope == scope {
                if groups[s.source] == nil { order.append(s.source) }
                groups[s.source, default: []].append(s)
            }
            for source in order {
                let section = Section.group(scope, source)
                snap.appendSections([section])
                snap.appendItems(groups[source]!.map { .skill($0) }, toSection: section)
            }
        }
        dataSource.apply(snap, animatingDifferences: false)
    }

    private func matches(_ s: ChatContextSkill) -> Bool {
        query.isEmpty
            || s.name.localizedCaseInsensitiveContains(query)
            || s.description.localizedCaseInsensitiveContains(query)
    }

    // MARK: Cells

    private func configure(_ cell: UICollectionViewListCell, _ item: Item) {
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = Palette.elevated
        cell.backgroundConfiguration = bg
        cell.accessories = []
        var c = UIListContentConfiguration.subtitleCell()
        c.textProperties.font = Fonts.ui(.sansMedium, 16)
        c.textProperties.color = Palette.text
        c.secondaryTextProperties.font = Fonts.ui(.sans, 13)
        c.secondaryTextProperties.color = Palette.secondary
        c.textToSecondaryTextVerticalPadding = 3
        c.imageProperties.reservedLayoutSize = CGSize(width: 30, height: 30)
        switch item {
        case .meter, .search:
            break
        case .loading:
            c = UIListContentConfiguration.cell()
            c.text = "Asking the chat's computer…"
            c.textProperties.font = Fonts.ui(.sans, 15)
            c.textProperties.color = Palette.secondary
            let spinner = UIActivityIndicatorView(style: .medium)
            spinner.startAnimating()
            cell.accessories = [.customView(configuration: .init(customView: spinner, placement: .trailing()))]
        case .failed(let message):
            c.text = "Couldn't load servers and skills"
            c.secondaryText = message
            c.secondaryTextProperties.color = Palette.warning
            c.image = UIImage(systemName: "exclamationmark.triangle")
            c.imageProperties.tintColor = Palette.warning
        case .retry:
            c = UIListContentConfiguration.cell()
            c.text = "Try again"
            c.textProperties.font = Fonts.ui(.sansMedium, 16)
            c.textProperties.color = Palette.accent
            cell.accessibilityIdentifier = "context-retry"
        case .zeronium(let delivery):
            c.text = "Zeronium"
            c.secondaryText = "Built in · \(Self.words(delivery))"
            c.image = Self.tile("Z", color: Palette.accent, traits: collectionView.traitCollection)
        case .server(let s):
            let ready = s.state == .ready
            c.text = s.name
            c.secondaryText = Self.detail(s)
            c.textProperties.color = ready ? Palette.text : Palette.secondary
            c.secondaryTextProperties.color = (s.state == .needsSignIn || s.state == .error) ? Palette.warning : Palette.secondary
            let tile = Self.tile(String(s.name.prefix(1)).uppercased(), color: Self.hue(s.preset ?? s.name), traits: collectionView.traitCollection)
            c.image = ready ? tile : (tile.withAlpha(0.45) ?? tile)
            cell.accessibilityIdentifier = "context-server-\(s.id)"
        case .hint(let text):
            c = UIListContentConfiguration.cell()
            c.text = text
            c.textProperties.font = Fonts.ui(.sans, 14)
            c.textProperties.color = Palette.secondary
        case .empty(let text):
            c = UIListContentConfiguration.cell()
            c.text = text
            c.textProperties.font = Fonts.ui(.sans, 15)
            c.textProperties.color = Palette.tertiary
        case .skill(let s):
            c.text = s.name
            c.textProperties.font = Fonts.ui(.monoMedium, 14.5)
            c.secondaryText = s.description.isEmpty ? "No description" : s.description
            c.secondaryTextProperties.numberOfLines = 2
            c.imageProperties.reservedLayoutSize = .zero
            cell.accessibilityIdentifier = "context-skill-\(s.name)"
        }
        cell.contentConfiguration = c
    }

    private func header(_ section: Section) -> UIListContentConfiguration {
        var c = UIListContentConfiguration.header()
        c.textProperties.font = Fonts.ui(.sansSemibold, 13)
        c.textProperties.color = Palette.secondary
        c.secondaryTextProperties.font = Fonts.ui(.sans, 13)
        c.secondaryTextProperties.color = Palette.tertiary
        c.prefersSideBySideTextAndSecondaryText = true
        switch section {
        case .meter:
            c.text = nil
        case .servers:
            c.text = "MCP SERVERS"
            if let context {
                let ready = context.servers.filter { $0.state == .ready }.count
                c.secondaryText = "\(ready) of \(context.servers.count) available"
            }
        case .skills:
            c.text = "SKILLS"
            if let n = context?.skills.count { c.secondaryText = n == 1 ? "1 skill" : "\(n) skills" }
        case .group(let scope, let source):
            c.text = Self.scopeName(scope)
            c.textProperties.font = Fonts.ui(.sansMedium, 13)
            c.secondaryText = source
            c.secondaryTextProperties.font = Fonts.ui(.mono, 12)
        }
        return c
    }

    private func footer(_ section: Section, last: Bool) -> UIListContentConfiguration {
        var c = UIListContentConfiguration.footer()
        c.textProperties.font = Fonts.ui(.sans, 13)
        c.textProperties.color = Palette.secondary
        var lines: [String] = []
        if section == .servers, let context {
            let ready = context.servers.filter { $0.state == .ready && !$0.fromPlugin }
            if ready.contains(where: { $0.delivery == .onDemand }) {
                lines.append("The agent reaches these through the zeronium CLI: only their names are in context until it lists their tools.")
            } else if context.servers.contains(where: { $0.state == .ready && $0.delivery == .inContext }) {
                lines.append("Every tool from these servers is sent with each message.")
            }
        }
        if last, context?.harnessServersHidden == true {
            lines.append("The agent may also load MCP servers from its own settings, which Zeronium can't see.")
        }
        c.text = lines.isEmpty ? nil : lines.joined(separator: "\n\n")
        return c
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        if case .retry = dataSource.itemIdentifier(for: indexPath) { return true }
        return false
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        if case .retry = dataSource.itemIdentifier(for: indexPath) { fetch() }
    }

    // MARK: Words

    static func words(_ delivery: ToolDelivery) -> String {
        switch delivery {
        case .inContext: "In context"
        case .onDemand: "On demand"
        case .none: "Not given to this agent"
        }
    }

    static func detail(_ s: ChatContextServer) -> String {
        var parts: [String] = []
        if let account = s.account, !account.isEmpty { parts.append(account) }
        switch s.state {
        case .ready:
            if s.fromPlugin { parts.append("Plugin") }
            parts.append(words(s.delivery))
            if let n = s.tools { parts.append(n == 1 ? "1 tool" : "\(n) tools") }
        case .off: parts.append("Off in Settings")
        case .needsSignIn: parts.append("Needs sign-in")
        case .error: parts.append("Can't connect")
        case .notAttached: parts.append("Not attached to this project")
        }
        return parts.joined(separator: " · ")
    }

    static func scopeName(_ scope: SkillScope) -> String {
        switch scope {
        case .project: "Project"
        case .personal: "Personal"
        case .plugin: "Plugins"
        }
    }

    private static func hue(_ key: String) -> UIColor {
        let sum = key.unicodeScalars.reduce(0) { $0 + Int($1.value) }
        return Palette.projectDots[sum % Palette.projectDots.count]
    }

    /// A lettered tile: a soft wash of the hue with the letter in it, readable in both appearances.
    private static func tile(_ letter: String, color: UIColor, traits: UITraitCollection) -> UIImage {
        let side: CGFloat = 28
        let ink = color.resolvedColor(with: traits)
        return UIGraphicsImageRenderer(size: CGSize(width: side, height: side)).image { _ in
            let rect = CGRect(x: 0, y: 0, width: side, height: side)
            ink.withAlphaComponent(0.18).setFill()
            UIBezierPath(roundedRect: rect, cornerRadius: 7).fill()
            let attrs: [NSAttributedString.Key: Any] = [.font: Fonts.ui(.sansSemibold, 14), .foregroundColor: ink]
            let size = (letter as NSString).size(withAttributes: attrs)
            (letter as NSString).draw(at: CGPoint(x: (side - size.width) / 2, y: (side - size.height) / 2), withAttributes: attrs)
        }.withRenderingMode(.alwaysOriginal)
    }
}

/// The context window: percent used, a bar, and the exact tokens.
private final class MeterCell: UICollectionViewListCell {
    private let agent = UILabel()
    private let percent = UILabel()
    private let used = UILabel()
    private let left = UILabel()
    private let bar = UIProgressView(progressViewStyle: .default)
    private let caption = UILabel()
    private let unknown = UILabel()

    private static let numbers: NumberFormatter = {
        let f = NumberFormatter()
        f.numberStyle = .decimal
        f.locale = Locale(identifier: "en_US")
        return f
    }()

    override init(frame: CGRect) {
        super.init(frame: frame)
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = Palette.elevated
        backgroundConfiguration = bg
        agent.font = Fonts.ui(.sans, 13)
        agent.textColor = Palette.secondary
        percent.font = Fonts.ui(.sansSemibold, 34)
        percent.accessibilityIdentifier = "context-percent"
        used.font = Fonts.ui(.sans, 15)
        used.textColor = Palette.secondary
        used.text = "used"
        left.font = Fonts.ui(.sans, 14)
        left.textColor = Palette.secondary
        left.textAlignment = .right
        left.adjustsFontSizeToFitWidth = true
        left.minimumScaleFactor = 0.8
        caption.font = Fonts.ui(.sans, 13)
        caption.textColor = Palette.tertiary
        caption.numberOfLines = 0
        unknown.font = Fonts.ui(.sans, 15)
        unknown.textColor = Palette.secondary
        unknown.numberOfLines = 0
        unknown.text = "Context usage not reported by this agent yet"
        bar.trackTintColor = Palette.controlFill
        bar.layer.cornerRadius = 2
        bar.clipsToBounds = true

        let numbersRow = UIStackView(arrangedSubviews: [percent, used, UIView(), left])
        numbersRow.alignment = .lastBaseline
        numbersRow.spacing = 6
        let stack = UIStackView(arrangedSubviews: [agent, numbersRow, bar, caption, unknown])
        stack.axis = .vertical
        stack.spacing = 8
        stack.setCustomSpacing(2, after: agent)
        stack.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: contentView.layoutMarginsGuide.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: contentView.layoutMarginsGuide.trailingAnchor),
            stack.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 14),
            stack.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -14),
            bar.heightAnchor.constraint(equalToConstant: 5),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func show(usage: ContextSheetViewController.Usage?, agent name: String?) {
        agent.text = name
        agent.isHidden = name == nil
        guard let usage, let tokens = usage.tokens, let window = usage.window, window > 0 else {
            for v in [percent.superview!, bar, caption] { v.isHidden = true }
            unknown.isHidden = false
            return
        }
        unknown.isHidden = true
        let f = min(max(Double(tokens) / Double(window), 0), 1)
        let tint = f >= 0.9 ? Palette.danger : f >= 0.75 ? Palette.warning : Palette.accent
        percent.text = "\(Int((f * 100).rounded()))%"
        percent.textColor = f >= 0.75 ? tint : Palette.text
        bar.progressTintColor = tint
        bar.progress = Float(f)
        let fmt = { (n: UInt64) in Self.numbers.string(from: NSNumber(value: n)) ?? "\(n)" }
        let rest = window > tokens ? window - tokens : 0
        left.text = "\(fmt(rest)) left (\(Int(((1 - f) * 100).rounded()))%)"
        caption.text = "\(fmt(tokens)) of \(fmt(window)) tokens, as of the last reply"
        accessibilityLabel = "Context \(percent.text ?? "") used, \(left.text ?? "")"
    }
}

/// The skill filter, as a row: the field keeps its text and focus while the
/// list under it changes.
private final class SearchCell: UICollectionViewListCell, UITextFieldDelegate {
    var onChange: ((String) -> Void)?
    private let field = UISearchTextField()

    override init(frame: CGRect) {
        super.init(frame: frame)
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = Palette.elevated
        backgroundConfiguration = bg
        field.placeholder = "Filter skills"
        field.font = Fonts.ui(.sans, 15)
        field.returnKeyType = .done
        field.delegate = self
        field.accessibilityIdentifier = "context-filter"
        field.addAction(UIAction { [weak self] _ in
            self?.onChange?(self?.field.text?.trimmingCharacters(in: .whitespaces) ?? "")
        }, for: .editingChanged)
        field.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(field)
        NSLayoutConstraint.activate([
            field.leadingAnchor.constraint(equalTo: contentView.layoutMarginsGuide.leadingAnchor),
            field.trailingAnchor.constraint(equalTo: contentView.layoutMarginsGuide.trailingAnchor),
            field.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 8),
            field.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -8),
            field.heightAnchor.constraint(greaterThanOrEqualToConstant: 36),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        textField.resignFirstResponder()
        return true
    }
}
