import QtQuick 2.9
import QtQuick.Window
import "../theme"

// 液态玻璃设置卡片：圆角实时折射容器 + 柔和强调胶囊条 + 宽字距标题
Item {
    id: card

    property string title: ""
    property string subtitle: ""
    // Used by the settings search index to jump to the owning category.
    property string searchCategory: ""
    // Optional metadata for cards whose content is not a SettingsRow.
    property string searchKeywords: ""
    property Item searchTarget: null
    default property alias cardContent: contentColumn.data

    readonly property bool hasVisibleContent: {
        for (var i = 0; i < contentColumn.children.length; i++) {
            var child = contentColumn.children[i]
            if (child.applicable === undefined || child.applicable) {
                return true
            }
        }
        return false
    }

    width: parent ? parent.width : 0
    visible: hasVisibleContent
    height: visible ? implicitHeight : 0
    implicitHeight: layout.implicitHeight + Theme.spaceLg * 2

    LiquidGlassBox {
        anchors.fill: parent
        backdrop: Window.window ? Window.window.pageBackdrop : null
        backdropColor: Theme.ink
        radius: Theme.radiusCard
        followsMovement: true
        tintAmount: 44
        tint: [0.08, 0.12, 0.19, 0.44]
        fallbackColor: Theme.surfaceLayer
        borderColor: Theme.line

        Rectangle {
            anchors {
                left: parent.left
                leftMargin: 6
                top: parent.top
                bottom: parent.bottom
                topMargin: 16
                bottomMargin: 16
            }
            width: Theme.accentBar
            radius: width / 2
            color: Theme.accent
        }

        Column {
            id: layout
            anchors {
                left: parent.left
                right: parent.right
                top: parent.top
                margins: Theme.spaceLg
                leftMargin: Theme.spaceLg + 6
            }
            spacing: Theme.spaceMd

            Column {
                width: parent.width
                spacing: Theme.spaceXs
                visible: card.title !== ""

                Text {
                    text: card.title
                    color: Theme.accent
                    font.family: Theme.fontSans
                    font.pointSize: Theme.fontCardTitle
                    font.weight: Font.ExtraBold
                    font.capitalization: Font.AllUppercase
                    font.letterSpacing: Theme.tracking(Theme.fontCardTitle, 0.08)
                }

                Text {
                    width: parent.width
                    text: card.subtitle
                    visible: text !== ""
                    color: Theme.textSettingsSubtitle
                    font.family: Theme.fontSans
                    font.pointSize: Theme.fontSettingsSubtitle
                    font.weight: Font.Medium
                    wrapMode: Text.Wrap
                }
            }

            Column {
                id: contentColumn
                width: parent.width
                spacing: Theme.spaceSm
            }
        }
    }
}
