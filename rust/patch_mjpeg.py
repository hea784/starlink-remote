import io

p = 'src/roles/agent.rs'
s = io.open(p, encoding='utf-8').read()

old = '''        let node = node.clone();
        let cfg = cfg.clone();
        tokio::spawn(async move {
            let mut sent = 0u64;
            let mut last = std::time::Instant::now();
            loop {
                let c = *cfg.lock().unwrap();
                let has_peer = !node.endpoint_json(None).get("observed_ip").is_none();
                if has_peer {
                    match capture_jpeg(c.monitor, c.scale, c.quality) {
                        Ok(jpg) => {
                            node.send_jpeg(&jpg);
                            sent += 1;
                        }
                        Err(e) => eprintln!("[agent] capture error: {e}"),
                    }
                }
                if last.elapsed().as_secs() >= 2 {
                    println!("[agent] fps≈{:.1} (target {:.0}) sent #{}", sent as f64 / 2.0, fps, sent);
                    sent = 0;
                    last = std::time::Instant::now();
                }
                let interval = Duration::from_secs_f64(1.0 / c.fps.clamp(1.0, 144.0));
                tokio::time::sleep(interval).await;
            }
        });'''

new = '''        let node = node.clone();
        let cfg = cfg.clone();
        // ffmpeg gdigrab + MJPEG：实测 ~60FPS（xcap+JPEG 仅 ~15FPS），且复用现有 MJPEG 解码器
        std::thread::spawn(move || {
            let c0 = *cfg.lock().unwrap();
            let width = ((1920.0 * c0.scale) as u32).max(320);
            let q = if c0.quality <= 32 { "9" } else if c0.quality <= 45 { "7" } else { "5" };
            let mut child = match std::process::Command::new("ffmpeg")
                .args([
                    "-hide_banner", "-loglevel", "error",
                    "-f", "gdigrab", "-framerate", &c0.fps.clamp(1.0, 144.0).to_string(),
                    "-i", "desktop",
                    "-vf", &format!("scale={}:-1", width),
                    "-q:v", q, "-f", "mjpeg", "-",
                ])
                .stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null())
                .spawn()
            {
                Ok(c) => c,
                Err(e) => { eprintln!("[agent] ffmpeg spawn failed: {e}"); return; }
            };
            let mut out = child.stdout.take().unwrap();
            let mut buf: Vec<u8> = Vec::with_capacity(1 << 20);
            let mut tmp = [0u8; 65536];
            let mut sent = 0u64;
            let mut last = std::time::Instant::now();
            loop {
                let n = match out.read(&mut tmp) { Ok(0) | Err(_) => break, Ok(k) => k };
                buf.extend_from_slice(&tmp[..n]);
                loop {
                    let start = match find_soi(&buf) { Some(p) => p, None => break };
                    let end = match find_eoi(&buf, start + 2) { Some(p) => p, None => break };
                    let frame = buf[start..end + 2].to_vec();
                    buf.drain(..end + 2);
                    if !node.endpoint_json(None).get("observed_ip").is_none() {
                        node.send_jpeg(&frame);
                        sent += 1;
                    }
                }
                if last.elapsed().as_secs() >= 2 {
                    println!("[agent] fps≈{:.1} sent #{} (ffmpeg mjpeg)", sent as f64 / 2.0, sent);
                    sent = 0;
                    last = std::time::Instant::now();
                }
                if buf.len() > 4 * 1024 * 1024 { buf.clear(); }
            }
            let _ = child.kill();
        });'''

assert old in s, "capture block not found"
s = s.replace(old, new, 1)

helper = '''fn find_soi(buf: &[u8]) -> Option<usize> {
    buf.windows(3).position(|w| w == [0xFF, 0xD8, 0xFF])
}

fn find_eoi(buf: &[u8], from: usize) -> Option<usize> {
    if from >= buf.len() { return None; }
    buf[from..].windows(2).position(|w| w == [0xFF, 0xD9]).map(|p| from + p)
}

fn dirs_download() -> std::path::PathBuf {'''
assert 'fn dirs_download()' in s
s = s.replace('fn dirs_download() -> std::path::PathBuf {', helper, 1)

io.open(p, 'w', encoding='utf-8').write(s)
print('ffmpeg MJPEG patch applied')
