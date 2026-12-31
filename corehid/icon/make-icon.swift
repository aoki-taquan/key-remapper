// Draws the helper's icon (a keycap with a swap arrow) and writes icon_<size>.png files into the directory
// given as the first argument. make-icon.sh turns them into AppIcon.icns. Run it only to change the icon:
// the .icns is committed, so building key-remapper does not need this.
import AppKit

let outDir = CommandLine.arguments[1]

func draw(_ px: Int) -> Data {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: px, pixelsHigh: px, bitsPerSample: 8, samplesPerPixel: 4,
                               hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let s = CGFloat(px) / 1024
    let ctx = NSGraphicsContext.current!.cgContext
    ctx.scaleBy(x: s, y: s)

    // Background: the rounded square of a macOS app icon (824 pt inside a 1024 canvas)
    let bg = NSBezierPath(roundedRect: NSRect(x: 100, y: 100, width: 824, height: 824), xRadius: 185, yRadius: 185)
    NSGradient(colors: [NSColor(srgbRed: 0.20, green: 0.24, blue: 0.36, alpha: 1),
                        NSColor(srgbRed: 0.09, green: 0.11, blue: 0.18, alpha: 1)])!.draw(in: bg, angle: -90)

    // Keycap: a darker skirt with the lighter top face sitting above it
    let skirt = NSBezierPath(roundedRect: NSRect(x: 252, y: 236, width: 520, height: 520), xRadius: 92, yRadius: 92)
    NSColor(srgbRed: 0.62, green: 0.66, blue: 0.74, alpha: 1).setFill()
    skirt.fill()
    let top = NSBezierPath(roundedRect: NSRect(x: 276, y: 300, width: 472, height: 440), xRadius: 76, yRadius: 76)
    NSGradient(colors: [NSColor(srgbRed: 1.00, green: 1.00, blue: 1.00, alpha: 1),
                        NSColor(srgbRed: 0.90, green: 0.92, blue: 0.96, alpha: 1)])!.draw(in: top, angle: -90)

    // Two arrows pointing opposite ways: one key standing in for another
    let ink = NSColor(srgbRed: 0.16, green: 0.36, blue: 0.86, alpha: 1)
    ink.setStroke()
    ink.setFill()
    func arrow(y: CGFloat, from x0: CGFloat, to x1: CGFloat) {
        let dir: CGFloat = x1 > x0 ? 1 : -1
        let shaft = NSBezierPath()
        shaft.lineWidth = 38
        shaft.lineCapStyle = .round
        shaft.move(to: NSPoint(x: x0, y: y))
        shaft.line(to: NSPoint(x: x1 - dir * 40, y: y))
        shaft.stroke()
        let head = NSBezierPath()
        head.move(to: NSPoint(x: x1 + dir * 18, y: y))
        head.line(to: NSPoint(x: x1 - dir * 62, y: y + 62))
        head.line(to: NSPoint(x: x1 - dir * 62, y: y - 62))
        head.close()
        head.lineJoinStyle = .round
        head.lineWidth = 16
        head.fill()
        head.stroke()
    }
    arrow(y: 584, from: 372, to: 640)
    arrow(y: 456, from: 652, to: 384)

    NSGraphicsContext.restoreGraphicsState()
    return rep.representation(using: .png, properties: [:])!
}

for px in [16, 32, 64, 128, 256, 512, 1024] {
    try! draw(px).write(to: URL(fileURLWithPath: "\(outDir)/icon_\(px).png"))
}
