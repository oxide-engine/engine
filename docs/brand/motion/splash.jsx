// Splash dell'editor: fondo astratto in loop perfetto di 4 s a 60 fps.
// Scie arancioni attraversano lo schermo come le feritoie della E, dietro a un grande segno
// fantasma e a un bagliore che respira; il logo resta fermo. Versione, stato e barra del
// caricamento non stanno nell'immagine: li disegna l'editor (docs/brand/README.md, Splash).
//
// Oltre alla comp "Splash" (il video) ci sono i livelli separati che l'editor compone da sé,
// animando bagliore e scie: "Splash Background", "Splash Glow", "Splash Logo".
// Le scie dell'editor (crates/oxide_editor/src/splash.rs) rifanno gli stessi numeri: stesso
// generatore, stesso seme, stesso ordine di estrazione. Se cambi qui, cambia anche là.
var LOOP = 4;
var BG = [18 / 255, 17 / 255, 16 / 255];

function newComp(name) {
    var comp = app.project.items.addComp(name, 1920, 1080, 1, LOOP, 60);
    comp.bgColor = BG;
    return comp;
}

function addBackground(comp) {
    comp.layers.addSolid(BG, 'Background', 1920, 1080, 1);
    addSvg(comp, 'splash-ghost', 'Ghost Mark');
}

// Bagliore: un'ellisse arancione molto sfocata sopra al segno fantasma.
function addGlow(comp, breathing) {
    app.run('edit.pasteSvg', { comp: comp.id, name: 'Glow', svg:
        '<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080" viewBox="0 0 1920 1080">' +
        '<ellipse cx="1480" cy="560" rx="520" ry="440" fill="#DB4316"/></svg>' });
    var glow = comp.layer(1);
    blur(glow, 400);
    if (breathing) tr(glow, 'Opacity').expression = '10 + 4 * Math.sin(2 * Math.PI * time / ' + LOOP + ')';
}

// Scie: ognuna percorre W pixel in LOOP/n secondi, quindi a fine loop torna esattamente al via.
// Disegnate appena fuori dal bordo sinistro, si spostano verso destra con un'espressione.
function addStreaks(comp) {
    var W = 2400;
    var rnd = 7;
    function random() { rnd = (rnd * 16807) % 2147483647; return (rnd - 1) / 2147483646; }
    // Alcune righe ricalcano le feritoie del segno fantasma (centro 560, scala 640/237).
    var ghostK = 640 / 237, rows = [];
    var slotRows = [-113, -44, 44, 113];
    for (var r = 0; r < slotRows.length; r++) rows.push(560 + slotRows[r] * ghostK);
    for (var q = 0; q < 10; q++) rows.push(80 + random() * 920);
    for (var i = 0; i < rows.length; i++) {
        var len = 140 + Math.round(random() * 320);
        var h = i < slotRows.length ? 8 : 2 + Math.round(random() * 6);
        var color = random() < 0.2 ? '#F2EEEA' : '#DB4316';
        var opacity = i < slotRows.length ? 45 : 8 + Math.round(random() * 30);
        var L = addRect(comp, 'Streak ' + (i + 1), -len, Math.round(rows[i] - h / 2), len, h, color, opacity);
        var speed = (1 + Math.floor(random() * 3)) * W / LOOP;
        var x0 = Math.round(random() * W);
        tr(L, 'Position').expression =
            'var dx = (' + x0 + ' + ' + speed + ' * time) % ' + W + '; [960 + dx, 540]';
        if (h >= 6) blur(L, 4);
    }
}

function addLogo(comp) {
    addSvg(comp, 'splash-lockup', 'Logo');
}

var splash = newComp('Splash');
addBackground(splash);
addGlow(splash, true);
addStreaks(splash);
addLogo(splash);

addBackground(newComp('Splash Background'));
addGlow(newComp('Splash Glow'), false);
addLogo(newComp('Splash Logo'));
