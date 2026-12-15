import CoreText
import UIKit

final class RowModel: @unchecked Sendable {
    let display: RowDisplay
    let lines: [CTLine?]
    let runsByLayer: [[Int]]
    let boxesByLayer: [[Int]]
    let glyphsByLayer: [[Int]]
    private let mathFonts: [UInt8: CTFont]
    let fadesByLayer: [[(fade: Int, runs: [Int])]]
    private let fadedRun: Set<Int>

    private static let fgFromContextKey = NSAttributedString.Key(kCTForegroundColorFromContextAttributeName as String)

    init(display: RowDisplay, fonts: StyleFonts) {
        self.display = display
        let text = display.text as NSString
        let fontTable = fonts.snapshot()
        var lines: [CTLine?] = []
        lines.reserveCapacity(display.runs.count)
        let layers = display.scrollers.count + 1
        var runs = Array(repeating: [Int](), count: layers)
        var boxes = Array(repeating: [Int](), count: layers)
        for (i, run) in display.runs.enumerated() {
            let range = NSRange(location: Int(run.start), length: Int(run.len))
            if range.location + range.length <= text.length, let font = fontTable[run.style] {
                let s = NSAttributedString(string: text.substring(with: range), attributes: [
                    .font: font.font,
                    .ligature: font.ligatures ? 1 : 0,
                    Self.fgFromContextKey: true,
                ])
                lines.append(CTLineCreateWithAttributedString(s))
            } else {
                lines.append(nil)
            }
            runs[run.scroller.map { Int($0) + 1 } ?? 0].append(i)
        }
        for (i, box) in display.boxes.enumerated() {
            boxes[box.scroller.map { Int($0) + 1 } ?? 0].append(i)
        }
        var glyphs = Array(repeating: [Int](), count: layers)
        var mathFonts: [UInt8: CTFont] = [:]
        var unknown = Set<UInt8>()
        for (i, g) in display.glyphs.enumerated() {
            glyphs[g.scroller.map { Int($0) + 1 } ?? 0].append(i)
            if mathFonts[g.font] == nil, !unknown.contains(g.font) {
                if let font = Fonts.mathFont(g.font) { mathFonts[g.font] = font } else { unknown.insert(g.font) }
            }
        }
        self.glyphsByLayer = glyphs
        self.mathFonts = mathFonts
        var fades = Array(repeating: [(fade: Int, runs: [Int])](), count: layers)
        var faded = Set<Int>()
        for (fi, f) in display.fades.enumerated() {
            let layer = f.scroller.map { Int($0) + 1 } ?? 0
            let masked = runs[layer].filter { i in
                let r = display.runs[i]
                guard !faded.contains(i), r.baseline > f.y, r.baseline <= f.y + f.h + 0.5 else { return false }
                return f.edge == .bottom || r.x < f.x + f.w
            }
            faded.formUnion(masked)
            fades[layer].append((fi, masked))
        }
        self.lines = lines
        self.runsByLayer = runs
        self.boxesByLayer = boxes
        self.fadesByLayer = fades
        self.fadedRun = faded
    }

    private static let ramp = CGGradient(colorSpace: CGColorSpaceCreateDeviceGray(), colorComponents: [0, 0, 0, 1], locations: [0, 1], count: 2)!
    private static let rampBottom = CGGradient(colorSpace: CGColorSpaceCreateDeviceGray(), colorComponents: [0, 0, 0, 0.92], locations: [0, 1], count: 2)!

    private func drawRunFlipped(_ i: Int, _ line: CTLine, in ctx: CGContext, hairline: CGFloat, lastColor: inout ColorRole?) {
        let run = display.runs[i]
        if lastColor != run.color {
            ctx.setFillColor(Palette.color(run.color).cgColor)
            lastColor = run.color
        }
        ctx.textPosition = CGPoint(x: CGFloat(run.x), y: -CGFloat(run.baseline))
        CTLineDraw(line, ctx)
        if run.decoration != .none {
            let y = run.decoration == .underline ? CGFloat(run.baseline) + 2 : CGFloat(run.baseline) - 5
            let h = max(hairline, 1)
            ctx.fill(CGRect(x: CGFloat(run.x), y: -(y + h), width: CGFloat(run.width), height: h))
        }
    }

