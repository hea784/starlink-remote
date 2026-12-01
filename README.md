# 星联远程（Uu远程 复刻 + 自建 P2P 后端）

## 已交付

### PC 控制端（Windows）
- `ui/index.html` + `ui/style.css` + `server/controller.py`（pywebview + WebView2 外壳）
- 界面：我的设备 / 全部设备 / 远程协助 / 开始协助 / 收藏设备 / 设置；设备卡片缩略图为被控电脑实时桌面
- 品牌「星联远程」、统一线性 SVG 图标、无任何会员门禁

### 信令与 P2P（两端共用）
- `server/signaling.py`：WebSocket 信令，只交换设备注册、验证码校验、双方 endpoint；**画面与键鼠不经服务器**
- `server/p2p.py`：UDP 打洞 + 13 字节协议头（type/frameId/seq/total）+ JPEG 帧分片 + 键鼠事件
- `server/agent.py`：被控端，注册、接受呼叫、截图发帧、执行键鼠

### Android 配套端（Kotlin + Jetpack Compose）
- 工程：`android/`（包名 `com.starlink.remote`，minSdk 26 / target 35）
- APK：`android/app/build/outputs/apk/debug/app-debug.apk`
- 界面按真实 UU远程 Android 截图对齐：
  - 我的设备：可控设备 + 全部设备胶囊 + 在线/离线分组 + 横向设备卡（在线卡显示实时桌面缩略图）
  - 设备详情：返回 + 在线胶囊 + 设备名 + ⋮ + 大图「进入桌面」+ 文件传输/观看模式（限免）/终端/更多 + 快速启动/添加应用
  - 远程协助：远控伙伴设备（设备ID 输入 + 开始远控 + 最近连接/收藏设备）+ 本设备 ID/验证码/复制并分享
  - 我的：头像 + 设备ID + 账号 + 已接收文件/消息中心/帮助与反馈/设置（**无会员入口**）
  - 设置：远程开机 Wake On LAN、允许本机共享屏幕、个人信息收集清单、关于、信令服务器、退出登录
- 远程桌面：显示对端画面，触摸=点击、拖动=鼠标移动

### 逆向资产（来自 `D:\下载\base.apk`）
- 判型：`com.netease.uuremote`，Application `com.remote.app.BlinkApplication`，主 Activity `ComposeMainActivity`（Compose + ARouter `/app/ComposeMainActivity`）
- 业务类：`com.remote.app.presenter.*`（HomeDevicesPresenter / HomeAssistPresenter / HomeCloudPresenter / HomeMinePresenter）、`AssistConnectionWorkflow`（设备ID+验证码连接）、`ScreenActivity`、`TerminalActivity`
- UI 素材：`android_assets/composeRes/`（374 个 Compose 资源，按 plugin 分组）
- 说明：`assets/39285EFA.dex`（71KB）jadx 解析越界，非主体；主 dex 导出 15153 类到 WSL `/tmp/uure/jadx_out/`

## 运行

### PC
```bash
cd uu-replica
python start_all.py
```
启动：信令 `:8765` → agent `DEMO-PC/123456` → 控制端窗口。

### Android（模拟器）
```bash
# 信令需监听 0.0.0.0（已默认），agent 公布地址用模拟器可达的 10.0.2.2
P2P_ADVERTISE_IP=10.0.2.2 PYTHONPATH=server python -u server/agent.py DEMO-PC 123456

# 安装并启动
adb install -r android/app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n com.starlink.remote/.MainActivity
```
设备页 → 点在线设备 → 进入桌面；或在「远程协助」输入 DEMO-PC（验证码在 agent 日志/设置里）。

真机：设置 → 信令服务器，改为 PC 的局域网 IP:8765。

## P2P 协议（自建，两端一致）

| 字段 | 长度 | 说明 |
|---|---|---|
| type | 1B | 1=PUNCH 2=FRAME 3=INPUT 4=CTRL |
| frameId | 4B | 帧序号，用于按帧重组，避免丢包串帧 |
| seq | 4B | 分片序号 |
| total | 4B | 分片总数 |

