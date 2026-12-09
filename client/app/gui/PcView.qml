import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window
import Qt.labs.platform 1.1
import QtCore

import ComputerModel 1.0
import ComputerFilterModel 1.0
import ComputerManager 1.0
import StreamingPreferences 1.0
import SystemProperties 1.0
import SdlGamepadKeyNavigation 1.0
import ImageUtils 1.0
import RustDeskApiManager 1.0
import SunlightNetworkManager 1.0

import "theme"
import "Brand.js" as Brand

FocusScope {
    id: pcView

    // 这一页自带壁纸，main.qml 不用再垫一层
    readonly property bool usesOwnBackground: true
    property ComputerModel computerModel: createModel()
    readonly property string currentBgUrl: backgroundImage.currentImageUrl
    objectName: qsTr("Computers")

    focus: true
    activeFocusOnTab: true

    function reloadBackgroundFromPreferences(forceRefresh) {
        backgroundImage.reloadFromPreferences(forceRefresh === true)
    }

    function applyLocalBackgroundImage(fileUrl) {
        var validationError = imageUtils.validateLocalBackgroundImage(fileUrl)
        if (validationError !== "") {
            errorDialog.text = validationError
            errorDialog.open()
            return false
        }

        StreamingPreferences.backgroundImageLocalPath = fileUrl
        StreamingPreferences.save()
        return true
    }

    onCurrentBgUrlChanged: {
        if (Window.window) {
            Window.window.backgroundImageUrl = currentBgUrl
        }
    }

    StackView.onActivated: {
        ComputerManager.computerAddCompleted.connect(addComplete)
        ComputerManager.remotePeerAddFailed.connect(remoteAddFailed)
        backgroundImage.reloadFromPreferences(false)

        if (SdlGamepadKeyNavigation.gamepadUiNavigationEnabled() &&
            SdlGamepadKeyNavigation.getConnectedGamepads() > 0) {
            if (onlineModel.count > 0 && onlineGrid.currentIndex === -1) {
                onlineGrid.currentIndex = 0
                onlineGrid.forceActiveFocus()
            } else if (lanModel.count > 0 && lanGrid.currentIndex === -1) {
                lanGrid.currentIndex = 0
                lanGrid.forceActiveFocus()
            }
        }
    }

    StackView.onDeactivating: {
        ComputerManager.computerAddCompleted.disconnect(addComplete)
        ComputerManager.remotePeerAddFailed.disconnect(remoteAddFailed)
    }

    Connections {
        target: StreamingPreferences
        function onBackgroundConfigurationChanged() {
            pcView.reloadBackgroundFromPreferences(true)
        }
    }

    function pairingComplete(error) {
        pairDialog.close()

        if (error !== undefined) {
            errorDialog.text = error
            errorDialog.helpText = ""
            errorDialog.open()
        }
    }

    function addComplete(success, detectedPortBlocking) {
        if (!success) {
            errorDialog.text = qsTr("Unable to connect to the specified PC.")

            if (detectedPortBlocking) {
                errorDialog.text += "\n\n" + Brand.text(qsTr("This PC's Internet connection is blocking Moonlight. Streaming over the Internet may not work while connected to this network."))
            } else {
                errorDialog.helpText = qsTr("Click the Help button for possible solutions.")
            }

            errorDialog.open()
        }
    }

    function remoteAddFailed(peerId, errorMessage, mayNeedLogin) {
        remoteAddErrorDialog.peerId = peerId || ""
        remoteAddErrorDialog.errorText = errorMessage || qsTr("Failed to connect to remote Peer ID.")
        remoteAddErrorDialog.suggestLogin = (mayNeedLogin === true) || !RustDeskApiManager.loggedIn
        remoteAddErrorDialog.open()
    }

    function createModel() {
        var model = Qt.createQmlObject('import ComputerModel 1.0; ComputerModel {}', pcView, '')
        model.initialize(ComputerManager)
        model.pairingCompleted.connect(pairingComplete)
        model.connectionTestCompleted.connect(testConnectionDialog.connectionTestComplete)
        return model
    }

    function openAppView(computerIndex, computerName, showHiddenGames) {
        function fail(reason) {
            console.error("Failed to open AppView.qml: " + reason)
            errorDialog.text = qsTr("Unable to open the app list for %1.").arg(computerName)
            errorDialog.helpText = reason
            errorDialog.open()
        }

        var component = Qt.createComponent("AppView.qml")
        if (component.status !== Component.Ready) {
            fail(component.errorString())
            return
        }

        var properties = {"computerIndex": computerIndex, "objectName": computerName}
        if (showHiddenGames === true) {
            properties.showHiddenGames = true
        }

        var appView = component.createObject(stackView, properties)
        if (!appView) {
            fail(component.errorString())
            return
        }

        stackView.push(appView)
    }

    function showAddressSelectionForComputer(computerIndex, computerName, openAppAfterSelection) {
        var addresses = computerModel.getConnectionAddressesForComputer(computerIndex)

        var realAddressCount = 0
        for (var i = 0; i < addresses.length; i++) {
            if (!addresses[i].isAuto) {
                realAddressCount++
            }
        }

        if (realAddressCount === 0) {
            errorDialog.text = qsTr("No connection IP addresses are available for %1.").arg(computerName)
            errorDialog.helpText = ""
            errorDialog.open()
            return
        }

        if (realAddressCount === 1) {
            if (openAppAfterSelection === true) {
                openAppView(computerIndex, computerName, false)
            }
            return
        }

        selectAddressDialog.pcIndex = computerIndex
        selectAddressDialog.pcName = computerName
        selectAddressDialog.openAppAfterSelection = openAppAfterSelection === true
        selectAddressDialog.addresses = addresses
        selectAddressDialog.promptText = qsTr("Choose the IP address to connect to %1:").arg(computerName)
        selectAddressDialog.open()
    }

    ComputerFilterModel {
        id: onlineModel
        sourceModel: pcView.computerModel
        remoteOnly: true
    }

    ComputerFilterModel {
        id: lanModel
        sourceModel: pcView.computerModel
        remoteOnly: false
    }

    // 共享主机格子委托（在线服务与局域网分组共用一套视觉和右键交互，所有操作映射回 sourceIndex）
    Component {
        id: computerDelegate

        NavigableItemDelegate {
            id: pcDelegateItem
            width: 240
            height: 256
            grid: GridView.view

            property alias pcContextMenu: pcContextMenuLoader.item
            property int pendingMenuRequest: 0

            function openContextMenu(atCursor) {
                if (!pcContextMenuLoader.item) {
                    pendingMenuRequest = atCursor ? 2 : 1
                    return
                }

                pendingMenuRequest = 0
                if (atCursor && pcContextMenuLoader.item.popup) {
                    pcContextMenuLoader.item.popup()
                } else {
                    pcContextMenuLoader.item.open()
                }
            }

            Rectangle {
                id: pcIcon
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.top: parent.top
                anchors.topMargin: 10
                width: 160
                height: 160
                radius: width / 2
                color: {
                    var hash = 0;
                    for (var i = 0; i < model.name.length; i++) {
                        hash = model.name.charCodeAt(i) + ((hash << 5) - hash);
                    }
                    var hex = '#';
                    for (var j = 0; j < 3; j++) {
                        var value = (hash >> (j * 8)) & 0xFF;
                        hex += ('00' + value.toString(16)).substr(-2);
                    }
                    return hex;
                }

                Image {
                    id: moonMask
                    anchors.fill: parent
                    source: "qrc:/res/moon-mask.png"
                    opacity: 0.7
                    fillMode: Image.PreserveAspectFit

                    property real rotationAngle: {
                        var hash = 0;
                        for (var i = 0; i < model.name.length; i++) {
                            hash = model.name.charCodeAt(i) + ((hash << 5) - hash);
                        }
                        return (hash % 180);
                    }

                    rotation: rotationAngle
                }

                Text {
                    anchors.centerIn: parent
                    text: model.name ? model.name.charAt(0).toUpperCase() : "?"
                    font.pixelSize: parent.width * 0.6
                    font.bold: true
                    color: parent.color
                }
            }

            Image {
                id: stateIcon
                anchors {
                    right: pcIcon.right
                    bottom: pcIcon.bottom
                    rightMargin: 5
                    bottomMargin: 5
                }
                visible: !model.statusUnknown && (!model.online || !model.paired)
                source: !model.online ? "qrc:/res/warning_FILL1_wght300_GRAD200_opsz24.svg" : "qrc:/res/baseline-lock-24px.svg"
                sourceSize {
                    width: !model.online ? 32 : 28
                    height: !model.online ? 32 : 28
                }
                opacity: 0.85
            }

            Rectangle {
                id: statusUnknownSpinner
                anchors.horizontalCenter: pcIcon.horizontalCenter
                anchors.verticalCenter: pcIcon.verticalCenter
                width: 160
                height: 160
                color: "transparent"
                visible: model.statusUnknown

                Image {
                    id: spinnerImage
                    anchors.centerIn: parent
                    width: 160
                    height: 160
                    source: "qrc:/res/loading.svg"

                    RotationAnimation {
                        target: spinnerImage
                        property: "rotation"
                        from: 0
                        to: 360
                        duration: 1500
                        loops: Animation.Infinite
                        running: statusUnknownSpinner.visible
                    }
                }
            }

            Rectangle {
                id: transportBadge
                visible: model.isSunlightRemote
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.top: pcIcon.bottom
                anchors.topMargin: 4
                color: model.transportMode === "relay" ? Theme.surface2 : Theme.accentSoft
                border.width: 1
                border.color: model.transportMode === "relay" ? Theme.lineStrong : Theme.accent
                height: 18
                width: badgeText.implicitWidth + 12

                Text {
                    id: badgeText
                    anchors.centerIn: parent
                    text: {
                        if (!model.transportMode) return "ID " + model.sunlightPeerId
                        var m = model.transportMode.toUpperCase().replace("_", " ")
                        return model.tunnelRtt > 0 ? (m + " · " + model.tunnelRtt + "ms") : m
                    }
                    color: model.transportMode === "relay" ? Theme.textDim : Theme.accent
                    font.family: Theme.fontMono
                    font.pointSize: 8
                    font.bold: true
                }
            }

            Label {
                id: pcNameText
                text: model.name
                width: parent.width
                anchors.top: pcIcon.bottom
                anchors.topMargin: model.isSunlightRemote ? 26 : 20
                anchors.bottom: parent.bottom
                font.pointSize: 15
                horizontalAlignment: Text.AlignHCenter
                wrapMode: Text.Wrap
                elide: Text.ElideRight
            }

            Loader {
                id: pcContextMenuLoader
                asynchronous: true
                onLoaded: {
                    if (pcContextMenuLoader.parent.pendingMenuRequest !== 0) {
                        if (pcView.StackView.status === StackView.Active) {
                            pcContextMenuLoader.parent.openContextMenu(
                                pcContextMenuLoader.parent.pendingMenuRequest === 2)
                        } else {
                            pcContextMenuLoader.parent.pendingMenuRequest = 0
                        }
                    }
                }
                sourceComponent: NavigableMenu {
                    id: pcContextMenu
                    initiator: pcContextMenuLoader.parent
                    MenuItem {
                        text: qsTr("PC Status: %1").arg(model.online ? qsTr("Online") : qsTr("Offline"))
                        font.bold: true
                        enabled: false
                    }
                    NavigableMenuItem {
                        text: qsTr("View All Apps")
                        onTriggered: pcView.openAppView(model.sourceIndex, model.name, true)
                        visible: model.online && model.paired
                    }
                    NavigableMenuItem {
                        text: qsTr("Select Connection IP")
                        onTriggered: pcView.showAddressSelectionForComputer(model.sourceIndex, model.name, false)
                        visible: model.online && model.paired && pcView.computerModel.hasMultipleConnectionAddresses(model.sourceIndex)
                    }
                    NavigableMenuItem {
                        text: qsTr("Wake PC")
                        onTriggered: pcView.computerModel.wakeComputer(model.sourceIndex)
                        visible: !model.online && model.wakeable
                    }
                    NavigableMenuItem {
                        text: qsTr("Test Network")
                        onTriggered: {
                            pcView.computerModel.testConnectionForComputer(model.sourceIndex)
                            testConnectionDialog.open()
                        }
                    }
                    NavigableMenuItem {
                        text: qsTr("Rename PC")
                        onTriggered: {
                            renamePcDialog.pcIndex = model.sourceIndex
                            renamePcDialog.originalName = model.name
                            renamePcDialog.open()
                        }
                    }
                    NavigableMenuItem {
                        text: qsTr("Delete PC")
                        onTriggered: {
                            deletePcDialog.pcIndex = model.sourceIndex
                            deletePcDialog.pcName = model.name
                            deletePcDialog.open()
                        }
                    }
                    NavigableMenuItem {
                        text: qsTr("View Details")
                        onTriggered: {
                            showPcDetailsDialog.pcDetails = model.details
                            showPcDetailsDialog.open()
                        }
                    }
                }
            }

            onClicked: {
                var srcIdx = model.sourceIndex
                if (model.online) {
                    if (!model.serverSupported) {
                        errorDialog.text = Brand.text(qsTr("The version of GeForce Experience on %1 is not supported by this build of Moonlight. You must update Moonlight to stream from %1.")).arg(model.name)
                        errorDialog.helpText = ""
                        errorDialog.open()
                    } else if (model.paired) {
                        pcView.openAppView(srcIdx, model.name, false)
                    } else {
                        var pin = pcView.computerModel.generatePinString()
                        pcView.computerModel.pairComputer(srcIdx, pin)
                        pairDialog.pin = pin
                        pairDialog.open()
                    }
                } else {
                    openContextMenu(false)
                }
            }

            onPressAndHold: openContextMenu(true)

            MouseArea {
                anchors.fill: parent
                acceptedButtons: Qt.RightButton
                onClicked: parent.pressAndHold()
            }

            Keys.onMenuPressed: openContextMenu(false)

            Keys.onDeletePressed: {
                deletePcDialog.pcIndex = model.sourceIndex
                deletePcDialog.pcName = model.name
                deletePcDialog.open()
            }
        }
    }

    Flickable {
        id: categoriesFlickable
        anchors {
            fill: parent
            topMargin: 72
            leftMargin: Theme.spaceLg
            rightMargin: Theme.spaceLg
            bottomMargin: Theme.spaceMd
        }
        contentWidth: width
        contentHeight: sectionsColumn.implicitHeight + Theme.spaceLg
        clip: true
        ScrollBar.vertical: ScrollBar {}

        Column {
            id: sectionsColumn
            width: categoriesFlickable.width
            spacing: Theme.spaceLg

            // 1. 在线服务（P2P / Relay 远程节点）
            Column {
                width: parent.width
                spacing: Theme.spaceSm

                RowLayout {
                    width: parent.width
                    spacing: Theme.spaceSm

                    Column {
                        Layout.fillWidth: true
                        spacing: 2

                        RowLayout {
                            spacing: Theme.spaceSm

                            Text {
                                text: qsTr("Online Services (P2P / Relay)")
                                color: Theme.text
                                font.family: Theme.fontSans
                                font.pointSize: Theme.fontCardTitle
                                font.weight: Font.Bold
                            }

                            Rectangle {
                                color: Theme.surface2
                                border.width: 1
                                border.color: Theme.lineStrong
                                width: onlineCountText.implicitWidth + 14
                                height: 22

                                Text {
                                    id: onlineCountText
                                    anchors.centerIn: parent
                                    text: String(onlineModel.count)
                                    color: Theme.accent
                                    font.family: Theme.fontMono
                                    font.pointSize: Theme.fontCaption
                                    font.bold: true
                                }
                            }
                        }

                        Text {
                            text: qsTr("Remote hosts added by 9-digit Peer ID via NAT hole punching or relay.")
                            color: Theme.textDim
                            font.family: Theme.fontSans
                            font.pointSize: Theme.fontCaption
                        }
                    }

                    HardButton {
                        visible: !RustDeskApiManager.loggedIn
                        text: qsTr("Sign In")
                        onClicked: window.openRustDeskLoginDialog()
                    }

                    HardButton {
                        visible: RustDeskApiManager.loggedIn
                        enabled: !RustDeskApiManager.syncingDirectory
                        text: RustDeskApiManager.syncingDirectory ? qsTr("Syncing...") : qsTr("Sync Directory")
                        onClicked: RustDeskApiManager.syncDirectory()
                    }

                    HardButton {
                        visible: RustDeskApiManager.loggedIn
                        text: qsTr("+ Add to Book")
                        onClicked: {
                            abPeerDialog.editMode = false
                            abPeerDialog.peerIdValue = ""
                            abPeerDialog.aliasValue = ""
                            abPeerDialog.noteValue = ""
                            abPeerDialog.tagsTextValue = ""
                            abPeerDialog.open()
                        }
                    }

                    HardButton {
                        primary: onlineModel.count === 0
                        text: qsTr("+ Add Peer ID")
                        onClicked: window.openAddPcDialog(true)
                    }
                }

                Rectangle {
                    width: parent.width
                    height: 1
                    color: Theme.line
                }

                GridView {
                    id: onlineGrid
                    visible: onlineModel.count > 0
                    width: parent.width
                    readonly property int cols: Math.max(1, Math.floor(width / 240))
                    cellWidth: Math.floor(width / cols)
                    cellHeight: 268
                    height: Math.ceil(onlineModel.count / cols) * cellHeight
                    interactive: false
                    model: onlineModel
                    delegate: computerDelegate
                }

                Rectangle {
                    visible: onlineModel.count === 0
                    width: parent.width
                    implicitHeight: onlineEmptyRow.implicitHeight + Theme.spaceMd * 2
                    color: Qt.rgba(Theme.surface.r, Theme.surface.g, Theme.surface.b, 0.72)
                    border.width: 1
                    border.color: Theme.line

                    RowLayout {
                        id: onlineEmptyRow
                        anchors {
                            fill: parent
                            margins: Theme.spaceMd
                        }
                        spacing: Theme.spaceMd

                        Text {
                            Layout.fillWidth: true
                            text: qsTr("No online remote hosts added yet. Click \"+ Add Peer ID\" to connect across the Internet.")
                            color: Theme.textDim
                            font.family: Theme.fontMono
                            font.pointSize: Theme.fontBody
                            wrapMode: Text.Wrap
                        }
                    }
                }

                // 云端地址簿 & 设备组目录（登录后自动显示）
                Rectangle {
                    id: cloudDirectoryPanel
                    visible: RustDeskApiManager.loggedIn || RustDeskApiManager.directoryPeers.length > 0
                    width: parent.width
                    implicitHeight: cloudDirCol.implicitHeight + Theme.spaceMd * 2
                    color: Qt.rgba(Theme.surface.r, Theme.surface.g, Theme.surface.b, 0.80)
                    border.width: 1
                    border.color: Theme.lineStrong

                    Column {
                        id: cloudDirCol
                        anchors {
                            left: parent.left
                            right: parent.right
                            top: parent.top
                            margins: Theme.spaceMd
                        }
                        spacing: Theme.spaceSm

                        RowLayout {
                            width: parent.width
                            spacing: Theme.spaceSm

                            Text {
                                text: qsTr("Cloud Directory (%1)").arg(RustDeskApiManager.displayName || RustDeskApiManager.username)
                                color: Theme.text
                                font.family: Theme.fontSans
                                font.pointSize: Theme.fontRowTitle
                                font.bold: true
                            }

                            HardButton {
                                primary: RustDeskApiManager.selectedSourceFilter === "all"
                                text: qsTr("All")
                                onClicked: RustDeskApiManager.selectedSourceFilter = "all"
                            }

                            HardButton {
                                primary: RustDeskApiManager.selectedSourceFilter === "ab"
                                text: qsTr("Address Book")
                                onClicked: RustDeskApiManager.selectedSourceFilter = "ab"
                            }

                            HardButton {
                                primary: RustDeskApiManager.selectedSourceFilter === "group"
                                text: qsTr("Device Groups")
                                onClicked: RustDeskApiManager.selectedSourceFilter = "group"
                            }

                            Item { Layout.fillWidth: true }

                            HardTextField {
                                id: dirSearchField
                                placeholderText: qsTr("Search ID / Name / Group...")
                                Layout.preferredWidth: 220
                                text: RustDeskApiManager.searchFilter
                                onTextChanged: RustDeskApiManager.searchFilter = text
                            }

                            HardButton {
                                text: qsTr("+ Tag")
                                onClicked: {
                                    tagNameField.clear()
                                    addTagDialog.open()
                                }
                            }
                        }

                        // 多地址簿切换条（个人 + 共享地址簿）
                        Flow {
                            width: parent.width
                            spacing: Theme.spaceXs
                            visible: RustDeskApiManager.addressBookProfiles.length > 1

                            Repeater {
                                model: RustDeskApiManager.addressBookProfiles
                                delegate: HardButton {
                                    required property var modelData
                                    primary: RustDeskApiManager.currentAbGuid === String(modelData.guid || "")
                                    text: String(modelData.name || "") + (modelData.readOnly ? qsTr(" (RO)") : "")
                                    onClicked: RustDeskApiManager.currentAbGuid = String(modelData.guid || "")
                                }
                            }
                        }

                        // 标签筛选条
                        Flow {
                            width: parent.width
                            spacing: Theme.spaceXs
                            visible: RustDeskApiManager.addressBookTags.length > 0 && RustDeskApiManager.selectedSourceFilter !== "group"

                            HardButton {
                                primary: RustDeskApiManager.selectedTagFilter === ""
                                text: qsTr("All Tags")
                                onClicked: RustDeskApiManager.selectedTagFilter = ""
                            }

                            Repeater {
                                model: RustDeskApiManager.addressBookTags
                                delegate: Row {
                                    required property var modelData
                                    spacing: 2

                                    HardButton {
                                        primary: RustDeskApiManager.selectedTagFilter === String(modelData.name || "")
                                        text: String(modelData.name || "")
                                        onClicked: RustDeskApiManager.selectedTagFilter = String(modelData.name || "")
                                    }

                                    HardButton {
                                        text: "x"
                                        onClicked: RustDeskApiManager.deleteTag(RustDeskApiManager.currentAbGuid, String(modelData.name || ""))
                                    }
                                }
                            }
                        }

                        // 提示或空状态
                        Text {
                            visible: RustDeskApiManager.directoryTotalCount === 0
                            width: parent.width
                            text: RustDeskApiManager.syncingDirectory
                                  ? qsTr("Synchronizing address book and accessible devices...")
                                  : qsTr("No devices match the current filter. Click \"+ Add to Book\" to save a device, or connect directly by Peer ID.")
                            color: Theme.textDim
                            font.family: Theme.fontMono
                            font.pointSize: Theme.fontCaption
                            wrapMode: Text.Wrap
                        }

                        // 云端设备列表
                        Repeater {
                            model: RustDeskApiManager.pagedDirectoryPeers
                            delegate: Rectangle {
                                required property var modelData
                                width: cloudDirCol.width
                                implicitHeight: peerRowLayout.implicitHeight + Theme.spaceSm * 2
                                color: Theme.ink
                                border.width: modelData.pinned ? 2 : 1
                                border.color: modelData.pinned ? Theme.accent : Theme.line

                                RowLayout {
                                    id: peerRowLayout
                                    anchors {
                                        left: parent.left
                                        right: parent.right
                                        verticalCenter: parent.verticalCenter
                                        margins: Theme.spaceSm
                                    }
                                    spacing: Theme.spaceSm

                                    Rectangle {
                                        width: 10
                                        height: 10
                                        color: modelData.onlineKnown === true
                                               ? (modelData.online === true ? Theme.acid : Theme.danger)
                                               : Theme.textFaint
                                    }

                                    Column {
                                        Layout.fillWidth: true
                                        spacing: 2

                                        RowLayout {
                                            spacing: Theme.spaceSm

                                            Text {
                                                text: String(modelData.displayName || modelData.id || "")
                                                color: Theme.text
                                                font.family: Theme.fontSans
                                                font.pointSize: Theme.fontRowTitle
                                                font.bold: true
                                            }

                                            Text {
                                                text: String(modelData.id || "")
                                                color: Theme.accent
                                                font.family: Theme.fontMono
                                                font.pointSize: Theme.fontBody
                                            }

                                            Text {
                                                visible: String(modelData.deviceGroupName || "") !== ""
                                                text: "[" + String(modelData.deviceGroupName || "") + "]"
                                                color: Theme.textDim
                                                font.family: Theme.fontMono
                                                font.pointSize: Theme.fontCaption
                                            }
                                        }

                                        Text {
                                            readonly property var tagArr: modelData.tags || []
                                            text: {
                                                var parts = []
                                                if (modelData.username) parts.push(String(modelData.username))
                                                if (modelData.platform) parts.push(String(modelData.platform))
                                                if (tagArr && tagArr.length > 0) parts.push("#" + tagArr.join(", #"))
                                                if (modelData.note) parts.push(String(modelData.note))
                                                return parts.length > 0 ? parts.join(" · ") : qsTr("Cloud Device")
                                            }
                                            color: Theme.textDim
                                            font.family: Theme.fontMono
                                            font.pointSize: Theme.fontCaption
                                            elide: Text.ElideRight
                                            width: parent.width
                                        }
                                    }

                                    HardButton {
                                        primary: true
                                        text: qsTr("Connect")
                                        onClicked: ComputerManager.connectOrAddRemotePeer(
                                                       String(modelData.id || ""),
                                                       String(modelData.displayName || ""))
                                    }

                                    HardButton {
                                        visible: modelData.source === "ab" && modelData.readOnly !== true
                                        text: qsTr("Edit")
                                        onClicked: {
                                            abPeerDialog.editMode = true
                                            abPeerDialog.abGuidValue = String(modelData.abGuid || "")
                                            abPeerDialog.peerIdValue = String(modelData.id || "")
                                            abPeerDialog.aliasValue = String(modelData.alias || "")
                                            abPeerDialog.noteValue = String(modelData.note || "")
                                            abPeerDialog.tagsTextValue = (modelData.tags || []).join(", ")
                                            abPeerDialog.open()
                                        }
                                    }

                                    Rectangle {
                                        visible: modelData.pinned === true
                                        implicitWidth: pinnedTagText.implicitWidth + 12
                                        implicitHeight: pinnedTagText.implicitHeight + 6
                                        color: Theme.accentSoft
                                        border.width: 1
                                        border.color: Theme.accent

                                        Text {
                                            id: pinnedTagText
                                            anchors.centerIn: parent
                                            text: qsTr("Pinned")
                                            font.family: Theme.fontSans
                                            font.pointSize: Theme.fontCaption
                                            font.bold: true
                                            color: Theme.accent
                                        }
                                    }

                                    HardButton {
                                        text: modelData.pinned === true ? qsTr("Unpin") : qsTr("Pin")
                                        onClicked: RustDeskApiManager.togglePinPeer(String(modelData.id || ""))
                                    }

                                    HardButton {
                                        visible: modelData.source === "ab" && modelData.readOnly !== true
                                        text: qsTr("Remove")
                                        onClicked: RustDeskApiManager.removePeerFromAddressBook(
                                                       String(modelData.abGuid || ""),
                                                       String(modelData.id || ""))
                                    }
                                }
                            }
                        }

                        // 分页控制栏
                        RowLayout {
                            id: cloudPaginationRow
                            width: cloudDirCol.width
                            spacing: Theme.spaceSm
                            visible: RustDeskApiManager.directoryTotalCount > 0

                            function visiblePageNumbers() {
                                var total = RustDeskApiManager.directoryTotalPages
                                var curr = RustDeskApiManager.directoryPage
                                var start = Math.max(1, Math.min(curr - 2, total - 4))
                                var end = Math.min(total, start + 4)
                                var pages = []
                                for (var p = start; p <= end; ++p) {
                                    pages.push(p)
                                }
                                return pages
                            }

                            HardButton {
                                text: qsTr("Prev")
                                implicitWidth: 64
                                enabled: RustDeskApiManager.directoryPage > 1
                                onClicked: RustDeskApiManager.prevDirectoryPage()
                            }

                            Repeater {
                                model: {
                                    var _p = RustDeskApiManager.directoryPage
                                    var _t = RustDeskApiManager.directoryTotalPages
                                    return cloudPaginationRow.visiblePageNumbers()
                                }
                                delegate: HardButton {
                                    required property int modelData
                                    text: String(modelData)
                                    implicitWidth: 36
                                    primary: modelData === RustDeskApiManager.directoryPage
                                    onClicked: RustDeskApiManager.setDirectoryPage(modelData)
                                }
                            }

                            HardButton {
                                text: qsTr("Next")
                                implicitWidth: 64
                                enabled: RustDeskApiManager.directoryPage < RustDeskApiManager.directoryTotalPages
                                onClicked: RustDeskApiManager.nextDirectoryPage()
                            }

                            Text {
                                Layout.fillWidth: true
                                text: qsTr("Page %1 / %2 (%3)")
                                          .arg(RustDeskApiManager.directoryPage)
                                          .arg(RustDeskApiManager.directoryTotalPages)
                                          .arg(RustDeskApiManager.directoryTotalCount)
                                font.family: Theme.fontSans
                                font.pointSize: Theme.fontCaption
                                color: Theme.textDim
                                elide: Text.ElideRight
                            }

                            HardTextField {
                                id: pageJumpField
                                implicitWidth: 68
                                placeholderText: qsTr("Page")
                                inputMethodHints: Qt.ImhDigitsOnly
                                validator: IntValidator {
                                    bottom: 1
                                    top: Math.max(1, RustDeskApiManager.directoryTotalPages)
                                }
                                onAccepted: {
                                    RustDeskApiManager.jumpToDirectoryPage(text)
                                    text = ""
                                }
                            }

                            HardButton {
                                text: qsTr("Go")
                                implicitWidth: 56
                                enabled: pageJumpField.text.trim().length > 0
                                onClicked: {
                                    RustDeskApiManager.jumpToDirectoryPage(pageJumpField.text)
                                    pageJumpField.text = ""
                                }
                            }
                        }
                    }
                }
            }

            // 2. 局域网 / 手动添加设备
            Column {
                width: parent.width
                spacing: Theme.spaceSm

                RowLayout {
                    width: parent.width
                    spacing: Theme.spaceSm

                    Column {
                        Layout.fillWidth: true
                        spacing: 2

                        RowLayout {
                            spacing: Theme.spaceSm

                            Text {
                                text: qsTr("LAN & Manual PCs")
                                color: Theme.text
                                font.family: Theme.fontSans
                                font.pointSize: Theme.fontCardTitle
                                font.weight: Font.Bold
                            }

                            Rectangle {
                                color: Theme.surface2
                                border.width: 1
                                border.color: Theme.lineStrong
                                width: lanCountText.implicitWidth + 14
                                height: 22

                                Text {
                                    id: lanCountText
                                    anchors.centerIn: parent
                                    text: String(lanModel.count)
                                    color: Theme.accent
                                    font.family: Theme.fontMono
                                    font.pointSize: Theme.fontCaption
                                    font.bold: true
                                }
                            }
                        }

                        Text {
                            text: StreamingPreferences.scanLanOnStartup
                                  ? qsTr("One-time startup LAN scan is enabled. Click \"Scan LAN\" anytime to refresh local devices.")
                                  : qsTr("Automatic background scanning is off. Click \"Scan LAN\" to search, or enable startup scan in Settings.")
                            color: Theme.textDim
                            font.family: Theme.fontSans
                            font.pointSize: Theme.fontCaption
                        }
                    }

                    HardButton {
                        primary: !ComputerManager.lanScanActive
                        enabled: !ComputerManager.lanScanActive
                        text: ComputerManager.lanScanActive ? qsTr("Scanning LAN...") : qsTr("Scan LAN")
                        onClicked: ComputerManager.triggerLanScan(6000)
                    }

                    HardButton {
                        text: qsTr("+ Add LAN IP")
                        onClicked: window.openAddPcDialog(false)
                    }
                }

                Rectangle {
                    width: parent.width
                    height: 1
                    color: Theme.line
                }

                HardProgress {
                    width: parent.width
                    visible: ComputerManager.lanScanActive
                    running: ComputerManager.lanScanActive
                }

                GridView {
                    id: lanGrid
                    visible: lanModel.count > 0
                    width: parent.width
                    readonly property int cols: Math.max(1, Math.floor(width / 240))
                    cellWidth: Math.floor(width / cols)
                    cellHeight: 268
                    height: Math.ceil(lanModel.count / cols) * cellHeight
                    interactive: false
                    model: lanModel
                    delegate: computerDelegate
                }

                Rectangle {
                    visible: lanModel.count === 0
                    width: parent.width
                    implicitHeight: lanEmptyCol.implicitHeight + Theme.spaceMd * 2
                    color: Qt.rgba(Theme.surface.r, Theme.surface.g, Theme.surface.b, 0.72)
                    border.width: 1
                    border.color: Theme.line

                    Column {
                        id: lanEmptyCol
                        anchors {
                            left: parent.left
                            right: parent.right
                            verticalCenter: parent.verticalCenter
                            margins: Theme.spaceMd
                        }
                        spacing: Theme.spaceXs

                        Text {
                            width: parent.width
                            text: ComputerManager.lanScanActive
                                  ? qsTr("Searching for compatible hosts on your local network...")
                                  : qsTr("No LAN or manual hosts added yet.")
                            color: Theme.text
                            font.family: Theme.fontSans
                            font.pointSize: Theme.fontRowTitle
                            font.weight: Font.Bold
                            wrapMode: Text.Wrap
                        }

                        Text {
                            width: parent.width
                            text: qsTr("Click \"Scan LAN\" above to discover nearby PCs once, click \"+ Add LAN IP\" to enter an IP/hostname, or enable startup LAN discovery under Settings -> Compatibility -> Network.")
                            color: Theme.textDim
                            font.family: Theme.fontMono
                            font.pointSize: Theme.fontCaption
                            wrapMode: Text.Wrap
                        }
                    }
                }
            }
        }
    }

    ErrorMessageDialog {
        id: errorDialog
        helpUrl: "https://github.com/moonlight-stream/moonlight-docs/wiki/Setup-Guide"
    }

    NavigableDialog {
        id: remoteAddErrorDialog
        property string peerId: ""
        property string errorText: ""
        property bool suggestLogin: false

        title: qsTr("Remote Connection Notice")
        standardButtons: DialogButtonBox.Close

        ColumnLayout {
            width: 420
            spacing: Theme.spaceSm

            Text {
                text: remoteAddErrorDialog.peerId !== ""
                      ? qsTr("Peer ID: %1").arg(remoteAddErrorDialog.peerId)
                      : ""
                visible: remoteAddErrorDialog.peerId !== ""
                color: Theme.accent
                font.family: Theme.fontMono
                font.pointSize: Theme.fontBody
                Layout.fillWidth: true
            }

            Text {
                text: remoteAddErrorDialog.errorText
                color: Theme.text
                font.family: Theme.fontSans
                font.pointSize: Theme.fontBody
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }

            Text {
                visible: remoteAddErrorDialog.suggestLogin
                text: qsTr("Your RustDesk server may require signing in before initiating remote control sessions.")
                color: Theme.textDim
                font.family: Theme.fontSans
                font.pointSize: Theme.fontCaption
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }

            HardButton {
                visible: remoteAddErrorDialog.suggestLogin
                primary: true
                text: qsTr("Sign In")
                onClicked: {
                    remoteAddErrorDialog.close()
                    window.openRustDeskLoginDialog()
                }
            }
        }
    }

    NavigableDialog {
        id: abPeerDialog
        property bool editMode: false
        property string abGuidValue: ""
        property string peerIdValue: ""
        property string aliasValue: ""
        property string noteValue: ""
        property string tagsTextValue: ""

        title: editMode ? qsTr("Edit Address Book Device") : qsTr("Add Device to Address Book")
        standardButtons: Dialog.Ok | Dialog.Cancel

        onOpened: {
            abPeerIdField.text = peerIdValue
            abAliasField.text = aliasValue
            abNoteField.text = noteValue
            abTagsField.text = tagsTextValue
            if (editMode) {
                abAliasField.forceActiveFocus()
            } else {
                abPeerIdField.forceActiveFocus()
            }
        }

        onAccepted: {
            var rawTags = abTagsField.text.split(",")
            var tags = []
            for (var i = 0; i < rawTags.length; i++) {
                var t = rawTags[i].trim()
                if (t !== "") {
                    tags.push(t)
                }
            }
            if (editMode) {
                RustDeskApiManager.updateAddressBookPeer(
                            abGuidValue,
                            abPeerIdField.text,
                            abAliasField.text,
                            abNoteField.text,
                            tags)
            } else {
                RustDeskApiManager.addPeerToAddressBook(
                            RustDeskApiManager.currentAbGuid,
                            abPeerIdField.text,
                            abAliasField.text,
                            abNoteField.text,
                            tags)
            }
        }

        ColumnLayout {
            width: 380
            spacing: Theme.spaceSm

            Text {
                text: qsTr("Peer ID")
                color: Theme.textDim
                font.family: Theme.fontSans
                font.pointSize: Theme.fontCaption
            }

            HardTextField {
                id: abPeerIdField
                enabled: !abPeerDialog.editMode
                placeholderText: "123 456 789"
                Layout.fillWidth: true
            }

            Text {
                text: qsTr("Alias")
                color: Theme.textDim
                font.family: Theme.fontSans
                font.pointSize: Theme.fontCaption
            }

            HardTextField {
                id: abAliasField
                placeholderText: qsTr("Optional display name")
                Layout.fillWidth: true
            }

            Text {
                text: qsTr("Tags (comma separated)")
                color: Theme.textDim
                font.family: Theme.fontSans
                font.pointSize: Theme.fontCaption
            }

            HardTextField {
                id: abTagsField
                placeholderText: "home, pc"
                Layout.fillWidth: true
            }

            Text {
                text: qsTr("Note")
                color: Theme.textDim
                font.family: Theme.fontSans
                font.pointSize: Theme.fontCaption
            }

            HardTextField {
                id: abNoteField
                placeholderText: qsTr("Optional note")
                Layout.fillWidth: true
            }
        }
    }

    NavigableDialog {
        id: addTagDialog
        title: qsTr("Add Tag")
        standardButtons: Dialog.Ok | Dialog.Cancel

        onOpened: tagNameField.forceActiveFocus()

        onAccepted: {
            if (tagNameField.text.trim() !== "") {
                RustDeskApiManager.addTag(RustDeskApiManager.currentAbGuid, tagNameField.text)
            }
        }

        ColumnLayout {
            width: 320
            spacing: Theme.spaceSm

            Text {
                text: qsTr("Tag Name")
                color: Theme.textDim
                font.family: Theme.fontSans
                font.pointSize: Theme.fontCaption
            }

            HardTextField {
                id: tagNameField
                placeholderText: "work"
                Layout.fillWidth: true
                Keys.onReturnPressed: addTagDialog.accept()
                Keys.onEnterPressed: addTagDialog.accept()
            }
        }
    }

    NavigableMessageDialog {
        id: pairDialog
        closePolicy: Popup.CloseOnEscape

        property string pin: "0000"
        text: qsTr("Please enter %1 on your host PC. This dialog will close when pairing is completed.").arg(pin) + "\n\n" +
              qsTr("Open Sunlight -> \"This PC Host\" on the target computer (or click its system tray pairing alert) and enter this 4-digit PIN.")
        standardButtons: DialogButtonBox.Cancel
    }

    NavigableMessageDialog {
        id: deletePcDialog
        property int pcIndex: -1
        property string pcName: ""
        text: qsTr("Are you sure you want to remove '%1'?").arg(pcName)
        standardButtons: DialogButtonBox.Ok | DialogButtonBox.Cancel

        onAccepted: {
            pcView.computerModel.deleteComputer(pcIndex)
        }
    }

    NavigableMessageDialog {
        id: testConnectionDialog
        closePolicy: Popup.CloseOnEscape | Popup.CloseOnPressOutside
        standardButtons: DialogButtonBox.Ok

        onAboutToShow: {
            testConnectionDialog.text = Brand.text(qsTr("Moonlight is testing your network connection to determine if any required ports are blocked.")) + "\n\n" + qsTr("This may take a few seconds…")
            showSpinner = true
        }

        function connectionTestComplete(result, blockedPorts) {
            if (result === -1) {
                text = Brand.text(qsTr("The network test could not be performed because none of Moonlight's connection testing servers were reachable from this PC. Check your Internet connection or try again later."))
                imageSrc = "qrc:/res/baseline-warning-24px.svg"
            } else if (result === 0) {
                text = Brand.text(qsTr("This network does not appear to be blocking Moonlight. If you still have trouble connecting, check your PC's firewall settings.") + "\n\n" + qsTr("If you are trying to stream over the Internet, install the Moonlight Internet Hosting Tool on your gaming PC and run the included Internet Streaming Tester to check your gaming PC's Internet connection."))
                imageSrc = "qrc:/res/baseline-check_circle_outline-24px.svg"
            } else {
                text = Brand.text(qsTr("Your PC's current network connection seems to be blocking Moonlight. Streaming over the Internet may not work while connected to this network.")) + "\n\n" + qsTr("The following network ports were blocked:") + "\n"
                text += blockedPorts
                imageSrc = "qrc:/res/baseline-error_outline-24px.svg"
            }

            showSpinner = false
        }
    }

    NavigableDialog {
        id: renamePcDialog
        property string label: qsTr("Enter the new name for this PC:")
        property string originalName
        property int pcIndex: -1

        standardButtons: Dialog.Ok | Dialog.Cancel

        onOpened: {
            editText.forceActiveFocus()
            oskHint.visible = SdlGamepadKeyNavigation.gamepadUiNavigationEnabled() &&
                              SdlGamepadKeyNavigation.getConnectedGamepads() > 0
        }

        onClosed: {
            editText.clear()
        }

        onAccepted: {
            if (editText.text) {
                pcView.computerModel.renameComputer(pcIndex, editText.text)
            }
        }

        ColumnLayout {
            Text {
                text: renamePcDialog.label
                color: Theme.text
                font.family: Theme.fontSans
                font.pointSize: Theme.fontRowTitle
                font.weight: Font.DemiBold
                Layout.fillWidth: true
            }

            HardTextField {
                id: editText
                placeholderText: renamePcDialog.originalName
                Layout.fillWidth: true
                focus: true

                Keys.onReturnPressed: renamePcDialog.accept()
                Keys.onEnterPressed: renamePcDialog.accept()
            }

            Text {
                id: oskHint
                visible: false
                text: qsTr("No keyboard? Press %1 to open the on-screen keyboard.").arg(SdlGamepadKeyNavigation.faceButtonGlyph(2))
                color: Theme.textFaint
                font.family: Theme.fontMono
                font.pointSize: Theme.fontBody
                Layout.fillWidth: true
            }
        }
    }

    SelectAddressDialog {
        id: selectAddressDialog
        property int pcIndex: -1
        property string pcName: ""
        property bool openAppAfterSelection: false

        onAddressSelected: function(address) {
            var ok = address.isAuto
                    ? pcView.computerModel.resetToAutomaticAddressForComputer(pcIndex)
                    : pcView.computerModel.setActiveAddressForComputer(pcIndex, address.address, address.port)
            if (!ok) {
                errorDialog.text = qsTr("Unable to switch the connection IP for %1.").arg(pcName)
                errorDialog.helpText = ""
                errorDialog.open()
                return
            }

            if (openAppAfterSelection) {
                pcView.openAppView(pcIndex, pcName, false)
            }
        }

        onClosed: {
            addresses = []
            openAppAfterSelection = false
            pcIndex = -1
            pcName = ""
        }
    }

    NavigableMessageDialog {
        id: showPcDetailsDialog
        property string pcDetails: ""
        text: showPcDetailsDialog.pcDetails
        imageSrc: "qrc:/res/baseline-help_outline-24px.svg"
        standardButtons: DialogButtonBox.Ok
    }

    Image {
        id: backgroundImage
        anchors.fill: parent
        source: ""
        fillMode: Image.PreserveAspectCrop
        z: -2
        property string currentImageUrl: ""
        property string activeRequestKey: ""
        property bool lastRequestWasBusy: false
        property bool fetchPending: false
        property bool networkBackgroundInitialized: false

        Settings {
            id: settings
            property string cachedImagePath: ""
            property string cachedSourceKey: ""
            property real lastRefreshTime: Date.now()
        }

        onStatusChanged: {
            if (status === Image.Loading) {
                loadingIndicator.visible = true
            } else if (status === Image.Ready) {
                loadingIndicator.visible = fetchPending
            } else if (status === Image.Error) {
                loadingIndicator.visible = false
                if (StreamingPreferences.backgroundSource === StreamingPreferences.BGS_LOCAL) {
                    errorDialog.text = qsTr("The local background could not be loaded. Photography has been restored.")
                    errorDialog.open()
                    restorePhotographyFromInvalidLocalImage()
                } else if (usesNetworkSource()) {
                    getBackgroundImage()
                }
            }
        }

        function usesNetworkSource() {
            return StreamingPreferences.backgroundSource !== StreamingPreferences.BGS_LOCAL &&
                   StreamingPreferences.backgroundSource !== StreamingPreferences.BGS_NONE
        }

        function configuredCacheKey() {
            switch (StreamingPreferences.backgroundSource) {
            case StreamingPreferences.BGS_PHOTOGRAPHY:
                return "photography:picsum"
            case StreamingPreferences.BGS_ANIME:
                return "anime:pipw-reviewed-v1:pc"
            case StreamingPreferences.BGS_API:
                var apiUrl = StreamingPreferences.backgroundImageApi.trim()
                return apiUrl === "" ? "photography:picsum" :
                       (imageUtils.isPipwSource(apiUrl) ? "pipw-reviewed-v1:" : "api:") + apiUrl
            case StreamingPreferences.BGS_LOCAL:
                return "local:" + StreamingPreferences.backgroundImageLocalPath
            case StreamingPreferences.BGS_NONE:
                return "none"
            default:
                return "photography:picsum"
            }
        }

        function configuredNetworkUrl() {
            switch (StreamingPreferences.backgroundSource) {
            case StreamingPreferences.BGS_PHOTOGRAPHY:
                return "https://picsum.photos/1920/1080?random=" + Date.now()
            case StreamingPreferences.BGS_API:
                var apiUrl = StreamingPreferences.backgroundImageApi.trim()
                return apiUrl === ""
                       ? "https://picsum.photos/1920/1080?random=" + Date.now()
                       : apiUrl
            case StreamingPreferences.BGS_ANIME:
                return "https://img-api.pipw.top"
            default:
                return ""
            }
        }

        function cacheFileUrl(cachePath) {
            return "file:///" + cachePath.replace(/\\/g, "/").replace(/^\/+/, "")
        }

        function hasCachedBackground(cacheKey, requestUrl) {
            return settings.cachedImagePath !== "" && settings.cachedSourceKey === cacheKey &&
                   (imageUtils.isPipwSource(requestUrl)
                    ? imageUtils.isReviewedBackground(settings.cachedImagePath, requestUrl)
                    : imageUtils.fileExists(settings.cachedImagePath))
        }

        function showBackground(imageUrl) {
            source = imageUrl
            currentImageUrl = imageUrl
        }

        function clearBackground() {
            loadNewImageTimer.stop()
            fetchPending = false
            loadingIndicator.visible = false
            source = ""
            currentImageUrl = ""
        }

        function restorePhotographyFromInvalidLocalImage() {
            clearBackground()
            StreamingPreferences.backgroundImageLocalPath = ""
            StreamingPreferences.save()
        }

        function reloadFromPreferences(forceRefresh) {
            loadNewImageTimer.stop()
            imageUtils.cancelBackgroundFetch()
            fetchPending = false

            if (!StreamingPreferences.backgroundSetupCompleted ||
                StreamingPreferences.backgroundSource === StreamingPreferences.BGS_NONE) {
                clearBackground()
                return
            }

            if (StreamingPreferences.backgroundSource === StreamingPreferences.BGS_LOCAL) {
                var localUrl = StreamingPreferences.backgroundImageLocalPath
                var validationError = imageUtils.validateLocalBackgroundImage(localUrl)
                if (localUrl !== "" && validationError === "") {
                    loadingIndicator.visible = false
                    showBackground(localUrl)
                    return
                }

                if (validationError !== "") {
                    errorDialog.text = validationError + "\n\n" + qsTr("Photography has been restored.")
                    errorDialog.open()
                }
                restorePhotographyFromInvalidLocalImage()
                return
            }

            var cacheKey = configuredCacheKey()
            var firstNetworkLoad = !networkBackgroundInitialized
            networkBackgroundInitialized = true
            if (hasCachedBackground(cacheKey, configuredNetworkUrl())) {
                settings.cachedSourceKey = cacheKey
                loadingIndicator.visible = false
                showBackground(cacheFileUrl(settings.cachedImagePath))

                var oneWeek = 60 * 60 * 1000 * 24 * 7
                if (forceRefresh || firstNetworkLoad || Date.now() - settings.lastRefreshTime > oneWeek) {
                    loadNewImageTimer.start()
                }
                return
            }

            getBackgroundImage()
        }

        function getBackgroundImage() {
            var requestUrl = configuredNetworkUrl()
            if (requestUrl === "") {
                reloadFromPreferences(false)
                return
            }

            loadingIndicator.visible = true
            fetchPending = true
            var requestKey = configuredCacheKey()
            var displayingActiveCache = hasCachedBackground(requestKey, requestUrl) &&
                    status !== Image.Error &&
                    currentImageUrl === cacheFileUrl(settings.cachedImagePath)
            if (!displayingActiveCache) {
                source = "qrc:/res/gura.png"
                currentImageUrl = ""
            }
            lastRequestWasBusy = false
            var requestStarted = imageUtils.fetchAndSaveRandomBackground(requestUrl)
            if (requestStarted || !lastRequestWasBusy) {
                activeRequestKey = requestKey
            }
        }

        function handleImageResponse(cachePath) {
            if (activeRequestKey !== configuredCacheKey()) {
                reloadFromPreferences(true)
                return
            }

            settings.cachedImagePath = cachePath
            settings.cachedSourceKey = activeRequestKey
            showBackground(cacheFileUrl(cachePath))
            settings.lastRefreshTime = Date.now()
        }

        function handleImageError(errorMessage) {
            console.error("Background image load failed:", errorMessage)
            if (activeRequestKey !== configuredCacheKey()) {
                reloadFromPreferences(true)
                return
            }

            var displayingActiveCache = hasCachedBackground(activeRequestKey, configuredNetworkUrl()) &&
                    source.toString() === cacheFileUrl(settings.cachedImagePath)
            if (!displayingActiveCache) {
                source = "qrc:/res/gura.png"
                currentImageUrl = ""
            }
        }

        Timer {
            id: loadNewImageTimer
            interval: 1000
            repeat: false
            onTriggered: backgroundImage.getBackgroundImage()
        }
    }

    DropArea {
        anchors.fill: parent
        onEntered: function(drag) {
            if (drag.hasUrls) {
                drag.accept(Qt.LinkAction)
                dragBorder.visible = true
            }
        }
        onExited: dragBorder.visible = false
        onDropped: function(drop) {
            dragBorder.visible = false
            if (!drop.hasUrls || drop.urls.length !== 1) {
                errorDialog.text = qsTr("Drop one local image at a time.")
                errorDialog.open()
                return
            }

            pcView.applyLocalBackgroundImage(drop.urls[0].toString())
        }
    }

    Rectangle {
        id: dragBorder
        anchors.fill: parent
        color: "transparent"
        border.color: Theme.acid
        border.width: 4
        visible: false
        z: 1
    }

    Column {
        anchors.centerIn: parent
        spacing: Theme.spaceSm
        visible: dragBorder.visible
        z: 1

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            text: qsTr("Drop To Set Wallpaper")
            color: Theme.acid
            font.family: Theme.fontSans
            font.pointSize: 22
            font.weight: Font.ExtraBold
            font.capitalization: Font.AllUppercase
            font.letterSpacing: Theme.tracking(22, 0.08)
        }

        MicroLabel {
            anchors.horizontalCenter: parent.horizontalCenter
            text: "JPG / PNG / WEBP / BMP"
        }
    }

    MouseArea {
        anchors.fill: parent
        acceptedButtons: Qt.RightButton
        propagateComposedEvents: true
        z: -1

        onClicked: function(mouse) {
            if (mouse.button === Qt.RightButton) {
                if (backgroundImage.currentImageUrl) {
                    backgroundContextMenu.popup()
                }
            }
        }
    }

    NavigableMenu {
        id: backgroundContextMenu
        property real lastRefreshTime: 0

        NavigableMenuItem {
            parentMenu: backgroundContextMenu
            text: qsTr("Save wallpaper")
            onTriggered: saveFileDialog.openForBackground()
        }

        NavigableMenuItem {
            parentMenu: backgroundContextMenu
            text: qsTr("Refresh wallpaper")
            onTriggered: {
                var currentTime = Date.now()
                if (currentTime - backgroundContextMenu.lastRefreshTime < 10000) {
                    saveNotification.text = qsTr("Please wait at least 10 seconds between refreshes.")
                    saveNotification.open()
                    return
                }
                backgroundContextMenu.lastRefreshTime = currentTime
                loadingIndicator.visible = true
                refreshTimer.start()
            }
        }
    }

    Timer {
        id: refreshTimer
        interval: 200
        repeat: false
        onTriggered: backgroundImage.reloadFromPreferences(true)
    }

    FileDialog {
        id: saveFileDialog
        title: qsTr("Choose where to save")
        nameFilters: [qsTr("Image files (*.jpg *.jpeg *.png *.webp)"),
                      qsTr("Pipw images (*.avif *.gif *.bmp)")]
        fileMode: FileDialog.SaveFile
        property string exportSource: ""

        function openForBackground() {
            exportSource = backgroundImage.currentImageUrl
            if (!imageUtils.prepareBackgroundExport(exportSource)) return
            var timestamp = new Date().getTime()
            var extension = ".jpg"
            if (exportSource) {
                var urlPath = imageUtils.backgroundExportUrl(exportSource)
                var extMatch = urlPath.match(/\.(jpg|jpeg|png|webp|avif|gif|bmp)($|\?)/i)
                if (extMatch) {
                    extension = "." + extMatch[1].toLowerCase()
                }
            }
            var directory = imageUtils.backgroundExportDirectory().toString()
            if (directory === "") {
                imageUtils.cancelBackgroundExport()
                return
            }
            folder = directory
            currentFile = directory + "/sunlight-background-" + timestamp + extension
            open()
        }

        onAccepted: {
            var finalPath = saveFileDialog.file
            if (finalPath) {
                var ext = finalPath.toString().split('.').pop().toLowerCase()
                if (["jpg", "jpeg", "png", "webp", "avif", "gif", "bmp"].indexOf(ext) === -1) {
                    finalPath = finalPath + ".jpg"
                }
                imageUtils.saveImageToFile(exportSource, finalPath)
            } else {
                imageUtils.cancelBackgroundExport()
            }
        }
        onRejected: imageUtils.cancelBackgroundExport()
    }

    AnimatedImage {
        id: loadingIndicator
        anchors {
            right: parent.right
            bottom: parent.bottom
            margins: 10
        }
        opacity: 0.4
        source: "qrc:/res/moonlight-dance.gif"
        width: 40
        height: 40
        playing: visible
        fillMode: Image.PreserveAspectFit
        visible: false
    }

    Rectangle {
        anchors.fill: parent
        visible: StreamingPreferences.backgroundSource !== StreamingPreferences.BGS_NONE
        color: Qt.rgba(Theme.ink.r, Theme.ink.g, Theme.ink.b,
                       StreamingPreferences.backgroundOverlayOpacity / 100.0)
        z: -1
    }

    ImageUtils {
        id: imageUtils
        onBackgroundReady: function(filePath) {
            backgroundImage.fetchPending = false
            loadingIndicator.visible = false
            backgroundImage.handleImageResponse(filePath)
        }
        onBackgroundError: function(errorMessage) {
            backgroundImage.fetchPending = false
            loadingIndicator.visible = false
            backgroundImage.handleImageError(errorMessage)
        }
        onBackgroundBusy: backgroundImage.lastRequestWasBusy = true
        onSaveCompleted: function(success, message) {
            if (success) {
                saveNotification.text = qsTr("Image saved to: %1").arg(message)
                autoCloseTimer.start()
            } else {
                saveNotification.text = qsTr("Save failed: %1").arg(message)
            }
            saveNotification.open()
        }
    }

    NavigableMessageDialog {
        id: saveNotification
        title: qsTr("Save result")
        standardButtons: DialogButtonBox.Ok

        Timer {
            id: autoCloseTimer
            interval: 3000
            repeat: false
            onTriggered: saveNotification.close()
        }
    }
}
