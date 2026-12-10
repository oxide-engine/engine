# Audio

L'audio di Oxide sta nel crate `oxide_audio`, esportato da `oxide_runtime` come
`oxide_runtime::audio` dietro la feature `audio` (attiva di default, come
`physics` e `gameplay`). Sotto c'è [kira](https://docs.rs/kira) 0.12, usato
direttamente.

## La scelta del backend

Candidati, tutti compatibili con Bevy 0.20:

| | Audio di Bevy 0.20 (rodio 0.22) | bevy_kira_audio 0.27 (kira 0.12) | kira 0.12 diretto |
|---|---|---|---|
| Spaziale | listener con due "orecchie" (`SpatialListener`), volume per distanza con la formula fissa di rodio, scala globale | calcolato in un sistema ECS: volume e panning di ogni istanza da una curva di smorzamento | tracce spaziali nel thread audio: distanza minima e massima, curva di attenuazione, panning per orecchio, posizioni interpolate dentro al blocco audio |
| Mixer, bus | no: solo `GlobalVolume` e volume per sink | canali: risorse tipizzate (un tipo Rust per canale), quindi decisi a compile time | sotto-tracce annidabili, create e distrutte a runtime, con volume, pausa e invii |
| Effetti | no | sì, sui canali | filtro (passa-basso/alto/banda), riverbero, delay, compressore, EQ, distorsione; effetti propri col trait `Effect` |
| Doppler | no | no | no, ma la velocità di riproduzione si cambia con un tween: lo si calcola noi |
| Streaming | no (si decodifica tutto) | sì | sì, decodifica in un thread di kira |
| Dove gira il lavoro | thread di rodio; posizioni aggiornate dall'ECS | thread di kira; volume/panning spaziale dall'ECS ogni frame | thread di kira; dall'ECS solo posizioni |

Scelto **kira diretto**:

- È l'unico che ha mixer a bus *definiti a runtime* ed effetti. I bus del
  progetto stanno in un file che l'editor modifica: con i canali tipizzati di
  bevy_kira_audio un bus nuovo richiederebbe un tipo Rust nuovo e una
  ricompilazione.
- La spazializzazione di kira lavora per campione nel thread audio, con la
  posizione interpolata dentro il blocco. Quella di bevy_kira_audio aggiorna
  volume e panning una volta per frame dall'ECS: costa lavoro al frame e, a
  frame rate bassi, si sente a scalini.
