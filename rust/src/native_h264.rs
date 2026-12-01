//! DXGI Desktop Duplication -> NVENC H.264，全程 GPU（无 CPU 回拷 / hwdownload）。
//!
//! 数据流：IDXGIOutputDuplication::AcquireNextFrame -> CopyResource 到自有纹理
//! -> NVENC 注册该纹理直接编码 -> Annex B AU。

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use nvenc::bitstream::BitStream;
use nvenc::encoder::{Encoder, RegisteredResource};
use nvenc::session::{InitParams, Session};
use nvenc::sys::enums::{
    NVencBufferFormat, NVencParamsRcMode, NVencPicStruct, NVencPicType, NVencTuningInfo,
};
use nvenc::sys::guids::{NV_ENC_CODEC_H264_GUID, NV_ENC_PRESET_P1_GUID};
use nvenc::sys::structs::NVencConfig;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11CreateDevice,
    ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_DESC, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ENUM_MODES, DXGI_OUTDUPL_FRAME_INFO,
};

use crate::Node;

const DXGI_ERROR_WAIT_TIMEOUT: i32 = 0x887A0027u32 as i32;
const DXGI_ERROR_ACCESS_LOST: i32 = 0x887A0026u32 as i32;

/// 一块已附加到桌面的输出。
struct OutputPick {
    adapter: IDXGIAdapter1,
    output: IDXGIOutput,
    adapter_name: String,
    output_name: String,
    width: u32,
    height: u32,
    nvidia: bool,
}

fn hresult_is(e: &windows::core::Error, code: i32) -> bool {
    e.code().0 == code
}

/// 枚举所有输出：优先 NVIDIA 适配器、面积最大者。
fn pick_output(monitor: usize) -> Result<OutputPick> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.context("CreateDXGIFactory1")?;
    let mut picks: Vec<OutputPick> = Vec::new();
    let mut ai = 0u32;
    loop {
        let adapter = match unsafe { factory.EnumAdapters1(ai) } {
            Ok(a) => a,
            Err(_) => break,
        };
        let adesc = unsafe { adapter.GetDesc1() }.context("GetDesc1")?;
        let adapter_name = String::from_utf16_lossy(&adesc.Description)
            .trim_end_matches('\0')
            .to_string();
        let mut oi = 0u32;
        loop {
            let output = match unsafe { adapter.EnumOutputs(oi) } {
                Ok(o) => o,
                Err(_) => break,
            };
            if let Ok(odesc) = unsafe { output.GetDesc() } {
                let r = odesc.DesktopCoordinates;
                let w = (r.right - r.left).max(0) as u32;
                let h = (r.bottom - r.top).max(0) as u32;
                if odesc.AttachedToDesktop.as_bool() && w > 0 && h > 0 {
                    let output_name = String::from_utf16_lossy(&odesc.DeviceName)
                        .trim_end_matches('\0')
                        .to_string();
                    picks.push(OutputPick {
                        adapter: adapter.clone(),
                        output,
                        adapter_name: adapter_name.clone(),
                        output_name,
                        width: w,
                        height: h,
                        nvidia: adesc.VendorId == 0x10DE,
                    });
                }
            }
            oi += 1;
        }
        ai += 1;
    }
    if picks.is_empty() {
        return Err(anyhow!("no attached DXGI output"));
    }
    // NVIDIA 优先，其次面积大者；monitor 为 1-based 序号（0/超界走自动）
    picks.sort_by_key(|p| {
        (
            !p.nvidia,
            std::cmp::Reverse((p.width as u64) * (p.height as u64)),
        )
    });
    for (i, p) in picks.iter().enumerate() {
        eprintln!(
            "[native] output[{}] adapter=\"{}\" output={} {}x{} nvidia={}",
            i + 1,
            p.adapter_name,
            p.output_name,
            p.width,
            p.height,
            p.nvidia
        );
    }
    let idx = if monitor >= 1 && monitor <= picks.len() {
        monitor - 1
    } else {
        0
    };
    Ok(picks.swap_remove(idx))
}

pub struct Capture {
    pub device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    output1: IDXGIOutput1,
    dupl: IDXGIOutputDuplication,
    tex: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    pub format: DXGI_FORMAT,
    pub adapter_name: String,
    pub output_name: String,
    pub refresh_hz: u32,
    pub has_frame: bool,
}

