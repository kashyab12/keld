//  StoryboardShowcase: an original sample for the sable build corpus (MIT).
import UIKit

class DetailViewController: UIViewController {
    @IBOutlet weak var nameLabel: UILabel!
    @IBOutlet weak var noteLabel: UILabel!
    @IBOutlet weak var symbolView: UIImageView!
    var fruit: Fruit?

    override func viewDidLoad() {
        super.viewDidLoad()
        if let fruit {
            title = fruit.name
            nameLabel.text = fruit.name
            noteLabel.text = fruit.note
            symbolView.image = UIImage(systemName: fruit.symbol)
        }
    }
}
