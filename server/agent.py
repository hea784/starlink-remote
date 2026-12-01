"""被控端：注册到信令、接受连接、P2P 发送桌面画面、执行对方键鼠指令。"""
import asyncio
import json
import sys
import threading

import aiohttp
import pyautogui

from p2p import P2PNode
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


on_ctrl.node = None

SIGNAL = "ws://127.0.0.1:8765/ws"


def apply_input(ev):
    t = ev.get("t")
    if t == "move":
        pyautogui.moveTo(ev["x"], ev["y"], duration=0)
    elif t == "down":
        pyautogui.mouseDown(button=ev.get("b", "left"))
    elif t == "up":
        pyautogui.mouseUp(button=ev.get("b", "left"))
    elif t == "click":
        pyautogui.click(button=ev.get("b", "left"))
    elif t == "key":
        pyautogui.press(ev["k"])
    elif t == "type":
        pyautogui.write(ev["s"], interval=0.01)
    elif t == "scroll":
        pyautogui.scroll(int(ev["n"]))


async def main():
    device_id = sys.argv[1] if len(sys.argv) > 1 else "DEMO-PC"
    code = sys.argv[2] if len(sys.argv) > 2 else "123456"
    node = P2PNode(on_ctrl=on_ctrl)
    on_ctrl.node = node
    signal_host = SIGNAL.split("//", 1)[1].split(":", 1)[0]
    threading.Thread(target=lambda: add_mapping(node.ip, node.port, "StarlinkRemote-Agent"), daemon=True).start()
    node.discover_reflexive(signal_host, 8765)
    print(f"[agent] {device_id} code={code} endpoint={node.endpoint}")

    sender = threading.Thread(target=lambda: _frame_loop(node), daemon=True)
    sender.start()

    async with aiohttp.ClientSession() as session:
        async with session.ws_connect(SIGNAL) as ws:
            async def send(obj):
                await ws.send_json(obj)

            await send({"type": "register", "device_id": device_id, "code": code,
                        "endpoints": node.endpoint})
            asyncio.create_task(_endpoints_loop(node, send))

            async for msg in ws:
                if msg.type != aiohttp.WSMsgType.TEXT:
                    continue
                m = json.loads(msg.data)
                if m.get("type") == "incoming":
                    print("[agent] incoming call from", m.get("from"), "room", m.get("room"))
                    await send({"type": "accept", "room": m["room"]})
                elif m.get("type") == "peer_endpoint":
                    node.punch(m.get("endpoint"), server_host=signal_host)
                    print("[agent] punched to", m.get("endpoint"))
                elif m.get("type") == "hungup":
                    node.peer = None

    node.close()


async def _endpoints_loop(node, send):
    while True:
        await send({"type": "update_endpoints", "endpoints": node.endpoint})
        await asyncio.sleep(30)


def _frame_loop(node):
    """按目标帧率驱动：REMOTE_FPS 环境变量（默认 144，上限 144）。
    实际帧率受抓屏+JPEG 编码耗时限制，循环会在超时的情况下自然降速。"""
    import os, time
    target = max(1, min(144, int(os.environ.get("REMOTE_FPS", "144"))))
    interval = 1.0 / target
    n = 0
    last_report = time.time()
    sent_since = 0
    while True:
        start = time.time()
        if node.peer:
            try:
                node.send_frame(quality=36, scale=0.45)
                n += 1; sent_since += 1
            except Exception as e:
                print("[agent] frame error", e, flush=True)
        elapsed = time.time() - start
        time.sleep(max(0.0, interval - elapsed))
        now = time.time()
        if now - last_report >= 2.0:
            print(f"[agent] fps≈{sent_since/(now-last_report):.1f} (target {target}) sent #{n}", flush=True)
            last_report = now; sent_since = 0


if __name__ == "__main__":
    asyncio.run(main())
