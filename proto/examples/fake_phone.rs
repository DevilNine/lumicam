//! Celular simulado: fala o protocolo do Lumicam de verdade (busca, pareamento e conexão cifrada)
//! sem precisar de um aparelho. Serve para testar dois celulares ao mesmo tempo. Sem opção, o vídeo é
//! falso; com `--video=30` no fim da linha, manda H.264 de verdade (1080p, imagem gerada, 30 FPS),
//! para medir RAM, CPU e FPS do app do PC.
//!
//! Só atende no endereço dado; use 127.0.0.x para ficar dentro deste PC (e sem aviso do firewall):
//!   cargo run -p lumicam-proto --example fake_phone -- 127.0.0.2 id-do-celular "Nome" <pc_id> <chave em hex>
//! Digite "fechar" + Enter (ou feche o processo) para simular o app fechado.
use lumicam_proto::*;
use std::collections::HashMap;
use std::io;
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[allow(dead_code)]
pub struct Inner {
    pub id: String,
    pub name: String,
    pub port: u16,
    /// PCs pareados: pc_id -> chave
    pub keys: Mutex<HashMap<String, [u8; 32]>>,
    /// código na "tela" durante o pareamento
    pub code: Mutex<Option<String>>,
    /// sessões abertas agora
    pub sessions: AtomicUsize,
    /// sessões abertas desde o início
    pub total: AtomicUsize,
    /// H.264 mandado em laço (começa num quadro-chave); vazio = vídeo falso
    video: Vec<Vec<u8>>,
    fps: u32,
    stop: AtomicBool,
    socks: Mutex<Vec<TcpStream>>,
}

pub struct FakePhone(pub Arc<Inner>);

impl FakePhone {
    pub fn start(ip: &str, id: &str, name: &str, keys: &[(&str, [u8; 32])]) -> io::Result<FakePhone> {
        Self::with_video(ip, id, name, keys, vec![], 10)
    }

    /// `video`: um pacote H.264 por quadro, mandados em laço a `fps` por segundo.
    pub fn with_video(ip: &str, id: &str, name: &str, keys: &[(&str, [u8; 32])], video: Vec<Vec<u8>>, fps: u32) -> io::Result<FakePhone> {
        let udp = UdpSocket::bind((ip, UDP_PORT))?;
        udp.set_read_timeout(Some(Duration::from_millis(50)))?;
        let tcp = TcpListener::bind((ip, 0))?;
        tcp.set_nonblocking(true)?;
        let me = Arc::new(Inner {
            id: id.into(),
            name: name.into(),
            port: tcp.local_addr()?.port(),
            keys: Mutex::new(keys.iter().map(|(p, k)| (p.to_string(), *k)).collect()),
            code: Mutex::new(None),
            sessions: AtomicUsize::new(0),
            total: AtomicUsize::new(0),
            video,
            fps,
            stop: AtomicBool::new(false),
            socks: Mutex::new(Vec::new()),
        });
        let a = me.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 256];
            while !a.stop.load(Ordering::SeqCst) {
                if let Ok((n, from)) = udp.recv_from(&mut buf) {
                    if buf[..n].starts_with(b"LUMICAM?") {
                        let ann = Announce { v: VERSION, id: a.id.clone(), name: a.name.clone(), port: a.port, pairing: true };
                        let _ = udp.send_to(&encode_announce(&ann), from);
                    }
                }
            }
        });
        let a = me.clone();
        std::thread::spawn(move || {
            while !a.stop.load(Ordering::SeqCst) {
                match tcp.accept() {
                    Ok((s, _)) => {
                        let a = a.clone();
                        std::thread::spawn(move || {
                            let _ = s.set_nonblocking(false);
                            if let Ok(c) = s.try_clone() {
                                a.socks.lock().unwrap().push(c);
                            }
                            if let Err(e) = handle(&a, s) {
                                println!("{}: conexão terminou: {e}", a.name);
                            }
                        });
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        });
        Ok(FakePhone(me))
    }
}

/// Fechar o app: some da rede e derruba as conexões.
impl Drop for FakePhone {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::SeqCst);
        for s in self.0.socks.lock().unwrap().drain(..) {
            let _ = s.shutdown(Shutdown::Both);
        }
        // a porta da busca só fica livre quando a thread sair
        std::thread::sleep(Duration::from_millis(120));
    }
}

