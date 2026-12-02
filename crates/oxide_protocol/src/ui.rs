//! UI di gioco: il formato dei file del Content e i metodi BRP `oxide.ui.*`.
//!
//! - `.oxui` ([`UiDocument`]): un albero di widget con stili, binding ai dati
//!   del gioco e azioni;
//! - `.oxtheme` ([`Theme`]): colori, font, misure e classi di stile riusabili;
//! - `.oxloc` ([`StringTable`]): le stringhe di una lingua.
//!
//! Sono RON. Il modello sta qui, senza Bevy, perché lo usano sia il gioco
//! (`oxide_ui`, che lo traduce in nodi di `bevy_ui`) sia l'editor (UI Editor,
//! che legge e scrive i file). Il formato è descritto in `docs/ui.md`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const UI_EXTENSION: &str = "oxui";
pub const THEME_EXTENSION: &str = "oxtheme";
pub const LOCALE_EXTENSION: &str = "oxloc";

/// Un documento `.oxui`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiDocument {
    /// Tema (`.oxtheme` nel Content). Senza, il tema predefinito di Oxide.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Classi di stile del documento: si aggiungono (e prevalgono) su quelle del tema.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub styles: BTreeMap<String, Style>,
    /// Azioni del tasto "indietro" (Esc, B del gamepad) quando questo
    /// documento è la schermata attiva. Vuoto: chiude la schermata se è stata
    /// aperta da un'altra, altrimenti niente.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_back: Vec<UiAction>,
    /// Azioni eseguite quando la schermata si apre (per esempio `RefreshSaves`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_open: Vec<UiAction>,
    pub root: Widget,
}

