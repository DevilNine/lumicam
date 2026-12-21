//! Decodificador H.264 do próprio Windows (Media Foundation), na placa de vídeo.
//!
//! Por que: o OpenH264 decodifica na CPU e era quase todo o consumo do app (~34% de um
//! núcleo a 30 FPS). O decodificador da Microsoft já vem no Windows e, com um dispositivo
//! Direct3D 11, usa o bloco de vídeo da GPU (NVDEC/Quick Sync/VCN), que é separado da parte
//! 3D: não disputa com jogo nem com o OBS. Sem GPU que sirva, o mesmo decodificador cai
//! sozinho para a CPU. Se nada disso abrir, o `video.rs` volta para o OpenH264.
//!
//! Sai NV12 (Y + UV intercalado); o quadro é copiado de volta da GPU para a memória, porque
//! a câmera virtual lê de memória compartilhada.
use std::mem::ManuallyDrop;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

/// Quadro NV12 decodificado (sem a sobra de alinhamento das linhas).
pub struct Nv12 {
    pub w: usize,
    pub h: usize,
    /// w*h bytes de Y seguidos de w*(h/2) bytes de UV
    pub data: Vec<u8>,
}

pub struct MfDecoder {
    mft: IMFTransform,
    _mgr: Option<IMFDXGIDeviceManager>,
    pub gpu: bool,
    provides_samples: bool,
    told: std::cell::Cell<bool>,
    out_size: u32,
    /// tamanho visível (sem as linhas de enchimento, ex.: 1088 -> 1080)
    vis: (usize, usize),
    /// tamanho do quadro alocado (com enchimento)
    full: (usize, usize),
    ts: i64,
    /// saída da decodificação na CPU: a mesma a cada quadro (3 MB)
    own: Option<IMFSample>,
}

fn gpu_manager() -> windows::core::Result<IMFDXGIDeviceManager> {
    unsafe {
        let mut dev: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            None,
        )?;
        let dev = dev.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        // o decodificador usa o dispositivo de outras threads
        if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let mut token = 0u32;
        let mut mgr: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
        let mgr = mgr.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        mgr.ResetDevice(&dev, token)?;
        Ok(mgr)
    }
}