impl Capture {
    pub fn new(monitor: usize) -> Result<Self> {
        let pick = pick_output(monitor)?;
        let mut device: Option<ID3D11Device> = None;
        let mut ctx: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                &pick.adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE(std::ptr::null_mut()),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
        }
        .context("D3D11CreateDevice")?;
        let device = device.ok_or_else(|| anyhow!("D3D11CreateDevice returned null"))?;
        let ctx = ctx.ok_or_else(|| anyhow!("D3D11CreateDevice returned null context"))?;

        let output1: IDXGIOutput1 = pick.output.cast().context("cast IDXGIOutput1")?;
        let dupl = unsafe { output1.DuplicateOutput(&device) }.context("DuplicateOutput")?;
        let d = unsafe { dupl.GetDesc() };
        let (mut width, mut height, mut format) =
            (d.ModeDesc.Width, d.ModeDesc.Height, d.ModeDesc.Format);
        if width == 0 || height == 0 {
            width = pick.width;
            height = pick.height;
            format = DXGI_FORMAT_B8G8R8A8_UNORM;
        }
        if format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(anyhow!(
                "unsupported desktop format {:?} (need B8G8R8A8_UNORM)",
                format
            ));
        }
        let tex = create_tex(&device, width, height, format)?;
        let refresh_hz = refresh_rate(&pick.output).unwrap_or(0);
        Ok(Self {
            device,
            ctx,
            output1,
            dupl,
            tex,
            width,
            height,
            format,
            adapter_name: pick.adapter_name,
            output_name: pick.output_name,
            refresh_hz,
            has_frame: false,
        })
    }

    /// 取一帧并 GPU 拷贝到自有纹理；timeout_ms 为 0 时非阻塞。
    pub fn try_acquire(&mut self, timeout_ms: u32) -> Result<bool> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        match unsafe { self.dupl.AcquireNextFrame(timeout_ms, &mut info, &mut res) } {
            Ok(()) => {}
            Err(e) if hresult_is(&e, DXGI_ERROR_WAIT_TIMEOUT) => return Ok(false),
            Err(e) if hresult_is(&e, DXGI_ERROR_ACCESS_LOST) => {
                // 桌面切换/UAC/锁屏：重建 duplication，尺寸不变时继续
                let dupl = unsafe { self.output1.DuplicateOutput(&self.device) }
                    .context("DuplicateOutput (recreate)")?;
                let d = unsafe { dupl.GetDesc() };
                if d.ModeDesc.Width != self.width || d.ModeDesc.Height != self.height {
                    return Err(anyhow!(
                        "desktop mode changed {}x{} -> {}x{}",
                        self.width,
                        self.height,
                        d.ModeDesc.Width,
                        d.ModeDesc.Height
                    ));
                }
                self.dupl = dupl;
                return Ok(false);
            }
            Err(e) => return Err(e).context("AcquireNextFrame"),
        }
        if let Some(r) = res {
            let src: ID3D11Texture2D = r.cast().context("cast desktop texture")?;
            let src: ID3D11Resource = src.cast().context("cast src resource")?;
            let dst: ID3D11Resource = self.tex.cast().context("cast dst resource")?;
            unsafe { self.ctx.CopyResource(&dst, &src) };
            self.has_frame = true;
        }
        let _ = unsafe { self.dupl.ReleaseFrame() };
        Ok(true)
    }

    pub fn texture(&self) -> &ID3D11Texture2D {
        &self.tex
    }
}

fn create_tex(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }.context("CreateTexture2D")?;
    tex.ok_or_else(|| anyhow!("CreateTexture2D returned null"))
}

fn refresh_rate(output: &IDXGIOutput) -> Option<u32> {
    unsafe {
        let mut n = 0u32;
        output
            .GetDisplayModeList(DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ENUM_MODES(0), &mut n, None)
            .ok()?;
        if n == 0 {
            return None;
        }
        let mut modes = vec![DXGI_MODE_DESC::default(); n as usize];
        output
            .GetDisplayModeList(
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ENUM_MODES(0),
                &mut n,
                Some(modes.as_mut_ptr()),
            )
            .ok()?;
        modes.truncate(n as usize);
        modes
            .iter()
            .map(|m| m.RefreshRate)
            .filter(|r| r.Numerator > 0 && r.Denominator > 0)
            .map(|r| r.Numerator / r.Denominator)
            .max()
    }
}

