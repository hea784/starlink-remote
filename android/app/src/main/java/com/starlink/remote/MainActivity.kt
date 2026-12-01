package com.starlink.remote

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.SurfaceTexture
import android.view.TextureView
import android.os.Bundle
import android.widget.Toast
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.Apps
import androidx.compose.material.icons.outlined.ArrowBack
import androidx.compose.material.icons.outlined.ChevronRight
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.FileCopy
import androidx.compose.material.icons.outlined.FileDownload
import androidx.compose.material.icons.outlined.GridView
import androidx.compose.material.icons.outlined.HelpOutline
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.KeyboardArrowDown
import androidx.compose.material.icons.outlined.KeyboardArrowUp
import androidx.compose.material.icons.outlined.MoreVert
import androidx.compose.material.icons.outlined.Notifications
import androidx.compose.material.icons.outlined.Person
import androidx.compose.material.icons.outlined.PowerSettingsNew
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.Terminal
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONObject
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.nio.ByteBuffer

// ---------- 数据模型 ----------
data class Peer(val id: String, val code: String)

// ---------- 网络层：信令(WebSocket) + P2P(UDP) ----------
object Net {
    @Volatile var myId: String = ""
    @Volatile var myCode: String = "000000"
    @Volatile var peers: List<Peer> = emptyList()
    @Volatile var status: String = "idle"      // idle / calling / connected / fail:xxx
    // Compose State：赋值触发重组（否则画面帧到了 UI 不刷新）
    private val latestState = androidx.compose.runtime.mutableStateOf<Bitmap?>(null)
    var latest: Bitmap?
        get() = latestState.value
        set(v) { latestState.value = v }
    @Volatile var connected: Boolean = false
    @Volatile var frameCount: Long = 0
    @Volatile var recvAuCount: Long = 0
    @Volatile private var h264Seen = false
    @Volatile private var h264PktSeen = false
    @Volatile var watchOnly: Boolean = false
    @Volatile var lastClip: String? = null
    @Volatile var termBuf: String = ""
    @Volatile var appCtx: android.content.Context? = null
    @Volatile var serverHost: String = "10.0.2.2"
    @Volatile var serverPort: Int = 8765

    // H.264 硬解状态（Compose 可观察）
    var h264Active by androidx.compose.runtime.mutableStateOf(false)
    var streamW by androidx.compose.runtime.mutableIntStateOf(1920)
    var streamH by androidx.compose.runtime.mutableIntStateOf(1080)

    val h264 = H264Decoder(
        onFrame = { frameCount++ },
        onSize = { w, h -> streamW = w; streamH = h },
        onActive = { h264Active = true },
    )

    fun attachH264(surface: android.view.Surface) {
        Log.i("SL", "h264 attach surface")
        h264.attach(surface)
    }
    fun detachH264() {
        h264.detach()
        h264Active = false
    }

    private val http = OkHttpClient()
    private var ws: WebSocket? = null
    private var udp: DatagramSocket? = null
    private var recvThread: Thread? = null
    @Volatile private var running = false
    @Volatile private var peerAddr: InetSocketAddress? = null
    @Volatile private var reflexiveIp: String? = null
    @Volatile private var reflexivePort: Int = -1
    private val chunkMap = HashMap<Long, HashMap<Int, ByteArray>>()
    private val recentH264 = ArrayDeque<Int>()
    private val lock = Object()

    fun start(host: String, port: Int) {
        stop()
        serverHost = host
        serverPort = port
        running = true
        udp = DatagramSocket()
        try { udp?.receiveBufferSize = 4 * 1024 * 1024 } catch (_: Exception) {}
        recvThread = Thread { recvLoop() }.also { it.isDaemon = true; it.start() }
        Thread { stunLoop() }.also { it.isDaemon = true; it.start() }
        Thread { keepAliveLoop() }.also { it.isDaemon = true; it.start() }
        connectWs()
    }

    fun stop() {
        running = false
        try { ws?.close(1000, "bye") } catch (_: Exception) {}
        ws = null
        try { udp?.close() } catch (_: Exception) {}
        udp = null
        connected = false
        status = "idle"
        h264Active = false
        h264.reset()
        synchronized(lock) { recentH264.clear(); chunkMap.clear() }
    }

