pragma Singleton
import QtQuick 2.9

// 全应用的设计 token。风格是 neo-brutalism（新粗野主义）深色工业变体，
// 数值对齐参考站 https://client.cloud.procriva.com/ 的 --cend-* 变量。
//
// 配方只有六件事：方角、零模糊硬投影、极简中性色、单一荧光强调色、
// 几何变宽字体 + 等宽数字、宽字距大写微标签。想改风格只动这一个文件。
QtObject {
    // ---- 表面 (Apple Liquid Glass 深色通透体系) ----
    readonly property color ink: "#090D14"            // 深空底色
    readonly property color surface: "#78141C28"        // 控件/次级玻璃表面
    readonly property color surface2: "#2EFFFFFF"       // 悬停/高光玻璃表面
    readonly property color surfaceLayer: "#8F121824"   // 卡片/菜单玻璃兜底色
    readonly property color surface2Layer: "#AD1A2230"  // 抬升表面
    readonly property color line: "#2EFFFFFF"           // 镜面高光细边
    readonly property color lineStrong: "#56FFFFFF"     // 悬停/聚焦增强边

    // ---- 文字 ----
    readonly property color text: "#EEF0EC"      // --cend-text，带一点暖调的灰白
    readonly property color textDim: "#AEB3AB"   // --cend-text-dim，副标题/说明
    readonly property color textFaint: "#7E858E" // 禁用态、极次要信息
    // 长说明比微标签更亮，避免在高 DPI 和复杂背景上退成一层灰雾。
    readonly property color textSettingsSubtitle: "#D7DBD5"

    // ---- 强调色 ----
    // 主色保留品牌青；酸性绿只留给「正在运行 / LIVE」这类抢眼状态标记，
    // 用得越少越有效，一旦到处都是就退化成普通的绿色装饰。
    readonly property color accent: "#39C5BB"
    readonly property color accentStrong: "#5DD9D0"
    readonly property color accentDim: "#2BA39A"
    readonly property color accentSoft: "#2639C5BB"  // 15% 主色，选中态填充
    readonly property color acid: "#C8FF4D"          // --cend-acid
    readonly property color acidGlow: "#66C8FF4D"    // --cend-glow-acid
    readonly property color danger: "#FF876F"        // --cend-coral

    // ---- 形状 (Liquid Glass 圆角体系) ----
    readonly property int radiusCard: 18
    readonly property int radiusDialog: 22
    readonly property int radiusControl: 11
    readonly property int radiusPill: 999

    readonly property int shadowOffset: 0
    readonly property int shadowOffsetLift: 0
    readonly property color shadowColor: "#40000000"

    readonly property int accentBar: 3
    readonly property int accentBarStrong: 4

    // ---- 字体 ----
    // 打包在 app/res/fonts/，由 main.cpp 注册；中文靠系统字体回退。
    readonly property string fontSans: "Manrope"
    readonly property string fontMono: "DM Mono"

    // QML 的 font.letterSpacing 单位是像素，不是 em，所以要按字号折算。
    // 参考站的宽字距微标签是 .18em~.24em，标题是 -.03em。
    function tracking(pointSize, em) { return pointSize * 1.333 * em }
    function trackingWide(pointSize) { return tracking(pointSize, 0.2) }
    function trackingTight(pointSize) { return tracking(pointSize, -0.03) }
    // 常用字号的预折算值，绑定里直接用，省得到处调函数
    readonly property real trackingCaption: trackingWide(fontCaption)
    readonly property real trackingLabel: trackingWide(fontBody)

    // ---- 8pt 间距栅格 ----
    readonly property int spaceXs: 4
    readonly property int spaceSm: 8
    readonly property int spaceMd: 12
    readonly property int spaceLg: 16
    readonly property int spaceXl: 24

    // ---- 字号 ----
    readonly property int fontCardTitle: 13
    readonly property int fontHeroTitle: 18
    readonly property int fontRowTitle: 11
    readonly property int fontBody: 10
    readonly property int fontCaption: 9
    readonly property int fontSettingsSubtitle: fontBody

    // ---- 动效 ----
    readonly property int durFast: 150
    readonly property int durNormal: 240
    readonly property int easing: Easing.OutCubic

    // ---- 布局 ----
    readonly property int railWidth: 208
    // 低于这个宽度时 rail 塌缩成顶部横向 tab
    readonly property int compactBreakpoint: 860
    // 低于这个内容宽度时，设置行把右侧控件移到说明文字下方。
    readonly property int settingsRowStackBreakpoint: 520
}
