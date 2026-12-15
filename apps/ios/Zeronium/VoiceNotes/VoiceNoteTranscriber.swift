import AVFoundation
import Speech

enum VoiceNoteError: LocalizedError {
    case callActive
    case microphoneDenied
    case recordingFailed
    case unsupported
    case empty

    var errorDescription: String? {
        switch self {
        case .callActive: "End the voice call to record a note."
        case .microphoneDenied: "Zeronium needs microphone access to record voice notes. You can allow it in Settings."
        case .recordingFailed: "The recording couldn't start. Try again."
        case .unsupported: "On-device English transcription isn't available on this iPhone."
        case .empty: "No speech was heard in that note."
        }
    }
}

/// Turns a recorded voice note into English text with Apple's on-device
/// speech model.
///
/// This is the lightest engine available on the phone. The app ships and
/// downloads no model of its own: iOS owns the model files and runs them
/// outside the app's process. They are loaded only for the seconds a note
/// takes to transcribe. `SpeechTranscriber` is the fast, modern model.
/// `DictationTranscriber` (the older dictation model) is the fallback on
/// devices that don't support it. Nothing here runs until a note is recorded.
enum VoiceNoteTranscriber {
    enum Engine {
        case speech(Locale)
        case dictation(Locale)

        var name: String {
            switch self {
            case .speech: "speech"
            case .dictation: "dictation"
            }
        }

        var locale: Locale {
            switch self {
            case .speech(let l), .dictation(let l): l
            }
        }

        func module() -> any SpeechModule {
            switch self {
            case .speech(let l): VoiceNoteTranscriber.speechModule(l)
            case .dictation(let l): VoiceNoteTranscriber.dictationModule(l)
            }
        }
    }

    static let locale = Locale(identifier: "en-US")

