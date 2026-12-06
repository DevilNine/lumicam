//! Câmera (NDK Camera2) ligada direto no codificador H.264 de hardware (AMediaCodec com
//! superfície de entrada). Os quadros vão da câmera para o codificador na GPU/ISP, sem passar
//! pela CPU: só os pacotes H.264 prontos chegam ao Rust.
#![allow(non_camel_case_types, dead_code)]

use lumicam_proto::{CamInfo, LiveCfg, StreamCfg, VF_CONFIG, VF_KEY};
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

// ---- tipos opacos ---------------------------------------------------------------------
#[repr(C)] pub struct ACameraManager { _p: [u8; 0] }
#[repr(C)] pub struct ACameraMetadata { _p: [u8; 0] }
#[repr(C)] pub struct ACameraDevice { _p: [u8; 0] }
#[repr(C)] pub struct ACaptureRequest { _p: [u8; 0] }
#[repr(C)] pub struct ACameraOutputTarget { _p: [u8; 0] }
#[repr(C)] pub struct ACaptureSessionOutputContainer { _p: [u8; 0] }
#[repr(C)] pub struct ACaptureSessionOutput { _p: [u8; 0] }
#[repr(C)] pub struct ACameraCaptureSession { _p: [u8; 0] }
#[repr(C)] pub struct ANativeWindow { _p: [u8; 0] }
#[repr(C)] pub struct AMediaCodec { _p: [u8; 0] }
#[repr(C)] pub struct AMediaFormat { _p: [u8; 0] }

#[repr(C)]
struct ACameraIdList {
    num_cameras: i32,
    camera_ids: *const *const c_char,
}

#[repr(C)]
struct ConstEntry {
    tag: u32,
    type_: u8,
    count: u32,
    data: *const c_void,
}

#[repr(C)]
struct DeviceCallbacks {
    context: *mut c_void,
    on_disconnected: extern "C" fn(*mut c_void, *mut ACameraDevice),
    on_error: extern "C" fn(*mut c_void, *mut ACameraDevice, i32),
}

#[repr(C)]
struct SessionCallbacks {
    context: *mut c_void,
    on_closed: extern "C" fn(*mut c_void, *mut ACameraCaptureSession),
    on_ready: extern "C" fn(*mut c_void, *mut ACameraCaptureSession),
    on_active: extern "C" fn(*mut c_void, *mut ACameraCaptureSession),
}

#[repr(C)]
struct BufferInfo {
    offset: i32,
    size: i32,
    presentation_time_us: i64,
    flags: u32,
}

#[link(name = "camera2ndk")]
extern "C" {
    fn ACameraManager_create() -> *mut ACameraManager;
    fn ACameraManager_delete(m: *mut ACameraManager);
    fn ACameraManager_getCameraIdList(m: *mut ACameraManager, out: *mut *mut ACameraIdList) -> i32;
    fn ACameraManager_deleteCameraIdList(l: *mut ACameraIdList);
    fn ACameraManager_getCameraCharacteristics(m: *mut ACameraManager, id: *const c_char, out: *mut *mut ACameraMetadata) -> i32;
    fn ACameraMetadata_getConstEntry(meta: *const ACameraMetadata, tag: u32, entry: *mut ConstEntry) -> i32;
    fn ACameraMetadata_free(meta: *mut ACameraMetadata);
    fn ACameraManager_openCamera(m: *mut ACameraManager, id: *const c_char, cb: *mut DeviceCallbacks, dev: *mut *mut ACameraDevice) -> i32;
    fn ACameraDevice_close(d: *mut ACameraDevice) -> i32;
    fn ACameraDevice_createCaptureRequest(d: *const ACameraDevice, template: i32, req: *mut *mut ACaptureRequest) -> i32;
    fn ACaptureRequest_free(r: *mut ACaptureRequest);
    fn ACaptureRequest_addTarget(r: *mut ACaptureRequest, t: *const ACameraOutputTarget) -> i32;
    fn ACaptureRequest_setEntry_i32(r: *mut ACaptureRequest, tag: u32, count: u32, data: *const i32) -> i32;
    fn ACaptureRequest_setEntry_u8(r: *mut ACaptureRequest, tag: u32, count: u32, data: *const u8) -> i32;
    fn ACaptureRequest_setEntry_float(r: *mut ACaptureRequest, tag: u32, count: u32, data: *const f32) -> i32;
    fn ACameraOutputTarget_create(w: *mut ANativeWindow, out: *mut *mut ACameraOutputTarget) -> i32;
    fn ACameraOutputTarget_free(t: *mut ACameraOutputTarget);
    fn ACaptureSessionOutputContainer_create(out: *mut *mut ACaptureSessionOutputContainer) -> i32;
    fn ACaptureSessionOutputContainer_free(c: *mut ACaptureSessionOutputContainer);
    fn ACaptureSessionOutput_create(w: *mut ANativeWindow, out: *mut *mut ACaptureSessionOutput) -> i32;
    fn ACaptureSessionOutput_free(o: *mut ACaptureSessionOutput);
    fn ACaptureSessionOutputContainer_add(c: *mut ACaptureSessionOutputContainer, o: *const ACaptureSessionOutput) -> i32;
    fn ACameraDevice_createCaptureSession(d: *mut ACameraDevice, c: *const ACaptureSessionOutputContainer, cb: *const SessionCallbacks, s: *mut *mut ACameraCaptureSession) -> i32;
    fn ACameraCaptureSession_close(s: *mut ACameraCaptureSession);
    fn ACameraCaptureSession_stopRepeating(s: *mut ACameraCaptureSession) -> i32;
    fn ACameraCaptureSession_setRepeatingRequest(s: *mut ACameraCaptureSession, cb: *mut c_void, n: i32, reqs: *mut *mut ACaptureRequest, seq: *mut i32) -> i32;
}

