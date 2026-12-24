import AppKit
import UniformTypeIdentifiers

/// The images in the rich text on `pb`, as `[{name, type, data}]` (base64) for the web client. Notes,
/// TextEdit and Mail copy text with images as RTFD, which WebKit does not hand to a page: a paste
/// there has only a U+FFFC mark per image. `text` is what the page was pasted; nothing is returned
/// unless the pasteboard holds the same, so a page cannot read the pasteboard on its own.
func pastedImages(_ pb: NSPasteboard, text: String) -> [[String: String]] {
    // WebKit may change line ends and non-breaking spaces.
    func words(_ s: String) -> [Substring] { s.split(whereSeparator: \.isWhitespace) }
    guard text.contains("\u{FFFC}"), let plain = pb.string(forType: .string), words(plain) == words(text)
    else { return [] }
    var rich: NSAttributedString?
    for type in [NSPasteboard.PasteboardType.rtfd, NSPasteboard.PasteboardType("NeXT RTFD pasteboard type")] {
        if let d = pb.data(forType: type) { rich = NSAttributedString(rtfd: d, documentAttributes: nil) }
        if rich != nil { break }
    }
    guard let rich = rich else { return [] }
    var out: [[String: String]] = []
    rich.enumerateAttribute(.attachment, in: NSRange(location: 0, length: rich.length)) { value, _, _ in
        guard let a = value as? NSTextAttachment else { return }
        let file = a.fileWrapper
        let name = file?.preferredFilename ?? "Pasted image.png"
        let type = UTType(filenameExtension: (name as NSString).pathExtension)?.preferredMIMEType ?? ""
        let data = file?.regularFileContents
        // What the agent takes as an image goes as it is; TIFF, HEIC and the like become PNG.
        if let data = data, ["image/png", "image/jpeg", "image/gif", "image/webp"].contains(type) {
            out.append(["name": name, "type": type, "data": data.base64EncodedString()])
        } else if let image = data.flatMap(NSImage.init(data:)) ?? a.image, let tiff = image.tiffRepresentation,
                  let png = NSBitmapImageRep(data: tiff)?.representation(using: .png, properties: [:]) {
            let stem = (name as NSString).deletingPathExtension
            out.append(["name": stem + ".png", "type": "image/png", "data": png.base64EncodedString()])
        }
    }
    return out
}