    private func drawGlyphs(layer: Int, in ctx: CGContext, clipRect: CGRect?, pass: Pass) {
        let indices = glyphsByLayer[layer]
        guard !indices.isEmpty else { return }
        var batchFontId: UInt8 = 0
        var batchSize: Float = 0
        var batchColor: ColorRole = .text
        var glyphBuf: [CGGlyph] = []
        var posBuf: [CGPoint] = []

        func flush() {
            guard !glyphBuf.isEmpty, let font = mathFonts[batchFontId] else {
                glyphBuf.removeAll(keepingCapacity: true)
                posBuf.removeAll(keepingCapacity: true)
                return
            }
            let scale = CGFloat(batchSize) / Fonts.mathReferenceSize
            if scale > 0 {
                ctx.saveGState()
                ctx.setFillColor(Palette.color(batchColor).cgColor)
                ctx.scaleBy(x: scale, y: -scale)
                ctx.textMatrix = .identity
                ctx.textPosition = .zero
                CTFontDrawGlyphs(font, &glyphBuf, &posBuf, glyphBuf.count, ctx)
                ctx.restoreGState()
            }
            glyphBuf.removeAll(keepingCapacity: true)
            posBuf.removeAll(keepingCapacity: true)
        }

        for i in indices {
            let g = display.glyphs[i]
            switch pass {
            case .all: break
            case let .settled(from): if g.start >= from { continue }
            case let .fresh(from): if g.start < from { continue }
            }
            if let clipRect {
                let margin = max(48, CGFloat(g.size) * 3)
                let gx = CGFloat(g.x), gy = CGFloat(g.y)
                if gy < clipRect.minY - margin || gy > clipRect.maxY + margin
                    || gx < clipRect.minX - margin || gx > clipRect.maxX + margin
                {
                    continue
                }
            }
            let scale = CGFloat(g.size) / Fonts.mathReferenceSize
            guard scale > 0 else { continue }
            if !glyphBuf.isEmpty && (g.font != batchFontId || g.size != batchSize || g.color != batchColor) {
                flush()
            }
            if glyphBuf.isEmpty {
                batchFontId = g.font
                batchSize = g.size
                batchColor = g.color
            }
            glyphBuf.append(CGGlyph(g.glyph))
            posBuf.append(CGPoint(x: CGFloat(g.x) / scale, y: -CGFloat(g.y) / scale))
        }
        flush()
    }

    func drawRuns(in rect: CGRect, color: UIColor, ctx: CGContext, traits: UITraitCollection) {
        traits.performAsCurrent {
            ctx.saveGState()
            ctx.clip(to: rect)
            ctx.scaleBy(x: 1, y: -1)
            ctx.textMatrix = .identity
            ctx.setFillColor(color.cgColor)
            for i in runsByLayer[0] {
                guard let line = lines[i] else { continue }
                let r = display.runs[i]
                let baseline = CGFloat(r.baseline)
                guard baseline > rect.minY, baseline <= rect.maxY + 2, CGFloat(r.x) < rect.maxX else { continue }
                ctx.textPosition = CGPoint(x: CGFloat(r.x), y: -baseline)
                CTLineDraw(line, ctx)
            }
            ctx.restoreGState()
        }
    }

    private func drawFades(layer: Int, in ctx: CGContext, clipRect: CGRect?, hairline: CGFloat) {
        for (fi, runs) in fadesByLayer[layer] where !runs.isEmpty {
            let f = display.fades[fi]
            let rect = CGRect(x: CGFloat(f.x), y: CGFloat(f.y), width: CGFloat(f.w), height: CGFloat(f.h))
            if let clipRect, rect.maxY < clipRect.minY - 60 || rect.minY > clipRect.maxY + 60 {
                continue
            }
            ctx.saveGState()
            if f.edge == .trailing {
                ctx.clip(to: CGRect(x: -100_000, y: rect.minY - 40, width: 100_000 + rect.maxX, height: rect.height + 80))
            }
            ctx.beginTransparencyLayer(auxiliaryInfo: nil)
            ctx.saveGState()
            ctx.scaleBy(x: 1, y: -1)
            ctx.textMatrix = .identity
            var lastColor: ColorRole?
            for i in runs {
                if let line = lines[i] {
                    drawRunFlipped(i, line, in: ctx, hairline: hairline, lastColor: &lastColor)
                }
            }
            ctx.restoreGState()
            ctx.setBlendMode(.destinationOut)
            switch f.edge {
            case .trailing:
                ctx.saveGState()
                ctx.clip(to: CGRect(x: rect.minX, y: rect.minY - 40, width: rect.width, height: rect.height + 80))
                ctx.drawLinearGradient(Self.ramp, start: CGPoint(x: rect.minX, y: 0), end: CGPoint(x: rect.maxX, y: 0), options: [])
                ctx.restoreGState()
            case .bottom:
                ctx.saveGState()
                ctx.clip(to: CGRect(x: rect.minX - 40, y: rect.minY, width: rect.width + 80, height: rect.height + 40))
                ctx.drawLinearGradient(Self.rampBottom, start: CGPoint(x: 0, y: rect.minY), end: CGPoint(x: 0, y: rect.maxY), options: [.drawsAfterEndLocation])
                ctx.restoreGState()
            }
            ctx.endTransparencyLayer()
            ctx.restoreGState()
        }
    }

