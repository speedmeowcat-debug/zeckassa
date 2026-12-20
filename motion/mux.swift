// Кладёт звук на готовое видео: видео копируется как есть, звук кодируется в AAC.
// Сборка: swiftc -O motion/mux.swift -o motion/mux
// Запуск:  motion/mux video.mp4 voiceover.wav final.mp4
import AVFoundation
import Foundation

let a = CommandLine.arguments
guard a.count == 4 else { FileHandle.standardError.write("usage: mux video.mp4 audio.wav out.mp4\n".data(using: .utf8)!); exit(2) }
let video = AVURLAsset(url: URL(fileURLWithPath: a[1]))
let audio = AVURLAsset(url: URL(fileURLWithPath: a[2]))
let out = URL(fileURLWithPath: a[3])
try? FileManager.default.removeItem(at: out)

let vTrack = try await video.loadTracks(withMediaType: .video).first!
let aTrack = try await audio.loadTracks(withMediaType: .audio).first!
let duration = try await video.load(.duration)
let vFormat = try await vTrack.load(.formatDescriptions).first!

let vReader = try AVAssetReader(asset: video)
let vOut = AVAssetReaderTrackOutput(track: vTrack, outputSettings: nil)
vReader.add(vOut)
let aReader = try AVAssetReader(asset: audio)
aReader.timeRange = CMTimeRange(start: .zero, duration: duration)
let aOut = AVAssetReaderTrackOutput(track: aTrack, outputSettings: [AVFormatIDKey: kAudioFormatLinearPCM])
aReader.add(aOut)

let writer = try AVAssetWriter(outputURL: out, fileType: .mp4)
let vIn = AVAssetWriterInput(mediaType: .video, outputSettings: nil, sourceFormatHint: vFormat)
let aIn = AVAssetWriterInput(mediaType: .audio, outputSettings: [
    AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: 48000, AVNumberOfChannelsKey: 2, AVEncoderBitRateKey: 192_000,
])
vIn.expectsMediaDataInRealTime = false
aIn.expectsMediaDataInRealTime = false
writer.add(vIn); writer.add(aIn)
vReader.startReading(); aReader.startReading()
writer.startWriting()
writer.startSession(atSourceTime: .zero)

let group = DispatchGroup()
func pump(_ input: AVAssetWriterInput, _ output: AVAssetReaderTrackOutput, _ label: String) {
    group.enter()
    let q = DispatchQueue(label: label)
    input.requestMediaDataWhenReady(on: q) {
        while input.isReadyForMoreMediaData {
            if let sb = output.copyNextSampleBuffer() { input.append(sb) } else { input.markAsFinished(); group.leave(); return }
        }
    }
}
pump(vIn, vOut, "video")
pump(aIn, aOut, "audio")
await withCheckedContinuation { c in group.notify(queue: .global()) { c.resume() } }
await writer.finishWriting()
if writer.status != .completed {
    FileHandle.standardError.write("mux failed: \(String(describing: writer.error))\n".data(using: .utf8)!)
    exit(1)
}
print("готово: \(out.path)")
