// FlowLab: an original test app for common UIKit flows (MIT). Each flow opens
// on its own screen with `-flow NAME`: navigation stacks, sheets, alerts,
// action sheets, context menus, pull to refresh, search, segmented controls,
// date and color pickers, keyboard avoidance and scroll to top. Every event
// prints a "flow: ..." line and every screen prints where its controls are
// ("flow: at NAME X Y", points), so the same input script drives the app
// under Sable and on the real Simulator and the two runs compare line by line
// and pixel by pixel.
import UIKit
import PhotosUI
import UniformTypeIdentifiers

func flow(_ s: String) {
    print("flow: \(s)")
    fflush(stdout)
}

func at(_ name: String, _ v: UIView) {
    guard let w = v.window else { return }
    let c = v.convert(CGPoint(x: v.bounds.midX, y: v.bounds.midY), to: w)
    flow("at \(name) \(Int(c.x.rounded())) \(Int(c.y.rounded()))")
}

@main
class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        flow("launched")
        if let path = UserDefaults.standard.string(forKey: "dlopenTest") {
            // how long a framework takes to dlopen in this process (soft-linking cost)
            let t0 = CFAbsoluteTimeGetCurrent()
            let h = dlopen(path, RTLD_NOW)
            flow("dlopen \((path as NSString).lastPathComponent) \(h != nil) \(Int((CFAbsoluteTimeGetCurrent() - t0) * 1000)) ms")
        }
        flow("locale \(Locale.current.identifier) firstWeekday \(Calendar.current.firstWeekday) languages \(Locale.preferredLanguages.prefix(1))")
        return true
    }
}

class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let ws = scene as? UIWindowScene else { return }
        let w = UIWindow(windowScene: ws)
        let name = UserDefaults.standard.string(forKey: "flow") ?? "nav"
        let root: UIViewController
        switch name {
        case "nav": root = ListViewController()
        case "sheet": root = SheetViewController()
        case "alert": root = AlertViewController()
        case "actionsheet": root = ActionSheetViewController()
        case "menu": root = MenuViewController()
        case "refresh": root = RefreshViewController()
        case "search": root = SearchViewController()
        case "segmented": root = SegmentedViewController()
        case "date": root = DateViewController()
        case "color": root = ColorViewController()
        case "keyboard": root = KeyboardViewController()
        case "scrolltop": root = ScrollTopViewController()
        case "share", "share-custom": root = ShareViewController()
        case "photo", "document": root = FilePickerViewController()
        case "color-delegate": root = ColorDelegateViewController()
        default: root = ListViewController()
        }
        flow("flow \(name)")
        let nav = UINavigationController(rootViewController: root)
        nav.navigationBar.prefersLargeTitles = false
        w.rootViewController = nav
        w.makeKeyAndVisible()
        window = w
    }
    func sceneDidBecomeActive(_ scene: UIScene) { flow("active") }
}

/// A screen with one button in the middle that logs where it is.
class ButtonViewController: UIViewController {
    let button = UIButton(configuration: .filled())
    var buttonTitle: String { "Go" }
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        button.configuration?.title = buttonTitle
        button.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(button)
        NSLayoutConstraint.activate([
            button.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            button.centerYAnchor.constraint(equalTo: view.centerYAnchor),
        ])
        button.addAction(UIAction { [weak self] _ in self?.go() }, for: .touchUpInside)
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        at("button", button)
    }
    func go() {}
}

// MARK: navigation stack

class ListViewController: UITableViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Fruits"
        tableView.register(UITableViewCell.self, forCellReuseIdentifier: "c")
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        flow("list appeared")
        if let c = tableView.cellForRow(at: IndexPath(row: 1, section: 0)) { at("row1", c) }
    }
    override func tableView(_ t: UITableView, numberOfRowsInSection s: Int) -> Int { 20 }
    override func tableView(_ t: UITableView, cellForRowAt i: IndexPath) -> UITableViewCell {
        let c = t.dequeueReusableCell(withIdentifier: "c", for: i)
        var cfg = c.defaultContentConfiguration()
        cfg.text = "Fruit \(i.row)"
        c.contentConfiguration = cfg
        c.accessoryType = .disclosureIndicator
        return c
    }
    override func tableView(_ t: UITableView, didSelectRowAt i: IndexPath) {
        flow("select \(i.row)")
        navigationController?.pushViewController(DetailViewController(row: i.row), animated: true)
    }
}

