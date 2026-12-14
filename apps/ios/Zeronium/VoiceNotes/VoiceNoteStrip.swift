import UIKit

/// The composer row while a voice note records or transcribes: cancel, a red
/// dot with the elapsed time, and a small level meter. It redraws ~10 times a
/// second while recording (5 under the energy saver) and not at all otherwise.
final class VoiceNoteStrip: UIView {
    var onCancel: (() -> Void)?
    /// Supplies the current input level (0...1) on each tick.
    var level: (() -> Float)?

    private let cancelButton = UIButton(type: .system)
    private let dot = UIView()
    private let timeLabel = UILabel()
    private let meter = LevelMeterView()
    private let spinner = UIActivityIndicatorView(style: .medium)
    private let statusLabel = UILabel()
    private var timer: Timer?
    private var since: Date?

    override init(frame: CGRect) {
        super.init(frame: frame)
        build()
    }

    required init?(coder: NSCoder) { fatalError() }

    private func build() {
        var x = UIButton.Configuration.filled()
        x.image = UIImage(systemName: "xmark", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
        x.baseForegroundColor = Palette.text
        x.baseBackgroundColor = Palette.controlFill
        x.cornerStyle = .capsule
        x.contentInsets = .zero
        cancelButton.configuration = x
        cancelButton.accessibilityLabel = "Discard voice note"
        cancelButton.accessibilityIdentifier = "voice-note-cancel"
        cancelButton.addAction(UIAction { [weak self] _ in self?.onCancel?() }, for: .touchUpInside)

        dot.backgroundColor = Palette.danger
        dot.layer.cornerRadius = 4
        timeLabel.font = Fonts.ui(.monoMedium, 14)
        timeLabel.textColor = Palette.text
        timeLabel.text = "0:00"
        timeLabel.setContentHuggingPriority(.required, for: .horizontal)
        timeLabel.setContentCompressionResistancePriority(.required, for: .horizontal)
        meter.tint = Palette.secondary
        meter.isAccessibilityElement = false

        spinner.color = Palette.secondary
        spinner.hidesWhenStopped = true
        statusLabel.font = Fonts.ui(.sans, 15)
        statusLabel.textColor = Palette.secondary
        statusLabel.text = "Transcribing…"

        for v in [cancelButton, dot, timeLabel, meter, spinner, statusLabel] as [UIView] {
            v.translatesAutoresizingMaskIntoConstraints = false
            addSubview(v)
        }
        NSLayoutConstraint.activate([
            cancelButton.leadingAnchor.constraint(equalTo: leadingAnchor),
            cancelButton.centerYAnchor.constraint(equalTo: centerYAnchor),
            cancelButton.widthAnchor.constraint(equalToConstant: 34),
            cancelButton.heightAnchor.constraint(equalToConstant: 34),

            dot.leadingAnchor.constraint(equalTo: cancelButton.trailingAnchor, constant: 14),
            dot.centerYAnchor.constraint(equalTo: centerYAnchor),
            dot.widthAnchor.constraint(equalToConstant: 8),
            dot.heightAnchor.constraint(equalToConstant: 8),
            timeLabel.leadingAnchor.constraint(equalTo: dot.trailingAnchor, constant: 8),
            timeLabel.centerYAnchor.constraint(equalTo: centerYAnchor),
            meter.leadingAnchor.constraint(equalTo: timeLabel.trailingAnchor, constant: 12),
            meter.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -4),
            meter.centerYAnchor.constraint(equalTo: centerYAnchor),
            meter.heightAnchor.constraint(equalToConstant: 22),

            spinner.leadingAnchor.constraint(equalTo: cancelButton.trailingAnchor, constant: 12),
            spinner.centerYAnchor.constraint(equalTo: centerYAnchor),
            statusLabel.leadingAnchor.constraint(equalTo: spinner.trailingAnchor, constant: 8),
            statusLabel.trailingAnchor.constraint(lessThanOrEqualTo: trailingAnchor),
            statusLabel.centerYAnchor.constraint(equalTo: centerYAnchor),
        ])
        show(.idle)
    }

    func show(_ state: VoiceNoteController.State) {
        let recording: Bool
        switch state {
        case .recording(let start):
            recording = true
            if since != start {
                since = start
                meter.reset()
                timeLabel.text = "0:00"
            }
        case .transcribing, .idle:
            recording = false
            since = nil
        }
        dot.isHidden = !recording
        timeLabel.isHidden = !recording
        meter.isHidden = !recording
        let transcribing = state == .transcribing
        statusLabel.isHidden = !transcribing
        if transcribing { spinner.startAnimating() } else { spinner.stopAnimating() }
        cancelButton.accessibilityLabel = transcribing ? "Cancel transcription" : "Discard voice note"
        updateTimer()
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateTimer()
    }

    private func updateTimer() {
        let want = since != nil && window != nil
        guard want != (timer != nil) else { return }
        timer?.invalidate()
        timer = nil
        guard want else { return }
        let interval = PowerPolicy.saverNow ? 0.2 : 0.1
        let t = Timer(timeInterval: interval, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
        t.tolerance = interval / 4
        RunLoop.main.add(t, forMode: .common)
        timer = t
    }

    private func tick() {
        guard let since else { return }
        meter.push(level?() ?? 0)
        let secs = Int(Date().timeIntervalSince(since))
        let text = String(format: "%d:%02d", secs / 60, secs % 60)
        if timeLabel.text != text { timeLabel.text = text }
    }
}

/// Bars of recent input levels, newest on the right.
final class LevelMeterView: UIView {
    var tint: UIColor = .secondaryLabel
    private var levels: [Float] = []
    private static let bar: CGFloat = 3
    private static let gap: CGFloat = 3

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = false
        contentMode = .redraw
    }

    required init?(coder: NSCoder) { fatalError() }

    private var capacity: Int { max(1, Int((bounds.width + Self.gap) / (Self.bar + Self.gap))) }

    func reset() {
        levels.removeAll()
        setNeedsDisplay()
    }

    func push(_ level: Float) {
        levels.append(level)
        if levels.count > capacity { levels.removeFirst(levels.count - capacity) }
        setNeedsDisplay()
    }

    override func draw(_ rect: CGRect) {
        guard let ctx = UIGraphicsGetCurrentContext() else { return }
        ctx.setFillColor(tint.resolvedColor(with: traitCollection).cgColor)
        let h = bounds.height
        let step = Self.bar + Self.gap
        // Right-aligned: the newest level is the last bar.
        var x = bounds.width - Self.bar
        for level in levels.reversed() {
            guard x >= 0 else { break }
            let barHeight = max(Self.bar, CGFloat(level) * h)
            let r = CGRect(x: x, y: (h - barHeight) / 2, width: Self.bar, height: barHeight)
            ctx.addPath(UIBezierPath(roundedRect: r, cornerRadius: Self.bar / 2).cgPath)
            x -= step
        }
        ctx.fillPath()
    }
}
