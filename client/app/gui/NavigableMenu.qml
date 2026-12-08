import QtQuick 2.0
import QtQuick.Controls
import QtQuick.Window

import "theme"

Menu {
    id: control

    property var initiator

    padding: Theme.spaceXs

    background: LiquidGlassBox {
        implicitWidth: 210
        backdrop: Window.window ? Window.window.sceneBackdrop : null
        backdropColor: Theme.ink
        radius: 14
        tintAmount: 56
        tint: [0.09, 0.13, 0.20, 0.54]
        fallbackColor: Theme.surface2Layer
        borderColor: Theme.lineStrong
    }

    onOpened: {
        // If the initiating object currently has keyboard focus,
        // give focus to the first visible and enabled menu item
        if (initiator && initiator.focus) {
            for (var i = 0; i < count; i++) {
                var item = itemAt(i)
                if (item.visible && item.enabled) {
                    item.forceActiveFocus(Qt.TabFocusReason)
                    break
                }
            }
        }
    }
}