    private fun connectWs() {
        val req = Request.Builder().url("ws://$serverHost:$serverPort/ws").build()
        ws = http.newWebSocket(req, object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
                Log.i("SL", "ws open")
                sendJson(JSONObject().apply {
                    put("type", "register")
                    put("device_id", myId)
                    put("code", myCode)
                    put("caps", org.json.JSONArray().put("h264"))
                    put("endpoints", JSONObject().apply {
                        put("ip", localIp())
                        put("port", udp?.localPort ?: 0)
                        reflexiveIp?.let { put("reflexive_ip", it) }
                        if (reflexivePort > 0) put("reflexive_port", reflexivePort)
                    })
                })
                sendJson(JSONObject().put("type", "list_peers"))
            }

            override fun onMessage(webSocket: WebSocket, text: String) = handle(text)

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                status = "fail:信令服务器不可达"
            }
        })
    }

    private fun stunLoop() {
        val hdr = ByteBuffer.allocate(13)
        hdr.put(1.toByte()); hdr.putInt(0); hdr.putInt(0); hdr.putInt(0)
        repeat(10) {
            try {
                udp?.send(DatagramPacket("STUN".toByteArray(), 4, InetSocketAddress(serverHost, serverPort)))
            } catch (_: Exception) {}
            Thread.sleep(300)
            if (reflexiveIp != null) return@repeat
        }
    }

    private fun keepAliveLoop() {
        val hdr = ByteBuffer.allocate(13)
        hdr.put(1.toByte()); hdr.putInt(0); hdr.putInt(0); hdr.putInt(0)
        val bytes = hdr.array()
        while (running) {
            Thread.sleep(8000)
            val p = peerAddr ?: continue
            try { udp?.send(DatagramPacket(bytes, bytes.size, p)) } catch (_: Exception) {}
            sendJson(JSONObject().put("type", "list_peers"))
            // 周期性上报最新 endpoint（含反射地址）
            sendJson(JSONObject().apply {
                put("type", "update_endpoints")
                put("endpoints", JSONObject().apply {
                    put("ip", localIp()); put("port", udp?.localPort ?: 0)
                    reflexiveIp?.let { put("reflexive_ip", it) }
                    if (reflexivePort > 0) put("reflexive_port", reflexivePort)
                })
            })
        }
    }

    private fun sendJson(obj: JSONObject) {
        try { ws?.send(obj.toString()) } catch (_: Exception) {}
    }

    private fun handle(text: String) {
        try {
            val m = JSONObject(text)
            when (m.optString("type")) {
                "registered" -> {
                    Log.i("SL", "registered " + m.optString("device_id"))
                    myId = m.optString("device_id")
                    myCode = m.optString("code")
                }
                "peers" -> {
                    val arr = m.optJSONArray("peers") ?: return
                    val list = ArrayList<Peer>()
                    for (i in 0 until arr.length()) {
                        val o = arr.getJSONObject(i)
                        list.add(Peer(o.optString("device_id"), o.optString("code")))
                    }
                    peers = list
                }
                "peer_endpoint" -> {
                    Log.i("SL", "peer_endpoint " + m.optJSONObject("endpoint"))
                    val ep = m.optJSONObject("endpoint") ?: return
                    punch(ep)
                }
                "accepted" -> { status = "connected"; connected = true }
                "call_fail" -> status = "fail:" + m.optString("reason")
                "hungup" -> { status = "idle"; connected = false; peerAddr = null }
                "incoming" -> {
                    // 被叫：自动接受（无会员门禁）
                    sendJson(JSONObject().apply {
                        put("type", "accept")
                        put("room", m.optString("room"))
                    })
                    status = "connected"; connected = true
                }
            }
        } catch (_: Exception) {}
    }

    fun listPeers() = sendJson(JSONObject().put("type", "list_peers"))

    fun call(target: String, code: String) {
        h264Active = false
        h264.reset()
        synchronized(lock) { recentH264.clear(); chunkMap.clear() }
        status = "calling"
        sendJson(JSONObject().apply {
            put("type", "call")
            put("target", target)
            put("code", code)
        })
    }

    fun hangup() {
        sendJson(JSONObject().apply {
            put("type", "hangup")
            put("room", "")
        })
        peerAddr = null
        connected = false
        status = "idle"
        h264Active = false
        h264.reset()
        synchronized(lock) { recentH264.clear(); chunkMap.clear() }
    }

    private fun punch(ep: JSONObject) {
        val port = ep.optInt("port")
        val addrs = ArrayList<InetSocketAddress>()
        val ip = ep.optString("ip")
        if (ip.isNotEmpty() && port > 0) addrs.add(InetSocketAddress(ip, port))
        val rip = ep.optString("reflexive_ip")
        val rport = ep.optInt("reflexive_port")
        if (rip.isNotEmpty() && rport > 0) addrs.add(InetSocketAddress(rip, rport))
        if (serverHost != "10.0.2.2") addrs.add(InetSocketAddress(serverHost, port))
        if (addrs.isEmpty()) return
        Log.i("SL", "punch -> $addrs")
        peerAddr = addrs[0]
        // 打洞包必须是完整协议头 type=1, frameId=0, seq=0, total=0（13 字节）
        val hdr = ByteBuffer.allocate(13)
        hdr.put(1.toByte()); hdr.putInt(0); hdr.putInt(0); hdr.putInt(0)
        val bytes = hdr.array()
        repeat(8) {
            for (a in addrs) {
                try { udp?.send(DatagramPacket(bytes, bytes.size, a)) } catch (_: Exception) {}
            }
            Thread.sleep(30)
        }
    }

    private var frameId = 0

    private fun sendChunks(type: Int, payload: ByteArray) {
        val addr = peerAddr ?: return
        frameId = (frameId + 1) and 0x7FFFFFFF
        val fid = frameId
        val mtu = 1400 - 13
        val total = (payload.size + mtu - 1) / mtu
        for (i in 0 until total) {
            val start = i * mtu
            val end = minOf(start + mtu, payload.size)
            val chunk = payload.copyOfRange(start, end)
            val buf = ByteBuffer.allocate(13 + chunk.size)
            buf.put(type.toByte())
            buf.putInt(fid)
            buf.putInt(i)
            buf.putInt(total)
            buf.put(chunk)
            try { udp?.send(DatagramPacket(buf.array(), buf.position(), addr)) } catch (_: Exception) {}
        }
    }

    fun sendClip(text: String) {
        sendChunks(4, org.json.JSONObject().put("a", "clip_set").put("s", text).toString().toByteArray())
    }

    fun fileBegin(name: String) {
        sendChunks(4, org.json.JSONObject().put("a", "file_begin").put("name", name).toString().toByteArray())
    }

    fun fileChunk(b64: String) {
        sendChunks(4, org.json.JSONObject().put("a", "file_chunk").put("d", b64).toString().toByteArray())
    }

    fun fileEnd() {
        sendChunks(4, "{\"a\":\"file_end\"}".toByteArray())
    }

    fun termOpen() { sendChunks(4, "{\"a\":\"term_open\"}".toByteArray()) }
    fun termIn(t: String) {
        sendChunks(4, org.json.JSONObject().put("a", "term_in").put("s", t).toString().toByteArray())
    }
    fun termClose() { sendChunks(4, "{\"a\":\"term_close\"}".toByteArray()) }

    fun requestClip() {
        sendChunks(4, "{\"a\":\"clip_req\"}".toByteArray())
    }

    fun wakeOnLan(mac: String): Boolean {
        val clean = mac.replace(":", "").replace("-", "").replace(" ", "")
        if (clean.length != 12) return false
        return try {
            val bytes = ByteArray(6) { 0xFF.toByte() } +
                ByteArray(16) { i -> clean.substring((i % 6) * 2, (i % 6) * 2 + 2).toInt(16).toByte() }
            val sock = DatagramSocket()
            sock.broadcast = true
            val pkt = DatagramPacket(bytes, bytes.size, InetAddress.getByName("255.255.255.255"), 9)
            repeat(3) { sock.send(pkt) }
            sock.close()
            true
        } catch (_: Exception) { false }
    }

    fun sendInput(json: String) {
        if (peerAddr == null || watchOnly) return
        sendChunks(3, json.toByteArray())
    }

    private fun recvLoop() {
        val buf = ByteArray(4096)
        while (running) {
            try {
                val pkt = DatagramPacket(buf, buf.size)
                udp?.soTimeout = 1000
                udp?.receive(pkt)
                if (pkt.length < 13) {
                    val text = String(pkt.data, 0, pkt.length)
                    if (text.contains(":")) {
                        val ipPart = text.substringBeforeLast(":")
                        val p = text.substringAfterLast(":").trim().toIntOrNull()
                        if (ipPart.isNotEmpty() && p != null) {
                            reflexiveIp = ipPart; reflexivePort = p
                            Log.i("SL", "reflexive -> $reflexiveIp:$reflexivePort")
                        }
                    }
                    continue
                }
                val bb = ByteBuffer.wrap(pkt.data, 0, 13)
                val type = bb.get().toInt() and 0xFF
                val fid = bb.getInt()
                val idx = bb.getInt()
                val total = bb.getInt()
                val payload = pkt.data.copyOfRange(13, pkt.length)
                if (type == 1) { // punch：回包必须发往真实来源地址（NAT 只保证来源可达）
                    val src = InetSocketAddress(pkt.address, pkt.port)
                    if (peerAddr != src) {
                        Log.i("SL", "peer <- $src")
                        peerAddr = src
                    }
                    val hdr = ByteBuffer.allocate(13)
                    hdr.put(1.toByte()); hdr.putInt(0); hdr.putInt(0); hdr.putInt(0)
                    val hb = hdr.array()
                    try { udp?.send(DatagramPacket(hb, hb.size, pkt.address, pkt.port)) } catch (_: Exception) {}
                    continue
                }
                if (type == 2 && latest == null) Log.i("SL", "frame chunk from ${pkt.address}:${pkt.port}")
                if (type == 5 && !h264PktSeen) {
                    h264PktSeen = true
                    Log.i("SL", "h264 pkt first fid=$fid idx=$idx total=$total len=${payload.size}")
                }
                if (type == 4) {
                    val text = String(payload)
                    try {
                        val m = JSONObject(text)
                        if (m.optString("a") == "term_out") {
                            val add = m.optString("s")
                            termBuf = (termBuf + add).takeLast(60000)
                        }
                        if (m.optString("a") == "clip_data") {
                            lastClip = m.optString("s")
                            appCtx?.let { c ->
                                val cm = c.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                                cm.setPrimaryClip(ClipData.newPlainText("星链远程", lastClip ?: ""))
                                (c as? android.app.Application).let {
                                    android.os.Handler(android.os.Looper.getMainLooper()).post {
                                        Toast.makeText(c, "已同步远端剪贴板", Toast.LENGTH_SHORT).show()
                                    }
                                }
                            }
                        }
                    } catch (_: Exception) {}
                    continue
                }
                if (type != 2 && type != 5) continue
                val key = type.toLong() * 1_000_000_000L + fid
                synchronized(lock) {
                    val slots = chunkMap.getOrPut(key) { HashMap() }
                    slots[idx] = payload
                    if (slots.size == total) {
                        val merged = ByteArray(slots.values.sumOf { it.size })
                        var off = 0
                        for (i in 0 until total) {
                            val c = slots[i] ?: continue
                            System.arraycopy(c, 0, merged, off, c.size)
                            off += c.size
                        }
                        chunkMap.remove(key)
                        if (type == 5) {
                            if (!recentH264.contains(fid)) {
                                recentH264.addLast(fid)
                                while (recentH264.size > 32) recentH264.removeFirst()
                                recvAuCount++
                                if (!h264Seen) { h264Seen = true; Log.i("SL", "h264 chunks in, first size=${merged.size}") }
                                h264.feed(merged)
                            }
                        } else {
                            val bmp = BitmapFactory.decodeByteArray(merged, 0, merged.size)
                            if (bmp != null) { if (latest == null) Log.i("SL", "first frame ${bmp.width}x${bmp.height}"); latest = bmp; frameCount++ }
                        }
                    }
                }
            } catch (_: Exception) {
                continue
            }
        }
    }

    private fun localIp(): String {
        try {
            val ifs = NetworkInterface.getNetworkInterfaces()
            while (ifs.hasMoreElements()) {
                val nif = ifs.nextElement()
                if (!nif.isUp || nif.isLoopback) continue
                val addrs = nif.inetAddresses
                while (addrs.hasMoreElements()) {
                    val a = addrs.nextElement()
                    if (a is InetAddress && !a.isLoopbackAddress && a.address.size == 4) return a.hostAddress ?: ""
                }
            }
        } catch (_: Exception) {}
        return "127.0.0.1"
    }
}