    enum Pass: Equatable {
        case all
        case settled(veilFrom: UInt32)
        case fresh(veilFrom: UInt32)
    }

    func draw(layer: Int, in ctx: CGContext, clipRect: CGRect? = nil, traits: UITraitCollection, hairline: CGFloat, pass: Pass = .all) {
        traits.performAsCurrent {
            for i in boxesByLayer[layer] {
                let b = display.boxes[i]
                switch pass {
                case .all: break
                case let .settled(from): if let start = b.start, start >= from { continue }
                case let .fresh(from): guard let start = b.start, start >= from else { continue }
                }
                let rect = CGRect(x: CGFloat(b.x), y: CGFloat(b.y), width: CGFloat(b.w), height: CGFloat(b.h))
                if let clipRect,
                   rect.maxY < clipRect.minY - 2 || rect.minY > clipRect.maxY + 2
                   || rect.maxX < clipRect.minX - 2 || rect.minX > clipRect.maxX + 2
                {
                    continue
                }
                let color = Palette.color(b.color).cgColor
                switch b.style {
                case .fill:
                    let path = CGPath(roundedRect: rect, cornerWidth: CGFloat(b.radius), cornerHeight: CGFloat(b.radius), transform: nil)
                    ctx.setFillColor(color)
                    ctx.addPath(path)
                    ctx.fillPath()
                case .hairline:
                    let inset = rect.insetBy(dx: hairline / 2, dy: hairline / 2)
                    let r = max(0, CGFloat(b.radius) - hairline / 2)
                    ctx.setStrokeColor(color)
                    ctx.setLineWidth(hairline)
                    ctx.addPath(CGPath(roundedRect: inset, cornerWidth: r, cornerHeight: r, transform: nil))
                    ctx.strokePath()
                }
            }
            let layerRuns = runsByLayer[layer]
            if !layerRuns.isEmpty {
                ctx.saveGState()
                ctx.scaleBy(x: 1, y: -1)
                ctx.textMatrix = .identity
                var lastColor: ColorRole?
                for i in layerRuns {
                    guard let line = lines[i], !fadedRun.contains(i) else { continue }
                    let run = display.runs[i]
                    if let clipRect {
                        let baseline = CGFloat(run.baseline)
                        if baseline < clipRect.minY - 40 || baseline > clipRect.maxY + 96
                            || CGFloat(run.x) > clipRect.maxX + 16
                            || CGFloat(run.x + run.width) < clipRect.minX - 16
                        {
                            continue
                        }
                    }
                    var clip: CGRect?
                    switch pass {
                    case .all:
                        break
                    case let .settled(from):
                        if run.start >= from { continue }
                        if run.start + run.len > from {
                            let dx = CTLineGetOffsetForStringIndex(line, CFIndex(from - run.start), nil)
                            clip = CGRect(x: CGFloat(run.x), y: -CGFloat(run.baseline) - 10_000, width: dx, height: 20_000)
                        }
                    case let .fresh(from):
                        if run.start + run.len <= from { continue }
                        if run.start < from {
                            let dx = CTLineGetOffsetForStringIndex(line, CFIndex(from - run.start), nil)
                            clip = CGRect(x: CGFloat(run.x) + dx, y: -CGFloat(run.baseline) - 10_000, width: 10_000, height: 20_000)
                        }
                    }
                    if let clip {
                        ctx.saveGState()
                        ctx.clip(to: clip)
                        drawRunFlipped(i, line, in: ctx, hairline: hairline, lastColor: &lastColor)
                        ctx.restoreGState()
                        lastColor = nil
                    } else {
                        drawRunFlipped(i, line, in: ctx, hairline: hairline, lastColor: &lastColor)
                    }
                }
                ctx.restoreGState()
            }
            drawGlyphs(layer: layer, in: ctx, clipRect: clipRect, pass: pass)
            if case .fresh = pass {} else { drawFades(layer: layer, in: ctx, clipRect: clipRect, hairline: hairline) }
        }
    }
}

final class StyleFonts: @unchecked Sendable {
    struct Entry {
        let font: CTFont
        let ligatures: Bool
    }

    private let lock = NSLock()
    private var fonts: [UInt16: Entry] = [:]
    private(set) var count = 0

    func update(_ styles: [StyleDesc]) {
        lock.lock()
        defer { lock.unlock() }
        for s in styles where fonts[s.id] == nil {
            fonts[s.id] = Entry(font: Fonts.ctFont(s.face, size: s.size), ligatures: s.ligatures)
        }
        count = fonts.count
    }

    func snapshot() -> [UInt16: Entry] {
        lock.lock()
        defer { lock.unlock() }
        return fonts
    }

    func font(_ id: UInt16) -> Entry? {
        lock.lock()
        defer { lock.unlock() }
        return fonts[id]
    }
}
