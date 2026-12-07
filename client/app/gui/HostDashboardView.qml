import QtQuick 2.9
import QtQuick.Controls
import QtQuick.Layouts 1.3
import QtQuick.Window 2.2

import SunlightHostManager 1.0
import SunlightNetworkManager 1.0
import StreamingPreferences 1.0

import "theme"
import "settings"

FocusScope {
    id: hostDashboard
    readonly property bool usesOwnBackground: true
    objectName: qsTr("This PC Host")

    property string pinFeedbackText: ""
    property bool pinFeedbackOk: false

    // Hidden helper to copy Peer ID to system clipboard cleanly in Qt6 QML
    TextEdit {
        id: clipboardHelper
        visible: false
    }

    Image {
        anchors.fill: parent
        visible: StreamingPreferences.backgroundSource !== StreamingPreferences.BGS_NONE
        source: Window.window && Window.window.backgroundImageUrl !== ""
                ? Window.window.backgroundImageUrl
                : "qrc:/res/gura.png"
        fillMode: Image.PreserveAspectCrop
        z: -2
    }

    Rectangle {
        anchors.fill: parent
        visible: StreamingPreferences.backgroundSource !== StreamingPreferences.BGS_NONE
        color: Qt.rgba(Theme.ink.r, Theme.ink.g, Theme.ink.b,
                       StreamingPreferences.backgroundOverlayOpacity / 100.0)
        z: -1
    }

    SettingsScrollArea {
        id: hostScroll
        anchors {
            fill: parent
            topMargin: 72
            leftMargin: Theme.spaceLg
            rightMargin: Theme.spaceLg
            bottomMargin: Theme.spaceSm
        }

        Column {
            width: parent.width
            spacing: Theme.spaceLg

            // 1. Sunshine Host Engine Card
            SettingsCard {
                title: qsTr("Sunshine Host Engine")
                subtitle: qsTr("Manage the built-in Sunshine streaming host on this PC. Clients on LAN or remote P2P/Relay can stream this desktop and apps.")

                SettingsRow {
                    title: qsTr("Engine Status")
                    description: SunlightHostManager.hostInstalled
                                 ? qsTr("Binary: %1 (Base Port %2)").arg(SunlightHostManager.hostBinaryPath).arg(SunlightHostManager.hostBasePort)
                                 : qsTr("Sunshine executable was not found alongside Sunlight. Configure its path in Settings -> Host Engine.")

                    RowLayout {
                        spacing: Theme.spaceSm

                        Rectangle {
                            width: 10
                            height: 10
                            color: SunlightHostManager.hostRunning
                                   ? Theme.acid
                                   : (SunlightHostManager.hostInstalled ? Theme.textFaint : Theme.danger)
                        }

                        Text {
                            text: SunlightHostManager.hostStateText
                            color: SunlightHostManager.hostRunning ? Theme.acid : Theme.text
                            font.family: Theme.fontMono
                            font.pointSize: Theme.fontBody
                            font.bold: true
                        }

                        HardButton {
                            primary: !SunlightHostManager.hostRunning
                            enabled: SunlightHostManager.hostInstalled
                            text: SunlightHostManager.hostRunning ? qsTr("Stop Host") : qsTr("Start Host")
                            onClicked: {
                                if (SunlightHostManager.hostRunning) {
                                    SunlightHostManager.stopHost()
                                } else {
                                    SunlightHostManager.startHost()
                                }
                            }
                        }

                        HardButton {
                            enabled: SunlightHostManager.hostRunning
                            text: qsTr("Restart")
                            onClicked: SunlightHostManager.restartHost()
                        }

                        HardButton {
                            enabled: SunlightHostManager.hostRunning
                            text: qsTr("Web UI")
                            onClicked: SunlightHostManager.openWebUi()
                        }
                    }
                }

                SettingsRow {
                    applicable: SunlightHostManager.elevatedServiceAvailable
                    title: qsTr("Privilege & Session Mode")
                    description: SunlightHostManager.serviceInstalled
                                 ? (SunlightHostManager.serviceRunning
                                    ? qsTr("Running as elevated SYSTEM Service (UAC & Lock-Screen capture enabled).")
                                    : qsTr("SunlightHostService is installed (currently stopped)."))
                                 : qsTr("Running in standard User Mode. Install SYSTEM Service to capture UAC prompts, lock screen, and admin games.")

                    RowLayout {
                        spacing: Theme.spaceSm

                        HardButton {
                            visible: !SunlightHostManager.serviceInstalled
                            primary: true
                            text: qsTr("Install Elevated Service")
                            onClicked: SunlightHostManager.installSystemService()
                        }

                        HardButton {
                            visible: SunlightHostManager.serviceInstalled
                            text: qsTr("Uninstall Service")
                            onClicked: SunlightHostManager.uninstallSystemService()
                        }
                    }
                }

                SettingsRow {
                    applicable: SunlightHostManager.lastError !== ""
                    title: qsTr("Last Host Error")
                    description: SunlightHostManager.lastError
                }
            }

            // 2. Remote Access (RustDesk-style Peer ID & P2P/Relay) Card
            SettingsCard {
                title: qsTr("Remote Network (Non-LAN P2P & Relay)")
                subtitle: qsTr("Share your 9-digit Sunlight Peer ID so remote Sunlight clients can connect via NAT hole punching or relay without port forwarding.")

                SettingsRow {
                    title: qsTr("This PC Peer ID")
                    description: qsTr("Rendezvous Server: %1 · NAT Type: %2 · Active Tunnels: %3")
                                 .arg(SunlightNetworkManager.rendezvousServer)
                                 .arg(SunlightNetworkManager.natType)
                                 .arg(SunlightNetworkManager.incomingPeerCount)

                    RowLayout {
                        spacing: Theme.spaceSm

                        Text {
                            text: SunlightNetworkManager.peerId
                            color: Theme.accent
                            font.family: Theme.fontMono
                            font.pointSize: Theme.fontHeroTitle
                            font.bold: true
                        }

                        HardButton {
                            text: qsTr("Copy ID")
                            onClicked: {
                                clipboardHelper.text = SunlightNetworkManager.peerIdRaw
                                clipboardHelper.selectAll()
                                clipboardHelper.copy()
                            }
                        }
                    }
                }

                ToggleRow {
                    title: qsTr("Publish This PC via Sunlight Network")
                    description: SunlightNetworkManager.rendezvousConnected
                                 ? qsTr("Online and reachable via Peer ID (P2P UDP/TCP + Relay fallback).")
                                 : qsTr("Register this host with the configured Rendezvous server when enabled.")
                    checked: SunlightNetworkManager.hostPublishEnabled
                    onToggled: function(val) { SunlightNetworkManager.hostPublishEnabled = val }
                }

                SettingsRow {
                    title: qsTr("Network Diagnostics")
                    description: qsTr("Test whether your router uses cone (asymmetric) or symmetric NAT.")

                    RowLayout {
                        spacing: Theme.spaceSm

                        Rectangle {
                            width: 10
                            height: 10
                            color: SunlightNetworkManager.rendezvousConnected ? Theme.acid : Theme.textFaint
                        }

                        Text {
                            text: SunlightNetworkManager.rendezvousConnected ? qsTr("Rendezvous Online") : qsTr("Offline")
                            color: SunlightNetworkManager.rendezvousConnected ? Theme.acid : Theme.textDim
                            font.family: Theme.fontMono
                            font.pointSize: Theme.fontBody
                        }

                        HardButton {
                            text: qsTr("Test NAT")
                            onClicked: SunlightNetworkManager.probeNatAsync()
                        }
                    }
                }
            }

            // 3. Quick PIN Pairing Card
            SettingsCard {
                title: qsTr("Client PIN Pairing")
                subtitle: SunlightHostManager.pendingPairings.length > 0
                          ? qsTr("%1 pending pairing request(s) ready for PIN approval.").arg(SunlightHostManager.pendingPairings.length)
                          : qsTr("Start pairing on a Moonlight or Sunlight client, then enter the 4-digit PIN shown on that client.")

                SettingsRow {
                    title: qsTr("Approve Pending Client")
                    description: SunlightHostManager.pendingPairings.length > 0
                                 ? qsTr("Pending request from %1").arg(SunlightHostManager.pendingPairings[0].address || "client")
                                 : qsTr("Waiting for incoming pairing request...")

                    RowLayout {
                        spacing: Theme.spaceSm

                        HardTextField {
                            id: pinInput
                            placeholderText: qsTr("4-digit PIN")
                            maximumLength: 4
                            Layout.preferredWidth: 110
                        }

                        HardTextField {
                            id: clientNameInput
                            placeholderText: qsTr("Client Name")
                            Layout.preferredWidth: 160
                        }

                        HardButton {
                            primary: true
                            enabled: SunlightHostManager.hostRunning && pinInput.text.length === 4
                            text: qsTr("Approve PIN")
                            onClicked: {
                                SunlightHostManager.submitPin(pinInput.text, "", clientNameInput.text)
                            }
                        }
                    }
                }

                SettingsRow {
                    applicable: hostDashboard.pinFeedbackText !== ""
                    title: hostDashboard.pinFeedbackOk ? qsTr("Pairing Approved") : qsTr("Pairing Notice")
                    description: hostDashboard.pinFeedbackText
                }
            }

            // 4. Paired Clients & Logs Card
            SettingsCard {
                title: qsTr("Paired Clients (%1)").arg(SunlightHostManager.pairedClients.length)
                subtitle: qsTr("Manage devices authorized to stream from this PC.")

                Repeater {
                    model: SunlightHostManager.pairedClients
                    delegate: SettingsRow {
                        required property var modelData
                        title: modelData.name || qsTr("Paired Device")
                        description: qsTr("UUID: %1").arg(modelData.uuid || "")

                        HardButton {
                            text: qsTr("Unpair")
                            onClicked: SunlightHostManager.unpairClient(modelData.uuid)
                        }
                    }
                }

                SettingsRow {
                    applicable: SunlightHostManager.pairedClients.length === 0
                    title: qsTr("No Paired Clients")
                    description: qsTr("Pair a local or remote Sunlight/Moonlight client using the PIN card above.")
                }

                SettingsRow {
                    applicable: SunlightHostManager.pairedClients.length > 0
                    title: qsTr("Revoke All Clients")
                    description: qsTr("Remove every paired client certificate from Sunshine.")

                    HardButton {
                        text: qsTr("Unpair All")
                        onClicked: SunlightHostManager.unpairAllClients()
                    }
                }
            }

            SettingsCard {
                title: qsTr("Host Engine Logs")
                subtitle: qsTr("Live tail from Sunshine management API.")

                Item {
                    width: parent.width
                    implicitHeight: 180

                    Rectangle {
                        anchors.fill: parent
                        color: Theme.ink
                        border.width: 1
                        border.color: Theme.line

                        ScrollView {
                            anchors.fill: parent
                            anchors.margins: Theme.spaceSm

                            TextArea {
                                readOnly: true
                                text: SunlightHostManager.recentLogs !== ""
                                      ? SunlightHostManager.recentLogs
                                      : qsTr("Start the host engine to view live Sunshine logs.")
                                color: Theme.textDim
                                font.family: Theme.fontMono
                                font.pointSize: Theme.fontCaption
                                wrapMode: TextEdit.Wrap
                                background: Item {}
                            }
                        }
                    }
                }
            }
        }
    }

    Connections {
        target: SunlightHostManager
        function onPinResult(ok, message) {
            hostDashboard.pinFeedbackOk = ok
            hostDashboard.pinFeedbackText = message
            if (ok) {
                pinInput.clear()
            }
        }
    }
}
