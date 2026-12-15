import UIKit

enum Palette {
    static func dynamic(_ light: UInt32, _ dark: UInt32, alpha: CGFloat = 1) -> UIColor {
        let lightColor = UIColor(hex: light, alpha: alpha)
        let darkColor = UIColor(hex: dark, alpha: alpha)
        return UIColor { traits in
            traits.userInterfaceStyle == .dark ? darkColor : lightColor
        }
    }

    static let background = dynamic(0xF3F3F5, 0x060606)
    static let rowActive = dual(UIColor(white: 1, alpha: 0.9), UIColor(white: 1, alpha: 0.06))
    static let elevated = dynamic(0xFFFFFF, 0x111113)
    static let text = dynamic(0x27272C, 0xE8E8EA)
    static let secondary = dynamic(0x62626A, 0xA9A9AE)
    static let tertiary = dynamic(0x97979F, 0x6B6B72)
    static let hairline = dynamic(0xE2E2E6, 0x1E1E22)
    static let accent = dynamic(0x5B43E8, 0x8B7CF6)
    static let controlFill = dynamic(0x27272C, 0xE8E8EA, alpha: 0.075)
    static let accentSoft = dynamic(0x5B43E8, 0x8B7CF6, alpha: 0.12)
    static let danger = dynamic(0xDC2626, 0xF87171)
    static let success = dynamic(0x15803D, 0x34D399)
    static let warning = dynamic(0xA16207, 0xFACC15)
    static let userBubble = dynamic(0xFFFFFF, 0x19191C)
    static let codeBackground = dynamic(0xFAFAFB, 0x0B0B0D)
    static let codeBorder = dynamic(0xE4E4E8, 0x1F1F23)
    static let chip = dynamic(0xE7E7EB, 0x1C1C20)

    static let projectDots: [UIColor] = [
        dynamic(0x475569, 0x94A3B8), dynamic(0x2563EB, 0x93C5FD), dynamic(0x7C3AED, 0xC4B5FD),
        dynamic(0xBE123C, 0xFDA4AF), dynamic(0xA16207, 0xFCD34D), dynamic(0x047857, 0x6EE7B7),
        dynamic(0x0F766E, 0x5EEAD4), dynamic(0xC2410C, 0xFDBA74),
    ]

    static let subline = dynamic(0x62626A, 0xA9A9AE, alpha: 0.5)

    static func dual(_ light: UIColor, _ dark: UIColor) -> UIColor {
        UIColor { $0.userInterfaceStyle == .dark ? dark : light }
    }

    private static let inlineCodeTextColor = dynamic(0x3F3F46, 0xDCDCE0)
    private static let inlineCodeBackgroundColor = dynamic(0xE9E9ED, 0x1A1A1E)
    private static let codeTextColor = dynamic(0x303035, 0xE8E8EA)
    private static let quoteBarColor = dynamic(0x5B43E8, 0x8B7CF6, alpha: 0.45)
    private static let tableBorderColor = dynamic(0xE2E2E6, 0x232327)
    private static let tableHeaderBackgroundColor = dynamic(0xF3F3F5, 0x121215)
    private static let syntaxKeywordColor = dynamic(0x5B43E8, 0x8B7CF6)
    private static let syntaxStringColor = dynamic(0x15803D, 0x34D399)
    private static let syntaxCommentColor = dynamic(0x6B7280, 0x92929A)
    private static let syntaxNumberColor = dynamic(0xA16207, 0xFACC15)
    private static let syntaxFunctionColor = dynamic(0x2563EB, 0x60A5FA)
    private static let syntaxTypeColor = dynamic(0x7E22CE, 0xC084FC)
    private static let syntaxVariableColor = dynamic(0x303035, 0xE8E8EA)
    private static let syntaxPropertyColor = dynamic(0x0E7490, 0x22D3EE)
    private static let syntaxOperatorColor = dynamic(0x52525B, 0xA1A1AA)
    private static let syntaxTagColor = dynamic(0xBE185D, 0xF472B6)
    private static let syntaxAttributeColor = dynamic(0xB91C1C, 0xF87171)
    private static let textFaintColor = dynamic(0x797981, 0x85858A)
    private static let textSoftColor = dynamic(0x303035, 0xE8E8EA, alpha: 0.85)
    private static let toolRailColor = dual(UIColor(white: 0, alpha: 0.162), UIColor(white: 1, alpha: 0.12))
    private static let toolBadgeColor = dual(UIColor(white: 0, alpha: 0.06), UIColor(white: 1, alpha: 0.06))
    private static let toolWellColor = dual(UIColor(white: 1, alpha: 0.16), UIColor(white: 0, alpha: 0.16))
    private static let agentCardColor = dual(UIColor(white: 0, alpha: 0.03), UIColor(white: 1, alpha: 0.03))
    private static let agentCardBorderColor = dual(UIColor(white: 0, alpha: 0.0945), UIColor(white: 1, alpha: 0.07))
    private static let agentTileColor = dual(UIColor(white: 0, alpha: 0.08), UIColor(white: 1, alpha: 0.08))
    private static let diffAddWashColor = dynamic(0x15803D, 0x34D399, alpha: 0.055)
    private static let diffDelWashColor = dynamic(0xDC2626, 0xF87171, alpha: 0.055)
    private static let diffAddBarColor = dynamic(0x15803D, 0x34D399, alpha: 0.55)
    private static let diffDelBarColor = dynamic(0xDC2626, 0xF87171, alpha: 0.55)
    private static let diffHunkColor = dual(UIColor(hex: 0x5B43E8, alpha: 0.07), UIColor(hex: 0x8B7CF6, alpha: 0.08))
    private static let dangerWashColor = dual(UIColor(hex: 0xDC2626, alpha: 0.08), UIColor(hex: 0xF87171, alpha: 0.12))
    private static let dangerSoftColor = dynamic(0xB91C1C, 0xFCA5A5)

