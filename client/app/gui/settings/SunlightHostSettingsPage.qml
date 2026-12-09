pragma ComponentBehavior: Bound
import QtQuick 2.9
import QtQuick.Controls
import QtQuick.Layouts 1.3
import "."
import "../theme"
import SunlightHostManager 1.0

Column {
    id: hostSettingsPage

    width: parent ? parent.width : 0
    spacing: Theme.spaceLg

    SettingsCard {
        searchCategory: "sunlight_host"
        title: qsTr("Built-in Sunshine Host Engine")
        subtitle: qsTr("Configure how Sunlight launches and manages the bundled Sunshine game streaming host.")

        ToggleRow {
            title: qsTr("Auto-start Sunshine Host with Sunlight")
            searchKeywords: "auto start sunshine host engine"
            description: qsTr("Automatically start the local host engine when Sunlight launches.")
            checked: SunlightHostManager.autoStartHost
            onToggled: function(val) { SunlightHostManager.autoStartHost = val }
        }

        ToggleRow {
            applicable: SunlightHostManager.elevatedServiceAvailable
            title: qsTr("Run Host as Elevated Windows Service (SYSTEM)")
            searchKeywords: "windows service system elevation uac lock screen"
            description: qsTr("Recommended for UAC prompts, lock screen, and administrator game capture.")
            checked: SunlightHostManager.useSystemService
            onToggled: function(val) {
                SunlightHostManager.useSystemService = val
                if (val && !SunlightHostManager.serviceInstalled) {
                    SunlightHostManager.installSystemService()
                }
            }
        }

        SettingsRow {
            applicable: SunlightHostManager.elevatedServiceAvailable
            title: qsTr("SunlightHostService Status")
            searchKeywords: "install uninstall windows service"
            description: SunlightHostManager.serviceInstalled
                         ? (SunlightHostManager.serviceRunning ? qsTr("Installed & Running (SYSTEM)") : qsTr("Installed (Stopped)"))
                         : qsTr("Not installed")

            RowLayout {
                spacing: Theme.spaceSm

                HardButton {
                    visible: !SunlightHostManager.serviceInstalled
                    text: qsTr("Install Service")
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
            title: qsTr("Sunshine Executable Path")
            searchKeywords: "sunshine binary executable path"
            description: qsTr("Leave empty to auto-detect bundled host/sunshine. Current: %1")
                         .arg(SunlightHostManager.hostInstalled ? SunlightHostManager.hostBinaryPath : qsTr("Not found"))

            RowLayout {
                spacing: Theme.spaceSm

                HardTextField {
                    id: binPathField
                    text: SunlightHostManager.hostBinaryPath
                    placeholderText: qsTr("Auto-detect host/sunshine.exe")
                    Layout.preferredWidth: 260
                }

                HardButton {
                    text: qsTr("Apply")
                    onClicked: SunlightHostManager.hostBinaryPath = binPathField.text
                }
            }
        }

        SettingsRow {
            title: qsTr("Host Base Port")
            searchKeywords: "sunshine base port 47989"
            description: qsTr("Default 47989 (HTTPS 47984, Control API %1, RTSP 48010, UDP 47998-48000).")
                         .arg(SunlightHostManager.hostBasePort + 1)

            RowLayout {
                spacing: Theme.spaceSm

                HardTextField {
                    id: basePortField
                    text: String(SunlightHostManager.hostBasePort)
                    Layout.preferredWidth: 100
                }

                HardButton {
                    text: qsTr("Save")
                    onClicked: {
                        var p = parseInt(basePortField.text)
                        if (!isNaN(p)) {
                            SunlightHostManager.hostBasePort = p
                        }
                    }
                }
            }
        }

        SettingsRow {
            title: qsTr("Host Display Name & Streaming Parameters")
            searchKeywords: "host display name encoder capture method"
            description: qsTr("Current Host Name: %1 · Encoder: %2 · Capture: %3")
                         .arg(SunlightHostManager.hostDisplayName !== "" ? SunlightHostManager.hostDisplayName : qsTr("Default"))
                         .arg(SunlightHostManager.hostEncoder !== "" ? SunlightHostManager.hostEncoder : qsTr("Automatic"))
                         .arg(SunlightHostManager.hostCaptureMethod !== "" ? SunlightHostManager.hostCaptureMethod : qsTr("Automatic"))

            RowLayout {
                spacing: Theme.spaceSm

                HardTextField {
                    id: settingsHostNameField
                    text: SunlightHostManager.hostDisplayName
                    placeholderText: qsTr("PC Host Name")
                    Layout.preferredWidth: 180
                }

                HardButton {
                    primary: true
                    enabled: SunlightHostManager.hostRunning && settingsHostNameField.text.trim() !== ""
                    text: qsTr("Apply & Restart")
                    onClicked: {
                        SunlightHostManager.saveHostConfigAndRestart(
                            settingsHostNameField.text.trim(),
                            SunlightHostManager.hostEncoder,
                            SunlightHostManager.hostCaptureMethod)
                    }
                }
            }
        }

        ChoiceRow {
            title: qsTr("Host Encoding Quality")
            searchKeywords: "host quality nvenc qp aq preset"
            description: qsTr("Controls NVENC sharpness, Spatial AQ, two-pass analysis, and FEC overhead. Click 'Apply & Restart' above after changing.")
            selectedValue: SunlightHostManager.hostQualityPreset
            onValueActivated: function(value) {
                SunlightHostManager.hostQualityPreset = String(value)
            }

            model: ListModel {
                ListElement { text: qsTr("Low Latency (P1)"); val: "speed" }
                ListElement { text: qsTr("Balanced HD (P4 + Spatial AQ)"); val: "balanced" }
                ListElement { text: qsTr("Ultra Sharp (P6 + Full Two-Pass)"); val: "ultra" }
            }
        }
    }
}
