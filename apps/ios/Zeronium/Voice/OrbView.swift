import UIKit

final class OrbView: UIView {
    var orb: VoiceOrb {
        didSet {
            guard orb != oldValue else { return }
            renderer.setOrb(orb: orb)
            if link == nil { redraw(animating: false) }
        }
    }

    private let renderer: OrbRenderer
    private var frameData: OrbFrame?
    private var link: CADisplayLink?
    private var observers: [NSObjectProtocol] = []

    init(preset: OrbPreset, orb: VoiceOrb = .idle) {
        self.orb = orb
        renderer = OrbRenderer(preset: preset, orb: orb)
        super.init(frame: .zero)
        isOpaque = false
        backgroundColor = .clear
        contentMode = .redraw
        isUserInteractionEnabled = false
        isAccessibilityElement = false
        for name in [UIApplication.didEnterBackgroundNotification, UIApplication.didBecomeActiveNotification, PowerPolicy.changed] {
            observers.append(NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in
                OrbView.resync()
            })
        }
        Self.all.add(self)
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (self: OrbView, _) in self.setNeedsDisplay() }
    }

    /// Every orb; only the largest one on screen animates (a minimized call
    /// shows a bar orb and a nav-bar orb at once), the others hold a still.
    private static let all = NSHashTable<OrbView>.weakObjects()

    private static func resync() {
        let shown = all.allObjects.filter { $0.window != nil && !$0.isHidden }
        let lead = shown.max { $0.bounds.width * $0.bounds.height < $1.bounds.width * $1.bounds.height }
        for orb in all.allObjects { orb.applyLink(orb === lead && orb.shouldAnimate) }
    }

    required init?(coder: NSCoder) { fatalError() }

    deinit {
        link?.invalidate()
        observers.forEach(NotificationCenter.default.removeObserver)
    }

    func setLevels(microphone: Float, speaker: Float) {
        renderer.setAudioLevels(microphone: microphone, speaker: speaker)
    }

    override var isHidden: Bool { didSet { if isHidden != oldValue { Self.resync() } } }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        Self.resync()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.size != laidOutSize {
            laidOutSize = bounds.size
            Self.resync()
        }
    }

    private var laidOutSize = CGSize.zero

    /// Still under Reduce Motion, Low Power Mode, heat, or an inactive app.
    private var shouldAnimate: Bool {
        window != nil && !isHidden && !PowerPolicy.calmNow
            && UIApplication.shared.applicationState != .background
    }

    private func applyLink(_ on: Bool) {
        if on {
            guard link == nil else { return }
            let link = CADisplayLink(target: DisplayLinkProxy(self), selector: #selector(DisplayLinkProxy.tick))
            link.preferredFrameRateRange = CAFrameRateRange(minimum: 15, maximum: 20, preferred: 20)
            link.add(to: .main, forMode: .common)
            self.link = link
            redraw(animating: true)
        } else {
            link?.invalidate()
            link = nil
            if window != nil { redraw(animating: false) }
        }
    }

    fileprivate func tick() { redraw(animating: true) }

    private func redraw(animating: Bool) {
        frameData = renderer.nextFrame(animating: animating, reducedMotion: UIAccessibility.isReduceMotionEnabled)
        setNeedsDisplay()
    }

    private struct LineBatchKey: Hashable {
        let width: UInt32
        let gray: UInt8
        let alpha: UInt8
    }

    override func draw(_ rect: CGRect) {
        guard let frame = frameData, frame.size > 0, let ctx = UIGraphicsGetCurrentContext() else { return }
        let dark = traitCollection.userInterfaceStyle == .dark
        let scale = min(bounds.width, bounds.height) / CGFloat(frame.size)
        ctx.translateBy(x: (bounds.width - CGFloat(frame.size) * scale) / 2, y: (bounds.height - CGFloat(frame.size) * scale) / 2)
        ctx.scaleBy(x: scale, y: scale)
        ctx.setLineCap(.butt)
        let lines = frame.lines
        if lines.count >= 7 {
            var order: [LineBatchKey] = []
            var batches: [LineBatchKey: CGMutablePath] = [:]
            var i = 0
            while i + 6 < lines.count {
                let gray = ink(lines[i + 5], dark)
                let alpha = CGFloat(min(1, max(0, lines[i + 6])))
                let key = LineBatchKey(
                    width: lines[i + 4].bitPattern,
                    gray: UInt8((gray * 255).rounded()),
                    alpha: UInt8((alpha * 64).rounded())
                )
                let path: CGMutablePath
                if let existing = batches[key] {
                    path = existing
                } else {
                    path = CGMutablePath()
                    batches[key] = path
                    order.append(key)
                }
                path.move(to: CGPoint(x: CGFloat(lines[i]), y: CGFloat(lines[i + 1])))
                path.addLine(to: CGPoint(x: CGFloat(lines[i + 2]), y: CGFloat(lines[i + 3])))
                i += 7
            }
            for key in order {
                guard let path = batches[key] else { continue }
                ctx.setStrokeColor(gray: CGFloat(key.gray) / 255, alpha: CGFloat(key.alpha) / 64)
                ctx.setLineWidth(CGFloat(Float(bitPattern: key.width)))
                ctx.addPath(path)
                ctx.strokePath()
            }
        }
        let dots = frame.dots
        var i = 0
        while i + 4 < dots.count {
            let r = CGFloat(dots[i + 2])
            ctx.setFillColor(gray: ink(dots[i + 3], dark), alpha: CGFloat(min(1, max(0, dots[i + 4]))))
            ctx.fillEllipse(in: CGRect(x: CGFloat(dots[i]) - r, y: CGFloat(dots[i + 1]) - r, width: r * 2, height: r * 2))
            i += 5
        }
    }

    private func ink(_ white: Float, _ dark: Bool) -> CGFloat {
        let w = CGFloat(min(1, max(0, white)))
        return dark ? 1 - w : w
    }
}

private final class DisplayLinkProxy: NSObject {
    weak var view: OrbView?
    init(_ view: OrbView) { self.view = view }
    @objc func tick() { MainActor.assumeIsolated { view?.tick() } }
}
