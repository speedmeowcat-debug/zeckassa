// Кодировщик видео без ffmpeg: берёт кадры (JPEG/PNG) из stdin и пишет H.264 MP4 через AVFoundation.
// Формат входа: для каждого кадра 4 байта длины (big-endian), затем сами байты картинки.
// Сборка: swiftc -O motion/encode.swift -o motion/encode
// Запуск:  motion/encode out.mp4 60
import AVFoundation
import Foundation
import ImageIO

let args = CommandLine.arguments
guard args.count >= 2 else { FileHandle.standardError.write("usage: encode out.mp4 [fps]\n".data(using: .utf8)!); exit(2) }
let url = URL(fileURLWithPath: args[1])
try? FileManager.default.removeItem(at: url)
let fps = Int32(args.count > 2 ? args[2] : "60") ?? 60
let w = 1920, h = 1080

let writer = try AVAssetWriter(outputURL: url, fileType: .mp4)
let settings: [String: Any] = [
    AVVideoCodecKey: AVVideoCodecType.h264,
    AVVideoWidthKey: w,
    AVVideoHeightKey: h,
    AVVideoColorPropertiesKey: [
        AVVideoColorPrimariesKey: AVVideoColorPrimaries_ITU_R_709_2,
        AVVideoTransferFunctionKey: AVVideoTransferFunction_ITU_R_709_2,
        AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_709_2,
    ],
    AVVideoCompressionPropertiesKey: [
        AVVideoAverageBitRateKey: 16_000_000,
        AVVideoProfileLevelKey: AVVideoProfileLevelH264HighAutoLevel,
        AVVideoExpectedSourceFrameRateKey: fps,
        AVVideoMaxKeyFrameIntervalKey: Int(fps) * 2,
    ],
]
let input = AVAssetWriterInput(mediaType: .video, outputSettings: settings)
input.expectsMediaDataInRealTime = false
let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
    kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
    kCVPixelBufferWidthKey as String: w,
    kCVPixelBufferHeightKey as String: h,
])
writer.add(input)
writer.startWriting()
writer.startSession(atSourceTime: .zero)

let stdin = FileHandle.standardInput
func readExact(_ n: Int) -> Data? {
    var d = Data()
    while d.count < n {
        let c = stdin.readData(ofLength: n - d.count)
        if c.isEmpty { return nil }
        d.append(c)
    }
    return d
}

let space = CGColorSpace(name: CGColorSpace.sRGB)!
var frame: Int64 = 0
while let lenData = readExact(4) {
    let b = [UInt8](lenData)
    let len = Int(b[0]) << 24 | Int(b[1]) << 16 | Int(b[2]) << 8 | Int(b[3])
    guard let img = readExact(len),
          let src = CGImageSourceCreateWithData(img as CFData, nil),
          let cg = CGImageSourceCreateImageAtIndex(src, 0, nil) else { break }
    while !input.isReadyForMoreMediaData { usleep(500) }
    var pb: CVPixelBuffer?
    CVPixelBufferPoolCreatePixelBuffer(nil, adaptor.pixelBufferPool!, &pb)
    guard let buf = pb else { break }
    CVPixelBufferLockBaseAddress(buf, [])
    let ctx = CGContext(data: CVPixelBufferGetBaseAddress(buf), width: w, height: h, bitsPerComponent: 8,
                        bytesPerRow: CVPixelBufferGetBytesPerRow(buf), space: space,
                        bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)!
    ctx.draw(cg, in: CGRect(x: 0, y: 0, width: w, height: h))
    CVPixelBufferUnlockBaseAddress(buf, [])
    adaptor.append(buf, withPresentationTime: CMTime(value: frame, timescale: fps))
    frame += 1
}
input.markAsFinished()
let done = DispatchSemaphore(value: 0)
writer.finishWriting { done.signal() }
done.wait()
if writer.status != .completed {
    FileHandle.standardError.write("encode failed: \(String(describing: writer.error))\n".data(using: .utf8)!)
    exit(1)
}
print("encoded \(frame) frames → \(url.path)")
