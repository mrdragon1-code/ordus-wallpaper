//! Controlla in un thread a parte se i file originali esistono ancora: su un disco di rete scollegato
//! una `stat` può bloccarsi per secondi e non deve congelare la finestra.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use ordus_core::library::LibraryItem;

pub struct Availability {
    requests: Sender<Vec<(String, PathBuf)>>,
    results: Receiver<HashSet<String>>,
    missing: HashSet<String>,
}

impl Availability {
    pub fn new() -> Self {
        let (request_tx, request_rx) = mpsc::channel::<Vec<(String, PathBuf)>>();
        let (result_tx, result_rx) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(mut files) = request_rx.recv() {
                // Se nel frattempo ne sono arrivate di più recenti, conta solo l'ultima.
                while let Ok(newer) = request_rx.try_recv() {
                    files = newer;
                }
                let missing = files.into_iter().filter(|(_, path)| !path.is_file()).map(|(id, _)| id).collect();
                if result_tx.send(missing).is_err() {
                    return;
                }
            }
        });
        Self { requests: request_tx, results: result_rx, missing: HashSet::new() }
    }

    /// Chiede di ricontrollare i file di `items`.
    pub fn request(&self, items: &[LibraryItem]) {
        let files = items.iter().map(|item| (item.id.clone(), item.path.clone())).collect();
        let _ = self.requests.send(files);
    }

    /// Raccoglie l'ultimo risultato. Restituisce `true` se l'elenco dei file mancanti è cambiato.
    pub fn poll(&mut self) -> bool {
        let mut latest = None;
        while let Ok(missing) = self.results.try_recv() {
            latest = Some(missing);
        }
        match latest {
            Some(missing) if missing != self.missing => {
                self.missing = missing;
                true
            }
            _ => false,
        }
    }

    pub fn is_missing(&self, id: &str) -> bool {
        self.missing.contains(id)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn reports_files_that_do_not_exist() {
        let present = std::env::temp_dir().join(format!("ordus_availability_{}.png", std::process::id()));
        std::fs::write(&present, b"x").unwrap();
        let item = |id: &str, path: &std::path::Path| LibraryItem { id: id.into(), path: path.to_owned(), ..LibraryItem::default() };
        let items = [item("ok", &present), item("manca", std::path::Path::new("C:\\non\\esiste.png"))];

        let mut availability = Availability::new();
        availability.request(&items);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !availability.poll() {
            assert!(Instant::now() < deadline, "nessuna risposta dal controllo dei file");
            thread::sleep(Duration::from_millis(10));
        }
        std::fs::remove_file(present).unwrap();
        assert!(availability.is_missing("manca"));
        assert!(!availability.is_missing("ok"));
    }
}
