// 浏览器/WebView 通用桥：没有 pywebview 时，用本地 WebSocket RPC 提供同样的 api()
(function () {
  if (window.pywebview && window.pywebview.api) return;
  const url = 'ws://' + location.host + '/rpc';
  let ws = null;
  let seq = 0;
  const pending = new Map();

  function connect() {
    ws = new WebSocket(url);
    ws.onmessage = (e) => {
      let m;
      try { m = JSON.parse(e.data); } catch { return; }
      const p = pending.get(m.id);
      if (p) { pending.delete(m.id); p(m.result); }
    };
    ws.onclose = () => setTimeout(connect, 1200);
  }
  connect();

  function rpc(method, ...params) {
    return new Promise((resolve) => {
      const id = ++seq;
      pending.set(id, resolve);
      const payload = { id, method, params: params.length === 0 ? null : (params.length === 1 ? params[0] : params) };
      const send = () => { try { ws.send(JSON.stringify(payload)); } catch { setTimeout(send, 300); } };
      send();
      setTimeout(() => { if (pending.has(id)) { pending.delete(id); resolve(null); } }, 4000);
    });
  }

  const methods = ['getState','listPeers','call','hangup','pollFrame','sendInput','requestClip','getClip','sendClip','snap','localShot','minimize','toggleMaximize','closeApp','termOpen','termIn','termClose','getTerm','fileBegin','fileChunk','fileEnd','sendCfg','pollH264'];
  const api = {};
  methods.forEach(m => { api[m] = (...a) => rpc(m, ...a); });

  window.pywebview = { api };
})();
