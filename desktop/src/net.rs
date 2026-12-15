//! Rede do modo Wi-Fi direto: descoberta por UDP, pareamento (SPAKE2) e autenticação.
use lumicam_proto::*;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub ann: Announce,
    pub ip: Ipv4Addr,
}

/// IPv4 privados deste PC (Wi-Fi/cabo), sem loopback nem link-local.
pub fn local_ipv4s() -> Vec<Ipv4Addr> {
    let mut v: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.ip() {
            IpAddr::V4(a) if a.is_private() && !a.is_link_local() => Some(a),
            _ => None,
        })
        .collect();
    // a rede de casa (192.168.x) primeiro; adaptadores virtuais (172.x do WSL/Docker) por último
    v.sort_by_key(|a| (a.octets()[0] != 192, a.octets()));
    v.dedup();
    v
}

/// Com mais de um celular pareado, quanto esperar pelos outros depois do primeiro responder.
/// Cobre a varredura endereço por endereço, que começa aos 300 ms e acorda Wi-Fi dormindo.
const GRACE: Duration = Duration::from_millis(1200);

/// Quanto procurar: `Full` pergunta para cada endereço da rede; `Light` só manda um broadcast e
/// tenta os últimos IPs (para conferir de vez em quando, com o vídeo no ar).
#[derive(Clone, Copy, PartialEq)]
pub enum Reach {
    Full,
    Light,
}

/// Procura celulares. Com `want` (IDs procurados), para antes do tempo: assim que todos
/// responderem, ou `GRACE` depois do primeiro.
pub fn discover(want: &[String], last_ips: &[Ipv4Addr], reach: Reach, timeout: Duration) -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return found };
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(60)));
    let ifs = local_ipv4s();
    let send = |ip: Ipv4Addr| {
        let _ = sock.send_to(PROBE, SocketAddr::from((ip, UDP_PORT)));
    };
    // rodada 1: último IP + broadcast de cada rede
    for ip in last_ips {
        send(*ip);
    }
    // os testes automáticos ficam dentro do PC: nada de pacote na rede da casa
    if !cfg!(test) {
        send(Ipv4Addr::BROADCAST);
        for a in &ifs {
            let o = a.octets();
            send(Ipv4Addr::new(o[0], o[1], o[2], 255));
        }
    }
    let start = Instant::now();
    let mut swept = reach == Reach::Light || cfg!(test);
    let mut first: Option<Instant> = None;
    let mut buf = [0u8; 1024];
    while start.elapsed() < timeout && !enough(&found, want, first.map(|t| t.elapsed())) {
        // rodada 2 (depois de 300 ms): pergunta para cada endereço da /24, um por um. Pacote
        // direto acorda o Wi-Fi do celular mesmo quando ele ignora broadcast com a tela apagada.
        if !swept && start.elapsed() > Duration::from_millis(300) {
            swept = true;
            for a in ifs.iter().take(3) {
                let o = a.octets();
                for h in 1..=254u8 {
                    if h != o[3] {
                        send(Ipv4Addr::new(o[0], o[1], o[2], h));
                    }
                }
            }
        }
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            if let (Some(ann), IpAddr::V4(ip)) = (decode_announce(&buf[..n]), from.ip()) {
                if !found.iter().any(|f| f.ann.id == ann.id) {
                    if first.is_none() && want.contains(&ann.id) {
                        first = Some(Instant::now());
                    }
                    found.push(Found { ann, ip });
                }
            }
        }
    }
    found
}

pub enum AuthErr {
    NotPaired,
    Other(String),
}

impl<E: std::fmt::Display> From<E> for AuthErr {
    fn from(e: E) -> Self {
        AuthErr::Other(e.to_string())
    }
}

fn open(addr: SocketAddr, read_secs: u64) -> std::io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(read_secs)))?;
    s.set_write_timeout(Some(Duration::from_secs(4)))?;
    Ok(s)
}

/// Conecta e prova (dos dois lados) que conhecem a chave do pareamento.
pub fn connect_auth(addr: SocketAddr, pc_id: &str, pc_name: &str, dev_id: &str, key: &[u8; 32]) -> Result<(TcpStream, Opener, Sealer, String), AuthErr> {
    let mut s = open(addr, 6)?;
    let nc = random_hex(16);
    write_json(&mut s, &Hs::Hello { v: VERSION, pc_id: pc_id.into(), pc_name: pc_name.into(), pair: false, nonce: nc.clone() })?;
    match read_json::<Hs>(&mut s)? {
        Hs::Challenge { device_id, name, nonce: np, mac } => {
            if device_id != dev_id {
                return Err(AuthErr::Other("outro aparelho respondeu nesse endereço".into()));
            }
            if !auth::check(&auth::phone_mac(key, pc_id, dev_id, &nc, &np), &mac) {
                return Err(AuthErr::Other("o aparelho não provou a chave (não é o celular pareado)".into()));
            }
            write_json(&mut s, &Hs::Response { mac: auth::pc_mac(key, pc_id, dev_id, &nc, &np) })?;
            let (k_out, k_in) = auth::session_keys(key, &nc, &np);
            Ok((s, Opener::new(&k_in), Sealer::new(&k_out), name))
        }
        Hs::Error { code, .. } if code == "not_paired" => Err(AuthErr::NotPaired),
        Hs::Error { code, .. } => Err(AuthErr::Other(phone_err(&code))),
        _ => Err(AuthErr::Other("resposta inesperada do celular".into())),
    }
}

