pragma ComponentBehavior: Bound
import QtQuick 2.9
import QtQuick.Controls
import QtQuick.Layouts 1.3
import QtQuick.Window
import "."
import "../theme"
import SunlightNetworkManager 1.0
import RustDeskApiManager 1.0

Column {
    id: networkSettingsPage

    width: parent ? parent.width : 0
    spacing: Theme.spaceLg

    property string importFeedbackText: ""
    property bool importFeedbackOk: false

    function syncFieldsFromManager() {
        rzField.text = SunlightNetworkManager.rendezvousServer
        relayField.text = SunlightNetworkManager.relayServer
        apiField.text = SunlightNetworkManager.apiServer
        keyField.text = SunlightNetworkManager.serverPublicKey
    }

    SettingsCard {
        searchCategory: "sunlight_network"
        title: qsTr("RustDesk Network (hbbs / hbbr)")
        subtitle: qsTr("Native open-source & Pro RustDesk ID (hbbs), Relay (hbbr), and API server integration with adaptive KeyExchange encryption.")

        SettingsRow {
            title: qsTr("Local Peer ID & Identity Key")
            searchKeywords: "peer id public key identity"
            description: qsTr("Public Key: %1").arg(SunlightNetworkManager.publicKey)

            Text {
                text: SunlightNetworkManager.peerId
                color: Theme.accent
                font.family: Theme.fontMono
                font.pointSize: Theme.fontCardTitle
                font.bold: true
            }
        }

        SettingsRow {
            title: qsTr("RustDesk Server Config Quick Import / Export")
            searchKeywords: "rustdesk server config import export copy paste clipboard"
            description: qsTr("Paste or copy the standard RustDesk server config string to sync ID, Relay, API server, and Key in one click.")

            RowLayout {
                spacing: Theme.spaceSm

                HardButton {
                    primary: true
                    text: qsTr("Paste Config")
                    onClicked: {
                        var r = SunlightNetworkManager.importRustDeskServerConfigFromClipboard()
                        networkSettingsPage.importFeedbackOk = (r.ok === true)
                        networkSettingsPage.importFeedbackText = r.message || ""
                        if (r.ok) {
                            networkSettingsPage.syncFieldsFromManager()
                        }
                    }
                }

                HardButton {
                    text: qsTr("Copy Config")
                    onClicked: {
                        SunlightNetworkManager.rendezvousServer = rzField.text
                        SunlightNetworkManager.relayServer = relayField.text
                        SunlightNetworkManager.apiServer = apiField.text
                        SunlightNetworkManager.serverPublicKey = keyField.text
                        var r = SunlightNetworkManager.copyRustDeskServerConfigToClipboard()
                        networkSettingsPage.importFeedbackOk = (r.ok === true)
                        networkSettingsPage.importFeedbackText = r.message || ""
                    }
                }
            }
        }

        SettingsRow {
            applicable: networkSettingsPage.importFeedbackText !== ""
            title: networkSettingsPage.importFeedbackOk ? qsTr("Configuration Updated") : qsTr("Import / Export Notice")
            description: networkSettingsPage.importFeedbackText
        }

        SettingsRow {
            title: qsTr("ID Server (hbbs)")
            searchKeywords: "rendezvous server hbbs id server"
            description: qsTr("Host and optional port of your RustDesk hbbs server (default port 21116).")

            HardTextField {
                id: rzField
                text: SunlightNetworkManager.rendezvousServer
                placeholderText: "id.example.com:21116"
                Layout.preferredWidth: 260
                onEditingFinished: SunlightNetworkManager.rendezvousServer = text
            }
        }

        SettingsRow {
            title: qsTr("Relay Server (hbbr)")
            searchKeywords: "relay server hbbr"
            description: qsTr("Optional override; leave blank to use the relay advertised by hbbs (default port +1 / 21117).")

            HardTextField {
                id: relayField
                text: SunlightNetworkManager.relayServer
                placeholderText: qsTr("Auto (from hbbs)")
                Layout.preferredWidth: 260
                onEditingFinished: SunlightNetworkManager.relayServer = text
            }
        }

        SettingsRow {
            title: qsTr("API Server")
            searchKeywords: "api server login address book rustdesk"
            description: SunlightNetworkManager.effectiveApiServer !== ""
                         ? qsTr("Effective API URL: %1 (leave blank to derive port -2 / 21114 from ID Server).").arg(SunlightNetworkManager.effectiveApiServer)
                         : qsTr("Optional URL (e.g. https://api.example.com). Leave blank to derive http://<ID Server>:21114 automatically.")

            HardTextField {
                id: apiField
                text: SunlightNetworkManager.apiServer
                placeholderText: "https://remote.example.com"
                Layout.preferredWidth: 280
                onEditingFinished: SunlightNetworkManager.apiServer = text
            }
        }

        SettingsRow {
            title: qsTr("Key (Server Public Key)")
            searchKeywords: "server public key licence_key rustdesk -k"
            description: qsTr("Paste RustDesk id_ed25519.pub Base64 key; used for -k _ authentication, KeyExchange encryption, and peer verification.")

            HardTextField {
                id: keyField
                text: SunlightNetworkManager.serverPublicKey
                placeholderText: qsTr("Optional Base64 Key")
                Layout.preferredWidth: 280
                onEditingFinished: SunlightNetworkManager.serverPublicKey = text
            }
        }

        ToggleRow {
            title: qsTr("Enable P2P TCP Hole Punching")
            searchKeywords: "p2p tcp hole punch"
            description: qsTr("Attempt direct simultaneous TCP hole punching with peer before falling back to hbbr relay.")
            checked: SunlightNetworkManager.enableTcpP2p
            onToggled: function(val) { SunlightNetworkManager.enableTcpP2p = val }
        }

        ToggleRow {
            title: qsTr("Force Relay Mode")
            searchKeywords: "force relay"
            description: qsTr("Bypass direct P2P hole punching and route all encrypted traffic through hbbr.")
            checked: SunlightNetworkManager.forceRelay
            onToggled: function(val) { SunlightNetworkManager.forceRelay = val }
        }

        SettingsRow {
            title: qsTr("Apply Network Configuration")
            searchKeywords: "apply network restart nat probe"
            description: qsTr("NAT Type: %1").arg(SunlightNetworkManager.natType)

            RowLayout {
                spacing: Theme.spaceSm

                HardButton {
                    text: qsTr("Test NAT")
                    onClicked: SunlightNetworkManager.probeNatAsync()
                }

                HardButton {
                    primary: true
                    text: qsTr("Apply & Reconnect")
                    onClicked: {
                        SunlightNetworkManager.rendezvousServer = rzField.text
                        SunlightNetworkManager.relayServer = relayField.text
                        SunlightNetworkManager.apiServer = apiField.text
                        SunlightNetworkManager.serverPublicKey = keyField.text
                        SunlightNetworkManager.applyConfigAndRestart()
                    }
                }
            }
        }
    }

    SettingsCard {
        searchCategory: "sunlight_network"
        title: qsTr("RustDesk Account & Cloud Directory")
        subtitle: qsTr("Sign in as a controller to sync your Address Book / Device Groups and send auth tokens when connecting. Controlled hosts never require login.")

        SettingsRow {
            title: RustDeskApiManager.loggedIn
                   ? qsTr("Signed In: %1").arg(RustDeskApiManager.displayName || RustDeskApiManager.username)
                   : qsTr("Account Status: Not Signed In")
            searchKeywords: "rustdesk account login logout sso oidc"
            description: RustDeskApiManager.loggedIn
                         ? qsTr("Address Books: %1 · Address Book Peers: %2 · Accessible Group Peers: %3")
                           .arg(RustDeskApiManager.addressBookProfiles.length)
                           .arg(RustDeskApiManager.addressBookPeers.length)
                           .arg(RustDeskApiManager.accessiblePeers.length)
                         : qsTr("Signing in is optional unless your server restricts connections to authenticated users.")

            RowLayout {
                spacing: Theme.spaceSm

                HardButton {
                    primary: !RustDeskApiManager.loggedIn
                    visible: !RustDeskApiManager.loggedIn
                    text: qsTr("Sign In")
                    onClicked: {
                        var win = networkSettingsPage.Window.window
                        if (win && win.openRustDeskLoginDialog) {
                            win.openRustDeskLoginDialog()
                        }
                    }
                }

                HardButton {
                    visible: RustDeskApiManager.loggedIn
                    enabled: !RustDeskApiManager.syncingDirectory
                    text: RustDeskApiManager.syncingDirectory ? qsTr("Syncing...") : qsTr("Sync Directory")
                    onClicked: RustDeskApiManager.syncDirectory()
                }

                HardButton {
                    visible: RustDeskApiManager.loggedIn
                    text: qsTr("Sign Out")
                    onClicked: RustDeskApiManager.logout()
                }
            }
        }

        SettingsRow {
            applicable: RustDeskApiManager.oidcProviders.length > 0 && !RustDeskApiManager.loggedIn
            title: qsTr("Single Sign-On (OIDC)")
            searchKeywords: "oidc sso oauth login"
            description: RustDeskApiManager.oidcPolling
                         ? qsTr("Waiting for browser authorization (%1)...").arg(RustDeskApiManager.oidcProviderActive)
                         : qsTr("Sign in via an identity provider configured on your API server.")

            RowLayout {
                spacing: Theme.spaceSm

                Repeater {
                    model: RustDeskApiManager.oidcProviders
                    delegate: HardButton {
                        required property var modelData
                        enabled: !RustDeskApiManager.busy && !RustDeskApiManager.oidcPolling
                        text: String(modelData.name || "SSO")
                        onClicked: RustDeskApiManager.startOidcLogin(String(modelData.name || ""))
                    }
                }

                HardButton {
                    visible: RustDeskApiManager.oidcPolling
                    text: qsTr("Cancel SSO")
                    onClicked: RustDeskApiManager.cancelOidcLogin()
                }
            }
        }

        SettingsRow {
            applicable: RustDeskApiManager.lastError !== "" || RustDeskApiManager.statusMessage !== ""
            title: RustDeskApiManager.lastError !== "" ? qsTr("Account Notice") : qsTr("Account Status")
            description: RustDeskApiManager.lastError !== "" ? RustDeskApiManager.lastError : RustDeskApiManager.statusMessage
        }
    }
}
