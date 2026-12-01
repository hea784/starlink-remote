"""信令服务器：只交换双方 endpoint，画面与键鼠数据走 UDP 点对点，不经过本服务器。"""
import asyncio
import json
import secrets
from aiohttp import web, WSMsgType


class UdpEcho(asyncio.DatagramProtocol):
    """STUN-lite：回显客户端 UDP 包的观察地址（ip:port），用于反射地址发现。"""
    def connection_made(self, transport):
        self.transport = transport

    def datagram_received(self, data, addr):
        payload = f"{addr[0]}:{addr[1]}".encode()
        try:
            self.transport.sendto(payload, addr)
        except Exception:
            pass


async def _start_udp(app):
    loop = asyncio.get_running_loop()
    await loop.create_datagram_endpoint(UdpEcho, local_addr=("0.0.0.0", 8765))
    print("[signaling] UDP echo on :8765", flush=True)

PEERS = {}           # device_id -> {"ws": ws, "code": code, "endpoints": {...}}
ROOMS = {}           # room_id -> {"controller": device_id, "target": device_id}


def _send(ws, obj):
    if ws and not ws.closed:
        asyncio.create_task(ws.send_json(obj))


async def ws_handler(request):
    ws = web.WebSocketResponse(heartbeat=20)
    await ws.prepare(request)
    device_id = None
    try:
        async for msg in ws:
            if msg.type != WSMsgType.TEXT:
                continue
            try:
                m = json.loads(msg.data)
            except Exception:
                continue
            t = m.get("type")

            if t == "register":
                device_id = str(m.get("device_id") or secrets.token_hex(4)).upper()
                code = str(m.get("code") or f"{secrets.randbelow(900000)+100000}")
                PEERS[device_id] = {"ws": ws, "code": code, "endpoints": m.get("endpoints", {})}
                _send(ws, {"type": "registered", "device_id": device_id, "code": code})

            elif t == "update_endpoints":
                if device_id in PEERS:
                    PEERS[device_id]["endpoints"] = m.get("endpoints", {})

            elif t == "list_peers":
                _send(ws, {"type": "peers", "peers": [
                    {"device_id": k, "code": v["code"]} for k, v in PEERS.items() if k != device_id]})

            elif t == "call":
                # 主叫方请求连接被叫方：核对设备ID与验证码
                target = str(m.get("target", "")).upper()
                code = str(m.get("code", ""))
                peer = PEERS.get(target)
                if not peer:
                    _send(ws, {"type": "call_fail", "reason": "设备不在线"})
                elif peer["code"] != code:
                    _send(ws, {"type": "call_fail", "reason": "验证码错误"})
                else:
                    room = secrets.token_hex(4)
                    ROOMS[room] = {"controller": device_id, "target": target}
                    _send(peer["ws"], {"type": "incoming", "room": room, "from": device_id})
                    _send(ws, {"type": "calling", "room": room})
                    # 双方直接拿到对方 endpoint，后续画面/键鼠走 UDP 直连
                    for who, other in ((device_id, target), (target, device_id)):
                        ep = PEERS.get(other, {}).get("endpoints", {})
                        _send(PEERS.get(who, {}).get("ws"),
                              {"type": "peer_endpoint", "room": room, "endpoint": ep})

            elif t == "accept":
                room = m.get("room")
                if room in ROOMS and device_id == ROOMS[room]["target"]:
                    controller = ROOMS[room]["controller"]
                    _send(PEERS.get(controller, {}).get("ws"), {"type": "accepted", "room": room})

            elif t == "hangup":
                room = m.get("room")
                if room in ROOMS:
                    r = ROOMS.pop(room)
                    for who in (r["controller"], r["target"]):
                        _send(PEERS.get(who, {}).get("ws"), {"type": "hungup", "room": room})
    finally:
        if device_id and PEERS.get(device_id, {}).get("ws") is ws:
            PEERS.pop(device_id, None)


async def health(request):
    return web.json_response({"ok": True, "peers": len(PEERS), "rooms": len(ROOMS)})


def run(host="127.0.0.1", port=8765):
    app = web.Application()
    app.on_startup.append(_start_udp)
    app.router.add_get("/ws", ws_handler)
    app.router.add_get("/health", health)
    web.run_app(app, host="0.0.0.0", port=port, print=None)


if __name__ == "__main__":
    run()