impl UiDocument {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::Options::default()
            .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
            .from_str(text)
            .map_err(|err| err.to_string())
    }

    /// RON leggibile, con i campi predefiniti omessi.
    pub fn to_ron(&self) -> String {
        to_ron(self)
    }

    /// Il widget all'indirizzo `path` (indici dei figli a partire dalla radice).
    pub fn widget(&self, path: &[usize]) -> Option<&Widget> {
        path.iter().try_fold(&self.root, |widget, &index| widget.children.get(index))
    }

    pub fn widget_mut(&mut self, path: &[usize]) -> Option<&mut Widget> {
        path.iter().try_fold(&mut self.root, |widget, &index| widget.children.get_mut(index))
    }

    /// L'indirizzo del primo widget con questo `id` (visita in pre-ordine).
    pub fn find(&self, id: &str) -> Option<Vec<usize>> {
        fn walk(widget: &Widget, id: &str, path: &mut Vec<usize>) -> bool {
            if widget.id == id {
                return true;
            }
            for (index, child) in widget.children.iter().enumerate() {
                path.push(index);
                if walk(child, id, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
        let mut path = Vec::new();
        walk(&self.root, id, &mut path).then_some(path)
    }

    /// Tutti i widget in pre-ordine, con indirizzo e profondità.
    pub fn flatten(&self) -> Vec<(Vec<usize>, &Widget)> {
        fn walk<'a>(widget: &'a Widget, path: &mut Vec<usize>, out: &mut Vec<(Vec<usize>, &'a Widget)>) {
            out.push((path.clone(), widget));
            for (index, child) in widget.children.iter().enumerate() {
                path.push(index);
                walk(child, path, out);
                path.pop();
            }
        }
        let mut out = Vec::new();
        walk(&self.root, &mut Vec::new(), &mut out);
        out
    }
}

/// Modifiche del documento (UI Editor, control API `ui.*`). Gli indirizzi
/// sono quelli di [`UiDocument::widget`].
impl UiDocument {
    /// Inserisce `widget` fra i figli di `parent` (in fondo con `None`).
    /// Restituisce l'indirizzo del nuovo widget.
    pub fn insert(&mut self, parent: &[usize], index: Option<usize>, widget: Widget) -> Result<Vec<usize>, String> {
        let parent_widget = self.widget_mut(parent).ok_or("no widget at the parent path")?;
        let index = index.unwrap_or(parent_widget.children.len()).min(parent_widget.children.len());
        parent_widget.children.insert(index, widget);
        let mut path = parent.to_vec();
        path.push(index);
        Ok(path)
    }

    /// Toglie un widget (non la radice).
    pub fn remove(&mut self, path: &[usize]) -> Result<Widget, String> {
        let (index, parent) = path.split_last().ok_or("the root cannot be removed")?;
        let parent = self.widget_mut(parent).ok_or("no widget at that path")?;
        if *index >= parent.children.len() {
            return Err("no widget at that path".into());
        }
        Ok(parent.children.remove(*index))
    }

    /// Sposta un widget sotto `new_parent`, alla posizione `index` (contata
    /// dopo averlo tolto). Restituisce il nuovo indirizzo.
    pub fn move_to(&mut self, path: &[usize], new_parent: &[usize], index: usize) -> Result<Vec<usize>, String> {
        if new_parent.starts_with(path) {
            return Err("a widget cannot move inside itself".into());
        }
        let widget = self.remove(path)?;
        // Togliendolo, gli indirizzi dei fratelli successivi scalano.
        let mut parent = new_parent.to_vec();
        if let Some((last, prefix)) = path.split_last()
            && parent.len() > prefix.len()
            && parent.starts_with(prefix)
            && parent[prefix.len()] > *last
        {
            parent[prefix.len()] -= 1;
        }
        match self.insert(&parent, Some(index), widget.clone()) {
            Ok(path) => Ok(path),
            Err(err) => {
                // Si rimette dov'era.
                let (last, prefix) = path.split_last().expect("non radice");
                self.widget_mut(prefix).expect("genitore").children.insert(*last, widget);
                Err(err)
            }
        }
    }

    /// Sposta un widget fra i fratelli di `delta` posizioni.
    pub fn move_by(&mut self, path: &[usize], delta: isize) -> Result<Vec<usize>, String> {
        let (index, parent) = path.split_last().ok_or("the root cannot move")?;
        let count = self.widget(parent).ok_or("no widget at that path")?.children.len();
        let target = (*index as isize + delta).clamp(0, count as isize - 1) as usize;
        let parent = parent.to_vec();
        self.move_to(path, &parent, target)
    }

    /// Un campo del widget come JSON: `"id"`, `"class"`, `"style.background"`,
    /// `"kind"` (il nome della classe del tipo), `"kind.text"` (parametro del
    /// tipo), `"bind"`, `"on_click"`...
    pub fn get_field(&self, path: &[usize], field: &str) -> Result<serde_json::Value, String> {
        let widget = self.widget(path).ok_or("no widget at that path")?;
        if field == "kind" {
            return Ok(serde_json::Value::String(widget.kind.class().to_owned()));
        }
        let value = widget_json(widget)?;
        let mut current = &value;
        for part in field_parts(field, widget) {
            current = current.get(&part).unwrap_or(&serde_json::Value::Null);
        }
        Ok(current.clone())
    }

    /// Scrive un campo (vedi [`get_field`](Self::get_field)); `null` lo
    /// toglie. `"kind"` con il nome di una classe cambia tipo (parametri
    /// predefiniti, figli e resto restano).
    pub fn set_field(&mut self, path: &[usize], field: &str, value: serde_json::Value) -> Result<(), String> {
        let widget = self.widget_mut(path).ok_or("no widget at that path")?;
        if field == "kind" {
            let class = value.as_str().ok_or("kind: expected a widget type name (button, text...)")?;
            let kind = WidgetKind::from_class(class).ok_or_else(|| format!("unknown widget type {class:?}"))?;
            widget.kind = kind;
            return Ok(());
        }
        let mut json = widget_json(widget)?;
        let parts = field_parts(field, widget);
        let (last, prefix) = parts.split_last().ok_or("empty field")?;
        let mut current = &mut json;
        for part in prefix {
            if !current.get(part).is_some_and(serde_json::Value::is_object) {
                current[part.as_str()] = serde_json::Value::Object(Default::default());
            }
            current = current.get_mut(part).expect("appena messo");
        }
        let object = current.as_object_mut().ok_or_else(|| format!("{field}: not an object"))?;
        if value.is_null() {
            object.remove(last);
        } else {
            object.insert(last.clone(), value);
        }
        let updated: Widget = serde_json::from_value(json).map_err(|err| format!("{field}: {err}"))?;
        *widget = updated;
        Ok(())
    }
}

fn widget_json(widget: &Widget) -> Result<serde_json::Value, String> {
    serde_json::to_value(widget).map_err(|err| err.to_string())
}

/// `"kind.text"` → `["kind", "Button", "text"]`; gli altri campi per punti.
fn field_parts(field: &str, widget: &Widget) -> Vec<String> {
    let mut parts: Vec<String> = field.split('.').map(str::to_owned).collect();
    if parts.first().map(String::as_str) == Some("kind") && parts.len() > 1 {
        let variant = serde_json::to_value(&widget.kind)
            .ok()
            .and_then(|v| v.as_object().and_then(|o| o.keys().next().cloned()))
            .unwrap_or_default();
        parts.insert(1, variant);
    }
    parts
}

/// `"0/2/1"` → `[0, 2, 1]`; `""` è la radice.
pub fn parse_widget_path(text: &str) -> Option<Vec<usize>> {
    let text = text.trim().trim_matches('/');
    if text.is_empty() {
        return Some(Vec::new());
    }
    text.split('/').map(|part| part.trim().parse().ok()).collect()
}

pub fn format_widget_path(path: &[usize]) -> String {
    path.iter().map(usize::to_string).collect::<Vec<_>>().join("/")
}

fn to_ron<T: Serialize>(value: &T) -> String {
    let config = ron::ser::PrettyConfig::new()
        .indentor("    ".to_owned())
        .struct_names(false)
        .separate_tuple_members(false)
        .enumerate_arrays(false)
        .compact_arrays(true);
    ron::Options::default()
        .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
        .to_string_pretty(value, config)
        .unwrap_or_default()
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// Un widget e i suoi figli.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Widget {
    /// Nome del widget: serve per trovarlo (`oxide.ui.click`, codice del
    /// gioco, editor). Non deve per forza essere unico.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub kind: WidgetKind,
    /// Classi di stile, in ordine di priorità crescente. Ogni widget ha anche,
    /// prima di tutte, la classe del suo tipo (`button`, `text`, `slider`...).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub class: Vec<String>,
    /// Stile in linea: vince su tutte le classi.
    #[serde(skip_serializing_if = "is_default")]
    pub style: Style,
    /// Collegamenti ai dati del gioco.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bind: Vec<Binding>,
    /// Bottoni, voci di lista, tasti: al click (o conferma da tastiera e gamepad).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_click: Vec<UiAction>,
    /// Toggle, slider, campi di testo, dropdown, tab: quando cambia il valore.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub on_change: Vec<UiAction>,
    /// Prende il focus quando la schermata si apre.
    #[serde(skip_serializing_if = "is_default")]
    pub focus: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Widget>,
}

impl Widget {
    pub fn new(kind: WidgetKind) -> Self {
        Self { kind, ..Default::default() }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn with_children(mut self, children: impl IntoIterator<Item = Widget>) -> Self {
        self.children.extend(children);
        self
    }
}

/// Il tipo di widget con i suoi parametri.
///
/// I testi che cominciano con `@` sono chiavi delle tabelle di stringhe
/// (`"@menu.play"`); gli altri si mostrano così come sono.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub enum WidgetKind {
    /// Contenitore: flex o griglia secondo lo stile.
    #[default]
    Panel,
    Text {
        #[serde(default)]
        text: String,
    },
    /// Immagine del Content. `slice` (bordi in pixel dell'immagine:
    /// sinistra, destra, sopra, sotto) la rende 9-slice.
    Image {
        #[serde(default)]
        image: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slice: Option<[f32; 4]>,
    },
    Button {
        #[serde(default)]
        text: String,
    },
    /// Casella da spuntare; il valore è un `bool`.
    Toggle {
        #[serde(default)]
        text: String,
    },
    Slider {
        #[serde(default)]
        min: f32,
        #[serde(default = "one")]
        max: f32,
        /// 0: continuo.
        #[serde(default)]
        step: f32,
    },
    ProgressBar {
        #[serde(default)]
        min: f32,
        #[serde(default = "one")]
        max: f32,
    },
    TextField {
        #[serde(default)]
        placeholder: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_length: Option<usize>,
    },
    /// Lista scorrevole. Con `source` (percorso di una lista nei dati del
    /// gioco, per esempio `"SaveStatus.slots"`) il primo figlio è il modello
    /// ripetuto per ogni elemento; nei suoi binding `item` è l'elemento.
    /// Senza, i figli sono le voci.
    List {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        source: String,
        #[serde(default = "yes")]
        scroll: bool,
    },
    /// Scelta fra opzioni. Il valore è il `value` dell'opzione scelta. Con
    /// `source` le opzioni arrivano dal gioco: `"@languages"`,
    /// `"@resolutions"`, `"@quality"`.
    Dropdown {
        #[serde(default)]
        options: Vec<DropdownOption>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        source: String,
    },
    /// Schede: `tabs` sono le etichette, i figli le pagine (nello stesso
    /// ordine). Il valore è l'indice della scheda aperta.
    Tabs {
        #[serde(default)]
        tabs: Vec<String>,
    },
    /// Finestra con barra del titolo, trascinabile; la X chiude la schermata.
    Window {
        #[serde(default)]
        title: String,
        #[serde(default = "yes")]
        closable: bool,
        #[serde(default = "yes")]
        draggable: bool,
    },
    /// Tasto di un'azione di input: mostra il binding e al click aspetta il
    /// nuovo tasto (rimappatura, salvata nei binding del giocatore).
    KeyBinding {
        #[serde(default)]
        action: String,
        #[serde(default)]
        slot: usize,
    },
}

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

impl WidgetKind {
    /// Nome della classe implicita del tipo (`button`, `text`, ...).
    pub fn class(&self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Text { .. } => "text",
            Self::Image { .. } => "image",
            Self::Button { .. } => "button",
            Self::Toggle { .. } => "toggle",
            Self::Slider { .. } => "slider",
            Self::ProgressBar { .. } => "progress_bar",
            Self::TextField { .. } => "text_field",
            Self::List { .. } => "list",
            Self::Dropdown { .. } => "dropdown",
            Self::Tabs { .. } => "tabs",
            Self::Window { .. } => "window",
            Self::KeyBinding { .. } => "key_binding",
        }
    }

    /// Tutti i tipi, con i parametri predefiniti (per il menu "Add" dell'editor).
    pub fn all() -> Vec<WidgetKind> {
        vec![
            Self::Panel,
            Self::Text { text: "Text".into() },
            Self::Image { image: String::new(), slice: None },
            Self::Button { text: "Button".into() },
            Self::Toggle { text: "Toggle".into() },
            Self::Slider { min: 0.0, max: 1.0, step: 0.0 },
            Self::ProgressBar { min: 0.0, max: 1.0 },
            Self::TextField { placeholder: String::new(), max_length: None },
            Self::List { source: String::new(), scroll: true },
            Self::Dropdown { options: Vec::new(), source: String::new() },
            Self::Tabs { tabs: vec!["Tab".into()] },
            Self::Window { title: "Window".into(), closable: true, draggable: true },
            Self::KeyBinding { action: String::new(), slot: 0 },
        ]
    }

    /// Un tipo dal nome della sua classe (`"button"`), con i parametri predefiniti.
    pub fn from_class(name: &str) -> Option<WidgetKind> {
        Self::all().into_iter().find(|kind| kind.class() == name)
    }

    /// I widget che si possono attivare o regolare con tastiera e gamepad.
    pub fn is_focusable(&self) -> bool {
        matches!(
            self,
            Self::Button { .. }
                | Self::Toggle { .. }
                | Self::Slider { .. }
                | Self::TextField { .. }
                | Self::Dropdown { .. }
                | Self::KeyBinding { .. }
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct DropdownOption {
    pub value: String,
    /// Testo mostrato (anche `@chiave`); vuoto: il valore.
    pub text: String,
}

/// Collegamento fra un dato del gioco e una proprietà del widget.
///
/// Percorsi (`path`):
/// - `Tipo.campo.sotto` — una risorsa, col nome breve (`MatchState.score`) o
///   completo del tipo; i campi seguono la sintassi dei percorsi di reflection
///   di Bevy (`.0`, `[2]`);
/// - `self:Tipo.campo` — un componente dell'entità della radice UI o del
///   primo antenato che ce l'ha (barre della vita sopra i nemici);
/// - `#Nome:Tipo.campo` — un componente dell'entità con quel `Name`;
/// - `item.campo` o `item` — l'elemento della lista (dentro i modelli di `List`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Binding {
    pub to: BindTarget,
    pub path: String,
    /// Bidirezionale: il widget scrive il valore nel gioco quando cambia.
    #[serde(skip_serializing_if = "is_default")]
    pub write: bool,
    /// Per `Text`: modello con `{}` (il valore, anche `{:.1}`) e
    /// `{Altro.percorso}`; può essere una `@chiave` della tabella di stringhe.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// Per `Visible`/`Enabled`/`Checked`: vero se il valore (come testo) è
    /// uguale a questo. Senza, vale la "verità" del valore (non zero, non
    /// vuoto, `true`, `Some`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    /// Inverte la condizione.
    #[serde(skip_serializing_if = "is_default")]
    pub not: bool,
}

/// La proprietà del widget comandata da un [`Binding`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum BindTarget {
    /// Il valore del widget: slider, barra, toggle, campo di testo, dropdown,
    /// scheda aperta; per i testi è come `Text`.
    #[default]
    Value,
    /// Il testo (testi, etichette di bottoni e toggle).
    Text,
    Visible,
    Enabled,
    /// Massimo di slider e barre.
    Max,
    /// Immagine (percorso nel Content).
    Image,
    /// Colore di sfondo (`"#rrggbb"` o nome del tema).
    Background,
    /// Colore del testo.
    Color,
}

/// Cosa succede a un click o a un cambio di valore. Nei parametri di testo
/// `{item.campo}` è sostituito col campo dell'elemento della lista.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum UiAction {
    /// Flusso del gameplay framework (`GameFlow`).
    StartMatch,
    Pause,
    Resume,
    TogglePause,
    ToMenu,
    /// Salvataggio e caricamento di uno slot.
    Save(String),
    Load(String),
    /// Salva in uno slot nuovo (`save_1`, `save_2`, ...).
    SaveNew,
    /// Cancella uno slot.
    Delete(String),
    /// Rilegge l'elenco dei salvataggi (`SaveStatus.slots`).
    RefreshSaves,
    /// Apre un'altra schermata `.oxui` sopra questa (che si nasconde).
    Open(String),
    /// Chiude questa schermata e torna a quella che l'aveva aperta.
    Close,
    /// Scrive un valore in un percorso dei dati (come un binding).
    Set { path: String, value: String },
    /// Inverte un `bool` dei dati.
    Toggle(String),
    /// Rimappa un'azione di input: aspetta il prossimo tasto.
    Rebind { action: String, slot: usize },
    /// Riporta tutti i binding dell'input ai valori del gioco.
    ResetBindings,
    /// Preme e rilascia un'azione di input (`InjectedInput::tap`).
    Tap(String),
    /// Cambia la lingua del gioco.
    SetLanguage(String),
    /// Salva le impostazioni del giocatore (`GameSettings`) su disco.
    SaveSettings,
    /// Messaggio per il codice del gioco (`UiEvent` di `oxide_ui`).
    Event(String),
    /// Chiude il gioco.
    Quit,
}

/// Stile di un widget. Tutti i campi sono facoltativi: quelli assenti
/// prendono il valore delle classi precedenti o quello predefinito.
///
/// - **Misure** (`width`, `left`, `gap`...): testo come in CSS: `"12px"`,
///   `"50%"`, `"10vw"`, `"10vh"`, `"auto"`, o `"$nome"` per una misura del tema.
///   `padding`, `margin` e `border` accettano 1, 2 o 4 valori (`"8px 16px"`).
/// - **Colori**: `"#rgb"`, `"#rrggbb"`, `"#rrggbbaa"`, `"transparent"` o il
///   nome di un colore del tema.
/// - **Stati**: `hover`, `pressed`, `focus`, `disabled`, `checked` sono stili
///   che si sovrappongono quando il widget è in quello stato.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Style {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<Display>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wrap: Option<bool>,
    /// Allineamento lungo l'asse principale (`justify-content`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justify: Option<Align>,
    /// Allineamento dei figli sull'asse trasversale (`align-items`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<Align>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align_self: Option<Align>,
    /// Spazio fra i figli: `"8px"` o `"righe colonne"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_width: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_height: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_width: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_height: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grow: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shrink: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub basis: Option<String>,
    /// Colonne della griglia: `"1fr 2fr 120px auto"`, `"repeat(3, 1fr)"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<String>,
    /// Posto nella griglia: `"2"`, `"span 2"`, `"1 / 3"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overflow: Option<Overflow>,
    /// Ordine di disegno fra fratelli.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub z: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    /// Raggio degli angoli: `"6px"` o 4 valori (alto-sx, alto-dx, basso-dx, basso-sx).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<String>,
    /// Contorno (anello del focus): colore; lo spessore è `outline_width`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outline_width: Option<String>,
    /// Colore del testo (e tinta delle immagini).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Nome di un font del tema o percorso di un `.ttf`/`.otf` del Content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_align: Option<TextAlign>,
    /// Colore di riempimento di slider, barre, spunta dei toggle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    /// Colore del binario di slider e barre.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hover: Option<Box<Style>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pressed: Option<Box<Style>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Box<Style>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<Box<Style>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked: Option<Box<Style>>,
}

