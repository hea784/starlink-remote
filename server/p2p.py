"""P2P 直连层：UDP 打洞 + 桌面截图分片传输 + 键鼠注入。画面/键鼠均不经过信令服务器。"""
import io
import json
import socket
import struct
import threading
import time
from PIL import Image, ImageGrab
try:
    import mss  # 更快的抓屏（DXGI/GDI）
    _MSS = mss.mss()
except Exception:
    _MSS = None
try:
    import cv2
    import numpy as np
    _CV = True
except Exception:
    _CV = False

# 光标位置（mss 不含光标，单独取）
try:
    import ctypes
    _user32 = ctypes.windll.user32
except Exception:
    _user32 = None


def _cursor_pos():
    if _user32 is None:
        return None
    class POINT(ctypes.Structure):
        _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]
    pt = POINT()
    if _user32.GetCursorPos(ctypes.byref(pt)):
        return int(pt.x), int(pt.y)
    return None

MTU = 1400
HDR = struct.Struct("!BIII")  # type(1) + frameId(4) + seq(4) + total(4)
TYPE_PUNCH = 1
TYPE_FRAME = 2
TYPE_INPUT = 3
TYPE_CTRL = 4


def local_endpoint(port=0):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.connect(("223.5.5.5", 80))          # 只取本地出口 IP，不发包
    ip = s.getsockname()[0]
    s.close()
    u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    u.bind(("0.0.0.0", port))
    return ip, u.getsockname()[1], u


