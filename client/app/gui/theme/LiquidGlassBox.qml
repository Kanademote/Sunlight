import QtQuick
import LiquidGlass
import "."

// Safe wrapper around shayann07/liquidglass GlassSurface (real-time RHI refraction,
// dispersion, beveled edge highlight). Renders translucent rounded glass fallback if
// backdrop is null or shader compilation fails.
Item {
    id: root

    property Item backdrop: null
    property color backdropColor: Theme.ink
    property real radius: Theme.radiusCard
    property bool dark: true
    property real tintAmount: 44
    property var tint: [0.08, 0.12, 0.18, 0.44]
    property bool followsMovement: false
    property color borderColor: Theme.line
    property int borderWidth: 1
    property color fallbackColor: Theme.surfaceLayer

    default property alias content: contentLayer.data

    readonly property bool glassEnabled: backdrop !== null && visible && width > 4 && height > 4
    readonly property int shaderStatus: glassLoader.item ? glassLoader.item.shaderStatus : -1
    readonly property bool shaderFailed: shaderStatus === 2

    Rectangle {
        anchors.fill: parent
        radius: root.radius
        color: root.fallbackColor
        visible: !root.glassEnabled || root.shaderFailed || root.shaderStatus !== 0
    }

    Loader {
        id: glassLoader
        anchors.fill: parent
        active: root.glassEnabled
        sourceComponent: Component {
            GlassSurface {
                anchors.fill: parent
                backdrop: root.backdrop
                backdropColor: root.backdropColor
                radius: root.radius
                dark: root.dark
                tintAmount: root.tintAmount
                tint: root.tint
                followsMovement: root.followsMovement

                onShaderStatusChanged: {
                    if (shaderStatus === 2) {
                        console.warn("[LiquidGlass] Shader error:", shaderLog)
                    }
                }
            }
        }
    }

    Item {
        id: contentLayer
        anchors.fill: parent
        z: 2
    }

    // Subtle specular rim highlight
    Rectangle {
        anchors.fill: parent
        radius: root.radius
        color: "transparent"
        border.width: root.borderWidth
        border.color: root.borderColor
        z: 3
    }
}
