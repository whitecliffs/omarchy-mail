import SwiftUI

@main
struct OmarchyMailApp: App {
    init() {
        SelfTest.runIfRequested()
    }

    var body: some Scene {
        WindowGroup("Omarchy Mail") {
            Text("Omarchy Mail")
                .frame(minWidth: 900, minHeight: 600)
        }
    }
}