关键规则（实测得出）：
- 打洞包必须是完整 13 字节头（零长度会被对端丢弃）
- **回包必须发往打洞包的真实来源地址**：NAT 只保证来源地址可达；对端公布的地址（如模拟器内部 `10.0.2.16`）从外部不可路由
- 模拟器访问 `10.0.2.2` 时，宿主看到的来源是 `127.0.0.1`，不能按回环过滤

## 验证记录（observed）

- `python -m py_compile server/*.py start_all.py` 通过
- 信令 health：`{"ok":true,"peers":N,"rooms":M}`
- PC UI：截图 `final_ui.png`；`detect.mjs` → `[]`（零命中）
- Android 构建：`gradle assembleDebug` 成功（16.2MB APK）
- Android 界面：`and_devices.png` / `and_assist.png` / `and_mine.png` / `and_settings2.png` / `and_detail.png`
- **端到端**：Android 设备详情 →「进入桌面」→ 日志 `first frame 960x540`，截图 `and_remote_final.png` 显示本机 Windows 桌面
- agent 持续发帧：`[agent] sent frame #1991 to (...)`

## BitComet v2.21 打洞机制逆向结论（observed）

对 `D:/b069e52fee342aff4d0acb47e5c92302/比特彗星(BitComet)-v2.21` 做静态字符串分析，证据如下：

| 证据 | 出处 | 结论 |
|---|---|---|
| `Enable UDP hole punch for peers using uTP` | `BitComet_x64.exe` / `bitcometd.exe` 资源段 | 存在显式 UDP 打洞开关，面向 uTP（UDP 传输）对等端 |
| `NAT_TESTER`、`uTP IP/NAT detect`、`DialogNatDetect` | 两个主程序 | 内置 NAT 类型探测 |
| `Restricted Cone NAT`、`Port Restricted Cone NAT`、`NAT1/full cone not confirmed` | 资源段 | 按 Full Cone / Restricted / Port-Restricted 分类 |
| `At least 2 servers are needed for NAT type detection. Detect abort.` | 资源段 | NAT 探测要求 ≥2 个探测服务器 |
| `UPnP NAT port mapping: {G_UPNP_NAT_STATUS}` | 资源段 | 状态页展示 UPnP 映射状态 |
| `tools/UPNP.exe -add -tcpport -udpport -app -lanip` + `InternetGatewayDevice:1` / `WANIPConnection:1` / `WANPPPConnection:1` / `AddPortMapping` / `DeletePortMapping` | `tools/UPNP.exe` | 独立 UPnP 端口映射器（SOAP AddPortMapping） |
| `ListenPort=22223`、`EdListenPortUdp=22224` | `BitComet.xml` | TCP/UDP 分别监听固定端口 |
| `NAT_OP_ThreadProc`、`InterfaceUPNP`、`UPNPManage` | `tools/UPNP.exe` 符号 | UPnP 映射走独立管理线程 |

**它的策略可归纳为三层**：UPnP 端口映射（优先）→ NAT 类型探测 + UDP 打洞（uTP 对等端）→ DHT/Tracker 做地址发现；没有看到 TURN 式中继。

### 据此对星联远程做的优化（已落地）

1. **STUN-lite 反射地址发现**：信令服务器在同一端口 8765 上提供 UDP echo，回显客户端被观察到的 `ip:port`；两端在注册/更新时上报 `reflexive_ip/reflexive_port`。
2. **多目标打洞**：同时向「公布地址 + 反射地址 + 服务器地址」发打洞包，任意一条可达即建立。
3. **多目标发帧**：发送端对 `peers` 集合内所有候选地址同时发帧，避免单个候选不可路由导致断流。
4. **8s 保活**：定期向对端补发打洞包并刷新 `update_endpoints`，维持 NAT 映射。
5. **UPnP 端口映射**：`server/upnp.py` 实现 SSDP 发现 + SOAP `AddPortMapping`（UDP），agent/controller 启动时后台尝试。
   - 本机实测结果：`failed`（当前路由器/网络不响应 SSDP 或未开 UPnP），属预期内的尽力而为路径，不影响打洞。

