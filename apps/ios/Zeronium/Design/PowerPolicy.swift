import UIKit

/// One place that decides how hard the app may work.
///
/// The phone is a remote control for agents running on other machines, so
/// nothing here should cost energy for its own sake. `calm` turns endless
/// animations into still frames; `saver` additionally asks the Rust core to
/// drop its rates (`CoreClient.setEnergySaver`).
///
/// - `saver`: Low Power Mode, a hot device (thermal state ≥ serious), or an
///   app that isn't active (Control Center, app switcher, background).
/// - `calm`: `saver`, or Reduce Motion.
///
/// Mutated on the main thread; `saverNow` / `calmNow` are safe from any thread.
final class PowerPolicy: @unchecked Sendable {
    static let shared = PowerPolicy()
    static let changed = Notification.Name("sh.zeronium.powerPolicyChanged")

    private let lock = NSLock()
    private var lowPower = ProcessInfo.processInfo.isLowPowerModeEnabled
    private var hot = PowerPolicy.isHot(ProcessInfo.processInfo.thermalState)
    private var active = true
    private var reduceMotion = UIAccessibility.isReduceMotionEnabled
    private var onSaver: [UUID: (Bool) -> Void] = [:]

    var saver: Bool { lock.withLock { lowPower || hot || !active } }
    var calm: Bool { lock.withLock { reduceMotion || lowPower || hot || !active } }
    static var saverNow: Bool { shared.saver }
    static var calmNow: Bool { shared.calm }

    private init() {
        let center = NotificationCenter.default
        center.addObserver(forName: .NSProcessInfoPowerStateDidChange, object: nil, queue: .main) { [weak self] _ in
            self?.update { $0.lowPower = ProcessInfo.processInfo.isLowPowerModeEnabled }
        }
        center.addObserver(forName: ProcessInfo.thermalStateDidChangeNotification, object: nil, queue: .main) { [weak self] _ in
            self?.update { $0.hot = PowerPolicy.isHot(ProcessInfo.processInfo.thermalState) }
        }
        center.addObserver(forName: UIAccessibility.reduceMotionStatusDidChangeNotification, object: nil, queue: .main) { [weak self] _ in
            self?.update { $0.reduceMotion = UIAccessibility.isReduceMotionEnabled }
        }
    }

    private static func isHot(_ s: ProcessInfo.ThermalState) -> Bool {
        s == .serious || s == .critical
    }

    /// The scene became active or resigned active (`SceneDelegate`).
    func setActive(_ on: Bool) {
        update { $0.active = on }
    }

    /// Called now and whenever `saver` flips.
    @discardableResult
    func observeSaver(_ handler: @escaping (Bool) -> Void) -> AnyObject {
        let id = UUID()
        lock.withLock { onSaver[id] = handler }
        handler(saver)
        return Token { [weak self] in self?.lock.withLock { _ = self?.onSaver.removeValue(forKey: id) } }
    }

    private struct State {
        var lowPower: Bool, hot: Bool, active: Bool, reduceMotion: Bool
    }

    private func update(_ change: (inout State) -> Void) {
        let (before, after, handlers): (State, State, [(Bool) -> Void]) = lock.withLock {
            let before = State(lowPower: lowPower, hot: hot, active: active, reduceMotion: reduceMotion)
            var s = before
            change(&s)
            lowPower = s.lowPower
            hot = s.hot
            active = s.active
            reduceMotion = s.reduceMotion
            return (before, s, Array(onSaver.values))
        }
        let saverBefore = before.lowPower || before.hot || !before.active
        let saverAfter = after.lowPower || after.hot || !after.active
        let calmBefore = saverBefore || before.reduceMotion
        let calmAfter = saverAfter || after.reduceMotion
        if saverBefore != saverAfter { handlers.forEach { $0(saverAfter) } }
        if saverBefore != saverAfter || calmBefore != calmAfter {
            NotificationCenter.default.post(name: Self.changed, object: self)
        }
    }

    private final class Token {
        let cancel: () -> Void
        init(cancel: @escaping () -> Void) { self.cancel = cancel }
        deinit { cancel() }
    }
}

/// Endless "working" loops, run by the render server at a few frames per
/// second instead of the display's full rate.
///
/// Values change in discrete steps on a shared clock (every stepped loop on
/// screen flips on the same frames), and the frame-rate range lets the
/// display drop its refresh rate while only these are moving.
enum SteppedLoop {
    static let fps: Double = 8
    static let range = CAFrameRateRange(minimum: 4, maximum: 12, preferred: 8)

    /// An opacity loop of `period` seconds sampled `fps` times a second;
    /// `sample(t)` gives the opacity at loop position `t` in [0, 1).
    static func opacity(period: Double, sample: (Double) -> Double) -> CAKeyframeAnimation {
        let steps = max(2, Int((period * fps).rounded()))
        let period = Double(steps) / fps
        let a = CAKeyframeAnimation(keyPath: "opacity")
        a.calculationMode = .discrete
        a.values = (0..<steps).map { NSNumber(value: sample(Double($0) / Double(steps))) }
        a.keyTimes = (0...steps).map { NSNumber(value: Double($0) / Double(steps)) }
        a.duration = period
        a.repeatCount = .infinity
        a.isRemovedOnCompletion = false
        a.preferredFrameRateRange = range
        a.beginTime = floor(CACurrentMediaTime() / period) * period
        return a
    }
}
