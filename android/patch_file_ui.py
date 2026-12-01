import io

p = 'app/src/main/java/com/starlink/remote/MainActivity.kt'
s = io.open(p, encoding='utf-8').read()


def rep(old, new):
    global s
    assert old in s, "MISS " + old[:50]
    s = s.replace(old, new, 1)


# Net: 文件发送
rep('''    fun termOpen() {''', '''    fun fileBegin(name: String) {
        sendChunks(4, org.json.JSONObject().put("a", "file_begin").put("name", name).toString().toByteArray())
    }

    fun fileChunk(b64: String) {
        sendChunks(4, org.json.JSONObject().put("a", "file_chunk").put("d", b64).toString().toByteArray())
    }

    fun fileEnd() {
        sendChunks(4, "{\\"a\\":\\"file_end\\"}".toByteArray())
    }

    fun termOpen() {''')

# 详情页：文件传输 -> 选择文件并发送
rep('''        val ctx = LocalContext.current
        Row(Modifier.fillMaxWidth().padding(horizontal = 20.dp)) {
            DetailAction(Icons.Outlined.FileCopy, "文件传输") { todo(ctx, "文件传输") }''',
    '''        val ctx = LocalContext.current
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
            DetailAction(Icons.Outlined.FileCopy, "文件传输") { picker.launch("*/*") }''')

# 协程 import
if 'import kotlinx.coroutines.launch' not in s:
    s = s.replace('import kotlinx.coroutines.delay', 'import kotlinx.coroutines.delay\nimport kotlinx.coroutines.launch')

io.open(p, 'w', encoding='utf-8').write(s)
print('Android 文件传输 UI ok')
