# RustDesk NAT 穿透、连接协调、P2P 与 Relay 技术深度分析与 Sunlight 网络层演进

本文档基于对 `rustdesk-noa`（RustDesk 1.5.3）及 `rustdesk/hbb_common` 协议与源码的逐模块分析，提炼其成熟的 **NAT 穿透、连接协调（Rendezvous）、多传输竞争（P2P）与中继回退（Relay）** 技术体系，并阐述 **Sunlight** 如何将其独立抽取为 `sunlight-net` 并针对 **Sunshine / Moonlight 低延迟音视频串流** 进行数据面升级。

---

## 1. RustDesk 网络架构总览

RustDesk 的网络层在源码中横跨以下核心模块：

- **`libs/hbb_common`**：客户端与 `hbbs`/`hbbr` 服务端共享基础库，定义 `protos/rendezvous.proto`、`Stream`/`FramedStream`、`BytesCodec`、`AddrMangle`、`socket_client`、`WebRTCStream`。
- **`src/rendezvous_mediator.rs`**：被控端（Host）信令常驻器，负责 Peer/PK 注册、保活心跳、响应 `FetchLocalAddr`、`PunchHole`、`RequestRelay`，并维护并发打洞名额池（`UDP_PUNCHES = 32`, `TCP_PUNCHES = 32`, `MAX_WEBRTC_ANSWERERS = 16`）与中继 SSRF 白名单（`REPORTED_RELAYS`）。
- **`src/client.rs`**：主控端（Client）连接编排器，负责双腿并发拨号（Preferred Leg + TCP Fallback Leg）、UDP 端口探测（`test_udp_uat`）、P2P 优先仲裁器（`race_transports_prefer_webrtc`）与主动中继回退（`request_relay`）。
- **`src/common.rs`**：NAT 类型探测（`test_nat_type_`）、IPv6 公网地址探测（`test_ipv6`）、UDP 主动握手（`punch_udp`）、Rendezvous TCP 信道加密（`secure_tcp` / `secure_tcp_required`）及 NaCl 密钥封装。
- **`src/kcp_stream.rs` & `src/server.rs`**：KCP-over-UDP 可靠流封装与端到端身份握手（`identity_handshake`）。

### 端口约定（以 `RENDEZVOUS_PORT = 21116` 为基准）

| 端口 | 协议 | 组件 | 用途 |
|---|---|---|---|
| `21115` (`-1`) | TCP | `hbbs` | NAT 类型探测辅端口、Peer 在线状态批量查询 |
| `21116` (`base`) | UDP | `hbbs` | 被控端注册心跳（NAT 映射保活）、UDP 探测与打洞推送 |
| `21116` (`base`) | TCP/WS | `hbbs` | 信令控制（`PunchHoleRequest` / `RequestRelay` / `KeyExchange`） |
| `21117` (`+1`) | TCP/WS | `hbbr` | 匿名字节流中继配对端口（按 `uuid` 桥接双端） |
| `21118` (`+2`) | TCP | 客户端/被控端 | `direct_server` 直连 IP 监听端口 |
| `21119` (`+3`) | UDP | 局域网 | `PeerDiscovery` 广播发现端口 |

---

## 2. 连接生命周期与 NAT 穿透核心机制

### 2.1 被控端注册与 NAT 保活（`RendezvousMediator`）

1. **传输选择**：优先 UDP（`start_udp`），若处于 HTTP/HTTPS 代理、WebSocket（`use_ws()`）或禁用 UDP 环境则降级为持久加密 TCP（`start_tcp`）。
2. **两阶段注册**：
   - 未确认公钥时发送 `RegisterPk { id, uuid, pk, no_register_device }`，携带 Ed25519 公钥。
   - 公钥确认后定期发送轻量 `RegisterPeer { id, serial }` 维持 NAT 映射表活跃。
3. **健康监控与重绑**：基于 EMA 平滑 RTT；连续超时达到 `MAX_FAILS2`（4 次）且超过 `DNS_INTERVAL`（60 秒）时调用 `rebind_udp_for` 重建 UDP Socket，解决网络切换或 DHCP 续租导致的死 Socket 问题。

### 2.2 NAT 类型识别与端点探测

1. **双端口 TCP NAT 检测（`test_nat_type_`）**：
   - 使用 `SO_REUSEADDR`/`SO_REUSEPORT` 绑定同一个本地 `local_addr`，依次连接 `hbbs:21116` 与 `hbbs:21115` 发送 `TestNatRequest`。
   - 若服务端回传的公网映射端口 `port1 == port2`，判定为 **`ASYMMETRIC`（锥形 NAT / EIM）**；否则判定为 **`SYMMETRIC`（对称 NAT / EDM）**。
   - **关键设计取舍**：RustDesk 不做高失败率的生日悖论端口预测，当任一端为 `SYMMETRIC` 时，IPv4 传统打洞直接切入 `relay_v4`，同时仍允许 IPv6 直连与 WebRTC ICE 并发竞争。
