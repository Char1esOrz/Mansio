// Draws Mansio's app icon: the lit doorway of a Roman waystation with a pair of ears,
// a terminal prompt inside for a face.
// Usage: swift scripts/make-icon.swift <output.png>   (1024×1024)

import AppKit
import CoreGraphics

let output = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icon.png"
let size = 1024
let space = CGColorSpaceCreateDeviceRGB()
guard let context = CGContext(
    data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0,
    space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
) else { fatalError("no context") }

func color(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(
        red: CGFloat((hex >> 16) & 0xff) / 255, green: CGFloat((hex >> 8) & 0xff) / 255,
        blue: CGFloat(hex & 0xff) / 255, alpha: alpha)
}

let wall: UInt32 = 0xb5532f
let light: UInt32 = 0xffdca8
let ring: UInt32 = 0x7d3319
let ink: UInt32 = 0x3a1a0e

// macOS icon grid: an 824-point rounded square centred in 1024, with a soft shadow.
let inset: CGFloat = 100
let tile = CGRect(x: inset, y: inset, width: CGFloat(size) - 2 * inset, height: CGFloat(size) - 2 * inset)
let tilePath = CGPath(roundedRect: tile, cornerWidth: 185, cornerHeight: 185, transform: nil)

context.saveGState()
context.setShadow(offset: CGSize(width: 0, height: -12), blur: 28, color: color(0x000000, 0.4))
context.addPath(tilePath)
context.setFillColor(color(wall))
context.fillPath()
context.restoreGState()

// Everything else is clipped to the tile: the doorway runs off its bottom edge.
context.addPath(tilePath)
context.clip()

// From here on, draw on a 136-unit design grid with the origin at the tile's top left and y down.
let unit: CGFloat = 136
context.translateBy(x: tile.minX, y: tile.maxY)
context.scaleBy(x: tile.width / unit, y: -tile.height / unit)

let centre: CGFloat = 68
let springLine: CGFloat = 76
let doorRadius: CGFloat = 28
let ringWidth: CGFloat = 6
let ringRadius = doorRadius + 6 + ringWidth / 2
let outerRadius = ringRadius + ringWidth / 2

/// A point on the circle of the arch, `degrees` from its top towards the left (`side` 1) or right (-1).
func onArch(_ degrees: CGFloat, _ radius: CGFloat, _ side: CGFloat) -> CGPoint {
    let angle = degrees * .pi / 180
    return CGPoint(x: centre - side * radius * sin(angle), y: springLine - radius * cos(angle))
}

func between(_ from: CGPoint, _ to: CGPoint, _ share: CGFloat) -> CGPoint {
    CGPoint(x: from.x + (to.x - from.x) * share, y: from.y + (to.y - from.y) * share)
}

/// A round-headed opening of the given radius, from below the tile's bottom edge up to the spring line.
func opening(_ radius: CGFloat, closed: Bool) -> CGPath {
    let path = CGMutablePath()
    path.move(to: CGPoint(x: centre - radius, y: unit + 6))
    path.addLine(to: CGPoint(x: centre - radius, y: springLine))
    path.addArc(center: CGPoint(x: centre, y: springLine), radius: radius, startAngle: .pi, endAngle: 0, clockwise: false)
    path.addLine(to: CGPoint(x: centre + radius, y: unit + 6))
    if closed { path.closeSubpath() }
    return path
}

context.setLineJoin(.round)

// The ears: two triangles with rounded tips, their bases hidden under the arch ring.
for side: CGFloat in [1, -1] {
    let inner = onArch(22, outerRadius - 1.5, side)
    let outer = onArch(58, outerRadius - 1.5, side)
    let tip = onArch(44, outerRadius + 26, side)
    let ear = CGMutablePath()
    ear.move(to: inner)
    ear.addLine(to: between(tip, inner, 0.4))
    ear.addQuadCurve(to: between(tip, outer, 0.4), control: tip)
    ear.addLine(to: outer)
    ear.closeSubpath()
    context.addPath(ear)
    context.setFillColor(color(ring))
    context.setStrokeColor(color(ring))
    context.setLineWidth(4)
    context.drawPath(using: .fillStroke)
}

// The lit doorway.
context.addPath(opening(doorRadius, closed: true))
context.setFillColor(color(light))
context.fillPath()

// The arch ring around it.
context.addPath(opening(ringRadius, closed: false))
context.setLineWidth(ringWidth)
context.setStrokeColor(color(ring))
context.strokePath()

// The prompt: a chevron and an underscore cursor.
context.setLineCap(.round)
context.setLineWidth(7)
context.setStrokeColor(color(ink))
context.move(to: CGPoint(x: 51, y: springLine + 4))
context.addLine(to: CGPoint(x: 63, y: springLine + 14))
context.addLine(to: CGPoint(x: 51, y: springLine + 24))
context.move(to: CGPoint(x: 70, y: springLine + 25))
context.addLine(to: CGPoint(x: 85, y: springLine + 25))
context.strokePath()

guard let image = context.makeImage() else { fatalError("no image") }
let bitmap = NSBitmapImageRep(cgImage: image)
guard let png = bitmap.representation(using: .png, properties: [:]) else { fatalError("no png") }
try png.write(to: URL(fileURLWithPath: output))
print("wrote \(output)")
