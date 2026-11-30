// InputLab: an original test app for Sable's input path (MIT). One UIKit
// screen with a text field, a scroll view, a card with pan, pinch, long-press
// and double-tap recognizers, key presses and orientation/lifecycle reporting.
// Every event is printed to stdout ("lab: ...") and shown in the status label,
// so a run under Sable and the same input on the real Simulator compare line
// by line and pixel by pixel.
import UIKit

func lab(_ s: String) {
    print("lab: \(s)")
    fflush(stdout)
    NotificationCenter.default.post(name: .init("lab"), object: s)
}

@main
class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        lab("launched")
        return true
    }
}

class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let ws = scene as? UIWindowScene else { return }
        let w = UIWindow(windowScene: ws)
        w.rootViewController = LabViewController()
        w.makeKeyAndVisible()
        window = w
    }
    func sceneDidBecomeActive(_ scene: UIScene) { lab("scene active") }
    func sceneWillResignActive(_ scene: UIScene) { lab("scene will resign active") }
    func sceneDidEnterBackground(_ scene: UIScene) { lab("scene background") }
    func sceneWillEnterForeground(_ scene: UIScene) { lab("scene foreground") }
}

class LabViewController: UIViewController, UITextFieldDelegate, UIScrollViewDelegate {
    let status = UILabel()
    let field = UITextField()
    let submitted = UILabel()
    let scroll = UIScrollView()
    let card = UIView()
    var cardCenter = CGPoint.zero

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .white
        status.font = .monospacedSystemFont(ofSize: 15, weight: .regular)
        status.textAlignment = .center
        status.text = "ready"
        field.borderStyle = .roundedRect
        field.placeholder = "Type here"
        field.font = .systemFont(ofSize: 20)
        field.autocorrectionType = .no
        field.autocapitalizationType = .none
        field.delegate = self
        field.addTarget(self, action: #selector(edited), for: .editingChanged)
        submitted.font = .systemFont(ofSize: 20, weight: .semibold)
        submitted.text = "submitted: -"
        for v in [status, field, submitted, scroll] { view.addSubview(v) }
        scroll.delegate = self
        for i in 0..<30 {
            let row = UILabel(frame: CGRect(x: 0, y: CGFloat(i) * 44, width: 400, height: 44))
            row.text = "  Row \(i)"
            row.backgroundColor = UIColor(hue: CGFloat(i % 12) / 12, saturation: 0.35, brightness: 0.95, alpha: 1)
            scroll.addSubview(row)
        }
        scroll.contentSize = CGSize(width: 400, height: 30 * 44)
        card.backgroundColor = .systemBlue
        card.layer.cornerRadius = 16
        let tilt = UIInterpolatingMotionEffect(keyPath: "center.x", type: .tiltAlongHorizontalAxis)
        tilt.minimumRelativeValue = -3
        tilt.maximumRelativeValue = 3
        card.addMotionEffect(tilt)
        view.addSubview(card)
        card.addGestureRecognizer(UIPanGestureRecognizer(target: self, action: #selector(pan(_:))))
        card.addGestureRecognizer(UIPinchGestureRecognizer(target: self, action: #selector(pinch(_:))))
        let lp = UILongPressGestureRecognizer(target: self, action: #selector(longPress(_:)))
        lp.minimumPressDuration = 0.5
        card.addGestureRecognizer(lp)
        let dt = UITapGestureRecognizer(target: self, action: #selector(doubleTap(_:)))
        dt.numberOfTapsRequired = 2
        card.addGestureRecognizer(dt)
        NotificationCenter.default.addObserver(forName: .init("lab"), object: nil, queue: .main) { [weak self] n in
            self?.status.text = n.object as? String
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let b = view.bounds, top = view.safeAreaInsets.top + 8, w = b.width - 32
        status.frame = CGRect(x: 16, y: top, width: w, height: 28)
        field.frame = CGRect(x: 16, y: top + 36, width: w, height: 44)
        submitted.frame = CGRect(x: 16, y: top + 88, width: w, height: 28)
        scroll.frame = CGRect(x: 16, y: top + 124, width: w, height: 220)
        if cardCenter == .zero || card.bounds.width == 0 {
            card.bounds = CGRect(x: 0, y: 0, width: 140, height: 140)
            cardCenter = CGPoint(x: b.midX, y: min(b.maxY - 120, top + 124 + 220 + 110))
            // where to touch, for drivers on any screen size (tests/real_input.rs)
            lab("layout field \(Int(field.frame.midX)) \(Int(field.frame.midY)) card \(Int(cardCenter.x)) \(Int(cardCenter.y))")
        }
        card.center = cardCenter
    }

    override func viewWillTransition(to size: CGSize, with coordinator: UIViewControllerTransitionCoordinator) {
        super.viewWillTransition(to: size, with: coordinator)
        cardCenter = .zero
        lab("size \(Int(size.width))x\(Int(size.height))")
        coordinator.animate(alongsideTransition: nil) { [weak self] _ in
            let o = self?.view.window?.windowScene?.interfaceOrientation.rawValue ?? -1
            lab("orientation \(o)")
        }
    }

    @objc func edited() { lab("text \(field.text ?? "")") }
    func textFieldDidBeginEditing(_ textField: UITextField) { lab("editing began") }
    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        submitted.text = "submitted: \(textField.text ?? "")"
        lab("return \(textField.text ?? "")")
        return true
    }
    func scrollViewDidEndDragging(_ s: UIScrollView, willDecelerate d: Bool) { lab("scroll drag ended y=\(Int(s.contentOffset.y)) decelerate=\(d)") }
    func scrollViewDidEndDecelerating(_ s: UIScrollView) { lab("scroll stopped y=\(Int(s.contentOffset.y))") }

    @objc func pan(_ g: UIPanGestureRecognizer) {
        let t = g.translation(in: view)
        card.center = CGPoint(x: cardCenter.x + t.x, y: cardCenter.y + t.y)
        switch g.state {
        case .began: lab("pan began")
        case .ended: cardCenter = card.center; lab("pan ended dx=\(Int(t.x)) dy=\(Int(t.y))")
        default: break
        }
    }
    @objc func pinch(_ g: UIPinchGestureRecognizer) {
        card.transform = CGAffineTransform(scaleX: g.scale, y: g.scale)
        if g.state == .ended { lab(String(format: "pinch ended scale=%.2f", g.scale)) }
    }
    @objc func longPress(_ g: UILongPressGestureRecognizer) {
        if g.state == .began { card.backgroundColor = .systemOrange; lab("long press") }
    }
    @objc func doubleTap(_ g: UITapGestureRecognizer) { card.backgroundColor = .systemGreen; lab("double tap") }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        for p in presses { lab("press began type=\(p.type.rawValue) key=\(p.key?.characters ?? "")") }
        super.pressesBegan(presses, with: event)
    }
}