#[link(name = "mediandk")]
extern "C" {
    fn AMediaCodec_createEncoderByType(mime: *const c_char) -> *mut AMediaCodec;
    fn AMediaCodec_configure(c: *mut AMediaCodec, f: *const AMediaFormat, s: *mut ANativeWindow, crypto: *mut c_void, flags: u32) -> i32;
    fn AMediaCodec_createInputSurface(c: *mut AMediaCodec, w: *mut *mut ANativeWindow) -> i32;
    fn AMediaCodec_start(c: *mut AMediaCodec) -> i32;
    fn AMediaCodec_stop(c: *mut AMediaCodec) -> i32;
    fn AMediaCodec_delete(c: *mut AMediaCodec) -> i32;
    fn AMediaCodec_dequeueOutputBuffer(c: *mut AMediaCodec, info: *mut BufferInfo, timeout_us: i64) -> isize;
    fn AMediaCodec_getOutputBuffer(c: *mut AMediaCodec, idx: usize, out_size: *mut usize) -> *mut u8;
    fn AMediaCodec_releaseOutputBuffer(c: *mut AMediaCodec, idx: usize, render: bool) -> i32;
    fn AMediaCodec_setParameters(c: *mut AMediaCodec, p: *const AMediaFormat) -> i32;
    fn AMediaCodec_signalEndOfInputStream(c: *mut AMediaCodec) -> i32;
    fn AMediaFormat_new() -> *mut AMediaFormat;
    fn AMediaFormat_delete(f: *mut AMediaFormat) -> i32;
    fn AMediaFormat_setString(f: *mut AMediaFormat, name: *const c_char, v: *const c_char);
    fn AMediaFormat_setInt32(f: *mut AMediaFormat, name: *const c_char, v: i32);
}

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_release(w: *mut ANativeWindow);
}

// ---- etiquetas de metadados (conferidas no NdkCameraMetadataTags.h e no dumpsys) --------
const LENS_FACING: u32 = 0x80005;
const SENSOR_ORIENTATION: u32 = 0xE000E;
const AE_FPS_RANGES: u32 = 0x10014;
const AE_COMP_RANGE: u32 = 0x10015;
const AE_COMP_STEP: u32 = 0x10016;
const AF_MODES: u32 = 0x10017;
const ZOOM_RATIO_RANGE: u32 = 0x1002E;
const FLASH_AVAILABLE: u32 = 0x50000;
const MAX_DIGITAL_ZOOM: u32 = 0xD0004;
const STREAM_CONFIGS: u32 = 0xD000A;
const ACTIVE_ARRAY: u32 = 0xF0000;
// pedidos
const REQ_AE_COMP: u32 = 0x10001;
const REQ_AE_FPS: u32 = 0x10005;
const REQ_AF_MODE: u32 = 0x10007;
const REQ_VSTAB: u32 = 0x10011;
const REQ_ZOOM_RATIO: u32 = 0x1002F;
const REQ_FLASH_MODE: u32 = 0x40002;
const REQ_CROP: u32 = 0xD0000;
// valores conferidos no NdkCameraMetadataTags.h do NDK 28
const SCENE_MODES: u32 = 0x10019; // ACAMERA_CONTROL_AVAILABLE_SCENE_MODES
const VSTAB_MODES: u32 = 0x1001A; // ACAMERA_CONTROL_AVAILABLE_VIDEO_STABILIZATION_MODES
const EXT_SCENE_MAX_SIZES: u32 = 0x1002B; // ACAMERA_CONTROL_AVAILABLE_EXTENDED_SCENE_MODE_MAX_SIZES
const AUTOFRAMING_AVAILABLE: u32 = 0x10038; // ACAMERA_CONTROL_AUTOFRAMING_AVAILABLE (Android 14)
const OIS_MODES: u32 = 0x90003; // ACAMERA_LENS_INFO_AVAILABLE_OPTICAL_STABILIZATION
const REQ_CONTROL_MODE: u32 = 0x1000F;
const REQ_SCENE_MODE: u32 = 0x10010;
const REQ_EXT_SCENE: u32 = 0x1002D;
const REQ_AUTOFRAMING: u32 = 0x10037;
const REQ_OIS: u32 = 0x80004;
const CONTROL_AUTO: u8 = 1;
const CONTROL_SCENE: u8 = 2;
const CONTROL_EXT_SCENE: u8 = 4;
const SCENE_FACE_PRIORITY: u8 = 1;
const EXT_BOKEH_CONTINUOUS: u8 = 2;

