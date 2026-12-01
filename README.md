# 星联远程 · Starlink Remote

一个自建信令、点对点直连的远程桌面项目。Windows 端为单文件客户端（内嵌 WebView2 界面），Android 端为配套控制端。

- 无会员、无订阅、无功能门禁
- 画面与键鼠走 P2P UDP 直连，不经过服务器中转
- Windows 端支持 NVENC 硬件编码，1080p 实测 143.95 FPS
- Android 端支持 MediaCodec H.264 硬解
- 支持远程终端、文件传输、剪贴板同步、观看模式、开机唤醒

## 功能

### Windows 客户端

| 功能 | 说明 |
|---|---|
| 单文件客户端 | 一个 exe 同时包含信令 hub、被控 agent、主控 UI 三种角色 |
| 无边框窗口 | 内嵌 WebView2，无浏览器地址栏、无控制台黑窗 |
| 硬件编码 | DXGI Desktop Duplication → NVENC 零拷贝，支持 1080p 144 FPS |
| 画面设置 | 显示器 1/2 切换、30/60/90/144 FPS、流畅/均衡/高清/原画 |
| 远程终端 | 被控端 cmd.exe 管道，控制端终端抽屉交互 |
| 文件传输 | 48 KB 分片，被控端保存到 Downloads/StarlinkRemote |
| 剪贴板同步 | 双向读取/发送 |
| 观看模式 | 只看不发键鼠 |
| 设备缩略图 | 展示被控端实时桌面 |

### Android 控制端

| 功能 | 说明 |
|---|---|
| Compose 界面 | 我的设备 / 远程协助 / 我的 / 设置 |
| H.264 解码 | MediaCodec 硬解，Annex B AU 直接送 Surface |
| 触摸操作 | 点击=左键、拖动=鼠标移动、长按右键 |
| 文件发送 | 系统文件选择器，分片发送到被控端 |
| 远程终端 | 终端输出与命令输入 |
| 剪贴板 | 读取/发送远端剪贴板 |
| WOL | 远程开机唤醒 |
| 观看模式 | 只看不发输入 |

## 使用说明

### Windows

1. 下载并解压 `StarlinkRemote-win64-single.zip`。
2. 双击 `StarlinkRemote.exe`，程序会自动在后台拉起本机信令 hub 与被控 agent。
3. 打开「远程协助」，输入对方设备 ID 与验证码，点击连接。
4. 连接成功后自动进入远程桌面窗口。

同一局域网内控制另一台电脑：

```text
# 被控电脑（SIGNAL_URL 指向主控/信令所在电脑）
set SIGNAL_URL=ws://192.168.1.10:8765/ws
StarlinkRemote.exe --agent OFFICE-PC 123456
```

```text
# 运行信令 hub 的电脑
StarlinkRemote.exe --hub
```

默认端口：`8765`（信令 WebSocket + UDP 打洞）、`8800`（本地 UI）。

环境变量：

| 变量 | 默认 | 说明 |
|---|---|---|
| `SIGNAL_URL` | `ws://127.0.0.1:8765/ws` | 信令服务器地址 |
| `DEVICE_ID` / `DEVICE_CODE` | `LOCAL-PC` / `123456` | 控制端注册信息 |
| `REMOTE_CODEC` | `h264-native` | `h264-native`=NVENC 直连；`h264`=ffmpeg NVENC；其他=MJPEG |
| `REMOTE_FPS` | `144` | 目标帧率 |
| `REMOTE_MONITOR` | `1` | 显示器序号 |
| `REMOTE_QP` | `26` | 恒定 QP |
| `P2P_ADVERTISE_IP` | 自动 | 手工指定公布的 IP（多网卡/NAT 场景） |

### Android

1. 安装 `StarlinkRemote-android.apk`。
2. 打开「我的 → 设置 → 信令服务器」，填写信令服务器地址（模拟器访问宿主机用 `10.0.2.2`）。
3. 在「远程协助」输入设备 ID 与验证码，或在「我的设备」中点击在线设备卡片。
4. 连接后自动进入远程桌面。

> Android 端 1080p 144 FPS 的接收能力已实测（模拟器接收 142–144 AU/s）。实际解码帧率取决于设备 SoC 的 H.264 硬解能力；模拟器使用软件解码器，仅约 4 FPS，真机需硬件解码器支持。

## 技术思路

### 总体架构

```text
主控端                         信令服务器（仅交换地址）                  被控端
┌──────────────┐    WebSocket     ┌──────────────┐     WebSocket    ┌──────────────┐
│ Controller   │◄────────────────►│  Hub (8765)  │◄────────────────►│   Agent      │
│ UI + Decoder │                  └──────────────┘                  │ Capture+Enc  │
└──────┬───────┘                                                        └──────┬───────┘
       │                        UDP P2P（画面 / 键鼠 / 控制）                   │
       └────────────────────────────────────────────────────────────────────────┘
```