macro_rules! merge_fields {
    ($self:ident, $other:ident; $($field:ident),*) => {
        $( if $other.$field.is_some() { $self.$field = $other.$field.clone(); } )*
    };
}

impl Style {
    /// Sovrappone `other`: i suoi campi presenti vincono. Gli stati si
    /// fondono a loro volta.
    pub fn merge(&mut self, other: &Style) {
        merge_fields!(self, other; display, direction, wrap, justify, align, align_self, gap, width, height,
            min_width, min_height, max_width, max_height, padding, margin, border, position, left, right, top,
            bottom, grow, shrink, basis, columns, rows, column, row, overflow, z, background, border_color, radius,
            outline, outline_width, color, font, font_size, text_align, accent, track);
        for (mine, theirs) in [
            (&mut self.hover, &other.hover),
            (&mut self.pressed, &other.pressed),
            (&mut self.focus, &other.focus),
            (&mut self.disabled, &other.disabled),
            (&mut self.checked, &other.checked),
        ] {
            if let Some(theirs) = theirs {
                match mine {
                    Some(mine) => mine.merge(theirs),
                    None => *mine = Some(theirs.clone()),
                }
            }
        }
    }

    /// Lo stile senza gli stati.
    pub fn base(&self) -> Style {
        Style { hover: None, pressed: None, focus: None, disabled: None, checked: None, ..self.clone() }
    }