pub struct NvencEncoder {
    enc: Encoder,
    reg: RegisteredResource,
    pool: Vec<BitStream>,
    inflight: Vec<BitStream>,
    frame_idx: usize,
    pub bytes: u64,
    pub frames: u64,
    pub submit_time: Duration,
    pub lock_time: Duration,
}

impl NvencEncoder {
    pub fn new(
        device: &ID3D11Device,
        tex: &ID3D11Texture2D,
        width: u32,
        height: u32,
        fps: f64,
        qp: u32,
        rc: &str,
    ) -> Result<Self> {
        let session = Session::open_dx(device).map_err(|e| anyhow!("nvOpenEncodeSessionEx: {e:?}"))?;
        let (session, mut cfg) = session
            .get_encode_preset_config_ex(
                NV_ENC_CODEC_H264_GUID,
                NV_ENC_PRESET_P1_GUID,
                NVencTuningInfo::UltraLowLatency,
            )
            .map_err(|e| anyhow!("GetEncodePresetConfigEx: {e:?}"))?;
        cfg.preset_cfg.gop_len = (fps.round() as u32).saturating_mul(2).max(1);
        cfg.preset_cfg.frame_interval_p = 1;
        let gop = cfg.preset_cfg.gop_len;
        set_h264_idr_period(&mut cfg.preset_cfg, gop);
        apply_rate_control(&mut cfg.preset_cfg, rc, qp);

        let init = InitParams {
            encode_guid: NV_ENC_CODEC_H264_GUID,
            preset_guid: NV_ENC_PRESET_P1_GUID,
            resolution: [width, height],
            aspect_ratio: [width, height],
            frame_rate: [(fps.round() as u32).max(1), 1],
            tuning_info: NVencTuningInfo::UltraLowLatency,
            buffer_format: NVencBufferFormat::ARGB,
            encode_config: &mut cfg.preset_cfg,
            enable_ptd: true,
            max_encoder_resolution: [width, height],
        };
        let enc = session
            .init_encoder(init)
            .map_err(|e| anyhow!("nvEncInitializeEncoder: {e:?}"))?;
        let reg = enc
            .register_resource_dx11(tex, NVencBufferFormat::ARGB, 0)
            .map_err(|e| anyhow!("nvRegisterResource(DX11): {e:?}"))?;
        let mut pool = Vec::with_capacity(4);
        for _ in 0..4 {
            pool.push(
                enc.create_bitstream_buffer()
                    .map_err(|e| anyhow!("CreateBitstreamBuffer: {e:?}"))?,
            );
        }
        Ok(Self {
            enc,
            reg,
            pool,
            inflight: Vec::with_capacity(4),
            frame_idx: 0,
            bytes: 0,
            frames: 0,
            submit_time: Duration::ZERO,
            lock_time: Duration::ZERO,
        })
    }

    /// 提交一帧并回收已完成的 AU（保持 2 帧在途做流水线）。
    pub fn encode(&mut self, ts_us: u64) -> Result<Vec<Vec<u8>>> {
        let bs = self
            .pool
            .pop()
            .ok_or_else(|| anyhow!("bitstream pool exhausted"))?;
        let t0 = Instant::now();
        self.enc
            .encode_picture(
                &self.reg,
                &bs,
                self.frame_idx,
                ts_us,
                NVencBufferFormat::ARGB,
                NVencPicStruct::Frame,
                NVencPicType::P,
                None,
            )
            .map_err(|e| anyhow!("nvEncodePicture: {e:?}"))?;
        self.submit_time += t0.elapsed();
        self.frame_idx += 1;
        self.frames += 1;
        self.inflight.push(bs);
        self.collect(false)
    }

    fn collect(&mut self, all: bool) -> Result<Vec<Vec<u8>>> {
        let keep = if all { 0 } else { 2 };
        let mut out = Vec::new();
        while self.inflight.len() > keep {
            let bs = self.inflight.remove(0);
            let t0 = Instant::now();
            let lock = bs
                .try_lock(true)
                .map_err(|e| anyhow!("nvLockBitStream: {e:?}"))?;
            let data = lock.as_slice().to_vec();
            drop(lock);
            self.lock_time += t0.elapsed();
            self.bytes += data.len() as u64;
            self.pool.push(bs);
            out.extend(split_aus(&data));
        }
        Ok(out)
    }

