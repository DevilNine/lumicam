//! Laço de conexão: acha o celular, conecta, mantém vivo e reconecta sozinho.
//! A interface e a bandeja só mandam comandos (`Cmd`) e leem o `Status`.
use crate::audio::{self, AudioMeter, AudioTx};
use crate::config::{AppConfig, Mode, PairedDevice};
use crate::net::{self, AuthErr, Found};
use crate::vcam::Host;
use crate::video::VIn;
use crate::i18n::{t, tf};
use crate::{adb, log};
use lumicam_proto::{CamInfo, Control, LiveCfg, Msg, Opener, Sealer, StreamCfg, VF_CONFIG, VF_KEY};
use std::collections::VecDeque;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub enum Cmd {
    Reconnect,
    /// câmera/resolução/FPS mudaram
    Restart,
    Live(LiveCfg),
    Scan,
    PairWith(Found),
    PairCode(String),
    PairCancel,
    Forget,
    Enable(bool),
    /// som ligado/desligado, modo ou saída mudaram
    AudioChanged,
    ModeChanged,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Phase {
    #[default]
    Starting,
    NotPaired,
    Searching,
    Connecting,
    Streaming,
    /// conectado com a câmera desligada (só o som tocando no celular)
    Connected,
    Paused,
    Retrying,
    Stopped,
}

#[derive(Clone, PartialEq, Default, Debug)]
pub enum PairState {
    #[default]
    Idle,
    Connecting(String),
    WaitingCode(String),
    Checking,
    Done(String),
    Failed(String),
}

#[derive(Clone, Default)]
pub struct Status {
    pub phase: Phase,
    pub msg: String,
    pub device_name: String,
    pub device_ip: String,
    pub phone: Option<lumicam_proto::Status>,
    pub cameras: Vec<CamInfo>,
    pub fps_in: f32,
    pub mbps: f32,
    pub discovered: Vec<Found>,
    pub scanning: bool,
    pub pair: PairState,
    pub vcam_err: String,
    pub live_ok: bool,
    pub retry_at: Option<Instant>,
    pub streaming_since: Option<Instant>,
}

pub struct Shared {
    pub status: Mutex<Status>,
    pub cfg: Mutex<AppConfig>,
    cmd: Mutex<Sender<Cmd>>,
    pub rotation: AtomicU32,
    pub mirror: AtomicBool,
    pub frames: AtomicU64,
    pub bytes: AtomicU64,
    pub need_key: AtomicBool,
    pub src_size: AtomicU64,
    ui_seen_ms: AtomicU64,
    /// A janela está visível? Escondida na bandeja, ela não desenha nem pede prévia.
    pub ui_visible: AtomicBool,
    pub preview: Mutex<(u64, Vec<u8>)>,
    pub ctx: OnceLock<eframe::egui::Context>,
    pub host: Mutex<Host>,
    pub quitting: AtomicBool,
    pub audio: Arc<AudioMeter>,
    pub fx_stats: Arc<crate::fx::FxStats>,
    /// atraso a mais que a rede está colocando agora (ms), comparado ao melhor caso recente
    pub delay_ms: AtomicU32,
    /// quadros pulados no PC para não acumular atraso
    pub pc_drops: AtomicU64,
    t0: Instant,
}

impl Shared {
    pub fn new(cfg: AppConfig, tx: Sender<Cmd>) -> Shared {
        Shared {
            rotation: AtomicU32::new(cfg.rotation),
            mirror: AtomicBool::new(cfg.mirror),
            status: Mutex::new(Status::default()),
            cfg: Mutex::new(cfg),
            cmd: Mutex::new(tx),
            frames: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            need_key: AtomicBool::new(false),
            src_size: AtomicU64::new(0),
            ui_seen_ms: AtomicU64::new(0),
            ui_visible: AtomicBool::new(true),
            preview: Mutex::new((0, Vec::new())),
            ctx: OnceLock::new(),
            host: Mutex::new(Host::new()),
            quitting: AtomicBool::new(false),
            audio: Arc::new(AudioMeter::default()),
            fx_stats: Default::default(),
            delay_ms: AtomicU32::new(0),
            pc_drops: AtomicU64::new(0),
            t0: Instant::now(),
        }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.cmd.lock().unwrap().send(c);
    }

    pub fn repaint(&self) {
        if !self.ui_visible.load(Ordering::Relaxed) {
            return;
        }
        if let Some(c) = self.ctx.get() {
            c.request_repaint();
        }
    }

    pub fn set(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap());
        self.repaint();
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn now_ms(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    /// Mostra ou esconde a janela, lembrando o estado (escondida = custo zero de desenho).
    /// Esconder só marca o estado: a própria janela se esconde no fim de um quadro sem
    /// redesenho pendente (ver `ui::App::update`). Mostrar é feito por `ui::show_window`.
    pub fn set_visible(&self, on: bool) {
        self.ui_visible.store(on, Ordering::Relaxed);
        if let Some(c) = self.ctx.get() {
            c.request_repaint();
        }
    }

    pub fn ui_seen(&self) {
        self.ui_seen_ms.store(self.now_ms(), Ordering::Relaxed);
    }

    pub fn preview_wanted(&self) -> bool {
        self.now_ms().saturating_sub(self.ui_seen_ms.load(Ordering::Relaxed)) < 700
    }

    pub fn set_preview(&self, v: Vec<u8>) {
        {
            let mut p = self.preview.lock().unwrap();
            p.0 += 1;
            p.1 = v;
        }
        self.repaint();
    }

    pub fn cfg(&self) -> AppConfig {
        self.cfg.lock().unwrap().clone()
    }

    pub fn update_cfg(&self, f: impl FnOnce(&mut AppConfig)) {
        let mut c = self.cfg.lock().unwrap();
        f(&mut c);
        self.rotation.store(c.rotation, Ordering::Relaxed);
        self.mirror.store(c.mirror, Ordering::Relaxed);
        c.save();
    }
}

pub fn stream_cfg(c: &AppConfig) -> StreamCfg {
    StreamCfg { camera: c.camera.clone(), width: c.width, height: c.height, fps: c.fps, bitrate: c.bitrate }
}

pub fn live_cfg(c: &AppConfig) -> LiveCfg {
    LiveCfg {
        zoom: Some(c.zoom),
        exposure: Some(c.exposure),
        torch: Some(c.torch),
        bitrate: None,
        face: Some(c.cam_face),
        framing: Some(c.cam_framing),
        stabilize: Some(c.cam_stabilize),
        bokeh: Some(c.cam_bokeh),
    }
}

pub fn spawn(sh: Arc<Shared>, rx: Receiver<Cmd>, vtx: SyncSender<VIn>) {
    std::thread::Builder::new()
        .name("conexao".into())
        .spawn(move || Worker { sh, rx, vtx, pair_tx: None, quit: false }.run())
        .expect("thread de conexão");
}

enum Out {
    Retry(String),
    Again,
    Idle,
    Quit,
}

struct Worker {
    sh: Arc<Shared>,
    rx: Receiver<Cmd>,
    vtx: SyncSender<VIn>,
    pair_tx: Option<Sender<String>>,
    quit: bool,
}

/// O que muda entre o modo Wi-Fi e o ADB.
trait Link {
    fn start(&mut self, c: &StreamCfg) -> bool;
    fn stop_cam(&mut self) {}
    fn control(&mut self, _c: Control) {}
    /// conexão cifrada para mandar o áudio (só no modo Wi-Fi)
    fn writer(&self) -> Option<audio::Writer> {
        None
    }
    fn live(&mut self, l: &LiveCfg);
    fn ping(&mut self) -> bool;
    fn keyframe(&mut self);
    fn close(&mut self);
    fn can_restart_live(&self) -> bool;
}

struct WifiLink {
    w: Arc<Mutex<(TcpStream, Sealer)>>,
}

impl WifiLink {
    fn send(&self, c: Control) -> bool {
        let mut g = self.w.lock().unwrap();
        let (s, sealer) = &mut *g;
        sealer.send(s, &Msg::Control(c)).is_ok()
    }
}

impl Link for WifiLink {
    fn start(&mut self, c: &StreamCfg) -> bool {
        self.send(Control::Start(c.clone()))
    }
    fn stop_cam(&mut self) {
        self.send(Control::Stop);
    }
    fn control(&mut self, c: Control) {
        self.send(c);
    }
    fn writer(&self) -> Option<audio::Writer> {
        Some(self.w.clone())
    }
    fn live(&mut self, l: &LiveCfg) {
        self.send(Control::Set(l.clone()));
    }
    fn ping(&mut self) -> bool {
        self.send(Control::Ping)
    }
    fn keyframe(&mut self) {
        self.send(Control::KeyFrame);
    }
    fn close(&mut self) {
        let g = self.w.lock().unwrap();
        let _ = g.0.shutdown(Shutdown::Both);
    }
    fn can_restart_live(&self) -> bool {
        true
    }
}

struct AdbLink {
    s: adb::AdbStream,
}

impl Link for AdbLink {
    fn start(&mut self, _c: &StreamCfg) -> bool {
        false
    }
    fn live(&mut self, _l: &LiveCfg) {}
    fn ping(&mut self) -> bool {
        true
    }
    fn keyframe(&mut self) {}
    fn close(&mut self) {
        self.s.close();
    }
    fn can_restart_live(&self) -> bool {
        false
    }
}

impl Worker {
    fn run(mut self) {
        let mut backoff = 1u64;
        while !self.quit {
            let cfg = self.sh.cfg();
            let audio_on = cfg.audio_enabled && cfg.mode == Mode::Wifi;
            let out = if !cfg.enabled && !audio_on {
                self.sh.set(|s| {
                    s.phase = Phase::Paused;
                    s.msg = t("msg.paused").into();
                    s.fps_in = 0.0;
                    s.mbps = 0.0;
                });
                Out::Idle
            } else {
                match cfg.mode {
                    Mode::Wifi => self.wifi(&cfg),
                    Mode::Adb => self.adb(&cfg),
                }
            };
            match out {
                Out::Quit => break,
                Out::Again => backoff = 1,
                Out::Idle => self.wait(None),
                Out::Retry(msg) => {
                    log(&format!("tentando de novo em {backoff}s: {msg}"));
                    let at = Instant::now() + Duration::from_secs(backoff);
                    self.sh.set(|s| {
                        s.phase = Phase::Retrying;
                        s.msg = msg;
                        s.retry_at = Some(at);
                        s.fps_in = 0.0;
                        s.mbps = 0.0;
                        s.streaming_since = None;
                    });
                    self.wait(Some(Duration::from_secs(backoff)));
                    backoff = (backoff + 1).min(3);
                }
            }
        }
        self.sh.set(|s| s.phase = Phase::Stopped);
    }

    /// Espera o tempo dado (ou para sempre) ou até chegar um comando que muda o rumo.
    fn wait(&mut self, t: Option<Duration>) {
        let end = t.map(|d| Instant::now() + d);
        loop {
            let left = end.map(|e| e.saturating_duration_since(Instant::now()));
            if left == Some(Duration::ZERO) {
                return;
            }
            match self.rx.recv_timeout(left.unwrap_or(Duration::from_millis(500)).min(Duration::from_millis(500))) {
                Ok(c) => match self.side(c) {
                    None | Some(Cmd::Restart) | Some(Cmd::Live(_)) => {}
                    Some(Cmd::Quit) => {
                        self.quit = true;
                        return;
                    }
                    Some(_) => return,
                },
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.quit = true;
                    return;
                }
            }
        }
    }

    /// Comandos que valem em qualquer estado (busca e pareamento). Devolve os outros.
    fn side(&mut self, c: Cmd) -> Option<Cmd> {
        match c {
            Cmd::Scan => {
                self.scan();
                None
            }
            Cmd::PairWith(f) => {
                self.pair(f);
                None
            }
            Cmd::PairCode(code) => {
                if let Some(tx) = &self.pair_tx {
                    let _ = tx.send(code);
                }
                None
            }
            Cmd::PairCancel => {
                self.pair_tx = None;
                self.sh.set(|s| s.pair = PairState::Idle);
                None
            }
            Cmd::Forget => {
                self.sh.update_cfg(|c| c.device = None);
                self.sh.set(|s| {
                    s.device_name.clear();
                    s.device_ip.clear();
                });
                Some(Cmd::Forget)
            }
            Cmd::Enable(on) => {
                self.sh.update_cfg(|c| c.enabled = on);
                Some(Cmd::Enable(on))
            }
            other => Some(other),
        }
    }

    fn scan(&self) {
        let sh = self.sh.clone();
        std::thread::spawn(move || {
            sh.set(|s| s.scanning = true);
            let found = net::discover(None, None, Duration::from_millis(2500));
            sh.set(|s| {
                s.discovered = found;
                s.scanning = false;
            });
        });
    }

    fn pair(&mut self, f: Found) {
        let (tx, rx) = channel::<String>();
        self.pair_tx = Some(tx);
        let sh = self.sh.clone();
        let (pc_id, pc_name) = {
            let c = sh.cfg.lock().unwrap();
            (c.pc_id.clone(), c.pc_name.clone())
        };
        std::thread::spawn(move || {
            sh.set(|s| s.pair = PairState::Connecting(f.ann.name.clone()));
            let addr = SocketAddr::from((f.ip, f.ann.port));
            let p = match net::pair_begin(addr, &pc_id, &pc_name) {
                Ok(p) => p,
                Err(e) => {
                    sh.set(|s| s.pair = PairState::Failed(e));
                    return;
                }
            };
            let (dev_id, name) = (p.device_id.clone(), p.name.clone());
            sh.set(|s| s.pair = PairState::WaitingCode(name.clone()));
            let code = match rx.recv_timeout(Duration::from_secs(175)) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => {
                    sh.set(|s| s.pair = PairState::Failed(t("pair.timeout").into()));
                    return;
                }
                Err(_) => return, // cancelado
            };
            sh.set(|s| s.pair = PairState::Checking);
            match net::pair_finish(p, &code, &pc_id) {
                Ok(key) => {
                    let Some(prot) = crate::config::protect(&key) else {
                        sh.set(|s| s.pair = PairState::Failed(t("pair.key_store").into()));
                        return;
                    };
                    sh.update_cfg(|c| {
                        c.device = Some(PairedDevice { id: dev_id, name: name.clone(), key_protected: hex::encode(prot), last_ip: f.ip.to_string() });
                        c.mode = Mode::Wifi;
                        c.enabled = true;
                    });
                    log(&format!("pareado com {name}"));
                    sh.set(|s| s.pair = PairState::Done(name));
                    sh.send(Cmd::Reconnect);
                }
                Err(e) => sh.set(|s| s.pair = PairState::Failed(e)),
            }
        });
    }

    fn wifi(&mut self, cfg: &AppConfig) -> Out {
        let (Some(dev), Some(key)) = (cfg.device.clone(), cfg.device_key()) else {
            self.sh.set(|s| {
                s.phase = Phase::NotPaired;
                s.msg = t("msg.not_paired").into();
            });
            return Out::Idle;
        };
        self.sh.set(|s| {
            s.phase = Phase::Searching;
            s.msg = tf("msg.searching", &[&dev.name]);
            s.device_name = dev.name.clone();
        });
        let found = net::discover(Some(&dev.id), dev.last_ip.parse().ok(), Duration::from_millis(2500));
        let Some(f) = found.into_iter().find(|f| f.ann.id == dev.id) else {
            return Out::Retry(t("msg.not_found").into());
        };
        if f.ip.to_string() != dev.last_ip {
            log(&format!("celular mudou de IP: {} -> {}", dev.last_ip, f.ip));
            self.sh.update_cfg(|c| {
                if let Some(d) = c.device.as_mut() {
                    d.last_ip = f.ip.to_string();
                }
            });
        }
        self.sh.set(|s| {
            s.phase = Phase::Connecting;
            s.msg = tf("msg.connecting_ip", &[&f.ip]);
            s.device_ip = f.ip.to_string();
        });
        let addr = SocketAddr::from((f.ip, f.ann.port));
        let (sock, opener, sealer, name) = match net::connect_auth(addr, &cfg.pc_id, &cfg.pc_name, &dev.id, &key) {
            Ok(v) => v,
            Err(AuthErr::NotPaired) => {
                self.sh.set(|s| {
                    s.phase = Phase::NotPaired;
                    s.msg = t("msg.forgotten").into();
                });
                return Out::Idle;
            }
            Err(AuthErr::Other(e)) => return Out::Retry(e),
        };
        log(&format!("conectado em {} ({name})", f.ip));
        let Ok(rd) = sock.try_clone() else { return Out::Retry(t("msg.open_failed").into()) };
        let alive = Arc::new(AtomicBool::new(true));
        let last_rx = Arc::new(AtomicU64::new(self.sh.now_ms()));
        Self::wifi_reader(self.sh.clone(), rd, opener, self.vtx.clone(), alive.clone(), last_rx.clone());
        let mut link = WifiLink { w: Arc::new(Mutex::new((sock, sealer))) };
        self.session(&mut link, cfg, alive, last_rx)
    }

    fn wifi_reader(sh: Arc<Shared>, mut rd: TcpStream, mut opener: Opener, vtx: SyncSender<VIn>, alive: Arc<AtomicBool>, last_rx: Arc<AtomicU64>) {
        std::thread::Builder::new()
            .name("leitor-wifi".into())
            .spawn(move || {
                crate::boost_thread();
                // atraso extra: (chegada no PC - horário da câmera) comparado ao menor valor dos
                // últimos 10 s. O relógio dos dois não precisa bater: só a variação importa.
                let mut win: VecDeque<(u64, i64)> = VecDeque::new();
                let mut skipping = false;
                sh.delay_ms.store(0, Ordering::Relaxed);
                loop {
                    match opener.recv(&mut rd) {
                        Ok(Msg::Video { flags, pts, data }) => {
                            let now = sh.now_ms();
                            last_rx.store(now, Ordering::Relaxed);
                            sh.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
                            if flags & VF_CONFIG == 0 {
                                let off = now as i64 - (pts / 1000) as i64;
                                win.push_back((now, off));
                                while win.front().map(|f| now - f.0 > 10_000).unwrap_or(false) {
                                    win.pop_front();
                                }
                                let min = win.iter().map(|x| x.1).min().unwrap_or(off);
                                sh.delay_ms.store((off - min).clamp(0, 60_000) as u32, Ordering::Relaxed);
                            }
                            // decodificador atrasado (fila cheia): pula até o próximo quadro-chave
                            // em vez de enfileirar vídeo velho
                            let key = flags & (VF_KEY | VF_CONFIG) != 0;
                            if skipping && !key {
                                sh.pc_drops.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            skipping = false;
                            match vtx.try_send(VIn::Frame(data)) {
                                Ok(()) => {}
                                Err(TrySendError::Full(_)) => {
                                    skipping = true;
                                    sh.pc_drops.fetch_add(1, Ordering::Relaxed);
                                    sh.need_key.store(true, Ordering::Relaxed);
                                }
                                Err(TrySendError::Disconnected(_)) => break,
                            }
                        }
                        Ok(Msg::Status(st)) => {
                            last_rx.store(sh.now_ms(), Ordering::Relaxed);
                            sh.set(|s| {
                                if !st.cameras.is_empty() {
                                    s.cameras = st.cameras.clone();
                                }
                                s.phone = Some(st);
                            });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            log(&format!("leitura parou: {e}"));
                            break;
                        }
                    }
                }
                alive.store(false, Ordering::SeqCst);
            })
            .ok();
    }

    fn adb(&mut self, cfg: &AppConfig) -> Out {
        if !adb::available() {
            return Out::Retry(t("msg.adb_missing").into());
        }
        self.sh.set(|s| {
            s.phase = Phase::Searching;
            s.msg = t("msg.adb_searching").into();
            s.device_name = "Android (ADB)".into();
            s.cameras = vec![
                CamInfo { id: "0".into(), facing: "back".into(), ..Default::default() },
                CamInfo { id: "1".into(), facing: "front".into(), ..Default::default() },
            ];
        });
        let serial = match adb::find_device(&cfg.adb_ip) {
            Ok(s) => s,
            Err(e) => return Out::Retry(e),
        };
        self.sh.set(|s| {
            s.phase = Phase::Connecting;
            s.msg = t("msg.adb_opening").into();
            s.device_ip = serial.clone();
        });
        let sc = adb::StartCfg { camera: &cfg.camera, width: cfg.width, fps: cfg.fps, bitrate: cfg.bitrate };
        let st = match adb::start(&serial, &sc, &|| false) {
            Ok(s) => s,
            Err(e) => return Out::Retry(e),
        };
        let _ = self.vtx.send(VIn::Reset);
        let _ = self.vtx.send(VIn::Stream(st.first.clone()));
        let alive = Arc::new(AtomicBool::new(true));
        let last_rx = Arc::new(AtomicU64::new(self.sh.now_ms()));
        if let Ok(mut rd) = st.sock.try_clone() {
            let (sh, vtx, alive, last_rx) = (self.sh.clone(), self.vtx.clone(), alive.clone(), last_rx.clone());
            std::thread::spawn(move || {
                use std::io::Read;
                let mut b = vec![0u8; 1 << 16];
                while let Ok(n) = rd.read(&mut b) {
                    if n == 0 {
                        break;
                    }
                    last_rx.store(sh.now_ms(), Ordering::Relaxed);
                    sh.bytes.fetch_add(n as u64, Ordering::Relaxed);
                    if vtx.send(VIn::Stream(b[..n].to_vec())).is_err() {
                        break;
                    }
                }
                alive.store(false, Ordering::SeqCst);
            });
        }
        let mut link = AdbLink { s: st };
        self.session(&mut link, cfg, alive, last_rx)
    }

    /// Liga, troca ou desliga o som do PC no celular conforme a configuração atual.
    fn audio(&mut self, link: &mut dyn Link, atx: &mut Option<AudioTx>) {
        if let Some(a) = atx.take() {
            a.stop();
            link.control(Control::AudioStop);
        }
        let c = self.sh.cfg();
        if !c.audio_enabled {
            return;
        }
        let Some(w) = link.writer() else { return };
        link.control(Control::AudioStart(c.audio_mode.cfg()));
        *atx = Some(audio::start(self.sh.clone(), w, c.audio_mode, c.audio_device.clone()));
    }

    fn session(&mut self, link: &mut dyn Link, cfg: &AppConfig, alive: Arc<AtomicBool>, last_rx: Arc<AtomicU64>) -> Out {
        let live_ok = link.can_restart_live();
        let mut cam_on = cfg.enabled || !live_ok;
        if live_ok && cam_on {
            // no modo ADB o decodificador já foi zerado antes do 1º pedaço (que traz o SPS/PPS)
            let _ = self.vtx.send(VIn::Reset);
            link.start(&stream_cfg(cfg));
            link.live(&live_cfg(cfg));
        }
        let mut atx: Option<AudioTx> = None;
        self.audio(link, &mut atx);
        self.sh.set(|s| {
            s.live_ok = live_ok;
            s.phase = if cam_on { Phase::Connecting } else { Phase::Connected };
            s.msg = if cam_on { t("msg.cam_starting").into() } else { t("msg.audio_only").into() };
        });
        let mut start_frames = self.sh.frames.load(Ordering::Relaxed);
        let mut streaming = false;
        let (mut t_stat, mut t_key, mut t_start) = (Instant::now(), Instant::now(), Instant::now());
        let mut t_log = Instant::now();
        let mut t_alog = Instant::now();
        let (mut f0, mut b0) = (self.sh.frames.load(Ordering::Relaxed), self.sh.bytes.load(Ordering::Relaxed));
        let out = loop {
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(c) => match self.side(c) {
                    None => {}
                    Some(Cmd::Restart) => {
                        if !live_ok {
                            break Out::Again;
                        }
                        let c = self.sh.cfg();
                        link.start(&stream_cfg(&c));
                        link.live(&live_cfg(&c));
                        streaming = false;
                        start_frames = self.sh.frames.load(Ordering::Relaxed);
                        t_start = Instant::now();
                        self.sh.set(|s| {
                            s.phase = Phase::Connecting;
                            s.msg = t("msg.switching").into();
                        });
                    }
                    Some(Cmd::Live(l)) => link.live(&l),
                    Some(Cmd::Enable(on)) if live_ok => {
                        if !on && !self.sh.cfg().audio_enabled {
                            break Out::Again;
                        }
                        cam_on = on;
                        streaming = false;
                        if on {
                            let c = self.sh.cfg();
                            let _ = self.vtx.send(VIn::Reset);
                            link.start(&stream_cfg(&c));
                            link.live(&live_cfg(&c));
                            start_frames = self.sh.frames.load(Ordering::Relaxed);
                            t_start = Instant::now();
                        } else {
                            link.stop_cam();
                        }
                        self.sh.set(|s| {
                            s.phase = if on { Phase::Connecting } else { Phase::Connected };
                            s.msg = if on { t("msg.cam_starting").into() } else { t("msg.audio_only").into() };
                            s.streaming_since = None;
                        });
                    }
                    Some(Cmd::AudioChanged) => {
                        if !self.sh.cfg().audio_enabled && !cam_on {
                            break Out::Again;
                        }
                        self.audio(link, &mut atx);
                    }
                    Some(Cmd::Quit) => break Out::Quit,
                    Some(Cmd::Reconnect) => break Out::Again,
                    Some(_) => break Out::Again,
                },
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break Out::Quit,
            }
            if !alive.load(Ordering::SeqCst) {
                break Out::Retry(t("msg.link_lost").into());
            }
            if self.sh.now_ms().saturating_sub(last_rx.load(Ordering::Relaxed)) > 6000 {
                break Out::Retry(t("msg.no_answer").into());
            }
            let frames = self.sh.frames.load(Ordering::Relaxed);
            if cam_on && !streaming && frames > start_frames + 2 {
                streaming = true;
                log("recebendo imagem");
                self.sh.set(|s| {
                    s.phase = Phase::Streaming;
                    s.msg = t("phase.streaming").into();
                    s.streaming_since = Some(Instant::now());
                });
            }
            if cam_on && !streaming && t_start.elapsed() > Duration::from_secs(12) {
                let err = self.sh.status().phone.and_then(|p| p.error);
                break Out::Retry(err.map(|e| crate::i18n_err(&e)).unwrap_or_else(|| t("msg.no_video").into()));
            }
            if self.sh.need_key.swap(false, Ordering::Relaxed) && t_key.elapsed() > Duration::from_millis(800) {
                t_key = Instant::now();
                link.keyframe();
            }
            let dt = t_stat.elapsed().as_secs_f32();
            if dt >= 1.0 {
                if !link.ping() {
                    break Out::Retry(t("msg.talk_failed").into());
                }
                let b = self.sh.bytes.load(Ordering::Relaxed);
                let fps = (frames - f0) as f32 / dt;
                if streaming && t_log.elapsed() >= Duration::from_secs(10) {
                    t_log = Instant::now();
                    let ph = self.sh.status().phone.unwrap_or_default();
                    log(&format!(
                        "rede: atraso extra {} ms, taxa do celular {} kb/s, pulados celular {} / PC {}",
                        self.sh.delay_ms.load(Ordering::Relaxed),
                        ph.bitrate_now / 1000,
                        ph.drops,
                        self.sh.pc_drops.load(Ordering::Relaxed)
                    ));
                }
                if atx.is_some() && t_alog.elapsed() >= Duration::from_secs(10) {
                    t_alog = Instant::now();
                    let ph = self.sh.status().phone.unwrap_or_default();
                    let m = &self.sh.audio;
                    log(&format!(
                        "som: {} pacotes enviados, pico {}/1000, descartados no PC {} / no celular {}, fila no celular {:.0} ms",
                        m.sent.load(Ordering::Relaxed),
                        m.level.load(Ordering::Relaxed),
                        m.dropped.load(Ordering::Relaxed),
                        ph.audio_drops,
                        ph.audio_buf_ms
                    ));
                }
                let mbps = (b - b0) as f32 * 8.0 / dt / 1e6;
                self.sh.set(|s| {
                    s.fps_in = fps;
                    s.mbps = mbps;
                });
                f0 = frames;
                b0 = b;
                t_stat = Instant::now();
            }
        };
        if let Some(a) = atx.take() {
            a.stop();
        }
        link.close();
        if let Out::Retry(m) = &out {
            log(m);
        }
        self.sh.set(|s| {
            s.fps_in = 0.0;
            s.mbps = 0.0;
            s.streaming_since = None;
        });
        out
    }
}
