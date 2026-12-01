//! Servidor do celular: responde à descoberta (UDP), aceita o PC (TCP), pareia, autentica e
//! liga/desliga a câmera conforme os comandos. A câmera só fica ligada enquanto o PC pede.
use crate::audio::AudioOut;
use crate::camera::{self, CamExtra, CamStream, EncCtl};
use crate::store::Store;
use lumicam_proto::*;
use serde::Serialize;
use std::collections::VecDeque;
use std::io;
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Serialize, Default, Clone)]
pub struct UiState {
    pub ip: String,
    pub id: String,
    pub connected: bool,
    pub pc: String,
    pub streaming: bool,
    pub info: String,
    pub pair_code: Option<String>,
    pub paired: usize,
    pub error: String,
    pub enc_fps: f32,
    pub audio: bool,
    pub audio_eco: bool,
}

pub struct App {
    pub name: String,
    store: Mutex<Store>,
    pub pairing_allowed: AtomicBool,
    ui: Mutex<UiState>,
    events: Mutex<VecDeque<String>>,
    ev_cv: Condvar,
    battery: Mutex<(i32, f32, bool)>,
    current_ma: std::sync::atomic::AtomicI32,
    cams: OnceLock<Vec<(CamInfo, CamExtra)>>,
    /// conexão ativa (só uma por vez; uma nova derruba a antiga)
    active: Mutex<Option<(u64, TcpStream)>>,
    conn_seq: AtomicU64,
}

static APP: OnceLock<Arc<App>> = OnceLock::new();

pub fn get() -> Option<Arc<App>> {
    APP.get().cloned()
}

pub fn start(files_dir: &str, name: &str) {
    if APP.get().is_some() {
        return;
    }
    let store = Store::load(files_dir);
    let app = Arc::new(App {
        name: name.to_string(),
        ui: Mutex::new(UiState { id: store.device_id.clone(), paired: store.pcs.len(), ..Default::default() }),
        store: Mutex::new(store),
        pairing_allowed: AtomicBool::new(false),
        events: Mutex::new(VecDeque::new()),
        ev_cv: Condvar::new(),
        battery: Mutex::new((-1, 0.0, false)),
        current_ma: std::sync::atomic::AtomicI32::new(0),
        cams: OnceLock::new(),
        active: Mutex::new(None),
        conn_seq: AtomicU64::new(0),
    });
    if APP.set(app.clone()).is_err() {
        return;
    }
    let a = app.clone();
    std::thread::Builder::new().name("descoberta".into()).spawn(move || discovery(a)).ok();
    let a = app.clone();
    std::thread::Builder::new().name("servidor".into()).spawn(move || server(a)).ok();
    log::info!("Lumicam iniciado, id {}", app.store.lock().unwrap().device_id);
}

impl App {
    fn device_id(&self) -> String {
        self.store.lock().unwrap().device_id.clone()
    }

    pub fn event(&self, e: &str) {
        let mut q = self.events.lock().unwrap();
        q.push_back(e.to_string());
        while q.len() > 50 {
            q.pop_front();
        }
        self.ev_cv.notify_all();
    }

    pub fn wait_event(&self, timeout: Duration) -> Option<String> {
        let q = self.events.lock().unwrap();
        let (mut q, _) = self.ev_cv.wait_timeout_while(q, timeout, |q| q.is_empty()).unwrap();
        q.pop_front()
    }

    pub fn ui_json(&self) -> String {
        let mut ui = self.ui.lock().unwrap().clone();
        ui.ip = local_ip();
        ui.paired = self.store.lock().unwrap().pcs.len();
        serde_json::to_string(&ui).unwrap_or_default()
    }

    fn ui<F: FnOnce(&mut UiState)>(&self, f: F) {
        f(&mut self.ui.lock().unwrap());
    }

    pub fn set_battery(&self, level: i32, temp_c: f32, charging: bool, current_ma: i32) {
        *self.battery.lock().unwrap() = (level, temp_c, charging);
        self.current_ma.store(current_ma, Ordering::Relaxed);
    }