const FMT_PRIVATE: i32 = 0x22;
const TEMPLATE_RECORD: i32 = 3;
const AF_CONTINUOUS_VIDEO: u8 = 3;
const COLOR_FORMAT_SURFACE: i32 = 0x7F00_0789;

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

unsafe fn entry(meta: *const ACameraMetadata, tag: u32) -> Option<ConstEntry> {
    let mut e = ConstEntry { tag: 0, type_: 0, count: 0, data: std::ptr::null() };
    if ACameraMetadata_getConstEntry(meta, tag, &mut e) == 0 && e.count > 0 && !e.data.is_null() {
        Some(e)
    } else {
        None
    }
}

unsafe fn i32s(meta: *const ACameraMetadata, tag: u32) -> Vec<i32> {
    entry(meta, tag)
        .map(|e| std::slice::from_raw_parts(e.data as *const i32, e.count as usize).to_vec())
        .unwrap_or_default()
}
unsafe fn u8s(meta: *const ACameraMetadata, tag: u32) -> Vec<u8> {
    entry(meta, tag)
        .map(|e| std::slice::from_raw_parts(e.data as *const u8, e.count as usize).to_vec())
        .unwrap_or_default()
}
unsafe fn f32s(meta: *const ACameraMetadata, tag: u32) -> Vec<f32> {
    entry(meta, tag)
        .map(|e| std::slice::from_raw_parts(e.data as *const f32, e.count as usize).to_vec())
        .unwrap_or_default()
}

/// Dados extras de cada câmera que o celular precisa (não vão para o PC).
#[derive(Clone, Default)]
pub struct CamExtra {
    pub active: [i32; 4],
    pub has_zoom_ratio: bool,
    pub af_video: bool,
    /// modo de cena "prioridade de rosto"
    pub face_scene: bool,
    pub autoframing: bool,
    pub ois: bool,
    pub eis: bool,
    /// desfoque contínuo do fabricante, até este tamanho de vídeo (0 = não tem)
    pub bokeh_max: (i32, i32),
}