    /// Lo stile effettivo nello stato dato: base, poi checked, focus, hover,
    /// pressed, disabled.
    pub fn resolve(&self, state: WidgetState) -> Style {
        let mut out = self.base();
        let layers = [
            (state.checked, &self.checked),
            (state.focused, &self.focus),
            (state.hovered, &self.hover),
            (state.pressed, &self.pressed),
            (state.disabled, &self.disabled),
        ];
        for (active, layer) in layers {
            if active && let Some(layer) = layer {
                out.merge(&layer.base());
            }
        }
        out
    }

    /// I nomi dei campi (senza gli stati), per l'inspector dell'editor.
    pub fn field_names() -> &'static [&'static str] {
        &[
            "display", "direction", "wrap", "justify", "align", "align_self", "gap", "width", "height", "min_width",
            "min_height", "max_width", "max_height", "padding", "margin", "border", "position", "left", "right", "top",
            "bottom", "grow", "shrink", "basis", "columns", "rows", "column", "row", "overflow", "z", "background",
            "border_color", "radius", "outline", "outline_width", "color", "font", "font_size", "text_align", "accent",
            "track",
        ]
    }
}

/// Gli stati di un widget che cambiano lo stile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct WidgetState {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub disabled: bool,
    pub checked: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Display {
    Flex,
    Grid,
    None,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Direction {
    Row,
    Column,
    RowReverse,
    ColumnReverse,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Align {
    Start,
    End,
    Center,
    Stretch,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Baseline,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Position {
    Relative,
    Absolute,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Clip,
    /// Scorre in verticale.
    Scroll,
    ScrollX,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// Un tema `.oxtheme`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Theme {
    /// Nome → colore (`"#rrggbb"`); gli stili li usano per nome.
    pub colors: BTreeMap<String, String>,
    /// Nome → font del Content (`.ttf`/`.otf`). `"default"` è il font dei
    /// testi senza `font`.
    pub fonts: BTreeMap<String, String>,
    /// Nome → misura in pixel, usata negli stili come `"$nome"`.
    pub sizes: BTreeMap<String, f32>,
    /// Classi di stile. Quelle col nome di un tipo (`button`, `slider`...)
    /// valgono per tutti i widget di quel tipo.
    pub styles: BTreeMap<String, Style>,
}

impl Theme {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::Options::default()
            .with_default_extension(ron::extensions::Extensions::IMPLICIT_SOME)
            .from_str(text)
            .map_err(|err| err.to_string())
    }

    pub fn to_ron(&self) -> String {
        to_ron(self)
    }

    /// Sovrappone `other` (le sue voci vincono).
    pub fn merge(&mut self, other: &Theme) {
        self.colors.extend(other.colors.clone());
        self.fonts.extend(other.fonts.clone());
        self.sizes.extend(other.sizes.clone());
        for (name, style) in &other.styles {
            self.styles.entry(name.clone()).or_default().merge(style);
        }
    }
}

/// Le stringhe di una lingua (`.oxloc`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct StringTable {
    /// Codice della lingua (`"en"`, `"it"`).
    pub language: String,
    /// Nome della lingua nella lingua stessa (`"Italiano"`).
    pub name: String,
    pub strings: BTreeMap<String, String>,
}

impl StringTable {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::from_str(text).map_err(|err| err.to_string())
    }

    pub fn to_ron(&self) -> String {
        to_ron(self)
    }
}

