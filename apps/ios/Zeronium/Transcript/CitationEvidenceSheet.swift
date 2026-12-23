import SafariServices
import UIKit

struct CitationPayload: Decodable {
    struct Line: Decodable {
        let text: String
        let kind: String?
        let highlightStart: Int?
        let highlightEnd: Int?
    }

    struct Target: Decodable {
        let kind: String
        let path: String?
        let line: Int?
        let endLine: Int?
        let url: String?
        let title: String?
        let page: Int?
        let heading: String?
        let chatId: String?
    }

    let id: String
    let anchor: String?
    let kind: String?
    let label: String
    let meta: String?
    let added: Int?
    let removed: Int?
    let command: String?
    let lines: [Line]?
    let quote: String?
    let status: String?
    let target: Target?

    static func decode(from url: URL) -> CitationPayload? {
        guard url.scheme == "zeronium-cite" else { return nil }
        let raw = url.absoluteString.dropFirst("zeronium-cite:".count)
        var b64 = String(raw)
            .replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        let rem = b64.count % 4
        if rem != 0 {
            b64 += String(repeating: "=", count: 4 - rem)
        }
        guard let data = Data(base64Encoded: b64) else { return nil }
        return try? JSONDecoder().decode(CitationPayload.self, from: data)
    }
}

final class CitationEvidenceSheetController: UIViewController {
    private let citation: CitationPayload
    private let onOpenChat: ((String) -> Void)?
    private let onOpenURL: ((URL) -> Void)?

    init(
        citation: CitationPayload,
        onOpenChat: ((String) -> Void)? = nil,
        onOpenURL: ((URL) -> Void)? = nil
    ) {
        self.citation = citation
        self.onOpenChat = onOpenChat
        self.onOpenURL = onOpenURL
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .secondarySystemBackground

        let scroll = UIScrollView()
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)

