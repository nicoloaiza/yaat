// Genera assets/icon.png (1024x1024) con la Y de yaat:
// fondo azul-petróleo (#0D0F14), Y en ámbar con gradiente y el diamante
// de las sugerencias IA como marca inferior. Uso: swift scripts/make-icon.swift

import CoreGraphics
import ImageIO
import Foundation
import UniformTypeIdentifiers

let S: CGFloat = 1024
let cs = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(
    data: nil, width: Int(S), height: Int(S), bitsPerComponent: 8,
    bytesPerRow: 0, space: cs,
    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
)!

// ---- fondo: gradiente vertical azul-petróleo (#0E1017 → #080A0F)
let bg = CGGradient(
    colorsSpace: cs,
    colors: [
        CGColor(red: 0.058, green: 0.066, blue: 0.092, alpha: 1),
        CGColor(red: 0.030, green: 0.037, blue: 0.058, alpha: 1),
    ] as CFArray,
    locations: [0, 1]
)!
ctx.drawLinearGradient(
    bg,
    start: CGPoint(x: 0, y: S),
    end: CGPoint(x: 0, y: 0),
    options: []
)

// ---- glow sutil detrás de la Y
let glow = CGGradient(
    colorsSpace: cs,
    colors: [
        CGColor(red: 0.98, green: 0.72, blue: 0.30, alpha: 0.10),
        CGColor(red: 0.98, green: 0.72, blue: 0.30, alpha: 0.0),
    ] as CFArray,
    locations: [0, 1]
)!
ctx.drawRadialGradient(
    glow,
    startCenter: CGPoint(x: S / 2, y: S * 0.55),
    startRadius: 0,
    endCenter: CGPoint(x: S / 2, y: S * 0.55),
    endRadius: S * 0.42,
    options: []
)

// ---- la Y: tres barras gruesas (brazos + tallo) rellenas con gradiente
func bar(_ p: CGMutablePath, _ x1: CGFloat, _ y1: CGFloat, _ x2: CGFloat, _ y2: CGFloat, w: CGFloat) {
    let dx = x2 - x1, dy = y2 - y1
    let len = (dx * dx + dy * dy).squareRoot()
    let nx = -dy / len * w / 2, ny = dx / len * w / 2
    p.move(to: CGPoint(x: x1 + nx, y: y1 + ny))
    p.addLine(to: CGPoint(x: x2 + nx, y: y2 + ny))
    p.addLine(to: CGPoint(x: x2 - nx, y: y2 - ny))
    p.addLine(to: CGPoint(x: x1 - nx, y: y1 - ny))
    p.closeSubpath()
}

let yPath = CGMutablePath()
let w: CGFloat = 88
bar(yPath, 296, 712, 512, 486, w: w) // brazo izquierdo
bar(yPath, 728, 712, 512, 486, w: w) // brazo derecho
bar(yPath, 512, 486, 512, 292, w: w) // tallo

ctx.saveGState()
ctx.addPath(yPath)
ctx.clip()
let amber = CGGradient(
    colorsSpace: cs,
    colors: [
        CGColor(red: 0.99, green: 0.78, blue: 0.36, alpha: 1),
        CGColor(red: 0.95, green: 0.55, blue: 0.16, alpha: 1),
    ] as CFArray,
    locations: [0, 1]
)!
ctx.drawLinearGradient(
    amber,
    start: CGPoint(x: 0, y: 740),
    end: CGPoint(x: 0, y: 260),
    options: []
)
ctx.restoreGState()

// ---- diamante ◆ bajo la Y (la marca de las sugerencias IA de yaat)
ctx.setFillColor(CGColor(red: 0.98, green: 0.72, blue: 0.30, alpha: 0.95))
ctx.move(to: CGPoint(x: 512, y: 208))
ctx.addLine(to: CGPoint(x: 512 + 38, y: 170))
ctx.addLine(to: CGPoint(x: 512, y: 132))
ctx.addLine(to: CGPoint(x: 512 - 38, y: 170))
ctx.closePath()
ctx.drawPath(using: .fill)

// ---- exportar PNG
let img = ctx.makeImage()!
let out = URL(fileURLWithPath: "assets/icon.png")
try? FileManager.default.createDirectory(
    at: out.deletingLastPathComponent(), withIntermediateDirectories: true)
let dest = CGImageDestinationCreateWithURL(
    out as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(dest, img, nil)
CGImageDestinationFinalize(dest)
print("icon.png listo (\(Int(S))x\(Int(S)))")
