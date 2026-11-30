//
//  SettingsViewController.swift
//  StoryboardShowcase
//
//  A table view with static cells; its first row opens a controller from
//  More.storyboard through a storyboard reference, and its first footer is
//  read from a data set in the asset catalog.
//

import UIKit

class SettingsViewController: UITableViewController {
    @IBOutlet var airplane: UISwitch!
    private var drove = false

    // -SableAbout 1 opens the referenced About screen (corpus harness).
    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        guard !drove else { return }
        drove = true
        if UserDefaults.standard.string(forKey: "SableAbout") == "1" {
            performSegue(withIdentifier: "showAbout", sender: nil)
        }
    }

    // The first section's footer comes from a data set in the asset catalog.
    override func tableView(_ tableView: UITableView, titleForFooterInSection section: Int) -> String? {
        guard section == 0,
              let asset = NSDataAsset(name: "SettingsCopy"),
              let json = try? JSONSerialization.jsonObject(with: asset.data) as? [String: String]
        else { return super.tableView(tableView, titleForFooterInSection: section) }
        return json["footer"]
    }

    @IBAction func toggled(_ sender: UISwitch) {
        title = sender.isOn ? "Settings" : "Settings (offline)"
    }
}