/// Lista as câmeras e o que cada uma suporta. Não precisa da permissão de câmera.
pub fn query_cameras() -> Vec<(CamInfo, CamExtra)> {
    let mut out = Vec::new();
    unsafe {
        let mgr = ACameraManager_create();
        if mgr.is_null() {
            return out;
        }
        let mut list: *mut ACameraIdList = std::ptr::null_mut();
        if ACameraManager_getCameraIdList(mgr, &mut list) == 0 && !list.is_null() {
            let l = &*list;
            for i in 0..l.num_cameras as usize {
                let idp = *l.camera_ids.add(i);
                let id = CStr::from_ptr(idp).to_string_lossy().into_owned();
                let mut meta: *mut ACameraMetadata = std::ptr::null_mut();
                if ACameraManager_getCameraCharacteristics(mgr, idp, &mut meta) != 0 || meta.is_null() {
                    continue;
                }
                let facing = match u8s(meta, LENS_FACING).first() {
                    Some(0) => "front",
                    Some(1) => "back",
                    _ => "external",
                };
                let orientation = i32s(meta, SENSOR_ORIENTATION).first().copied().unwrap_or(0);
                let mut sizes: Vec<(u32, u32)> = i32s(meta, STREAM_CONFIGS)
                    .chunks_exact(4)
                    .filter(|c| c[0] == FMT_PRIVATE && c[3] == 0)
                    .map(|c| (c[1] as u32, c[2] as u32))
                    .filter(|&(w, h)| w <= 3840 && h <= 2160 && w >= 640)
                    .collect();
                sizes.sort_by(|a, b| (b.0 * b.1).cmp(&(a.0 * a.1)));
                sizes.dedup();
                let fps: Vec<(i32, i32)> = i32s(meta, AE_FPS_RANGES).chunks_exact(2).map(|c| (c[0], c[1])).collect();
                let zr = f32s(meta, ZOOM_RATIO_RANGE);
                let max_zoom = if zr.len() == 2 {
                    zr[1]
                } else {
                    f32s(meta, MAX_DIGITAL_ZOOM).first().copied().unwrap_or(1.0)
                };
                let ev = i32s(meta, AE_COMP_RANGE);
                let step = i32s(meta, AE_COMP_STEP);
                let ev_step = if step.len() == 2 && step[1] != 0 { step[0] as f32 / step[1] as f32 } else { 0.0 };
                let flash = u8s(meta, FLASH_AVAILABLE).first().copied().unwrap_or(0) == 1;
                let a = i32s(meta, ACTIVE_ARRAY);
                let bokeh_max = i32s(meta, EXT_SCENE_MAX_SIZES)
                    .chunks_exact(3)
                    .find(|c| c[0] == EXT_BOKEH_CONTINUOUS as i32)
                    .map(|c| (c[1], c[2]))
                    .unwrap_or((0, 0));
                let extra = CamExtra {
                    active: if a.len() == 4 { [a[0], a[1], a[2], a[3]] } else { [0; 4] },
                    has_zoom_ratio: zr.len() == 2,
                    af_video: u8s(meta, AF_MODES).contains(&AF_CONTINUOUS_VIDEO),
                    face_scene: u8s(meta, SCENE_MODES).contains(&SCENE_FACE_PRIORITY),
                    autoframing: u8s(meta, AUTOFRAMING_AVAILABLE).first() == Some(&1),
                    ois: u8s(meta, OIS_MODES).contains(&1),
                    eis: u8s(meta, VSTAB_MODES).contains(&1),
                    bokeh_max,
                };
                out.push((
                    CamInfo {
                        id,
                        facing: facing.into(),
                        orientation,
                        sizes,
                        fps,
                        max_zoom: max_zoom.clamp(1.0, 10.0),
                        ev_min: ev.first().copied().unwrap_or(0),
                        ev_max: ev.get(1).copied().unwrap_or(0),
                        ev_step,
                        flash,
                        face: extra.face_scene,
                        framing: extra.autoframing,
                        stabilize: extra.ois || extra.eis,
                        // 1080p ou mais (o tamanho real é conferido ao começar)
                        bokeh: extra.bokeh_max.0 * extra.bokeh_max.1 >= 1920 * 1080,
                    },
                    extra,
                ));
                ACameraMetadata_free(meta);
            }
            ACameraManager_deleteCameraIdList(list);
        }
        ACameraManager_delete(mgr);
    }
    out
}

// ---- callbacks (só registram no log; o fim da conexão é detectado pela rede) -----------
pub static CAMERA_ERROR: AtomicBool = AtomicBool::new(false);

extern "C" fn dev_disconnected(_c: *mut c_void, _d: *mut ACameraDevice) {
    log::warn!("câmera desconectada (outro app pegou a câmera?)");
    CAMERA_ERROR.store(true, Ordering::SeqCst);
}
extern "C" fn dev_error(_c: *mut c_void, _d: *mut ACameraDevice, e: i32) {
    log::error!("erro na câmera: {e}");
    CAMERA_ERROR.store(true, Ordering::SeqCst);
}
extern "C" fn ses_closed(_c: *mut c_void, _s: *mut ACameraCaptureSession) {
    log::info!("sessão de captura fechada");
}
extern "C" fn ses_ready(_c: *mut c_void, _s: *mut ACameraCaptureSession) {}
extern "C" fn ses_active(_c: *mut c_void, _s: *mut ACameraCaptureSession) {
    log::info!("sessão de captura ativa");
}

/// Recebe (flags, pts_us, dados H.264). Devolve false para parar.
pub type Sink = Box<dyn FnMut(u8, u64, &[u8]) -> bool + Send>;

/// Pedidos ao codificador vindos de outras threads (rede e controle de congestionamento).
/// O laço do codificador aplica os dois no próximo pacote (no máximo ~33 ms depois).
#[derive(Default)]
pub struct EncCtl {
    /// pedir um quadro-chave (IDR) agora
    pub want_key: AtomicBool,
    /// taxa que o codificador deve usar agora (o controle adaptativo baixa e sobe)
    pub bitrate: AtomicU32,
    /// taxa escolhida pela pessoa no PC (o teto do controle adaptativo)
    pub target: AtomicU32,
}