/// Metodi BRP della UI (lato gioco). Esistono nei giochi con la feature `ui`
/// di `oxide_runtime` (attiva di default).
pub mod methods {
    /// Nessun parametro. Radici UI attive, schermate, lingua, scala.
    pub const UI_ROOTS: &str = "oxide.ui.roots";
    /// Parametri: [`super::UiTreeQuery`]. Widget di una radice con id,
    /// indirizzo, tipo, rettangolo sullo schermo, valore e stato.
    pub const UI_TREE: &str = "oxide.ui.tree";
    /// Parametri: [`super::UiPreview`]. Mostra un documento in anteprima sopra
    /// il gioco (UI Editor); `{"path": null}` la toglie.
    pub const UI_PREVIEW: &str = "oxide.ui.preview";
    /// Parametri: [`super::UiPick`]. Il widget dell'anteprima sotto il punto.
    pub const UI_PICK: &str = "oxide.ui.pick";
    /// Nessun parametro. Il widget cliccato nell'anteprima dall'ultima volta
    /// ([`super::UiPreviewPoll`]).
    pub const UI_POLL: &str = "oxide.ui.poll";
    /// Parametri facoltativi: [`super::UiLanguage`]. Lingua corrente e lingue
    /// disponibili; con `language` la cambia.
    pub const UI_LANGUAGE: &str = "oxide.ui.language";
    /// Parametri: [`super::UiOpen`]. Apre una schermata `.oxui`.
    pub const UI_OPEN: &str = "oxide.ui.open";
    /// Nessun parametro. Chiude la schermata in cima.
    pub const UI_CLOSE: &str = "oxide.ui.close";
    /// Parametri: [`super::UiWidgetRef`]. Clicca (attiva) un widget.
    pub const UI_CLICK: &str = "oxide.ui.click";
    /// Parametri: [`super::UiNavigate`]. Input di navigazione simulato.
    pub const UI_NAVIGATE: &str = "oxide.ui.navigate";
    /// Nessun parametro. Le impostazioni del giocatore (`GameSettings`).
    pub const UI_SETTINGS: &str = "oxide.ui.settings";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiTreeQuery {
    /// Bit dell'entità della radice; senza, la schermata attiva (o l'anteprima).
    pub root: Option<u64>,
    /// Oppure il documento.
    pub path: Option<String>,
}

/// Anteprima di un documento nel gioco.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiPreview {
    /// Documento nel Content; `None` toglie l'anteprima.
    pub path: Option<String>,
    /// Contenuto da mostrare subito, senza aspettare il file (modifiche non
    /// ancora reimportate). Senza, il file.
    pub document: Option<UiDocument>,
    /// Lingua dell'anteprima (non cambia quella del gioco).
    pub language: Option<String>,
    /// Risoluzione simulata `[larghezza, altezza]`.
    pub resolution: Option<[u32; 2]>,
    /// Widget da evidenziare (indirizzo `"0/2"`).
    pub selected: Option<String>,
    /// Nasconde le altre radici UI mentre l'anteprima è attiva (predefinito sì).
    pub solo: Option<bool>,
    /// I click sull'anteprima selezionano i widget invece di usarli.
    pub select_mode: Option<bool>,
}