    pub fn streaming(&self) -> bool {
        self.ui.lock().unwrap().streaming
    }

    pub fn forget_all(&self) {
        self.store.lock().unwrap().forget_all();
        if let Some((_, s)) = self.active.lock().unwrap().take() {
            let _ = s.shutdown(Shutdown::Both);
        }
        self.event("forgot");
    }

    pub fn set_pairing(&self, on: bool) {
        self.pairing_allowed.store(on, Ordering::SeqCst);
    }

    fn cams(&self) -> &Vec<(CamInfo, CamExtra)> {
        self.cams.get_or_init(camera::query_cameras)
    }
}

/// IP do celular na rede (sem mandar pacote nenhum: só pergunta a rota).
pub fn local_ip() -> String {
    UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("192.168.0.1:9")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "sem Wi-Fi".into())
}

fn discovery(app: Arc<App>) {
    loop {
        let sock = match UdpSocket::bind(("0.0.0.0", UDP_PORT)) {
            Ok(s) => s,
            Err(e) => {
                log::error!("UDP {UDP_PORT}: {e}");
                std::thread::sleep(Duration::from_secs(3));
                continue;
            }
        };
        let _ = sock.set_broadcast(true);
        let mut buf = [0u8; 256];
        loop {
            let (n, from) = match sock.recv_from(&mut buf) {
                Ok(v) => v,
                Err(_) => break,
            };
            if !buf[..n].starts_with(b"LUMICAM?") {
                continue;
            }
            let a = Announce {
                v: VERSION,
                id: app.device_id(),
                name: app.name.clone(),
                port: TCP_PORT,
                pairing: app.pairing_allowed.load(Ordering::SeqCst),
            };
            let _ = sock.send_to(&encode_announce(&a), from);
        }
    }
}

fn server(app: Arc<App>) {
    loop {
        let l = match TcpListener::bind(("0.0.0.0", TCP_PORT)) {
            Ok(l) => l,
            Err(e) => {
                log::error!("TCP {TCP_PORT}: {e}");
                std::thread::sleep(Duration::from_secs(3));
                continue;
            }
        };
        // teto de conexões ao mesmo tempo: um PC usa 1–2; o resto é engano ou alguém enchendo a fila
        static OPEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        for s in l.incoming() {
            let Ok(s) = s else { continue };
            if OPEN.load(Ordering::SeqCst) >= 8 {
                let _ = s.shutdown(Shutdown::Both);
                continue;
            }
            OPEN.fetch_add(1, Ordering::SeqCst);
            let a = app.clone();
            let spawned = std::thread::Builder::new()
                .name("conexao".into())
                .spawn(move || {
                    let peer = s.peer_addr().map(|p| p.to_string()).unwrap_or_default();
                    if let Err(e) = handle(&a, s) {
                        log::info!("conexão {peer} terminou: {e}");
                    }
                    OPEN.fetch_sub(1, Ordering::SeqCst);
                });
            if spawned.is_err() {
                OPEN.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }
}

fn err(m: &str) -> io::Error {
    io::Error::other(m.to_string())
}

fn handle(app: &Arc<App>, mut s: TcpStream) -> io::Result<()> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(8)))?;
    s.set_write_timeout(Some(Duration::from_secs(4)))?;
    let hello: Hs = read_json(&mut s)?;
    let Hs::Hello { v: _, pc_id, pc_name, pair, nonce: nc } = hello else {
        return Err(err("esperava Hello"));
    };
    let dev = app.device_id();

    if pair {
        return pairing(app, s, &pc_id, &pc_name, &dev);
    }

    let Some(key) = app.store.lock().unwrap().key_for(&pc_id) else {
        write_json(&mut s, &Hs::Error { code: "not_paired".into(), msg: "not_paired".into() })?;
        return Err(err("PC não pareado"));
    };
    let np = random_hex(16);
    write_json(
        &mut s,
        &Hs::Challenge { device_id: dev.clone(), name: app.name.clone(), nonce: np.clone(), mac: auth::phone_mac(&key, &pc_id, &dev, &nc, &np) },
    )?;
    let Hs::Response { mac } = read_json(&mut s)? else { return Err(err("esperava Response")) };
    if !auth::check(&auth::pc_mac(&key, &pc_id, &dev, &nc, &np), &mac) {
        return Err(err("PC não provou a chave"));
    }
    let (k_in, k_out) = auth::session_keys(&key, &nc, &np);
    session(app, s, &pc_name, Opener::new(&k_in), Sealer::new(&k_out))
}

