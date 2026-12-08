# Sunlight

**Sunlight** 将 **Sunshine**（低延迟串流服务端）、**Moonlight**（全平台硬件解码客户端）与独立提炼重构的 **RustDesk 协议 NAT 穿透 / P2P / 中继网络引擎（`sunlight-net`）** 合一，提供开箱即用的局域网与跨公网串流体验。

## 核心特性

- **单一集成客户端（Client + Host 合一）**：
  - 保留 Moonlight 全部低延迟解码、HDR、高帧率、键鼠手柄、虚拟显示、剪贴板、文件映射与浮窗菜单体验，全面简体中文化。
  - 内置 **本机主机管理面板（`This PC Host`）** 与 **系统托盘常驻服务**：直接在 Sunlight 内启停本机主机引擎、安装/卸载提权系统服务（`SunlightHostService`）、实时弹窗审批/拒绝 PIN 配对、管理已授权设备与共享应用列表，无需打开外部浏览器。
- **原生适配开源 RustDesk (`hbbs` / `hbbr`) 自部署服务**：
  - 直接复用您现有的开源版 `rustdesk-server`（`hbbs` 21115/21116 与 `hbbr` 21117），原生兼容明文 Protobuf 信令、`IdPk` Ed25519 验签与 `-k _` 密钥鉴权（`licence_key`）。
  - 支持 **RustDesk ID / 中继服务器配置一键复制与粘贴**（完全兼容官方 RustDesk 客户端分享串与剪贴板格式），一秒导入 ID 服务器、中继服务器与服务器公钥。
  - 支持同公网内网捷径、P2P TCP 打洞与 `hbbr` 加密中继自动回退；端到端会话采用 **Ed25519 + X25519 SalsaBox + XSalsa20-Poly1305 + BLAKE2b-256 KX v1 双向拆分密钥**。

## 深入文档

- [RustDesk NAT 穿透、连接协调、P2P 与 Relay 技术分析及演进](docs/RUSTDESK_NAT_ANALYSIS.md)
- [Sunlight 系统架构与模块边界设计](docs/ARCHITECTURE.md)

## 快速使用

### 1. 下载 CI 构建产物

前往 GitHub Actions 下载最新构建的：
- `Sunlight-Setup-v0.2.0-Windows-x64.exe`：Windows 安装程序（支持桌面快捷方式、开机静默托盘常驻及可选提权主机服务安装）
- `Sunlight-v0.2.0-Windows-x64.zip`：Windows 便携版压缩包，解压即可运行：
  - `Sunlight.exe`：一体化客户端与本机主机控制中心
  - `sunlight_net_ffi.dll`：RustDesk 原生协议网络动态库
  - `host/sunshine.exe` & `host/sunlight-host-svc.exe`：内置串流主机引擎与提权系统服务组件

### 2. 接入现有开源 RustDesk 自建服务（`hbbs` + `hbbr`）

在 Sunlight **设置 → 远程网络** 中：
1. 若官方 RustDesk 客户端已填好配置，点击「复制配置」后，直接在 Sunlight 中点击 **「粘贴配置」** 即可一键导入；也可在 Sunlight 中手动填写 **ID 服务器 (`hbbs`)**、**中继服务器 (`hbbr`)** 与 **Key（服务器公钥 `id_ed25519.pub`）**，或点 **「复制配置」** 导出分享给其他设备。
2. 点击 **「应用并重连」**，被控端在 **「本机主机」** 卡片开启发布后，主控端输入 9 位节点 ID 即可跨网直连或经 `hbbr` 中继串流。

## 开发者构建（GitHub Actions 与本地）

本仓库通过 [`.github/workflows/build-sunlight.yml`](.github/workflows/build-sunlight.yml) 完成全量多层缓存构建（Rust `rust-cache` + Sunshine `ccache`/成品 SHA 缓存 + Qt6/Moonlight 依赖缓存 + MSVC `sccache` + Inno Setup 安装包）。

如需本地单独编译与运行 Rust 网络层单元测试及端到端测试：

```powershell
cd net
cargo test --workspace
cargo build --workspace --release
```

## 许可证

遵循 [LICENSE](LICENSE)（GPL-3.0）。