2. **Per-Session UDP NAT 端口探测（`test_udp_uat`）**：
   - 主控端发起连接前新建临时 UDP Socket 向 `hbbs:21116` 发送 `TestNatRequest`，等待 `hbbs` 回传 `TestNatResponse.port`（等待窗口受 `TCP_RTT_PLAUSIBLE_MIN = 100ms` 与 `UDP_NAT_TEST_GRACE = 400ms` 保护，防止透明代理误导超时）。
   - 该机制保证信令里携带的 `udp_port` 与实际打洞 Socket 的外网映射端口完全一致。

### 2.3 双腿并发协调与 P2P 优先仲裁

为了同时兼容 **WebRTC Trickle ICE（需保持信令 TCP 长连接）** 与 **TCP Simultaneous Open（必须释放并复用信令 TCP 的 `local_addr`）**，RustDesk 主控端在 `Client::_start` 中拆出两条信令腿：

1. **Preferred Leg**：携带 `udp_port`（IPv4 UDP 打洞）、`socket_addr_v6`（IPv6 直连）以及可选的 `webrtc_sdp_offer`。
2. **Fallback TCP Leg**：当允许 TCP 打洞时并发启动，`udp_port = 0` 且不带 WebRTC offer，专用于释放本地端口后做 TCP 同时打开。

在连接结果收敛阶段，`race_transports_prefer_webrtc` 实现**延迟回退仲裁**：
- 若直连 P2P（UDP/KCP、TCP Punch、IPv6、非 TURN 的 WebRTC）成功，**立即胜出**。
- 若 Relay（或 TURN）先到达，**暂存并等待 `relay_fallback_delay_ms`（默认 2500ms）**，给直连路径留出完成握手的时间；超时或全部直连失败后才正式切换为 Relay。

```mermaid
sequenceDiagram
    participant C as 主控端 (Client)
    participant S as hbbs (21116)
    participant H as 被控端 (Host)
    participant R as hbbr (21117)

    C->>S: TestNatRequest (新 UDP Socket)
    S-->>C: TestNatResponse (mapped udp_port)
    C->>S: PunchHoleRequest (id, nat_type, udp_port, v6)
    alt 同公网 IP (LAN Shortcut)
        S->>H: FetchLocalAddr
        H->>S: LocalAddr (内网 IP:Port)
        S-->>C: PunchHoleResponse (is_local=true)
        C->>H: 内网 TCP 直连
    else 任一端 SYMMETRIC NAT 或 force_relay
        S->>H: PunchHole
        H->>S: RelayResponse (uuid, relay_server)
        S-->>C: RelayResponse (+ 签名 IdPk)
        par 双端连接中继
            H->>R: RequestRelay (uuid)
            C->>R: RequestRelay (uuid)
        end
        R-->>C: 透明双向转发 <-> H
    else 锥形 NAT (UDP / TCP 打洞)
        S->>H: PunchHole
        H->>S: PunchHoleSent (UDP Socket 发送，暴露外网端口)
        S-->>C: PunchHoleResponse (is_udp=true, peer_addr, 签名 IdPk)
        par UDP 主动打洞确认
            C->>H: "RDP?" + tid_le64
            H->>C: "RDP!" + tid_le64
        end
        Note over C,H: 打洞成功后建立 E2E 加密数据面
    end
```

### 2.4 局域网直连、主动打洞与中继防滥用

1. **同公网 IP 局域网捷径（`FetchLocalAddr` -> `LocalAddr`）**：`hbbs` 检测到双端出口 IP 相同时下发 `FetchLocalAddr`，被控端打开可复用 TCP 监听并将内网 `local_addr`（经 `AddrMangle` 编码）回传给主控端，避免 hairpin NAT 绕行。
2. **UDP 主动打洞确认（`punch_udp`）**：
   - 使用固定 12 字节探测包：`b"RDP?" || tid_le64`（探测）与 `b"RDP!" || tid_le64`（确认），指数退避重试 3 秒。
   - **关键细节**：被控端（`listen = true`）在收到首个非探测包（即真正的上层协议首个包）之前持续应答 `RDP!`，并把该首包作为 `init_packet` 交给上层传输层，彻底避免丢失首包。
   - **Windows 陷阱修复**：必须对 UDP Socket 设置 `SIO_UDP_CONNRESET = FALSE`，否则在对方打洞包尚未到达前收到的 ICMP Port Unreachable 会触发 `WSAECONNRESET` 导致接收循环报错退出。
3. **TCP 同时打开（`punch_tcp_until_connected`）**：
   - 被控端向 `hbbs` 发送 `PunchHoleSent` **之前**，先用相同 `local_addr` 对 `peer_addr` 发起一次 30ms 超时的预连接（在己方网关打开状态映射），随后释放该临时连接并在同一端口上同时执行 `accept()` 与指数退避 `connect()`。
4. **`hbbr` 匿名中继与防 SSRF**：
   - `hbbr` 不参与密钥协商，仅通过 `uuid`（1..128 字符 `[A-Za-z0-9_-]`）将两路 TCP 拼接并 `copy_bidirectional`。
   - 被控端维护 `REPORTED_RELAYS`（TTL 600 秒），拒绝跳转到自身未声明过的第三方中继地址，防止被恶意 `RequestRelay` 当作 SSRF 跳板。

