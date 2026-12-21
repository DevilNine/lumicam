//! Apps pesados no celular. Mede pelo ADB (memória PSS e CPU de cada app, memória livre e
//! temperatura) e fecha (`am force-stop`) só os apps que o usuário marcar na janela.
//!
//! Por que pelo PC: desde o Android 14, `killBackgroundProcesses` só fecha processos do
//! próprio app, e um app comum não vê os processos dos outros. Sem ADB, não dá para fazer isso.
use std::collections::{HashMap, HashSet};

/// app em segundo plano com pelo menos isso de memória (PSS) é "pesado"
pub const PSS_MB: u64 = 150;
/// ou com pelo menos isso de CPU (% de um núcleo, média do último minuto ou dois)
pub const CPU_PCT: f32 = 15.0;
/// o aviso automático só aparece com menos que isso de memória livre (%)...
pub const AVAIL_PCT: u64 = 25;
/// ...ou com o celular esquentando (Thermal Status do Android: 2 = moderado)
pub const THERMAL_WARN: i32 = 2;

const SELF_PKG: &str = "com.devilnine.lumicam";

/// Em que situação o Android põe o app (seção "Total PSS by OOM adjustment").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// na tela, visível, persistente ou do sistema: nunca entra na lista
    Active,
    /// percebido pelo usuário (tocando som, notificação fixa): entra, mas avisado
    InUse,
    /// serviço em segundo plano ou app anterior
    Background,
    /// em cache (o Android já fecharia sozinho se faltasse memória)
    Cached,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeavyApp {
    pub pkg: String,
    pub pss_kb: u64,
    pub cpu: f32,
    pub group: Group,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub mem_total_kb: u64,
    pub mem_avail_kb: u64,
    pub thermal: i32,
    pub apps: Vec<HeavyApp>,
}

impl Report {
    /// Celular apertado: pouca memória livre ou esquentando.
    pub fn tight(&self) -> bool {
        tight(self.mem_total_kb, self.mem_avail_kb, self.thermal)
    }
}

pub fn tight(total_kb: u64, avail_kb: u64, thermal: i32) -> bool {
    (total_kb > 0 && avail_kb * 100 < total_kb * AVAIL_PCT) || thermal >= THERMAL_WARN
}

/// `/proc/meminfo` → (MemTotal, MemAvailable) em kB.
pub fn parse_proc_meminfo(s: &str) -> (u64, u64) {
    let get = |k: &str| {
        s.lines()
            .find_map(|l| l.strip_prefix(k))
            .and_then(|r| r.trim().trim_end_matches("kB").trim().parse().ok())
            .unwrap_or(0)
    };
    (get("MemTotal:"), get("MemAvailable:"))
}

/// "Thermal Status: N" do `dumpsys thermalservice`.
pub fn parse_thermal(s: &str) -> i32 {
    s.lines().find_map(|l| l.trim().strip_prefix("Thermal Status:")).and_then(|v| v.trim().parse().ok()).unwrap_or(-1)
}

/// Nome do processo → pacote: "com.app:servico (pid 12 / activities)" → "com.app".
fn pkg_of(proc_name: &str) -> &str {
    let name = proc_name.split(" (pid").next().unwrap_or(proc_name).trim();
    name.split(':').next().unwrap_or(name)
}

/// "    757,843K: com.app (pid 1)" → (757843, "com.app (pid 1)", recuo)
fn kb_line(l: &str) -> Option<(u64, &str, usize)> {
    let indent = l.len() - l.trim_start().len();
    let (n, rest) = l.trim().split_once("K: ")?;
    let kb = n.replace(',', "").parse().ok()?;
    Some((kb, rest.trim(), indent))
}

/// Linhas da seção que começa com `header` (até a primeira linha vazia).
fn section<'a>(s: &'a str, header: &'a str) -> impl Iterator<Item = &'a str> {
    s.lines().skip_while(move |l| !l.trim_start().starts_with(header)).skip(1).take_while(|l| !l.trim().is_empty())
}

/// Seção "Total PSS by process" do `dumpsys meminfo`, somada por pacote (kB).
pub fn parse_pss(s: &str) -> HashMap<String, u64> {
    let mut m = HashMap::new();
    for (kb, name, _) in section(s, "Total PSS by process").filter_map(kb_line) {
        *m.entry(pkg_of(name).to_string()).or_insert(0) += kb;
    }
    m
}

fn group_of(category: &str) -> Group {
    match category {
        c if c.starts_with("Perceptible") || c == "Heavy Weight" || c == "Backup" => Group::InUse,
        "A Services" | "B Services" | "Previous" | "Service" => Group::Background,
        "Cached" => Group::Cached,
        // Native, System, Persistent, Persistent Service, Foreground, Visible, Home...
        _ => Group::Active,
    }
}

