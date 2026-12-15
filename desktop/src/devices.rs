//! Vários celulares pareados: qual deles usar quando um, dois ou nenhum respondem na rede.
//! Só decisões, sem rede nem janela (quem procura é o `net`, quem conecta é o `core`).
use crate::config::PairedDevice;
use crate::net::Found;
use std::collections::HashSet;

/// O que fazer com os celulares pareados que responderam.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Nobody,
    One(Found),
    /// dois ou mais abertos ao mesmo tempo: quem decide é o usuário
    Ask(Vec<Found>),
}

/// Dos que responderam, só os pareados, na ordem da lista. `rejected`: celulares que
/// esqueceram este PC (conectar neles nunca dá certo e travaria a vez dos outros).
pub fn known(devices: &[PairedDevice], found: &[Found], rejected: &HashSet<String>) -> Vec<Found> {
    devices
        .iter()
        .filter(|d| !rejected.contains(&d.id))
        .filter_map(|d| found.iter().find(|f| f.ann.id == d.id).cloned())
        .collect()
}

/// `open`: os pareados abertos agora. `chosen`: o que o usuário escolheu, se já escolheu.
pub fn pick(open: &[Found], chosen: Option<&str>) -> Pick {
    if let Some(f) = open.iter().find(|f| Some(f.ann.id.as_str()) == chosen) {
        return Pick::One(f.clone());
    }
    match open {
        [] => Pick::Nobody,
        [f] => Pick::One(f.clone()),
        _ => Pick::Ask(open.to_vec()),
    }
}

/// Lista da pergunta "Qual celular usar?", refeita a cada busca. Um celular só sai dela depois
/// de faltar em duas buscas seguidas: um pacote perdido no Wi-Fi não pode decidir pelo usuário.
#[derive(Default)]
pub struct Asking {
    seen: Vec<(Found, u32)>,
}

impl Asking {
    pub fn active(&self) -> bool {
        !self.seen.is_empty()
    }

    pub fn clear(&mut self) {
        self.seen.clear();
    }

    pub fn merge(&mut self, open: Vec<Found>) -> Vec<Found> {
        for (f, miss) in &mut self.seen {
            match open.iter().find(|o| o.ann.id == f.ann.id) {
                Some(o) => (*f, *miss) = (o.clone(), 0),
                None => *miss += 1,
            }
        }
        self.seen.retain(|(_, miss)| *miss < 2);
        for o in open {
            if !self.seen.iter().any(|(f, _)| f.ann.id == o.ann.id) {
                self.seen.push((o, 0));
            }
        }
        self.seen.iter().map(|(f, _)| f.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumicam_proto::Announce;

    fn dev(id: &str) -> PairedDevice {
        PairedDevice { id: id.into(), name: format!("cel {id}"), key_protected: "00".into(), last_ip: "192.168.0.9".into() }
    }

    fn on(id: &str) -> Found {
        Found { ann: Announce { v: 2, id: id.into(), name: format!("cel {id}"), port: 1, pairing: true }, ip: [192, 168, 0, 9].into() }
    }

    fn none() -> HashSet<String> {
        HashSet::new()
    }

    #[test]
    fn nobody_open_keeps_looking() {
        assert_eq!(known(&[dev("a")], &[], &none()), vec![]);
        assert_eq!(pick(&[], None), Pick::Nobody);
        assert_eq!(pick(&[], Some("a")), Pick::Nobody);
    }

    #[test]
    fn stranger_on_the_network_is_ignored() {
        assert_eq!(known(&[dev("a")], &[on("x"), on("a")], &none()), vec![on("a")]);
    }

    #[test]
    fn one_open_connects_without_asking() {
        let open = known(&[dev("a"), dev("b")], &[on("b")], &none());
        assert_eq!(pick(&open, None), Pick::One(on("b")));
    }

    #[test]
    fn two_open_asks_in_list_order() {
        let open = known(&[dev("a"), dev("b")], &[on("b"), on("a")], &none());
        assert_eq!(pick(&open, None), Pick::Ask(vec![on("a"), on("b")]));
    }

    #[test]
    fn choice_is_respected_while_that_phone_is_open() {
        assert_eq!(pick(&[on("a"), on("b")], Some("b")), Pick::One(on("b")));
        // o escolhido fechou: sobra um, conecta nele
        assert_eq!(pick(&[on("a")], Some("b")), Pick::One(on("a")));
        // o escolhido fechou e há dois: pergunta de novo
        assert_eq!(pick(&[on("a"), on("c")], Some("b")), Pick::Ask(vec![on("a"), on("c")]));
    }

    #[test]
    fn phone_that_forgot_this_pc_does_not_block_the_other() {
        let rej = HashSet::from(["a".to_string()]);
        let open = known(&[dev("a"), dev("b")], &[on("a"), on("b")], &rej);
        assert_eq!(pick(&open, None), Pick::One(on("b")));
    }

    #[test]
    fn one_lost_packet_does_not_decide_for_the_user() {
        let mut q = Asking::default();
        assert!(!q.active());
        assert_eq!(q.merge(vec![on("a"), on("b")]), vec![on("a"), on("b")]);
        assert!(q.active());
        assert_eq!(q.merge(vec![on("a")]), vec![on("a"), on("b")], "faltou uma vez: continua na lista");
        assert_eq!(q.merge(vec![on("a")]), vec![on("a")], "faltou duas seguidas: fechou");
        assert_eq!(q.merge(vec![on("a"), on("c")]), vec![on("a"), on("c")]);
        q.clear();
        assert!(!q.active());
    }
}