    /// Picks the engine and makes sure its English model is reserved for the
    /// app, installed, and actually runnable here. Usually instant; the first
    /// use on a phone may download the model, which iOS manages and shares
    /// with other apps. Where neither model can run (the Simulator, older
    /// devices), this throws `unsupported` up front.
    static func prepare() async throws -> Engine {
        var candidates: [Engine] = []
        if SpeechTranscriber.isAvailable, let l = await SpeechTranscriber.supportedLocale(equivalentTo: locale) {
            candidates.append(.speech(l))
        }
        if let l = await DictationTranscriber.supportedLocale(equivalentTo: locale) {
            candidates.append(.dictation(l))
        }
        for engine in candidates {
            try Task.checkCancellation()
            let module = engine.module()
            let wanted = engine.locale.identifier(.bcp47)
            if !(await AssetInventory.reservedLocales).contains(where: { $0.identifier(.bcp47) == wanted }) {
                _ = try? await AssetInventory.reserve(locale: engine.locale)
            }
            if let request = try await AssetInventory.assetInstallationRequest(supporting: [module]) {
                try await request.downloadAndInstall()
            }
            // Installed but with no audio format it can take means the model
            // can't run on this device.
            if await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [module]) != nil {
                return engine
            }
        }
        throw VoiceNoteError.unsupported
    }

    static func transcribe(_ url: URL, with engine: Engine) async throws -> String {
        let text: String
        switch engine {
        case .speech(let l):
            let module = speechModule(l)
            async let pieces = module.results.reduce(into: [String]()) { $0.append(String($1.text.characters)) }
            try await analyze(url, module)
            text = join(try await pieces)
        case .dictation(let l):
            let module = dictationModule(l)
            async let pieces = module.results.reduce(into: [String]()) { $0.append(String($1.text.characters)) }
            try await analyze(url, module)
            text = join(try await pieces)
        }
        guard !text.isEmpty else { throw VoiceNoteError.empty }
        return text
    }

    /// What `VoiceNoteController` records: 16 kHz mono 16-bit PCM, about
    /// 32 KB a second.
    static let recordSettings: [String: Any] = [
        AVFormatIDKey: kAudioFormatLinearPCM,
        AVSampleRateKey: 16_000,
        AVNumberOfChannelsKey: 1,
        AVLinearPCMBitDepthKey: 16,
        AVLinearPCMIsFloatKey: false,
        AVLinearPCMIsBigEndianKey: false,
    ]

    /// Final results only: no volatile (in-progress) guesses, no
    /// alternatives, no timing. That is the least work for the model.
    fileprivate static func speechModule(_ locale: Locale) -> SpeechTranscriber {
        SpeechTranscriber(locale: locale, transcriptionOptions: [], reportingOptions: [], attributeOptions: [])
    }

    fileprivate static func dictationModule(_ locale: Locale) -> DictationTranscriber {
        DictationTranscriber(locale: locale, preset: .longDictation)
    }

    /// Feeds the whole file through the analyzer, converted one second at a
    /// time to the format the model takes (the analyzer doesn't convert files
    /// itself). On failure or task cancellation the analyzer is told to stop,
    /// which also ends the result sequence so nothing waits on it forever.
    private static func analyze(_ url: URL, _ module: any SpeechModule) async throws {
        // Created first so every failure below finishes it: the caller is
        // already waiting on the module's results, which end only then.
        let analyzer = SpeechAnalyzer(modules: [module])
        try await withTaskCancellationHandler {
            do {
                let file = try AVAudioFile(forReading: url)
                guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [module]) else { throw VoiceNoteError.unsupported }
                let reader = try ChunkReader(file: file, format: format)
                let input = AsyncThrowingStream<AnalyzerInput, Error>(unfolding: {
                    try Task.checkCancellation()
                    return try reader.next().map { AnalyzerInput(buffer: $0) }
                })
                if let last = try await analyzer.analyzeSequence(input) {
                    try await analyzer.finalizeAndFinish(through: last)
                } else {
                    await analyzer.cancelAndFinishNow()
                }
            } catch {
                await analyzer.cancelAndFinishNow()
                throw error
            }
        } onCancel: {
            Task { await analyzer.cancelAndFinishNow() }
        }
    }

    /// Reads an audio file in one-second chunks, converted to `format` by a
    /// single converter so resampling stays continuous across chunks.
    final class ChunkReader: @unchecked Sendable {
        private let file: AVAudioFile
        private let format: AVAudioFormat
        private let converter: AVAudioConverter?
        private let input: AVAudioPCMBuffer
        private var drained = false
        private var finished = false

        init(file: AVAudioFile, format: AVAudioFormat) throws {
            self.file = file
            self.format = format
            let source = file.processingFormat
            let chunk = AVAudioFrameCount(max(1, source.sampleRate))
            guard let input = AVAudioPCMBuffer(pcmFormat: source, frameCapacity: chunk) else { throw VoiceNoteError.unsupported }
            self.input = input
            if source == format {
                converter = nil
            } else {
                guard let converter = AVAudioConverter(from: source, to: format) else { throw VoiceNoteError.unsupported }
                self.converter = converter
            }
        }

        private var remaining: AVAudioFrameCount {
            AVAudioFrameCount(clamping: max(0, file.length - file.framePosition))
        }

        func next() throws -> AVAudioPCMBuffer? {
            guard !finished else { return nil }
            guard let converter else {
                let count = min(input.frameCapacity, remaining)
                guard count > 0, let chunk = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: count) else {
                    finished = true
                    return nil
                }
                try file.read(into: chunk, frameCount: count)
                return chunk
            }
            let ratio = format.sampleRate / file.processingFormat.sampleRate
            let capacity = AVAudioFrameCount(Double(input.frameCapacity) * ratio) + 64
            guard let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else { throw VoiceNoteError.unsupported }
            var readError: Error?
            var error: NSError?
            let status = converter.convert(to: out, error: &error) { [self] wanted, inputStatus in
                // Reading at the end of the file throws, so check first.
                let count = min(wanted, input.frameCapacity, remaining)
                if drained || count == 0 {
                    drained = true
                    inputStatus.pointee = .endOfStream
                    return nil
                }
                do {
                    try file.read(into: input, frameCount: count)
                } catch {
                    readError = error
                    input.frameLength = 0
                }
                guard input.frameLength > 0 else {
                    drained = true
                    inputStatus.pointee = .endOfStream
                    return nil
                }
                inputStatus.pointee = .haveData
                return input
            }
            if let readError { throw readError }
            if status == .error { throw error ?? VoiceNoteError.unsupported }
            if status == .endOfStream { finished = true }
            return out.frameLength > 0 ? out : nil
        }
    }

    /// Results arrive as consecutive segments; join them with single spaces
    /// unless a segment already carries its own whitespace.
    static func join(_ pieces: [String]) -> String {
        var out = ""
        for piece in pieces where !piece.isEmpty {
            if let last = out.last, !last.isWhitespace, let first = piece.first, !first.isWhitespace {
                out += " "
            }
            out += piece
        }
        return out.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