unsafe fn codec_bitrate(codec: *mut AMediaCodec, b: u32) {
    let f = AMediaFormat_new();
    AMediaFormat_setInt32(f, cs("video-bitrate").as_ptr(), b as i32);
    AMediaCodec_setParameters(codec, f);
    AMediaFormat_delete(f);
}

unsafe fn codec_keyframe(codec: *mut AMediaCodec) {
    let f = AMediaFormat_new();
    AMediaFormat_setInt32(f, cs("request-sync").as_ptr(), 0);
    AMediaCodec_setParameters(codec, f);
    AMediaFormat_delete(f);
}

struct Raw {
    mgr: *mut ACameraManager,
    device: *mut ACameraDevice,
    codec: *mut AMediaCodec,
    window: *mut ANativeWindow,
    container: *mut ACaptureSessionOutputContainer,
    output: *mut ACaptureSessionOutput,
    target: *mut ACameraOutputTarget,
    request: *mut ACaptureRequest,
    session: *mut ACameraCaptureSession,
}
unsafe impl Send for Raw {}

pub struct CamStream {
    raw: Mutex<Raw>,
    _dev_cb: Box<DeviceCallbacks>,
    _ses_cb: Box<SessionCallbacks>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    extra: CamExtra,
    live: Mutex<LiveCfg>,
    pub cfg: StreamCfg,
    pub enc_fps: Arc<AtomicU32>,
    pub ctl: Arc<EncCtl>,
}

// Os callbacks só guardam ponteiros nulos de contexto e o resto fica atrás do Mutex.
unsafe impl Send for CamStream {}
unsafe impl Sync for CamStream {}

fn pick_size(info: &CamInfo, w: u32, h: u32) -> (u32, u32) {
    if info.sizes.contains(&(w, h)) {
        return (w, h);
    }
    // a maior 16:9 que não passe do pedido; senão, a menor disponível
    let want = w * h;
    info.sizes
        .iter()
        .filter(|(a, b)| a * 9 == b * 16 && a * b <= want)
        .max_by_key(|(a, b)| a * b)
        .or_else(|| info.sizes.iter().min_by_key(|(a, b)| (a * b).abs_diff(want)))
        .copied()
        .unwrap_or((1280, 720))
}

fn pick_fps(info: &CamInfo, fps: u32) -> (i32, i32) {
    let f = fps as i32;
    if info.fps.contains(&(f, f)) {
        return (f, f);
    }
    info.fps
        .iter()
        .filter(|r| r.1 <= f)
        .max_by_key(|r| (r.1, r.0))
        .copied()
        .unwrap_or((15, 30))
}

unsafe fn make_codec(w: u32, h: u32, fps: u32, bitrate: u32, high_profile: bool) -> Result<*mut AMediaCodec, String> {
    let codec = AMediaCodec_createEncoderByType(cs("video/avc").as_ptr());
    if codec.is_null() {
        return Err("sem codificador H.264".into());
    }
    let f = AMediaFormat_new();
    AMediaFormat_setString(f, cs("mime").as_ptr(), cs("video/avc").as_ptr());
    let set = |k: &str, v: i32| AMediaFormat_setInt32(f, cs(k).as_ptr(), v);
    set("width", w as i32);
    set("height", h as i32);
    set("bitrate", bitrate as i32);
    set("frame-rate", fps as i32);
    set("i-frame-interval", 2);
    set("color-format", COLOR_FORMAT_SURFACE);
    set("bitrate-mode", 1); // VBR: menos bits em cena parada = menos rádio Wi-Fi ligado
    set("latency", 1);
    set("priority", 0);
    set("max-bframes", 0);
    set("prepend-sps-pps-to-idr-frames", 1);
    if high_profile {
        // Baseline: o openh264 do PC falhou em ~85% dos quadros High e Main do codificador
        // MediaTek (ffmpeg decodifica os mesmos quadros sem erro)
        set("profile", 1);
        set("level", 0x800); // 4.0: 1080p30
    }
    let r = AMediaCodec_configure(codec, f, std::ptr::null_mut(), std::ptr::null_mut(), 1);
    AMediaFormat_delete(f);
    if r != 0 {
        AMediaCodec_delete(codec);
        return Err(format!("configurar codificador falhou ({r})"));
    }
    Ok(codec)
}