/// Um pareamento por vez (sem isso, quem está na rede abriria centenas de conexões em paralelo).
static PAIR_BUSY: AtomicBool = AtomicBool::new(false);
/// Erros seguidos e quando foi o último: 5 erros fecham o pareamento por 1 minuto.
static PAIR_FAILS: Mutex<(u32, Option<Instant>)> = Mutex::new((0, None));

fn pairing(app: &Arc<App>, mut s: TcpStream, pc_id: &str, pc_name: &str, dev: &str) -> io::Result<()> {
    if !app.pairing_allowed.load(Ordering::SeqCst) {
        write_json(
            &mut s,
            &Hs::Error { code: "pairing_closed".into(), msg: "pairing_closed".into() },
        )?;
        return Err(err("pareamento fechado"));
    }
    {
        let f = PAIR_FAILS.lock().unwrap();
        if f.0 >= 5 && f.1.map(|t| t.elapsed() < Duration::from_secs(60)).unwrap_or(false) {
            let _ = write_json(&mut s, &Hs::Error { code: "pairing_locked".into(), msg: "pairing_locked".into() });
            return Err(err("pareamento bloqueado por 1 minuto (muitos códigos errados)"));
        }
    }
    if PAIR_BUSY.swap(true, Ordering::SeqCst) {
        let _ = write_json(&mut s, &Hs::Error { code: "pairing_busy".into(), msg: "pairing_busy".into() });
        return Err(err("já há um pareamento em andamento"));
    }
    struct Release;
    impl Drop for Release {
        fn drop(&mut self) {
            PAIR_BUSY.store(false, Ordering::SeqCst);
        }
    }
    let _release = Release;
    let code = random_code();
    app.ui(|u| u.pair_code = Some(code.clone()));
    app.event("pair_code");
    let result = (|| -> io::Result<()> {
        let side = pair::Side::phone(&code, pc_id, dev);
        write_json(&mut s, &Hs::PairStart { device_id: dev.into(), name: app.name.clone(), spake: hex::encode(&side.msg) })?;
        // a pessoa tem até 3 minutos para digitar o código no PC
        s.set_read_timeout(Some(Duration::from_secs(180)))?;
        let Hs::PairSpake { spake } = read_json(&mut s)? else { return Err(err("esperava PairSpake")) };
        let other = hex::decode(spake).map_err(|_| err("spake inválido"))?;
        let key = side.finish(&other).ok_or_else(|| err("spake falhou"))?;
        let Hs::PairConfirm { mac } = read_json(&mut s)? else { return Err(err("esperava PairConfirm")) };
        if !pair::check(&pair::confirm_pc(&key), &mac) {
            let _ = write_json(&mut s, &Hs::Error { code: "wrong_code".into(), msg: "wrong_code".into() });
            return Err(err("código errado"));
        }
        app.store.lock().unwrap().add(pc_id, pc_name, &key);
        write_json(&mut s, &Hs::PairOk { mac: pair::confirm_phone(&key) })?;
        log::info!("pareado com {pc_name}");
        Ok(())
    })();
    app.ui(|u| u.pair_code = None);
    app.event(if result.is_ok() { "paired" } else { "pair_failed" });
    {
        let mut f = PAIR_FAILS.lock().unwrap();
        if result.is_ok() {
            *f = (0, None);
        } else {
            // janela de 1 minuto: erro antigo não conta
            if f.1.map(|t| t.elapsed() > Duration::from_secs(60)).unwrap_or(true) {
                f.0 = 0;
            }
            *f = (f.0 + 1, Some(Instant::now()));
        }
    }
    if result.is_err() {
        // freia tentativas seguidas: com o bloqueio de 1 min a cada 5 erros, dá ~6 mil chutes por dia (1 milhão de códigos)
        std::thread::sleep(Duration::from_secs(2));
    }
    result
}

