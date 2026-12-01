import io

p = 'ui/index.html'
s = io.open(p, encoding='utf-8').read()

# 1) 桥脚本
if 'bridge.js' not in s:
    s = s.replace('<script>\nconst $', '<script src="bridge.js"></script>\n<script>\nconst $', 1)

# 2) 终端入口改为可用
s = s.replace('<div class="act" data-todo="远程终端"><svg class="ic" aria-hidden="true" focusable="false"><use href="#i-term"/></svg>终端</div>',
              '<div class="act" id="actTerm"><svg class="ic" aria-hidden="true" focusable="false"><use href="#i-term"/></svg>终端</div>')

# 3) 终端抽屉
if 'id="termPanel"' not in s:
    s = s.replace('</body>', '''<div class="term-panel" id="termPanel">
  <div class="term-head"><span>终端 · 被控端</span><span class="term-close" id="termClose">✕</span></div>
  <pre class="term-out" id="termOut"></pre>
  <input class="term-in" id="termInput" placeholder="输入命令后回车（exit 退出）" autocomplete="off">
</div>
</body>''')

# 4) 终端逻辑
if 'actTerm' in s and 'termOpen' not in s:
    s = s.replace('''// 窗口控制''', '''// ---- 远程终端 ----
let termOpened = false, termTimer = null, lastTerm = '';
const termPanel = document.getElementById('termPanel');
const termOut = document.getElementById('termOut');
const termInput = document.getElementById('termInput');
async function openTerminal(){
  termPanel.classList.add('show');
  if(!termOpened){ termOpened = true; if(api()) await api().termOpen(); }
  if(!termTimer) termTimer = setInterval(async () => {
    if(!api() || !termOpened) return;
    const t = await api().getTerm();
    if(t !== lastTerm){ lastTerm = t; termOut.textContent = t; termOut.scrollTop = termOut.scrollHeight; }
  }, 400);
  termInput.focus();
}
document.getElementById('actTerm').onclick = openTerminal;
document.getElementById('termClose').onclick = () => {
  termPanel.classList.remove('show');
  if(api()) api().termClose();
  termOpened = false; lastTerm = ''; termOut.textContent = '';
};
termInput.addEventListener('keydown', async e => {
  if(e.key !== 'Enter') return;
  e.preventDefault();
  const v = termInput.value + '\\r\\n';
  termInput.value = '';
  if(api()) await api().termIn(v);
});

// 窗口控制''')

io.open(p, 'w', encoding='utf-8').write(s)
print('UI 终端接入 ok')

p = 'ui/style.css'
s = io.open(p, encoding='utf-8').read()
if '.term-panel' not in s:
    s += '''
/* 终端抽屉 */
.term-panel{ position:fixed; right:0; top:0; bottom:0; width:520px; background:#0f1319;
  border-left:1px solid #1f2530; transform:translateX(100%); transition:transform .22s ease;
  display:flex; flex-direction:column; z-index:60; box-shadow:-16px 0 40px rgba(0,0,0,.35); }
.term-panel.show{ transform:translateX(0); }
.term-head{ height:42px; display:flex; align-items:center; justify-content:space-between;
  padding:0 14px; color:#c9d3e0; font-size:12.5px; border-bottom:1px solid #1f2530; }
.term-close{ cursor:pointer; color:#8a95a5; }
.term-close:hover{ color:#fff; }
.term-out{ flex:1; margin:0; padding:12px 14px; overflow:auto; color:#c6f6d5; font-size:12px;
  line-height:1.5; font-family:Consolas,"Cascadia Mono",monospace; white-space:pre-wrap; word-break:break-all; }
.term-in{ height:38px; background:#141a22; border:none; border-top:1px solid #1f2530; color:#dfe7f3;
  padding:0 14px; font-size:12.5px; outline:none; font-family:Consolas,"Cascadia Mono",monospace; }
'''
io.open(p, 'w', encoding='utf-8').write(s)
print('终端样式 ok')