fn bad(m: &str) -> io::Error {
    io::Error::other(m.to_string())
}

fn handle(me: &Arc<Inner>, mut s: TcpStream) -> io::Result<()> {
    let Hs::Hello { pc_id, pair, nonce: nc, .. } = read_json(&mut s)? else { return Err(bad("esperava Hello")) };
    if pair {
        let code = random_code();
        println!("{}: código {code}", me.name);
        *me.code.lock().unwrap() = Some(code.clone());
        let side = pair::Side::phone(&code, &pc_id, &me.id);
        write_json(&mut s, &Hs::PairStart { device_id: me.id.clone(), name: me.name.clone(), spake: hex::encode(&side.msg) })?;
        let Hs::PairSpake { spake } = read_json(&mut s)? else { return Err(bad("esperava PairSpake")) };
        let key = side.finish(&hex::decode(spake).map_err(|_| bad("spake"))?).ok_or_else(|| bad("spake"))?;
        let Hs::PairConfirm { mac } = read_json(&mut s)? else { return Err(bad("esperava PairConfirm")) };
        if !pair::check(&pair::confirm_pc(&key), &mac) {
            return write_json(&mut s, &Hs::Error { code: "wrong_code".into(), msg: String::new() });
        }
        me.keys.lock().unwrap().insert(pc_id, key);
        return write_json(&mut s, &Hs::PairOk { mac: pair::confirm_phone(&key) });
    }
    let key = me.keys.lock().unwrap().get(&pc_id).copied();
    let Some(key) = key else {
        return write_json(&mut s, &Hs::Error { code: "not_paired".into(), msg: String::new() });
    };
    let np = random_hex(16);
    let mac = auth::phone_mac(&key, &pc_id, &me.id, &nc, &np);
    write_json(&mut s, &Hs::Challenge { device_id: me.id.clone(), name: me.name.clone(), nonce: np.clone(), mac })?;
    let Hs::Response { mac } = read_json(&mut s)? else { return Err(bad("esperava Response")) };
    if !auth::check(&auth::pc_mac(&key, &pc_id, &me.id, &nc, &np), &mac) {
        return Err(bad("PC não provou a chave"));
    }
    println!("{}: PC conectado", me.name);
    me.sessions.fetch_add(1, Ordering::SeqCst);
    me.total.fetch_add(1, Ordering::SeqCst);
    let r = session(me, s, &auth::session_keys(&key, &nc, &np));
    me.sessions.fetch_sub(1, Ordering::SeqCst);
    r
}

fn session(me: &Arc<Inner>, mut s: TcpStream, keys: &([u8; 32], [u8; 32])) -> io::Result<()> {
    let (mut opener, mut sealer) = (Opener::new(&keys.0), Sealer::new(&keys.1));
    let mut w = s.try_clone()?;
    let (a, on) = (me.clone(), Arc::new(AtomicBool::new(true)));
    // câmera ligada (Start/Stop do PC) e "próximo quadro tem que ser chave"
    let (cam, key) = (Arc::new(AtomicBool::new(me.video.is_empty())), Arc::new(AtomicBool::new(false)));
    let (on2, cam2, key2) = (on.clone(), cam.clone(), key.clone());
    std::thread::spawn(move || {
        let step = Duration::from_secs(1) / a.fps.max(1);
        let (t0, mut n, mut i) = (Instant::now(), 0u32, 0usize);
        while on2.load(Ordering::SeqCst) && !a.stop.load(Ordering::SeqCst) {
            // o vídeo falso manda um Status por quadro; o de verdade, dois por segundo como o app
            if a.video.is_empty() || n % (a.fps / 2).max(1) == 0 {
                let st = Msg::Status(Status { battery: 50, streaming: cam2.load(Ordering::SeqCst), ..Default::default() });
                if sealer.send(&mut w, &st).is_err() {
                    break;
                }
            }
            if cam2.load(Ordering::SeqCst) {
                let pts = (step * n).as_micros() as u64;
                if key2.swap(false, Ordering::SeqCst) {
                    i = 0;
                }
                let (flags, data) = match a.video.get(i) {
                    Some(d) => (if i == 0 { VF_KEY } else { 0 }, d.clone()),
                    None => (VF_KEY, vec![0, 0, 0, 1, 0x65, 0]),
                };
                i = (i + 1) % a.video.len().max(1);
                if sealer.send(&mut w, &Msg::Video { flags, pts, data }).is_err() {
                    break;
                }
            }
            n += 1;
            std::thread::sleep((step * n).saturating_sub(t0.elapsed()));
        }
    });
    loop {
        match opener.recv(&mut s) {
            Ok(Msg::Control(Control::Start(_))) => {
                key.store(true, Ordering::SeqCst);
                cam.store(true, Ordering::SeqCst);
            }
            Ok(Msg::Control(Control::Stop)) if !me.video.is_empty() => cam.store(false, Ordering::SeqCst),
            Ok(Msg::Control(Control::KeyFrame)) => key.store(true, Ordering::SeqCst),
            Ok(_) => {}
            Err(e) => {
                on.store(false, Ordering::SeqCst);
                return Err(e);
            }
        }
    }
}

