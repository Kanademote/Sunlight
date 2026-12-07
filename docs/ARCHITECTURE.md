# Sunlight 系统架构设计

**Sunlight** 将 **Sunshine**（服务端推流引擎）、**Moonlight**（客户端硬件解码与交互前端）与从 **RustDesk** 提炼升级的 **独立非局域网 P2P / Relay 网络层（`sunlight-net`）** 融合为单一桌面应用。

---

## 1. 总体架构图

```mermaid
graph TB
    subgraph Sunlight["Sunlight 单一桌面客户端 (Qt6 / QML / C++17)"]
        UI["QML UI 壳层\n(Computers | This PC Host | Settings)"]
        CM["ComputerManager / NvHTTP / Session\n(Moonlight 核心 + moonlight-common-c)"]
        HM["SunlightHostManager\n(本地 Sunshine 进程与 HTTPS API 管控)"]
        NM["SunlightNetworkManager\n(C-FFI 绑定)"]
    end

    subgraph NetFFI["sunlight-net (独立 Rust 网络引擎)"]
        RT["Tokio Multi-Thread Runtime"]
        AGENT["RendezvousAgent + HostBridge\n(发布本机 Peer ID)"]
        DIALER["PeerDialer + ClientBridge\n(拨号远端 Peer ID -> Loopback)"]
    end

    subgraph HostEngine["托管 Sunshine 宿主引擎 (host/sunshine)"]
        SS["sunshine.exe\n(无托盘 / 127.0.0.1 绑定 / SYSTEM 捕获能力)"]
    end

    subgraph Infra["非局域网基础设施 (自建或兼容 RustDesk Server)"]
        HBBS["sunlight-server / hbbs (21115/21116)"]
        HBBR["sunlight-server / hbbr (21117)"]
    end

    UI --> CM
    UI --> HM
    UI --> NM
    HM <-->|"HTTPS API (47990) + QProcess"| SS
    NM <-->|"sunlight_net_ffi.dll (C99 FFI)"| RT
    RT --> AGENT
    RT --> DIALER
    AGENT <-->|"127.0.0.1:47984/47989/48010 + 47998..48000"| SS
    CM <-->|"127.0.0.1:<Ephemeral Ports>"| DIALER
    AGENT <-->|"RegisterPk / PunchHole"| HBBS
    DIALER <-->|"TestNat / PunchHoleRequest"| HBBS
    DIALER <-.->|"P2P UDP Dual-Plane / TCP / LAN"| AGENT
    DIALER <-.->|"Relay Fallback (uuid)"| HBBR
    AGENT <-.->|"Relay Fallback (uuid)"| HBBR
```

---

## 2. 关键工程边界与隔离决策

### 2.1 为什么本机 Sunshine 采用「单包内置 + 托管引擎」而非强行静态链接？

通过代码审计 `Sunshine-noa` 与 `moonlight-qt-noa`，两者在同一进程内直接静态链接存在 4 个实质冲突：

1. **工具链 ABI 差异（Windows）**：Moonlight-Qt 使用 **MSVC 2022 (`cl.exe`) + Qt6**；Sunshine 在 Windows 依赖 **MSYS2 MinGW-UCRT64 (`g++` + Boost + FFmpeg + MinHook + libvirtualhid)**。
2. **进程级全局副作用**：Sunshine `src/main.cpp` 修改全局 `SIGINT/SIGTERM` 信号处理、`HIGH_PRIORITY_CLASS`、`NtSetTimerResolution`、全局 `std::locale`、10 秒强制 `DebugBreak()` 看门狗。
3. **特权模型隔离**：Windows 捕获 UAC/锁屏桌面需要服务权限（`sunshinesvc`）；Linux DRM/EGL 捕获需在任何 UI 线程启动前 fork 特权 worker。
4. **符号冲突**：Sunshine 与 Moonlight-Qt 各自嵌入了修改版 `ENet` 与 `nanoRS`，直接链接会导致符号重定义。

因此 Sunlight 将 `sunshine.exe` 作为同分发包内的 **托管宿主引擎（`host/sunshine.exe`）**，由 `SunlightHostManager` 自动写入 `<AppData>/Sunlight/sunshine.conf`（禁用多余托盘 `system_tray=disabled`）、通过 `--creds` 自动化凭证管理并经由 `https://127.0.0.1:47990/api/*` 实现主界面一键 PIN 配对、客户端解绑、应用与日志查看。

### 2.2 为什么 `sunlight-net` 必须拥有独立 Rust Tokio Runtime？

`moonlight-qt-noa` 的 `Session::exec()` 在串流期间会**在 Qt 主线程中阻塞运行 `SDL_WaitEventTimeout` 事件循环**，同时停止 `ComputerManager` 轮询。将所有 NAT 注册保活、KCP 定时驱动、UDP 数据报加解密与环回代理桥接放入 `sunlight_net_ffi.dll` 自带的 `tokio::runtime::Runtime`：
- 串流过程中界面线程阻塞完全不影响后台心跳、P2P 媒体转发与重连；
- `sunlight-net-core` 不依赖任何 Qt 或 Moonlight 类型，可独立编译为 CLI、库或集成进任意其他客户端。

### 2.3 零端口冲突的环回隧道模型（Ephemeral Loopback Bridge）

当用户在**同一台电脑**上既开启了本机 Sunshine Host（占用 `0.0.0.0:47989 / 47984 / 48010 / 47998 / 47999 / 48000`），又想连接远端另一台主机时，客户端代理绝不能再绑定标准固定端口。