private fun todo(ctx: android.content.Context, name: String) {
    Toast.makeText(ctx, "$name：当前版本暂未实现", Toast.LENGTH_SHORT).show()
}

// ---------- 主题（取自参考截图） ----------
private val Bg = Color(0xFFF2F3F5)
private val Panel = Color(0xFFFFFFFF)
private val Line = Color(0xFFECEEF1)
private val Blue = Color(0xFF3D7EFF)
private val BlueSoft = Color(0xFFA9C7FF)
private val TextMain = Color(0xFF15171A)
private val TextSub = Color(0xFF6B7280)
private val ChipBg = Color(0xFFE9EBEF)
private val Green = Color(0xFF34C759)

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val sp = getSharedPreferences("starlink", Context.MODE_PRIVATE)
        Net.serverHost = sp.getString("host", "10.0.2.2") ?: "10.0.2.2"
        Net.serverPort = sp.getInt("port", 8765)
        Net.myId = sp.getString("my_id", null) ?: ("SL-" + (100000..999999).random())
        Net.myCode = sp.getString("my_code", null) ?: ("%06d".format((0..999999).random()))
        sp.edit().putString("my_id", Net.myId).putString("my_code", Net.myCode).apply()
        Net.appCtx = applicationContext
        Net.start(Net.serverHost, Net.serverPort)
        setContent { App() }
    }
}

@Composable
fun App() {
    var tab by remember { mutableIntStateOf(0) }
    var detail by remember { mutableStateOf<String?>(null) }
    var showSettings by remember { mutableStateOf(false) }
    var tick by remember { mutableIntStateOf(0) }
    LaunchedEffect(Unit) { while (true) { delay(300); tick++ } }
    val state = tick.let { Net.status }

    MaterialTheme {
        Surface(color = Bg, modifier = Modifier.fillMaxSize()) {
            Box {
                when {
                    showSettings -> SettingsScreen(onBack = { showSettings = false })
                    detail != null -> DeviceDetailScreen(detail!!, onBack = { detail = null })
                    else -> Scaffold(
                        containerColor = Bg,
                        bottomBar = { BottomNav(tab) { tab = it } }
                    ) { inner ->
                        Box(Modifier.padding(inner)) {
                            when (tab) {
                                0 -> DeviceListScreen(state) { id -> detail = id }
                                1 -> AssistScreen(state)
                                else -> MineScreen(onSettings = { showSettings = true })
                            }
                        }
                    }
                }
                if (Net.connected || Net.status == "calling") RemoteScreen()
            }
        }
    }
}

// ---------- 底部导航（我的设备 / 远程协助 / 我的） ----------
@Composable
private fun BottomNav(tab: Int, onSelect: (Int) -> Unit) {
    NavigationBar(containerColor = Panel, tonalElevation = 0.dp) {
        NavItem(tab == 0, Icons.Outlined.Devices, "我的设备") { onSelect(0) }
        NavItem(tab == 1, Icons.Outlined.GridView, "远程协助") { onSelect(1) }
        NavItem(tab == 2, Icons.Outlined.Person, "我的") { onSelect(2) }
    }
}

@Composable
private fun RowScope.NavItem(
    selected: Boolean, icon: ImageVector, label: String, onClick: () -> Unit
) {
    NavigationBarItem(
        selected = selected, onClick = onClick,
        icon = { Icon(icon, contentDescription = label) },
        label = { Text(label, fontSize = 12.sp) },
        colors = NavigationBarItemDefaults.colors(
            selectedIconColor = Blue, selectedTextColor = Blue,
            indicatorColor = Color.Transparent, unselectedIconColor = TextSub,
            unselectedTextColor = TextSub
        )
    )
}

