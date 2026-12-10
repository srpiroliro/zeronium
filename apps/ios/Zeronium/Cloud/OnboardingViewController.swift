import UIKit

final class OnboardingViewController: UIViewController {
    enum Step: Int, CaseIterable {
        case appearance, agents, done

        var number: Int? { self == .done ? nil : rawValue + 1 }
        static let total = 2

        var previous: Step? { Step(rawValue: rawValue - 1) }
        var next: Step { Step(rawValue: rawValue + 1) ?? .done }

        init?(name: String) {
            guard let step = Step.allCases.first(where: { "\($0)" == name }) else { return nil }
            self = step
        }
    }

    static let appearanceSeenKey = "onboarding.appearanceSeen"

    private let app: AppModel
    private var step: Step
    private var wallpaperObserver: NSObjectProtocol?
    var onFinish: ((_ startSession: Bool) -> Void)?

    private let wallpaper = WallpaperView()
    private let progress = UIStackView()
    private let page = UIView()
    private let footer = UIStackView()
    private var providers: ProvidersViewController?

    static func shouldShow(for app: AppModel) -> Bool {
        guard let client = app.client, !app.isDemo else { return false }
        return !UserDefaults.standard.bool(forKey: key(client))
    }

    static func markDone(for app: AppModel) {
        guard let client = app.client else { return }
        UserDefaults.standard.set(true, forKey: key(client))
    }

    private static func key(_ client: CoreClient) -> String {
        "onboarded:\(client.userId())"
    }

    init(app: AppModel, step: Step = .appearance) {
        self.app = app
        self.step = step
        super.init(nibName: nil, bundle: nil)
        modalPresentationStyle = .fullScreen
    }

    required init?(coder: NSCoder) { fatalError() }