/// Coordinate in pixel fisici relative al viewport del gioco.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct UiPick {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UiPickResult {
    /// Indirizzo del widget (`"0/2/1"`), se c'è.
    pub widget: Option<String>,
    pub id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UiPreviewPoll {
    pub active: bool,
    pub path: Option<String>,
    /// Il widget cliccato nell'anteprima dall'ultima chiamata.
    pub picked: Option<String>,
    /// Ultimo errore di caricamento del documento.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiLanguage {
    pub language: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UiOpen {
    pub path: String,
}

/// Un widget: per `id` (nella schermata attiva o in tutte le radici) o per
/// indirizzo in una radice.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct UiWidgetRef {
    pub id: Option<String>,
    /// Bit dell'entità del widget (da `oxide.ui.tree`).
    pub entity: Option<u64>,
    pub root: Option<u64>,
    pub widget: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiNavigate {
    Up,
    Down,
    Left,
    Right,
    Confirm,
    Back,
    NextTab,
    PreviousTab,
}

#[cfg(test)]
mod tests {
    use super::*;

    const MENU: &str = r##"
(
    theme: "ui/theme.oxtheme",
    styles: { "title": (font_size: 44, color: "accent") },
    on_back: [Resume],
    root: (
        id: "menu",
        style: (direction: Column, gap: "10px", padding: "28px 16px"),
        children: [
            (kind: Text(text: "@menu.title"), class: ["title"]),
            (id: "play", kind: Button(text: "@menu.play"), on_click: [StartMatch], focus: true),
            (kind: Slider(min: 0, max: 1, step: 0.05), bind: [(path: "GameSettings.audio.master", write: true)]),
            (kind: List(source: "SaveStatus.slots"), children: [
                (kind: Button(text: "{item.slot}"), on_click: [Load("{item.slot}")]),
            ]),
            (kind: Text(), bind: [(to: Text, path: "MatchState.score", format: "Score {}")]),
        ],
    ),
)
"##;

    #[test]
    fn documents_parse_and_round_trip() {
        let doc = UiDocument::from_ron(MENU).unwrap();
        assert_eq!(doc.theme.as_deref(), Some("ui/theme.oxtheme"));
        assert_eq!(doc.root.children.len(), 5);
        assert_eq!(doc.root.style.direction, Some(Direction::Column));
        assert_eq!(doc.root.children[1].on_click, vec![UiAction::StartMatch]);
        assert!(doc.root.children[1].focus);
        assert_eq!(doc.find("play"), Some(vec![1]));
        assert_eq!(doc.widget(&[3, 0]).unwrap().on_click, vec![UiAction::Load("{item.slot}".into())]);
        let text = doc.to_ron();
        let again = UiDocument::from_ron(&text).unwrap();
        assert_eq!(doc, again, "{text}");
        // Anche in JSON (editor, BRP).
        let json = serde_json::to_string(&doc).unwrap();
        assert_eq!(serde_json::from_str::<UiDocument>(&json).unwrap(), doc);
    }

    #[test]
    fn styles_merge_and_resolve_states() {
        let mut base = Style {
            background: Some("#111".into()),
            hover: Some(Box::new(Style { background: Some("#222".into()), ..Default::default() })),
            ..Default::default()
        };
        base.merge(&Style {
            color: Some("white".into()),
            pressed: Some(Box::new(Style { background: Some("#333".into()), ..Default::default() })),
            ..Default::default()
        });
        assert_eq!(base.resolve(WidgetState::default()).background.as_deref(), Some("#111"));
        let hovered = WidgetState { hovered: true, ..Default::default() };
        assert_eq!(base.resolve(hovered).background.as_deref(), Some("#222"));
        let pressed = WidgetState { hovered: true, pressed: true, ..Default::default() };
        assert_eq!(base.resolve(pressed).background.as_deref(), Some("#333"));
        assert_eq!(base.resolve(pressed).color.as_deref(), Some("white"));
    }

    #[test]
    fn documents_are_edited_by_path() {
        let mut doc = UiDocument::from_ron(MENU).unwrap();
        // Aggiunta, spostamento, rimozione.
        let added = doc.insert(&[], Some(0), Widget::new(WidgetKind::Text { text: "Hi".into() }).with_id("hi")).unwrap();
        assert_eq!(added, vec![0]);
        assert_eq!(doc.find("play"), Some(vec![2]));
        assert_eq!(doc.move_by(&[0], 2).unwrap(), vec![2]);
        assert_eq!(doc.find("hi"), Some(vec![2]));
        assert_eq!(doc.move_to(&[2], &[4], 0).unwrap(), vec![3, 0], "dentro la lista, che scala di uno");
        assert_eq!(doc.find("hi"), Some(vec![3, 0]));
        assert!(doc.move_to(&[3], &[3, 0], 0).is_err(), "non dentro se stesso");
        assert_eq!(doc.remove(&[3, 0]).unwrap().id, "hi");
        assert!(doc.remove(&[]).is_err());
        // Campi.
        let play = doc.find("play").unwrap();
        doc.set_field(&play, "style.background", serde_json::json!("#ff0000")).unwrap();
        assert_eq!(doc.widget(&play).unwrap().style.background.as_deref(), Some("#ff0000"));
        assert_eq!(doc.get_field(&play, "style.background").unwrap(), serde_json::json!("#ff0000"));
        doc.set_field(&play, "style.background", serde_json::Value::Null).unwrap();
        assert_eq!(doc.widget(&play).unwrap().style.background, None);
        doc.set_field(&play, "kind.text", serde_json::json!("@menu.start")).unwrap();
        assert_eq!(doc.widget(&play).unwrap().kind, WidgetKind::Button { text: "@menu.start".into() });
        assert_eq!(doc.get_field(&play, "kind").unwrap(), serde_json::json!("button"));
        doc.set_field(&play, "on_click", serde_json::json!(["Resume", {"Open": "ui/x.oxui"}])).unwrap();
        assert_eq!(doc.widget(&play).unwrap().on_click, vec![UiAction::Resume, UiAction::Open("ui/x.oxui".into())]);
        doc.set_field(&play, "kind", serde_json::json!("toggle")).unwrap();
        assert!(matches!(doc.widget(&play).unwrap().kind, WidgetKind::Toggle { .. }));
        assert!(doc.set_field(&play, "style.display", serde_json::json!("Sideways")).is_err());
        assert!(doc.set_field(&play, "kind", serde_json::json!("nope")).is_err());
    }

    #[test]
    fn widget_paths() {
        assert_eq!(parse_widget_path("0/2/1"), Some(vec![0, 2, 1]));
        assert_eq!(parse_widget_path(""), Some(vec![]));
        assert_eq!(parse_widget_path("a"), None);
        assert_eq!(format_widget_path(&[3, 1]), "3/1");
    }
}