/// Seção "Total PSS by OOM adjustment": em que grupo cada pacote está.
pub fn parse_groups(s: &str) -> HashMap<String, Group> {
    let mut m = HashMap::new();
    let mut cur = Group::Active;
    // o recuo muda com a largura do número (alinhado pela direita): grupo = linha sem "(pid"
    for (_, name, _) in section(s, "Total PSS by OOM adjustment").filter_map(kb_line) {
        if !name.contains("(pid") {
            cur = group_of(name);
        } else {
            // o grupo mais "ativo" ganha quando o app tem processos em vários
            let g = m.entry(pkg_of(name).to_string()).or_insert(cur);
            if rank(cur) < rank(*g) {
                *g = cur;
            }
        }
    }
    m
}

fn rank(g: Group) -> u8 {
    match g {
        Group::Active => 0,
        Group::InUse => 1,
        Group::Background => 2,
        Group::Cached => 3,
    }
}

/// `dumpsys cpuinfo`: CPU por pacote (% de um núcleo).
pub fn parse_cpuinfo(s: &str) -> HashMap<String, f32> {
    let mut m = HashMap::new();
    for l in s.lines() {
        let mut it = l.split_whitespace();
        let (Some(pct), Some(who)) = (it.next(), it.next()) else { continue };
        let (Some(pct), Some((_, name))) = (pct.strip_suffix('%').and_then(|p| p.parse::<f32>().ok()), who.split_once('/')) else { continue };
        *m.entry(pkg_of(name.trim_end_matches(':')).to_string()).or_insert(0.0) += pct;
    }
    m
}

fn valid_pkg(p: &str) -> bool {
    !p.is_empty() && p.contains('.') && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

/// Pacotes com ícone na tela de apps (`cmd package query-activities ... LAUNCHER`).
pub fn parse_launchers(s: &str) -> HashSet<String> {
    s.lines()
        .filter_map(|l| {
            let l = l.trim();
            let (p, act) = l.split_once('/')?;
            (valid_pkg(p) && !act.is_empty() && !act.contains(' ')).then(|| p.to_string())
        })
        .collect()
}

/// App na tela agora (`dumpsys activity activities`, linha topResumedActivity).
pub fn parse_foreground(s: &str) -> Option<String> {
    let l = s.lines().find(|l| l.contains("ResumedActivity"))?;
    let comp = l.split_whitespace().find(|w| w.contains('/'))?;
    let p = comp.split('/').next()?;
    valid_pkg(p).then(|| p.to_string())
}

/// Prefixos que nunca se fecham (como o PROTEGIDOS da skill android-mobile-doctor, mais
/// apps de chamada de vídeo e o próprio Lumicam).
const PROTECTED: &[&str] = &[
    // bancos e carteiras
    "com.nu.production", "com.itau", "br.com.itau", "br.com.bb", "com.bradesco", "br.com.bradesco", "br.com.gabba.Caixa", "br.gov.caixa", "br.com.caixa",
    "com.santander", "br.com.santander", "com.mercadopago", "com.picpay", "br.com.intermedium", "com.c6bank", "br.com.original", "com.btgpactual", "br.com.xp",
    "com.inter", "br.com.sicredi", "com.sicoob", "br.com.sicoob", "com.paypal", "com.google.android.apps.walletnfcrel", "com.samsung.android.spay",
    // governo e autenticadores
    "br.gov", "br.com.serpro", "com.google.android.apps.authenticator2", "com.azure.authenticator", "com.authy", "com.twofasapp", "org.fedorahosted.freeotp",
    // mensagens e chamadas
    "com.whatsapp", "org.telegram", "org.thoughtcrime.securesms", "com.discord", "com.google.android.apps.tachyon", "us.zoom.videomeetings",
    "com.microsoft.teams", "com.skype.raider", "com.google.android.apps.meetings",
    // telefone e SMS
    "com.android.phone", "com.android.server.telecom", "com.android.providers.telephony", "com.android.mms", "com.google.android.apps.messaging",
    "com.google.android.dialer", "com.android.dialer", "com.android.ims",
    // sistema, Google Play, teclado, tela inicial
    "android", "com.android.systemui", "com.android.settings", "com.android.shell", "com.google.android.gms", "com.google.android.gsf", "com.android.vending",
    "com.android.providers", "com.android.permissioncontroller", "com.google.android.permissioncontroller", "com.android.networkstack",
    "com.google.android.networkstack", "com.android.bluetooth", "com.android.nfc", "com.android.inputmethod", "com.google.android.inputmethod",
    "com.android.launcher", "com.google.android.apps.nexuslauncher",
    // VPN/DNS e o próprio app
    "com.celzero.bravedns", "com.tailscale.ipn", SELF_PKG,
];

/// Nunca fechar: bancos e carteiras, governo, autenticadores, mensagens e chamadas, telefone,
/// Google Play/serviços, sistema, teclado, tela inicial, VPN/DNS e o próprio Lumicam.
pub fn is_protected(pkg: &str) -> bool {
    PROTECTED.iter().any(|p| pkg == *p || (pkg.starts_with(p) && pkg.as_bytes().get(p.len()) == Some(&b'.')))
}

/// Escolhe os apps pesados. `keep` = pacotes que seguram um papel agora (tela inicial,
/// discador, SMS, assistente, teclado, app na tela).
pub fn pick(pss: &HashMap<String, u64>, cpu: &HashMap<String, f32>, groups: &HashMap<String, Group>, launchers: &HashSet<String>, keep: &HashSet<String>) -> Vec<HeavyApp> {
    let mut v: Vec<HeavyApp> = launchers
        .iter()
        .filter(|p| !keep.contains(*p) && !is_protected(p))
        .filter_map(|p| {
            let pss_kb = pss.get(p).copied().unwrap_or(0);
            let cpu = cpu.get(p).copied().unwrap_or(0.0);
            // sem memória medida = não está rodando
            if pss_kb == 0 {
                return None;
            }
            let group = groups.get(p).copied().unwrap_or(Group::Background);
            (group != Group::Active && (pss_kb >= PSS_MB * 1024 || cpu >= CPU_PCT)).then(|| HeavyApp { pkg: p.clone(), pss_kb, cpu, group })
        })
        .collect();
    v.sort_by(|a, b| b.pss_kb.cmp(&a.pss_kb).then(a.pkg.cmp(&b.pkg)));
    v
}

/// Bloco depois do marcador `@@nome` (até o próximo marcador).
fn block<'a>(out: &'a str, name: &str) -> &'a str {
    let tag = format!("@@{name}\n");
    let Some(i) = out.find(&tag) else { return "" };
    let rest = &out[i + tag.len()..];
    let end = rest.find("\n@@").map(|j| j + 1).unwrap_or(rest.len());
    &rest[..end]
}