class DetailViewController: UIViewController {
    let row: Int
    init(row: Int) { self.row = row; super.init(nibName: nil, bundle: nil) }
    required init?(coder: NSCoder) { fatalError() }
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        title = "Fruit \(row)"
        let l = UILabel()
        l.text = "Detail of fruit \(row)"
        l.font = .systemFont(ofSize: 28, weight: .bold)
        l.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(l)
        NSLayoutConstraint.activate([l.centerXAnchor.constraint(equalTo: view.centerXAnchor),
                                     l.centerYAnchor.constraint(equalTo: view.centerYAnchor)])
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        flow("detail appeared \(row)")
    }
    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        flow("detail disappeared \(row)")
    }
}

// MARK: sheets

class SheetViewController: ButtonViewController {
    override var buttonTitle: String { "Show sheet" }
    override func go() {
        let s = SheetContentViewController()
        if let p = s.sheetPresentationController {
            p.detents = [.medium(), .large()]
            p.prefersGrabberVisible = true
        }
        s.presentationController?.delegate = s
        present(s, animated: true) { flow("sheet presented") }
    }
}

class SheetContentViewController: UIViewController, UIAdaptivePresentationControllerDelegate {
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemGroupedBackground
        let l = UILabel()
        l.text = "A sheet"
        l.font = .systemFont(ofSize: 24, weight: .semibold)
        l.frame = CGRect(x: 24, y: 40, width: 300, height: 30)
        view.addSubview(l)
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if let w = view.window { flow("sheet top \(Int(view.convert(CGPoint.zero, to: w).y))") }
    }
    func presentationControllerDidDismiss(_ p: UIPresentationController) { flow("sheet dismissed") }
}

// MARK: alerts

class AlertViewController: ButtonViewController {
    override var buttonTitle: String { "Show alert" }
    private var keyboardMoving = false

    override func viewDidLoad() {
        super.viewDidLoad()
        NotificationCenter.default.addObserver(self, selector: #selector(keyboardWillMove),
            name: UIResponder.keyboardWillChangeFrameNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(keyboardDidMove),
            name: UIResponder.keyboardDidChangeFrameNotification, object: nil)
    }

    @objc private func keyboardWillMove() { keyboardMoving = true }

    @objc private func keyboardDidMove() {
        keyboardMoving = false
        reportSubmitTarget()
    }

    // A hardware keystroke can hide the software keyboard and reposition the alert.
    @objc private func reportSubmitTarget() {
        guard !keyboardMoving, let alert = presentedViewController as? UIAlertController,
              !alert.isBeingDismissed, let text = alert.textFields?.first?.text, !text.isEmpty,
              let ok = alert.view.firstSubview(labeled: "OK") else { return }
        at("ok for \(text)", ok)
    }

