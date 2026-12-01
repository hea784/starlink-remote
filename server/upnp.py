"""极简 UPnP 端口映射（参考 BitComet tools/UPNP.exe 的策略：AddPortMapping/DeletePortMapping）。
失败静默——UPnP 只是打洞的前置优化，不支持的路由器直接走 UDP 打洞。"""
import re
import socket
import urllib.request
import xml.etree.ElementTree as ET

SSDP_ADDR = ("239.255.255.250", 1900)
SSDP_MSG = (
    "M-SEARCH * HTTP/1.1\r\n"
    "HOST: 239.255.255.250:1900\r\n"
    'MAN: "ssdp:discover"\r\n'
    "MX: 2\r\n"
    "ST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n"
)


def _ssdp_locations(timeout=3):
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 2)
    sock.settimeout(timeout)
    locations = []
    try:
        sock.sendto(SSDP_MSG.encode(), SSDP_ADDR)
        while True:
            try:
                data, _ = sock.recvfrom(4096)
            except socket.timeout:
                break
            text = data.decode(errors="ignore")
            m = re.search(r"LOCATION:\s*(\S+)", text, re.I)
            if m:
                locations.append(m.group(1).strip())
    finally:
        sock.close()
    return locations


def _find_control_url(desc_url):
    with urllib.request.urlopen(desc_url, timeout=3) as r:
        xml = r.read().decode(errors="ignore")
    root = ET.fromstring(xml)
    ns = {"d": "urn:schemas-upnp-org:device-1-0"}
    for service in root.findall(".//d:service", ns):
        st = service.findtext("d:serviceType", default="", namespaces=ns)
        if "WANIPConnection" in st or "WANPPPConnection" in st:
            ctrl = service.findtext("d:controlURL", default="", namespaces=ns)
            if not ctrl:
                continue
            if ctrl.startswith("/"):
                base = re.match(r"(https?://[^/]+)", desc_url)
                return base.group(1) + ctrl if base else None
            return desc_url.rsplit("/", 1)[0] + "/" + ctrl
    return None


def _soap(control_url, action, body):
    envelope = (
        '<?xml version="1.0"?>'
        '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/" '
        's:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">'
        f"<s:Body><u:{action} xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\">"
        f"{body}</u:{action}></s:Body></s:Envelope>"
    )
    req = urllib.request.Request(control_url, data=envelope.encode(), method="POST", headers={
        "Content-Type": 'text/xml; charset="utf-8"',
        "SOAPAction": f'"urn:schemas-upnp-org:service:WANIPConnection:1#{action}"',
    })
    with urllib.request.urlopen(req, timeout=4) as r:
        return r.status


def add_mapping(internal_ip, internal_port, description="StarlinkRemote", lifetime=3600):
    """把 internal_ip:internal_port 映射到路由器公网同一端口。成功返回 True。"""
    for loc in _ssdp_locations():
        try:
            ctrl = _find_control_url(loc)
            if not ctrl:
                continue
            body = (
                "<NewRemoteHost></NewRemoteHost>"
                f"<NewExternalPort>{internal_port}</NewExternalPort>"
                "<NewProtocol>UDP</NewProtocol>"
                f"<NewInternalPort>{internal_port}</NewInternalPort>"
                f"<NewInternalClient>{internal_ip}</NewInternalClient>"
                "<NewEnabled>1</NewEnabled>"
                f"<NewPortMappingDescription>{description}</NewPortMappingDescription>"
                f"<NewLeaseDuration>{lifetime}</NewLeaseDuration>"
            )
            status = _soap(ctrl, "AddPortMapping", body)
            if status < 400:
                print(f"[upnp] mapped UDP {internal_ip}:{internal_port} -> public:{internal_port}", flush=True)
                return True
        except Exception:
            continue
    return False


if __name__ == "__main__":
    import sys
    ip = sys.argv[1] if len(sys.argv) > 1 else "127.0.0.1"
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 8765
    print("ok" if add_mapping(ip, port) else "failed")
