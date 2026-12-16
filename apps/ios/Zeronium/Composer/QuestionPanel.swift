import UIKit

/// The values typed into a `request_secret` card. Lives only in memory, is never logged, and
/// is cleared once sent.
struct SecretForm {
    let fields: [SessionChrome.Secret.Field]
    private(set) var values: [String: String] = [:]

    init(_ secret: SessionChrome.Secret) {
        fields = secret.fields
    }

    mutating func set(_ name: String, _ value: String) {
        values[name] = value
    }

    mutating func clear() {
        values = [:]
    }

    private func trimmed(_ name: String) -> String {
        (values[name] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Every required field has text.
    var canSave: Bool {
        !fields.isEmpty && fields.allSatisfy { $0.optional || !trimmed($0.name).isEmpty }
    }

    /// What to send: each filled field, trimmed; an empty optional one is left out.
    var payload: [String: String] {
        var out: [String: String] = [:]
        for field in fields {
            let value = trimmed(field.name)
            if !value.isEmpty { out[field.name] = value }
        }
        return out
    }
}

final class QuestionPanel: UIView, UITextFieldDelegate, UITextViewDelegate {
    var onSubmit: (([(questionId: String, labels: [String])]) -> Void)?
    /// Sends a secret card's values; throws to keep the form open with the error.
    var onSecret: (@MainActor ([String: String]) async throws -> Void)?
    var onHeightChange: (() -> Void)?
    var onOpenURL: ((URL) -> Void)?

    private let card = Glass.surface(radius: 26)
    private let header = UILabel()
    private let question = UILabel()
    private let options = UIStackView()
    private let other = UITextField()
    private let editor = UITextView()
    private let back = UIButton(type: .system)
    private let nextButton = UIButton(type: .system)
    private let close = UIButton(type: .system)
    private var items: [SessionChrome.Question] = []
    private var page = 0
    private var picks: [String: Set<String>] = [:]
    private var custom: [String: String] = [:]

    private let secretBox = UIStackView()
    private let reason = UILabel()
    private let link = UIButton(type: .system)
    private let secretFields = UIStackView()
    private let secretNote = UILabel()
    private let secretError = UILabel()
    private let decline = UIButton(type: .system)
    private let save = UIButton(type: .system)
    private var form: SecretForm?
    private var saving = false

    override init(frame: CGRect) {
        super.init(frame: frame)
        card.translatesAutoresizingMaskIntoConstraints = false
        addSubview(card)
        header.font = Fonts.ui(.sansMedium, 12.5)
        header.textColor = Palette.secondary
        question.font = Fonts.ui(.sansSemibold, 17)
        question.textColor = Palette.text
        question.numberOfLines = 0
        options.axis = .vertical
        options.spacing = 6
        other.placeholder = "Other…"
        other.font = Fonts.ui(.sans, 16)
        other.borderStyle = .none
        other.backgroundColor = Palette.chip.withAlphaComponent(0.6)
        other.layer.cornerRadius = 12
        other.leftView = UIView(frame: CGRect(x: 0, y: 0, width: 12, height: 1))
        other.leftViewMode = .always
        other.returnKeyType = .done
        other.delegate = self
        other.addAction(UIAction { [weak self] _ in self?.customChanged() }, for: .editingChanged)
        other.heightAnchor.constraint(equalToConstant: 44).isActive = true
        other.accessibilityIdentifier = "question-other"

        editor.font = Fonts.ui(.sans, 16)
        editor.textColor = Palette.text
        editor.backgroundColor = Palette.chip.withAlphaComponent(0.6)
        editor.layer.cornerRadius = 12
        editor.textContainerInset = UIEdgeInsets(top: 12, left: 8, bottom: 12, right: 8)
        editor.delegate = self
        editor.heightAnchor.constraint(equalToConstant: 140).isActive = true
        editor.accessibilityIdentifier = "question-editor"

        var backConfig = UIButton.Configuration.plain()
        backConfig.title = "Back"
        backConfig.baseForegroundColor = Palette.secondary
        back.configuration = backConfig
        back.addAction(UIAction { [weak self] _ in self?.go(-1) }, for: .touchUpInside)
        var nextConfig = UIButton.Configuration.prominentGlass()
        nextConfig.title = "Next"
        nextConfig.baseBackgroundColor = Palette.text
        nextConfig.baseForegroundColor = Palette.background
        nextConfig.cornerStyle = .capsule
        nextButton.configuration = nextConfig
        nextButton.accessibilityIdentifier = "question-next"
        nextButton.addAction(UIAction { [weak self] _ in self?.advance() }, for: .touchUpInside)
        var closeConfig = UIButton.Configuration.glass()
        closeConfig.image = UIImage(systemName: "xmark", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
        closeConfig.baseForegroundColor = Palette.secondary
        closeConfig.cornerStyle = .capsule
        close.configuration = closeConfig
        close.accessibilityLabel = "Close without answering"
        close.accessibilityIdentifier = "question-close"
        close.translatesAutoresizingMaskIntoConstraints = false
        close.addAction(UIAction { [weak self] _ in self?.dismissUnanswered() }, for: .touchUpInside)

        reason.font = Fonts.ui(.sans, 15)
        reason.textColor = Palette.secondary
        reason.numberOfLines = 0
        var linkConfig = UIButton.Configuration.plain()
        linkConfig.image = UIImage(systemName: "arrow.up.right.square", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
        linkConfig.imagePadding = 6
        linkConfig.imagePlacement = .trailing
        linkConfig.baseForegroundColor = Palette.accent
        linkConfig.contentInsets = .zero
        link.configuration = linkConfig
        link.contentHorizontalAlignment = .leading
        link.accessibilityIdentifier = "secret-link"
        link.addAction(UIAction { [weak self] _ in
            guard let self, let url = self.current?.secret?.url else { return }
            self.onOpenURL?(url)
        }, for: .touchUpInside)
        secretFields.axis = .vertical
        secretFields.spacing = 8
        secretNote.font = Fonts.ui(.sans, 12.5)
        secretNote.textColor = Palette.tertiary
        secretNote.numberOfLines = 0
        secretError.font = Fonts.ui(.sansMedium, 13)
        secretError.textColor = .systemRed
        secretError.numberOfLines = 0
        secretError.isHidden = true
        var declineConfig = UIButton.Configuration.plain()
        declineConfig.title = "Decline"
        declineConfig.baseForegroundColor = Palette.secondary
        decline.configuration = declineConfig
        decline.accessibilityIdentifier = "secret-decline"
        decline.addAction(UIAction { [weak self] _ in self?.declineSecret() }, for: .touchUpInside)
        var saveConfig = UIButton.Configuration.prominentGlass()
        saveConfig.title = "Save"
        saveConfig.image = UIImage(systemName: "lock.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .semibold))
        saveConfig.imagePadding = 6
        saveConfig.baseBackgroundColor = Palette.text
        saveConfig.baseForegroundColor = Palette.background
        saveConfig.cornerStyle = .capsule
        save.configuration = saveConfig
        save.accessibilityIdentifier = "secret-save"
        save.addAction(UIAction { [weak self] _ in self?.saveSecret() }, for: .touchUpInside)
        let secretButtons = UIStackView(arrangedSubviews: [decline, UIView(), save])
        secretButtons.axis = .horizontal
        for v in [reason, link, secretFields, secretNote, secretError, secretButtons] { secretBox.addArrangedSubview(v) }
        secretBox.axis = .vertical
        secretBox.spacing = 10
        secretBox.setCustomSpacing(14, after: link)
        secretBox.setCustomSpacing(12, after: secretFields)
        secretBox.isHidden = true

        let buttons = UIStackView(arrangedSubviews: [back, UIView(), nextButton])
        buttons.axis = .horizontal
        func clearOfClose(_ label: UILabel) -> UIView {
            let row = UIView()
            label.translatesAutoresizingMaskIntoConstraints = false
            row.addSubview(label)
            NSLayoutConstraint.activate([
                label.topAnchor.constraint(equalTo: row.topAnchor),
                label.leadingAnchor.constraint(equalTo: row.leadingAnchor),
                label.trailingAnchor.constraint(equalTo: row.trailingAnchor, constant: -36),
                label.bottomAnchor.constraint(equalTo: row.bottomAnchor),
            ])
            return row
        }
        let questionRow = clearOfClose(question)
        self.buttons = buttons
        let stack = UIStackView(arrangedSubviews: [clearOfClose(header), questionRow, options, other, editor, buttons, secretBox])
        stack.axis = .vertical
        stack.spacing = 10
        stack.setCustomSpacing(14, after: questionRow)
        stack.setCustomSpacing(14, after: other)
        stack.translatesAutoresizingMaskIntoConstraints = false
        card.contentView.addSubview(stack)
        card.contentView.addSubview(close)
        NSLayoutConstraint.activate([
            card.topAnchor.constraint(equalTo: topAnchor),
            card.leadingAnchor.constraint(equalTo: leadingAnchor),
            card.trailingAnchor.constraint(equalTo: trailingAnchor),
            card.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.topAnchor.constraint(equalTo: card.contentView.topAnchor, constant: 16),
            stack.leadingAnchor.constraint(equalTo: card.contentView.leadingAnchor, constant: 16),
            stack.trailingAnchor.constraint(equalTo: card.contentView.trailingAnchor, constant: -16),
            stack.bottomAnchor.constraint(equalTo: card.contentView.bottomAnchor, constant: -12),
            close.topAnchor.constraint(equalTo: card.contentView.topAnchor, constant: 8),
            close.trailingAnchor.constraint(equalTo: card.contentView.trailingAnchor, constant: -8),
            close.widthAnchor.constraint(equalToConstant: 36),
            close.heightAnchor.constraint(equalToConstant: 36),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func setGlassVisible(_ visible: Bool, animated: Bool) {
        Glass.setVisible(card, visible, animated: animated)
    }

    private var buttons = UIStackView()

    func configure(_ questions: [SessionChrome.Question]) {
        guard questions != items else { return }
        items = questions
        page = 0
        submitted = false
        saving = false
        picks = [:]
        custom = Dictionary(questions.map { ($0.id, $0.prefill ?? "") }, uniquingKeysWith: { first, _ in first })
        form = questions.lazy.compactMap(\.secret).first.map(SecretForm.init)
        render()
    }

    private var current: SessionChrome.Question? { items.indices.contains(page) ? items[page] : nil }

    private func render() {
        guard let q = current else { return }
        let secret = q.secret
        secretBox.isHidden = secret == nil
        for v: UIView in [options, other, editor, buttons] where secret != nil { v.isHidden = true }
        if let secret {
            renderSecret(secret)
            onHeightChange?()
            return
        }
        options.isHidden = false
        buttons.isHidden = false
        header.text = items.count > 1 ? "\(q.header.isEmpty ? "Question" : q.header) · \(page + 1) of \(items.count)" : (q.header.isEmpty ? "Question" : q.header)
        question.text = q.text
        options.arrangedSubviews.forEach { $0.removeFromSuperview() }
        let chosen = picks[q.id] ?? []
        for (i, option) in q.options.enumerated() {
            var c = UIButton.Configuration.plain()
            c.title = option
            c.image = UIImage(systemName: chosen.contains(option) ? (q.multiSelect ? "checkmark.square.fill" : "checkmark.circle.fill") : "\(i + 1).circle")
            c.imagePadding = 10
            c.baseForegroundColor = chosen.contains(option) ? Palette.accent : Palette.text
            c.contentInsets = NSDirectionalEdgeInsets(top: 11, leading: 12, bottom: 11, trailing: 12)
            c.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { a in
                var a = a
                a.font = Fonts.ui(.sansMedium, 16)
                return a
            }
            c.titleAlignment = .leading
            c.background.backgroundColor = chosen.contains(option) ? Palette.accent.withAlphaComponent(0.12) : Palette.chip.withAlphaComponent(0.55)
            c.background.cornerRadius = 14
            let b = UIButton(configuration: c)
            b.contentHorizontalAlignment = .leading
            b.accessibilityIdentifier = "question-option-\(i)"
            b.addAction(UIAction { [weak self] _ in self?.pick(option) }, for: .touchUpInside)
            options.addArrangedSubview(b)
        }
        other.isHidden = q.multiline
        editor.isHidden = !q.multiline
        other.text = custom[q.id]
        editor.text = custom[q.id]
        back.isHidden = page == 0
        var n = nextButton.configuration
        n?.title = page == items.count - 1 ? "Submit" : "Next"
        nextButton.configuration = n
        nextButton.isEnabled = answered(q)
        onHeightChange?()
    }

    private func answered(_ q: SessionChrome.Question) -> Bool {
        q.multiline || !(picks[q.id] ?? []).isEmpty || !(custom[q.id] ?? "").trimmingCharacters(in: .whitespaces).isEmpty
    }

    private func pick(_ option: String) {
        guard let q = current else { return }
        UISelectionFeedbackGenerator().selectionChanged()
        var set = picks[q.id] ?? []
        if q.multiSelect {
            if set.contains(option) { set.remove(option) } else { set.insert(option) }
        } else {
            set = [option]
        }
        picks[q.id] = set
        render()
        if !q.multiSelect {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.22) { [weak self] in self?.advance() }
        }
    }

    private func customChanged() {
        guard let q = current else { return }
        custom[q.id] = other.text
        nextButton.isEnabled = answered(q)
    }

    func textViewDidChange(_ textView: UITextView) {
        guard let q = current else { return }
        custom[q.id] = textView.text
        nextButton.isEnabled = answered(q)
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        if current?.secret != nil {
            let inputs = secretInputs()
            if let i = inputs.firstIndex(of: textField), i + 1 < inputs.count {
                inputs[i + 1].becomeFirstResponder()
            } else {
                saveSecret()
            }
            return true
        }
        advance()
        return true
    }

    private func go(_ delta: Int) {
        page = max(0, min(items.count - 1, page + delta))
        UIView.transition(with: card, duration: 0.2, options: [.transitionCrossDissolve, .allowUserInteraction]) { self.render() }
    }

    private var submitted = false

    private func advance() {
        guard !submitted, let q = current, answered(q) else { return }
        if page < items.count - 1 {
            go(1)
            return
        }
        let answers = items.map { q -> (questionId: String, labels: [String]) in
            var labels = q.options.filter { (picks[q.id] ?? []).contains($0) }
            if q.multiline {
                labels.append(custom[q.id] ?? "")
            } else if let c = custom[q.id]?.trimmingCharacters(in: .whitespaces), !c.isEmpty {
                labels.append(c)
            }
            return (q.id, labels)
        }
        submitted = true
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        onSubmit?(answers)
    }

    private func dismissUnanswered() {
        guard !submitted else { return }
        submitted = true
        form?.clear()
        onSubmit?([])
    }

    // MARK: Secret card

    private func renderSecret(_ secret: SessionChrome.Secret) {
        header.text = "Secret"
        question.text = secret.label
        reason.text = secret.reason
        link.isHidden = secret.url == nil
        var l = link.configuration
        l?.title = secret.url.map { "Open \($0.host ?? "link")" }
        link.configuration = l
        secretFields.arrangedSubviews.forEach { $0.removeFromSuperview() }
        for (i, field) in secret.fields.enumerated() {
            secretFields.addArrangedSubview(secretField(field, index: i, last: i == secret.fields.count - 1))
        }
        let kept = secret.forever ? "Kept on that device until you delete it." : "Deleted from that device after 24 hours."
        secretNote.text = "Sent only to \(secret.host ?? "the chat's device"). The agent gets a file path, never the value. \(kept)"
        secretError.isHidden = true
        updateSave()
    }

    private func secretField(_ field: SessionChrome.Secret.Field, index: Int, last: Bool) -> UIView {
        let title = UILabel()
        title.font = Fonts.ui(.sansMedium, 12.5)
        title.textColor = Palette.secondary
        title.text = field.optional ? "\(field.label) (optional)" : field.label
        let input = UITextField()
        input.placeholder = field.placeholder ?? (field.optional ? "Optional" : nil)
        input.font = Fonts.ui(.sans, 16)
        input.borderStyle = .none
        input.backgroundColor = Palette.chip.withAlphaComponent(0.6)
        input.layer.cornerRadius = 12
        input.leftView = UIView(frame: CGRect(x: 0, y: 0, width: 12, height: 1))
        input.leftViewMode = .always
        input.isSecureTextEntry = !field.visible
        input.textContentType = field.visible ? nil : .password
        input.autocorrectionType = .no
        input.autocapitalizationType = .none
        input.spellCheckingType = .no
        input.smartQuotesType = .no
        input.smartDashesType = .no
        input.smartInsertDeleteType = .no
        input.returnKeyType = last ? .done : .next
        input.tag = 1000 + index
        input.delegate = self
        input.accessibilityIdentifier = "secret-field-\(field.name)"
        input.heightAnchor.constraint(equalToConstant: 44).isActive = true
        let name = field.name
        input.addAction(UIAction { [weak self, weak input] _ in
            self?.form?.set(name, input?.text ?? "")
            self?.updateSave()
        }, for: .editingChanged)
        let box = UIStackView(arrangedSubviews: [title, input])
        box.axis = .vertical
        box.spacing = 4
        return box
    }

    private func updateSave() {
        save.isEnabled = !saving && !submitted && (form?.canSave ?? false)
        decline.isEnabled = !saving && !submitted
        var c = save.configuration
        c?.title = saving ? "Saving…" : "Save"
        c?.showsActivityIndicator = saving
        save.configuration = c
    }

    private func secretInputs() -> [UITextField] {
        secretFields.arrangedSubviews.compactMap { ($0 as? UIStackView)?.arrangedSubviews.last as? UITextField }
    }

    private func saveSecret() {
        guard !saving, !submitted, let form, form.canSave, let onSecret else { return }
        let values = form.payload
        saving = true
        secretError.isHidden = true
        updateSave()
        endEditing(true)
        Task { @MainActor [weak self] in
            do {
                try await onSecret(values)
                guard let self else { return }
                self.saving = false
                self.submitted = true
                self.form?.clear()
                self.secretInputs().forEach { $0.text = nil }
                UIImpactFeedbackGenerator(style: .medium).impactOccurred()
                self.updateSave()
            } catch {
                guard let self else { return }
                self.saving = false
                var message = CloudUI.errorMessage(error)
                if message.hasPrefix("AnswerSecretRequest: ") { message.removeFirst("AnswerSecretRequest: ".count) }
                self.secretError.text = "Couldn't save it. \(message)"
                self.secretError.isHidden = false
                self.updateSave()
                self.onHeightChange?()
            }
        }
    }

    private func declineSecret() {
        guard !saving, !submitted, let q = current, q.secret != nil else { return }
        submitted = true
        form?.clear()
        secretInputs().forEach { $0.text = nil }
        updateSave()
        onSubmit?([(q.id, ["Decline"])])
    }
}

final class QueuePanel: UIView {
    var onAction: ((String, QueueAction) -> Void)?
    private let card = Glass.surface(radius: 20)
    private let stack = UIStackView()
    private(set) var items: [SessionChrome.QueuedItem] = []

    override init(frame: CGRect) {
        super.init(frame: frame)
        card.translatesAutoresizingMaskIntoConstraints = false
        addSubview(card)
        stack.axis = .vertical
        stack.spacing = 0
        stack.translatesAutoresizingMaskIntoConstraints = false
        card.contentView.addSubview(stack)
        NSLayoutConstraint.activate([
            card.topAnchor.constraint(equalTo: topAnchor),
            card.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 10),
            card.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -10),
            card.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.topAnchor.constraint(equalTo: card.contentView.topAnchor, constant: 4),
            stack.leadingAnchor.constraint(equalTo: card.contentView.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: card.contentView.trailingAnchor),
            stack.bottomAnchor.constraint(equalTo: card.contentView.bottomAnchor, constant: -4),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func setGlassVisible(_ visible: Bool, animated: Bool) {
        Glass.setVisible(card, visible, animated: animated)
    }

    func configure(_ items: [SessionChrome.QueuedItem]) {
        guard items != self.items else { return }
        self.items = items
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        for (i, item) in items.prefix(3).enumerated() {
            stack.addArrangedSubview(row(item, index: i, count: items.count))
        }
        if items.count > 3 {
            let more = UILabel()
            more.text = "+\(items.count - 3) more queued"
            more.font = Fonts.ui(.sansMedium, 12.5)
            more.textColor = Palette.tertiary
            more.textAlignment = .center
            more.heightAnchor.constraint(equalToConstant: 24).isActive = true
            stack.addArrangedSubview(more)
        }
    }

    private func row(_ item: SessionChrome.QueuedItem, index: Int, count: Int) -> UIView {
        let v = UIView()
        v.heightAnchor.constraint(equalToConstant: 40).isActive = true
        let icon = UIImageView(image: UIImage(systemName: "clock", withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .medium)))
        icon.tintColor = Palette.tertiary
        let thumb = UIImageView(image: item.thumbnail)
        thumb.contentMode = .scaleAspectFill
        thumb.clipsToBounds = true
        thumb.layer.cornerRadius = 6
        thumb.isHidden = item.thumbnail == nil
        let label = FadingLabel()
        label.text = item.gate.map { "\($0) · \(item.text)" } ?? item.text
        label.font = Fonts.ui(.sans, 15)
        label.textColor = Palette.text
        var sendConfig = UIButton.Configuration.plain()
        sendConfig.image = UIImage(systemName: "arrow.up.circle.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 20, weight: .regular))
        sendConfig.baseForegroundColor = Palette.text
        let send = UIButton(configuration: sendConfig, primaryAction: UIAction { [weak self] _ in self?.onAction?(item.id, .sendNow) })
        send.accessibilityLabel = "Send"
        var moreConfig = UIButton.Configuration.plain()
        moreConfig.image = UIImage(systemName: "ellipsis", withConfiguration: UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold))
        moreConfig.baseForegroundColor = Palette.secondary
        let more = UIButton(configuration: moreConfig)
        more.accessibilityLabel = "More queue actions"
        more.showsMenuAsPrimaryAction = true
        more.menu = UIMenu(children: [
            UIAction(title: "Edit", image: UIImage(systemName: "pencil")) { [weak self] _ in self?.onAction?(item.id, .edit) },
            UIAction(title: "Move Up", image: UIImage(systemName: "arrow.up"), attributes: index == 0 ? .disabled : []) { [weak self] _ in self?.onAction?(item.id, .moveUp) },
            UIAction(title: "Move Down", image: UIImage(systemName: "arrow.down"), attributes: index == count - 1 ? .disabled : []) { [weak self] _ in self?.onAction?(item.id, .moveDown) },
            UIAction(title: "Remove", image: UIImage(systemName: "trash"), attributes: .destructive) { [weak self] _ in self?.onAction?(item.id, .remove) },
        ])
        for s in [icon, thumb, label, send, more] {
            s.translatesAutoresizingMaskIntoConstraints = false
            v.addSubview(s)
        }
        label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        label.setContentHuggingPriority(.defaultLow, for: .horizontal)
        for b in [send, more] {
            b.setContentCompressionResistancePriority(.required, for: .horizontal)
            b.setContentHuggingPriority(.required, for: .horizontal)
        }
        NSLayoutConstraint.activate([
            icon.leadingAnchor.constraint(equalTo: v.leadingAnchor, constant: 14),
            icon.centerYAnchor.constraint(equalTo: v.centerYAnchor),
            thumb.leadingAnchor.constraint(equalTo: icon.trailingAnchor, constant: 8),
            thumb.centerYAnchor.constraint(equalTo: v.centerYAnchor),
            thumb.widthAnchor.constraint(equalToConstant: item.thumbnail == nil ? 0 : 26),
            thumb.heightAnchor.constraint(equalToConstant: 26),
            label.leadingAnchor.constraint(equalTo: thumb.trailingAnchor, constant: item.thumbnail == nil ? 0 : 8),
            label.centerYAnchor.constraint(equalTo: v.centerYAnchor),
            label.trailingAnchor.constraint(lessThanOrEqualTo: send.leadingAnchor, constant: -4),
            send.trailingAnchor.constraint(equalTo: more.leadingAnchor),
            send.centerYAnchor.constraint(equalTo: v.centerYAnchor),
            more.trailingAnchor.constraint(equalTo: v.trailingAnchor, constant: -4),
            more.centerYAnchor.constraint(equalTo: v.centerYAnchor),
        ])
        return v
    }
}
