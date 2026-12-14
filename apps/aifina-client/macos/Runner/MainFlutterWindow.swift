import Cocoa
import FlutterMacOS

class MainFlutterWindow: NSWindow {
  override func awakeFromNib() {
    let controller = FlutterViewController()
    controller.backgroundColor = .clear
    let bounds = frame
    contentViewController = controller
    setFrame(bounds, display: true)
    RegisterGeneratedPlugins(registry: controller)
    super.awakeFromNib()
  }
}

@objc(AfVibrancy) final class AfVibrancy: NSObject {
  @objc static func install() {
    DispatchQueue.main.async {
      guard let window = NSApp.windows.first(where: { $0 is MainFlutterWindow }),
            let content = window.contentView else { return }
      let effect = NSVisualEffectView(frame: content.bounds)
      effect.material = .underWindowBackground
      effect.blendingMode = .behindWindow
      effect.autoresizingMask = [.width, .height]
      window.isOpaque = false
      window.backgroundColor = .clear
      content.addSubview(effect, positioned: .below, relativeTo: nil)
    }
  }
}
