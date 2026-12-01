//! Build del gioco per la distribuzione.
//!
//! Non dipende da Bevy: guida cargo e gli strumenti di Windows come processi
//! esterni. Tutto il packaging sta in [`package`]; la Fase 2 aggiunge qui
//! accanto l'import degli asset.

pub mod package;