/// Lê a saída do script `SCAN` (blocos separados por marcadores `@@NOME`).
pub fn parse_scan(out: &str) -> Report {
    let out = out.replace("\r\n", "\n");
    let (mem_total_kb, mem_avail_kb) = parse_proc_meminfo(block(&out, "MEM"));
    let thermal = parse_thermal(block(&out, "THERM"));
    let mut keep: HashSet<String> = HashSet::new();
    for l in block(&out, "IME").lines().chain(block(&out, "ROLES").lines()) {
        for p in l.split([';', ' ', '\t']) {
            let p = p.split('/').next().unwrap_or("").trim();
            if valid_pkg(p) {
                keep.insert(p.to_string());
            }
        }
    }
    if let Some(fg) = parse_foreground(block(&out, "FG")) {
        keep.insert(fg);
    }
    let meminfo = block(&out, "PSS");
    let apps = pick(&parse_pss(meminfo), &parse_cpuinfo(block(&out, "CPU")), &parse_groups(meminfo), &parse_launchers(block(&out, "LAUNCH")), &keep);
    Report { mem_total_kb, mem_avail_kb, thermal, apps }
}

// ---- pelo ADB ---------------------------------------------------------------------------------

/// Leitura rápida (memória livre e temperatura), a cada minuto.
const QUICK: &str = "echo @@MEM; cat /proc/meminfo; echo @@THERM; dumpsys thermalservice | grep Thermal.Status";
/// Leitura completa, só quando o celular está apertado ou o usuário pede.
const SCAN: &str = "echo @@MEM; cat /proc/meminfo; echo @@THERM; dumpsys thermalservice | grep Thermal.Status; \
echo @@IME; settings get secure default_input_method; \
echo @@ROLES; for r in HOME DIALER SMS ASSISTANT EMERGENCY; do cmd role get-role-holders android.app.role.$r; done; \
echo @@FG; dumpsys activity activities | grep ResumedActivity; \
echo @@LAUNCH; cmd package query-activities --brief -a android.intent.action.MAIN -c android.intent.category.LAUNCHER | grep /; \
echo @@CPU; dumpsys cpuinfo; echo @@PSS; dumpsys meminfo";

pub fn quick(serial: &str) -> Report {
    parse_scan(&crate::adb::run(Some(serial), &["shell", QUICK], 15))
}

pub fn scan(serial: &str) -> Report {
    parse_scan(&crate::adb::run(Some(serial), &["shell", SCAN], 40))
}

/// Fecha os pacotes (`am force-stop`) e devolve os que ficaram fechados de fato.
/// Confere de novo a lista protegida: nada fora dela passa daqui.
pub fn close(serial: &str, pkgs: &[String]) -> Vec<String> {
    let ok: Vec<&String> = pkgs.iter().filter(|p| valid_pkg(p) && !is_protected(p)).collect();
    if ok.is_empty() {
        return Vec::new();
    }
    let mut script = String::new();
    for p in &ok {
        script.push_str(&format!("am force-stop {p}; "));
    }
    script.push_str("sleep 1; ");
    for p in &ok {
        script.push_str(&format!("echo {p}=$(pidof {p}); "));
    }
    let out = crate::adb::run(Some(serial), &["shell", &script], 30);
    ok.into_iter()
        .filter(|p| out.lines().any(|l| l.trim() == format!("{p}=")))
        .cloned()
        .collect()
}