- I componenti devono essere nostri comunque (`Reflect`, salvati nelle scene,
  modificabili dall'inspector, leggibili via BRP). bevy_kira_audio sarebbe uno
  strato in mezzo da tradurre, con la sua API da seguire a ogni versione;
  kira non dipende da Bevy, quindi un aggiornamento di Bevy non lo tocca.
- L'audio di Bevy non ha bus né effetti: per Master/Music/SFX con
  riverbero e filtri andrebbe riscritto quasi tutto.

Con la feature `audio`, `OxidePlugins` disabilita l'`AudioPlugin` di Bevy:
due uscite aperte sulla scheda audio e due loader per gli stessi file non
servono.

## Cosa c'è

- **[`AudioEmitter`]** (componente, salvato nella scena, modificabile
  nell'inspector): clip del Content, bus, volume (dB), pitch, loop, autoplay,
  spaziale sì/no, distanza minima e massima, curva (`Linear`, `Gentle`,
  `Steep`, `Constant`), panning, doppler. Lo stato di riproduzione è in
  `EmitterPlayback` (aggiunto da solo): `play()`, `stop()`, `playing`,
  `distance`, `doppler`, `error`.
- **`AudioListener`**: chi ascolta. Senza, la camera 3D attiva del gioco con
  l'ordine più alto. Nell'editor, fuori dal Play, la camera dell'editor.
- **`PlaySound`** (messaggio): un colpo singolo senza entità (passi, spari),
  spaziale se ha una posizione. La voce sparisce quando finisce.
- **`AudioMixer`** (risorsa): la configurazione dei bus. `edit`,
  `set_volume`, `set_muted`; `dirty` se ci sono modifiche non salvate.
- **`AudioClip`** (asset): `.ogg`, `.wav`, `.flac`, `.mp3`.

### Audio spaziale

Ogni emitter spaziale suona su una traccia spaziale di kira figlia del suo
bus. Kira, nel thread audio:

- attenua il volume fra `min_distance` e `max_distance`, in decibel, con la
  curva scelta;
- distribuisce il segnale fra le orecchie secondo la direzione (`panning`:
  0 mono, 1 tutto da un lato).

Il listener segue posizione e rotazione della camera (davanti è -Z, come in
Bevy). Ogni frame si aggiornano, in parallelo:

- le posizioni (con un tween lungo quanto il frame, niente scalini);
- il doppler: rapporto di velocità `(c + v_listener) / (c - v_sorgente)`
  lungo la congiungente, con `c` = 343 m/s, limitato fra 0,5 e 2;
- volume e pitch se cambiati.

### Bus e mixer

Bus predefiniti: `Master` (radice), `Music`, `SFX`, `UI`, `Voice`. Il
progetto può aggiungerne altri (per esempio `Footsteps` sotto `SFX`).

Ogni bus ha:

- volume in dB;
- mute;
- solo: se almeno un bus è in solo, suonano solo quelli in solo, i loro figli
  e gli antenati che li portano a Master;
- `pause_with_game`: le voci si fermano quando il tempo virtuale è in pausa.
  Di default è attivo su `SFX` e `Voice`, spento su `Music`, `UI` e `Master`;
- fino a 8 effetti in catena: `low_pass`, `high_pass`, `reverb`.

Ogni bus è una sotto-traccia di kira. In coda agli effetti ci sono il fader
(volume e mute) e il misuratore, quindi il VU è *dopo* il fader. Il
misuratore è un effetto nostro: scrive picco e valore efficace per canale in
atomici, con un rilascio di circa 300 ms, e il gioco li legge senza lock.

Volume, mute, solo e parametri degli effetti cambiano al volo, con tween di
50 ms. Se cambia la forma del mixer (bus aggiunti o tolti, genitori, tipo o
numero di effetti), le tracce si ricostruiscono e gli emitter che suonavano
ripartono da soli.

Il mixer si salva in `Content/audio/main.oxmixer` (RON, `AssetKind::AudioMixer`):

```ron
MixerConfig(
    buses: [
        BusConfig(name: "Master", parent: None, volume_db: 0.0, muted: false, solo: false, pause_with_game: false, effects: []),
        BusConfig(name: "SFX", parent: Some("Master"), volume_db: -3.0, muted: false, solo: false, pause_with_game: true,
            effects: [{"type": "reverb", "feedback": 0.8, "damping": 0.3, "stereo_width": 1.0, "mix": 0.2}]),
    ],
)
```

All'avvio il gioco lo carica come asset, se il progetto ce l'ha; altrimenti
usa i bus predefiniti. Quando l'editor lo reimporta, il gioco lo ricarica a
caldo. `oxide.audio.save_mixer` lo scrive dal gioco nel Content, come il bake
delle reflection probe.

### Clip e import

`AssetKind::Audio` (`.ogg`, `.wav`, `.flac`, `.mp3`): l'import copia il file
così com'è. Il loader gira nei thread degli asset di Bevy:

- le clip fino a 1 MiB (compresse) si decodificano subito, una volta sola:
  suonarle costa solo copiare un `Arc`;
- quelle più grandi (musica) restano compresse in memoria e si decodificano in
  streaming nel thread di kira mentre suonano.

Every track is also analysed at import (crate `oxide_beat`, about a second
per track): tempo, beat grid, downbeats, energy and sections go into
`<track>.oxbeat` next to it, which the clip loader reads with the track.
See `docs/live.md`, "Track analysis".

### Multithreading

| lavoro | dove |
|---|---|
| missaggio, effetti, spazializzazione, VU | thread audio di kira (WASAPI tramite cpal) |
| decodifica delle clip brevi | thread degli asset di Bevy |
| decodifica in streaming | thread di decodifica di kira |
| posizioni, doppler, volume, pitch degli emitter | `par_iter_mut` sul pool di calcolo |
| avvio e arresto delle voci | sistema seriale, solo quando qualcosa cambia |

Dal frame del gioco all'audio passano solo comandi su code senza lock.

### Senza scheda audio

Se non c'è un dispositivo di uscita (server, macchine virtuali, CI), o con
`OXIDE_AUDIO=silent`, si usa il backend finto di kira, fatto avanzare a ogni
frame col tempo reale. Mixer, VU, fine delle voci e stato via BRP funzionano
uguale, solo che non si sente niente. I test girano così.

### Nell'editor

- Fuori dal Play gli emitter con autoplay non partono, come in Unreal. Le
  anteprime e i Play espliciti suonano.
- La pausa dei bus (`pause_with_game`) vale solo durante il Play.
- Gli emitter spaziali selezionati mostrano due sfere: il raggio del volume
  pieno e quello del silenzio.

## Uso

```rust
use oxide_runtime::audio::prelude::*;

// Musica
commands.spawn(AudioEmitter::music("audio/music.ogg"));

// Un suono nel mondo
commands.spawn((
    Transform::from_xyz(3.0, 0.0, -2.0),
    AudioEmitter { looping: true, max_distance: 15.0, ..AudioEmitter::new("audio/fire.ogg") },
));

// Un colpo singolo
fn shoot(mut sounds: MessageWriter<PlaySound>, server: Res<AssetServer>) {
    sounds.write(PlaySound::new(server.load("audio/shot.wav"), "SFX").at(Vec3::new(1.0, 0.0, 0.0)));
}

// Opzioni del gioco
fn options(mut mixer: ResMut<AudioMixer>) {
    mixer.set_volume("Music", -12.0);
}
```

## Editor

- **Audio Mixer** (pannello, scheda accanto al Content Browser): un canale per
  bus con fader (-60…+12 dB), VU stereo (barra = RMS, tacca = picco, verde,
  giallo sopra -12 dB, rosso sopra -3 dB), M (mute), S (solo), ⏸ (pausa col
  gioco), voci attive. Un click sceglie il bus: sotto compaiono i suoi effetti
  (aggiungi, togli, slider dei parametri). Ancora sotto, gli emitter della
  scena con ▶/■, clip, bus, distanza dal listener e rapporto del doppler.
  "+ Bus" aggiunge un bus sotto quello scelto, "Save Mixer" scrive il file
  (il pallino indica modifiche non salvate), "Stop Previews" ferma le
  anteprime. Lo stato si rilegge dieci volte al secondo.
- **Content Browser**: filtro "Audio"; i suoni hanno un pulsante ▶/■ sul
  riquadro e si ascoltano anche col doppio click. L'anteprima la suona
  l'editor stesso con kira, leggendo il file sorgente: non serve il gioco. Un
  suono trascinato nel viewport diventa un Audio Emitter con quella clip; il
  doppio click su un `.oxmixer` apre l'Audio Mixer.
- **Add › Audio Emitter** (menu, palette, `entity.create` con
  `audio_emitter`): un emitter spaziale senza clip, da scegliere
  nell'inspector.
- **Gizmo**: gli emitter spaziali selezionati mostrano il raggio del volume
  pieno e quello del silenzio.

### Control API (versione 7)

`audio.state`, `audio.set_bus`, `audio.add_bus`, `audio.remove_bus`,
`audio.set_effects`, `audio.save_mixer`, `audio.emitter` e `audio.play`
passano al gioco i metodi BRP qui sotto. `audio.stop` ferma le clip suonate
dal gioco e l'anteprima dell'editor. `audio.preview { "path" }` suona un suono
del Content nell'editor; con `{ "stop": true }` lo ferma.

```powershell
oxide editor audio.state --port 17803
oxide editor audio.set_bus bus=Music volume_db=-12 --port 17803
oxide editor audio.preview path=audio/step.wav --port 17803
```

## BRP (`oxide.audio.*`)

Nomi e parametri sono in `oxide_protocol::audio`.

| metodo | parametri | risposta |
|---|---|---|
| `oxide.audio.state` | — | `AudioState`: backend, frequenza, listener, bus con picco/RMS in dBFS e voci, emitter (posizione, distanza, doppler, errore), voci totali, pausa |
| `oxide.audio.set_bus` | `{ bus, volume_db?, muted?, solo?, pause_with_game?, parent? }` | il bus |
| `oxide.audio.add_bus` | `{ name, parent? }` | il bus |
| `oxide.audio.remove_bus` | `{ bus }` | `{ removed: [...] }` (solo bus custom, con i figli) |
| `oxide.audio.set_effects` | `{ bus, effects: [BusEffect] }` | il bus |
| `oxide.audio.save_mixer` | `{ path? }` | `{ path, file }` |
| `oxide.audio.emitter` | `{ entity, action: "play" \| "stop" }` | — |
| `oxide.audio.play` | `{ clip, bus?, position?, volume_db?, looping? }` | `{ voice }` |
| `oxide.audio.stop_previews` | — | `{ stopped }` |
