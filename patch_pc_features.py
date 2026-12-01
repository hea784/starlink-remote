import io

p = 'ui/index.html'
s = io.open(p, encoding='utf-8').read()

# 远程工具栏：观看 / 读剪贴板 / 发剪贴板
if 'btnWatch' not in s:
    s = s.replace('''    <button id="btnSnap">''', '''    <button id="btnWatch">观看模式</button>
    <button id="btnClipGet">读取剪贴板</button>
    <button id="btnClipSend">发送剪贴板</button>
    <button id="btnSnap">''')

# JS：观看模式 + 剪贴板
if 'watchOnly' not in s:
    s = s.replace('''const img = $('#remoteImg');''', '''const img = $('#remoteImg');
let watchOnly = false;
const btnWatch = document.getElementById('btnWatch');
if (btnWatch) btnWatch.onclick = () => {
  watchOnly = !watchOnly;
  btnWatch.classList.toggle('on', watchOnly);
  btnWatch.textContent = watchOnly ? '观看中' : '观看模式';
  toast(watchOnly ? '已进入观看模式（不发送键鼠）' : '已退出观看模式');
};
const btnClipGet = document.getElementById('btnClipGet');
if (btnClipGet) btnClipGet.onclick = () => {
  if(!api()) return;
  api().requestClip();
  setTimeout(() => api().getClip().then(t => {
    if(t){ navigator.clipboard && navigator.clipboard.writeText(t).catch(()=>{}); toast('已获取远端剪贴板（已尝试复制到本机）'); }
    else toast('远端剪贴板为空');
  }).catch(()=>{}), 500);
};
const btnClipSend = document.getElementById('btnClipSend');
if (btnClipSend) btnClipSend.onclick = async () => {
  if(!api()) return;
  try {
    const t = await navigator.clipboard.readText();
    api().sendClip(t);
    toast('已发送本机剪贴板到远端');
  } catch(e) { toast('无法读取本机剪贴板（需要剪贴板权限）'); }
};''')

# 观看模式下不发送键鼠
s = s.replace('''function send(e){
  if(!api() || img.style.display==='none') return;''', '''function send(e){
  if(!api() || img.style.display==='none' || watchOnly) return;''')
s = s.replace("img.onclick = e => { if(!api() || img.style.display==='none') return;",
              "img.onclick = e => { if(!api() || img.style.display==='none' || watchOnly) return;")
s = s.replace("img.oncontextmenu = e => { e.preventDefault(); if(api()) api().sendInput(",
              "img.oncontextmenu = e => { e.preventDefault(); if(api() && !watchOnly) api().sendInput(")
s = s.replace('''window.onkeydown = e => {
  if(!$('#remoteWin').classList.contains('show') || !api()) return;''', '''window.onkeydown = e => {
  if(!$('#remoteWin').classList.contains('show') || !api() || watchOnly) return;''')

io.open(p, 'w', encoding='utf-8').write(s)
print('PC remote watch/clipboard ok')

# 按钮样式（观看态高亮）
p = 'ui/style.css'
s = io.open(p, encoding='utf-8').read()
if '.remote-bar button.on' not in s:
    s += '''
.remote-bar button.on{ background:#3a7afe; color:#fff; }
'''
io.open(p, 'w', encoding='utf-8').write(s)
print('css ok')
