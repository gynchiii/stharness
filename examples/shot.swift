import AppKit
import CoreGraphics
import CoreText
import Foundation
import ImageIO
import UniformTypeIdentifiers

struct Span: Decodable {
    let text: String
    let fg: Int
    let bg: Int
    let bold: Bool
    let dim: Bool
    let italic: Bool
}

struct Scene: Decodable {
    let name: String
    let cols: Int
    let rows: Int
    let page: Int
    let cells: [[Span]]
}

let outW = 1608
let outH = 1496
let fontSize: CGFloat = 28.0
let lineHeight: CGFloat = 33.0

func comps(_ v: Int) -> (CGFloat, CGFloat, CGFloat) {
    let r = CGFloat((v >> 16) & 255) / 255.0
    let g = CGFloat((v >> 8) & 255) / 255.0
    let b = CGFloat(v & 255) / 255.0
    return (r, g, b)
}

func rgbColor(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat) -> CGColor {
    return CGColor(red: r, green: g, blue: b, alpha: 1.0)
}

func solidColor(_ v: Int) -> CGColor {
    let (r, g, b) = comps(v)
    return rgbColor(r, g, b)
}

func blendedColor(_ fg: Int, _ bg: Int, _ dim: Bool) -> CGColor {
    let (fr, fgC, fb) = comps(fg)
    let (br, bgC, bb) = comps(bg)
    if !dim {
        return rgbColor(fr, fgC, fb)
    }
    let t: CGFloat = 0.55
    return rgbColor(br + (fr - br) * t, bgC + (fgC - bgC) * t, bb + (fb - bb) * t)
}

let baseFont = CTFontCreateWithName("Menlo" as CFString, fontSize, nil)
var glyph: [UniChar] = [0x4d]
var glyphs: [CGGlyph] = [0]
var advance = CGSize.zero
_ = CTFontGetGlyphsForCharacters(baseFont, &glyph, &glyphs, 1)
CTFontGetAdvancesForGlyphs(baseFont, .horizontal, &glyphs, &advance, 1)
let cellW = CGFloat(advance.width)
let ascent = CTFontGetAscent(baseFont)
let descent = CTFontGetDescent(baseFont)
let fontHeight = ascent + descent
let yOffset = (lineHeight - fontHeight) / 2.0

let regularFont = NSFont(name: "Menlo", size: fontSize) ?? NSFont.monospacedSystemFont(ofSize: fontSize, weight: .regular)
let boldFont = NSFont(name: "Menlo-Bold", size: fontSize) ?? NSFontManager.shared.convert(regularFont, toHaveTrait: .boldFontMask)
let italicFont = NSFont(name: "Menlo-Italic", size: fontSize) ?? NSFontManager.shared.convert(regularFont, toHaveTrait: .italicFontMask)

func fillRect(_ ctx: CGContext, _ rect: CGRect, _ color: CGColor) {
    ctx.setShouldAntialias(false)
    ctx.setFillColor(color)
    ctx.fill(rect)
}

func drawGlyph(_ ctx: CGContext, _ ch: Character, _ font: NSFont, _ color: CGColor, at x: CGFloat, baseline y: CGFloat, cellWidth: CGFloat) {
    let attrs: [NSAttributedString.Key: Any] = [
        .font: font,
        .foregroundColor: NSColor(cgColor: color) ?? NSColor.white,
    ]
    let line = CTLineCreateWithAttributedString(NSAttributedString(string: String(ch), attributes: attrs))
    let lineW = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
    ctx.setShouldAntialias(true)
    ctx.setShouldSmoothFonts(false)
    ctx.textPosition = CGPoint(x: x + (cellWidth - lineW) / 2.0, y: y)
    CTLineDraw(line, ctx)
}

