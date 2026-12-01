//! Contratto del ciclo di sviluppo (hot-restart): l'orchestratore salva lo
//! stato del gioco, lo ricompila, lo riavvia e gli fa ripristinare lo stato.
//!
//! Lo snapshot è JSON opaco per l'orchestratore: lo produce e lo consuma solo
//! il runtime, quindi il suo formato può cambiare senza toccare questo crate.

use serde::{Deserialize, Serialize};

/// Metodi BRP del ciclo di sviluppo.
pub mod methods {
    /// Nessun parametro. Risponde con lo snapshot del mondo (JSON opaco).
    pub const SNAPSHOT: &str = "oxide.snapshot";
    /// Parametri: uno snapshot prodotto da [`SNAPSHOT`]. Risponde con
    /// [`super::RestoreReport`].
    pub const RESTORE: &str = "oxide.restore";
    /// Nessun parametro. Risponde con il [`super::RestoreReport`] del
    /// ripristino fatto all'avvio, oppure `null` se non ce n'è stato uno.
    pub const RESTORE_REPORT: &str = "oxide.restore.report";
}

/// Variabile d'ambiente con il percorso di uno snapshot da ripristinare
/// all'avvio, subito dopo `Startup` e prima del primo frame.
pub const ENV_RESTORE_SNAPSHOT: &str = "OXIDE_RESTORE_SNAPSHOT";

/// Esito di un ripristino.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RestoreReport {
    /// Entità dello snapshot ritrovate nel nuovo mondo.
    pub matched_entities: u32,
    /// Entità dello snapshot che il nuovo codice non crea più.
    pub missing_entities: Vec<String>,
    /// Componenti e risorse riapplicati.
    pub restored_values: u32,
    /// Valori scartati, con il motivo (tipo rimosso o cambiato, ecc.).
    pub skipped: Vec<String>,
}