/// Fila de vídeo entre o codificador e a rede, com controle de congestionamento.
///
/// O problema que resolve: com o Wi-Fi oscilando, cada quadro escrito direto no TCP ficava
/// esperando no buffer do sistema; quando a rede voltava, o PC recebia segundos de vídeo
/// velho e o atraso nunca mais diminuía. Agora:
/// * antes de enfileirar, mede quanto o TCP ainda não conseguiu entregar (TIOCOUTQ);
/// * passou de ~250 ms de vídeo (ou a fila local tem 3 quadros): descarta este quadro e todos
///   até o próximo quadro-chave, que é pedido na hora (a imagem pula para o presente);
/// * a cada aperto a taxa cai 30%; depois de 4 s sem aperto sobe 15% até o valor escolhido.
struct VideoQ {
    q: Mutex<VecDeque<Msg>>,
    cv: Condvar,
    dropping: AtomicBool,
    drops: AtomicU64,
    last_cong: Mutex<Option<Instant>>,
}

impl VideoQ {
    fn new() -> VideoQ {
        VideoQ { q: Mutex::new(VecDeque::new()), cv: Condvar::new(), dropping: AtomicBool::new(false), drops: AtomicU64::new(0), last_cong: Mutex::new(None) }
    }

    fn offer(&self, fd: i32, ctl: &EncCtl, flags: u8, pts: u64, data: &[u8]) {
        let key = flags & (VF_KEY | VF_CONFIG) != 0;
        if self.dropping.load(Ordering::Relaxed) {
            if !key {
                self.drops.fetch_add(1, Ordering::Relaxed);
                return;
            }
            self.dropping.store(false, Ordering::Relaxed);
        }
        let rate = ctl.bitrate.load(Ordering::Relaxed).max(1_000_000) as usize;
        let limit = (rate / 8 / 4).max(160_000); // ~250 ms de vídeo
        let unsent = net_unsent(fd);
        let mut q = self.q.lock().unwrap();
        if !key && (unsent > limit || q.len() >= 3) {
            drop(q);
            self.dropping.store(true, Ordering::Relaxed);
            self.drops.fetch_add(1, Ordering::Relaxed);
            ctl.want_key.store(true, Ordering::Relaxed);
            self.congested(ctl);
            return;
        }
        if key && q.len() >= 2 {
            // o quadro-chave novo torna os anteriores inúteis
            let n = q.len() as u64;
            q.clear();
            self.drops.fetch_add(n, Ordering::Relaxed);
        }
        q.push_back(Msg::Video { flags, pts, data: data.to_vec() });
        self.cv.notify_one();
    }

    fn congested(&self, ctl: &EncCtl) {
        let mut last = self.last_cong.lock().unwrap();
        // um corte por aperto (a rajada de descartes do mesmo aperto não derruba a taxa a zero)
        if last.map(|t| t.elapsed() < Duration::from_millis(700)).unwrap_or(false) {
            return;
        }
        *last = Some(Instant::now());
        let target = ctl.target.load(Ordering::Relaxed);
        let floor = (target / 4).max(1_000_000);
        let cur = ctl.bitrate.load(Ordering::Relaxed);
        let new = (cur as u64 * 7 / 10).max(floor as u64) as u32;
        if new != cur {
            ctl.bitrate.store(new, Ordering::Relaxed);
            log::info!("rede apertada: taxa {} -> {} kb/s", cur / 1000, new / 1000);
        }
    }

