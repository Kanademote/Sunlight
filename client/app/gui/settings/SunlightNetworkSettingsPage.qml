pragma ComponentBehavior: Bound
import QtQuick 2.9
import QtQuick.Controls
import QtQuick.Layouts 1.3
import "."
import "../theme"
import SunlightNetworkManager 1.0

Column {
    id: networkSettingsPage

    width: parent ? parent.width : 0
    spacing: Theme.spaceLg

    SettingsCard {
        searchCategory: "sunlight_network"
        title: qsTr("Sunlight Non-LAN P2P & Relay Network")
        subtitle: qsTr("RustDesk-compatible Rendezvous (hbbs) & Relay (hbbr) transport with Dual-Plane zero-HoL UDP video/audio streaming.")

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
            title: qsTr("Rendezvous Server (hbbs / sunlight-server)")
            searchKeywords: "rendezvous server hbbs id server"
            description: qsTr("Host and port of the signaling server (default port 21116).")

            HardTextField {
                id: rzField
                text: SunlightNetworkManager.rendezvousServer
                placeholderText: "127.0.0.1:21116"
                Layout.preferredWidth: 240
                onEditingFinished: SunlightNetworkManager.rendezvousServer = text
            }
        }

        SettingsRow {
            title: qsTr("Relay Server (hbbr)")
            searchKeywords: "relay server hbbr"
            description: qsTr("Optional override; leave blank to use the relay advertised by the rendezvous server (port 21117).")

            HardTextField {
                id: relayField
                text: SunlightNetworkManager.relayServer
                placeholderText: qsTr("Auto (from hbbs)")
                Layout.preferredWidth: 240
                onEditingFinished: SunlightNetworkManager.relayServer = text
            }
        }

        SettingsRow {
            title: qsTr("Server Public Key")
            searchKeywords: "server public key verification"
            description: qsTr("Base64 Ed25519 key from sunlight-server / hbbs id_ed25519.pub for end-to-end peer verification.")

            HardTextField {
                id: keyField
                text: SunlightNetworkManager.serverPublicKey
                placeholderText: qsTr("Optional base64 key")
                Layout.preferredWidth: 280
                onEditingFinished: SunlightNetworkManager.serverPublicKey = text
            }
        }

        SettingsRow {
            title: qsTr("Server Access Token")
            searchKeywords: "access token auth security"
            description: qsTr("Shared secret required when your sunlight-server enables --access-token authentication.")

            HardTextField {
                id: tokenField
                text: SunlightNetworkManager.accessToken
                echoMode: TextInput.Password
                placeholderText: qsTr("Optional access token")
                Layout.preferredWidth: 280
                onEditingFinished: SunlightNetworkManager.accessToken = text
            }
        }

        ToggleRow {
            title: qsTr("Enable P2P UDP Hole Punching (Dual-Plane)")
            searchKeywords: "p2p udp dual plane hole punch"
            description: qsTr("Recommended: sends video/audio/ENet as raw AEAD UDP datagrams with zero head-of-line blocking.")
            checked: SunlightNetworkManager.enableUdpP2p
            onToggled: function(val) { SunlightNetworkManager.enableUdpP2p = val }
        }

        ToggleRow {
            title: qsTr("Enable P2P TCP Hole Punching Fallback")
            searchKeywords: "p2p tcp hole punch"
            description: qsTr("Attempt simultaneous TCP open concurrently when UDP hole punching is blocked.")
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
            title: qsTr("Relay Fallback Delay (ms)")
            searchKeywords: "relay fallback delay"
            description: qsTr("Hold relay results for this duration while waiting for direct P2P hole punching to complete.")

            HardTextField {
                id: delayField
                text: String(SunlightNetworkManager.relayFallbackDelayMs)
                Layout.preferredWidth: 100
                onEditingFinished: {
                    var v = parseInt(text)
                    if (!isNaN(v)) {
                        SunlightNetworkManager.relayFallbackDelayMs = v
                    }
                }
            }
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
                        SunlightNetworkManager.serverPublicKey = keyField.text
                        SunlightNetworkManager.accessToken = tokenField.text
                        var d = parseInt(delayField.text)
                        if (!isNaN(d)) {
                            SunlightNetworkManager.relayFallbackDelayMs = d
                        }
                        SunlightNetworkManager.applyConfigAndRestart()
                    }
                }
            }
        }
    }
}