    override func go() {
        let a = UIAlertController(title: "Name", message: "Who is this for?", preferredStyle: .alert)
        a.addTextField { field in
            field.placeholder = "Name"
            field.addTarget(self, action: #selector(self.reportSubmitTarget), for: .editingChanged)
        }
        a.addAction(UIAlertAction(title: "Cancel", style: .cancel) { _ in flow("alert cancel") })
        a.addAction(UIAlertAction(title: "OK", style: .default) { [weak a] _ in
            flow("alert ok \(a?.textFields?.first?.text ?? "")")
        })
        present(a, animated: true) {
            flow("alert presented")
            if let ok = a.view.firstSubview(labeled: "OK") { at("ok", ok) }
            if let f = a.textFields?.first {
                at("field", f)
                if f.isFirstResponder { flow("alert field focused") }
            }
        }
    }
}

extension UIView {
    func firstSubview(labeled text: String) -> UIView? {
        for v in subviews {
            if let l = v as? UILabel, l.text == text { return l }
            if let f = v.firstSubview(labeled: text) { return f }
        }
        return nil
    }
}

class ActionSheetViewController: ButtonViewController {
    override var buttonTitle: String { "Share" }
    override func go() {
        let a = UIAlertController(title: nil, message: "Pick one", preferredStyle: .actionSheet)
        for t in ["Copy", "Save", "Print"] {
            a.addAction(UIAlertAction(title: t, style: .default) { _ in flow("action \(t)") })
        }
        a.addAction(UIAlertAction(title: "Cancel", style: .cancel) { _ in flow("action cancel") })
        present(a, animated: true) {
            flow("action sheet presented")
            if let s = a.view.firstSubview(labeled: "Save") { at("save", s) }
        }
    }
}

// MARK: context menu

class MenuViewController: UIViewController, UIContextMenuInteractionDelegate {
    let card = UIView()
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        card.backgroundColor = .systemTeal
        card.layer.cornerRadius = 20
        card.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(card)
        NSLayoutConstraint.activate([
            card.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            card.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            card.widthAnchor.constraint(equalToConstant: 200), card.heightAnchor.constraint(equalToConstant: 140),
        ])
        card.addInteraction(UIContextMenuInteraction(delegate: self))
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        at("card", card)
    }
    func contextMenuInteraction(_ i: UIContextMenuInteraction, configurationForMenuAtLocation l: CGPoint) -> UIContextMenuConfiguration? {
        flow("menu requested")
        return UIContextMenuConfiguration(identifier: nil, previewProvider: nil) { _ in
            UIMenu(children: ["Favorite", "Rename", "Delete"].map { t in
                UIAction(title: t, attributes: t == "Delete" ? .destructive : []) { _ in flow("menu \(t)") }
            })
        }
    }
    func contextMenuInteraction(_ i: UIContextMenuInteraction, willDisplayMenuFor c: UIContextMenuConfiguration, animator: UIContextMenuInteractionAnimating?) {
        animator?.addCompletion { [weak self] in
            flow("menu shown")
            if let w = self?.view.window, let item = w.firstSubview(labeled: "Rename") { at("rename", item) }
        }
    }
}

// MARK: pull to refresh

class RefreshViewController: UITableViewController {
    var refreshes = 0
    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Inbox"
        tableView.register(UITableViewCell.self, forCellReuseIdentifier: "c")
        refreshControl = UIRefreshControl()
        refreshControl?.addAction(UIAction { [weak self] _ in self?.refresh() }, for: .valueChanged)
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        if let c = tableView.cellForRow(at: IndexPath(row: 2, section: 0)) { at("row2", c) }
    }
    func refresh() {
        flow("refresh began")
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in
            guard let self else { return }
            self.refreshes += 1
            self.refreshControl?.endRefreshing()
            self.tableView.reloadData()
            flow("refresh ended \(self.refreshes)")
        }
    }
    override func tableView(_ t: UITableView, numberOfRowsInSection s: Int) -> Int { 20 }
    override func tableView(_ t: UITableView, cellForRowAt i: IndexPath) -> UITableViewCell {
        let c = t.dequeueReusableCell(withIdentifier: "c", for: i)
        var cfg = c.defaultContentConfiguration()
        cfg.text = "Message \(i.row) (refreshed \(refreshes))"
        c.contentConfiguration = cfg
        return c
    }
}

// MARK: search

