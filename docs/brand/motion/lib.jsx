// Funzioni comuni agli script di animazione (EffectCraft, modello a oggetti in stile After Effects).
// SVG e LAYOUT li antepone build_motion.ps1: i pezzi generati da VectorCraft e le loro coordinate.

var ORANGE = [219 / 255, 67 / 255, 22 / 255];

// Un pezzo SVG come livello di forma; la tela è 1920x1080, quindi le coordinate sono quelle della comp.
function addSvg(comp, piece, name) {
    app.run('edit.pasteSvg', { svg: SVG[piece], name: name, comp: comp.id });
    return comp.layer(1);
}

// Un rettangolo arrotondato costruito al volo (scie e barre), sempre su tela 1920x1080.
function addRect(comp, name, x, y, w, h, hex, opacity) {
    var svg = '<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080" viewBox="0 0 1920 1080">' +
        '<rect x="' + x + '" y="' + y + '" width="' + w + '" height="' + h + '" rx="' + (h / 2) + '" fill="' + hex + '"/></svg>';
    app.run('edit.pasteSvg', { svg: svg, name: name, comp: comp.id });
    var L = comp.layer(1);
    if (opacity !== undefined) tr(L, 'Opacity').setValue(opacity);
    return L;
}

function tr(L, name) { return L.property('Transform').property(name); }

// Sposta il punto di ancoraggio in p senza spostare il disegno (scala e rotazione ruotano attorno a p).
function pivot(L, p) {
    tr(L, 'Anchor Point').setValue([p[0], p[1]]);
    tr(L, 'Position').setValue([p[0], p[1]]);
}

// Un null che non sposta nulla finché non lo si anima: ancoraggio e posizione coincidono in p.
function rig(comp, name, p) {
    var n = comp.layers.addNull();
    n.name = name;
    pivot(n, p);
    return n;
}

// Chiavi con andamento: inf = [influenza in entrata, influenza in uscita] in percentuale.
// [10, 90] parte deciso e arriva morbido; [60, 60] è un ease in-out.
function keys(prop, list) {
    for (var i = 0; i < list.length; i++) prop.setValueAtTime(list[i][0], list[i][1]);
    for (var j = 0; j < list.length; j++) {
        var inf = list[j][2] || [33, 33];
        var easeIn = new KeyframeEase(0, Math.max(0.1, inf[0]));
        var easeOut = new KeyframeEase(0, Math.max(0.1, inf[1]));
        var n = 1;
        if (prop.propertyValueType !== PropertyValueType.TwoD_SPATIAL &&
            prop.propertyValueType !== PropertyValueType.ThreeD_SPATIAL &&
            prop.value instanceof Array) n = prop.value.length;
        var ins = [], outs = [];
        for (var d = 0; d < n; d++) { ins.push(easeIn); outs.push(easeOut); }
        prop.setTemporalEaseAtKey(j + 1, ins, outs);
    }
}

function blur(L, list) {
    var b = L.property('Effects').addProperty('ADBE Gaussian Blur 2');
    var amount = b.property(1);
    if (list instanceof Array) keys(amount, list); else amount.setValue(list);
    return b;
}
