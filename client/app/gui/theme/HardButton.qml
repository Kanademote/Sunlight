import QtQuick 2.9
import QtQuick.Controls
import "."

// 方角硬投影按钮。只覆盖 background（FluentWinUI3 的圆角是从它自己的
// __config 背景来的），contentItem 交给基类，图标和文字的排布不受影响。
Button {
    id: control

    property bool primary: false

    font.family: Theme.fontSans
    font.bold: true
    palette.buttonText: primary ? Theme.ink : Theme.text

    // 关掉 FluentWinUI3 那圈白色圆角双环，焦点由下面的 2px accent 边框表达。
    // 详见 FocusRing.qml 的注释。
    readonly property Item __focusFrameTarget: null

    background: Panel {
        implicitWidth: 96
        implicitHeight: 34
        radius: Theme.radiusControl

        fill: control.primary
              ? (control.down ? Theme.accentDim
                              : (control.hovered ? Theme.accentStrong : Theme.accent))
              : (control.down ? Theme.accentSoft
                              : (control.hovered ? Theme.surface2 : Theme.surface))
        borderColor: control.primary
                     ? "#66FFFFFF"
                     : (control.down || control.hovered || control.visualFocus
                        ? Theme.accent : Theme.lineStrong)
        borderWidth: control.visualFocus ? 2 : 1
        opacity: control.enabled ? 1.0 : 0.45
        scale: control.down ? 0.97 : 1.0

        Behavior on scale {
            NumberAnimation { duration: Theme.durFast; easing.type: Theme.easing }
        }
    }
}