class SearchViewController: UITableViewController, UISearchResultsUpdating {
    let all = ["Apple", "Apricot", "Banana", "Blueberry", "Cherry", "Grape", "Lemon", "Lime", "Mango", "Peach"]
    var shown: [String] = []
    let search = UISearchController(searchResultsController: nil)
    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Search"
        shown = all
        tableView.register(UITableViewCell.self, forCellReuseIdentifier: "c")
        search.searchResultsUpdater = self
        search.obscuresBackgroundDuringPresentation = false
        navigationItem.searchController = search
        navigationItem.hidesSearchBarWhenScrolling = false
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        at("searchfield", search.searchBar.searchTextField)
    }
    func updateSearchResults(for s: UISearchController) {
        let q = s.searchBar.text ?? ""
        shown = q.isEmpty ? all : all.filter { $0.lowercased().contains(q.lowercased()) }
        tableView.reloadData()
        flow("search \"\(q)\" -> \(shown.count)")
    }
    override func tableView(_ t: UITableView, numberOfRowsInSection s: Int) -> Int { shown.count }
    override func tableView(_ t: UITableView, cellForRowAt i: IndexPath) -> UITableViewCell {
        let c = t.dequeueReusableCell(withIdentifier: "c", for: i)
        var cfg = c.defaultContentConfiguration()
        cfg.text = shown[i.row]
        c.contentConfiguration = cfg
        return c
    }
}

// MARK: segmented control

class SegmentedViewController: UIViewController {
    let seg = UISegmentedControl(items: ["Day", "Week", "Month"])
    let label = UILabel()
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        seg.selectedSegmentIndex = 0
        label.text = "Day"
        label.font = .systemFont(ofSize: 34, weight: .bold)
        for v in [seg, label] { v.translatesAutoresizingMaskIntoConstraints = false; view.addSubview(v) }
        NSLayoutConstraint.activate([
            seg.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            seg.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            seg.widthAnchor.constraint(equalToConstant: 300),
            label.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            label.topAnchor.constraint(equalTo: seg.bottomAnchor, constant: 40),
        ])
        seg.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            let t = self.seg.titleForSegment(at: self.seg.selectedSegmentIndex) ?? ""
            self.label.text = t
            flow("segment \(t)")
        }, for: .valueChanged)
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        at("segmented", seg)
    }
}

// MARK: date and color pickers

class DateViewController: UIViewController {
    let picker = UIDatePicker()
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        picker.datePickerMode = .date
        picker.preferredDatePickerStyle = .inline
        picker.date = DateComponents(calendar: .init(identifier: .gregorian), year: 2026, month: 3, day: 10).date!
        picker.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(picker)
        NSLayoutConstraint.activate([
            picker.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            picker.centerYAnchor.constraint(equalTo: view.centerYAnchor),
        ])
        picker.addAction(UIAction { [weak self] _ in
            guard let self else { return }
            let d = Calendar(identifier: .gregorian).dateComponents([.year, .month, .day], from: self.picker.date)
            flow("date \(d.year!)-\(d.month!)-\(d.day!)")
        }, for: .valueChanged)
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        at("picker", picker)
    }
}

class ColorViewController: UIViewController {
    let well = UIColorWell()
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        well.selectedColor = .systemRed
        well.supportsAlpha = false
        well.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(well)
        NSLayoutConstraint.activate([
            well.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            well.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            well.widthAnchor.constraint(equalToConstant: 60), well.heightAnchor.constraint(equalToConstant: 60),
        ])
        well.addAction(UIAction { [weak self] _ in
            var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
            self?.well.selectedColor?.getRed(&r, green: &g, blue: &b, alpha: &a)
            flow(String(format: "color %.2f %.2f %.2f", r, g, b))
        }, for: .valueChanged)
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        at("well", well)
    }
}

// MARK: keyboard avoidance

class KeyboardViewController: UIViewController, UITextFieldDelegate {
    let field = UITextField()
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        field.borderStyle = .roundedRect
        field.placeholder = "Message"
        field.autocorrectionType = .no
        field.delegate = self
        field.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(field)
        NSLayoutConstraint.activate([
            field.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 16),
            field.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -16),
            field.heightAnchor.constraint(equalToConstant: 44),
            field.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor, constant: -12),
        ])
    }
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        at("field", field)
    }
    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        if field.window != nil { flow("field y \(Int(field.frame.midY))") }
    }
    func textFieldDidBeginEditing(_ t: UITextField) { flow("editing began") }
    func textFieldShouldReturn(_ t: UITextField) -> Bool {
        flow("return \(t.text ?? "")")
        t.resignFirstResponder()
        return true
    }
}