// ---------- 我的设备 ----------
@Composable
private fun DeviceListScreen(state: String, onOpen: (String) -> Unit) {
    val online = Net.peers
    val ctx = LocalContext.current
    var onlineOpen by remember { mutableStateOf(true) }
    var offlineOpen by remember { mutableStateOf(true) }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Spacer(Modifier.height(18.dp))
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text("可控设备", fontSize = 30.sp, fontWeight = FontWeight.Bold, color = TextMain)
            Spacer(Modifier.weight(1f))
            Surface(color = ChipBg, shape = RoundedCornerShape(50),
                modifier = Modifier.clickable { todo(ctx, "全部设备列表") }) {
                Row(Modifier.padding(horizontal = 14.dp, vertical = 9.dp), verticalAlignment = Alignment.CenterVertically) {
                    Icon(Icons.Outlined.Devices, contentDescription = null, tint = TextMain, modifier = Modifier.size(18.dp))
                    Spacer(Modifier.width(6.dp))
                    Text("全部设备", fontSize = 13.sp, color = TextMain)
                }
            }
        }
        Spacer(Modifier.height(22.dp))
        SectionRow("在线设备 ${online.size}", onlineOpen) { onlineOpen = !onlineOpen }
        if (onlineOpen) {
            if (online.isEmpty()) {
                EmptyOnlineCard()
            } else {
                online.forEach { p ->
                    DeviceCard(p.id, true, Net.latest) { onOpen(p.id) }
                    Spacer(Modifier.height(12.dp))
                }
            }
        }
        Spacer(Modifier.height(18.dp))
        SectionRow("离线设备 1", offlineOpen) { offlineOpen = !offlineOpen }
        if (offlineOpen) {
            DeviceCard("MY-PC", false, null) { onOpen("MY-PC") }
        }
        Spacer(Modifier.height(28.dp))
    }
}

@Composable
private fun SectionRow(title: String, expanded: Boolean, onToggle: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable { onToggle() }.padding(horizontal = 20.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(title, fontSize = 15.sp, color = TextSub)
        Spacer(Modifier.width(4.dp))
        Icon(
            if (expanded) Icons.Outlined.KeyboardArrowUp else Icons.Outlined.KeyboardArrowDown,
            contentDescription = null, tint = TextSub, modifier = Modifier.size(18.dp)
        )
    }
}

@Composable
private fun EmptyOnlineCard() {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 20.dp).height(96.dp)
            .clip(RoundedCornerShape(16.dp)).background(Panel),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(
            "暂无在线设备，先在被控电脑上启动星联远程",
            fontSize = 12.sp, color = TextSub,
            modifier = Modifier.padding(horizontal = 18.dp)
        )
    }
}

@Composable
private fun DeviceCard(id: String, online: Boolean, frame: Bitmap?, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 20.dp).height(100.dp)
            .clip(RoundedCornerShape(16.dp)).background(Panel).clickable { onClick() },
        verticalAlignment = Alignment.CenterVertically
    ) {
        Box(
            Modifier.width(150.dp).fillMaxHeight().background(
                if (online) Brush.linearGradient(listOf(Color(0xFF0A1A31), Color(0xFF16365F)))
                else Brush.linearGradient(listOf(Color(0xFFE8E1F3), Color(0xFFCBBFE2)))
            )
        ) {
            if (frame != null && online) {
                Image(
                    bitmap = frame.asImageBitmap(), contentDescription = null,
                    contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize()
                )
            }
            Row(
                Modifier.align(Alignment.TopStart).padding(8.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Box(
                    Modifier.size(7.dp).clip(CircleShape)
                        .background(if (online) Green else Color(0xFFB9BFC7))
                )
                Spacer(Modifier.width(5.dp))
                Text(
                    if (online) "在线" else "离线", fontSize = 11.sp,
                    color = if (online) Color.White else Color(0xFF6B7280)
                )
            }
            if (frame == null) {
                Text(
                    id.take(6),
                    color = if (online) Color(0xFFDCE6F5) else Color(0xFF5B4F6B),
                    fontSize = 18.sp, fontWeight = FontWeight.Bold,
                    modifier = Modifier.align(Alignment.Center)
                )
            }
        }
        Column(Modifier.weight(1f).padding(horizontal = 16.dp)) {
            Text(
                id, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, color = TextMain,
                maxLines = 1, overflow = TextOverflow.Ellipsis
            )
            Spacer(Modifier.height(6.dp))
            Icon(
                Icons.Outlined.Devices, contentDescription = null,
                tint = if (online) Blue else Color(0xFF9AA1AB), modifier = Modifier.size(18.dp)
            )
        }
        Icon(
            Icons.Outlined.ChevronRight, contentDescription = null,
            tint = Color(0xFFC7CCD3), modifier = Modifier.padding(end = 12.dp).size(20.dp)
        )
    }
}

