# Sunlight

**Sunlight** 将 **Sunshine**（低延迟串流服务端）、**Moonlight**（全平台硬件解码客户端）与独立提炼重构的 **RustDesk 风格 NAT 穿透 / P2P / 中继网络引擎（`sunlight-net`）** 合一，提供开箱即用的局域网与跨公网串流体验。

## 核心特性

- **单一集成客户端（Client + Host 合一）**：
  - 保留 Moonlight V+ 全部低延迟解码、HDR、高帧率、键鼠手柄、虚拟显示、剪贴板、文件映射与浮窗菜单体验。
  - 内置 **This PC Host（本机宿主控制台）**：统一启停托管的 Sunshine 宿主引擎、一键 PIN 配对、管理已配对设备与实时查看运行日志，无需在网页与客户端间切换。
- **独立非局域网串流网络（`sunlight-net`）**：
  - 完整复刻并兼容 RustDesk **`hbbs` / `hbbr`** 信令注册、NAT 类型识别、UDP/TCP 打洞、同公网 IP 内网捷径与匿名 UUID 中继。
  - 端到端加密采用纯 Rust 实现的 **Ed25519 + X25519 SalsaBox + XSalsa20-Poly1305 + BLAKE2b-256 KX v1 双向拆分密钥**，无需 C `libsodium` 依赖。
  - **Dual-Plane 串流数据面升级**：视频（47998）、音频（48000）与 ENet 控制（47999）走 **零队头阻塞的原始 AEAD UDP 数据报**，HTTP/HTTPS/RTSP 控制面走同一打洞 UDP 四元组上的 **KCP 多路复用**；Relay 模式内置优先级调度与有界丢帧队列防膨胀。
- **开箱即用自建服务器（`sunlight-server`）**：
  - 仓库内附带轻量级 Rust 实现的 `sunlight-server`（同时支持与官方 `rustdesk-server` 互通），一行命令即可部署私有 `hbbs` + `hbbr`。

## 深入文档

- [RustDesk NAT 穿透、连接协调、P2P 与 Relay 技术分析及演进](docs/RUSTDESK_NAT_ANALYSIS.md)
- [Sunlight 系统架构与模块边界设计](docs/ARCHITECTURE.md)

## 快速使用

### 1. 下载 CI 构建产物

前往 GitHub Actions 下载最新构建的 `Sunlight-Windows-x64` 压缩包，解压后包含：
- `Sunlight.exe`：一体化客户端主程序
- `sunlight_net_ffi.dll`：独立 NAT/P2P/Relay 网络动态库
- `host/sunshine.exe`：内置托管 Sunshine 宿主引擎
- `sunlight-server.exe` / `sunlight-net-cli.exe`：自建信令中继服务器与独立网络 CLI

### 2. 部署自建信令/中继服务器（或复用现有 RustDesk Server）

```bash
sunlight-server --bind 0.0.0.0 --port 21116 --nat-port 21115 --relay-port 21117 --relay-addr <你的公网IP或域名>:21117
```

启动后控制台与 `./keys/id_ed25519.pub` 会输出服务器公钥，将其与服务器地址填入 Sunlight **Settings → Remote Network (P2P / Relay)** 即可跨公网通过 **9 位 Peer ID** 一键连接串流。

## 开发者构建（GitHub Actions 与本地）

本仓库通过 [`.github/workflows/build-sunlight.yml`](.github/workflows/build-sunlight.yml) 完成全量多层缓存构建（Rust `rust-cache` + Sunshine `ccache`/成品 SHA 缓存 + Qt6/Moonlight 依赖缓存 + MSVC `sccache`）。

如需本地单独编译与运行 Rust 网络层测试：

```powershell
cd net
cargo test --workspace
cargo build --workspace --release
```

如需独立使用命令行隧道验证：

```powershell
# 1. 启动本地信令+中继服务
.\sunlight-server.exe --bind 127.0.0.1 --relay-addr 127.0.0.1:21117

# 2. 宿主侧发布
.\sunlight-net-cli.exe host --rendezvous 127.0.0.1:21116 --target-base-port 47989

# 3. 客户端侧按 Peer ID 拨号建立本地映射
.\sunlight-net-cli.exe dial --peer-id <9位ID> --rendezvous 127.0.0.1:21116 --ephemeral
```

## 许可证

遵循 [LICENSE](LICENSE)（GPL-3.0）。
