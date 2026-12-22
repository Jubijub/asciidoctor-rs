// Draws the first pages of PDF files as PNG images, with macOS's PDFKit:
//     swift scripts/pdf-to-png.swift SCALE MAX_PAGES FILE.pdf...
// writes FILE-1.png, FILE-2.png... next to each, cut below their content (without the footer).
import AppKit
import PDFKit

let arguments = CommandLine.arguments
let scale = CGFloat(Double(arguments[1])!)
let most = Int(arguments[2])!
for file in arguments[3...] {
    let url = URL(fileURLWithPath: file)
    guard let document = PDFDocument(url: url) else {
        fatalError("cannot read \(file)")
    }
    for number in 0..<min(most, document.pageCount) {
        let page = document.page(at: number)!
        let box = page.bounds(for: .mediaBox)
        let bitmap = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: Int(box.width * scale),
            pixelsHigh: Int(box.height * scale), bitsPerSample: 8, samplesPerPixel: 4,
            hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0,
            bitsPerPixel: 0)!
        let context = NSGraphicsContext(bitmapImageRep: bitmap)!
        context.cgContext.setFillColor(.white)
        context.cgContext.fill(CGRect(x: 0, y: 0, width: bitmap.pixelsWide, height: bitmap.pixelsHigh))
        context.cgContext.scaleBy(x: scale, y: scale)
        page.draw(with: .mediaBox, to: context.cgContext)
        context.flushGraphics()
        // the last row with something on it, above the footer
        let footer = Int((box.height - 50) * scale)
        let bytes = bitmap.bitmapData!
        var end = 0
        for row in 0..<footer {
            let start = bytes + row * bitmap.bytesPerRow
            if (0..<bitmap.pixelsWide * 4).contains(where: { start[$0] < 250 }) {
                end = row
            }
        }
        let height = min(end + Int(20 * scale), bitmap.pixelsHigh)
        let cut = bitmap.cgImage!.cropping(
            to: CGRect(x: 0, y: 0, width: bitmap.pixelsWide, height: height))!
        let png = NSBitmapImageRep(cgImage: cut).representation(using: .png, properties: [:])!
        try! png.write(to: URL(fileURLWithPath: "\(url.deletingPathExtension().path)-\(number + 1).png"))
    }
}