// ---------- 设备详情 ----------
@Composable
private fun DeviceDetailScreen(deviceId: String, onBack: () -> Unit) {
    val peer = Net.peers.firstOrNull { it.id == deviceId }
    val online = peer != null
    var showTerm by remember { mutableStateOf(false) }
    Column(Modifier.fillMaxSize().statusBarsPadding().verticalScroll(rememberScrollState())) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Icon(
                Icons.Outlined.ArrowBack, contentDescription = "返回", tint = TextMain,
                modifier = Modifier.size(24.dp).clickable { onBack() }
            )
            Spacer(Modifier.width(10.dp))
            Surface(color = Color(0xFF1A1C1F), shape = RoundedCornerShape(50)) {
                Row(Modifier.padding(horizontal = 10.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.size(7.dp).clip(CircleShape).background(if (online) Green else Color(0xFF9AA1AB)))
                    Spacer(Modifier.width(5.dp))
                    Text(if (online) "在线" else "离线", fontSize = 12.sp, color = Color.White)
                }
            }
            Spacer(Modifier.width(10.dp))
            Text(
                deviceId, fontSize = 20.sp, fontWeight = FontWeight.Bold, color = TextMain,
                maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f)
            )
            Icon(Icons.Outlined.MoreVert, contentDescription = "更多", tint = TextMain, modifier = Modifier.size(22.dp))
        }
        Spacer(Modifier.height(6.dp))
        Box(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp).height(210.dp)
                .clip(RoundedCornerShape(16.dp))
                .background(Brush.linearGradient(listOf(Color(0xFF0A1A31), Color(0xFF16365F))))
                .clickable(enabled = online) { if (peer != null) Net.call(peer.id, peer.code) }
        ) {
            val frame = Net.latest
            if (frame != null) {
                Image(frame.asImageBitmap(), contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
            } else {
                Text(
                    deviceId.take(8), color = Color(0xFFDCE6F5), fontSize = 26.sp, fontWeight = FontWeight.Bold,
                    modifier = Modifier.align(Alignment.Center)
                )
            }
            Row(
                Modifier.align(Alignment.BottomCenter).padding(bottom = 18.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(if (online) "进入桌面" else "设备离线", color = Color.White, fontSize = 16.sp, fontWeight = FontWeight.Medium)
                Spacer(Modifier.width(2.dp))
                Icon(Icons.Outlined.ChevronRight, contentDescription = null, tint = Color.White, modifier = Modifier.size(18.dp))
            }
        }
        Spacer(Modifier.height(14.dp))
        val ctx = LocalContext.current
        val scope = androidx.compose.runtime.rememberCoroutineScope()
        val picker = androidx.activity.compose.rememberLauncherForActivityResult(
            androidx.activity.result.contract.ActivityResultContracts.GetContent()
        ) { uri ->
            if (uri == null) return@rememberLauncherForActivityResult
            scope.launch {
                try {
                    val cr = ctx.contentResolver
                    val name = cr.query(uri, null, null, null, null)?.use { c ->
                        val i = c.getColumnIndex(android.provider.OpenableColumns.DISPLAY_NAME)
                        if (i >= 0 && c.moveToFirst()) c.getString(i) else null
                    } ?: "recv.bin"
                    val bytes = cr.openInputStream(uri)?.use { it.readBytes() } ?: return@launch
                    Net.fileBegin(name)
                    var off = 0
                    val chunk = 48 * 1024
                    while (off < bytes.size) {
                        val part = bytes.copyOfRange(off, minOf(off + chunk, bytes.size))
                        Net.fileChunk(android.util.Base64.encodeToString(part, android.util.Base64.NO_WRAP))
                        off += chunk
                        kotlinx.coroutines.delay(30)
                    }
                    Net.fileEnd()
                    Toast.makeText(ctx, "已发送：$name (${bytes.size / 1024} KB)", Toast.LENGTH_SHORT).show()
                } catch (e: Exception) {
                    Toast.makeText(ctx, "发送失败：${e.message}", Toast.LENGTH_SHORT).show()
                }
            }
        }
        Row(Modifier.fillMaxWidth().padding(horizontal = 20.dp)) {
            DetailAction(Icons.Outlined.FileCopy, "文件传输") { picker.launch("*/*") }
            DetailAction(Icons.Outlined.Visibility, "观看模式") { todo(ctx, "观看模式") }
            DetailAction(Icons.Outlined.Terminal, "终端") { showTerm = true }
            DetailAction(Icons.Outlined.Apps, "更多") { todo(ctx, "更多功能") }
        }
        Spacer(Modifier.height(26.dp))
        Text("快速启动", fontSize = 17.sp, fontWeight = FontWeight.Bold, color = TextMain,
            modifier = Modifier.padding(horizontal = 20.dp))
        Spacer(Modifier.height(12.dp))
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp).height(180.dp)
                .clip(RoundedCornerShape(14.dp)).background(Panel).clickable { todo(ctx, "添加应用") },
            horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically
        ) {
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Box(Modifier.size(46.dp).clip(CircleShape).background(ChipBg), contentAlignment = Alignment.Center) {
                    Icon(Icons.Outlined.Add, contentDescription = null, tint = Color(0xFF8A9099), modifier = Modifier.size(22.dp))
                }
                Spacer(Modifier.height(10.dp))
                Text("添加应用", fontSize = 13.sp, color = TextSub)
            }
        }
        Spacer(Modifier.height(28.dp))
    }
    if (showTerm) {
        TerminalScreen(onClose = { showTerm = false })
    }
}

@Composable
private fun TerminalScreen(onClose: () -> Unit) {
    var tick by remember { mutableIntStateOf(0) }
    var input by remember { mutableStateOf("") }
    LaunchedEffect(Unit) {
        Net.termOpen()
        while (true) { delay(400); tick++ }
    }
    BackHandler { Net.termClose(); onClose() }
    Surface(color = Color(0xFF0E1218), modifier = Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize()) {
            Row(Modifier.fillMaxWidth().height(48.dp).background(Color(0xFF1C2028)).padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Text("终端 · 被控端", color = Color(0xFFD5D9E0), fontSize = 13.sp)
                Spacer(Modifier.weight(1f))
                Text("关闭", color = Color(0xFF9FB2CC), fontSize = 13.sp,
                    modifier = Modifier.clickable { Net.termClose(); onClose() })
            }
            val out = tick.let { Net.termBuf }
            androidx.compose.foundation.text.BasicText(
                text = out,
                style = androidx.compose.ui.text.TextStyle(
                    color = Color(0xFFC6F6D5), fontSize = 12.sp,
                    fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace
                ),
                modifier = Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState()).padding(12.dp)
            )
            OutlinedTextField(
                value = input, onValueChange = { input = it },
                placeholder = { Text("输入命令后回车", color = Color(0xFF66707E)) },
                singleLine = true, shape = RoundedCornerShape(0.dp),
                keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(
                    imeAction = androidx.compose.ui.text.input.ImeAction.Done
                ),
                keyboardActions = androidx.compose.foundation.text.KeyboardActions(onDone = {
                    Net.termIn(input + System.lineSeparator()); input = ""
                }),
                modifier = Modifier.fillMaxWidth().background(Color(0xFF141A22))
            )
        }
    }
}

@Composable
private fun RowScope.DetailAction(icon: ImageVector, label: String, tag: String? = null, onClick: () -> Unit = {}) {
    Column(
        Modifier.weight(1f).clickable { onClick() },
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        Box {
            Icon(icon, contentDescription = label, tint = TextMain, modifier = Modifier.size(24.dp))
            if (tag != null) {
                Surface(
                    color = Color(0xFFF3E3C3), shape = RoundedCornerShape(4.dp),
                    modifier = Modifier.align(Alignment.TopEnd).padding(start = 18.dp)
                ) {
                    Text(tag, fontSize = 9.sp, color = Color(0xFF8A6A20), modifier = Modifier.padding(horizontal = 3.dp, vertical = 1.dp))
                }
            }
        }
        Spacer(Modifier.height(8.dp))
        Text(label, fontSize = 12.sp, color = TextSub)
    }
}

