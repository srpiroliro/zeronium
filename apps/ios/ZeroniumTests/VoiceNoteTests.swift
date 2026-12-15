import AVFoundation
import XCTest
@testable import Zeronium

final class VoiceNoteTests: XCTestCase {
    func testJoinSpacesSegments() {
        XCTAssertEqual(VoiceNoteTranscriber.join(["Open the", "settings file."]), "Open the settings file.")
        XCTAssertEqual(VoiceNoteTranscriber.join(["Hello ", "world", " again "]), "Hello world again")
        XCTAssertEqual(VoiceNoteTranscriber.join(["", "  "]), "")
    }

    @MainActor
    func testRefusesWhileCallIsLive() {
        let saved = VoiceNoteController.callActive
        defer { VoiceNoteController.callActive = saved }
        VoiceNoteController.callActive = { true }
        let notes = VoiceNoteController()
        var error: Error?
        notes.onError = { error = $0 }
        notes.start()
        XCTAssertEqual(notes.state, .idle)
        guard case .callActive? = error as? VoiceNoteError else { return XCTFail("expected callActive, got \(String(describing: error))") }
    }

    /// End to end on whatever engine this device has: synthesize a sentence
    /// to a 16 kHz file and transcribe it. Skipped where no on-device English
    /// model is available (e.g. a Simulator without one).
    func testTranscribesSynthesizedSpeech() async throws {
        let engine: VoiceNoteTranscriber.Engine
        do {
            engine = try await VoiceNoteTranscriber.prepare()
        } catch {
            throw XCTSkip("no on-device English transcription here: \(error)")
        }
        let tmp = FileManager.default.temporaryDirectory
        let spoken = tmp.appendingPathComponent("voice-note-test-\(UUID().uuidString)-tts.caf")
        let url = tmp.appendingPathComponent("voice-note-test-\(UUID().uuidString).caf")
        defer {
            try? FileManager.default.removeItem(at: spoken)
            try? FileManager.default.removeItem(at: url)
        }
        try await Self.synthesize("Please open the settings file and check the network timeout.", to: spoken)
        // Re-encode exactly as the recorder writes notes: 16 kHz mono 16-bit.
        let note = try AVAudioFile(forWriting: url, settings: VoiceNoteTranscriber.recordSettings)
        let reader = try VoiceNoteTranscriber.ChunkReader(file: AVAudioFile(forReading: spoken), format: note.processingFormat)
        while let chunk = try reader.next() { try note.write(from: chunk) }
        XCTAssertGreaterThan(note.length, 16_000, "expected over a second of speech")
        let text = try await VoiceNoteTranscriber.transcribe(url, with: engine)
        print("voice-note engine=\(engine.name) text=\(text)")
        let lower = text.lowercased()
        XCTAssertTrue(lower.contains("settings") && lower.contains("timeout") || lower.contains("time out"), text)
    }

    private static func synthesize(_ sentence: String, to url: URL) async throws {
        let synth = AVSpeechSynthesizer()
        let utterance = AVSpeechUtterance(string: sentence)
        utterance.voice = AVSpeechSynthesisVoice(language: "en-US")
        var file: AVAudioFile?
        var failure: Error?
        await withCheckedContinuation { (done: CheckedContinuation<Void, Never>) in
            var finished = false
            synth.write(utterance) { buffer in
                guard !finished else { return }
                guard let pcm = buffer as? AVAudioPCMBuffer, pcm.frameLength > 0 else {
                    finished = true
                    done.resume()
                    return
                }
                do {
                    if file == nil {
                        file = try AVAudioFile(forWriting: url, settings: pcm.format.settings, commonFormat: pcm.format.commonFormat, interleaved: pcm.format.isInterleaved)
                    }
                    try file?.write(from: pcm)
                } catch {
                    failure = error
                    finished = true
                    done.resume()
                }
            }
        }
        if let failure { throw failure }
        guard file != nil else { throw XCTSkip("no speech synthesis voice here") }
    }
}
