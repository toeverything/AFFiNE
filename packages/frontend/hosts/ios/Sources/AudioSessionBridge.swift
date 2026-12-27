import AVFoundation
import Foundation

private func affineAudioSessionTrampoline(_ active: Bool, _ userData: UnsafeMutableRawPointer?) {
  guard let userData else {
    return
  }
  Unmanaged<AudioSessionBridge>.fromOpaque(userData).takeUnretainedValue().playbackActivityChanged(active)
}

/// Holds the `.playback` audio session only while the Rust audio engine holds the output device.
///
/// The Rust engine owns every playback state. The bridge activates the session when playback
/// starts. It deactivates the session with `.notifyOthersOnDeactivation` after the engine released
/// the device. Interruptions, lost output routes, media server resets, and moves to the background
/// pause the engine. Session calls run on one serial queue. Thus a deactivation never overtakes a
/// later activation.
// The serial queue owns the session state, and the main actor owns the observers and the
// callback registration, so the notification closures may capture the bridge.
final class AudioSessionBridge: @unchecked Sendable {
  /// The process bridge. It lives as long as the process engine, so it hears every report.
  static let shared = AudioSessionBridge()

  /// Applies the session state. Tests replace it to record calls without `AVAudioSession`.
  var applySession: (Bool) throws -> Void = AudioSessionBridge.applyToSharedSession
  /// Pauses the active playback in Rust. Tests replace it with a counter.
  var pauseActive: () -> Bool = { affine_ios_host_audio_pause_active() }
  var log: (String) -> Void = { NSLog("%@", $0) }

  private let queue = DispatchQueue(label: "app.affine.audio-session")
  private let center: NotificationCenter
  private var observers: [NSObjectProtocol] = []
  /// `true` after an activation attempt until the next deactivation. A failed `setActive(true)`
  /// sets it too, because the audio engine can activate the session when it starts.
  private var needsDeactivation = false
  private var retainedSelf: Unmanaged<AudioSessionBridge>?

  init(center: NotificationCenter = .default) {
    self.center = center
  }

  deinit {
    removeObservers()
  }

  /// Observes the session notifications and takes the Rust callback once for the process.
  @MainActor
  func ensureAttached() {
    attach()
  }

  /// Observes the session notifications and, with `registerCallback`, takes the Rust callback.
  @MainActor
  func attach(registerCallback: Bool = true) {
    guard observers.isEmpty else {
      return
    }
    observers = [
      center.addObserver(
        forName: AVAudioSession.interruptionNotification, object: nil, queue: nil
      ) { [weak self] note in
        self?.handleInterruption(note)
      },
      center.addObserver(
        forName: AVAudioSession.routeChangeNotification, object: nil, queue: nil
      ) { [weak self] note in
        self?.handleRouteChange(note)
      },
      center.addObserver(
        forName: AVAudioSession.mediaServicesWereResetNotification, object: nil, queue: nil
      ) { [weak self] _ in
        self?.handleMediaServicesReset()
      },
    ]
    guard registerCallback else {
      return
    }
    // Rust can call this bridge until another listener takes over, so the callback keeps the
    // bridge alive until `detach()`.
    let retained = Unmanaged.passRetained(self)
    retainedSelf = retained
    affine_ios_host_audio_set_session_callback(affineAudioSessionTrampoline, retained.toOpaque())
  }

  /// Removes the observers and, when this bridge took the Rust callback, the callback.
  @MainActor
  func detach() {
    removeObservers()
    guard let retained = retainedSelf else {
      return
    }
    affine_ios_host_audio_set_session_callback(nil, nil)
    retainedSelf = nil
    retained.release()
  }

  /// Pauses playback when the app moves to the background.
  @MainActor
  func handleDidEnterBackground() {
    pause(reason: "background")
  }

  /// Called by the Rust engine on its playback worker thread. An activation there waits for
  /// earlier deactivations, so the sink starts with the `.playback` category in place. A new
  /// callback can get its first `true` on the main thread, and that activation does not wait.
  func playbackActivityChanged(_ active: Bool) {
    if active && !Thread.isMainThread {
      queue.sync { setSession(active: true) }
    } else {
      queue.async { self.setSession(active: active) }
    }
  }

  /// Waits until the session queue ran every queued change.
  func waitForSessionQueue() {
    queue.sync {}
  }

  /// `true` while the bridge must deactivate the session at the next release.
  var holdsSession: Bool {
    queue.sync { needsDeactivation }
  }

  private func setSession(active: Bool) {
    guard active != needsDeactivation else {
      return
    }
    needsDeactivation = active
    do {
      try applySession(active)
    } catch {
      log("AudioSessionBridge: cannot set the audio session active=\(active): \(error)")
    }
  }

  private func handleInterruption(_ note: Notification) {
    guard let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt,
      AVAudioSession.InterruptionType(rawValue: raw) == .began
    else {
      return
    }
    pause(reason: "interruption")
  }

  private func handleRouteChange(_ note: Notification) {
    guard let raw = note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt,
      AVAudioSession.RouteChangeReason(rawValue: raw) == .oldDeviceUnavailable
    else {
      return
    }
    pause(reason: "route change")
  }

  private func handleMediaServicesReset() {
    // The reset dropped the session, so the next activation must set the category again.
    queue.async { self.needsDeactivation = false }
    pause(reason: "media services reset")
  }

  /// The engine reports `false` after its playback thread released the device, and that report
  /// deactivates the session.
  private func pause(reason: String) {
    if pauseActive() {
      log("AudioSessionBridge: paused audio playback for \(reason)")
    }
  }

  private func removeObservers() {
    for observer in observers {
      center.removeObserver(observer)
    }
    observers.removeAll()
  }

  private static func applyToSharedSession(_ active: Bool) throws {
    let session = AVAudioSession.sharedInstance()
    if active {
      // `.playback` plays with the Ring/Silent switch set to silent, as Safari does.
      try session.setCategory(.playback, mode: .default, options: [])
      try session.setActive(true)
    } else {
      try session.setActive(false, options: .notifyOthersOnDeactivation)
    }
  }
}