// ---------- 远程协助 ----------
@Composable
private fun AssistScreen(state: String) {
    var target by remember { mutableStateOf("") }
    val ctx = LocalContext.current
    val ready = target.isNotEmpty()

    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState())) {
        Text("远程协助", fontSize = 30.sp, fontWeight = FontWeight.Bold, color = TextMain,
            modifier = Modifier.padding(horizontal = 20.dp, vertical = 18.dp))
        Card(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            colors = CardDefaults.cardColors(containerColor = Panel),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
            shape = RoundedCornerShape(18.dp)
        ) {
            Column(Modifier.padding(20.dp)) {
                Text("远控伙伴设备", fontSize = 18.sp, fontWeight = FontWeight.Bold, color = TextMain)
                Spacer(Modifier.height(10.dp))
                Text(
                    "通过其他设备的【设备ID】及【设备验证码】启动远程控制",
                    fontSize = 13.sp, color = TextSub, lineHeight = 20.sp
                )
                Spacer(Modifier.height(18.dp))
                Text("伙伴的设备ID", fontSize = 14.sp, color = TextMain)
                Spacer(Modifier.height(8.dp))
                OutlinedTextField(
                    value = target, onValueChange = { target = it },
                    placeholder = { Text("请输入设备ID", color = Color(0xFFA0A6AE)) },
                    singleLine = true,
                    shape = RoundedCornerShape(12.dp),
                    colors = TextFieldDefaults.colors(
                        focusedContainerColor = Color(0xFFF5F6F8),
                        unfocusedContainerColor = Color(0xFFF5F6F8),
                        focusedIndicatorColor = Color.Transparent,
                        unfocusedIndicatorColor = Color.Transparent
                    ),
                    modifier = Modifier.fillMaxWidth()
                )
                Spacer(Modifier.height(16.dp))
                Surface(
                    color = if (ready) Blue else BlueSoft,
                    shape = RoundedCornerShape(14.dp),
                    modifier = Modifier.fillMaxWidth().clickable(enabled = ready) {
                        val p = Net.peers.firstOrNull { it.id.equals(target.trim(), true) }
                        Net.call(target.trim().uppercase(), p?.code ?: Net.myCode)
                    }
                ) {
                    Text(
                        "开始远控", color = Color.White, fontSize = 16.sp, fontWeight = FontWeight.Medium,
                        textAlign = TextAlign.Center, modifier = Modifier.padding(vertical = 14.dp)
                    )
                }
                Spacer(Modifier.height(18.dp))
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
                    Text("最近连接", fontSize = 14.sp, color = Blue,
                        modifier = Modifier.clickable { todo(ctx, "最近连接") })
                    Text("   |   ", fontSize = 14.sp, color = Color(0xFFC7CCD3))
                    Text("收藏设备", fontSize = 14.sp, color = Blue,
                        modifier = Modifier.clickable { todo(ctx, "收藏设备") })
                }
            }
        }
        Spacer(Modifier.height(16.dp))
        Card(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            colors = CardDefaults.cardColors(containerColor = Panel),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
            shape = RoundedCornerShape(18.dp)
        ) {
            Column(Modifier.padding(20.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("本设备", fontSize = 18.sp, fontWeight = FontWeight.Bold, color = TextMain)
                    Spacer(Modifier.weight(1f))
                    Text("允许他人远程协助", fontSize = 12.sp, color = TextSub)
                    Spacer(Modifier.width(8.dp))
                    Switch(checked = true, onCheckedChange = { todo(ctx, "允许他人远程协助") }, colors = SwitchDefaults.colors(
                        checkedThumbColor = Color.White, checkedTrackColor = Blue))
                }
                Spacer(Modifier.height(14.dp))
                Text("本设备ID", fontSize = 12.sp, color = TextSub)
                Text(Net.myId, fontSize = 28.sp, fontWeight = FontWeight.Bold, color = TextMain)
                Spacer(Modifier.height(6.dp))
                Text("验证方式：仅使用临时验证码", fontSize = 12.sp, color = TextSub)
                Text(Net.myCode, fontSize = 15.sp, color = TextSub)
                Spacer(Modifier.height(12.dp))
                Surface(
                    color = Panel, shape = RoundedCornerShape(10.dp), border = BorderStroke(1.dp, Color(0xFFD8DCE2)),
                    modifier = Modifier.fillMaxWidth().clickable {
                        val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                        cm.setPrimaryClip(ClipData.newPlainText("星联远程", "设备ID：${Net.myId}  验证码：${Net.myCode}"))
                    }
                ) {
                    Row(Modifier.padding(vertical = 11.dp), horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Outlined.ContentCopy, contentDescription = null, tint = TextMain, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("复制并分享", fontSize = 13.sp, color = TextMain)
                    }
                }
                Spacer(Modifier.height(10.dp))
                val hint = when {
                    Net.status.startsWith("fail:") -> "连接失败：" + Net.status.removePrefix("fail:")
                    Net.status == "calling" -> "正在呼叫 $target …"
                    else -> "在线设备：" + (if (Net.peers.isEmpty()) "暂无其他在线设备" else Net.peers.joinToString(", ") { it.id })
                }
                Text(hint, fontSize = 12.sp, color = if (Net.status.startsWith("fail:")) Color(0xFFD34A4A) else TextSub)
            }
        }
        Spacer(Modifier.height(28.dp))
    }
}

// ---------- 我的（无会员项） ----------
@Composable
private fun MineScreen(onSettings: () -> Unit) {
    Column(Modifier.fillMaxSize()) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 26.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Box(Modifier.size(56.dp).clip(CircleShape).background(Blue), contentAlignment = Alignment.Center) {
                Icon(Icons.Outlined.Person, contentDescription = null, tint = Color.White, modifier = Modifier.size(30.dp))
            }
            Spacer(Modifier.width(14.dp))
            Column {
                Text(Net.myId, fontSize = 24.sp, fontWeight = FontWeight.Bold, color = TextMain)
                Spacer(Modifier.height(4.dp))
                Text("我的账号 >", fontSize = 13.sp, color = TextSub)
            }
        }
        Card(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            colors = CardDefaults.cardColors(containerColor = Panel),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp),
            shape = RoundedCornerShape(16.dp)
        ) {
            Column {
                val ctx = LocalContext.current
                MineRow(Icons.Outlined.FileDownload, "已接收文件") { todo(ctx, "已接收文件") }
                HorizontalDivider(color = Line, thickness = 1.dp)
                MineRow(Icons.Outlined.Notifications, "消息中心", badge = "1") { todo(ctx, "消息中心") }
                HorizontalDivider(color = Line, thickness = 1.dp)
                MineRow(Icons.Outlined.HelpOutline, "帮助与反馈") { todo(ctx, "帮助与反馈") }
                HorizontalDivider(color = Line, thickness = 1.dp)
                MineRow(Icons.Outlined.Settings, "设置", onClick = onSettings)
            }
        }
        Spacer(Modifier.height(26.dp))
    }
}

