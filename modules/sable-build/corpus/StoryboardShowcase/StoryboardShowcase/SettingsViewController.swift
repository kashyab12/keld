//
//  SettingsViewController.swift
//  StoryboardShowcase
//
//  A table view with static cells; its first row opens a controller from
//  More.storyboard through a storyboard reference.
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

    @IBAction func toggled(_ sender: UISwitch) {
        title = sender.isOn ? "Settings" : "Settings (offline)"
    }
}