    /// 结束编码并取回全部在途 AU。
    pub fn finish(&mut self) -> Result<Vec<Vec<u8>>> {
        let _ = self.enc.end_encode();
        self.collect(true)
    }
}

/// 设置 H.264 的 idrPeriod。NVENC 默认 idrPeriod=0（只出首个 IDR），
/// 中途接入的客户端会一直等不到关键帧，所以按 gop_len 强制周期 IDR。
/// nvenc crate 未公开该字段：按 #[repr(C)] 布局用运行时偏移写入。
fn set_h264_idr_period(cfg: &mut NVencConfig, period: u32) {
    let base = cfg as *mut NVencConfig as usize;
    let rc_off = &cfg.rc_params as *const _ as usize - base;
    let rc_size = std::mem::size_of::<nvenc::sys::structs::NVencRcParams>();
    // NVencCodecConfig union 含指针，按 8 字节对齐
    let union_off = (rc_off + rc_size + 7) & !7usize;
    // NVencConfigH264: bitflags(u32) + level(u32) + idr_period(u32)
    let idr_off = union_off + 8;
    unsafe {
        let p = (cfg as *mut NVencConfig as *mut u8).add(idr_off) as *mut u32;
        let old = *p;
        *p = period;
        if std::env::var("REMOTE_DEBUG").is_ok() {
            eprintln!(
                "[native] h264 idr_period {} -> {} (rc_off={} rc_size={} union_off={})",
                old, period, rc_off, rc_size, union_off
            );
        }
    }
}

fn apply_rate_control(cfg: &mut NVencConfig, rc: &str, qp: u32) {
    if rc.eq_ignore_ascii_case("vbr") {
        cfg.rc_params.rate_control_mode = NVencParamsRcMode::VBR;
        cfg.rc_params.average_bit_rate = 12_000_000;
        return;
    }
    // constqp：nvenc crate 未公开 NVencRcParams::const_qp，这里按 #[repr(C)] 前缀写入
    // version(u32) + rateControlMode(u32) + constQP{qpInterP,qpInterB,qpIntra}(3*u32)
    #[repr(C)]
    struct RcPrefix {
        version: u32,
        rate_control_mode: u32,
        const_qp: [u32; 3],
    }
    debug_assert_eq!(
        std::mem::size_of::<RcPrefix>(),
        std::mem::size_of::<u32>() * 5
    );
    unsafe {
        let p = &mut cfg.rc_params as *mut _ as *mut RcPrefix;
        (*p).rate_control_mode = NVencParamsRcMode::ConstQP as u32;
        (*p).const_qp = [qp, qp, qp];
    }
}

/// 把以 AU 边界结尾的 Annex B 数据切成若干 AU。
pub fn split_aus(buf: &[u8]) -> Vec<Vec<u8>> {
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i + 3 <= buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1 {
            starts.push((i, 3));
            i += 3;
            continue;
        }
        if i + 4 <= buf.len() && buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 0 && buf[i + 3] == 1
        {
            starts.push((i, 4));
            i += 4;
            continue;
        }
        i += 1;
    }
    if starts.is_empty() {
        return vec![buf.to_vec()];
    }
    let mut aus = Vec::new();
    let mut cur = starts[0].0;
    let mut seen_vcl = false;
    for &(pos, sc) in &starts {
        let nal_type = buf.get(pos + sc).map(|b| b & 0x1F).unwrap_or(0);
        let is_vcl = nal_type == 1 || nal_type == 5;
        if is_vcl && seen_vcl {
            aus.push(buf[cur..pos].to_vec());
            cur = pos;
        }
        if is_vcl {
            seen_vcl = true;
        }
    }
    if cur < buf.len() {
        aus.push(buf[cur..].to_vec());
    }
    aus
}

/// 返回 (start, sc_len, end, nal_type) 列表。
fn nal_ranges(buf: &[u8]) -> Vec<(usize, usize, usize, u8)> {
    let mut heads: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i + 3 <= buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1 {
            heads.push((i, 3));
            i += 3;
            continue;
        }
        if i + 4 <= buf.len() && buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 0 && buf[i + 3] == 1
        {
            heads.push((i, 4));
            i += 4;
            continue;
        }
        i += 1;
    }
    let mut out = Vec::with_capacity(heads.len());
    for (k, &(start, sc)) in heads.iter().enumerate() {
        let end = heads.get(k + 1).map(|h| h.0).unwrap_or(buf.len());
        let t = buf.get(start + sc).map(|b| b & 0x1F).unwrap_or(0);
        out.push((start, sc, end, t));
    }
    out
}