@Composable
private fun MineRow(icon: ImageVector, label: String, badge: String? = null, onClick: () -> Unit = {}) {
    Row(
        Modifier.fillMaxWidth().clickable { onClick() }.padding(horizontal = 18.dp, vertical = 16.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Icon(icon, contentDescription = null, tint = TextMain, modifier = Modifier.size(22.dp))
        Spacer(Modifier.width(14.dp))
        Text(label, fontSize = 16.sp, color = TextMain, modifier = Modifier.weight(1f))
        if (badge != null) {
            Box(Modifier.size(20.dp).clip(CircleShape).background(Color(0xFFE8452F)), contentAlignment = Alignment.Center) {
                Text(badge, fontSize = 11.sp, color = Color.White)
            }
            Spacer(Modifier.width(8.dp))
        }
        Icon(Icons.Outlined.ChevronRight, contentDescription = null, tint = Color(0xFFC7CCD3), modifier = Modifier.size(20.dp))
    }
}

// ---------- 设置 ----------
@Composable
private fun SettingsScreen(onBack: () -> Unit) {
    var showServer by remember { mutableStateOf(false) }
    val ctx = LocalContext.current
    val sp = remember { ctx.getSharedPreferences("starlink", Context.MODE_PRIVATE) }
    var wakeOnLan by remember { mutableStateOf(sp.getBoolean("wol", false)) }
    var shareScreen by remember { mutableStateOf(sp.getBoolean("share", false)) }

    Column(Modifier.fillMaxSize().statusBarsPadding().verticalScroll(rememberScrollState())) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 14.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Icon(Icons.Outlined.ArrowBack, contentDescription = "返回", tint = TextMain,
                modifier = Modifier.size(24.dp).clickable { onBack() })
            Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                Text("设置", fontSize = 18.sp, fontWeight = FontWeight.Bold, color = TextMain)
            }
            Spacer(Modifier.width(24.dp))
        }
        Spacer(Modifier.height(6.dp))
        Card(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            colors = CardDefaults.cardColors(containerColor = Panel),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp), shape = RoundedCornerShape(16.dp)
        ) {
            Row(Modifier.padding(horizontal = 18.dp, vertical = 18.dp), verticalAlignment = Alignment.CenterVertically) {
                Text("远程开机支持 Wake On LAN", fontSize = 16.sp, color = TextMain, modifier = Modifier.weight(1f))
                Switch(checked = wakeOnLan, onCheckedChange = {
                    wakeOnLan = it; sp.edit().putBoolean("wol", it).apply(); todo(ctx, "远程开机 Wake On LAN")
                }, colors = SwitchDefaults.colors(
                    checkedThumbColor = Color.White, checkedTrackColor = Blue))
            }
        }
        Text(
            "开启后，此设备可辅助唤醒同一局域网内处于关机状态的 Windows 设备。为确保星联远程能在后台持续运行以支持远程开机，请将此设备始终保持连接电源。",
            fontSize = 12.sp, color = TextSub, lineHeight = 19.sp,
            modifier = Modifier.padding(horizontal = 22.dp, vertical = 10.dp)
        )
        Spacer(Modifier.height(6.dp))
        Card(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            colors = CardDefaults.cardColors(containerColor = Panel),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp), shape = RoundedCornerShape(16.dp)
        ) {
            Column {
                Row(Modifier.padding(horizontal = 18.dp, vertical = 18.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text("允许本机共享屏幕", fontSize = 16.sp, color = TextMain, modifier = Modifier.weight(1f))
                    Switch(checked = shareScreen, onCheckedChange = {
                        shareScreen = it; sp.edit().putBoolean("share", it).apply(); todo(ctx, "允许本机共享屏幕")
                    }, colors = SwitchDefaults.colors(
                        checkedThumbColor = Color.White, checkedTrackColor = Blue))
                }
                HorizontalDivider(color = Line, thickness = 1.dp)
                Row(Modifier.fillMaxWidth().clickable { todo(ctx, "个人信息收集清单") }.padding(horizontal = 18.dp, vertical = 18.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text("个人信息收集清单", fontSize = 16.sp, color = TextMain, modifier = Modifier.weight(1f))
                    Icon(Icons.Outlined.ChevronRight, contentDescription = null, tint = Color(0xFFC7CCD3), modifier = Modifier.size(20.dp))
                }
                HorizontalDivider(color = Line, thickness = 1.dp)
                Row(Modifier.fillMaxWidth().clickable { todo(ctx, "关于") }.padding(horizontal = 18.dp, vertical = 18.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text("关于", fontSize = 16.sp, color = TextMain, modifier = Modifier.weight(1f))
                    Icon(Icons.Outlined.ChevronRight, contentDescription = null, tint = Color(0xFFC7CCD3), modifier = Modifier.size(20.dp))
                }
            }
        }
        Spacer(Modifier.height(16.dp))
        // 局域网唤醒（真实实现：魔法包）
        var mac by remember { mutableStateOf(sp.getString("wol_mac", "") ?: "") }
        Card(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            colors = CardDefaults.cardColors(containerColor = Panel),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp), shape = RoundedCornerShape(16.dp)
        ) {
            Column(Modifier.padding(18.dp)) {
                Text("局域网唤醒（Wake On LAN）", fontSize = 16.sp, color = TextMain)
                Spacer(Modifier.height(10.dp))
                OutlinedTextField(
                    value = mac, onValueChange = { mac = it; sp.edit().putString("wol_mac", it).apply() },
                    placeholder = { Text("目标电脑 MAC，如 AA:BB:CC:DD:EE:FF") },
                    singleLine = true, shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.fillMaxWidth()
                )
                Spacer(Modifier.height(10.dp))
                Surface(
                    color = if (mac.isNotEmpty()) Blue else BlueSoft,
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.fillMaxWidth().clickable(enabled = mac.isNotEmpty()) {
                        if (Net.wakeOnLan(mac)) Toast.makeText(ctx, "已发送唤醒包", Toast.LENGTH_SHORT).show()
                        else Toast.makeText(ctx, "MAC 格式不正确", Toast.LENGTH_SHORT).show()
                    }
                ) {
                    Text("唤醒", color = Color.White, fontSize = 15.sp, textAlign = TextAlign.Center,
                        modifier = Modifier.padding(vertical = 12.dp))
                }
            }
        }
        Spacer(Modifier.height(16.dp))
        Card(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            colors = CardDefaults.cardColors(containerColor = Panel),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp), shape = RoundedCornerShape(16.dp)
        ) {
            Row(Modifier.padding(horizontal = 18.dp, vertical = 18.dp), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("信令服务器", fontSize = 16.sp, color = TextMain)
                    Text("${Net.serverHost}:${Net.serverPort}", fontSize = 12.sp, color = TextSub)
                }
                TextButton(onClick = { showServer = true }) { Text("修改", color = Blue) }
            }
        }
        Spacer(Modifier.height(28.dp))
        Surface(
            color = Panel, shape = RoundedCornerShape(16.dp),
            modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp).clickable {
                val newId = "SL-" + (100000..999999).random()
                val newCode = "%06d".format((0..999999).random())
                ctx.getSharedPreferences("starlink", Context.MODE_PRIVATE).edit()
                    .putString("my_id", newId).putString("my_code", newCode).apply()
                Net.myId = newId; Net.myCode = newCode
                Net.start(Net.serverHost, Net.serverPort)
                Toast.makeText(ctx, "已退出并重置设备身份", Toast.LENGTH_SHORT).show()
            }
        ) {
            Text(
                "退出登录", color = Color(0xFFE8452F), fontSize = 16.sp, textAlign = TextAlign.Center,
                modifier = Modifier.padding(vertical = 16.dp)
            )
        }
        Spacer(Modifier.height(28.dp))
    }
    if (showServer) {
        var host by remember { mutableStateOf(Net.serverHost) }
        var port by remember { mutableStateOf(Net.serverPort.toString()) }
        AlertDialog(
            onDismissRequest = { showServer = false },
            title = { Text("信令服务器") },
            text = {
                Column {
                    OutlinedTextField(value = host, onValueChange = { host = it }, label = { Text("主机地址") }, singleLine = true)
                    Spacer(Modifier.height(8.dp))
                    OutlinedTextField(value = port, onValueChange = { port = it }, label = { Text("端口") }, singleLine = true)
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    val p = port.toIntOrNull() ?: 8765
                    Net.serverHost = host; Net.serverPort = p
                    ctx.getSharedPreferences("starlink", Context.MODE_PRIVATE).edit()
                        .putString("host", host).putInt("port", p).apply()
                    Net.start(host, p)
                    showServer = false
                }) { Text("保存并重连") }
            },
            dismissButton = { TextButton(onClick = { showServer = false }) { Text("取消") } }
        )
    }
}

