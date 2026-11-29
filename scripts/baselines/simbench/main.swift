// simbench: drive N booted iOS Simulators running FirstFrame and record, per simulator, every tap
// sent and every frame the simulator's screen produced (the main-screen IOSurface's seed changes,
// read through FBSimulatorControl's framebuffer, as iphone-sandbox's phoned counts frames), with the
// colour at the screen's centre. Touches go into each simulator's own HID port.
//
//   simbench --udids A,B --seconds 20 --rate 60 --scale 3 --out run.json
//
// Output JSON: {udid: {taps: [[t_ns, x_pt, "B"|"G"]], frames: [[t_ns, "R"|"G"|"B"|"?"]], tapErrors}}
// Times are host uptime nanoseconds (same clock for taps and frames).
import Foundation
import IOSurface
import FBControlCore
import FBSimulatorControl

let quiet: FBControlCoreLogger = FBControlCoreLoggerFactory.logger(toFileDescriptor: open("/dev/null", O_WRONLY), closeOnEndOfFile: false)
func now() -> UInt64 { DispatchTime.now().uptimeNanoseconds }

var args: [String: String] = [:]
var it = CommandLine.arguments.dropFirst().makeIterator()
while let k = it.next() { if k.hasPrefix("--"), let v = it.next() { args[String(k.dropFirst(2))] = v } }
let udids = (args["udids"] ?? "").split(separator: ",").map(String.init)
let seconds = Double(args["seconds"] ?? "20")!
let rate = Double(args["rate"] ?? "60")!
let scale = Double(args["scale"] ?? "3")!
let outPath = args["out"] ?? "simbench.json"
guard !udids.isEmpty else { FileHandle.standardError.write("need --udids\n".data(using: .utf8)!); exit(2) }

final class Recorder: NSObject, FBFramebufferConsumer {
  let q: DispatchQueue
  var surface: IOSurface?
  var lastSeed: UInt32 = 0
  var frames: [(UInt64, String)] = []
  var recording = false
  var timer: DispatchSourceTimer?
  init(_ udid: String) { q = DispatchQueue(label: "simbench.\(udid)", qos: .userInteractive) }

  func color(_ s: IOSurface) -> String {
    s.lock(options: .readOnly, seed: nil); defer { s.unlock(options: .readOnly, seed: nil) }
    guard s.bytesPerElement == 4 else { return "?" }
    let p = s.baseAddress.assumingMemoryBound(to: UInt8.self) + (s.height / 2) * s.bytesPerRow + (s.width / 2) * 4
    let b = p[0], g = p[1], r = p[2]   // BGRA
    if r > 200 && g < 60 && b < 60 { return "R" }
    if g > 200 && r < 60 && b < 60 { return "G" }
    if b > 200 && r < 60 && g < 60 { return "B" }
    return "?"
  }
  // on q
  func check() {
    guard let s = surface, s.seed != lastSeed else { return }
    lastSeed = s.seed
    let t = now()
    if recording { frames.append((t, color(s))) }
  }
  func didChange(_ surface: IOSurface?) { self.surface = surface; check() }
  func didReceiveDamageRect() { check() }
  func startPolling() {   // backstop for missed damage callbacks: 1 ms poll of the seed
    let t = DispatchSource.makeTimerSource(queue: q)
    t.schedule(deadline: .now(), repeating: .milliseconds(1), leeway: .microseconds(200))
    t.setEventHandler { [weak self] in self?.check() }
    t.resume(); timer = t
  }
}

struct Tap { let t: UInt64; let x: Double; let c: String }

@MainActor func run() async throws -> [String: Any] {
  try FBSimulatorControlFrameworkLoader.essentialFrameworks.loadPrivateFrameworks(quiet)
  try FBSimulatorControlFrameworkLoader.xcodeFrameworks.loadPrivateFrameworks(quiet)
  let control = try FBSimulatorControl.withConfiguration(FBSimulatorControlConfiguration(deviceSetPath: nil, logger: quiet, reporter: nil))
  var sims: [FBSimulator] = []
  for u in udids {
    guard let s = control.set.allSimulators.first(where: { $0.udid == u }) else { throw NSError(domain: "simbench", code: 1, userInfo: [NSLocalizedDescriptionKey: "no simulator \(u)"]) }
    sims.append(s)
  }
  var recs: [Recorder] = [], fbs: [FBFramebuffer] = [], hids: [FBSimulatorHID] = []
  for s in sims {
    let r = Recorder(s.udid)
    let fb = try FBFramebuffer.mainScreenSurface(for: s, logger: quiet)
    let surf = fb.attach(r, on: r.q)
    r.q.sync { r.surface = surf; r.lastSeed = surf?.seed ?? 0 }
    r.startPolling()
    recs.append(r); fbs.append(fb)
    hids.append(try await s.connectToHID())
  }
  // Screen size in points, from the framebuffer.
  let w = Double(recs[0].q.sync { recs[0].surface?.width ?? 1206 }) / scale
  let h = Double(recs[0].q.sync { recs[0].surface?.height ?? 2622 }) / scale
  for r in recs { r.q.sync { r.recording = true } }
  let start = now(), end = start + UInt64(seconds * 1e9), period = UInt64(1e9 / rate)
  var tapLog = Array(repeating: [Tap](), count: sims.count)
  var errors = Array(repeating: 0, count: sims.count)
  await withTaskGroup(of: (Int, [Tap], Int).self) { g in
    for i in 0..<sims.count {
      let hid = hids[i]
      g.addTask {
        var taps: [Tap] = [], errs = 0, next = start + UInt64.random(in: 0..<period)
        while true {
          let t0 = now()
          if t0 >= end { break }
          if next > t0 { try? await Task.sleep(nanoseconds: next - t0) }
          next += period
          let x = Double.random(in: 0.05...0.95) * w
          let t = now()
          do {
            try await hid.send(event: .tapAt(x: x, y: h / 2), logger: quiet)
            taps.append(Tap(t: t, x: x, c: x < w / 2 ? "B" : "G"))
          } catch { errs += 1 }
          if now() > next + period * 4 { next = now() }   // behind: don't burst to catch up
        }
        return (i, taps, errs)
      }
    }
    for await (i, taps, errs) in g { tapLog[i] = taps; errors[i] = errs }
  }
  try? await Task.sleep(nanoseconds: 300_000_000)   // let the last taps' frames land
  var out: [String: Any] = ["start_ns": start, "end_ns": end, "rate": rate, "seconds": seconds, "points": [w, h]]
  for (i, r) in recs.enumerated() {
    let frames = r.q.sync { () -> [(UInt64, String)] in r.recording = false; return r.frames }
    r.timer?.cancel(); fbs[i].detach(r)
    out[sims[i].udid] = [
      "taps": tapLog[i].map { [$0.t, $0.x, $0.c] as [Any] },
      "frames": frames.map { [$0.0, $0.1] as [Any] },
      "tapErrors": errors[i],
    ]
  }
  return out
}

Task { @MainActor in
  do {
    let out = try await run()
    let data = try JSONSerialization.data(withJSONObject: out)
    try data.write(to: URL(fileURLWithPath: outPath))
    exit(0)
  } catch {
    FileHandle.standardError.write("simbench: \(error)\n".data(using: .utf8)!); exit(1)
  }
}
RunLoop.main.run()
