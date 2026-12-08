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
    readonly property alias glassBackdrop: pageBg
    objectName: qsTr("This PC Host")

    property string pinFeedbackText: ""
    property bool pinFeedbackOk: false
    property string appFeedbackText: ""
    property bool appFeedbackOk: false

    // Hidden helper to copy Peer ID to system clipboard cleanly in Qt6 QML
    TextEdit {
        id: clipboardHelper
        visible: false
    }

    Item {
        id: pageBg
        anchors.fill: parent
        z: -2

        Rectangle {
            anchors.fill: parent
            gradient: Gradient {
                GradientStop { position: 0.0; color: "#090E17" }
                GradientStop { position: 0.52; color: "#111C2D" }
                GradientStop { position: 1.0; color: "#0B1018" }
            }
        }

        Image {
            anchors.fill: parent
            visible: StreamingPreferences.backgroundSource !== StreamingPreferences.BGS_NONE
            source: Window.window && Window.window.backgroundImageUrl !== ""
                    ? Window.window.backgroundImageUrl
                    : "qrc:/res/gura.png"
            fillMode: Image.PreserveAspectCrop
        }

        Rectangle {
            anchors.fill: parent
            visible: StreamingPreferences.backgroundSource !== StreamingPreferences.BGS_NONE
            color: Qt.rgba(Theme.ink.r, Theme.ink.g, Theme.ink.b,
                           StreamingPreferences.backgroundOverlayOpacity / 100.0)
        }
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
                title: qsTr("Built-in Host Engine")
                subtitle: qsTr("Manage the integrated streaming host on this PC. Clients on LAN or remote P2P/Relay can stream this desktop and apps without any external browser UI.")

                SettingsRow {
                    title: qsTr("Engine Status")
                    description: SunlightHostManager.hostInstalled
                                 ? qsTr("Binary: %1 (Base Port %2)").arg(SunlightHostManager.hostBinaryPath).arg(SunlightHostManager.hostBasePort)
                                 : qsTr("Host executable was not found alongside Sunlight. Configure its path in Settings -> Host Engine.")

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

            // 3. Client PIN Pairing Authorization Card
            SettingsCard {
                title: qsTr("Client PIN Pairing")
                subtitle: SunlightHostManager.pendingPairings.length > 0
                          ? qsTr("%1 pending pairing request(s) waiting for PIN authorization.").arg(SunlightHostManager.pendingPairings.length)
                          : qsTr("Initiate pairing on any Sunlight or Moonlight client, then enter the 4-digit PIN here to authorize access.")

                Repeater {
                    model: SunlightHostManager.pendingPairings
                    delegate: SettingsRow {
                        required property var modelData
                        title: qsTr("Pending Request: %1").arg(modelData.name || modelData.address || qsTr("Client"))
                        description: qsTr("Address: %1 · Session ID: %2")
                                     .arg(modelData.address || "-")
                                     .arg(modelData.id || "")

                        RowLayout {
                            spacing: Theme.spaceSm

                            HardTextField {
                                id: requestPinField
                                placeholderText: qsTr("4-digit PIN")
                                maximumLength: 4
                                Layout.preferredWidth: 100
                            }

                            HardTextField {
                                id: requestNameField
                                text: modelData.name || ""
                                placeholderText: qsTr("Device Name")
                                Layout.preferredWidth: 140
                            }

                            HardButton {
                                primary: true
                                enabled: SunlightHostManager.hostRunning && requestPinField.text.length === 4
                                text: qsTr("Approve")
                                onClicked: SunlightHostManager.submitPin(requestPinField.text, modelData.id || "", requestNameField.text)
                            }

                            HardButton {
                                enabled: SunlightHostManager.hostRunning
                                text: qsTr("Reject")
                                onClicked: SunlightHostManager.rejectPairing(modelData.id || "")
                            }
                        }
                    }
                }

                SettingsRow {
                    title: qsTr("Manual PIN Authorization")
                    description: SunlightHostManager.pendingPairings.length > 0
                                 ? qsTr("Or submit a 4-digit PIN manually for the active pairing request.")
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

            // 4. Paired Clients Card
            SettingsCard {
                title: qsTr("Paired Clients (%1)").arg(SunlightHostManager.pairedClients.length)
                subtitle: qsTr("Manage devices authorized to stream from this PC.")

                Repeater {
                    model: SunlightHostManager.pairedClients
                    delegate: SettingsRow {
                        required property var modelData
                        title: modelData.name || qsTr("Paired Device")
                        description: qsTr("UUID: %1").arg(modelData.uuid || "")

                        RowLayout {
                            spacing: Theme.spaceSm

                            HardButton {
                                text: modelData.enabled === false ? qsTr("Enable") : qsTr("Disable")
                                onClicked: SunlightHostManager.setClientEnabled(modelData.uuid, modelData.enabled === false)
                            }

                            HardButton {
                                text: qsTr("Unpair")
                                onClicked: SunlightHostManager.unpairClient(modelData.uuid)
                            }
                        }
                    }
                }

                SettingsRow {
                    applicable: SunlightHostManager.pairedClients.length === 0
                    title: qsTr("No Paired Clients")
                    description: qsTr("Pair a local or remote Sunlight client using the PIN card above.")
                }

                SettingsRow {
                    applicable: SunlightHostManager.pairedClients.length > 0
                    title: qsTr("Revoke All Clients")
                    description: qsTr("Remove every paired client certificate from the local host.")

                    HardButton {
                        text: qsTr("Unpair All")
                        onClicked: SunlightHostManager.unpairAllClients()
                    }
                }
            }

            // 5. Native Host Streaming Parameters
            SettingsCard {
                title: qsTr("Host Streaming Parameters")
                subtitle: qsTr("Configure host display name, hardware encoder, and screen capture method directly in Sunlight.")

                SettingsRow {
                    title: qsTr("Host Display Name")
                    description: qsTr("Name advertised to clients on LAN and P2P lists.")

                    HardTextField {
                        id: hostNameField
                        text: SunlightHostManager.hostDisplayName
                        placeholderText: qsTr("PC Host Name")
                        Layout.preferredWidth: 220
                    }
                }

                SettingsRow {
                    title: qsTr("Video Encoder")
                    description: qsTr("Leave Automatic or pick NVIDIA NVENC, Intel QuickSync, AMD AMF, or Software.")

                    AutoResizingComboBox {
                        id: encoderBox
                        model: [
                            { label: qsTr("Automatic"), val: "" },
                            { label: "NVIDIA NVENC", val: "nvenc" },
                            { label: "Intel QuickSync", val: "quicksync" },
                            { label: "AMD AMF / VCE", val: "amdvce" },
                            { label: qsTr("Software (x264)"), val: "software" }
                        ]
                        textRole: "label"
                        currentIndex: {
                            for (var i = 0; i < model.length; ++i) {
                                if (model[i].val === SunlightHostManager.hostEncoder) return i
                            }
                            return 0
                        }
                    }
                }

                SettingsRow {
                    title: qsTr("Capture Method")
                    description: qsTr("Windows Graphics Capture (WGC) supports HDR & multi-monitor well; DXGI Desktop Duplication offers minimal latency.")

                    RowLayout {
                        spacing: Theme.spaceSm

                        AutoResizingComboBox {
                            id: captureBox
                            model: [
                                { label: qsTr("Automatic"), val: "" },
                                { label: "DXGI Desktop Duplication", val: "ddx" },
                                { label: "Windows Graphics Capture (WGC)", val: "wgc" }
                            ]
                            textRole: "label"
                            currentIndex: {
                                for (var i = 0; i < model.length; ++i) {
                                    if (model[i].val === SunlightHostManager.hostCaptureMethod) return i
                                }
                                return 0
                            }
                        }

                        HardButton {
                            primary: true
                            enabled: SunlightHostManager.hostRunning
                            text: qsTr("Save & Restart Host")
                            onClicked: {
                                var enc = encoderBox.model[encoderBox.currentIndex].val
                                var cap = captureBox.model[captureBox.currentIndex].val
                                SunlightHostManager.saveHostConfigAndRestart(hostNameField.text, enc, cap)
                            }
                        }
                    }
                }
            }

            // 6. Shared Applications Management
            SettingsCard {
                title: qsTr("Shared Applications (%1)").arg(SunlightHostManager.apps.length)
                subtitle: qsTr("Applications exposed by this host to paired remote and LAN clients.")

                Repeater {
                    model: SunlightHostManager.apps
                    delegate: SettingsRow {
                        required property var modelData
                        required property int index
                        title: modelData.name || qsTr("Application")
                        description: modelData.cmd && modelData.cmd !== ""
                                     ? modelData.cmd
                                     : qsTr("Desktop Session (Built-in)")

                        HardButton {
                            enabled: SunlightHostManager.hostRunning && (modelData.name !== "Desktop" || index > 0)
                            text: qsTr("Remove")
                            onClicked: SunlightHostManager.deleteHostApp(index)
                        }
                    }
                }

                SettingsRow {
                    title: qsTr("Add Application")
                    description: qsTr("Expose a new game or program without opening an external browser.")

                    ColumnLayout {
                        spacing: Theme.spaceXs
                        Layout.preferredWidth: 420

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.spaceXs

                            HardTextField {
                                id: newAppNameField
                                placeholderText: qsTr("App Name")
                                Layout.preferredWidth: 130
                            }

                            HardTextField {
                                id: newAppCmdField
                                placeholderText: qsTr("Command / .exe Path")
                                Layout.fillWidth: true
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: Theme.spaceXs

                            HardTextField {
                                id: newAppDirField
                                placeholderText: qsTr("Working Directory (optional)")
                                Layout.fillWidth: true
                            }

                            HardButton {
                                primary: true
                                enabled: SunlightHostManager.hostRunning && newAppNameField.text.trim() !== ""
                                text: qsTr("Add App")
                                onClicked: {
                                    SunlightHostManager.saveHostApp(
                                        -1,
                                        newAppNameField.text.trim(),
                                        newAppCmdField.text.trim(),
                                        newAppDirField.text.trim(),
                                        true)
                                    newAppNameField.clear()
                                    newAppCmdField.clear()
                                    newAppDirField.clear()
                                }
                            }
                        }
                    }
                }

                SettingsRow {
                    applicable: hostDashboard.appFeedbackText !== ""
                    title: hostDashboard.appFeedbackOk ? qsTr("Application Updated") : qsTr("Application Error")
                    description: hostDashboard.appFeedbackText
                }
            }

            // 7. Host Engine Logs
            SettingsCard {
                title: qsTr("Host Engine Logs")
                subtitle: qsTr("Live tail from the built-in host management API.")

                SettingsRow {
                    title: qsTr("Refresh Host State & Logs")
                    description: qsTr("Pull latest paired clients, apps, and host diagnostic logs.")

                    HardButton {
                        text: qsTr("Refresh Now")
                        onClicked: SunlightHostManager.refreshStatus()
                    }
                }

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
                                      : qsTr("Start the host engine to view live host logs.")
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
        function onAppOperationResult(ok, message) {
            hostDashboard.appFeedbackOk = ok
            hostDashboard.appFeedbackText = message
        }
    }
}