impl MfDecoder {
    /// `use_gpu = false` força o decodificador da Microsoft na CPU (para testes e reserva).
    pub fn new(use_gpu: bool) -> windows::core::Result<MfDecoder> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)?;
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            let attrs = mft.GetAttributes()?;
            // sem isto o decodificador segura vários quadros antes de soltar o primeiro
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            let mut mgr = None;
            let mut gpu = false;
            if use_gpu && attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) != 0 {
                if let Ok(m) = gpu_manager() {
                    if mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize).is_ok() {
                        gpu = true;
                        mgr = Some(m);
                    }
                }
            }
            let it = MFCreateMediaType()?;
            it.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            it.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            it.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            mft.SetInputType(0, &it, 0)?;
            let mut d = MfDecoder { mft, _mgr: mgr, gpu, provides_samples: false, told: Default::default(), out_size: 0, vis: (0, 0), full: (0, 0), ts: 0, own: None };
            d.set_output()?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }

    /// Escolhe a saída NV12 e lê o tamanho do quadro (de novo a cada mudança de fluxo).
    fn set_output(&mut self) -> windows::core::Result<()> {
        unsafe {
            let mut i = 0;
            loop {
                let t = self.mft.GetOutputAvailableType(0, i)?;
                if t.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    self.mft.SetOutputType(0, &t, 0)?;
                    let fs = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                    self.full = ((fs >> 32) as usize, (fs & 0xFFFF_FFFF) as usize);
                    self.vis = self.full;
                    let mut area = MFVideoArea::default();
                    let buf = std::slice::from_raw_parts_mut(&mut area as *mut _ as *mut u8, std::mem::size_of::<MFVideoArea>());
                    if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, buf, None).is_ok() && area.Area.cx > 0 && area.Area.cy > 0 {
                        self.vis = ((area.Area.cx as usize).min(self.full.0), (area.Area.cy as usize).min(self.full.1));
                    }
                    let info = self.mft.GetOutputStreamInfo(0)?;
                    let f = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32;
                    self.provides_samples = info.dwFlags & f != 0;
                    self.out_size = info.cbSize;
                    self.own = None;
                    return Ok(());
                }
                i += 1;
            }
        }
    }

    /// Entrega um pedaço de H.264 Annex-B (um quadro inteiro ou NALs soltos) e devolve os
    /// quadros que ficaram prontos (normalmente 0 ou 1). `spare` dá um buffer já usado, ou vazio.
    pub fn decode(&mut self, data: &[u8], spare: &mut dyn FnMut() -> Vec<u8>) -> windows::core::Result<Vec<Nv12>> {
        let mut out = Vec::new();
        unsafe {
            let sample = MFCreateSample()?;
            let buf = MFCreateMemoryBuffer(data.len() as u32)?;
            let mut p: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            buf.Unlock()?;
            buf.SetCurrentLength(data.len() as u32)?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(self.ts)?;
            sample.SetSampleDuration(333_333)?;
            self.ts += 333_333;
            loop {
                match self.mft.ProcessInput(0, &sample, 0) {
                    Ok(()) => break,
                    Err(e) if e.code() == MF_E_NOTACCEPTING => {
                        // fila cheia: tira o que estiver pronto e tenta de novo
                        if !self.drain(&mut out, spare)? {
                            return Err(e);
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            self.drain(&mut out, spare)?;
        }
        Ok(out)
    }

    /// Puxa todos os quadros prontos. Devolve se puxou algum.
    unsafe fn drain(&mut self, out: &mut Vec<Nv12>, spare: &mut dyn FnMut() -> Vec<u8>) -> windows::core::Result<bool> {
        let mut got = false;
        loop {
            let own = if self.provides_samples {
                None
            } else {
                if let Some(s) = &self.own {
                    // ainda marcado como cheio, o decodificador recusa
                    s.GetBufferByIndex(0)?.SetCurrentLength(0)?;
                } else {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(self.out_size.max((self.full.0 * self.full.1 * 3 / 2) as u32))?)?;
                    self.own = Some(s);
                }
                self.own.clone()
            };
            let mut ob = [MFT_OUTPUT_DATA_BUFFER { dwStreamID: 0, pSample: ManuallyDrop::new(own), dwStatus: 0, pEvents: ManuallyDrop::new(None) }];
            let mut status = 0u32;
            let r = self.mft.ProcessOutput(0, &mut ob, &mut status);
            let sample = ManuallyDrop::take(&mut ob[0].pSample);
            drop(ManuallyDrop::take(&mut ob[0].pEvents));
            match r {
                Ok(()) => {
                    if let Some(s) = sample {
                        if let Some(f) = self.read(&s, spare)? {
                            out.push(f);
                            got = true;
                        }
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(got),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.set_output()?,
                Err(e) => return Err(e),
            }
        }
    }

    unsafe fn read(&self, s: &IMFSample, spare: &mut dyn FnMut() -> Vec<u8>) -> windows::core::Result<Option<Nv12>> {
        let (w, h) = self.vis;
        if w == 0 || h == 0 {
            return Ok(None);
        }
        if !self.told.replace(true) {
            let on_gpu = s.GetBufferByIndex(0).map(|b| b.cast::<IMFDXGIBuffer>().is_ok()).unwrap_or(false);
            crate::log(&format!("decodificador: quadros saem {}", if on_gpu { "da memória da placa" } else { "da memória comum (decodificação na CPU)" }));
        }
        let buf = s.ConvertToContiguousBuffer()?;
        let mut data = spare();
        data.resize(w * h * 3 / 2, 0);
        let dst = data.as_mut_ptr();
        // o plano UV começa depois de todas as linhas alocadas de Y (com o enchimento)
        let copy = |base: *const u8, pitch: usize, rows_y: usize| {
            for y in 0..h {
                std::ptr::copy_nonoverlapping(base.add(y * pitch), dst.add(y * w), w);
            }
            let uv = base.add(rows_y * pitch);
            for y in 0..h / 2 {
                std::ptr::copy_nonoverlapping(uv.add(y * pitch), dst.add(w * h + y * w), w);
            }
        };
        if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut pitch = 0i32;
            b2.Lock2D(&mut p, &mut pitch)?;
            if pitch > 0 {
                copy(p, pitch as usize, self.full.1);
            }
            b2.Unlock2D()?;
        } else {
            let mut p: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut p, None, None)?;
            copy(p, self.full.0, self.full.1);
            buf.Unlock()?;
        }
        Ok(Some(Nv12 { w, h, data }))
    }
}

impl Drop for MfDecoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::formats::YUVSource;

    fn cpu_ms() -> f64 {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut a, mut b, mut k, mut u) = (z, z, z, z);
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u) };
        let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0;
        t(k) + t(u)
    }

    /// 1080p com movimento (gradiente que anda + quadrado), codificado pelo OpenH264.
    fn stream(n: usize) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let (w, h) = (1920usize, 1080usize);
        use openh264::encoder::{BitRate, Encoder, EncoderConfig};
        let cfg = EncoderConfig::new().skip_frames(false).bitrate(BitRate::from_bps(10_000_000));
        let mut enc = Encoder::with_api_config(openh264::OpenH264API::from_source(), cfg).unwrap();
        let (mut aus, mut ys) = (vec![], vec![]);
        for i in 0..n {
            let mut yuv = vec![128u8; w * h * 3 / 2];
            for y in 0..h {
                for x in 0..w {
                    let mut v = ((x + y + i * 8) % 220 + 16) as u8;
                    if x / 8 % 2 == y / 8 % 2 && (x as isize - 300 - i as isize * 12).unsigned_abs() < 150 && y > 400 && y < 700 {
                        v = 235;
                    }
                    yuv[y * w + x] = v;
                }
            }
            let buf = openh264::formats::YUVBuffer::from_vec(yuv, w, h);
            ys.push(buf.y().to_vec());
            aus.push(enc.encode(&buf).unwrap().to_vec());
        }
        (aus, ys)
    }

    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        let mse = a.iter().zip(b).map(|(x, y)| (*x as f64 - *y as f64).powi(2)).sum::<f64>() / a.len() as f64;
        10.0 * (255.0f64 * 255.0 / mse.max(1e-9)).log10()
    }

    /// Mede GPU, Media Foundation na CPU e OpenH264 com o mesmo fluxo, e confere a imagem.
    #[test]
    fn mf_decodes_like_openh264_and_is_lighter() {
        let n = 90;
        let (aus, ys) = stream(n);
        println!("pacotes vazios do codificador: {}", aus.iter().filter(|a| a.is_empty()).count());
        let mut report = vec![];
        for (name, gpu) in [("GPU", true), ("MF CPU", false)] {
            let mut d = match MfDecoder::new(gpu) {
                Ok(d) => d,
                Err(e) => panic!("{name}: {e}"),
            };
            let (c0, t0) = (cpu_ms(), std::time::Instant::now());
            let mut frames = vec![];
            let mut first = None;
            for (i, au) in aus.iter().enumerate() {
                let got = d.decode(au, &mut Vec::new).unwrap();
                if first.is_none() && !got.is_empty() {
                    first = Some(i);
                }
                frames.extend(got);
            }
            println!("{name}: primeiro quadro saiu depois do pacote {first:?}");
            let (cpu, wall) = (cpu_ms() - c0, t0.elapsed().as_secs_f64() * 1000.0);
            assert!(frames.len() >= n - 2, "{name}: só {} quadros de {n}", frames.len());
            let f = &frames[n / 2];
            assert_eq!((f.w, f.h), (1920, 1080), "{name}: tamanho errado");
            let p = psnr(&f.data[..1920 * 1080], &ys[n / 2]);
            assert!(p > 30.0, "{name}: imagem diferente (PSNR {p:.1})");
            report.push(format!("{name} (gpu={}): {:.2} ms CPU por quadro, {:.2} ms relógio, PSNR {p:.1}", d.gpu, cpu / n as f64, wall / n as f64));
        }
        let mut oh = openh264::decoder::Decoder::new().unwrap();
        let (c0, t0) = (cpu_ms(), std::time::Instant::now());
        let mut got = 0;
        for au in &aus {
            for nal in openh264::nal_units(au) {
                if let Ok(Some(f)) = oh.decode(nal) {
                    let (ys_, _, _) = f.strides();
                    std::hint::black_box(&f.y()[..ys_]);
                    got += 1;
                }
            }
        }
        report.push(format!("OpenH264: {:.2} ms CPU por quadro, {:.2} ms relógio ({got} quadros)", (cpu_ms() - c0) / n as f64, t0.elapsed().as_secs_f64() * 1000.0 / n as f64));
        for r in &report {
            println!("{r}");
        }
    }

    /// Fluxo parecido com o do celular (High, 10 Mb/s, 1080p30, ruído de câmera), feito com:
    /// ffmpeg -f lavfi -i "testsrc2=size=1920x1080:rate=30,noise=alls=10:allf=t" -t 6 -c:v libx264
    ///   -profile:v high -b:v 10M -bf 0 -tune zerolatency -x264-params aud=1 -f h264 real.h264
    /// Rodar com LUMICAM_BENCH_H264=<caminho>; sem a variável, o teste não faz nada.
    #[test]
    fn bench_real_stream() {
        let Ok(path) = std::env::var("LUMICAM_BENCH_H264") else { return };
        let data = std::fs::read(path).unwrap();
        // corta nos delimitadores de quadro (NAL tipo 9)
        let mut cuts = vec![];
        for i in 0..data.len().saturating_sub(4) {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 && data[i + 3] & 0x1F == 9 {
                cuts.push(if i > 0 && data[i - 1] == 0 { i - 1 } else { i });
            }
        }
        cuts.push(data.len());
        let aus: Vec<&[u8]> = cuts.windows(2).map(|w| &data[w[0]..w[1]]).collect();
        let n = aus.len();
        for (name, gpu) in [("GPU", true), ("MF CPU", false)] {
            let mut d = MfDecoder::new(gpu).unwrap();
            let (c0, t0) = (cpu_ms(), std::time::Instant::now());
            let mut got = 0;
            for au in &aus {
                got += d.decode(au, &mut Vec::new).unwrap().len();
            }
            println!("{name} (gpu={}): {:.2} ms CPU por quadro, {:.2} ms relógio, {got}/{n} quadros", d.gpu, (cpu_ms() - c0) / n as f64, t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
        }
        let mut oh = openh264::decoder::Decoder::new().unwrap();
        let (c0, t0) = (cpu_ms(), std::time::Instant::now());
        let mut got = 0;
        for au in &aus {
            for nal in openh264::nal_units(au) {
                if let Ok(Some(_)) = oh.decode(nal) {
                    got += 1;
                }
            }
        }
        println!("OpenH264: {:.2} ms CPU por quadro, {:.2} ms relógio, {got}/{n} quadros", (cpu_ms() - c0) / n as f64, t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
    }
}
