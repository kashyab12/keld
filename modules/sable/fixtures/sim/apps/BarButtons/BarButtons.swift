// Navigation-bar buttons (a system item and a custom view) next to a body
// button. Under Sable a touch on a bar button sends the main thread into an
// endless layout and animation cycle inside one Core Animation commit, so no
// frame is presented again (iOS 26 bar glass); the body button works.
// REPRO_TOP hides the bar and puts the body button at the same height.
import UIKit

final class LogButton: UIButton {
    override func touchesBegan(_ t: Set<UITouch>, with e: UIEvent?) { NSLog("LB began"); super.touchesBegan(t, with: e) }
    override func touchesEnded(_ t: Set<UITouch>, with e: UIEvent?) { NSLog("LB ended"); super.touchesEnded(t, with: e) }
    override func touchesCancelled(_ t: Set<UITouch>, with e: UIEvent?) {
        NSLog("LB cancelled; recognizers on the path: %@", (sequence(first: self as UIView, next: { $0.superview }).flatMap { $0.gestureRecognizers ?? [] }.map { "\(type(of: $0)) state \($0.state.rawValue) cancels \($0.cancelsTouchesInView)" }).joined(separator: "; "))
        super.touchesCancelled(t, with: e)
    }
}

final class VC: UIViewController {
    var n = 0
    let label = UILabel()
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        title = "Bar"
        label.frame = CGRect(x: 20, y: 300, width: 360, height: 60)
        label.font = .systemFont(ofSize: 40)
        label.text = "taps 0"
        view.addSubview(label)
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .add, primaryAction: UIAction { [weak self] _ in self?.bump("bar") })
        let b = LogButton(type: .system)
        b.setTitle("Custom", for: .normal)
        b.addAction(UIAction { [weak self] _ in self?.bump("custom") }, for: .touchUpInside)
        navigationItem.leftBarButtonItem = UIBarButtonItem(customView: b)
        let body = UIButton(type: .system)
        body.setTitle("Body button", for: .normal)
        body.frame = CGRect(x: 20, y: ProcessInfo.processInfo.environment["REPRO_TOP"] != nil ? 60 : 500, width: 200, height: 50)
        body.addAction(UIAction { [weak self] _ in self?.bump("body") }, for: .touchUpInside)
        view.addSubview(body)
    }
    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        if ProcessInfo.processInfo.environment["REPRO_TOP"] != nil { navigationController?.setNavigationBarHidden(true, animated: false) }
    }
    func bump(_ who: String) { n += 1; label.text = "taps \(n) \(who)"; NSLog("bump %@", who) }
}

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ a: UIApplication, configurationForConnecting s: UISceneSession, options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let c = UISceneConfiguration(name: nil, sessionRole: s.role); c.delegateClass = SceneDelegate.self; return c
    }
}
final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    func scene(_ scene: UIScene, willConnectTo s: UISceneSession, options: UIScene.ConnectionOptions) {
        let w = UIWindow(windowScene: scene as! UIWindowScene)
        w.rootViewController = UINavigationController(rootViewController: VC())
        w.makeKeyAndVisible(); window = w
    }
}
