//! NVENC + DXGI Desktop Duplication 原型：测量 1080p 编码帧率（无 CPU 回拷）。
//!
//! 用法：
//!   nvenc_proto.exe [seconds] [fps]
//! 环境变量：PROTO_SECONDS / PROTO_FPS / PROTO_QP / PROTO_MONITOR / PROTO_RC / PROTO_DUMP
//!          PROTO_NOACQ=1 跳过 DXGI 采集（只测纯编码节拍上限）
#![cfg(windows)]

use std::time::{Duration, Instant};

use anyhow::Result;
use starlink_rs::native_h264::{Capture, NvencEncoder};

fn env_or(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.to_string())
}

fn count_vcl(au: &[u8]) -> usize {
    // 统计 AU 内 VCL NAL（1/5），用于校验每次编码恰好一个访问单元
    let mut n = 0usize;
    let mut i = 0usize;
    while i + 3 <= au.len() {
        if au[i] == 0 && au[i + 1] == 0 && au[i + 2] == 1 {
            if let Some(b) = au.get(i + 3) {
                let t = b & 0x1F;
                if t == 1 || t == 5 {
                    n += 1;
                }
            }
            i += 3;
            continue;
        }
        i += 1;
    }
    n
}

fn main() -> Result<()> {
    let seconds: f64 = env_or("PROTO_SECONDS", "5").parse().unwrap_or(5.0);
    let fps: f64 = env_or("PROTO_FPS", "144").parse().unwrap_or(144.0);
    let qp: u32 = env_or("PROTO_QP", "26").parse().unwrap_or(26);
    let monitor: usize = env_or("PROTO_MONITOR", "1").parse().unwrap_or(1);
    let rc = env_or("PROTO_RC", "constqp");
    let dump = std::env::var("PROTO_DUMP").ok();
    let no_acq = std::env::var("PROTO_NOACQ").map(|v| v == "1").unwrap_or(false);

    let mut cap = Capture::new(monitor)?;
    println!(
        "[proto] capture {}x{} adapter=\"{}\" output={} refresh={}Hz",
        cap.width, cap.height, cap.adapter_name, cap.output_name, cap.refresh_hz
    );

    let mut enc = NvencEncoder::new(
        &cap.device,
        cap.texture(),
        cap.width,
        cap.height,
        fps,
        qp,
        &rc,
    )?;
    println!(
        "[proto] nvenc ready: h264 P1 ULL rc={} qp={} target={:.0}fps",
        rc, qp, fps
    );

    let frame_dur = Duration::from_secs_f64(1.0 / fps.clamp(1.0, 240.0));
    let mut deadline = Instant::now();
    let mut file = dump
        .as_ref()
        .map(|p| std::fs::File::create(p))
        .transpose()?;

    // 预热：30 帧（让 NVENC/驱动进入稳态）
    for _ in 0..30 {
        loop {
            let now = Instant::now();
            if now < deadline {
                let rem = deadline - now;
                let ms = (rem.as_micros().div_ceil(1000)).clamp(1, 4) as u32;
                let _ = cap.try_acquire(ms)?;
                continue;
            }
            if cap.has_frame {
                for au in enc.encode(0)? {
                    if let Some(f) = file.as_mut() {
                        use std::io::Write as _;
                        f.write_all(&au)?;
                    }
                }
            }
            deadline += frame_dur;
            if deadline < Instant::now() {
                deadline = Instant::now();
            }
            break;
        }
    }

    let t0 = Instant::now();
    let mut encoded = 0u64;
    let mut acquired = 0u64;
    let mut bytes = 0u64;
    let mut aus = 0u64;
    let mut au_without_vcl = 0u64;
    let mut max_vcl_per_au = 0usize;
    let mut sub0 = enc.submit_time;
    let mut lock0 = enc.lock_time;
    let mut tick = Instant::now();

    while t0.elapsed() < Duration::from_secs_f64(seconds) {
        let now = Instant::now();
        if now < deadline {
            if no_acq {
                std::thread::sleep(deadline - now);
                continue;
            }
            let rem = deadline - now;
            if rem > Duration::from_micros(600) {
                // 先睡到截止前 ~400µs，避免长时间阻塞在 AcquireNextFrame
                std::thread::sleep(rem - Duration::from_micros(400));
            } else if cap.try_acquire(0)? {
                acquired += 1;
            }
            continue;
        }
        if cap.has_frame {
            for au in enc.encode(t0.elapsed().as_micros() as u64)? {
                aus += 1;
                bytes += au.len() as u64;
                let vcl = count_vcl(&au);
                max_vcl_per_au = max_vcl_per_au.max(vcl);
                if vcl == 0 {
                    au_without_vcl += 1;
                }
                if let Some(f) = file.as_mut() {
                    use std::io::Write as _;
                    f.write_all(&au)?;
                }
            }
            encoded += 1;
        }
        deadline += frame_dur;
        // 落后超过一帧才重排，否则保持绝对节拍（避免每帧累积 overshoot）
        if deadline + frame_dur < Instant::now() {
            deadline = Instant::now();
        }
        if tick.elapsed().as_secs_f64() >= 1.0 {
            let el = t0.elapsed().as_secs_f64();
            println!(
                "[proto] t={:.1}s encoded={} ({:.1} fps) acquired={} ({:.1}/s) {:.0} KB/s",
                el,
                encoded,
                encoded as f64 / el,
                acquired,
                acquired as f64 / el,
                bytes as f64 / el / 1024.0
            );
            tick = Instant::now();
        }
    }

    let el = t0.elapsed().as_secs_f64();
    let tail = enc.finish()?;
    for au in tail {
        aus += 1;
        bytes += au.len() as u64;
        if let Some(f) = file.as_mut() {
            use std::io::Write as _;
            f.write_all(&au)?;
        }
    }
    let frames = encoded;
    let sub_ms = (enc.submit_time - sub0).as_secs_f64() * 1000.0 / frames.max(1) as f64;
    let lock_ms = (enc.lock_time - lock0).as_secs_f64() * 1000.0 / frames.max(1) as f64;
    println!("[proto] ===== result =====");
    println!(
        "[proto] elapsed={:.3}s encoded={} -> {:.2} FPS",
        el,
        frames,
        frames as f64 / el
    );
    println!(
        "[proto] dxgi_acquired={} ({:.1}/s) aus={} au_without_vcl={} max_vcl_per_au={}",
        acquired,
        acquired as f64 / el,
        aus,
        au_without_vcl,
        max_vcl_per_au
    );
    println!(
        "[proto] bitrate={:.0} KB/s ({:.2} Mbps) avg_au={:.0}B",
        bytes as f64 / el / 1024.0,
        bytes as f64 * 8.0 / el / 1_000_000.0,
        bytes as f64 / aus.max(1) as f64
    );
    println!(
        "[proto] submit_avg={:.3}ms lock_avg={:.3}ms",
        sub_ms, lock_ms
    );
    Ok(())
}
