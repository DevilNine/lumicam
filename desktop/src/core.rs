//! Laço de conexão: acha o celular, conecta, mantém vivo e reconecta sozinho.
//! A interface e a bandeja só mandam comandos (`Cmd`) e leem o `Status`.
use crate::audio::{self, AudioMeter, AudioTx};
use crate::config::{AppConfig, Mode, PairedDevice};
use crate::devices::{self, Asking, Pick};
use crate::net::{self, AuthErr, Found, Reach};
use crate::vcam::Host;
use crate::video::VIn;
use crate::i18n::{t, tf};
use crate::{adb, log};
use lumicam_proto::{CamInfo, Control, LiveCfg, Msg, Opener, Sealer, StreamCfg, VF_CONFIG, VF_KEY};
use std::collections::{HashSet, VecDeque};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Conectado e com outro celular pareado: de quanto em quanto tempo ver se ele abriu o app.
const PEEK_EVERY: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 30_000 });

pub enum Cmd {
    Reconnect,
    /// câmera/resolução/FPS mudaram
    Restart,
    Live(LiveCfg),
    Scan,
    PairWith(Found),
    PairCode(String),
    PairCancel,
    /// esquecer este celular (ID)
    Forget(String),
    /// usar este celular (ID): resposta de "Qual celular usar?" ou troca com o vídeo no ar
    Choose(String),
    /// "Manter o atual": não oferecer de novo o celular do aviso nesta conexão
    KeepCurrent,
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
    /// dois ou mais pareados abertos: esperando o usuário escolher
    Choosing,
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
    /// opções de "Qual celular usar?"
    pub choices: Vec<Found>,
    /// ID do celular conectado agora (vazio = nenhum, ou modo ADB)
    pub current: String,
    /// outros pareados abertos enquanto este está conectado
    pub others: Vec<Found>,
    /// o que o aviso "também está aberto" está oferecendo
    pub offer: Option<Found>,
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
    /// há decodificador e efeitos na memória (sem vídeo por uns segundos, são soltos)
    pub video_open: AtomicBool,
    pub src_size: AtomicU64,
    ui_seen_ms: AtomicU64,
    /// A janela está visível? Escondida na bandeja, ela não desenha nem pede prévia.
    pub ui_visible: AtomicBool,
    pub preview: Mutex<(u64, Vec<u8>)>,
    /// a janela aberta agora (na bandeja não existe janela)
    pub ctx: Mutex<Option<eframe::egui::Context>>,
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
            video_open: AtomicBool::new(false),
            src_size: AtomicU64::new(0),
            ui_seen_ms: AtomicU64::new(0),
            ui_visible: AtomicBool::new(true),
            preview: Mutex::new((0, Vec::new())),
            ctx: Mutex::new(None),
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
        if let Some(c) = self.window() {
            c.request_repaint();
        }
    }

    pub fn window(&self) -> Option<eframe::egui::Context> {
        self.ctx.lock().unwrap().clone()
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

    /// Marca se a janela deve estar aberta. Esconder: ela mesma se fecha no próximo quadro (ver
    /// `ui::App::update`). Mostrar é feito por `ui::show_window`.
    pub fn set_visible(&self, on: bool) {
        self.ui_visible.store(on, Ordering::Relaxed);
        if let Some(c) = self.window() {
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
        crate::telemetry::config_changed(&c);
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
        .spawn(move || Worker { sh, rx, vtx, pair_tx: None, pair_seq: Default::default(), quit: false, chosen: None, rejected: HashSet::new(), asking: Asking::default(), asked: false, declined: HashSet::new() }.run())
        .expect("thread de conexão");
}

enum Out {
    Retry(String),
    /// esperando o usuário escolher o celular
    Choose,
    Again,
    Idle,
    Quit,
}

struct Worker {
    sh: Arc<Shared>,
    rx: Receiver<Cmd>,
    vtx: SyncSender<VIn>,
    pair_tx: Option<Sender<String>>,
    /// número do pareamento atual: um cancelado (ou trocado por outro) não mexe mais na tela
    pair_seq: Arc<AtomicU64>,
    quit: bool,
    /// celular escolhido pelo usuário: vale até a conexão cair
    chosen: Option<String>,
    /// celulares que esqueceram este PC: de fora até parear ou reconectar à mão
    rejected: HashSet<String>,
    asking: Asking,
    /// a janela já apareceu para esta pergunta
    asked: bool,
    /// recusados no aviso "também está aberto", nesta conexão
    declined: HashSet<String>,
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
            if cfg.mode != Mode::Wifi || (!cfg.enabled && !audio_on) {
                self.stop_asking();
            }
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
                // procura de novo: se um dos dois fechar, não há mais o que perguntar
                Out::Choose => self.wait(Some(Duration::from_secs(2))),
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
                self.pair_seq.fetch_add(1, Ordering::SeqCst);
                self.sh.set(|s| s.pair = PairState::Idle);
                None
            }
            Cmd::Forget(id) => {
                self.sh.update_cfg(|c| c.forget(&id));
                if self.chosen.as_ref() == Some(&id) {
                    self.chosen = None;
                }
                self.asking.clear();
                let current = self.sh.status().current;
                // conectado em outro: a conexão dele não tem nada a ver com isso
                let keep = !current.is_empty() && current != id;
                self.sh.set(|s| {
                    s.choices.retain(|f| f.ann.id != id);
                    s.others.retain(|f| f.ann.id != id);
                    if s.offer.as_ref().is_some_and(|f| f.ann.id == id) {
                        s.offer = None;
                    }
                    if !keep {
                        s.device_name.clear();
                        s.device_ip.clear();
                    }
                });
                (!keep).then_some(Cmd::Forget(id))
            }
            Cmd::Choose(id) => {
                self.rejected.remove(&id);
                self.chosen = Some(id.clone());
                Some(Cmd::Choose(id))
            }
            Cmd::KeepCurrent => {
                if let Some(f) = self.sh.status().offer {
                    self.declined.insert(f.ann.id);
                    self.sh.set(|s| s.offer = None);
                }
                None
            }
            Cmd::Reconnect => {
                self.rejected.clear();
                Some(Cmd::Reconnect)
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
            let found = net::discover(&[], &[], Reach::Full, Duration::from_millis(2500));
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
        let mine = self.pair_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let current = self.pair_seq.clone();
        std::thread::spawn(move || {
            let show = |p: PairState| {
                sh.set(|s| {
                    if current.load(Ordering::SeqCst) == mine {
                        s.pair = p;
                    }
                })
            };
            show(PairState::Connecting(f.ann.name.clone()));
            let addr = SocketAddr::from((f.ip, f.ann.port));
            let p = match net::pair_begin(addr, &pc_id, &pc_name) {
                Ok(p) => p,
                Err(e) => {
                    show(PairState::Failed(e));
                    return;
                }
            };
            let (dev_id, name) = (p.device_id.clone(), p.name.clone());
            show(PairState::WaitingCode(name.clone()));
            let code = match rx.recv_timeout(Duration::from_secs(175)) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => {
                    show(PairState::Failed(t("pair.timeout").into()));
                    return;
                }
                Err(_) => return, // cancelado
            };
            show(PairState::Checking);
            match net::pair_finish(p, &code, &pc_id) {
                Ok(key) => {
                    let Some(prot) = crate::config::protect(&key) else {
                        show(PairState::Failed(t("pair.key_store").into()));
                        return;
                    };
                    sh.update_cfg(|c| {
                        c.add_device(PairedDevice { id: dev_id.clone(), name: name.clone(), key_protected: hex::encode(prot), last_ip: f.ip.to_string() });
                        c.mode = Mode::Wifi;
                        c.enabled = true;
                    });
                    log(&format!("pareado com {name}"));
                    show(PairState::Done(name));
                    // quem acabou de parear quer usar este
                    sh.send(Cmd::Choose(dev_id));
                }
                Err(e) => show(PairState::Failed(e)),
            }
        });
    }

    fn stop_asking(&mut self) {
        self.asking.clear();
        self.asked = false;
        if !self.sh.status().choices.is_empty() {
            self.sh.set(|s| s.choices.clear());
        }
    }

    /// Mostra "Qual celular usar?" e volta a procurar daqui a pouco.
    fn ask(&mut self, list: Vec<Found>) -> Out {
        if !self.asking.active() {
            log(&format!("{} celulares pareados abertos: esperando a escolha", list.len()));
            self.asking.merge(list.clone());
        }
        self.sh.set(|s| {
            s.phase = Phase::Choosing;
            s.msg = t("msg.choose").into();
            s.choices = list;
            s.device_name.clear();
            s.device_ip.clear();
            s.retry_at = None;
        });
        // escondida na bandeja, ninguém veria a pergunta: a janela aparece uma vez
        if !self.asked {
            self.asked = true;
            if !self.sh.ui_visible.load(Ordering::Relaxed) {
                crate::ui::show_window(&self.sh);
            }
        }
        Out::Choose
    }

    fn wifi(&mut self, cfg: &AppConfig) -> Out {
        let usable: Vec<&PairedDevice> = cfg.devices.iter().filter(|d| !self.rejected.contains(&d.id)).collect();
        if usable.is_empty() {
            self.stop_asking();
            let msg = if cfg.devices.is_empty() { "msg.not_paired" } else { "msg.forgotten" };
            self.sh.set(|s| {
                s.phase = Phase::NotPaired;
                s.msg = t(msg).into();
            });
            return Out::Idle;
        }
        let only = if let [d] = usable[..] { Some(d) } else { None };
        // com a pergunta na tela, a busca repete sem piscar a janela
        if !self.asking.active() {
            self.sh.set(|s| {
                s.phase = Phase::Searching;
                s.msg = only.map(|d| tf("msg.searching", &[&d.name])).unwrap_or_else(|| t("msg.searching_many").into());
                s.device_name = only.map(|d| d.name.clone()).unwrap_or_default();
                if only.is_none() {
                    s.device_ip.clear();
                }
            });
        }
        let ids: Vec<String> = usable.iter().map(|d| d.id.clone()).collect();
        let ips: Vec<Ipv4Addr> = usable.iter().filter_map(|d| d.last_ip.parse().ok()).collect();
        let found = net::discover(&ids, &ips, Reach::Full, Duration::from_millis(2500));
        let mut open = devices::known(&cfg.devices, &found, &self.rejected);
        if self.asking.active() {
            open = self.asking.merge(open);
        }
        let f = match devices::pick(&open, self.chosen.as_deref()) {
            Pick::One(f) => f,
            Pick::Ask(list) => return self.ask(list),
            Pick::Nobody => {
                self.stop_asking();
                return Out::Retry(t(if only.is_some() { "msg.not_found" } else { "msg.not_found_many" }).into());
            }
        };
        self.stop_asking();
        let (id, ip) = (f.ann.id.clone(), f.ip.to_string());
        let (Some(dev), Some(key)) = (cfg.devices.iter().find(|d| d.id == id), cfg.key_of(&id)) else {
            log("a chave guardada deste celular não abre mais neste PC");
            self.rejected.insert(id);
            return Out::Again;
        };
        if ip != dev.last_ip {
            log(&format!("celular mudou de IP: {} -> {ip}", dev.last_ip));
        }
        if ip != dev.last_ip || cfg.device.as_ref().map(|d| &d.id) != Some(&id) {
            self.sh.update_cfg(|c| c.use_device(&id, &ip));
        }
        self.sh.set(|s| {
            s.phase = Phase::Connecting;
            s.msg = tf("msg.connecting_ip", &[&ip]);
            s.device_name = dev.name.clone();
            s.device_ip = ip.clone();
        });
        let addr = SocketAddr::from((f.ip, f.ann.port));
        let (sock, opener, sealer, name) = match net::connect_auth(addr, &cfg.pc_id, &cfg.pc_name, &id, &key) {
            Ok(v) => v,
            Err(AuthErr::NotPaired) => {
                // sem outro pareado, a próxima volta mostra "pareie de novo"
                log(&format!("{} não reconhece mais este PC", dev.name));
                self.rejected.insert(id);
                return Out::Again;
            }
            Err(AuthErr::Other(e)) => {
                self.chosen = None;
                return Out::Retry(e);
            }
        };
        log(&format!("conectado em {ip} ({name})"));
        let Ok(rd) = sock.try_clone() else { return Out::Retry(t("msg.open_failed").into()) };
        let alive = Arc::new(AtomicBool::new(true));
        let last_rx = Arc::new(AtomicU64::new(self.sh.now_ms()));
        Self::wifi_reader(self.sh.clone(), rd, opener, self.vtx.clone(), alive.clone(), last_rx.clone());
        let mut link = WifiLink { w: Arc::new(Mutex::new((sock, sealer))) };
        self.sh.set(|s| s.current = id);
        let out = self.session(&mut link, cfg, alive, last_rx);
        self.declined.clear();
        self.sh.set(|s| {
            s.current.clear();
            s.others.clear();
            s.offer = None;
        });
        if matches!(out, Out::Retry(_)) {
            self.chosen = None;
        }
        out
    }

    /// Com o vídeo no ar, vê se outro celular pareado abriu o app (a resposta chega pelo canal).
    fn peek(&self, tx: &Sender<Vec<Found>>) {
        let (cfg, current) = (self.sh.cfg(), self.sh.status().current);
        let rest: Vec<&PairedDevice> = cfg.devices.iter().filter(|d| d.id != current && !self.rejected.contains(&d.id)).collect();
        if rest.is_empty() {
            return;
        }
        let ids: Vec<String> = rest.iter().map(|d| d.id.clone()).collect();
        let ips: Vec<Ipv4Addr> = rest.iter().filter_map(|d| d.last_ip.parse().ok()).collect();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(net::discover(&ids, &ips, Reach::Light, Duration::from_secs(1)));
        });
    }

    fn seen_others(&self, found: Vec<Found>) {
        let st = self.sh.status();
        let mut others = devices::known(&self.sh.cfg().devices, &found, &self.rejected);
        others.retain(|f| f.ann.id != st.current);
        let offer = others.iter().find(|f| !self.declined.contains(&f.ann.id)).cloned();
        if offer.is_some() && st.offer.is_none() {
            log("outro celular pareado também está aberto");
        }
        if others != st.others || offer != st.offer {
            self.sh.set(|s| {
                s.others = others;
                s.offer = offer;
            });
        }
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
        let serial = match adb::find_device(&cfg.adb_ip, false) {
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
        let mut t_peek = Instant::now();
        let (peek_tx, peek_rx) = channel::<Vec<Found>>();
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
            if live_ok && t_peek.elapsed() >= PEEK_EVERY {
                t_peek = Instant::now();
                self.peek(&peek_tx);
            }
            if let Ok(found) = peek_rx.try_recv() {
                self.seen_others(found);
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

#[cfg(test)]
#[path = "../../proto/examples/fake_phone.rs"]
pub(crate) mod fake_phone;

/// O laço de conexão de verdade contra celulares simulados (só dentro deste PC, 127.0.0.x).
#[cfg(test)]
mod tests {
    use super::fake_phone::FakePhone;
    use super::*;

    const KEY: [u8; 32] = [5; 32];

    fn dev(id: &str, ip: &str) -> PairedDevice {
        PairedDevice { id: id.into(), name: format!("cel {id}"), key_protected: hex::encode(crate::config::protect(&KEY).unwrap()), last_ip: ip.into() }
    }

    fn phone(id: &str, ip: &str) -> FakePhone {
        FakePhone::start(ip, id, &format!("cel {id}"), &[("pc", KEY)]).unwrap()
    }

    /// PC com estes celulares pareados (id, ip).
    fn pc(devs: &[(&str, &str)]) -> Arc<Shared> {
        let mut cfg = AppConfig { pc_id: "pc".into(), ..Default::default() };
        for (id, ip) in devs {
            cfg.add_device(dev(id, ip));
        }
        let (tx, rx) = channel();
        let sh = Arc::new(Shared::new(cfg, tx));
        let (vtx, vrx) = std::sync::mpsc::sync_channel(8);
        // no lugar do decodificador: conta os quadros
        let s = sh.clone();
        std::thread::spawn(move || {
            for v in vrx {
                if matches!(v, VIn::Frame(_)) {
                    s.frames.fetch_add(1, Ordering::Relaxed);
                }
            }
        });
        spawn(sh.clone(), rx, vtx);
        sh
    }

    fn until(what: &str, sh: &Arc<Shared>, f: impl Fn(&Status) -> bool) {
        let t = Instant::now();
        while !f(&sh.status()) {
            let s = sh.status();
            assert!(t.elapsed() < Duration::from_secs(12), "não aconteceu: {what} (fase {:?}, atual {:?}, {})", s.phase, s.current, s.msg);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn live(sh: &Arc<Shared>, id: &str) {
        until(&format!("ao vivo em {id}"), sh, |s| s.phase == Phase::Streaming && s.current == id);
    }

    #[test]
    fn connects_by_itself_to_the_known_phone_that_is_open() {
        let sh = pc(&[("a", "127.0.0.11"), ("b", "127.0.0.12")]);
        std::thread::sleep(Duration::from_millis(300));
        let a = phone("a", "127.0.0.11");
        live(&sh, "a");
        assert!(sh.status().choices.is_empty());
        // trocou de aparelho: fecha um, abre o outro, sem código
        drop(a);
        let _b = phone("b", "127.0.0.12");
        live(&sh, "b");
        assert_eq!(sh.cfg().device.unwrap().id, "b");
        assert_eq!(sh.cfg().devices.len(), 2);
        sh.send(Cmd::Quit);
    }

    #[test]
    fn two_open_waits_for_the_choice() {
        let (a, b) = (phone("a", "127.0.0.21"), phone("b", "127.0.0.22"));
        let sh = pc(&[("a", "127.0.0.21"), ("b", "127.0.0.22")]);
        until("perguntar", &sh, |s| s.phase == Phase::Choosing && s.choices.len() == 2);
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!(sh.status().phase, Phase::Choosing, "não decide sozinho");
        assert_eq!(a.0.sessions.load(Ordering::SeqCst) + b.0.sessions.load(Ordering::SeqCst), 0);
        sh.send(Cmd::Choose("b".into()));
        live(&sh, "b");
        assert!(sh.status().choices.is_empty());
        // o escolhido fechou: sobrou um, conecta sem perguntar
        drop(b);
        live(&sh, "a");
        sh.send(Cmd::Quit);
    }

    #[test]
    fn choice_goes_away_when_one_of_them_closes() {
        let (_a, b) = (phone("a", "127.0.0.31"), phone("b", "127.0.0.32"));
        let sh = pc(&[("a", "127.0.0.31"), ("b", "127.0.0.32")]);
        until("perguntar", &sh, |s| s.phase == Phase::Choosing);
        drop(b);
        live(&sh, "a");
        sh.send(Cmd::Quit);
    }

    #[test]
    fn second_phone_opening_only_offers_the_switch() {
        let a = phone("a", "127.0.0.41");
        let sh = pc(&[("a", "127.0.0.41"), ("b", "127.0.0.42")]);
        live(&sh, "a");
        let b = phone("b", "127.0.0.42");
        until("oferecer o b", &sh, |s| s.offer.as_ref().is_some_and(|f| f.ann.id == "b"));
        assert_eq!((sh.status().current.as_str(), sh.status().phase), ("a", Phase::Streaming), "a conexão não cai");
        sh.send(Cmd::KeepCurrent);
        until("aviso sumir", &sh, |s| s.offer.is_none());
        std::thread::sleep(Duration::from_secs(1));
        assert!(sh.status().offer.is_none(), "não insiste");
        assert_eq!(sh.status().others.len(), 1, "mas dá para trocar pela lista");
        assert_eq!(a.0.total.load(Ordering::SeqCst), 1, "nunca reconectou");
        sh.send(Cmd::Choose("b".into()));
        live(&sh, "b");
        assert_eq!(b.0.sessions.load(Ordering::SeqCst), 1);
        sh.send(Cmd::Quit);
    }

    #[test]
    fn forgetting_another_phone_does_not_drop_the_connection() {
        let a = phone("a", "127.0.0.51");
        let sh = pc(&[("a", "127.0.0.51"), ("b", "127.0.0.52")]);
        live(&sh, "a");
        sh.send(Cmd::Forget("b".into()));
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(sh.cfg().devices.len(), 1);
        live(&sh, "a");
        assert_eq!(a.0.total.load(Ordering::SeqCst), 1, "nunca reconectou");
        sh.send(Cmd::Forget("a".into()));
        until("ficar sem celular", &sh, |s| s.phase == Phase::NotPaired);
        assert!(sh.cfg().devices.is_empty());
        sh.send(Cmd::Quit);
    }

    #[test]
    fn phone_that_forgot_the_pc_gives_way_to_the_other() {
        let a = FakePhone::start("127.0.0.61", "a", "cel a", &[]).unwrap();
        let _b = phone("b", "127.0.0.62");
        let sh = pc(&[("a", "127.0.0.61"), ("b", "127.0.0.62")]);
        until("perguntar", &sh, |s| s.phase == Phase::Choosing);
        sh.send(Cmd::Choose("a".into()));
        live(&sh, "b");
        assert_eq!(a.0.total.load(Ordering::SeqCst), 0);
        sh.send(Cmd::Quit);
    }

    /// Cancelar antes de o celular responder: a resposta atrasada não reabre o pedido de código.
    #[test]
    fn cancelled_pairing_does_not_come_back() {
        use lumicam_proto::{pair, read_json, write_json, Hs};
        let l = std::net::TcpListener::bind("127.0.0.81:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let slow = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let _: Hs = read_json(&mut s).unwrap();
            std::thread::sleep(Duration::from_millis(500));
            let side = pair::Side::phone("123456", "pc", "z");
            write_json(&mut s, &Hs::PairStart { device_id: "z".into(), name: "cel z".into(), spake: hex::encode(&side.msg) }).unwrap();
            // o PC tem que desligar: o celular não pode ficar com o código na tela
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            read_json::<Hs>(&mut s).is_err_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof || e.kind() == std::io::ErrorKind::ConnectionReset)
        });
        let sh = pc(&[]);
        let ann = lumicam_proto::Announce { v: 2, id: "z".into(), name: "cel z".into(), port, pairing: true };
        sh.send(Cmd::PairWith(Found { ann, ip: "127.0.0.81".parse().unwrap() }));
        until("conectar", &sh, |s| matches!(s.pair, PairState::Connecting(_)));
        sh.send(Cmd::PairCancel);
        until("cancelar", &sh, |s| s.pair == PairState::Idle);
        assert!(slow.join().unwrap(), "a conexão do pareamento cancelado ficou aberta");
        assert_eq!(sh.status().pair, PairState::Idle, "o pareamento cancelado voltou para a tela");
        sh.send(Cmd::Quit);
    }

    #[test]
    fn pairing_a_second_phone_adds_it_and_uses_it() {
        let _a = phone("a", "127.0.0.71");
        let sh = pc(&[("a", "127.0.0.71")]);
        live(&sh, "a");
        let b = FakePhone::start("127.0.0.72", "b", "cel b", &[]).unwrap();
        let found = Found {
            ann: lumicam_proto::Announce { v: 2, id: "b".into(), name: "cel b".into(), port: b.0.port, pairing: true },
            ip: "127.0.0.72".parse().unwrap(),
        };
        let waiting = |s: &Status| matches!(s.pair, PairState::WaitingCode(_));
        // código errado: nada muda
        sh.send(Cmd::PairWith(found.clone()));
        until("pedir o código", &sh, waiting);
        sh.send(Cmd::PairCode("nao-e".into()));
        until("recusar", &sh, |s| matches!(s.pair, PairState::Failed(_)));
        assert_eq!(sh.cfg().devices.len(), 1);
        assert_eq!(sh.status().current, "a");
        // código certo
        sh.send(Cmd::PairWith(found));
        until("pedir o código", &sh, waiting);
        let code = b.0.code.lock().unwrap().clone().unwrap();
        sh.send(Cmd::PairCode(code));
        live(&sh, "b");
        let ids: Vec<String> = sh.cfg().devices.into_iter().map(|d| d.id).collect();
        assert_eq!(ids, ["a", "b"], "o primeiro continua pareado");
        sh.send(Cmd::Quit);
    }
}