---

## 3. 三层端到端加密与防降级安全模型

RustDesk 采用 `libsodium` 密码原语体系（Ed25519 / X25519 / XSalsa20-Poly1305 / BLAKE2b），Sunlight 在纯 Rust 中实现 **100% 线缆格式兼容**：

1. **信令层加密（Client <-> `hbbs` TCP）**：
   - `hbbs` 下发 `KeyExchange { keys: [sign(eph_pk, rs_sk)], version, signed_params }`。
   - 客户端用预置服务器公钥 `rs_pk` 验签，并用 `rdkx-params` 域前缀校验 `KxParams` 防止降级重放。
2. **Peer 身份绑定（PKI via `hbbs`）**：
   - `hbbs` 在 `PunchHoleResponse.pk` / `RelayResponse.pk` 中下发 `sign(IdPk { id, pk }, rs_sk)`。
   - 主控端验证 `rs_pk` 签名与 `id == target_id`，获得可信的被控端长期 Ed25519 公钥。
3. **端到端会话密钥协商（KX v1）**：
   - 被控端生成临时 X25519 密钥对 `(eph_pk_h, eph_sk_h)`，用长期 Ed25519 私钥签发 `SignedId(IdPk { id, pk: eph_pk_h, kx_version })`。
   - 主控端验签后生成临时 `(eph_pk_c, eph_sk_c)` 与 32 字节对称密钥，用 `crypto_box(eph_pk_h, eph_sk_c, nonce=0)` 封包发送 `PublicKey`。
   - **KX v1 双向拆分密钥**：双方使用 keyed BLAKE2b-256 绑定完整握手上下文 `KxTranscript = ("rdkx-spl" || dir || advertised || picked || eph_pk_c || eph_pk_h)` 分别派生发起方/接收方独立的 `XSalsa20-Poly1305` 密钥，彻底杜绝反射攻击与中间人降级。

---

## 4. 从 RustDesk 到 Sunlight：针对游戏串流的数据面演进

### 为什么不能直接照搬 RustDesk 的单一 KCP/TCP 流？

RustDesk 自身视频走内部定制编码，因此将所有消息塞入一条 `Stream`（TCP 或 KCP-over-UDP）。但 **Sunshine + Moonlight** 协议栈包含两类截然不同的流量：

1. **控制信令面（TCP）**：HTTP `/serverinfo`、`/pair`（47989）、HTTPS mTLS `/launch`、`/applist`、ABR、剪贴板（47984）、RTSP 握手（48010）。要求**可靠有序、支持短连接并发复用**。
2. **实时媒体与输入面（UDP）**：
   - **视频流（47998）**：RTP + `NV_VIDEO_PACKET` + **Reed-Solomon FEC 前向纠错**。Sunshine 与 Moonlight 已内置抗丢包恢复机制，若再用 KCP/TCP 强行重传，一次丢包会造成整个接收队列**队头阻塞（HoL Blocking）**，画面延迟飙升数百毫秒。
   - **音频流（48000）**：48 kHz Opus + 4+2 RS FEC（PT 127），同样对抖动极其敏感。
   - **控制流（47999）**：Moonlight 自带定制 **ENet-over-UDP**（多通道可靠/不可靠调度、AES-GCM 加密与周期 ping）。在 KCP 之上再跑 ENet 会出现经典的 **TCP-over-TCP 拥塞雪崩**。

### Sunlight `sunlight-net` 的 Dual-Plane 升级方案

`sunlight-net` **100% 保留 RustDesk 的 `hbbs`/`hbbr` 信令、NAT 探测、打洞与 KX v1 加密协议**，同时将 P2P 数据面升级为双平面架构：

| 传输路径 | 视频 (`47998`) / 音频 (`48000`) / ENet (`47999`) | HTTP (`47989`) / HTTPS (`47984`) / RTSP (`48010`) |
|---|---|---|
| **P2P UDP（IPv4 / IPv6，主力模式）** | **原生 AEAD 加密不可靠 UDP 数据报**（`magic='S'` + `type` + `seq_le64` + `XSalsa20-Poly1305` + 64-bit 抗重放滑窗）—— **零队头阻塞**，直通 Sunshine FEC 与 ENet | 在**同一打洞成功的 UDP Socket 四元组**上承载纯 Rust **KCP** 可靠复用流（`ReliableMux`），复用传输 HTTP/HTTPS/RTSP 多条 TCP 短连接 |
| **P2P TCP / LAN / `hbbr` Relay** | 经 `BytesCodec` + `StreamCipher` 复用转发；调度器赋予 **TCP/ENet 控制 > 音频 > 视频（有界队列 cap=64，满时丢弃最老视频包）** 优先级，消除中继 Bufferbloat | 同一加密字节流内按 `stream_id` 多路复用（`TcpOpen` / `TcpData` / `TcpClose`） |