### 实测踩到的 Windows UDP 坑（写进代码）

- Windows 上向不可达地址发 UDP 后，``recvfrom`` 会抛 ``OSError WinError 10054``（WSAECONNRESET）。此前被当作致命错误导致接收线程退出、画面静默中断；现在按非致命处理继续收包。
- 模拟器场景下"公布地址"（如 ``10.0.2.16``）宿主不可路由，必须向打洞包的真实来源地址回包；因此发送端对 ``peers`` 集合内所有候选地址同时发帧。

未做（可作为下一步）：按 BitComet 的 ≥2 服务器做 NAT 类型分类（Full Cone / Restricted / Port-Restricted），以及对称 NAT 下的中继回退。

## 未完成 / 限制

- Android 端作为**被控端**（别人连手机看手机屏幕）未实现：需 MediaProjection 授权与前台服务；当前 Android 只作主控端
- 跨公网对称 NAT 无中继回退；当前设计为直连打洞，失败即无画面（后续可加 TURN 式中继）
- 与原 UU远程 协议不互通（自建协议，非逆向复刻其私有协议）
- BitComet 打洞机制、UU远程 完整功能链的深度逆向尚未展开（可作为下一轮优化输入）

## UU远程 远程控制链路逆向结论（REA / Ghidra，observed）

对 `GameViewerServer.exe`、`StreamerCodecDetector.exe`、`nrd_renderer_ipc.dll` 的静态分析：

| 层 | 证据 | 含义 |
|---|---|---|
| 采集 | `MuMuCaptureSource`、`MuMuStreamerData`、`streamer_frame_width/height`、`streamer_scale_x/y` | 独立采集源 + 缩放，支持模拟器画面 |
| 区域编码 | `roishift=%d`、`Compression parameters specify a ROI`、`dirty rect single-surface` | 只编码变化区域（ROI/脏矩形） |
| 硬件编码 | `nvEncOpenEncodeSessionEx`/`nvEncEncodePicture`/async engines/split_mode/VBV；`AMFVideoEncoderVCE_AVC`/`HW_HEVC`；`MFXVideoENCODE_*`/oneVPL/LowPower/LowDelayBRC | NVENC / AMF / QSV 三套硬编码，GPU 纹理零拷贝（`nvEncRegisterResource`/`MapInputResource`，NV12/10bit） |
| 编码格式 | H.264 / HEVC / AV1（SVC、tiles、film grain） | 多编码器协商（`StreamerCodecDetector.exe` 就是探测器） |
| 传输 | `StreamerMessageDispatcher`、`ConnectionData`/`ConnectionPush`/`ConnectionStatistics`、`ControlledSession` | 数据通道 + 统计驱动的码控 |
| 渲染/输入 | `nrd_ipc_create/connect/send_streamer_data`、`nrd_input_send_event`、`nrd_input_send_text`、`CursorArbitrator` | 渲染端与串流端走 RPC/IPC；键鼠/文本输入经 RPC 注入 |
| 外设 | `ClipboardFileDescriptorListRequest/Response`、`FileTransferTaskManager`、`second_screen_streamer_cursor_`、`requested_hdr`/`hdr_codec` | 剪贴板（含文件描述符）、文件传输、多屏、HDR |
| 软件回退 | `nvenc unavailable, fallback to software` | 无硬编时退软件编码 |

**结论：144 帧的关键不是网络，而是硬件编码器 + GPU 纹理零拷贝 + 只编码变化区域 + 低延迟码控。**
我们当前是 JPEG(软件)+UDP 全帧，实测 1080p 约 28 FPS；协议/UI 支持 144 目标，但达不到。