/// Nome amigável dos apps mais comuns; os outros aparecem pelo pacote.
pub fn label(pkg: &str) -> String {
    let known = [
        ("com.zhiliaoapp.musically", "TikTok"),
        ("com.ss.android.ugc.trill", "TikTok"),
        ("com.instagram.android", "Instagram"),
        ("com.instagram.barcelona", "Threads"),
        ("com.facebook.katana", "Facebook"),
        ("com.facebook.orca", "Messenger"),
        ("com.facebook.lite", "Facebook Lite"),
        ("com.android.chrome", "Chrome"),
        ("com.google.android.youtube", "YouTube"),
        ("app.revanced.android.youtube", "YouTube ReVanced"),
        ("com.google.android.apps.youtube.music", "YouTube Music"),
        ("com.google.android.apps.photos", "Google Fotos"),
        ("com.google.android.apps.maps", "Google Maps"),
        ("com.google.android.gm", "Gmail"),
        ("com.google.android.googlequicksearchbox", "Google"),
        ("com.shopee.br", "Shopee"),
        ("com.mercadolibre", "Mercado Livre"),
        ("com.amazon.mShop.android.shopping", "Amazon"),
        ("com.einnovation.temu", "Temu"),
        ("com.zzkko", "Shein"),
        ("com.alibaba.aliexpresshd", "AliExpress"),
        ("com.spotify.music", "Spotify"),
        ("com.netflix.mediaclient", "Netflix"),
        ("com.twitter.android", "X"),
        ("com.kwai.video", "Kwai"),
        ("com.pinterest", "Pinterest"),
        ("com.reddit.frontpage", "Reddit"),
        ("com.roblox.client", "Roblox"),
        ("com.riotgames.league.wildrift", "Wild Rift"),
        ("com.dts.freefireth", "Free Fire"),
        ("com.nianticlabs.pokemongo", "Pokémon GO"),
        ("com.supercell.clashroyale", "Clash Royale"),
        ("com.mojang.minecraftpe", "Minecraft"),
    ];
    known.iter().find(|(p, _)| *p == pkg).map(|(_, n)| n.to_string()).unwrap_or_else(|| pkg.to_string())
}

// ---- estado para a janela e verificação automática ---------------------------------------------

#[derive(Default)]
pub struct State {
    /// procurando ou fechando agora
    pub busy: bool,
    pub report: Option<Report>,
    /// a janela de confirmação deve aparecer
    pub prompt: bool,
    /// resultado da última ação (já traduzido); aparece na janela e na aba Celular
    pub msg: String,
    /// o fechamento terminou e a janela mostra o resultado
    pub done: bool,
    /// "Agora não": não perguntar de novo por estes até o app fechar
    dismissed: HashSet<String>,
}

static STATE: std::sync::LazyLock<std::sync::Mutex<State>> = std::sync::LazyLock::new(Default::default);

pub fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn repaint(sh: &crate::core::Shared) {
    if let Some(c) = sh.window() {
        c.request_repaint();
    }
}

/// Celular pelo ADB: o do modo ADB, ou o do Wi-Fi (precisa da depuração por Wi-Fi ligada).
fn device(sh: &crate::core::Shared) -> Result<String, &'static str> {
    if !crate::adb::available() {
        return Err("hv.no_adb");
    }
    let cfg = sh.cfg();
    let (ip, exact) = match cfg.mode {
        crate::config::Mode::Adb => (cfg.adb_ip.clone(), false),
        crate::config::Mode::Wifi => (cfg.device.as_ref().map(|d| d.last_ip.clone()).unwrap_or_default(), true),
    };
    crate::adb::find_device(&ip, exact).map_err(|_| "hv.no_device")
}

fn mem_line(r: &Report) -> String {
    let gb = |kb: u64| crate::i18n::num(kb as f32 / 1048576.0, 1);
    crate::i18n::tf("hv.mem", &[&gb(r.mem_avail_kb), &gb(r.mem_total_kb)])
}

/// Procurar agora (botão da aba Celular): mostra a lista mesmo sem o celular estar apertado.
pub fn scan_now(sh: &std::sync::Arc<crate::core::Shared>) {
    {
        let mut st = state();
        if st.busy {
            return;
        }
        st.busy = true;
        st.msg.clear();
    }
    let sh = sh.clone();
    std::thread::spawn(move || {
        let r = device(&sh).map(|s| scan(&s));
        let mut st = state();
        st.busy = false;
        match r {
            Ok(r) if r.mem_total_kb == 0 => st.msg = crate::i18n::t("hv.no_device").into(),
            Ok(r) => {
                st.msg = if r.apps.is_empty() { format!("{}  ·  {}", crate::i18n::t("hv.none"), mem_line(&r)) } else { mem_line(&r) };
                if !r.apps.is_empty() {
                    st.prompt = true;
                    st.done = false;
                }
                crate::log(&format!("apps pesados: {} ({} kB livres de {}, térmico {})", r.apps.iter().map(|a| a.pkg.as_str()).collect::<Vec<_>>().join(", "), r.mem_avail_kb, r.mem_total_kb, r.thermal));
                st.report = Some(r);
            }
            Err(k) => st.msg = crate::i18n::t(k).into(),
        }
        drop(st);
        repaint(&sh);
    });
}