        let stack = UIStackView()
        stack.axis = .vertical
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)

        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor),
            stack.topAnchor.constraint(equalTo: scroll.topAnchor, constant: 20),
            stack.leadingAnchor.constraint(equalTo: scroll.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: scroll.trailingAnchor, constant: -20),
            stack.bottomAnchor.constraint(equalTo: scroll.bottomAnchor, constant: -20),
            stack.widthAnchor.constraint(equalTo: scroll.widthAnchor, constant: -40),
        ])

        let card = UIView()
        card.backgroundColor = .tertiarySystemBackground
        card.layer.cornerRadius = 14
        card.layer.borderWidth = 1
        card.layer.borderColor = UIColor.separator.withAlphaComponent(0.45).cgColor
        card.translatesAutoresizingMaskIntoConstraints = false

        let cardStack = UIStackView()
        cardStack.axis = .vertical
        cardStack.spacing = 6
        cardStack.translatesAutoresizingMaskIntoConstraints = false
        card.addSubview(cardStack)
        NSLayoutConstraint.activate([
            cardStack.topAnchor.constraint(equalTo: card.topAnchor, constant: 14),
            cardStack.leadingAnchor.constraint(equalTo: card.leadingAnchor, constant: 14),
            cardStack.trailingAnchor.constraint(equalTo: card.trailingAnchor, constant: -14),
            cardStack.bottomAnchor.constraint(equalTo: card.bottomAnchor, constant: -14),
        ])

        if let command = citation.command, !command.isEmpty {
            let cmd = UILabel()
            cmd.font = .monospacedSystemFont(ofSize: 13.5, weight: .medium)
            cmd.textColor = .label
            cmd.numberOfLines = 0
            cmd.text = "$ \(command)"
            cardStack.addArrangedSubview(cmd)
        }

        let isMono = citation.kind == "edit" || citation.kind == "exec" || citation.kind == "read" || citation.kind == "toolOutput"
        let lines = citation.lines ?? []
        if !lines.isEmpty {
            for line in lines {
                let lbl = UILabel()
                lbl.numberOfLines = 0
                if citation.kind == "edit" {
                    lbl.font = .monospacedSystemFont(ofSize: 13, weight: .regular)
                    if line.kind == "add" {
                        lbl.text = "+  \(line.text)"
                        lbl.textColor = .systemGreen
                    } else if line.kind == "remove" {
                        lbl.text = "-  \(line.text)"
                        lbl.textColor = .systemRed.withAlphaComponent(0.75)
                    } else {
                        lbl.text = "   \(line.text)"
                        lbl.textColor = .secondaryLabel
                    }
                } else if isMono {
                    lbl.font = .monospacedSystemFont(ofSize: 13, weight: line.kind == "match" ? .medium : .regular)
                    lbl.textColor = line.kind == "match" ? .label : .secondaryLabel
                    lbl.text = line.text
                } else {
                    lbl.font = .preferredFont(forTextStyle: .callout)
                    lbl.textColor = line.kind == "match" ? .label : .secondaryLabel
                    lbl.text = line.text
                }
                cardStack.addArrangedSubview(lbl)
            }
        } else if let quote = citation.quote, !quote.isEmpty {
            let lbl = UILabel()
            lbl.font = .preferredFont(forTextStyle: .callout)
            lbl.textColor = .label
            lbl.numberOfLines = 0
            lbl.text = quote
            cardStack.addArrangedSubview(lbl)
        }

        stack.addArrangedSubview(card)

        let footer = UIStackView()
        footer.axis = .horizontal
        footer.alignment = .center
        footer.spacing = 10

        let titleLabel = UILabel()
        titleLabel.font = .preferredFont(forTextStyle: .subheadline)
        titleLabel.textColor = .secondaryLabel
        titleLabel.numberOfLines = 2
        titleLabel.text = citation.label
        footer.addArrangedSubview(titleLabel)

        if let added = citation.added {
            let add = UILabel()
            add.font = .monospacedSystemFont(ofSize: 12.5, weight: .medium)
            add.textColor = .systemGreen
            add.text = "+\(added)"
            add.setContentHuggingPriority(.required, for: .horizontal)
            footer.addArrangedSubview(add)
        }
        if let removed = citation.removed {
            let del = UILabel()
            del.font = .monospacedSystemFont(ofSize: 12.5, weight: .medium)
            del.textColor = .systemRed
            del.text = "-\(removed)"
            del.setContentHuggingPriority(.required, for: .horizontal)
            footer.addArrangedSubview(del)
        }
        if let meta = citation.meta, !meta.isEmpty {
            let m = UILabel()
            m.font = .preferredFont(forTextStyle: .subheadline)
            m.textColor = .tertiaryLabel
            m.text = meta
            m.setContentHuggingPriority(.required, for: .horizontal)
            footer.addArrangedSubview(m)
        }
        stack.addArrangedSubview(footer)

        if let target = citation.target {
            if let rawUrl = target.url, !rawUrl.isEmpty, let resolved = Self.urlWithTextFragment(rawUrl, quote: citation.quote) {
                var cfg = UIButton.Configuration.filled()
                cfg.title = "Open Source Page"
                cfg.cornerStyle = .large
                let btn = UIButton(configuration: cfg, primaryAction: UIAction { [weak self] _ in
                    guard let self else { return }
                    let open = self.onOpenURL
                    self.dismiss(animated: true) {
                        open?(resolved)
                    }
                })
                stack.addArrangedSubview(btn)
            } else if target.kind == "chat", let chatId = target.chatId, !chatId.isEmpty {
                var cfg = UIButton.Configuration.filled()
                cfg.title = "Open Chat"
                cfg.cornerStyle = .large
                let btn = UIButton(configuration: cfg, primaryAction: UIAction { [weak self] _ in
                    guard let self else { return }
                    let open = self.onOpenChat
                    self.dismiss(animated: true) {
                        open?(chatId)
                    }
                })
                stack.addArrangedSubview(btn)
            }
        }
    }

    private static func urlWithTextFragment(_ raw: String, quote: String?) -> URL? {
        guard let quote, !quote.isEmpty else { return URL(string: raw) }
        let trimmed = quote.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return URL(string: raw) }
        let snippet = String(trimmed.prefix(120))
        guard let encoded = snippet.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) else {
            return URL(string: raw)
        }
        let base = raw.split(separator: "#", maxSplits: 1).first.map(String.init) ?? raw
        return URL(string: "\(base)#:~:text=\(encoded)") ?? URL(string: raw)
    }
}
