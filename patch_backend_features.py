import io

# ---------------- agent: 剪贴板 CTRL 处理 ----------------
p = 'server/agent.py'
s = io.open(p, encoding='utf-8').read()

if 'clip_req' not in s:
    s = s.replace('''from p2p import P2PNode
from upnp import add_mapping''', '''from p2p import P2PNode
from upnp import add_mapping

try:
    import pyperclip
except Exception:
    pyperclip = None


def _clip_get():
    try:
        return pyperclip.paste() if pyperclip else ""
    except Exception:
        return ""


def _clip_set(text):
    try:
        if pyperclip:
            pyperclip.copy(text)
    except Exception:
        pass


def on_ctrl(msg):
    """CTRL 通道：剪贴板同步（与 UU 的 clipboard 模块对应的最小实现）。"""
    import json
    try:
        m = json.loads(msg)
    except Exception:
        return
    a = m.get("a")
    if a == "clip_req":
        node_ref = on_ctrl.node
        if node_ref:
            node_ref.send_ctrl(json.dumps({"a": "clip_data", "s": _clip_get()}))
    elif a == "clip_set":
        _clip_set(m.get("s", ""))


on_ctrl.node = None''')

    s = s.replace('''    node = P2PNode()''', '''    node = P2PNode(on_ctrl=on_ctrl)
    on_ctrl.node = node''')

io.open(p, 'w', encoding='utf-8').write(s)
print('agent ctrl/clipboard ok')

# ---------------- controller: 剪贴板 API ----------------
p = 'server/controller.py'
s = io.open(p, encoding='utf-8').read()

if 'requestClip' not in s:
    s = s.replace('''def _ctrl(action):
    STATE["status"] = action
    _notify()''', '''def _ctrl(action):
    """CTRL 通道：接收被控端剪贴板内容。"""
    import json
    try:
        m = json.loads(action)
    except Exception:
        STATE["status"] = action
        _notify()
        return
    if m.get("a") == "clip_data":
        STATE["clip"] = m.get("s", "")
        _notify()''')

    s = s.replace('''    def snap(self):''', '''    def requestClip(self):
        """请求被控端剪贴板。"""
        NODE.send_ctrl('{"a":"clip_req"}')
        return True

    def getClip(self):
        return STATE.get("clip", "")

    def sendClip(self, text):
        """把本机剪贴板文本发到被控端。"""
        import json
        NODE.send_ctrl(json.dumps({"a": "clip_set", "s": text}))
        return True

    def snap(self):''')

io.open(p, 'w', encoding='utf-8').write(s)
print('controller clipboard api ok')
