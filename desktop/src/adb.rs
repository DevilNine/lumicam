//! Plano B: Depuração por Wi-Fi (ADB) + scrcpy-server 5.0.1, como a ponte antiga em Python.
//! Todo comando tem tempo limite e é morto se passar dele; a saída é lida por threads soltas,
//! então nem o servidor do adb herdando o canal de saída consegue travar o app.
use crate::vcam::CREATE_NO_WINDOW;
use std::io::Read;
use std::net::{Shutdown, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SERVER_REMOTE: &str = "/data/local/tmp/scrcpy-server.jar";
const SCRCPY_VERSION: &str = "5.0.1";

fn scrcpy_dir() -> PathBuf {
    PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join("scrcpy")
}
fn adb_exe() -> PathBuf {
    scrcpy_dir().join("adb.exe")
}

pub fn available() -> bool {
    adb_exe().exists() && scrcpy_dir().join("scrcpy-server").exists()
}

fn base(serial: Option<&str>) -> Command {
    let mut c = Command::new(adb_exe());
    if let Some(s) = serial {
        c.args(["-s", s]);
    }
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

/// Roda o adb e devolve stdout+stderr; mata o processo se passar de `secs`.
pub fn run(serial: Option<&str>, args: &[&str], secs: u64) -> String {
    let mut c = base(serial);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let Ok(mut child) = c.spawn() else { return String::new() };
    let out = Arc::new(Mutex::new(Vec::<u8>::new()));
    for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
    {
        let o = out.clone();
        std::thread::spawn(move || {
            let mut p = pipe;
            let mut b = [0u8; 4096];
            while let Ok(n) = p.read(&mut b) {
                if n == 0 {
                    break;
                }
                o.lock().unwrap().extend_from_slice(&b[..n]);
            }
        });
    }
    let t = Instant::now();
    loop {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        if t.elapsed() > Duration::from_secs(secs) {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    std::thread::sleep(Duration::from_millis(60));
    let v = out.lock().unwrap().clone();
    String::from_utf8_lossy(&v).into_owned()
}

fn start_server() {
    // nasce sem nenhum canal herdado (era o que travava a versão em Python)
    if let Ok(mut c) = base(None).arg("start-server").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(15) {
            if c.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = c.kill();
    }
}

fn responds(serial: &str) -> bool {
    run(Some(serial), &["shell", "echo", "ok"], 6).contains("ok")
}

/// Escolhe na saída do `adb devices`. `exact` = só o aparelho que tem este IP; sem ele, o
/// primeiro que responder.
fn pick_device(list: &str, ip: &str, exact: bool, responds: &dyn Fn(&str) -> bool, addrs: &dyn Fn(&str) -> String) -> Option<String> {
    let is_it = |serial: &str| serial.starts_with(&format!("{ip}:")) || addrs(serial).contains(&format!(" {ip}/"));
    list.lines()
        .skip(1)
        .filter(|l| l.contains(" device "))
        .filter_map(|l| l.split_whitespace().next())
        .find(|s| (!exact || is_it(s)) && responds(s))
        .map(String::from)
}

/// Acha (e conecta se preciso) o celular pelo ADB. Devolve o serial.
///
/// `exact`: não aceita outro aparelho ligado ao PC, só o deste IP. É o caso de fechar apps no
/// celular em uso pelo Wi-Fi: com dois aparelhos no ADB, os apps fechados podiam ser os do outro.
pub fn find_device(ip: &str, exact: bool) -> Result<String, String> {
    if exact && ip.is_empty() {
        return Err(crate::i18n::t("msg.adb_searching").into());
    }
    start_server();
    let list = run(None, &["devices", "-l"], 10);
    if let Some(s) = pick_device(&list, ip, exact, &responds, &|s| run(Some(s), &["shell", "ip", "-o", "addr"], 6)) {
        return Ok(s);
    }
    if !ip.is_empty() {
        let fixed = format!("{ip}:5555");
        run(None, &["connect", &fixed], 8);
        if responds(&fixed) {
            return Ok(fixed);
        }
        run(None, &["disconnect", &fixed], 5);
    }
    for _ in 0..2 {
        for line in run(None, &["mdns", "services"], 8).lines() {
            if line.contains("_adb-tls-connect") && (ip.is_empty() || line.contains(&format!("{ip}:"))) {
                if let Some(target) = line.split_whitespace().last() {
                    run(None, &["connect", target], 8);
                    if responds(target) {
                        return Ok(target.to_string());
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(1500));
    }
    Err(crate::i18n::t("msg.adb_searching").into())
}

pub struct AdbStream {
    pub serial: String,
    pub sock: TcpStream,
    pub first: Vec<u8>,
    child: Child,
    port: u16,
}

pub struct StartCfg<'a> {
    pub camera: &'a str,
    pub width: u32,
    pub fps: u32,
    pub bitrate: u32,
}

pub fn start(serial: &str, cfg: &StartCfg, stop: &dyn Fn() -> bool) -> Result<AdbStream, String> {
    let server = scrcpy_dir().join("scrcpy-server");
    let server_s = server.to_string_lossy().into_owned();
    let r = run(Some(serial), &["push", &server_s, SERVER_REMOTE], 40);
    if r.contains("error") {
        return Err(format!("adb push falhou: {}", r.trim()));
    }
    let scid: u32 = rand_u31();
    let name = format!("scrcpy_{scid:08x}");
    let port: u16 = run(Some(serial), &["forward", "tcp:0", &format!("localabstract:{name}")], 10)
        .trim()
        .parse()
        .map_err(|_| "adb forward falhou".to_string())?;
    let args = [
        format!("scid={scid:08x}"),
        "log_level=info".into(),
        "tunnel_forward=true".into(),
        "audio=false".into(),
        "control=false".into(),
        "cleanup=true".into(),
        "raw_stream=true".into(),
        "video_source=camera".into(),
        format!("camera_id={}", cfg.camera),
        format!("max_size={}", cfg.width),
        "camera_ar=16:9".into(),
        format!("camera_fps={}", cfg.fps),
        format!("max_fps={}", cfg.fps),
        "video_codec=h264".into(),
        format!("video_bit_rate={}", cfg.bitrate),
        // Baseline: o openh264 não decodifica o High/Main do codificador MediaTek
        "video_codec_options=i-frame-interval:int=1,profile:int=1".into(),
    ];
    let mut cmd = base(Some(serial));
    cmd.args(["shell", &format!("CLASSPATH={SERVER_REMOTE}"), "app_process", "/", "com.genymobile.scrcpy.Server", SCRCPY_VERSION]);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("adb shell: {e}"))?;
    if let Some(mut out) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut b = [0u8; 2048];
            while let Ok(n) = out.read(&mut b) {
                if n == 0 {
                    break;
                }
                crate::log(&format!("[celular] {}", String::from_utf8_lossy(&b[..n]).trim()));
            }
        });
    }
    let fail = |mut child: Child, msg: String| -> Result<AdbStream, String> {
        let _ = child.kill();
        run(Some(serial), &["forward", "--remove", &format!("tcp:{port}")], 5);
        Err(msg)
    };
    // no modo "forward" o adb aceita antes do servidor estar pronto: tenta até vir vídeo
    for _ in 0..60 {
        if stop() {
            return fail(child, "cancelado".into());
        }
        if child.try_wait().ok().flatten().is_some() {
            return fail(child, "o scrcpy-server fechou (câmera ocupada por outro app?)".into());
        }
        if let Ok(mut s) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)) {
            let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
            let mut b = vec![0u8; 65536];
            if let Ok(n) = s.read(&mut b) {
                if n > 0 {
                    b.truncate(n);
                    let _ = s.set_read_timeout(Some(Duration::from_secs(6)));
                    return Ok(AdbStream { serial: serial.into(), sock: s, first: b, child, port });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    fail(child, "o celular não mandou vídeo pelo ADB".into())
}

impl AdbStream {
    pub fn close(&mut self) {
        let _ = self.sock.shutdown(Shutdown::Both);
        let _ = self.child.kill();
        let _ = self.child.wait();
        run(Some(&self.serial), &["forward", "--remove", &format!("tcp:{}", self.port)], 5);
    }
}

fn rand_u31() -> u32 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    ((t as u64 ^ (std::process::id() as u64) << 17) & 0x7FFF_FFFF) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "List of devices attached\n\
        TABLET01               device product:tab model:Tab transport_id:1\n\
        FORA01                 offline transport_id:2\n\
        adb-XY._adb-tls-connect._tcp device product:g54 model:moto transport_id:3\n\
        192.168.0.77:5555      device product:x model:Outro transport_id:4\n";

    fn addrs(s: &str) -> String {
        match s {
            "TABLET01" => "30: wlan0    inet 192.168.0.21/24 brd",
            "adb-XY._adb-tls-connect._tcp" => "30: wlan0    inet 192.168.0.2/24 brd",
            _ => "",
        }
        .into()
    }

    /// Fechar apps vale só para o celular em uso, mesmo com outro aparelho antes dele na lista.
    #[test]
    fn heavy_apps_only_touch_the_phone_in_use() {
        let pick = |ip: &str, exact| pick_device(LIST, ip, exact, &|_| true, &addrs);
        assert_eq!(pick("192.168.0.2", true).as_deref(), Some("adb-XY._adb-tls-connect._tcp"));
        assert_eq!(pick("192.168.0.77", true).as_deref(), Some("192.168.0.77:5555"));
        // o aparelho do IP não está no ADB: nenhum outro serve no lugar dele
        assert_eq!(pick("192.168.0.9", true), None);
        assert!(find_device("", true).is_err());
        // modo ADB: continua pegando o primeiro que responder
        assert_eq!(pick("192.168.0.2", false).as_deref(), Some("TABLET01"));
    }
}