// MARK: share sheet

class FlowActivity: UIActivity {
    override var activityType: UIActivity.ActivityType? { UIActivity.ActivityType("dev.sable.FlowLab.inspect") }
    override var activityTitle: String? { "Inspect items" }
    override func canPerform(withActivityItems items: [Any]) -> Bool { items.contains { $0 is URL } }
    override func prepare(withActivityItems items: [Any]) { flow("custom received \(items.count) items") }
    override func perform() { activityDidFinish(true) }
}

class ShareViewController: ButtonViewController {
    override var buttonTitle: String { "Share" }
    override func go() {
        let custom = UserDefaults.standard.string(forKey: "flow") == "share-custom"
        let sheet = UIActivityViewController(
            activityItems: ["Hello from FlowLab", URL(string: "https://example.com/flowlab")!],
            applicationActivities: custom ? [FlowActivity()] : nil)
        sheet.popoverPresentationController?.sourceView = button
        sheet.completionWithItemsHandler = { type, completed, items, error in
            flow("share completed \(completed) \(type?.rawValue ?? "none") returned \(items?.count ?? 0) error \(error?.localizedDescription ?? "none")")
            if completed && type == .copyToPasteboard {
                let board = UIPasteboard.general
                flow("pasteboard strings \(board.strings ?? []) urls \(board.urls?.map(\.absoluteString) ?? [])")
            }
        }
        present(sheet, animated: true) { flow("share presented") }
    }
}

class FilePickerViewController: ButtonViewController {
    override func go() {
        let picker: UIViewController
        if UserDefaults.standard.string(forKey: "flow") == "photo" {
            picker = PHPickerViewController(configuration: PHPickerConfiguration())
        } else {
            picker = UIDocumentPickerViewController(forOpeningContentTypes: [.text])
        }
        present(picker, animated: true) { flow("file picker presented") }
    }
}

class ColorDelegateViewController: ButtonViewController, UIColorPickerViewControllerDelegate {
    override func go() {
        let picker = UIColorPickerViewController()
        picker.delegate = self
        picker.selectedColor = .systemRed
        picker.supportsAlpha = false
        present(picker, animated: true) { flow("picker presented") }
    }
    func colorPickerViewController(_ picker: UIColorPickerViewController, didSelect color: UIColor, continuously: Bool) {
        var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
        color.getRed(&r, green: &g, blue: &b, alpha: &a)
        flow(String(format: "selected %.2f %.2f %.2f continuous %@", r, g, b, String(continuously)))
    }
    func colorPickerViewControllerDidFinish(_ picker: UIColorPickerViewController) { flow("picker finished") }
}

// MARK: scroll to top

class ScrollTopViewController: UITableViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Long list"
        tableView.register(UITableViewCell.self, forCellReuseIdentifier: "c")
    }
    override func tableView(_ t: UITableView, numberOfRowsInSection s: Int) -> Int { 200 }
    override func tableView(_ t: UITableView, cellForRowAt i: IndexPath) -> UITableViewCell {
        let c = t.dequeueReusableCell(withIdentifier: "c", for: i)
        var cfg = c.defaultContentConfiguration()
        cfg.text = "Row \(i.row)"
        c.contentConfiguration = cfg
        return c
    }
    override func scrollViewDidEndDecelerating(_ s: UIScrollView) { flow("scrolled to \(Int(s.contentOffset.y))") }
    override func scrollViewDidEndDragging(_ s: UIScrollView, willDecelerate d: Bool) { if !d { flow("scrolled to \(Int(s.contentOffset.y))") } }
    override func scrollViewDidScrollToTop(_ s: UIScrollView) { flow("scrolled to top") }
}