    deinit { wallpaperObserver.map(NotificationCenter.default.removeObserver) }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        wallpaper.frame = view.bounds
        wallpaper.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        view.addSubview(wallpaper)
        wallpaper.softened = true
        progress.axis = .horizontal
        progress.spacing = 4
        progress.alignment = .center
        progress.translatesAutoresizingMaskIntoConstraints = false
        page.translatesAutoresizingMaskIntoConstraints = false
        footer.axis = .horizontal
        footer.spacing = 12
        footer.alignment = .center
        footer.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(progress)
        view.addSubview(page)
        view.addSubview(footer)
        let guide = view.safeAreaLayoutGuide
        let width = page.widthAnchor.constraint(equalToConstant: 560)
        width.priority = .defaultHigh
        NSLayoutConstraint.activate([
            progress.topAnchor.constraint(equalTo: guide.topAnchor, constant: 14),
            progress.leadingAnchor.constraint(equalTo: page.leadingAnchor),
            progress.heightAnchor.constraint(equalToConstant: 20),
            page.topAnchor.constraint(equalTo: progress.bottomAnchor, constant: 18),
            page.centerXAnchor.constraint(equalTo: guide.centerXAnchor),
            page.leadingAnchor.constraint(greaterThanOrEqualTo: guide.leadingAnchor, constant: 24),
            page.trailingAnchor.constraint(lessThanOrEqualTo: guide.trailingAnchor, constant: -24),
            width,
            page.bottomAnchor.constraint(equalTo: footer.topAnchor, constant: -12),
            footer.leadingAnchor.constraint(equalTo: page.leadingAnchor),
            footer.trailingAnchor.constraint(equalTo: page.trailingAnchor),
            footer.bottomAnchor.constraint(equalTo: guide.bottomAnchor, constant: -12),
        ])
        wallpaperObserver = NotificationCenter.default.addObserver(forName: WallpaperStore.didChange, object: nil, queue: .main) { [weak self] _ in
            if self?.step == .appearance { self?.render(animated: false) }
        }
        render(animated: false)
    }

    private func go(_ next: Step) {
        if step == .appearance { UserDefaults.standard.set(true, forKey: Self.appearanceSeenKey) }
        step = next
        render(animated: true)
    }

    private func render(animated: Bool) {
        renderProgress()
        let content: UIView
        switch step {
        case .appearance: content = scrolling(appearancePage())
        case .agents: content = agentsPage()
        case .done: content = scrolling(donePage())
        }
        if step != .agents, let providers {
            providers.willMove(toParent: nil)
            providers.removeFromParent()
            self.providers = nil
        }
        renderFooter()
        content.translatesAutoresizingMaskIntoConstraints = false
        let old = page.subviews
        page.addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: page.topAnchor),
            content.leadingAnchor.constraint(equalTo: page.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: page.trailingAnchor),
            content.bottomAnchor.constraint(equalTo: page.bottomAnchor),
        ])
        guard animated, !UIAccessibility.isReduceMotionEnabled else {
            old.forEach { $0.removeFromSuperview() }
            return
        }
        content.alpha = 0
        content.transform = CGAffineTransform(translationX: 20, y: 0)
        UIView.animate(withDuration: 0.3, delay: 0, options: [.curveEaseOut]) {
            content.alpha = 1
            content.transform = .identity
            old.forEach { $0.alpha = 0 }
        } completion: { _ in
            old.forEach { $0.removeFromSuperview() }
        }
    }

    private func renderProgress() {
        progress.arrangedSubviews.forEach { $0.removeFromSuperview() }
        guard let number = step.number else {
            progress.isHidden = true
            return
        }
        progress.isHidden = false
        for ix in 1...Step.total {
            let bar = UIView()
            bar.backgroundColor = ix <= number ? Palette.accent : Palette.controlFill
            bar.layer.cornerRadius = 1.5
            bar.translatesAutoresizingMaskIntoConstraints = false
            NSLayoutConstraint.activate([bar.widthAnchor.constraint(equalToConstant: 20), bar.heightAnchor.constraint(equalToConstant: 3)])
            progress.addArrangedSubview(bar)
        }
        let label = UILabel()
        label.text = "\(number) of \(Step.total)"
        label.font = Fonts.ui(.sans, 12)
        label.textColor = Palette.tertiary
        progress.addArrangedSubview(label)
        progress.setCustomSpacing(10, after: progress.arrangedSubviews[Step.total - 1])
    }

    private func renderFooter() {
        footer.arrangedSubviews.forEach { $0.removeFromSuperview() }
        guard step != .done else {
            footer.isHidden = true
            return
        }
        footer.isHidden = false
        if let previous = step.previous {
            footer.addArrangedSubview(ghost("Back") { [weak self] in self?.go(previous) })
        }
        footer.addArrangedSubview(UIView())
        switch step {
        case .appearance:
            footer.addArrangedSubview(primary("Continue") { [weak self] in self?.go(.agents) })
        case .agents:
            footer.addArrangedSubview(primary("Continue") { [weak self] in self?.go(.done) })
        case .done:
            break
        }
    }

    private func appearancePage() -> UIView {
        let header = heading("Make it yours", "Pick a look. You can change it any time in Settings → Appearance.")
        let style = UserDefaults.standard.integer(forKey: "appearance")
        let scheme = UISegmentedControl(items: ["System", "Light", "Dark"])
        scheme.selectedSegmentIndex = style
        scheme.accessibilityIdentifier = "onboarding-scheme"
        scheme.addAction(UIAction { [weak self, weak scheme] _ in
            let style = scheme?.selectedSegmentIndex ?? 0
            UserDefaults.standard.set(style, forKey: "appearance")
            self?.view.window?.overrideUserInterfaceStyle = UIUserInterfaceStyle(rawValue: style) ?? .unspecified
        }, for: .valueChanged)

        let set = WallpaperStore.isSet
        let image = CloudRow(tile: CloudUI.tile(image: CloudUI.symbol("photo", 17)), title: set ? (WallpaperStore.name ?? "Wallpaper") : "No wallpaper", detail: "Shows behind every new chat.")
        image.setAccessory(CloudRow.rowButton(set ? "Change" : "Choose image", prominent: !set) { [weak self] in
            guard let self else { return }
            WallpaperPicker.present(from: self)
        })
        image.accessibilityIdentifier = "onboarding-wallpaper"
        var rows: [UIView] = [image]
        if set {
            let effect = CloudRow(tile: CloudUI.tile(image: CloudUI.symbol("wand.and.stars", 17)), title: "Background effect", detail: WallpaperStore.detail(WallpaperStore.effect))
            var c = UIButton.Configuration.glass()
            c.title = WallpaperStore.label(WallpaperStore.effect)
            c.image = CloudUI.symbol("chevron.up.chevron.down", 11, weight: .semibold)
            c.imagePlacement = .trailing
            c.imagePadding = 6
            c.baseForegroundColor = Palette.text
            c.cornerStyle = .capsule
            c.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { a in
                var a = a
                a.font = Fonts.ui(.sansMedium, 14)
                return a
            }
            let menu = UIButton(configuration: c)
            menu.menu = UIMenu(children: WallpaperStore.allEffects.map { e in
                UIAction(title: WallpaperStore.label(e), state: e == WallpaperStore.effect ? .on : .off) { _ in WallpaperStore.effect = e }
            } + [UIMenu(options: .displayInline, children: [
                UIAction(title: "Remove Wallpaper", image: UIImage(systemName: "trash"), attributes: .destructive) { _ in WallpaperStore.remove() },
            ])])
            menu.showsMenuAsPrimaryAction = true
            effect.setAccessory(menu)
            rows.append(effect)
        }
        let wallpaperGroup = UIStackView(arrangedSubviews: [CloudCard(rows: rows)])
        wallpaperGroup.axis = .vertical
        wallpaperGroup.spacing = 10
        if set { wallpaperGroup.insertArrangedSubview(WallpaperPreview(), at: 0) }
        return stack([
            header,
            group("Color scheme", scheme),
            group("New chat wallpaper", wallpaperGroup),
        ])
    }

    private func agentsPage() -> UIView {
        let header = heading("Your agents", "Looking for coding agents…")
        let detail = header.arrangedSubviews.last as? UILabel
        let providers = self.providers ?? ProvidersViewController(app: app)
        providers.onSummary = { place, names in
            guard let names else {
                detail?.text = "Looking for coding agents on \(place)…"
                return
            }
            if names.isEmpty {
                detail?.text = "Pair a computer in Settings → Direct Peer Devices to run your coding agents from here."
            } else {
                detail?.text = "Found \(names.count > 3 ? "\(names.count) agents" : Self.join(names)) on \(place). Turn on the ones you'd like to use."
            }
        }
        if self.providers == nil {
            addChild(providers)
            self.providers = providers
        }
        let holder = UIView()
        header.translatesAutoresizingMaskIntoConstraints = false
        providers.view.translatesAutoresizingMaskIntoConstraints = false
        providers.view.backgroundColor = .clear
        let list = FadingBottomView()
        list.translatesAutoresizingMaskIntoConstraints = false
        list.addSubview(providers.view)
        holder.addSubview(header)
        holder.addSubview(list)
        NSLayoutConstraint.activate([
            header.topAnchor.constraint(equalTo: holder.topAnchor),
            header.leadingAnchor.constraint(equalTo: holder.leadingAnchor),
            header.trailingAnchor.constraint(equalTo: holder.trailingAnchor),
            list.topAnchor.constraint(equalTo: header.bottomAnchor, constant: 4),
            list.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: -20),
            list.trailingAnchor.constraint(equalTo: holder.trailingAnchor, constant: 20),
            list.bottomAnchor.constraint(equalTo: holder.bottomAnchor),
            providers.view.topAnchor.constraint(equalTo: list.topAnchor),
            providers.view.leadingAnchor.constraint(equalTo: list.leadingAnchor),
            providers.view.trailingAnchor.constraint(equalTo: list.trailingAnchor),
            providers.view.bottomAnchor.constraint(equalTo: list.bottomAnchor),
        ])
        providers.didMove(toParent: self)
        return holder
    }

    private func donePage() -> UIView {
        let badge = UIView()
        badge.backgroundColor = Palette.accentSoft
        badge.layer.cornerRadius = 26
        let check = UIImageView(image: CloudUI.symbol("checkmark", 22, weight: .semibold))
        check.tintColor = Palette.accent
        check.translatesAutoresizingMaskIntoConstraints = false
        badge.addSubview(check)
        badge.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            badge.widthAnchor.constraint(equalToConstant: 52),
            badge.heightAnchor.constraint(equalToConstant: 52),
            check.centerXAnchor.constraint(equalTo: badge.centerXAnchor),
            check.centerYAnchor.constraint(equalTo: badge.centerYAnchor),
        ])
        let header = CloudUI.header(
            "You're all set",
            "Pair your computers over LAN or Tailscale, pick a project, and start a session.",
            alignment: .center
        )
        let summary = UIStackView()
        summary.axis = .vertical
        summary.backgroundColor = Palette.elevated
        summary.layer.cornerRadius = 20
        summary.layer.cornerCurve = .continuous
        let style = ["System", "Light", "Dark"][min(2, max(0, UserDefaults.standard.integer(forKey: "appearance")))]
        let lines = [
            ("Appearance", WallpaperStore.isSet ? "\(style) · Wallpaper" : style),
            ("Sync", "Direct Peer-to-Peer"),
        ]
        for (ix, (label, value)) in lines.enumerated() {
            if ix > 0 {
                let line = UIView()
                line.backgroundColor = Palette.hairline
                line.heightAnchor.constraint(equalToConstant: 1 / UIScreen.main.scale).isActive = true
                summary.addArrangedSubview(inset(line, top: 0, bottom: 0))
            }
            let l = UILabel()
            l.text = label
            l.font = Fonts.ui(.sans, 15)
            l.textColor = Palette.secondary
            l.setContentHuggingPriority(.required, for: .horizontal)
            let v = UILabel()
            v.text = value
            v.font = Fonts.ui(.sans, 15)
            v.textColor = Palette.text
            v.textAlignment = .right
            v.lineBreakMode = .byTruncatingTail
            let row = UIStackView(arrangedSubviews: [l, v])
            row.spacing = 12
            summary.addArrangedSubview(inset(row, top: 13, bottom: 13))
        }
        let start = CloudUI.primaryButton("Start a session", symbol: "plus") { [weak self] in self?.finish(startSession: true) }
        start.accessibilityIdentifier = "onboarding-finish"
        let later = CloudUI.plainButton("I'll do this later") { [weak self] in self?.finish(startSession: false) }
        let buttons = UIStackView(arrangedSubviews: [start, later])
        buttons.axis = .vertical
        buttons.spacing = 8
        let top = UIStackView(arrangedSubviews: [badge, header])
        top.axis = .vertical
        top.alignment = .center
        top.spacing = 18
        let column = stack([spacer(24), top, summary, buttons])
        column.setCustomSpacing(0, after: column.arrangedSubviews[0])
        return column
    }

    private func heading(_ title: String, _ detail: String) -> UIStackView {
        let t = UILabel()
        t.text = title
        t.font = Fonts.ui(.sansSemibold, 26)
        t.textColor = Palette.text
        t.numberOfLines = 0
        let d = UILabel()
        d.text = detail
        d.font = Fonts.ui(.sans, 15)
        d.textColor = Palette.secondary
        d.numberOfLines = 0
        let s = UIStackView(arrangedSubviews: [t, d])
        s.axis = .vertical
        s.spacing = 8
        return s
    }

    private func group(_ title: String, _ content: UIView) -> UIView {
        let label = UILabel()
        label.text = title
        label.font = Fonts.ui(.sansMedium, 13)
        label.textColor = Palette.secondary
        let s = UIStackView(arrangedSubviews: [inset(label, top: 0, bottom: 0, side: 4), content])
        s.axis = .vertical
        s.spacing = 8
        return s
    }

    private func stack(_ views: [UIView]) -> UIStackView {
        let s = UIStackView(arrangedSubviews: views)
        s.axis = .vertical
        s.spacing = 28
        return s
    }

    private func scrolling(_ content: UIView) -> UIView {
        let scroll = UIScrollView()
        scroll.alwaysBounceVertical = false
        scroll.showsVerticalScrollIndicator = false
        content.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 6),
            content.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -16),
            content.leadingAnchor.constraint(equalTo: scroll.frameLayoutGuide.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: scroll.frameLayoutGuide.trailingAnchor),
        ])
        return scroll
    }

    private func inset(_ view: UIView, top: CGFloat, bottom: CGFloat, side: CGFloat = 16) -> UIView {
        let holder = UIView()
        view.translatesAutoresizingMaskIntoConstraints = false
        holder.addSubview(view)
        NSLayoutConstraint.activate([
            view.topAnchor.constraint(equalTo: holder.topAnchor, constant: top),
            view.bottomAnchor.constraint(equalTo: holder.bottomAnchor, constant: -bottom),
            view.leadingAnchor.constraint(equalTo: holder.leadingAnchor, constant: side),
            view.trailingAnchor.constraint(equalTo: holder.trailingAnchor, constant: -side),
        ])
        return holder
    }

    private func spacer(_ height: CGFloat) -> UIView {
        let v = UIView()
        v.heightAnchor.constraint(equalToConstant: height).isActive = true
        return v
    }

    private func primary(_ title: String, action: @escaping () -> Void) -> UIButton {
        var c = UIButton.Configuration.filled()
        c.title = title
        c.baseBackgroundColor = Palette.text
        c.baseForegroundColor = Palette.background
        c.cornerStyle = .capsule
        c.contentInsets = NSDirectionalEdgeInsets(top: 12, leading: 22, bottom: 12, trailing: 22)
        c.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { a in
            var a = a
            a.font = Fonts.ui(.sansSemibold, 16)
            return a
        }
        let b = UIButton(configuration: c, primaryAction: UIAction { _ in action() })
        b.accessibilityIdentifier = b.accessibilityIdentifier ?? "onboarding-continue"
        return b
    }

    private func ghost(_ title: String, action: @escaping () -> Void) -> UIButton {
        var c = UIButton.Configuration.plain()
        c.title = title
        c.baseForegroundColor = Palette.secondary
        c.contentInsets = NSDirectionalEdgeInsets(top: 12, leading: 8, bottom: 12, trailing: 8)
        c.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { a in
            var a = a
            a.font = Fonts.ui(.sansMedium, 16)
            return a
        }
        return UIButton(configuration: c, primaryAction: UIAction { _ in action() })
    }

    static func join(_ names: [String]) -> String {
        switch names.count {
        case 0: return ""
        case 1: return names[0]
        default: return names.dropLast().joined(separator: ", ") + " and " + names.last!
        }
    }

    private func finish(startSession: Bool) {
        Self.markDone(for: app)
        let done = onFinish
        dismiss(animated: true) { done?(startSession) }
    }
}

