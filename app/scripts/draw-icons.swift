// Draws icons/icon-source.png (app icon) and icons/tray.png (menu bar template).
// Usage: swift scripts/draw-icons.swift <out-dir>, then `npx tauri icon <out-dir>/icon-source.png`.
import AppKit

// Mac (outline) → PC (filled): the paddock glyph.
func glyph(_ ctx: CGContext, _ s: CGFloat, color: CGColor, accent: CGColor, ox: CGFloat, oy: CGFloat) {
    let w = s
    let box = w * 0.30, r = w * 0.06, lw = w * 0.055
    let y = oy + (w - box) / 2
    let mac = CGRect(x: ox + w * 0.08 + lw/2, y: y + lw/2, width: box - lw, height: box - lw)
    ctx.setStrokeColor(color); ctx.setLineWidth(lw)
    ctx.addPath(CGPath(roundedRect: mac, cornerWidth: r, cornerHeight: r, transform: nil)); ctx.strokePath()
    let pc = CGRect(x: ox + w * 0.62, y: y, width: box, height: box)
    ctx.setFillColor(accent)
    ctx.addPath(CGPath(roundedRect: pc, cornerWidth: r, cornerHeight: r, transform: nil)); ctx.fillPath()
    let ay = oy + w / 2
    let x0 = ox + w * 0.415, x1 = ox + w * 0.575
    ctx.setStrokeColor(color); ctx.setLineWidth(lw); ctx.setLineCap(.round); ctx.setLineJoin(.round)
    ctx.move(to: CGPoint(x: x0, y: ay)); ctx.addLine(to: CGPoint(x: x1, y: ay)); ctx.strokePath()
    let h = w * 0.06
    ctx.move(to: CGPoint(x: x1 - h, y: ay + h)); ctx.addLine(to: CGPoint(x: x1, y: ay)); ctx.addLine(to: CGPoint(x: x1 - h, y: ay - h)); ctx.strokePath()
}

func render(_ size: Int, _ path: String, _ draw: (CGContext, CGFloat) -> Void) {
    let cs = CGColorSpace(name: CGColorSpace.sRGB)!
    let ctx = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8, bytesPerRow: 0, space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    draw(ctx, CGFloat(size))
    let img = ctx.makeImage()!
    let rep = NSBitmapImageRep(cgImage: img)
    try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: path))
}

let out = CommandLine.arguments[1]
render(1024, out + "/icon-source.png") { ctx, s in
    // macOS icon grid: 824px body centered in 1024 with a soft shadow.
    let body = CGRect(x: 100, y: 100, width: 824, height: 824)
    ctx.setShadow(offset: CGSize(width: 0, height: -10), blur: 24, color: CGColor(red: 0, green: 0, blue: 0, alpha: 0.35))
    let p = CGPath(roundedRect: body, cornerWidth: 185, cornerHeight: 185, transform: nil)
    ctx.addPath(p); ctx.setFillColor(CGColor(red: 0x23/255, green: 0x2A/255, blue: 0x38/255, alpha: 1)); ctx.fillPath()
    ctx.setShadow(offset: .zero, blur: 0, color: nil)
    // subtle top light
    ctx.saveGState(); ctx.addPath(p); ctx.clip()
    let g = CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB)!, colors: [CGColor(red: 1, green: 1, blue: 1, alpha: 0.10), CGColor(red: 1, green: 1, blue: 1, alpha: 0)] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(g, start: CGPoint(x: 0, y: 924), end: CGPoint(x: 0, y: 500), options: [])
    ctx.restoreGState()
    glyph(ctx, 824 * 0.86, color: CGColor(red: 0.95, green: 0.96, blue: 0.98, alpha: 1), accent: CGColor(red: 0x1F/255, green: 0xB5/255, blue: 0xA3/255, alpha: 1), ox: 100 + 824 * 0.07, oy: 100 + 824 * 0.07)
}
// Menu bar template: black on transparent, 22pt @2x.
render(44, out + "/tray.png") { ctx, s in
    glyph(ctx, s * 1.04, color: CGColor(gray: 0, alpha: 1), accent: CGColor(gray: 0, alpha: 1), ox: -s * 0.02, oy: -s * 0.02)
}