func renderScene(_ scene: Scene, outDir: String) {
    let space = CGColorSpace(name: CGColorSpace.sRGB)!
    let ctx = CGContext(
        data: nil,
        width: outW,
        height: outH,
        bitsPerComponent: 8,
        bytesPerRow: outW * 4,
        space: space,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
    )!

    fillRect(ctx, CGRect(x: 0, y: 0, width: outW, height: outH), solidColor(scene.page))

    let cols = scene.cols
    let rows = scene.rows
    let gridW = CGFloat(cols) * cellW
    let x0 = (CGFloat(outW) - gridW) / 2.0
    let topPad = (CGFloat(outH) - CGFloat(rows) * lineHeight) / 2.0

    func colX(_ col: Int) -> CGFloat {
        return round(x0 + CGFloat(col) * cellW)
    }
    func rowTop(_ row: Int) -> CGFloat {
        return round(topPad + CGFloat(row) * lineHeight)
    }
    func rowBot(_ row: Int) -> CGFloat {
        return round(topPad + CGFloat(row + 1) * lineHeight)
    }

    for (rowIndex, spans) in scene.cells.enumerated() where rowIndex < rows && rowIndex < scene.cells.count {
        let top = rowTop(rowIndex)
        let bottom = rowBot(rowIndex)
        let mid = round((top + bottom) / 2.0)
        var col = 0

        for span in spans {
            let count = span.text.count
            let left = colX(col)
            let right = colX(col + count)
            fillRect(
                ctx,
                CGRect(x: left, y: CGFloat(outH) - bottom, width: right - left, height: bottom - top),
                solidColor(span.bg)
            )
            col += count
        }

        let baselineY = CGFloat(outH) - top - yOffset - ascent
        col = 0
        for span in spans {
            let fg = blendedColor(span.fg, span.bg, span.dim)
            let font = spanFont(span)
            for ch in span.text {
                let left = colX(col)
                let right = colX(col + 1)
                let cellLeft = left
                let cellRight = right
                let cellWidth = cellRight - cellLeft
                if ch != " " {
                    switch ch.unicodeScalars.first?.value ?? 0 {
                    case 0x2580: // upper half block: foreground above, background below
                        fillRect(ctx, CGRect(x: left, y: CGFloat(outH) - mid, width: cellWidth, height: mid - top), fg)
                    case 0x2584: // lower half block
                        fillRect(ctx, CGRect(x: left, y: CGFloat(outH) - bottom, width: cellWidth, height: bottom - mid), fg)
                    case 0x2588: // full block
                        fillRect(ctx, CGRect(x: left, y: CGFloat(outH) - bottom, width: cellWidth, height: bottom - top), fg)
                    case 0x258c: // left half block
                        fillRect(ctx, CGRect(x: left, y: CGFloat(outH) - bottom, width: round((left + right) / 2.0) - left, height: bottom - top), fg)
                    case 0x2590: // right half block
                        let half = round((left + right) / 2.0)
                        fillRect(ctx, CGRect(x: half, y: CGFloat(outH) - bottom, width: right - half, height: bottom - top), fg)
                    default:
                        drawGlyph(ctx, ch, font, fg, at: cellLeft, baseline: baselineY, cellWidth: cellWidth)
                    }
                }
                col += 1
            }
        }
    }

    let image = ctx.makeImage()!
    let path = outDir + "/" + scene.name + ".png"
    let url = URL(fileURLWithPath: path) as CFURL
    guard let dest = CGImageDestinationCreateWithURL(url, UTType.png.identifier as CFString, 1, nil) else {
        fatalError("open \(path)")
    }
    CGImageDestinationAddImage(dest, image, nil)
    if !CGImageDestinationFinalize(dest) {
        fatalError("write \(path)")
    }
    let attrs = try? FileManager.default.attributesOfItem(atPath: path)
    let size = (attrs?[.size] as? Int) ?? 0
    print("wrote \(path) (\(size) bytes)")
}

func spanFont(_ span: Span) -> NSFont {
    if span.bold {
        return boldFont
    }
    if span.italic {
        return italicFont
    }
    return regularFont
}

let args = CommandLine.arguments
guard args.count >= 3 else {
    fatalError("usage: shot.swift <frames.json> <out-dir>")
}
let data = try Data(contentsOf: URL(fileURLWithPath: args[1]))
let scenes = try JSONDecoder().decode([Scene].self, from: data)
try FileManager.default.createDirectory(atPath: args[2], withIntermediateDirectories: true)
for scene in scenes {
    renderScene(scene, outDir: args[2])
}
