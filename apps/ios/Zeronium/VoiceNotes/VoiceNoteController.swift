import AVFoundation
import UIKit

/// Records a voice note, then turns it into text on the phone.
///
/// Recording is a plain `AVAudioRecorder` writing 16 kHz mono PCM to a temp
/// file, so no model runs while you talk. Transcription happens once, when you
/// stop. While recording, the speech model is checked (and installed if
/// missing) in parallel, so it is ready by the time you stop. The audio file
/// is deleted once the text is delivered or the note is cancelled. Nothing
/// here exists until the mic button is first tapped.
@MainActor
final class VoiceNoteController: NSObject, AVAudioRecorderDelegate {
    enum State: Equatable {
        case idle
        case recording(since: Date)
        case transcribing
    }

    /// Set by the app: whether a live voice call holds the microphone.
    nonisolated(unsafe) static var callActive: @MainActor () -> Bool = { false }
    /// Hard cap so a forgotten recording can't run on.
    static let maxDuration: TimeInterval = 10 * 60

    var onState: ((State) -> Void)?
    var onText: ((String) -> Void)?
    var onError: ((Error) -> Void)?

    private(set) var state: State = .idle {
        didSet { if state != oldValue { onState?(state) } }
    }

    private var recorder: AVAudioRecorder?
    private var file: URL?
    private var preparing: Task<VoiceNoteTranscriber.Engine, Error>?
    private var work: Task<Void, Never>?
    private var interruption: NSObjectProtocol?
    private var backgroundTask: UIBackgroundTaskIdentifier = .invalid
    private var starting = false

    /// Recent input level, 0...1, from the recorder's own meter.
    var level: Float {
        guard let recorder else { return 0 }
        recorder.updateMeters()
        let db = recorder.averagePower(forChannel: 0)
        return max(0, min(1, (db + 50) / 45))
    }

    func start() {
        guard state == .idle, !starting else { return }
        if Self.callActive() {
            onError?(VoiceNoteError.callActive)
            return
        }
        starting = true
        Task { @MainActor in
            defer { starting = false }
            guard await AVAudioApplication.requestRecordPermission() else {
                onError?(VoiceNoteError.microphoneDenied)
                return
            }
            do {
                try beginRecording()
            } catch {
                discardRecording()
                onError?(error)
                return
            }
            // Have the model ready by the time the person stops talking.
            preparing = Task.detached(priority: .utility) { try await VoiceNoteTranscriber.prepare() }
        }
    }

    /// Stops recording and transcribes what was captured.
    func finish() {
        guard case .recording = state, let recorder, let file else { return }
        self.recorder = nil
        recorder.stop()
        deactivateSession()
        transcribe(file)
    }

    /// Drops the recording or the transcription in progress.
    func cancel() {
        switch state {
        case .idle:
            return
        case .recording:
            discardRecording()
        case .transcribing:
            work?.cancel()
            work = nil
            removeFile()
            endBackgroundTask()
        }
        preparing?.cancel()
        preparing = nil
        state = .idle
    }

    private func beginRecording() throws {
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.record, mode: .default)
        try session.setActive(true)
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("voice-note-\(UUID().uuidString).caf")
        let recorder = try AVAudioRecorder(url: url, settings: VoiceNoteTranscriber.recordSettings)
        recorder.isMeteringEnabled = true
        recorder.delegate = self
        file = url
        self.recorder = recorder
        guard recorder.record(forDuration: Self.maxDuration) else { throw VoiceNoteError.recordingFailed }
        // A phone call or Siri ends the note; what was said so far is kept.
        interruption = NotificationCenter.default.addObserver(forName: AVAudioSession.interruptionNotification, object: session, queue: .main) { [weak self] note in
            guard (note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt) == AVAudioSession.InterruptionType.began.rawValue else { return }
            MainActor.assumeIsolated { self?.finish() }
        }
        state = .recording(since: Date())
    }

    private func transcribe(_ url: URL) {
        state = .transcribing
        beginBackgroundTask()
        let prepared = preparing
        preparing = nil
        work = Task { @MainActor [weak self] in
            let result: Result<String, Error>
            do {
                let engine = if let prepared {
                    try await prepared.value
                } else {
                    try await VoiceNoteTranscriber.prepare()
                }
                result = .success(try await VoiceNoteTranscriber.transcribe(url, with: engine))
            } catch {
                result = .failure(error)
            }
            guard let self, !Task.isCancelled else { return }
            self.work = nil
            self.removeFile()
            self.endBackgroundTask()
            self.state = .idle
            switch result {
            case .success(let text): self.onText?(text)
            case .failure(let error): self.onError?(error)
            }
        }
    }

    nonisolated func audioRecorderDidFinishRecording(_ recorder: AVAudioRecorder, successfully flag: Bool) {
        // Reached only by the duration cap: `finish` and `cancel` detach the
        // recorder before stopping it.
        let id = ObjectIdentifier(recorder)
        Task { @MainActor [weak self] in
            guard let self, let current = self.recorder, ObjectIdentifier(current) == id else { return }
            self.finish()
        }
    }

    private func discardRecording() {
        let recorder = self.recorder
        self.recorder = nil
        recorder?.stop()
        recorder?.deleteRecording()
        deactivateSession()
        removeFile()
    }

    private func deactivateSession() {
        if let interruption { NotificationCenter.default.removeObserver(interruption) }
        interruption = nil
        // Lets music or a podcast paused by the recording carry on.
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    private func removeFile() {
        if let file { try? FileManager.default.removeItem(at: file) }
        file = nil
    }

    /// A note stopped just before the app goes to the background still
    /// finishes transcribing (it takes seconds).
    private func beginBackgroundTask() {
        guard backgroundTask == .invalid else { return }
        backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "voice-note") { [weak self] in
            MainActor.assumeIsolated { self?.endBackgroundTask() }
        }
    }

    private func endBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }
}