/// `n` quadros 1080p de imagem gerada (fundo que anda, "pessoa" clara que balança e ruído de
/// câmera), em H.264 a 8 Mb/s, o padrão do app. O primeiro é um quadro-chave.
#[allow(dead_code)]
pub fn sample_video(n: usize, fps: u32) -> Vec<Vec<u8>> {
    use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate};
    let (w, h) = (1920usize, 1080usize);
    let cfg = EncoderConfig::new().skip_frames(false).bitrate(BitRate::from_bps(8_000_000)).max_frame_rate(FrameRate::from_hz(fps as f32));
    let mut enc = Encoder::with_api_config(openh264::OpenH264API::from_source(), cfg).expect("codificador");
    let mut seed = 0x2545_F491u32;
    (0..n)
        .map(|i| {
            // vai e volta dentro do laço: a emenda não dá um salto na imagem
            let sway = ((i as f32 / n as f32 * std::f32::consts::TAU).sin() * 120.0) as isize;
            let mut yuv = vec![128u8; w * h * 3 / 2];
            for y in 0..h {
                for x in 0..w {
                    let dx = x as isize - 960 - sway;
                    let head = dx * dx + (y as isize - 380) * (y as isize - 380) < 170 * 170;
                    let body = y > 540 && dx.unsigned_abs() < 330;
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    let base = if head { 190 } else if body { 150 } else { 50 + ((x + y) / 24 % 2) * 40 };
                    yuv[y * w + x] = (base + (seed % 7) as usize) as u8;
                }
            }
            enc.encode(&openh264::formats::YUVBuffer::from_vec(yuv, w, h)).expect("codificar").to_vec()
        })
        .collect()
}
#[allow(dead_code)]
fn main() {
    let (opts, a): (Vec<String>, Vec<String>) = std::env::args().skip(1).partition(|x| x.starts_with("--video="));
    let fps: Option<u32> = opts.first().and_then(|o| o[8..].parse().ok()).filter(|f| (1..=60).contains(f));
    let [ip, id, name, rest @ ..] = a.as_slice() else {
        eprintln!("uso: fake_phone <ip> <id> <nome> [pc_id chave_hex] [--video=FPS]");
        return;
    };
    let keys: Vec<(&str, [u8; 32])> = match rest {
        [pc, k] => vec![(pc.as_str(), key_from_hex(k).expect("chave em hex (64 letras)"))],
        _ => vec![],
    };
    let video = fps.map(|f| sample_video(2 * f as usize, f)).unwrap_or_default();
    let _phone = FakePhone::with_video(ip, id, name, &keys, video, fps.unwrap_or(10)).expect("porta da busca ocupada nesse endereço");
    println!("{name} aberto em {ip}");
    let mut l = String::new();
    // sem teclado (aberto por script): fica no ar até o processo ser fechado
    while io::stdin().read_line(&mut l).map(|n| n > 0).unwrap_or(false) {
        if l.trim() == "fechar" {
            return;
        }
        l.clear();
    }
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}
