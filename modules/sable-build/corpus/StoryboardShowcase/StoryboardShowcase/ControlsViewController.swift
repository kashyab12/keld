//  StoryboardShowcase: an original sample for the sable build corpus (MIT).
import UIKit

class ControlsViewController: UIViewController {
    @IBOutlet weak var counterLabel: UILabel!
    @IBOutlet weak var stepper: UIStepper!
    @IBOutlet weak var badgeContainer: UIView!
    @IBOutlet weak var statusSwitch: UISwitch!
    private var count = 0

    override func viewDidLoad() {
        super.viewDidLoad()
        let badge = BadgeView.fromNib()
        badge.translatesAutoresizingMaskIntoConstraints = false
        badgeContainer.addSubview(badge)
        NSLayoutConstraint.activate([
            badge.leadingAnchor.constraint(equalTo: badgeContainer.leadingAnchor),
            badge.trailingAnchor.constraint(equalTo: badgeContainer.trailingAnchor),
            badge.topAnchor.constraint(equalTo: badgeContainer.topAnchor),
            badge.bottomAnchor.constraint(equalTo: badgeContainer.bottomAnchor),
        ])
        badge.configure(title: "Built on Linux", detail: NSLocalizedString("badge.detail", comment: ""))
        update()
    }

    @IBAction func increment(_ sender: Any) {
        count += 1
        stepper.value = Double(count)
        update()
    }

    @IBAction func stepperChanged(_ sender: UIStepper) {
        count = Int(sender.value)
        update()
    }

    private func update() {
        counterLabel.text = "Count: \(count)"
    }
}
