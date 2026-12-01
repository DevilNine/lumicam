//! ID fixo do aparelho e PCs pareados (arquivo JSON na pasta privada do app).
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
pub struct PairedPc {
    pub id: String,
    pub name: String,
    pub key: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Store {
    pub device_id: String,
    pub pcs: Vec<PairedPc>,
    #[serde(skip)]
    path: PathBuf,
}

impl Store {
    pub fn load(dir: &str) -> Store {
        let path = PathBuf::from(dir).join("lumicam.json");
        let mut s: Store = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        s.path = path;
        if s.device_id.is_empty() {
            s.device_id = lumicam_proto::random_hex(8);
            s.save();
        }
        s
    }

    pub fn save(&self) {
        let tmp = self.path.with_extension("tmp");
        if let Ok(b) = serde_json::to_vec_pretty(self) {
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
    }

    pub fn key_for(&self, pc_id: &str) -> Option<[u8; 32]> {
        self.pcs.iter().find(|p| p.id == pc_id).and_then(|p| lumicam_proto::key_from_hex(&p.key))
    }

    pub fn add(&mut self, id: &str, name: &str, key: &[u8; 32]) {
        self.pcs.retain(|p| p.id != id);
        self.pcs.push(PairedPc { id: id.into(), name: name.into(), key: hex::encode(key) });
        self.save();
    }

    pub fn forget_all(&mut self) {
        self.pcs.clear();
        self.save();
    }
}