    /// Chamado a cada ~2 s: devolve a taxa aos poucos quando a rede acalma.
    fn recover(&self, ctl: &EncCtl) {
        let calm = self.last_cong.lock().unwrap().map(|t| t.elapsed() > Duration::from_secs(4)).unwrap_or(true);
        let (cur, target) = (ctl.bitrate.load(Ordering::Relaxed), ctl.target.load(Ordering::Relaxed));
        if calm && cur < target {
            ctl.bitrate.store((cur as u64 * 115 / 100).min(target as u64) as u32, Ordering::Relaxed);
        }
    }

    fn pop(&self, wait: Duration) -> Option<Msg> {
        let q = self.q.lock().unwrap();
        let (mut q, _) = self.cv.wait_timeout_while(q, wait, |q| q.is_empty()).unwrap();
        q.pop_front()
    }

    fn clear(&self) {
        self.q.lock().unwrap().clear();
        self.dropping.store(false, Ordering::Relaxed);
    }
}

/// Bytes que o TCP ainda não entregou (na fila de envio ou sem confirmação).
fn net_unsent(fd: i32) -> usize {
    #[cfg(target_os = "android")]
    unsafe {
        let mut n: libc::c_int = 0;
        if libc::ioctl(fd, libc::TIOCOUTQ as _, &mut n) == 0 {
            return n.max(0) as usize;
        }
    }
    let _ = fd;
    0
}

/// Fila de envio do sistema pequena: o que não couber espera na nossa fila (que sabe descartar).
fn small_send_buffer(s: &TcpStream) {
    #[cfg(target_os = "android")]
    unsafe {
        use std::os::fd::AsRawFd;
        let v: libc::c_int = 256 * 1024;
        libc::setsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_SNDBUF, &v as *const _ as *const libc::c_void, std::mem::size_of::<libc::c_int>() as u32);
    }
    let _ = s;
}

fn raw_fd(s: &TcpStream) -> i32 {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        s.as_raw_fd()
    }
    #[cfg(not(unix))]
    {
        let _ = s;
        -1
    }
}