#[derive(Default)]
pub struct ParamSets {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

/// 缓存 SPS/PPS，并在 IDR 缺少参数集时前置补齐（NVENC 默认只在首帧发一次）。
pub fn ensure_params(au: &[u8], ps: &mut ParamSets) -> Vec<u8> {
    let nals = nal_ranges(au);
    let mut has_sps = false;
    let mut has_pps = false;
    let mut has_idr = false;
    for &(start, _sc, end, t) in &nals {
        match t {
            7 => {
                has_sps = true;
                ps.sps = Some(au[start..end].to_vec());
            }
            8 => {
                has_pps = true;
                ps.pps = Some(au[start..end].to_vec());
            }
            5 => has_idr = true,
            _ => {}
        }
    }
    if has_idr && !(has_sps && has_pps) {
        let mut out = Vec::with_capacity(
            au.len() + ps.sps.as_ref().map_or(0, |v| v.len()) + ps.pps.as_ref().map_or(0, |v| v.len()),
        );
        if let Some(s) = &ps.sps {
            out.extend_from_slice(s);
        }
        if let Some(p) = &ps.pps {
            out.extend_from_slice(p);
        }
        out.extend_from_slice(au);
        return out;
    }
    au.to_vec()
}

fn has_peer(node: &Node) -> bool {
    node.endpoint_json(None).get("observed_ip").is_some()
}

/// agent 侧常驻采集：按目标帧率编码，把每个 AU 通过 type 5 发出。
pub fn run_stream(node: Arc<Node>, monitor: usize, target_fps: f64, qp: u32, rc: &str) -> Result<()> {
    let mut cap = Capture::new(monitor)?;
    println!(
        "[agent] h264-native {}x{} adapter=\"{}\" output={} refresh={}Hz",
        cap.width, cap.height, cap.adapter_name, cap.output_name, cap.refresh_hz
    );
    let mut enc = NvencEncoder::new(
        &cap.device,
        cap.texture(),
        cap.width,
        cap.height,
        target_fps,
        qp,
        rc,
    )?;
    let frame_dur = Duration::from_secs_f64(1.0 / target_fps.clamp(1.0, 240.0));
    let t_start = Instant::now();
    let mut deadline = Instant::now();
    let mut stat_t = Instant::now();
    let mut sent = 0u64;
    let mut sent_bytes = 0u64;
    let mut acquired = 0u64;
    let mut ps = ParamSets::default();
    let mut idr_sent = 0u64;
    loop {
        let now = Instant::now();
        if now < deadline {
            let rem = deadline - now;
            if rem > Duration::from_micros(600) {
                // 睡到截止前 ~400µs 再轮询，避免 AcquireNextFrame 阻塞拖垮节拍
                std::thread::sleep(rem - Duration::from_micros(400));
            } else if cap.try_acquire(0)? {
                acquired += 1;
            }
            continue;
        }
        if cap.has_frame {
            for au in enc.encode(t_start.elapsed().as_micros() as u64)? {
                let au = ensure_params(&au, &mut ps);
                if nal_ranges(&au).iter().any(|n| n.3 == 5) {
                    idr_sent += 1;
                }
                if has_peer(&node) {
                    node.send_h264(&au);
                    sent += 1;
                    sent_bytes += au.len() as u64;
                }
            }
        }
        deadline += frame_dur;
        // 落后超过一帧才重排，否则保持绝对节拍
        if deadline + frame_dur < Instant::now() {
            deadline = Instant::now();
        }
        if stat_t.elapsed().as_secs_f64() >= 2.0 {
            let secs = stat_t.elapsed().as_secs_f64();
            println!(
                "[agent] h264-native fps≈{:.1} au={} idr={} {:.0} KB/s acquired={:.0}/s peer={}",
                sent as f64 / secs,
                sent,
                idr_sent,
                sent_bytes as f64 / secs / 1024.0,
                acquired as f64 / secs,
                has_peer(&node)
            );
            sent = 0;
            sent_bytes = 0;
            acquired = 0;
            idr_sent = 0;
            stat_t = Instant::now();
        }
    }
}
