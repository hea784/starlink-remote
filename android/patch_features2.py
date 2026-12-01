import io

p = 'app/src/main/java/com/starlink/remote/MainActivity.kt'
s = io.open(p, encoding='utf-8').read()


def rep(old, new):
    global s
    assert old in s, "MISS: " + old[:60]
    s = s.replace(old, new, 1)


# ---- Net: watch / clipboard / WOL ----
rep('''    @Volatile var frameCount: Long = 0''',
    '''    @Volatile var frameCount: Long = 0
    @Volatile var watchOnly: Boolean = false
    @Volatile var lastClip: String? = null
    @Volatile var appCtx: android.content.Context? = null''')

rep('''    fun sendInput(json: String) {
        if (peerAddr == null) return''',
    '''    fun sendInput(json: String) {
        if (peerAddr == null || watchOnly) return''')

rep('''    fun sendInput(json: String) {''',
    '''    fun sendClip(text: String) {
        sendChunks(4, org.json.JSONObject().put("a", "clip_set").put("s", text).toString().toByteArray())
    }

    fun requestClip() {
        sendChunks(4, "{\\"a\\":\\"clip_req\\"}".toByteArray())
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

    fun sendInput(json: String) {''')

# CTRL 接收
rep('''                if (type != 2) continue''',
    '''                if (type == 4) {
                    val text = String(payload)
                    try {
                        val m = JSONObject(text)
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
                if (type != 2) continue''')

# 应用上下文
rep('''        Net.start(Net.serverHost, Net.serverPort)''',
    '''        Net.appCtx = applicationContext
        Net.start(Net.serverHost, Net.serverPort)''')

# ---- 远程栏：观看 / 剪贴板 ----
rep('''                Surface(color = Color(0xFF2A303A), shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.clickable { Net.hangup() }) {''',
    '''                val ctxR = LocalContext.current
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
                    modifier = Modifier.clickable { Net.hangup() }) {''')

# ---- 设置：WOL ----
rep('''        Spacer(Modifier.height(16.dp))
        Card(
            Modifier.fillMaxWidth().padding(horizontal = 20.dp),
            colors = CardDefaults.cardColors(containerColor = Panel),
            elevation = CardDefaults.cardElevation(defaultElevation = 1.dp), shape = RoundedCornerShape(16.dp)
        ) {
            Row(Modifier.padding(horizontal = 18.dp, vertical = 18.dp), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("信令服务器", fontSize = 16.sp, color = TextMain)''',
    '''        Spacer(Modifier.height(16.dp))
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
                    Text("信令服务器", fontSize = 16.sp, color = TextMain)''')

io.open(p, 'w', encoding='utf-8').write(s)
print('Android watch/clipboard/WOL ok')
