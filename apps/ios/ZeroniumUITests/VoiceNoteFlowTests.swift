import XCTest

/// The voice-note mic in the chat composer: record, discard, and finish.
/// The Simulator has no on-device speech model, so finishing there ends in
/// the "isn't available" alert; on a device the text lands in the composer.
final class VoiceNoteFlowTests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    private func snapshot(_ app: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    private func launch() -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["-demo", "-fresh-demo", "-route", "chat:chat-home"]
        app.launch()
        return app
    }

    /// Taps the mic and allows microphone access if iOS asks.
    private func startRecording(_ app: XCUIApplication) {
        app.buttons["composer-mic"].tap()
        let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        let allow = springboard.buttons["Allow"]
        if allow.waitForExistence(timeout: 3) { allow.tap() }
        let cancel = app.buttons["voice-note-cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 5), "the recording strip appears")
        XCTAssertTrue(cancel.isHittable)
        XCTAssertEqual(app.buttons["composer-mic"].label, "Finish voice note")
    }

    func testRecordAndDiscard() {
        let app = launch()
        let mic = app.buttons["composer-mic"]
        XCTAssertTrue(mic.waitForExistence(timeout: 15))
        XCTAssertEqual(mic.label, "Record a voice note")
        let stray = app.buttons["voice-note-cancel"]
        XCTAssertFalse(stray.exists, "no strip before recording: \(stray.exists ? stray.debugDescription : "")")
        snapshot(app, "voice-note-idle")

        startRecording(app)
        Thread.sleep(forTimeInterval: 1.5)
        snapshot(app, "voice-note-recording")

        app.buttons["voice-note-cancel"].tap()
        let gone = NSPredicate(format: "label == 'Record a voice note'")
        expectation(for: gone, evaluatedWith: mic)
        waitForExpectations(timeout: 3)
        XCTAssertFalse(app.alerts.firstMatch.exists, "discarding says nothing")
        XCTAssertFalse(app.buttons["voice-note-cancel"].exists, "the hidden strip isn't reachable by VoiceOver")
        XCTAssertTrue(app.textViews["composer-input"].isHittable, "the composer is back")
    }

    func testFinishTranscribesOrExplains() {
        let app = launch()
        let mic = app.buttons["composer-mic"]
        XCTAssertTrue(mic.waitForExistence(timeout: 15))
        startRecording(app)
        Thread.sleep(forTimeInterval: 1.5)
        mic.tap()

        let alert = app.alerts["Voice note"]
        let input = app.textViews["composer-input"]
        let filled = NSPredicate(format: "value != nil AND value != ''")
        let deadline = Date().addingTimeInterval(20)
        while Date() < deadline, !alert.exists, !filled.evaluate(with: input) {
            Thread.sleep(forTimeInterval: 0.25)
        }
        snapshot(app, "voice-note-finished")
        if alert.exists {
            alert.buttons["OK"].tap()
        } else {
            XCTAssertTrue(filled.evaluate(with: input), "a transcript or an explanation arrives")
        }
        XCTAssertEqual(mic.label, "Record a voice note")
    }
}