private final class WallpaperPreview: UIView {
    private let imageView = UIImageView()
    private var observer: NSObjectProtocol?

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = Palette.controlFill
        layer.cornerRadius = 18
        layer.cornerCurve = .continuous
        clipsToBounds = true
        imageView.contentMode = .scaleAspectFill
        imageView.frame = bounds
        imageView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        addSubview(imageView)
        heightAnchor.constraint(equalToConstant: 132).isActive = true
        observer = NotificationCenter.default.addObserver(forName: WallpaperStore.didChange, object: nil, queue: .main) { [weak self] _ in self?.reload() }
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (self: WallpaperPreview, _) in self.reload() }
        accessibilityIdentifier = "onboarding-wallpaper-preview"
        reload()
    }

    required init?(coder: NSCoder) { fatalError() }

    deinit { observer.map(NotificationCenter.default.removeObserver) }

    private func reload() {
        WallpaperStore.render(dark: traitCollection.userInterfaceStyle == .dark) { [weak self] render in
            self?.imageView.image = render?.image
        }
    }
}

private final class FadingBottomView: UIView {
    private let fade = CAGradientLayer()

    override init(frame: CGRect) {
        super.init(frame: frame)
        fade.colors = [UIColor.black.cgColor, UIColor.black.cgColor, UIColor.clear.cgColor]
        layer.mask = fade
    }

    required init?(coder: NSCoder) { fatalError() }

    override func layoutSubviews() {
        super.layoutSubviews()
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        fade.frame = bounds
        let edge = bounds.height > 0 ? min(0.5, 28 / bounds.height) : 0
        fade.locations = [0, NSNumber(value: Double(1 - edge)), 1]
        CATransaction.commit()
    }
}
