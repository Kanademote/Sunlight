import QtQuick 2.9
import "."

// 全应用的主力容器：方角 + 1px 描边 + 零模糊硬偏移投影，可选左侧粗色条。
//
// QML 没有 box-shadow，所以投影就是一块偏移的实心矩形垫在本体后面。
// 「抬起」（hover / focus / 手柄高亮）不是缩放也不是加模糊，而是本体往左上挪
// 3px、投影同时变长 —— 这是 neo-brutalism 的标准交互反馈，读起来像一张实体卡片
// 被从纸面上拈起来。
Item {
    id: root

    property color fill: Theme.surfaceLayer
    property color borderColor: Theme.line
    property int borderWidth: 1
    property real radius: Theme.radiusControl

    // 左侧强调胶囊条。宽度给 0 就不画。
    property color accentBarColor: Theme.accent
    property int accentBarWidth: 0

    // 兼容旧接口属性
    property bool lifted: false
    property real shadowDepth: 0
    property real liftShift: 0

    default property alias content: contentArea.data

    Rectangle {
        id: body

        anchors.fill: parent
        radius: root.radius
        color: root.fill
        border.width: root.borderWidth
        border.color: root.borderColor

        // 顶部柔和玻璃镜面高光带
        Rectangle {
            anchors {
                left: parent.left
                right: parent.right
                top: parent.top
                margins: 1
            }
            height: Math.min(parent.height * 0.45, 22)
            radius: Math.max(0, root.radius - 1)
            gradient: Gradient {
                GradientStop { position: 0.0; color: "#1CFFFFFF" }
                GradientStop { position: 1.0; color: "#00FFFFFF" }
            }
        }

        Behavior on color {
            ColorAnimation { duration: Theme.durNormal }
        }
        Behavior on border.color {
            ColorAnimation { duration: Theme.durFast }
        }

        Rectangle {
            anchors {
                left: parent.left
                leftMargin: 4
                top: parent.top
                bottom: parent.bottom
                topMargin: Math.min(12, Math.max(4, root.radius * 0.6))
                bottomMargin: Math.min(12, Math.max(4, root.radius * 0.6))
            }
            width: root.accentBarWidth
            radius: width / 2
            visible: width > 0
            color: root.accentBarColor
        }

        Item {
            id: contentArea
            anchors {
                fill: parent
                leftMargin: root.accentBarWidth > 0 ? root.accentBarWidth + 4 : 0
            }
        }
    }
}
