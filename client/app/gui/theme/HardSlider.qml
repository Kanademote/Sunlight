import QtQuick 2.9
import QtQuick.Controls
import "."

// 方角滑条：4px 方槽 + 竖直方块把手，把手带一小截硬投影。
Slider {
    id: control

    // 关掉 FluentWinUI3 那圈白色圆角双环，焦点改用把手外面的方角 FocusRing。
    readonly property Item __focusFrameTarget: null

    background: Rectangle {
        x: control.leftPadding
        y: control.topPadding + (control.availableHeight - height) / 2
        implicitWidth: 200
        implicitHeight: 6
        width: control.availableWidth
        height: 6

        radius: 3
        color: Theme.surface
        border.width: 1
        border.color: Theme.line

        Rectangle {
            width: control.visualPosition * parent.width
            height: parent.height
            radius: 3
            color: control.enabled ? Theme.accent : Theme.textFaint
        }
    }

    handle: Item {
        x: control.leftPadding + control.visualPosition * (control.availableWidth - width)
        y: control.topPadding + (control.availableHeight - height) / 2
        implicitWidth: 18
        implicitHeight: 18

        Rectangle {
            anchors.fill: parent
            radius: width / 2
            color: control.pressed ? Theme.accentStrong : "#F2F7FA"
            border.width: 2
            border.color: Theme.accent
            opacity: control.enabled ? 1.0 : 0.45
        }

        FocusRing {
            visible: control.visualFocus
            targetRadius: 9
        }
    }
}
