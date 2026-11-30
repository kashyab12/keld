//  StoryboardShowcase: an original sample for the sable build corpus (MIT).
import UIKit

class BadgeView: UIView {
    @IBOutlet weak var titleLabel: UILabel!
    @IBOutlet weak var detailLabel: UILabel!
    @IBOutlet weak var iconView: UIImageView!

    static func fromNib() -> BadgeView {
        let nib = UINib(nibName: "BadgeView", bundle: Bundle(for: BadgeView.self))
        return nib.instantiate(withOwner: nil).first as! BadgeView
    }

    func configure(title: String, detail: String) {
        titleLabel.text = title
        detailLabel.text = detail
    }
}