// ---------- 远程桌面 ----------
@Composable
private fun RemoteScreen() {
    BackHandler { Net.hangup() }
    Surface(color = Color(0xFF101318), modifier = Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize()) {
            Row(
                Modifier.fillMaxWidth().height(52.dp).background(Color(0xFF1C2028)).padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text("远程桌面", color = Color(0xFFD5D9E0), fontSize = 13.sp)
                Spacer(Modifier.width(8.dp))
                var fps by remember { mutableIntStateOf(0) }
                var recv by remember { mutableIntStateOf(0) }
                var lastCount by remember { mutableLongStateOf(Net.frameCount) }
                var lastRecv by remember { mutableLongStateOf(Net.recvAuCount) }
                LaunchedEffect(Unit) {
                    while (true) {
                        delay(1000)
                        fps = (Net.frameCount - lastCount).toInt().coerceAtLeast(0)
                        lastCount = Net.frameCount
                        recv = (Net.recvAuCount - lastRecv).toInt().coerceAtLeast(0)
                        lastRecv = Net.recvAuCount
                    }
                }
                Surface(color = Color(0x2234C759), shape = RoundedCornerShape(10.dp)) {
                    Text("解$fps · 收$recv/s", color = Color(0xFF9FE3B0), fontSize = 11.sp,
                        modifier = Modifier.padding(horizontal = 7.dp, vertical = 2.dp))
                }
                Spacer(Modifier.weight(1f))
                val ctxR = LocalContext.current
                var watch by remember { mutableStateOf(Net.watchOnly) }
                Surface(color = if (watch) Blue else Color(0xFF2A303A), shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.clickable {
                        watch = !watch; Net.watchOnly = watch
                        Toast.makeText(ctxR, if (watch) "已进入观看模式（不发送键鼠）" else "已退出观看模式", Toast.LENGTH_SHORT).show()
                    }) {
                    Row(Modifier.padding(horizontal = 10.dp, vertical = 7.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text(if (watch) "观看中" else "观看", color = Color.White, fontSize = 12.sp)
                    }
                }
                Spacer(Modifier.width(8.dp))
                Surface(color = Color(0xFF2A303A), shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.clickable { Net.requestClip() }) {
                    Row(Modifier.padding(horizontal = 10.dp, vertical = 7.dp)) {
                        Text("读剪贴板", color = Color(0xFFD5D9E0), fontSize = 12.sp)
                    }
                }
                Spacer(Modifier.width(8.dp))
                Surface(color = Color(0xFF2A303A), shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.clickable {
                        val cm = ctxR.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                        val t = cm.primaryClip?.getItemAt(0)?.text?.toString() ?: ""
                        if (t.isEmpty()) Toast.makeText(ctxR, "本机剪贴板为空", Toast.LENGTH_SHORT).show()
                        else { Net.sendClip(t); Toast.makeText(ctxR, "已发送剪贴板到远端", Toast.LENGTH_SHORT).show() }
                    }) {
                    Row(Modifier.padding(horizontal = 10.dp, vertical = 7.dp)) {
                        Text("发剪贴板", color = Color(0xFFD5D9E0), fontSize = 12.sp)
                    }
                }
                Spacer(Modifier.width(8.dp))
                Surface(color = Color(0xFF2A303A), shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.clickable { Net.hangup() }) {
                    Row(Modifier.padding(horizontal = 12.dp, vertical = 7.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Outlined.PowerSettingsNew, contentDescription = null, tint = Color(0xFFD5D9E0), modifier = Modifier.size(14.dp))
                        Spacer(Modifier.width(4.dp))
                        Text("断开", color = Color(0xFFD5D9E0), fontSize = 12.sp)
                    }
                }
            }
            Box(Modifier.fillMaxSize()) {
                // H.264 硬解输出（MediaCodec -> TextureView）
                AndroidView(
                    factory = { c ->
                        TextureView(c).apply {
                            surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                                override fun onSurfaceTextureAvailable(st: SurfaceTexture, w: Int, h: Int) {
                                    Net.attachH264(android.view.Surface(st))
                                }
                                override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, w: Int, h: Int) {}
                                override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                                    Net.detachH264()
                                    return true
                                }
                                override fun onSurfaceTextureUpdated(st: SurfaceTexture) {}
                            }
                        }
                    },
                    update = { it.alpha = if (Net.h264Active) 1f else 0f },
                    modifier = Modifier.fillMaxSize()
                )
                val bmp = Net.latest
                val streaming = Net.h264Active || bmp != null
                if (!streaming) {
                    Column(Modifier.align(Alignment.Center), horizontalAlignment = Alignment.CenterHorizontally) {
                        Icon(Icons.Outlined.Info, contentDescription = null, tint = Color(0xFF767C85), modifier = Modifier.size(28.dp))
                        Spacer(Modifier.height(8.dp))
                        Text("正在建立 P2P 直连…", color = Color(0xFF767C85), fontSize = 13.sp)
                    }
                } else {
                    val bw = if (Net.h264Active) Net.streamW.toFloat() else (bmp?.width ?: 1920).toFloat()
                    val bh = if (Net.h264Active) Net.streamH.toFloat() else (bmp?.height ?: 1080).toFloat()
                    BoxWithConstraints(Modifier.fillMaxSize()) {
                        val cw = constraints.maxWidth.toFloat()
                        val ch = constraints.maxHeight.toFloat()
                        val scale = minOf(cw / bw, ch / bh)
                        val left = (cw - bw * scale) / 2f
                        val top = (ch - bh * scale) / 2f
                        fun map(x: Float, y: Float): Pair<Float, Float> {
                            val px = ((x - left) / scale).coerceIn(0f, bw - 1f)
                            val py = ((y - top) / scale).coerceIn(0f, bh - 1f)
                            return px to py
                        }
                        if (!Net.h264Active && bmp != null) {
                            Image(
                                bitmap = bmp.asImageBitmap(), contentDescription = "远程桌面画面",
                                contentScale = ContentScale.Fit, modifier = Modifier.fillMaxSize()
                            )
                        }
                        Box(
                            Modifier.fillMaxSize()
                                .pointerInput(bw, bh) {
                                    detectTapGestures { offset ->
                                        val (px, py) = map(offset.x, offset.y)
                                        Net.sendInput("""{"t":"click","x":${px.toInt()},"y":${py.toInt()},"b":"left"}""")
                                    }
                                }
                                .pointerInput(bw, bh) {
                                    detectDragGestures { change, _ ->
                                        change.consume()
                                        val (px, py) = map(change.position.x, change.position.y)
                                        Net.sendInput("""{"t":"move","x":${px.toInt()},"y":${py.toInt()}}""")
                                    }
                                }
                        )
                    }
                }
            }
        }
    }
}