### 据此已做的优化
- 抓屏改用 `mss`，编码改用 OpenCV(libjpeg-turbo)，帧率 14→28 FPS（1080p）
- 帧循环按 `REMOTE_FPS`（默认 144，上限 144）驱动；UI 显示实时 FPS
- 新增光标叠加（`REMOTE_CURSOR=1`）与多显示器选择（`REMOTE_MONITOR=1..N`）

### 建议但未做（需要更大改造）
1. NVENC/AMF/QSV 硬编码（可走 ffmpeg `h264_nvenc` + Android MediaCodec 解码）
2. ROI/脏矩形增量编码（配合帧间差分，只传变化块）
3. 剪贴板文本同步（新增 CTRL 消息类型）
4. 文件传输（分块 + 断点续传）
5. 多屏完整支持（当前仅按显示器索引切换）

## UI 功能矩阵（本次审计后）

| 界面元素 | 状态 | 处理 |
|---|---|---|
| PC 设备卡 / 远程协助 / 设置 / 开始协助 | 已实现 | — |
| PC 复制并分享、连接、断开、最小化/最大化/关闭、远程截图 | 已实现 | 截图保存到 `图片\StarlinkRemote` |
| PC 右上角投屏/通知/账户/菜单 | 未实现 | **已移除**（含常驻红点） |
| PC 功能条（文件传输/观看模式/终端/端口映射/应用）、快速启动、全部设备、设置 tab | 未实现 | 点击提示"当前版本暂未实现" |
| PC 设置开关 | 仅界面 | 状态本地持久化，但无系统副作用 |
| Android 设备列表/详情/进入桌面/开始远控/复制分享/断开/退出登录 | 已实现 | 退出登录会重置设备身份 |
| Android 分组折叠 | 已实现 | — |
| Android 文件传输/观看模式/终端/更多/添加应用/最近连接/收藏设备/我的页条目/设置开关 | 未实现 | Toast 提示"当前版本暂未实现" |
| Android 设置开关 | 仅界面 | 状态本地持久化，无系统副作用 |

## 手机如何连上电脑（连接保障与边界）

**链路**：手机 → 信令（控制端内置 :8765）交换设备ID/UDP端点 → 双端 UDP 打洞 → 点对点传画面/键鼠（不经服务器）。

**已做的保障**
1. 控制器内置信令，无需单独部署服务器
2. STUN-lite 反射地址发现（信令同端口 UDP echo）
3. 多目标打洞：公布地址 + 反射地址 + 服务器地址
4. 多目标发帧（最多 2 个候选），避免单地址不可路由
5. 8 秒保活维持 NAT 映射；UPnP 端口映射尽力尝试
6. 回包优先真实来源地址（实测模拟器 NAT 下唯一可靠路径）

**已验证**：Android 模拟器（NAT 后）→ Windows 被控端，日志 `first frame 960x540`，实测约 28 FPS。

**能保证的场景**：同一局域网（同 WiFi/同一路由器）——直接可达。
**需要额外条件的场景**：跨公网时，需要
- 用 Tailscale / ZeroTier 等组虚拟局域网（推荐，零配置打洞），或
- 在路由器上给 PC 做 UDP 端口映射（UPnP 或手动），或
- 公网 IP + 放行防火墙
**无法保证**：双方均为对称 NAT / CGNAT 且没有任何中继时，UDP 打洞会失败；当前按"不经过服务器"的要求未实现 TURN 中继。

**排查顺序**
1. `curl http://<PC_IP>:8765/health` 返回 `{"ok":true,...}`
2. 手机设置 → 信令服务器 填 `<PC_IP>:8765`
3. Windows 防火墙放行 StarlinkRemote / StarlinkAgent（UDP 8765 与随机端口）
4. 看代理端日志是否出现 `first frame`

## 单一客户端（v1.2.0）

Windows 端只有 **一个 `StarlinkRemote.exe`**，双击即可：

