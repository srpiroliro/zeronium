import UIKit

/// Hands the Rust layout thread's frames to the main thread at a paced rate.
///
/// Rust can publish a frame per streaming delta; applying each one costs a
/// main-thread layout pass, row rebuilds and redraws. The relay applies the
/// first frame after a quiet spell at once (taps and folds stay instant),
/// then at most `rate` frames a second, always the newest. While `paused`
/// (the transcript is covered by another screen) or while the app is in the
/// background, frames are only remembered; the newest one lands on resume.
final class FrameRelay: LayoutListener, @unchecked Sendable {
    private let lock = NSLock()
    private var scheduled = false
    private var pending = false
    private var lastApply: CFTimeInterval = 0
    private let apply: @MainActor () -> Void
    private var observers: [NSObjectProtocol] = []

    /// Frames per second while streaming: enough to read along. Each applied
    /// frame is one redraw of the screen (the glass composer re-blurs what
    /// scrolled under it), so this is the streaming energy budget.
    static let rate: Double = 12
    /// Under Low Power Mode, heat, or an inactive app.
    static let saverRate: Double = 5

    init(apply: @escaping @MainActor () -> Void) {
        self.apply = apply
        let center = NotificationCenter.default
        observers = [
            center.addObserver(forName: UIApplication.willEnterForegroundNotification, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.flush() }
            },
        ]
    }

    deinit {
        observers.forEach { NotificationCenter.default.removeObserver($0) }
    }

    /// Main thread only.
    @MainActor var paused = false {
        didSet { if oldValue, !paused { flush() } }
    }

    func frameReady(revision: UInt64) {
        let interval = 1 / (PowerPolicy.saverNow ? Self.saverRate : Self.rate)
        lock.lock()
        pending = true
        guard !scheduled else {
            lock.unlock()
            return
        }
        scheduled = true
        let wait = max(0, lastApply + interval - CACurrentMediaTime())
        lock.unlock()
        let fire = { [self] in MainActor.assumeIsolated { self.fire() } }
        if wait <= 0 {
            DispatchQueue.main.async(execute: fire)
        } else {
            DispatchQueue.main.asyncAfter(deadline: .now() + wait, execute: fire)
        }
    }

    @MainActor private func fire() {
        lock.lock()
        scheduled = false
        let hold = paused || UIApplication.shared.applicationState == .background
        guard pending, !hold else {
            lock.unlock()
            return
        }
        pending = false
        lastApply = CACurrentMediaTime()
        lock.unlock()
        apply()
    }

    /// Apply the newest remembered frame now, if there is one.
    @MainActor func flush() {
        lock.lock()
        let due = pending && !scheduled
        lock.unlock()
        if due { fire() }
    }
}
