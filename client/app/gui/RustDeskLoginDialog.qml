import QtQuick 2.9
import QtQuick.Controls
import QtQuick.Layouts 1.3

import RustDeskApiManager 1.0
import SunlightNetworkManager 1.0

import "theme"

NavigableDialog {
    id: loginDialog

    title: qsTr("RustDesk Account")
    standardButtons: DialogButtonBox.Close

    property string clipboardHint: ""
    property bool clipboardOk: false

    onOpened: {
        clipboardHint = ""
        RustDeskApiManager.clearFeedback()
        RustDeskApiManager.fetchLoginOptions()
        if (!RustDeskApiManager.loggedIn) {
            userField.forceActiveFocus()
        }
    }

    ColumnLayout {
        width: 440
        spacing: Theme.spaceMd

        // Server summary + one-click config import
        Panel {
            Layout.fillWidth: true
            implicitHeight: serverCol.implicitHeight + Theme.spaceMd * 2
            fill: Theme.surface
            borderColor: Theme.lineStrong
            borderWidth: 1
            shadowDepth: 2

            ColumnLayout {
                id: serverCol
                anchors {
                    left: parent.left
                    right: parent.right
                    top: parent.top
                    margins: Theme.spaceMd
                }
                spacing: Theme.spaceXs

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.spaceSm

                    Column {
                        Layout.fillWidth: true
                        spacing: 2

                        Text {
                            text: qsTr("API Server")
                            color: Theme.textDim
                            font.family: Theme.fontSans
                            font.pointSize: Theme.fontCaption
                            font.bold: true
                        }

                        Text {
                            text: SunlightNetworkManager.effectiveApiServer !== ""
                                  ? SunlightNetworkManager.effectiveApiServer
                                  : qsTr("Not configured (please paste or set ID/API server)")
                            color: SunlightNetworkManager.effectiveApiServer !== "" ? Theme.accent : Theme.danger
                            font.family: Theme.fontMono
                            font.pointSize: Theme.fontBody
                            elide: Text.ElideRight
                            width: parent.width
                        }
                    }

                    HardButton {
                        text: qsTr("Paste Config")
                        onClicked: {
                            var r = SunlightNetworkManager.importRustDeskServerConfigFromClipboard()
                            loginDialog.clipboardOk = (r.ok === true)
                            loginDialog.clipboardHint = r.message || ""
                        }
                    }
                }

                Text {
                    visible: loginDialog.clipboardHint !== ""
                    text: loginDialog.clipboardHint
                    color: loginDialog.clipboardOk ? Theme.acid : Theme.danger
                    font.family: Theme.fontSans
                    font.pointSize: Theme.fontCaption
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }
            }
        }

        // Logged-in account view
        ColumnLayout {
            visible: RustDeskApiManager.loggedIn
            Layout.fillWidth: true
            spacing: Theme.spaceSm

            Text {
                text: qsTr("Signed in as: %1 (%2)").arg(RustDeskApiManager.displayName).arg(RustDeskApiManager.username)
                color: Theme.text
                font.family: Theme.fontSans
                font.pointSize: Theme.fontRowTitle
                font.bold: true
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }

            Text {
                visible: RustDeskApiManager.email !== ""
                text: qsTr("Email: %1").arg(RustDeskApiManager.email)
                color: Theme.textDim
                font.family: Theme.fontMono
                font.pointSize: Theme.fontCaption
                Layout.fillWidth: true
            }

            RowLayout {
                Layout.fillWidth: true
                spacing: Theme.spaceSm

                HardButton {
                    primary: true
                    enabled: !RustDeskApiManager.syncingDirectory
                    text: RustDeskApiManager.syncingDirectory ? qsTr("Syncing...") : qsTr("Sync Directory")
                    onClicked: RustDeskApiManager.syncDirectory()
                }

                HardButton {
                    text: qsTr("Sign Out")
                    onClicked: RustDeskApiManager.logout()
                }
            }
        }

        // Logged-out sign-in form (Password, 2FA/Email Challenge, OIDC SSO)
        ColumnLayout {
            visible: !RustDeskApiManager.loggedIn
            Layout.fillWidth: true
            spacing: Theme.spaceSm

            // 2FA / Email verification challenge
            ColumnLayout {
                visible: RustDeskApiManager.challengeRequired
                Layout.fillWidth: true
                spacing: Theme.spaceSm

                Text {
                    text: RustDeskApiManager.challengeIsTotp
                          ? qsTr("Enter your 6-digit 2FA authenticator code:")
                          : qsTr("Enter the verification code sent to your email:")
                    color: Theme.text
                    font.family: Theme.fontSans
                    font.pointSize: Theme.fontRowTitle
                    font.bold: true
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                HardTextField {
                    id: codeField
                    placeholderText: "123456"
                    Layout.fillWidth: true
                    Keys.onReturnPressed: verifyCodeBtn.clicked()
                    Keys.onEnterPressed: verifyCodeBtn.clicked()
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.spaceSm

                    HardButton {
                        id: verifyCodeBtn
                        primary: true
                        enabled: !RustDeskApiManager.busy && codeField.text.trim() !== ""
                        text: qsTr("Verify Code")
                        onClicked: RustDeskApiManager.submitVerificationCode(codeField.text)
                    }

                    HardButton {
                        text: qsTr("Back")
                        onClicked: {
                            codeField.clear()
                            RustDeskApiManager.cancelChallenge()
                        }
                    }
                }
            }

            // Standard account/password login
            ColumnLayout {
                visible: !RustDeskApiManager.challengeRequired
                Layout.fillWidth: true
                spacing: Theme.spaceSm

                Text {
                    text: qsTr("Username")
                    color: Theme.textDim
                    font.family: Theme.fontSans
                    font.pointSize: Theme.fontCaption
                }

                HardTextField {
                    id: userField
                    placeholderText: qsTr("Account / Email")
                    Layout.fillWidth: true
                    Keys.onReturnPressed: passField.forceActiveFocus()
                }

                Text {
                    text: qsTr("Password")
                    color: Theme.textDim
                    font.family: Theme.fontSans
                    font.pointSize: Theme.fontCaption
                }

                HardTextField {
                    id: passField
                    echoMode: TextInput.Password
                    placeholderText: qsTr("Password")
                    Layout.fillWidth: true
                    Keys.onReturnPressed: loginSubmitBtn.clicked()
                    Keys.onEnterPressed: loginSubmitBtn.clicked()
                }

                RowLayout {
                    Layout.fillWidth: true
                    spacing: Theme.spaceSm

                    HardButton {
                        id: loginSubmitBtn
                        primary: true
                        enabled: !RustDeskApiManager.busy &&
                                 SunlightNetworkManager.effectiveApiServer !== "" &&
                                 userField.text.trim() !== "" &&
                                 passField.text !== ""
                        text: RustDeskApiManager.busy ? qsTr("Signing In...") : qsTr("Sign In")
                        onClicked: RustDeskApiManager.loginWithPassword(userField.text, passField.text)
                    }

                    HardButton {
                        enabled: !RustDeskApiManager.busy && SunlightNetworkManager.effectiveApiServer !== ""
                        text: qsTr("Refresh Login Options")
                        onClicked: RustDeskApiManager.fetchLoginOptions()
                    }
                }
            }

            // OIDC SSO Providers
            ColumnLayout {
                visible: RustDeskApiManager.oidcProviders.length > 0 && !RustDeskApiManager.challengeRequired
                Layout.fillWidth: true
                Layout.topMargin: Theme.spaceXs
                spacing: Theme.spaceXs

                Rectangle {
                    Layout.fillWidth: true
                    height: 1
                    color: Theme.line
                }

                Text {
                    text: qsTr("Third-Party / OIDC Single Sign-On")
                    color: Theme.textDim
                    font.family: Theme.fontSans
                    font.pointSize: Theme.fontCaption
                    font.bold: true
                }

                Flow {
                    Layout.fillWidth: true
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
                }
            }

            // Active OIDC browser authorization status
            ColumnLayout {
                visible: RustDeskApiManager.oidcPolling
                Layout.fillWidth: true
                spacing: Theme.spaceXs

                Text {
                    text: qsTr("Waiting for browser authorization (%1)...").arg(RustDeskApiManager.oidcProviderActive)
                    color: Theme.accent
                    font.family: Theme.fontSans
                    font.pointSize: Theme.fontCaption
                    wrapMode: Text.Wrap
                    Layout.fillWidth: true
                }

                RowLayout {
                    spacing: Theme.spaceSm

                    HardButton {
                        text: qsTr("Open Browser Again")
                        onClicked: Qt.openUrlExternally(RustDeskApiManager.oidcAuthUrl)
                    }

                    HardButton {
                        text: qsTr("Cancel SSO")
                        onClicked: RustDeskApiManager.cancelOidcLogin()
                    }
                }
            }
        }

        // Feedback area
        Text {
            visible: RustDeskApiManager.lastError !== "" || RustDeskApiManager.statusMessage !== ""
            text: RustDeskApiManager.lastError !== "" ? RustDeskApiManager.lastError : RustDeskApiManager.statusMessage
            color: RustDeskApiManager.lastError !== "" ? Theme.danger : Theme.acid
            font.family: Theme.fontSans
            font.pointSize: Theme.fontCaption
            wrapMode: Text.Wrap
            Layout.fillWidth: true
        }
    }
}
