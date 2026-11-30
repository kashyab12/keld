//  StoryboardShowcase: an original sample for the sable build corpus (MIT).
import UIKit

struct Fruit {
    let name: String
    let symbol: String
    let note: String
}

let fruits: [Fruit] = [
    Fruit(name: "Apple", symbol: "apple.logo", note: "Crisp and sweet."),
    Fruit(name: "Banana", symbol: "leaf", note: "Rich in potassium."),
    Fruit(name: "Cherry", symbol: "heart.fill", note: "Small and tart."),
    Fruit(name: "Grape", symbol: "circle.grid.3x3.fill", note: "Grows in bunches."),
    Fruit(name: "Lemon", symbol: "sun.max.fill", note: "Sour and bright."),
]

class ListViewController: UITableViewController {
    private var drove = false

    // Launch arguments let the corpus harness open each screen:
    // -SableTab N selects a tab, -SableDetail ROW opens a fruit's detail.
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        guard !drove else { return }
        drove = true
        let defaults = UserDefaults.standard
        if let tab = defaults.string(forKey: "SableTab").flatMap(Int.init) {
            tabBarController?.selectedIndex = tab
        } else if defaults.string(forKey: "SableAbout") == "1" {
            tabBarController?.selectedIndex = 2
        } else if let row = defaults.string(forKey: "SableDetail").flatMap(Int.init) {
            let path = IndexPath(row: row, section: 0)
            tableView.selectRow(at: path, animated: false, scrollPosition: .none)
            performSegue(withIdentifier: "showDetail", sender: tableView.cellForRow(at: path))
        }
    }
    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        fruits.count
    }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let cell = tableView.dequeueReusableCell(withIdentifier: "FruitCell", for: indexPath)
        let fruit = fruits[indexPath.row]
        var content = cell.defaultContentConfiguration()
        content.text = fruit.name
        content.secondaryText = fruit.note
        content.image = UIImage(systemName: fruit.symbol)
        cell.contentConfiguration = content
        return cell
    }

    override func prepare(for segue: UIStoryboardSegue, sender: Any?) {
        if segue.identifier == "showDetail",
           let detail = segue.destination as? DetailViewController,
           let row = tableView.indexPathForSelectedRow?.row {
            detail.fruit = fruits[row]
        }
    }
}