    private struct ResolvedKey: Hashable {
        let role: ColorRole
        let dark: Bool
    }

    private static let resolvedLock = NSLock()
    nonisolated(unsafe) private static var resolved: [ResolvedKey: CGColor] = [:]

    /// `color(role)` resolved for the current trait collection, cached: text
    /// drawing asks for a colour per run per redraw, and most roles would
    /// otherwise resolve a dynamic UIColor each time.
    static func cgColor(_ role: ColorRole) -> CGColor {
        let traits = UITraitCollection.current
        let key = ResolvedKey(role: role, dark: traits.userInterfaceStyle == .dark)
        resolvedLock.lock()
        if let hit = resolved[key] {
            resolvedLock.unlock()
            return hit
        }
        resolvedLock.unlock()
        let cg = color(role).resolvedColor(with: traits).cgColor
        resolvedLock.lock()
        resolved[key] = cg
        resolvedLock.unlock()
        return cg
    }

    static func color(_ role: ColorRole) -> UIColor {
        switch role {
        case .text: text
        case .textSecondary: secondary
        case .textTertiary: tertiary
        case .link, .accent: accent
        case .danger: danger
        case .success: success
        case .warning: warning
        case .inlineCodeText: inlineCodeTextColor
        case .inlineCodeBackground: inlineCodeBackgroundColor
        case .codeText: codeTextColor
        case .codeBackground: codeBackground
        case .codeBorder: codeBorder
        case .quoteBar: quoteBarColor
        case .rule: hairline
        case .tableBorder: tableBorderColor
        case .tableHeaderBackground: tableHeaderBackgroundColor
        case .userBubble: userBubble
        case .chipBackground: chip
        case .syntaxKeyword: syntaxKeywordColor
        case .syntaxString: syntaxStringColor
        case .syntaxComment: syntaxCommentColor
        case .syntaxNumber, .syntaxConstant: syntaxNumberColor
        case .syntaxFunction: syntaxFunctionColor
        case .syntaxType: syntaxTypeColor
        case .syntaxVariable: syntaxVariableColor
        case .syntaxProperty, .syntaxEscape: syntaxPropertyColor
        case .syntaxOperator, .syntaxPunctuation: syntaxOperatorColor
        case .syntaxTag: syntaxTagColor
        case .syntaxAttribute: syntaxAttributeColor
        case .textFaint: textFaintColor
        case .textSoft: textSoftColor
        case .toolRail: toolRailColor
        case .toolBadge: toolBadgeColor
        case .toolWell: toolWellColor
        case .agentCard: agentCardColor
        case .agentCardBorder: agentCardBorderColor
        case .agentTile: agentTileColor
        case .diffAddWash: diffAddWashColor
        case .diffDelWash: diffDelWashColor
        case .diffAddBar: diffAddBarColor
        case .diffDelBar: diffDelBarColor
        case .diffHunk: diffHunkColor
        case .dangerWash: dangerWashColor
        case .dangerSoft: dangerSoftColor
        }
    }
}

extension UIColor {
    convenience init(hex: UInt32, alpha: CGFloat = 1) {
        self.init(
            red: CGFloat((hex >> 16) & 0xFF) / 255,
            green: CGFloat((hex >> 8) & 0xFF) / 255,
            blue: CGFloat(hex & 0xFF) / 255,
            alpha: alpha
        )
    }
}

enum TypeScale {
    static var factor: CGFloat {
        min(1.6, max(0.85, UIFontMetrics(forTextStyle: .body).scaledValue(for: 17) / 17))
    }

    static func size(_ base: CGFloat) -> CGFloat { (base * factor).rounded(.toNearestOrAwayFromZero) }
}