fn session(app: &Arc<App>, s: TcpStream, pc_name: &str, mut opener: Opener, sealer: Sealer) -> io::Result<()> {
    let my = app.conn_seq.fetch_add(1, Ordering::SeqCst) + 1;
    if let Some((_, old)) = app.active.lock().unwrap().replace((my, s.try_clone()?)) {
        let _ = old.shutdown(Shutdown::Both);
    }
    s.set_read_timeout(Some(Duration::from_secs(7)))?;
    small_send_buffer(&s);
    let fd = raw_fd(&s);
    let writer = Arc::new(Mutex::new((s.try_clone()?, sealer)));
    let alive = Arc::new(AtomicBool::new(true));
    app.ui(|u| {
        u.connected = true;
        u.pc = pc_name.into();
        u.error.clear();
    });
    app.event("connected");
    log::info!("PC {pc_name} conectado");

    let send = {
        let (w, alive) = (writer.clone(), alive.clone());
        move |m: &Msg| -> bool {
            if !alive.load(Ordering::Relaxed) {
                return false;
            }
            let mut g = w.lock().unwrap();
            let (sock, sealer) = &mut *g;
            if sealer.send(sock, m).is_err() {
                alive.store(false, Ordering::Relaxed);
                let _ = sock.shutdown(Shutdown::Both);
                return false;
            }
            true
        }
    };

    let stream: Arc<Mutex<Option<CamStream>>> = Arc::new(Mutex::new(None));
    let last_error = Arc::new(Mutex::new(None::<String>));
    let vq = Arc::new(VideoQ::new());
    let ctl = Arc::new(EncCtl::default());
    let audio: Arc<Mutex<Option<AudioOut>>> = Arc::new(Mutex::new(None));

    // envio do vídeo: tira da fila e escreve no TCP (pode bloquear sem segurar o codificador)
    let sender_thread = {
        let (vq, alive, send) = (vq.clone(), alive.clone(), send.clone());
        std::thread::Builder::new()
            .name("envio-video".into())
            .spawn(move || {
                while alive.load(Ordering::Relaxed) {
                    if let Some(m) = vq.pop(Duration::from_millis(200)) {
                        if !send(&m) {
                            break;
                        }
                    }
                }
            })
            .ok()
    };

    // status a cada 2 s (bateria, temperatura, câmera) e vigia de câmera perdida
    let status_thread = {
        let (app, alive, stream, last_error, send, vq, ctl, audio) =
            (app.clone(), alive.clone(), stream.clone(), last_error.clone(), send.clone(), vq.clone(), ctl.clone(), audio.clone());
        std::thread::spawn(move || {
            let mut first = true;
            let mut cpu_prev = (cpu_ticks(), Instant::now());
            while alive.load(Ordering::Relaxed) {
                let (bat, temp, chg) = *app.battery.lock().unwrap();
                let ticks = cpu_ticks();
                let dt = cpu_prev.1.elapsed().as_secs_f32().max(0.1);
                // tiques de 10 ms (CLK_TCK = 100 no Android)
                let app_cpu = ticks.saturating_sub(cpu_prev.0) as f32 / dt;
                cpu_prev = (ticks, Instant::now());
                let mut st = Status {
                    battery: bat,
                    temp_c: temp,
                    charging: chg,
                    current_ma: app.current_ma.load(Ordering::Relaxed),
                    app_cpu,
                    cameras: if first { app.cams().iter().map(|c| c.0.clone()).collect() } else { vec![] },
                    error: last_error.lock().unwrap().clone(),
                    drops: vq.drops.load(Ordering::Relaxed),
                    ..Default::default()
                };
                {
                    let mut g = stream.lock().unwrap();
                    if let Some(cs) = g.as_ref() {
                        if !cs.alive() {
                            *g = None;
                            *last_error.lock().unwrap() = Some("err.camera_lost".into());
                            app.ui(|u| u.streaming = false);
                            app.event("streaming_off");
                        }
                    }
                    if let Some(cs) = g.as_ref() {
                        vq.recover(&ctl);
                        st.streaming = true;
                        st.camera = cs.cfg.camera.clone();
                        st.width = cs.cfg.width;
                        st.height = cs.cfg.height;
                        st.fps = cs.cfg.fps;
                        st.enc_fps = cs.enc_fps.load(Ordering::Relaxed) as f32 / 10.0;
                        st.bitrate_now = ctl.bitrate.load(Ordering::Relaxed);
                        app.ui(|u| u.enc_fps = st.enc_fps);
                    }
                }
                if let Some(a) = audio.lock().unwrap().as_ref() {
                    st.audio = true;
                    st.audio_buf_ms = a.queued_ms();
                    st.audio_drops = a.drops.load(Ordering::Relaxed);
                }
                if !send(&Msg::Status(st)) {
                    break;
                }
                first = false;
                for _ in 0..20 {
                    if !alive.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })
    };

    let set_audio = |a: Option<AudioOut>| {
        let on = a.is_some();
        let eco = a.as_ref().map(|x| x.cfg.eco()).unwrap_or(false);
        let was = std::mem::replace(&mut *audio.lock().unwrap(), a).is_some();
        if on {
            app.ui(|u| {
                u.audio = true;
                u.audio_eco = eco;
            });
            app.event(if eco { "audio_on_eco" } else { "audio_on_low" });
        } else if was {
            app.ui(|u| u.audio = false);
            app.event("audio_off");
        }
    };

    let mut rd = s.try_clone()?;
    let res: io::Result<()> = loop {
        let m = match opener.recv(&mut rd) {
            Ok(m) => m,
            Err(e) => break Err(e),
        };
        let c = match m {
            Msg::Control(c) => c,
            Msg::Audio { seq, data } => {
                let mut g = audio.lock().unwrap();
                let mut reopen = None;
                if let Some(a) = g.as_mut() {
                    if a.dead() {
                        // a saída de áudio trocou (fone, Bluetooth): abre de novo na nova
                        reopen = Some(a.cfg.clone());
                    } else {
                        a.push(seq, &data);
                    }
                }
                if let Some(cfg) = reopen {
                    *g = None;
                    *g = AudioOut::start(&cfg).ok();
                }
                continue;
            }
            _ => continue,
        };
        match c {
            Control::Ping => {}
            Control::Start(cfg) => {
                let mut g = stream.lock().unwrap();
                let live = g.as_ref().map(|c| c.live()).unwrap_or_default();
                *g = None; // fecha a anterior antes de abrir outra
                vq.clear();
                let (vq2, ctl2) = (vq.clone(), ctl.clone());
                let sink: camera::Sink = Box::new(move |flags, pts, data| {
                    vq2.offer(fd, &ctl2, flags, pts, data);
                    true
                });
                match CamStream::start(&cfg, app.cams(), live, ctl.clone(), sink) {
                    Ok(cs) => {
                        let info = format!("{}×{} · {} FPS", cs.cfg.width, cs.cfg.height, cs.cfg.fps);
                        *g = Some(cs);
                        *last_error.lock().unwrap() = None;
                        app.ui(|u| {
                            u.streaming = true;
                            u.info = info;
                            u.error.clear();
                        });
                        app.event("streaming_on");
                    }
                    Err(e) => {
                        log::error!("{e}");
                        let e = format!("err.camera_open: {e}");
                        *last_error.lock().unwrap() = Some(e.clone());
                        app.ui(|u| {
                            u.streaming = false;
                            u.error = e;
                        });
                        app.event("streaming_off");
                    }
                }
            }
            Control::Stop => {
                *stream.lock().unwrap() = None;
                vq.clear();
                app.ui(|u| u.streaming = false);
                app.event("streaming_off");
            }
            Control::KeyFrame => {
                if let Some(cs) = stream.lock().unwrap().as_ref() {
                    cs.request_keyframe();
                }
            }
            Control::Set(l) => {
                if let Some(cs) = stream.lock().unwrap().as_ref() {
                    cs.set_live(&l);
                }
            }
            Control::AudioStart(cfg) => {
                set_audio(None);
                match AudioOut::start(&cfg) {
                    Ok(a) => set_audio(Some(a)),
                    Err(e) => {
                        log::error!("{e}");
                        *last_error.lock().unwrap() = Some(format!("err.audio_open: {e}"));
                    }
                }
            }
            Control::AudioStop => set_audio(None),
        }
    };

    alive.store(false, Ordering::SeqCst);
    let _ = s.shutdown(Shutdown::Both);
    *stream.lock().unwrap() = None;
    set_audio(None);
    vq.cv.notify_all();
    let _ = status_thread.join();
    if let Some(t) = sender_thread {
        let _ = t.join();
    }
    let still_mine = {
        let mut a = app.active.lock().unwrap();
        if a.as_ref().map(|x| x.0) == Some(my) {
            *a = None;
            true
        } else {
            false
        }
    };
    if still_mine {
        app.ui(|u| {
            u.connected = false;
            u.streaming = false;
            u.enc_fps = 0.0;
        });
        app.event("streaming_off");
        app.event("disconnected");
    }
    log::info!("PC desconectado");
    res
}

/// Tempo de CPU (usuário + sistema) do processo, em tiques de 10 ms.
fn cpu_ticks() -> u64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    // depois do ")" do nome: campo 3 é o estado; utime e stime são os campos 14 e 15
    let rest = s.rsplit_once(')').map(|x| x.1).unwrap_or("");
    let f: Vec<&str> = rest.split_whitespace().collect();
    let p = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    p(11) + p(12)
}