impl CamStream {
    pub fn start(cfg: &StreamCfg, cams: &[(CamInfo, CamExtra)], live: LiveCfg, ctl: Arc<EncCtl>, mut sink: Sink) -> Result<CamStream, String> {
        let (info, extra) = cams
            .iter()
            .find(|(c, _)| c.id == cfg.camera)
            .or_else(|| cams.first())
            .ok_or("nenhuma câmera encontrada")?
            .clone();
        let (w, h) = pick_size(&info, cfg.width, cfg.height);
        let (flo, fhi) = pick_fps(&info, cfg.fps);
        let bitrate = cfg.bitrate.clamp(1_000_000, 40_000_000);
        ctl.target.store(bitrate, Ordering::Relaxed);
        ctl.bitrate.store(bitrate, Ordering::Relaxed);
        ctl.want_key.store(false, Ordering::Relaxed);
        log::info!("abrindo câmera {} {}x{} fps {}-{} {} bps", info.id, w, h, flo, fhi, bitrate);
        CAMERA_ERROR.store(false, Ordering::SeqCst);

        unsafe {
            let codec = match make_codec(w, h, fhi as u32, bitrate, true) {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("{e}; tentando sem perfil High");
                    make_codec(w, h, fhi as u32, bitrate, false)?
                }
            };
            let mut window: *mut ANativeWindow = std::ptr::null_mut();
            let r = AMediaCodec_createInputSurface(codec, &mut window);
            if r != 0 || window.is_null() {
                AMediaCodec_delete(codec);
                return Err(format!("superfície do codificador falhou ({r})"));
            }
            let r = AMediaCodec_start(codec);
            if r != 0 {
                ANativeWindow_release(window);
                AMediaCodec_delete(codec);
                return Err(format!("iniciar codificador falhou ({r})"));
            }

            let mut dev_cb = Box::new(DeviceCallbacks {
                context: std::ptr::null_mut(),
                on_disconnected: dev_disconnected,
                on_error: dev_error,
            });
            let ses_cb = Box::new(SessionCallbacks {
                context: std::ptr::null_mut(),
                on_closed: ses_closed,
                on_ready: ses_ready,
                on_active: ses_active,
            });

            let mut raw = Raw {
                mgr: ACameraManager_create(),
                device: std::ptr::null_mut(),
                codec,
                window,
                container: std::ptr::null_mut(),
                output: std::ptr::null_mut(),
                target: std::ptr::null_mut(),
                request: std::ptr::null_mut(),
                session: std::ptr::null_mut(),
            };
            let fail = |raw: &mut Raw, msg: String| -> Result<CamStream, String> {
                close_raw(raw);
                Err(msg)
            };
            let id = cs(&info.id);
            let r = ACameraManager_openCamera(raw.mgr, id.as_ptr(), &mut *dev_cb, &mut raw.device);
            if r != 0 || raw.device.is_null() {
                return fail(&mut raw, format!("abrir câmera falhou ({r}): permissão negada ou câmera em uso"));
            }
            if ACaptureSessionOutputContainer_create(&mut raw.container) != 0
                || ACaptureSessionOutput_create(window, &mut raw.output) != 0
                || ACaptureSessionOutputContainer_add(raw.container, raw.output) != 0
                || ACameraOutputTarget_create(window, &mut raw.target) != 0
                || ACameraDevice_createCaptureRequest(raw.device, TEMPLATE_RECORD, &mut raw.request) != 0
                || ACaptureRequest_addTarget(raw.request, raw.target) != 0
            {
                return fail(&mut raw, "montar pedido da câmera falhou".into());
            }
            let fps = [flo, fhi];
            ACaptureRequest_setEntry_i32(raw.request, REQ_AE_FPS, 2, fps.as_ptr());
            if extra.af_video {
                let af = [AF_CONTINUOUS_VIDEO];
                ACaptureRequest_setEntry_u8(raw.request, REQ_AF_MODE, 1, af.as_ptr());
            }
            let mut extra = extra.clone();
            // o desfoque do fabricante só vale se aguentar o tamanho pedido
            if extra.bokeh_max.0 < cfg.width as i32 || extra.bokeh_max.1 < cfg.height as i32 {
                extra.bokeh_max = (0, 0);
            }
            apply_live(raw.request, &extra, &live);

            let r = ACameraDevice_createCaptureSession(raw.device, raw.container, &*ses_cb, &mut raw.session);
            if r != 0 || raw.session.is_null() {
                return fail(&mut raw, format!("sessão da câmera falhou ({r})"));
            }
            let mut req = raw.request;
            let r = ACameraCaptureSession_setRepeatingRequest(raw.session, std::ptr::null_mut(), 1, &mut req, std::ptr::null_mut());
            if r != 0 {
                return fail(&mut raw, format!("iniciar captura falhou ({r})"));
            }

            // laço de saída do codificador
            let stop = Arc::new(AtomicBool::new(false));
            let enc_fps = Arc::new(AtomicU32::new(0));
            let codec_addr = codec as usize;
            let (stop2, fps2, ctl2) = (stop.clone(), enc_fps.clone(), ctl.clone());
            let thread = std::thread::Builder::new()
                .name("codificador".into())
                .spawn(move || {
                    let codec = codec_addr as *mut AMediaCodec;
                    let mut info = BufferInfo { offset: 0, size: 0, presentation_time_us: 0, flags: 0 };
                    let (mut n, mut t0) = (0u32, Instant::now());
                    let mut applied = bitrate;
                    while !stop2.load(Ordering::Relaxed) {
                        if ctl2.want_key.swap(false, Ordering::Relaxed) {
                            codec_keyframe(codec);
                        }
                        let want = ctl2.bitrate.load(Ordering::Relaxed);
                        if want != applied && want > 0 {
                            codec_bitrate(codec, want);
                            applied = want;
                        }
                        let idx = AMediaCodec_dequeueOutputBuffer(codec, &mut info, 100_000);
                        if idx < 0 {
                            continue;
                        }
                        let mut cap = 0usize;
                        let p = AMediaCodec_getOutputBuffer(codec, idx as usize, &mut cap);
                        let mut ok = true;
                        if !p.is_null() && info.size > 0 && (info.offset + info.size) as usize <= cap {
                            let data = std::slice::from_raw_parts(p.add(info.offset as usize), info.size as usize);
                            let mut fl = 0u8;
                            if info.flags & 1 != 0 { fl |= VF_KEY; }
                            if info.flags & 2 != 0 { fl |= VF_CONFIG; }
                            ok = sink(fl, info.presentation_time_us.max(0) as u64, data);
                            if fl & VF_CONFIG == 0 {
                                n += 1;
                            }
                        }
                        AMediaCodec_releaseOutputBuffer(codec, idx as usize, false);
                        if info.flags & 4 != 0 || !ok {
                            break;
                        }
                        let dt = t0.elapsed().as_secs_f32();
                        if dt >= 2.0 {
                            fps2.store(((n as f32 / dt) * 10.0) as u32, Ordering::Relaxed);
                            n = 0;
                            t0 = Instant::now();
                        }
                    }
                    stop2.store(true, Ordering::Relaxed);
                })
                .map_err(|e| e.to_string())?;

            Ok(CamStream {
                raw: Mutex::new(raw),
                _dev_cb: dev_cb,
                _ses_cb: ses_cb,
                stop,
                thread: Some(thread),
                extra,
                live: Mutex::new(live),
                cfg: StreamCfg { camera: info.id.clone(), width: w, height: h, fps: fhi as u32, bitrate },
                enc_fps,
                ctl,
            })
        }
    }

    pub fn alive(&self) -> bool {
        !self.stop.load(Ordering::Relaxed) && !CAMERA_ERROR.load(Ordering::Relaxed)
    }

    pub fn request_keyframe(&self) {
        self.ctl.want_key.store(true, Ordering::Relaxed);
    }

    pub fn set_live(&self, upd: &LiveCfg) {
        let mut live = self.live.lock().unwrap();
        if upd.zoom.is_some() { live.zoom = upd.zoom; }
        if upd.exposure.is_some() { live.exposure = upd.exposure; }
        if upd.torch.is_some() { live.torch = upd.torch; }
        if upd.face.is_some() { live.face = upd.face; }
        if upd.framing.is_some() { live.framing = upd.framing; }
        if upd.stabilize.is_some() { live.stabilize = upd.stabilize; }
        if upd.bokeh.is_some() { live.bokeh = upd.bokeh; }
        let raw = self.raw.lock().unwrap();
        unsafe {
            if let Some(b) = upd.bitrate {
                // a pessoa mudou a qualidade: vira o novo teto e vale na hora
                let b = b.clamp(1_000_000, 40_000_000);
                self.ctl.target.store(b, Ordering::Relaxed);
                self.ctl.bitrate.store(b, Ordering::Relaxed);
            }
            let cam = upd.zoom.is_some() || upd.exposure.is_some() || upd.torch.is_some();
            if cam || upd.face.is_some() || upd.framing.is_some() || upd.stabilize.is_some() || upd.bokeh.is_some() {
                apply_live(raw.request, &self.extra, &live);
                let mut req = raw.request;
                ACameraCaptureSession_setRepeatingRequest(raw.session, std::ptr::null_mut(), 1, &mut req, std::ptr::null_mut());
            }
        }
    }

    pub fn live(&self) -> LiveCfg {
        self.live.lock().unwrap().clone()
    }
}