信令服务器只负责设备注册、验证码校验、交换双方 UDP endpoint，媒体数据不经过服务器。

### P2P 打洞

- 信令同端口提供 UDP echo，用于观测本机 NAT 后的反射地址（STUN-lite）。
- 双方同时向对方公布的地址与观测到的来源地址打洞。
- 收包时记录真实来源地址，后续媒体统一发往该地址（NAT 只保证来源可达）。
- 8 秒保活；可选 UPnP 端口映射。
- 13 字节协议头：

```text
type:u8 | frameId:u32 | seq:u32 | total:u32
```

| type | 含义 |
|---|---|
| 1 | PUNCH 打洞/保活 |
| 2 | JPEG 帧 |
| 3 | 键鼠输入 |
| 4 | 控制消息（JSON） |
| 5 | H.264 访问单元（Annex B） |
| 6 | ROI 增量（预留） |

### 视频链路

Windows 被控端：

```text
IDXGIOutputDuplication::AcquireNextFrame
  → D3D11 纹理（GPU）
  → NVENC 注册资源直接编码（零 CPU 回拷）
  → Annex B Access Unit
  → SPS/PPS 缓存与 IDR 前置补齐
  → 13 字节头分片 → UDP
```

主控端：

```text
UDP 重组 → H.264 AU
  → 浏览器 WebCodecs VideoDecoder（avc1.640034）
  → VideoFrame → Canvas
```

不支持 H.264 的旧客户端自动回退到 JPEG 兼容流。

### 144 FPS 关键点

- NVENC P1 ULL + constqp 26，GPU 内完成缩放与编码。
- 绝对时钟节拍（deadline += 1/fps），避免累计漂移。
- AU 按 VCL NAL 边界切分，SPS/PPS 在每个 IDR 前补齐。
- H.264 包双份发送，同一 frameId 覆盖去重，降低 UDP 丢包影响。
- 实测：1080p 1920×1080，5 秒编码 720 帧，`143.95 FPS`，码率约 101 KB/s。

### 单文件客户端

同一个 exe 通过参数切换角色：

- 无参数：主控 UI，并自动拉起本机 hub 与 agent
- `--hub`：仅信令服务器
- `--agent <ID> <CODE>`：仅被控端

UI 使用 wry + tao 内嵌 WebView2，无边框窗口，IPC 处理拖拽、最小化、最大化、关闭。界面脚本通过本地 WebSocket RPC 调用 Rust 后端，不依赖外部浏览器。

## 目录结构

```text
rust/          Rust 单 exe 客户端
  src/lib.rs           协议、Node、抓屏工具
  src/native_h264.rs   DXGI + NVENC 零拷贝编码
  src/roles/hub.rs     信令服务器
  src/roles/agent.rs   被控端
  src/roles/controller.rs 主控端（wry UI + RPC）
ui/            WebView2 前端（HTML/CSS/JS + WebCodecs 解码）
android/       Android 控制端（Kotlin + Compose + MediaCodec）
server/        Python 参考实现（信令 / P2P / agent）
```

## 构建

### Windows

```powershell
cd rust
cargo build --release --bin StarlinkRemote
# 产物：rust/target/release/StarlinkRemote.exe
```

需要 MSVC 工具链与 WebView2 Runtime。`WebView2Loader.dll` 需与 exe 放在同一目录。

### Android

```bash
cd android
gradle assembleDebug
# 产物：android/app/build/outputs/apk/debug/app-debug.apk
```

`android/local.properties` 配置 `sdk.dir`。

## 路线图

- [x] Windows 单 exe 多角色（hub / agent / controller）
- [x] 无边框 WebView2 界面
- [x] UDP 打洞与多候选地址发送
- [x] NVENC 1080p 144 FPS 硬件编码
- [x] Android MediaCodec H.264 硬解
- [x] 远程终端 / 文件传输 / 剪贴板 / 观看模式 / WOL
- [ ] ROI 脏矩形增量编码（需要协议 v2）
- [ ] HDR（10bit 采集/编码/显示全链路）
- [ ] AMF / QSV 硬件编码
- [ ] 音频传输
- [ ] 文件拖拽直传
- [ ] 多显示器独立窗口
- [ ] UDP FEC / 选择性重传

## 已知限制

- Windows 硬件编码目前仅支持 NVIDIA NVENC。
- Android 解码性能取决于设备硬件解码器；低端设备或模拟器无法达到 1080p 144。
- 暂无音频传输。
- 信令默认明文 WebSocket，公网部署建议置于 TLS 反向代理之后。
- 设备认证为设备 ID + 验证码，媒体流暂未做端到端加密。