class P2PNode:
    def __init__(self, on_frame=None, on_input=None, on_ctrl=None):
        self.ip, self.port, self.sock = local_endpoint()
        self.peer = None
        self.peers = set()      # 所有候选回包地址（公布/反射/打洞来源）
        self.peer_port = None   # 对方公布的 UDP 端口（用于校验来源）
        self.reflexive = None   # 反射地址（STUN-lite）
        self.on_frame = on_frame
        self.on_input = on_input
        self.on_ctrl = on_ctrl
        self._buf = {}       # (kind, frame_id) -> {idx: bytes}
        self._frame_id = 0
        self._running = True
        self._last_frame = b""
        self._thread = threading.Thread(target=self._recv_loop, daemon=True)
        self._thread.start()

    @property
    def endpoint(self):
        # 允许通过环境变量覆盖公布地址（如模拟器场景公布 10.0.2.2 才能被模拟器访问）
        import os
        ip = os.environ.get("P2P_ADVERTISE_IP", self.ip)
        ep = {"ip": ip, "port": self.port}
        if self.reflexive:
            ep["reflexive_ip"], ep["reflexive_port"] = self.reflexive
        return ep

    def discover_reflexive(self, server_host, server_port=8765, timeout=1.5):
        """STUN-lite：向信令服务器 UDP 端口发探测包，拿到自己的公网/反射地址。"""
        self.reflexive = None
        try:
            self.sock.settimeout(0.3)
            for _ in range(3):
                self.sock.sendto(b"STUN", (server_host, server_port))
                try:
                    data, addr = self.sock.recvfrom(128)
                    text = data.decode(errors="ignore")
                    if ":" in text:
                        ip, port = text.rsplit(":", 1)
                        if port.isdigit():
                            self.reflexive = (ip, int(port))
                            print("[p2p] reflexive ->", self.reflexive, flush=True)
                            break
                except socket.timeout:
                    pass
            self.sock.settimeout(1.0)
        except OSError:
            pass
        return self.reflexive

    def punch(self, endpoint, server_host=None):
        if not endpoint:
            return
        import os
        targets = []
        for ip_key, port_key in (("ip", "port"), ("reflexive_ip", "reflexive_port")):
            ip, port = endpoint.get(ip_key), endpoint.get(port_key)
            if ip and port:
                targets.append((ip, int(port)))
        host = server_host or os.environ.get("P2P_SERVER_HOST")
        if host and endpoint.get("port"):
            targets.append((host, int(endpoint["port"])))
        if not targets:
            return
        self.peer = targets[0]
        self.peers.update(targets)
        self.peer_port = int(endpoint.get("port", 0))
        for _ in range(8):
            for t in targets:
                try:
                    self.sock.sendto(HDR.pack(TYPE_PUNCH, 0, 0, 0), t)
                except OSError:
                    pass
            time.sleep(0.05)

    def _send_chunks(self, typ, payload):
        targets = list(self.peers) or ([self.peer] if self.peer else [])
        # 每帧最多发 2 个候选地址：优先主 peer 与 loopback 来源，控制带宽与编码后发送耗时
        if len(targets) > 2:
            targets.sort(key=lambda t: (0 if t == self.peer else 1, 0 if t[0] == "127.0.0.1" else 1))
            targets = targets[:2]
        if not targets:
            return
        self._frame_id = (self._frame_id + 1) & 0x7FFFFFFF
        fid = self._frame_id
        size = MTU - HDR.size
        chunks = [payload[i:i + size] for i in range(0, len(payload), size)] or [b""]
        total = len(chunks)
        packet = HDR.pack(typ, fid, 0, total)
        for i, c in enumerate(chunks):
            data = HDR.pack(typ, fid, i, total) + c
            for t in targets:
                try:
                    self.sock.sendto(data, t)
                except OSError:
                    pass

    def send_frame(self, quality=55, scale=1.0):
        # 优先 cv2（libjpeg-turbo）管线：抓屏 -> 缩放 -> JPEG，比 PIL 快数倍
        import os
        if _MSS is not None and _CV:
            mon_index = max(1, int(os.environ.get("REMOTE_MONITOR", "1")))
            mon = _MSS.monitors[mon_index] if mon_index < len(_MSS.monitors) else _MSS.monitors[1]
            shot = _MSS.grab(mon)
            arr = np.frombuffer(shot.rgb, dtype=np.uint8).reshape(shot.height, shot.width, 3)
            # 光标叠加（与 UU 的 cursor arbitrator 对应的最小实现）
            if os.environ.get("REMOTE_CURSOR", "1") != "0":
                pos = _cursor_pos()
                if pos:
                    cx = (pos[0] - mon["left"]) * scale
                    cy = (pos[1] - mon["top"]) * scale
                    if 0 <= cx < shot.width * scale and 0 <= cy < shot.height * scale:
                        k = max(0.6, scale)
                        pts = np.array([
                            [cx, cy], [cx, cy + 18 * k], [cx + 5 * k, cy + 14 * k],
                            [cx + 8 * k, cy + 21 * k], [cx + 11 * k, cy + 20 * k],
                            [cx + 8 * k, cy + 13 * k], [cx + 13 * k, cy + 13 * k]
                        ], dtype=np.int32)
                        cv2.fillPoly(arr, [pts], (255, 255, 255))
                        cv2.polylines(arr, [pts], True, (30, 30, 30), 1, cv2.LINE_AA)
            if scale != 1.0:
                arr = cv2.resize(arr, None, fx=scale, fy=scale, interpolation=cv2.INTER_AREA)
            ok, enc = cv2.imencode(".jpg", arr, [int(cv2.IMWRITE_JPEG_QUALITY), int(quality)])
            if ok:
                self._last_frame = enc.tobytes()
                self._send_chunks(TYPE_FRAME, self._last_frame)
                return
        if _MSS is not None:
            shot = _MSS.grab(_MSS.monitors[1])
            img = Image.frombytes("RGB", (shot.width, shot.height), shot.rgb)
        else:
            img = ImageGrab.grab()
        if scale != 1.0:
            img = img.resize((int(img.width * scale), int(img.height * scale)))
        buf = io.BytesIO()
        img.convert("RGB").save(buf, format="JPEG", quality=quality)
        data = buf.getvalue()
        self._last_frame = data
        self._send_chunks(TYPE_FRAME, data)

    def send_input(self, event: dict):
        self._send_chunks(TYPE_INPUT, json.dumps(event).encode())

    def send_ctrl(self, action: str):
        self._send_chunks(TYPE_CTRL, action.encode())

    def _recv_loop(self):
        try:
            self.sock.settimeout(1.0)
        except OSError:
            pass
        while self._running:
            try:
                data, addr = self.sock.recvfrom(MTU * 2)
            except TimeoutError:
                continue
            except OSError as e:
                # Windows 上发往不可达地址会收到 ICMP，表现为 WinError 10054（WSAECONNRESET）；
                # 这不是接收线程该退出的理由，继续收包。
                if getattr(e, "winerror", None) == 10054 or e.errno == 10054:
                    continue
                print("[p2p] recv OSError:", e, flush=True)
                break
            if len(data) < HDR.size:
                continue
            typ, fid, idx, total = HDR.unpack_from(data)
            payload = data[HDR.size:]
            if typ == TYPE_PUNCH:
                # 回包必须发往打洞包的真实来源地址。
                # 实测：模拟器经 10.0.2.2 打洞时，宿主能看到 127.0.0.1（可回包）
                # 与 10.0.2.16（模拟器内部地址，宿主不可路由）两种来源，优先 loopback。
                if addr not in self.peers:
                    print("[p2p] peer add ->", addr, flush=True)
                    self.peers.add(addr)
                if self.peer is None:
                    self.peer = addr
                self.sock.sendto(HDR.pack(TYPE_PUNCH, 0, 0, 0), addr)
                continue
            key = (typ, fid)
            slot = self._buf.setdefault(key, {})
            slot[idx] = payload
            if len(slot) != total:
                continue
            merged = b"".join(slot[i] for i in range(total))
            self._buf.pop(key, None)
            if typ == TYPE_FRAME and self.on_frame:
                self.on_frame(merged)
            elif typ == TYPE_INPUT and self.on_input:
                try:
                    self.on_input(json.loads(merged.decode()))
                except Exception:
                    pass
            elif typ == TYPE_CTRL and self.on_ctrl:
                self.on_ctrl(merged.decode(errors="replace"))

    def close(self):
        self._running = False
        self.peers.clear()
        try:
            self.sock.close()
        except OSError:
            pass