/// Fecha os apps marcados na janela e mede a memória livre de novo.
pub fn close_selected(sh: &std::sync::Arc<crate::core::Shared>, pkgs: Vec<String>) {
    {
        let mut st = state();
        if st.busy || pkgs.is_empty() {
            return;
        }
        st.busy = true;
    }
    let sh = sh.clone();
    std::thread::spawn(move || {
        let before = state().report.as_ref().map(|r| r.mem_avail_kb).unwrap_or(0);
        let r = device(&sh).map(|s| {
            let closed = close(&s, &pkgs);
            std::thread::sleep(std::time::Duration::from_secs(2));
            (closed, quick(&s))
        });
        let mut st = state();
        st.busy = false;
        st.done = true;
        match r {
            Ok((closed, after)) => {
                let names: Vec<String> = closed.iter().map(|p| label(p)).collect();
                let gb = |kb: u64| crate::i18n::num(kb as f32 / 1048576.0, 1);
                st.msg = if closed.is_empty() {
                    crate::i18n::t("hv.close_failed").into()
                } else {
                    crate::i18n::tf("hv.closed", &[&names.join(", "), &gb(before), &gb(after.mem_avail_kb)])
                };
                crate::log(&format!("apps fechados: {} (livre {before} -> {} kB)", closed.join(", "), after.mem_avail_kb));
                if let Some(rep) = st.report.as_mut() {
                    rep.apps.retain(|a| !closed.contains(&a.pkg));
                    rep.mem_avail_kb = after.mem_avail_kb;
                }
            }
            Err(k) => st.msg = crate::i18n::t(k).into(),
        }
        drop(st);
        repaint(&sh);
    });
}

/// "Agora não": fecha a janela e não pergunta de novo por estes apps nesta sessão.
pub fn dismiss() {
    let mut st = state();
    st.prompt = false;
    st.done = false;
    let pkgs: Vec<String> = st.report.as_ref().map(|r| r.apps.iter().map(|a| a.pkg.clone()).collect()).unwrap_or_default();
    st.dismissed.extend(pkgs);
}

/// Fecha a janela depois de mostrar o resultado.
pub fn finish() {
    let mut st = state();
    st.prompt = false;
    st.done = false;
}

/// Espera até a próxima verificação. A varredura completa (`SCAN`) custa vários segundos de CPU do
/// celular: num aparelho sempre apertado, repetir a cada minuto sem novidade só o deixava pior.
fn after_scan(news: bool) -> std::time::Duration {
    std::time::Duration::from_secs(if news { 60 } else { 600 })
}

