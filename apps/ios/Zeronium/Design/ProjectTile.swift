import UIKit

/// What a project's picture is drawn from, as desktop's tile: its own picture (its
/// repository's app icon, `ProjectArtwork`), else its emoji on its hue, else its tile.
struct ProjectLook: Hashable {
    var id: String?
    var tile: TruchetTile
    var emoji: String?
    /// `ProjectArtwork`'s revision for this project when the look was taken.
    var art = 0

    init(id: String?, tile: TruchetTile, emoji: String?) {
        self.id = id
        self.tile = tile
        self.emoji = emoji?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty
        self.art = id.map { ProjectArtwork.shared.revision($0) } ?? 0
    }
}

private extension String {
    var nilIfEmpty: String? { isEmpty ? nil : self }
}

enum ProjectTile {
    private struct CacheKey: Hashable {
        let tile: TruchetTile
        let sidePx: Int
        let scalePx: Int
    }

    private struct LookKey: Hashable {
        let look: ProjectLook
        let sidePx: Int
        let scalePx: Int
    }

    private static var cache: [CacheKey: UIImage] = [:]
    private static var looks: [LookKey: UIImage] = [:]
    private static let cacheCap = 256

    /// A project's picture: its own artwork, else its emoji, else its Truchet tile.
    static func image(look: ProjectLook, side: CGFloat = 14) -> UIImage {
        let artwork = look.id.flatMap { ProjectArtwork.shared.image($0) }
        guard artwork != nil || look.emoji != nil else { return image(tile: look.tile, side: side) }
        let scale = UITraitCollection.current.displayScale > 0 ? UITraitCollection.current.displayScale : 3
        let key = LookKey(look: look, sidePx: Int((side * 10).rounded()), scalePx: Int((scale * 10).rounded()))
        if let hit = looks[key] { return hit }
        let format = UIGraphicsImageRendererFormat()
        format.scale = scale
        let rect = CGRect(x: 0, y: 0, width: side, height: side)
        let img = UIGraphicsImageRenderer(size: rect.size, format: format).image { _ in
            UIBezierPath(roundedRect: rect, cornerRadius: max(3, side * 0.24)).addClip()
            if let artwork {
                let k = min(side / artwork.size.width, side / artwork.size.height)
                let size = CGSize(width: artwork.size.width * k, height: artwork.size.height * k)
                artwork.draw(in: CGRect(x: (side - size.width) / 2, y: (side - size.height) / 2, width: size.width, height: size.height))
            } else if let emoji = look.emoji {
                UIColor(white: 0.5, alpha: 0.16).setFill()
                UIRectFill(rect)
                UIColor(hex: look.tile.primary).withAlphaComponent(0.22).setFill()
                UIRectFillUsingBlendMode(rect, .normal)
                let text = NSAttributedString(string: emoji, attributes: [.font: UIFont.systemFont(ofSize: side * 0.8)])
                let bounds = text.boundingRect(with: rect.size, options: [.usesLineFragmentOrigin], context: nil)
                text.draw(at: CGPoint(x: (side - bounds.width) / 2, y: (side - bounds.height) / 2))
            }
        }.withRenderingMode(.alwaysOriginal)
        if looks.count >= cacheCap { looks.removeAll(keepingCapacity: true) }
        looks[key] = img
        return img
    }

    static func image(tile: TruchetTile, side: CGFloat = 14) -> UIImage {
        let scale = UITraitCollection.current.displayScale > 0 ? UITraitCollection.current.displayScale : 3
        let key = CacheKey(
            tile: tile,
            sidePx: Int((side * 10).rounded()),
            scalePx: Int((scale * 10).rounded())
        )
        if let hit = cache[key] {
            return hit
        }
        let format = UIGraphicsImageRendererFormat()
        format.scale = scale
        let radius = max(3, side * 0.24)
        let img = UIGraphicsImageRenderer(size: CGSize(width: side, height: side), format: format).image { ctx in
            let rect = CGRect(x: 0, y: 0, width: side, height: side)
            let clip = UIBezierPath(roundedRect: rect, cornerRadius: radius)
            clip.addClip()

            UIColor(hex: tile.bg).setFill()
            ctx.fill(rect)

            let primary = UIColor(hex: tile.primary)
            let secondary = UIColor(hex: tile.secondary)
            let cell = side / 3
            let r = cell / 2
            let strokeWidth = cell * 0.28

            for cy in 0..<3 {
                for cx in 0..<3 {
                    let idx = cy * 3 + cx
                    let flip = ((tile.mask >> idx) & 1) != 0
                    let left = CGFloat(cx) * cell
                    let top = CGFloat(cy) * cell
                    let right = left + cell
                    let bottom = top + cell
                    let path = UIBezierPath()
                    if flip {
                        path.addArc(withCenter: CGPoint(x: right, y: top), radius: r, startAngle: .pi / 2, endAngle: .pi, clockwise: true)
                        path.move(to: CGPoint(x: left, y: bottom - r))
                        path.addArc(withCenter: CGPoint(x: left, y: bottom), radius: r, startAngle: 1.5 * .pi, endAngle: 2 * .pi, clockwise: true)
                    } else {
                        path.addArc(withCenter: CGPoint(x: left, y: top), radius: r, startAngle: 0, endAngle: .pi / 2, clockwise: true)
                        path.move(to: CGPoint(x: right - r, y: bottom))
                        path.addArc(withCenter: CGPoint(x: right, y: bottom), radius: r, startAngle: .pi, endAngle: 1.5 * .pi, clockwise: true)
                    }
                    path.lineWidth = strokeWidth
                    path.lineCapStyle = .butt
                    ((cx + cy) & 1 == 0 ? primary : secondary).setStroke()
                    path.stroke()
                }
            }
        }.withRenderingMode(.alwaysOriginal)

        if cache.count >= cacheCap {
            cache.removeAll(keepingCapacity: true)
        }
        cache[key] = img
        return img
    }
}

enum BranchIcon {
    static let image: UIImage? = UIImage(named: "tool-git-branch")

    static func sized(_ side: CGFloat = 13) -> UIImage? {
        guard let image else { return nil }
        return UIGraphicsImageRenderer(size: CGSize(width: side, height: side)).image { _ in
            image.draw(in: CGRect(x: 0, y: 0, width: side, height: side))
        }.withRenderingMode(.alwaysTemplate)
    }
}