unsafe fn apply_live(req: *mut ACaptureRequest, extra: &CamExtra, live: &LiveCfg) {
    let zoom = live.zoom.unwrap_or(1.0).max(1.0);
    if extra.has_zoom_ratio {
        let z = [zoom];
        ACaptureRequest_setEntry_float(req, REQ_ZOOM_RATIO, 1, z.as_ptr());
    } else if extra.active[2] > 0 {
        let [x, y, w, h] = extra.active;
        let (cw, ch) = ((w as f32 / zoom) as i32, (h as f32 / zoom) as i32);
        let crop = [x + (w - cw) / 2, y + (h - ch) / 2, cw, ch];
        ACaptureRequest_setEntry_i32(req, REQ_CROP, 4, crop.as_ptr());
    }
    let ev = [live.exposure.unwrap_or(0)];
    ACaptureRequest_setEntry_i32(req, REQ_AE_COMP, 1, ev.as_ptr());
    let fl = [if live.torch.unwrap_or(false) { 2u8 } else { 0u8 }];
    ACaptureRequest_setEntry_u8(req, REQ_FLASH_MODE, 1, fl.as_ptr());
    // modo de controle: desfoque do fabricante > prioridade de rosto > automático
    let bokeh = live.bokeh.unwrap_or(false) && extra.bokeh_max.0 > 0;
    let face = live.face.unwrap_or(false) && extra.face_scene;
    let (mode, scene, ext) = if bokeh {
        (CONTROL_EXT_SCENE, 0u8, EXT_BOKEH_CONTINUOUS)
    } else if face {
        (CONTROL_SCENE, SCENE_FACE_PRIORITY, 0)
    } else {
        (CONTROL_AUTO, 0, 0)
    };
    ACaptureRequest_setEntry_u8(req, REQ_CONTROL_MODE, 1, [mode].as_ptr());
    if extra.face_scene {
        ACaptureRequest_setEntry_u8(req, REQ_SCENE_MODE, 1, [scene].as_ptr());
    }
    if extra.bokeh_max.0 > 0 {
        ACaptureRequest_setEntry_u8(req, REQ_EXT_SCENE, 1, [ext].as_ptr());
    }
    if extra.autoframing {
        ACaptureRequest_setEntry_u8(req, REQ_AUTOFRAMING, 1, [live.framing.unwrap_or(false) as u8].as_ptr());
    }
    // estabilização: desligada por padrão (no tripé ela só corta a imagem e atrasa)
    let st = live.stabilize.unwrap_or(false);
    ACaptureRequest_setEntry_u8(req, REQ_VSTAB, 1, [(st && extra.eis) as u8].as_ptr());
    if extra.ois {
        ACaptureRequest_setEntry_u8(req, REQ_OIS, 1, [st as u8].as_ptr());
    }
}

