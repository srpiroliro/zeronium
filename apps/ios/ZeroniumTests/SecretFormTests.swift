import XCTest
@testable import Zeronium

final class SecretFormTests: XCTestCase {
    private let login = SessionChrome.Secret(
        label: "Deploy login",
        reason: "To push the release",
        fields: [
            .init(name: "user", label: "Username", visible: true),
            .init(name: "password", label: "Password"),
            .init(name: "otp", label: "One-time code", optional: true),
        ]
    )

    func testSaveNeedsEveryRequiredField() {
        var form = SecretForm(login)
        XCTAssertFalse(form.canSave)
        form.set("user", "ana")
        XCTAssertFalse(form.canSave, "the password is still empty")
        form.set("password", "   ")
        XCTAssertFalse(form.canSave, "whitespace isn't a value")
        form.set("password", "hunter2")
        XCTAssertTrue(form.canSave, "the optional code may stay empty")
    }

    func testPayloadTrimsAndLeavesOutEmptyOptionalFields() {
        var form = SecretForm(login)
        form.set("user", " ana@example.com ")
        form.set("password", "hunter2\n")
        form.set("otp", "  ")
        XCTAssertEqual(form.payload, ["user": "ana@example.com", "password": "hunter2"])
        form.set("otp", "123456")
        XCTAssertEqual(form.payload["otp"], "123456")
    }

    func testClearForgetsEveryValue() {
        var form = SecretForm(login)
        form.set("user", "ana")
        form.set("password", "hunter2")
        form.clear()
        XCTAssertTrue(form.values.isEmpty)
        XCTAssertTrue(form.payload.isEmpty)
        XCTAssertFalse(form.canSave)
    }

    func testOnlyHttpLinksAreShown() {
        func request(_ url: String?) -> SecretRequest {
            SecretRequest(label: "Token", reason: "r", url: url, fields: [SecretField(name: "value", label: "Token", placeholder: nil, visible: false, optional: false)], lifetime: .forever)
        }
        XCTAssertEqual(CoreSessionSource.secret(request("https://github.com/settings/tokens"), host: "empire").url?.host, "github.com")
        XCTAssertNil(CoreSessionSource.secret(request("javascript:alert(1)"), host: nil).url)
        let s = CoreSessionSource.secret(request(nil), host: "empire")
        XCTAssertTrue(s.forever)
        XCTAssertEqual(s.host, "empire")
        XCTAssertEqual(s.fields.map(\.name), ["value"])
    }
}