/// Verificação automática: com o vídeo ou o som ligados, olha a memória e a temperatura do
/// celular a cada minuto; se ele estiver apertado, procura os apps pesados e pede para fechar.
pub fn spawn_watch(sh: std::sync::Arc<crate::core::Shared>) {
    use crate::core::Phase;
    use std::time::{Duration, Instant};
    std::thread::Builder::new()
        .name("apps-pesados".into())
        .spawn(move || {
            let mut next = Instant::now() + Duration::from_secs(45);
            loop {
                std::thread::sleep(Duration::from_secs(5));
                if sh.quitting.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                if Instant::now() < next {
                    continue;
                }
                next = Instant::now() + Duration::from_secs(60);
                let live = matches!(sh.status().phase, Phase::Streaming | Phase::Connected);
                if !sh.cfg().heavy_watch || !live || state().busy || state().prompt {
                    continue;
                }
                let serial = match device(&sh) {
                    Ok(s) => s,
                    // sem ADB agora: tenta de novo em 10 min, para não gastar o adb à toa
                    Err(_) => {
                        next = Instant::now() + Duration::from_secs(600);
                        continue;
                    }
                };
                let q = quick(&serial);
                if !q.tight() {
                    continue;
                }
                state().busy = true;
                let r = scan(&serial);
                let mut st = state();
                st.busy = false;
                // quem foi fechado ou saiu da lista pode ser perguntado de novo depois
                let now: HashSet<String> = r.apps.iter().map(|a| a.pkg.clone()).collect();
                st.dismissed.retain(|p| now.contains(p));
                let new = r.apps.iter().any(|a| !st.dismissed.contains(&a.pkg));
                next = Instant::now() + after_scan(new);
                if new {
                    crate::log(&format!("celular apertado ({} kB livres, térmico {}): pedindo para fechar {}", r.mem_avail_kb, r.thermal, r.apps.iter().map(|a| a.pkg.as_str()).collect::<Vec<_>>().join(", ")));
                    st.msg = mem_line(&r);
                    st.prompt = true;
                    st.done = false;
                }
                st.report = Some(r);
                drop(st);
                repaint(&sh);
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_new_waits_longer() {
        assert_eq!(after_scan(true).as_secs(), 60);
        assert_eq!(after_scan(false).as_secs(), 600);
    }

    // Trechos no formato real de um Moto G54 com Android 16 (12/12/2026); pacotes trocados por
    // apps conhecidos para não expor a lista de apps de ninguém.
    const PROC_MEMINFO: &str = "MemTotal:        3677136 kB\nMemFree:          345140 kB\nMemAvailable:    1060956 kB\nBuffers:            1220 kB\n";
    const THERMAL: &str = "IsStatusOverride: false\nThermalStatusListeners:\nThermal Status: 0\n\tTemperature{mValue=43.910004, mType=3, mName=ap_ntc, mStatus=0}\n";
    const MEMINFO: &str = "\
Total RSS by process:
    563,110K: system (pid 1760)
    287,926K: com.zhiliaoapp.musically (pid 11338)

Total PSS by process:
    757,843K: com.zhiliaoapp.musically (pid 11338)
    356,849K: system (pid 1760)
    239,896K: com.android.systemui (pid 2161)
    197,219K: com.android.launcher3 (pid 3633 / activities)
    152,686K: com.google.android.googlequicksearchbox:googleapp (pid 3190)
    133,937K: com.whatsapp (pid 3284)
    120,000K: com.instagram.android (pid 4000)
     40,000K: com.instagram.android:mqtt (pid 4001)
    100,000K: com.spotify.music (pid 4100)
    160,000K: com.android.chrome (pid 4200)
     86,061K: com.mercadopago.wallet (pid 3802)
     68,528K: com.google.android.inputmethod.latin (pid 3489)

Total PSS by OOM adjustment:
    892,111K: Native
        256,567K: surfaceflinger (pid 1256)
    356,849K: System
        356,849K: system (pid 1760)
    330,552K: Persistent
        239,896K: com.android.systemui (pid 2161)
    358,666K: Foreground
        160,000K: com.android.chrome (pid 4200)
    384,660K: Visible
        197,219K: com.android.launcher3 (pid 3633 / activities)
    100,000K: Perceptible
        100,000K: com.spotify.music (pid 4100)
    757,843K: B Services
        757,843K: com.zhiliaoapp.musically (pid 11338)
    258,598K: Cached
        120,000K: com.instagram.android (pid 4000)
         40,000K: com.instagram.android:mqtt (pid 4001)

Total PSS by category:
    435,660K: EGL mtrack
";
    const CPUINFO: &str = "\
Load: 2.27 / 4.71 / 5.51
CPU usage from 138340ms to 16081ms ago (2026-12-12 02:52:53.011 to 2026-12-12 02:54:55.270):
  1% 1760/system_server: 0.6% user + 0.4% kernel / faults: 1492 minor 202 major
  22% 4100/com.spotify.music: 15% user + 7% kernel
  12% 4000/com.instagram.android: 8% user + 4% kernel
  4.5% 4001/com.instagram.android:mqtt: 3% user + 1.5% kernel
  0.2% 143/kswapd0: 0% user + 0.2% kernel
9.1% TOTAL: 4% user + 5% kernel + 0.1% iowait
";
    const LAUNCHER: &str = "\
95 activities found:
  Activity #0:
    priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=true
    com.android.chrome/com.google.android.apps.chrome.Main
  Activity #1:
    com.zhiliaoapp.musically/com.ss.android.ugc.aweme.splash.SplashActivity
    com.instagram.android/.activity.MainTabActivity
    com.spotify.music/.MainActivity
    com.whatsapp/.Main
    com.mercadopago.wallet/.Main
    com.devilnine.lumicam/.MainActivity
    com.android.settings/.Settings
";
    const FG: &str = "      topResumedActivity=ActivityRecord{130721893 u0 com.android.launcher3/org.yaap.launcher.YaapLauncher t6}\n  ResumedActivity: ActivityRecord{130721893 u0 com.android.launcher3/org.yaap.launcher.YaapLauncher t6}\n";

    #[test]
    fn le_memoria_livre() {
        assert_eq!(parse_proc_meminfo(PROC_MEMINFO), (3677136, 1060956));
    }

    #[test]
    fn le_temperatura() {
        assert_eq!(parse_thermal(THERMAL), 0);
        assert_eq!(parse_thermal("Thermal Status: 3\n"), 3);
        assert_eq!(parse_thermal("nada"), -1);
    }

    #[test]
    fn apertado() {
        // 1,06 de 3,68 GB = 29% livre, frio: não está apertado
        assert!(!tight(3677136, 1060956, 0));
        assert!(tight(3677136, 800_000, 0));
        assert!(tight(3677136, 1060956, 2));
        // sem leitura não avisa
        assert!(!tight(0, 0, -1));
    }

    #[test]
    fn soma_pss_por_pacote_so_da_secao_pss() {
        let p = parse_pss(MEMINFO);
        // a seção de RSS (que vem antes) não pode entrar
        assert_eq!(p["com.zhiliaoapp.musically"], 757843);
        assert_eq!(p["com.instagram.android"], 160000);
        assert_eq!(p["com.android.launcher3"], 197219);
        assert_eq!(p["com.google.android.googlequicksearchbox"], 152686);
        assert!(!p.contains_key("surfaceflinger"), "linha da seção OOM entrou");
    }

    #[test]
    fn le_grupos() {
        let g = parse_groups(MEMINFO);
        assert_eq!(g["com.zhiliaoapp.musically"], Group::Background);
        assert_eq!(g["com.instagram.android"], Group::Cached);
        assert_eq!(g["com.spotify.music"], Group::InUse);
        assert_eq!(g["com.android.chrome"], Group::Active);
        assert_eq!(g["com.android.launcher3"], Group::Active);
    }

    /// Números de 7 dígitos mudam o recuo (o Android alinha pela direita): o grupo não pode
    /// depender do recuo. Caso real do G54 com o dex2oat64 usando 1,1 GB.
    #[test]
    fn grupos_com_numero_largo() {
        let s = "\
Total PSS by OOM adjustment:
  1,958,000K: Native
      1,168,954K: dex2oat64 (pid 27339)
        238,769K: surfaceflinger (pid 1256)
    450,109K: Previous
        450,109K: com.zhiliaoapp.musically (pid 30923 / activities)
    100,000K: Cached
        100,000K: com.instagram.android (pid 4000)

";
        let g = parse_groups(s);
        assert_eq!(g.get("com.zhiliaoapp.musically"), Some(&Group::Background));
        assert_eq!(g.get("com.instagram.android"), Some(&Group::Cached));
        assert!(!g.contains_key("Previous"));
    }

    #[test]
    fn le_cpu_por_pacote() {
        let c = parse_cpuinfo(CPUINFO);
        assert_eq!(c["com.spotify.music"], 22.0);
        assert!((c["com.instagram.android"] - 16.5).abs() < 0.01);
        assert!(!c.contains_key("TOTAL"));
        assert!(c.contains_key("system_server"));
    }

    #[test]
    fn le_icones_e_app_na_tela() {
        let l = parse_launchers(LAUNCHER);
        assert!(l.contains("com.android.chrome"));
        assert!(l.contains("com.zhiliaoapp.musically"));
        assert!(!l.contains("priority=0"));
        assert_eq!(parse_foreground(FG).as_deref(), Some("com.android.launcher3"));
        assert_eq!(parse_foreground(""), None);
    }

    #[test]
    fn protegidos() {
        for p in [
            "com.whatsapp",
            "com.whatsapp.w4b",
            "org.telegram.messenger",
            "com.mercadopago.wallet",
            "com.nu.production",
            "br.gov.meugovbr",
            "com.google.android.gms",
            "com.android.systemui",
            "com.android.settings",
            "com.google.android.inputmethod.latin",
            "com.discord",
            "us.zoom.videomeetings",
            "com.google.android.apps.tachyon",
            "com.microsoft.teams",
            "com.tailscale.ipn",
            SELF_PKG,
        ] {
            assert!(is_protected(p), "{p} deveria ser protegido");
        }
        for p in ["com.zhiliaoapp.musically", "com.instagram.android", "com.android.chrome", "com.whatsappfake", "com.nubank.fake"] {
            assert!(!is_protected(p), "{p} não deveria ser protegido");
        }
    }

    #[test]
    fn escolhe_so_pesados_permitidos() {
        let keep: HashSet<String> = ["com.android.launcher3".to_string()].into_iter().collect();
        let apps = pick(&parse_pss(MEMINFO), &parse_cpuinfo(CPUINFO), &parse_groups(MEMINFO), &parse_launchers(LAUNCHER), &keep);
        let names: Vec<&str> = apps.iter().map(|a| a.pkg.as_str()).collect();
        // TikTok pela memória, Instagram pelos 160 MB, Spotify pela CPU (22%); maior memória primeiro
        assert_eq!(names, ["com.zhiliaoapp.musically", "com.instagram.android", "com.spotify.music"]);
        assert_eq!(apps[2].group, Group::InUse);
        // Chrome está na tela (Active), WhatsApp e Mercado Pago são protegidos,
        // system/launcher não têm ícone ou estão em `keep`
    }

    /// No celular de verdade (só lê): LUMICAM_ADB_SERIAL=<serial> cargo test -- --ignored varredura_real --nocapture
    #[test]
    #[ignore]
    fn varredura_real() {
        let serial = std::env::var("LUMICAM_ADB_SERIAL").expect("LUMICAM_ADB_SERIAL");
        let t = std::time::Instant::now();
        let q = quick(&serial);
        let tq = t.elapsed();
        let r = scan(&serial);
        println!("rápida {tq:?}, completa {:?}", t.elapsed() - tq);
        println!("livre {} de {} kB ({}%), térmico {}, apertado {}", r.mem_avail_kb, r.mem_total_kb, r.mem_avail_kb * 100 / r.mem_total_kb.max(1), r.thermal, r.tight());
        for a in &r.apps {
            println!("  {} ({}) {} MB cpu {:.1}% {:?}", label(&a.pkg), a.pkg, a.pss_kb / 1024, a.cpu, a.group);
        }
        assert!(q.mem_total_kb > 0 && r.mem_total_kb > 0, "leitura vazia");
        assert!(r.apps.iter().all(|a| !is_protected(&a.pkg)));
    }

    /// No celular de verdade, FECHA um app (só com o OK do dono):
    /// LUMICAM_ADB_SERIAL=<serial> LUMICAM_CLOSE_PKG=<pacote> cargo test -- --ignored fechar_real --nocapture
    #[test]
    #[ignore]
    fn fechar_real() {
        let serial = std::env::var("LUMICAM_ADB_SERIAL").expect("LUMICAM_ADB_SERIAL");
        let pkg = std::env::var("LUMICAM_CLOSE_PKG").expect("LUMICAM_CLOSE_PKG");
        let before = scan(&serial);
        println!("antes: livre {} MB de {} MB, térmico {}", before.mem_avail_kb / 1024, before.mem_total_kb / 1024, before.thermal);
        for a in &before.apps {
            println!("  pesado: {} {} MB cpu {:.1}% {:?}", label(&a.pkg), a.pss_kb / 1024, a.cpu, a.group);
        }
        assert!(before.apps.iter().any(|a| a.pkg == pkg), "{pkg} não apareceu como pesado");
        let t = std::time::Instant::now();
        let closed = close(&serial, &[pkg.clone()]);
        println!("fechar levou {:?}: {:?}", t.elapsed(), closed);
        std::thread::sleep(std::time::Duration::from_secs(2));
        let after = quick(&serial);
        println!("depois: livre {} MB (+{} MB)", after.mem_avail_kb / 1024, (after.mem_avail_kb as i64 - before.mem_avail_kb as i64) / 1024);
        assert_eq!(closed, vec![pkg]);
    }

    /// Saída crua salva do celular: LUMICAM_SCAN_FILE=<arquivo> cargo test -- --ignored varredura_arquivo --nocapture
    #[test]
    #[ignore]
    fn varredura_arquivo() {
        let out = std::fs::read_to_string(std::env::var("LUMICAM_SCAN_FILE").expect("LUMICAM_SCAN_FILE")).unwrap().replace("\r\n", "\n");
        let meminfo = block(&out, "PSS");
        let (pss, groups, cpu, launch) = (parse_pss(meminfo), parse_groups(meminfo), parse_cpuinfo(block(&out, "CPU")), parse_launchers(block(&out, "LAUNCH")));
        println!("pss {} pacotes, grupos {}, cpu {}, ícones {}, fg {:?}", pss.len(), groups.len(), cpu.len(), launch.len(), parse_foreground(block(&out, "FG")));
        let mut v: Vec<_> = pss.iter().filter(|(p, _)| launch.contains(*p)).collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        for (p, kb) in v.iter().take(8) {
            println!("  {p} {} MB cpu {:.1} {:?} protegido {}", *kb / 1024, cpu.get(*p).unwrap_or(&0.0), groups.get(*p), is_protected(p));
        }
        let r = parse_scan(&out);
        println!("escolhidos: {:?}", r.apps.iter().map(|a| &a.pkg).collect::<Vec<_>>());
        assert!(pss.len() > 20 && groups.len() > 10 && launch.len() > 20);
    }

    #[test]
    fn le_varredura_inteira() {
        let out = format!("@@MEM\n{PROC_MEMINFO}@@THERM\nThermal Status: 1\n@@IME\ncom.google.android.inputmethod.latin/com.android.inputmethod.latin.LatinIME\n@@ROLES\ncom.android.launcher3\ncom.truecaller\ncom.instagram.android\n@@FG\n{FG}@@LAUNCH\n{LAUNCHER}@@CPU\n{CPUINFO}@@PSS\n{MEMINFO}");
        let r = parse_scan(&out);
        assert_eq!((r.mem_total_kb, r.mem_avail_kb, r.thermal), (3677136, 1060956, 1));
        // o Instagram segura um papel (de mentira, no teste): fica fora
        let names: Vec<&str> = r.apps.iter().map(|a| a.pkg.as_str()).collect();
        assert_eq!(names, ["com.zhiliaoapp.musically", "com.spotify.music"]);
        assert!(!r.tight());
    }
}