unsafe fn close_raw(raw: &mut Raw) {
    if !raw.session.is_null() {
        ACameraCaptureSession_stopRepeating(raw.session);
        ACameraCaptureSession_close(raw.session);
        raw.session = std::ptr::null_mut();
    }
    if !raw.device.is_null() {
        ACameraDevice_close(raw.device);
        raw.device = std::ptr::null_mut();
    }
    if !raw.request.is_null() {
        ACaptureRequest_free(raw.request);
        raw.request = std::ptr::null_mut();
    }
    if !raw.target.is_null() {
        ACameraOutputTarget_free(raw.target);
        raw.target = std::ptr::null_mut();
    }
    if !raw.output.is_null() {
        ACaptureSessionOutput_free(raw.output);
        raw.output = std::ptr::null_mut();
    }
    if !raw.container.is_null() {
        ACaptureSessionOutputContainer_free(raw.container);
        raw.container = std::ptr::null_mut();
    }
    if !raw.codec.is_null() {
        AMediaCodec_stop(raw.codec);
        AMediaCodec_delete(raw.codec);
        raw.codec = std::ptr::null_mut();
    }
    if !raw.window.is_null() {
        ANativeWindow_release(raw.window);
        raw.window = std::ptr::null_mut();
    }
    if !raw.mgr.is_null() {
        ACameraManager_delete(raw.mgr);
        raw.mgr = std::ptr::null_mut();
    }
}

impl Drop for CamStream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // primeiro a câmera para de mandar quadros, depois o laço do codificador sai
        // (ele espera no máximo 100 ms por pacote) e só então o codificador é destruído
        {
            let raw = self.raw.get_mut().unwrap();
            unsafe {
                if !raw.session.is_null() {
                    ACameraCaptureSession_stopRepeating(raw.session);
                    ACameraCaptureSession_close(raw.session);
                    raw.session = std::ptr::null_mut();
                }
                if !raw.device.is_null() {
                    ACameraDevice_close(raw.device);
                    raw.device = std::ptr::null_mut();
                }
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        unsafe { close_raw(self.raw.get_mut().unwrap()) };
        log::info!("câmera e codificador fechados");
    }
}