- 自动以 `--hub` 角色启动内置信令（UDP echo + WS）
- 自动以 `--agent` 角色注册本机为被控端（默认设备号 `THIS-PC / 123456`）
- 主进程打开无边框内嵌 WebView2 窗口作为控制端
- 不依赖 cmd、不弹控制台、不需要安装 Python

`--hub` / `--agent` 是同一个 exe 的内置角色参数，用户无需手动使用。

## Rust 重写版（v1.1.0）

`rust/` 是完整的 Rust 实现，不依赖 Python / 浏览器：

| 组件 | 说明 |
|---|---|
| `starlink-hub.exe` | 信令服务器：`/ws` + 同端口 UDP echo（STUN-lite），无控制台窗口 |
| `starlink-agent.exe` | 被控端：xcap 抓屏 + image JPEG + Windows SendInput 键鼠注入 + 终端管道 + 剪贴板 |
| `starlink-controller.exe` | 控制端：内嵌 **WebView2 窗口**（wry + tao），自带本地 HTTP/RPC，不打开浏览器、无控制台窗口 |
| `ui/` | 同一套 HTML/CSS，`ui/bridge.js` 在无 pywebview 时自动切到本地 WebSocket RPC |

### 构建
```bash
cd rust
rustup target add x86_64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
# 运行前把 WebView2Loader.dll 放到 starlink-controller.exe 同目录
```

### 运行
```bash
starlink-hub.exe                       # 信令
starlink-agent.exe DEMO-PC 123456      # 被控端（环境变量 REMOTE_FPS/MONITOR/SCALE/QUALITY）
starlink-controller.exe                # 控制端窗口（内嵌 WebView2）
```

### 终端（已实现）
- 控制端 UI 点「终端」打开右侧终端抽屉，实际在被控端启动 `cmd.exe`（UTF-8），命令经 CTRL 通道往返；`exit` 关闭。
- 启动软件不会出现任何控制台黑框（`#![windows_subsystem = "windows"]`）。

### 文件传输（已实现）
- 控制端点「文件传输」选择本地文件，按 48KB 分片经 CTRL 通道发送；被控端保存到 `%USERPROFILE%\Downloads\StarlinkRemote\`。
- 实测：58,000 字节测试文件完整送达，内容一致（SHA 级比对通过）。

### 与 Python 版关系
- 协议完全一致（13 字节头、信令消息、CTRL JSON），Android 客户端无需改动即可连 Rust 版；已实测 `first frame 864x486`。
- Python 版保留作为参考实现，Rust 版是正式交付。

## 功能补齐状态（v1.2 开发中，未发布）

| 功能 | 状态 |
|---|---|
| 单客户端（一个 exe 含 hub/agent/UI） | 已实现 |
| 无边框内嵌 WebView2 窗口 | 已实现 |
| 多屏切换 | 已实现（设置→画面设置，显示器 1/2 实时切换） |
| 帧率/画质/缩放实时调整 | 已实现（30/60/90/144；流畅/均衡/高清） |
| 远程终端 | 已实现（Windows 端 + Android 端） |
| 文件传输 | 已实现（Windows 发/收；Android 选文件发送） |
| 剪贴板同步 | 已实现（两端） |
| 观看模式 | 已实现（两端） |
| WOL 唤醒 | 已实现（Android） |
| NVENC/AMF/QSV 硬件编码 | **未实现**：需引入 ffmpeg/MediaCodec 硬编链路 + Android 解码器，属独立子系统 |
| ROI 脏矩形增量编码 | **未实现**：需协议 v2（区域帧头 + 双端合成），与现有整帧协议不兼容 |
| HDR | **未实现**：需 10bit 采集/编码/显示全链路 |

> 说明：硬编/ROI/HDR 不是"加个开关"能完成的，改动会触及采集、编码、协议、双端解码四个层面；为避免交付"看起来有、实际不工作"的功能，这三项保持未实现状态并列入后续版本。