pub struct PairStarted {
    pub stream: TcpStream,
    pub device_id: String,
    pub name: String,
    phone_msg: Vec<u8>,
}

/// Abre o pareamento: o celular mostra um código na tela.
pub fn pair_begin(addr: SocketAddr, pc_id: &str, pc_name: &str) -> Result<PairStarted, String> {
    let mut s = open(addr, 8).map_err(|e| format!("não conectei no celular: {e}"))?;
    write_json(&mut s, &Hs::Hello { v: VERSION, pc_id: pc_id.into(), pc_name: pc_name.into(), pair: true, nonce: random_hex(16) })
        .map_err(|e| e.to_string())?;
    match read_json::<Hs>(&mut s).map_err(|e| e.to_string())? {
        Hs::PairStart { device_id, name, spake } => {
            let phone_msg = hex::decode(spake).map_err(|_| "resposta inválida".to_string())?;
            Ok(PairStarted { stream: s, device_id, name, phone_msg })
        }
        Hs::Error { code, .. } => Err(phone_err(&code)),
        _ => Err("resposta inesperada do celular".into()),
    }
}

/// Termina com o código digitado. Devolve a chave permanente.
pub fn pair_finish(mut p: PairStarted, code: &str, pc_id: &str) -> Result<[u8; 32], String> {
    let side = pair::Side::pc(code, pc_id, &p.device_id);
    write_json(&mut p.stream, &Hs::PairSpake { spake: hex::encode(&side.msg) }).map_err(|e| e.to_string())?;
    let key = side.finish(&p.phone_msg).ok_or("falha no cálculo do pareamento")?;
    write_json(&mut p.stream, &Hs::PairConfirm { mac: pair::confirm_pc(&key) }).map_err(|e| e.to_string())?;
    match read_json::<Hs>(&mut p.stream) {
        Ok(Hs::PairOk { mac }) if pair::check(&pair::confirm_phone(&key), &mac) => Ok(key),
        Ok(Hs::PairOk { .. }) => Err("o celular respondeu com chave diferente".into()),
        Ok(Hs::Error { code, .. }) => Err(phone_err(&code)),
        Ok(_) => Err("resposta inesperada".into()),
        Err(_) => Err(crate::i18n::t("pair.wrong_code").into()),
    }
}

/// Erro do aperto de mão vindo do celular (código) no idioma da janela.
fn phone_err(code: &str) -> String {
    match code {
        "pairing_closed" => crate::i18n::t("pair.open_app").to_string(),
        "wrong_code" => crate::i18n::t("pair.wrong_code").to_string(),
        "pairing_locked" => crate::i18n::t("pair.locked").to_string(),
        "pairing_busy" => crate::i18n::t("pair.busy").to_string(),
        "not_paired" => crate::i18n::t("msg.forgotten").to_string(),
        c => c.to_string(),
    }
}

/// A busca já pode parar? `since_first`: há quanto tempo o primeiro celular procurado respondeu.
fn enough(found: &[Found], want: &[String], since_first: Option<Duration>) -> bool {
    let all = want.iter().all(|w| found.iter().any(|f| f.ann.id == *w));
    !want.is_empty() && (all || since_first.is_some_and(|t| t >= GRACE))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(id: &str) -> Found {
        Found { ann: Announce { v: 2, id: id.into(), name: id.into(), port: 1, pairing: false }, ip: Ipv4Addr::LOCALHOST }
    }

    #[test]
    fn search_stops_at_the_right_time() {
        let ms = Duration::from_millis;
        let (one, two) = (vec!["a".to_string()], vec!["a".to_string(), "b".to_string()]);
        assert!(!enough(&[on("a")], &[], None), "busca geral (parear): vai até o fim do tempo");
        assert!(!enough(&[on("x")], &one, None));
        assert!(enough(&[on("a")], &one, Some(ms(0))), "um pareado só: conecta na hora, como antes");
        assert!(!enough(&[on("a")], &two, Some(ms(500))), "o outro pode estar respondendo");
        assert!(enough(&[on("a")], &two, Some(GRACE)), "o outro não está aberto");
        assert!(enough(&[on("b"), on("a")], &two, Some(ms(1))), "os dois já responderam");
    }
}