`ClientBridge` 在 Sunlight 客户端中启用 **`PortMode::Ephemeral`**：
1. 对远端 Peer ID 拨号成功后，在 `127.0.0.1:0` 上由操作系统分配 **6 个互不冲突的随机端口**：
   - `http_port`、`https_port`、`rtsp_port`（TCP 监听器）
   - `video_port`、`control_port`、`audio_port`（UDP Socket）
2. `ComputerManager` 将 `NvComputer` 的活动地址设为 `127.0.0.1:<http_port>`、HTTPS 端口设为 `<https_port>`。
3. `NvHTTP::getServerInfo()` 在检测到隧道模式时**保留本地 `<https_port>`**（不被远端返回的 `<HttpsPort>47984</HttpsPort>` 覆盖）。
4. `Session` 发起 `/launch` 后，将返回的 `<sessionUrl0>` 改写为 `rtsp[enc]://127.0.0.1:<rtsp_port>`，并在调用 `LiStartConnection()` 前通过 `moonlight-common-c` 补丁 API **`LiSetTunnelUdpPortOverrides(videoPort, controlPort, audioPort)`** 注入 3 个本地 UDP 端口。
5. `NvComputer::getActiveAddressReachability()` 在隧道非 `lan_direct` 模式下返回 `RI_VPN`，确保 `packetSize = 1024` 与 `STREAM_CFG_REMOTE`，避免 `127.0.0.1` 被误判为千兆局域网导致 MTU 分片丢包。

### 2.4 多对一主机端 UDP 会话隔离（HostBridge）

远端多个客户端同时连接同一台宿主时，`HostBridge` 为**每一个已认证的 `PeerSession`** 独立分配 3 个面向本地 Sunshine 的临时 UDP Socket（分别连接 `127.0.0.1:47999 / 47998 / 48000`）。Sunshine 原生的 `ML_FF_SESSION_ID_V1` 会根据 `X-SS-Ping-Payload` 与 `X-SS-Connect-Data` 将回传视频/音频精确发往该会话对应的本地环回端口，天然实现多远端客户隔离。

---

## 3. 仓库目录结构

```text
Sunlight/
├── .github/workflows/
│   └── build-sunlight.yml      # 多层缓存 CI：Rust 矩阵 + Sunshine MSYS2 + Sunlight Qt6 打包
├── docs/
│   ├── RUSTDESK_NAT_ANALYSIS.md
│   └── ARCHITECTURE.md
├── host/
│   └── sunshine/               # Git Submodule -> Kanademote/Sunshine-noa
├── net/                        # 独立 Rust 网络工作区 (sunlight-net)
│   ├── Cargo.toml
│   └── crates/
│       ├── sunlight-net-proto/ # RustDesk rendezvous.proto / peer_handshake.proto / AddrMangle / BytesCodec / Crypto / Dual-Plane Frame
│       ├── sunlight-server/    # 轻量 RustDesk 兼容 hbbs + hbbr 服务器（含可测试库接口）
│       ├── sunlight-net-core/  # NAT 探测 / 打洞 / DualPlaneUdp + KCP + Relay / HostBridge + ClientBridge + E2E 测试
│       ├── sunlight-net-ffi/   # C99 头文件与 cdylib 动态库 (sunlight_net_ffi.dll/.so/.dylib)
│       └── sunlight-net-cli/   # 独立命令行工具 (host / dial / nat-test)
├── client/                     # 基于 moonlight-qt-noa 的统一 Qt6/QML 客户端
│   ├── Sunlight.pro
│   ├── patches/                # moonlight-common-c 最小隧道端口覆盖补丁
│   └── app/
│       ├── backend/            # SunlightHostManager, SunlightNetworkManager, NvComputer/ComputerManager/NvHTTP 集成
│       ├── streaming/          # Session 隧道重写 + LiSetTunnelUdpPortOverrides + QtMultimedia 可选保护
│       └── gui/                # HostDashboardView, SunlightHostSettingsPage, SunlightNetworkSettingsPage, 改造版 main/PcView/SettingsView
└── scripts/
    ├── patch-moonlight-common-c.py
    ├── build-windows.ps1
    └── run-e2e-demo.ps1
```

---

## 4. GitHub Actions 编译缓存效率架构

考虑到大型 C++/Qt/Boost/Rust 组合仓库的编译耗时，`.github/workflows/build-sunlight.yml` 设计了四级增量缓存：

1. **Rust 工作区 (`Swatinem/rust-cache@v2`)**：缓存 `net/target` 及 Cargo 注册表，按 `Cargo.lock` 与源码变更增量复用。
2. **Sunshine 宿主成品缓存 (`actions/cache@v4` keyed by `host/sunshine` gitlink SHA)**：只要 `host/sunshine` 子模块指向的 commit 未变，CI **5 秒内直接恢复编译好的 `sunshine.exe` 产物**，完全跳过 MSYS2 安装与 CMake 编译；发生变更时，底层仍叠加 **MSYS2 Pacman 缓存** + **CPM 源码缓存** + **npm 缓存** + **`ccache`**（4 层加速）。
3. **Moonlight 预编译依赖缓存 (`actions/cache@v4`)**：缓存 `client/libs/windows`（FFmpeg/SDL2/OpenSSL/libplacebo/Opus），仅当 `setup-deps.ps1` 变更时重新拉取。
4. **Qt6 与 MSVC `sccache` (`jdpurcell/install-qt-action` cache + `mozilla-actions/sccache-action` + `jom`)**：通过全局将 `/Zi` 替换为 `/Z7` 解除 `mspdbsrv.exe` 对 PDB 的锁冲突，实现 MSVC C++17 多核并行编译对象缓存。
