"""控制端桥接：pywebview JS API + 信令客户端 + P2P 画面/键鼠，全无会员门禁。"""
import asyncio
import base64
import json
import os
import threading
from pathlib import Path

import aiohttp
import webview

from p2p import P2PNode
from upnp import add_mapping

SIGNAL = "ws://127.0.0.1:8765/ws"
STATE = {
    "device_id": "LOCAL-PC", "code": "123456", "peers": [], "room": None,
    "status": "idle", "last_frame": None, "peer_ep": None,
}
LOOP = asyncio.new_event_loop()
WS = {"ws": None}
NODE = P2PNode()
WINDOW = None


def _frame(data):
    STATE["last_frame"] = base64.b64encode(data).decode()
    if WINDOW:
        try:
            WINDOW.evaluate("window.__onFrame && window.__onFrame('%s')" % STATE["last_frame"][:0])
        except Exception:
            pass
    # JS 侧通过 pollFrame 拉取，避免长字符串注入


def _ctrl(action):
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
        _notify()


NODE.on_frame = _frame
NODE.on_ctrl = _ctrl


def _notify():
    if WINDOW:
        try:
            WINDOW.evaluate("window.__onState && window.__onState(%s)" % json.dumps(STATE_SUMMARY()))
        except Exception:
            pass


def STATE_SUMMARY():
    return {
        "device_id": STATE["device_id"], "code": STATE["code"],
        "peers": STATE["peers"], "room": STATE["room"],
        "status": STATE["status"], "connected": NODE.peer is not None,
    }


async def _ws_loop():
    async with aiohttp.ClientSession() as session:
        async with session.ws_connect(SIGNAL) as ws:
            WS["ws"] = ws
            threading.Thread(target=lambda: add_mapping(NODE.ip, NODE.port, "StarlinkRemote-UI"), daemon=True).start()
            NODE.discover_reflexive("127.0.0.1", 8765)
            await ws.send_json({"type": "register", "device_id": STATE["device_id"],
                                "code": STATE["code"], "endpoints": NODE.endpoint})
            await ws.send_json({"type": "list_peers"})
            async for msg in ws:
                if msg.type != aiohttp.WSMsgType.TEXT:
                    continue
                m = json.loads(msg.data)
                t = m.get("type")
                if t == "peers":
                    STATE["peers"] = m["peers"]
                elif t == "peer_endpoint":
                    STATE["peer_ep"] = m["endpoint"]
                    NODE.punch(m["endpoint"], server_host="127.0.0.1")
                elif t == "accepted":
                    STATE["status"] = "connected"
                elif t == "call_fail":
                    STATE["status"] = "fail:" + str(m.get("reason"))
                elif t == "hungup":
                    STATE["status"] = "idle"
                    NODE.peer = None
                _notify()


def _run_loop():
    asyncio.set_event_loop(LOOP)
    LOOP.create_task(_ws_loop())
    LOOP.run_forever()


threading.Thread(target=_run_loop, daemon=True).start()


class Api:
    def getState(self):
        return STATE_SUMMARY()

    def listPeers(self):
        if WS["ws"]:
            asyncio.run_coroutine_threadsafe(WS["ws"].send_json({"type": "list_peers"}), LOOP)
        return STATE["peers"]

    def call(self, target, code):
        STATE["status"] = "calling"
        if WS["ws"]:
            asyncio.run_coroutine_threadsafe(
                WS["ws"].send_json({"type": "call", "target": target, "code": code}), LOOP)
        return True

    def hangup(self):
        if WS["ws"] and STATE["room"]:
            asyncio.run_coroutine_threadsafe(
                WS["ws"].send_json({"type": "hangup", "room": STATE["room"]}), LOOP)
        NODE.peer = None
        STATE["status"] = "idle"
        STATE["room"] = None
        return True

    def pollFrame(self):
        f = STATE["last_frame"]
        STATE["last_frame"] = None
        return f

    def requestClip(self):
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

    def snap(self):
        """保存当前远端画面（无连接则保存本机桌面）到图片目录。"""
        import base64, io as _io, os, time
        from PIL import Image
        data = STATE.get("last_frame")
        try:
            if data:
                img = Image.open(_io.BytesIO(base64.b64decode(data)))
            else:
                from PIL import ImageGrab
                img = ImageGrab.grab()
            outdir = os.path.join(os.path.expanduser("~"), "Pictures", "StarlinkRemote")
            os.makedirs(outdir, exist_ok=True)
            path = os.path.join(outdir, time.strftime("shot_%Y%m%d_%H%M%S.png"))
            img.save(path)
            return path
        except Exception as e:
            return "ERR:" + str(e)

    def localShot(self):
        """无 P2P 连接时，设备卡片显示被控电脑的桌面壁纸（本机桌面）。"""
        import io
        from PIL import ImageGrab
        buf = io.BytesIO()
        ImageGrab.grab().convert("RGB").resize((640, 360)).save(buf, format="JPEG", quality=55)
        return base64.b64encode(buf.getvalue()).decode()

    def sendInput(self, ev_json):
        try:
            NODE.send_input(json.loads(ev_json))
        except Exception:
            pass
        return True

    def setCode(self, code):
        STATE["code"] = str(code)
        return True

    def minimize(self):
        try:
            WINDOW.minimize()
        except Exception:
            pass
        return True

    def toggleMaximize(self):
        try:
            WINDOW.toggle_fullscreen()
        except Exception:
            pass
        return True


def _ensure_signaling():
    """内置信令：端口空闲则在后台线程启动，避免用户单独部署服务器。"""
    import socket
    probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        probe.settimeout(0.5)
        if probe.connect_ex(("127.0.0.1", 8765)) == 0:
            print("[controller] signaling already running", flush=True)
            return
    finally:
        probe.close()

    def run_server():
        try:
            import signaling
            signaling.run("0.0.0.0", 8765)
        except Exception as e:
            print("[controller] embedded signaling failed:", e, flush=True)

    threading.Thread(target=run_server, daemon=True).start()
    import time
    time.sleep(1.2)
    print("[controller] embedded signaling started on :8765", flush=True)


def main():
    global WINDOW
    _ensure_signaling()
    ui = (Path(__file__).resolve().parent.parent / "ui" / "index.html").as_uri()
    WINDOW = webview.create_window(
        "星联远程", ui, js_api=Api(),
        width=1150, height=850, min_size=(900, 640),
        frameless=True, easy_drag=False, background_color="#F7F8FA",
    )
    webview.start(debug=False)


if __name__ == "__main__":
    main()
