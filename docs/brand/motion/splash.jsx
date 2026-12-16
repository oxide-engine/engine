// Editor splash: abstract background in a perfect 4 s loop at 60 fps.
// Orange streaks cross the screen like the slots of the E, behind a large ghost mark
// and a breathing glow; the logo stays still. Version, status and loading bar
// are not in the image: the editor draws them (docs/brand/README.md, Splash).
//
// Besides the "Splash" comp (the video) there are the separate layers the editor composes itself,
// animating glow and streaks: "Splash Background", "Splash Glow", "Splash Logo".
// The editor's streaks (crates/oxide_editor/src/splash.rs) reproduce the same numbers: same
// generator, same seed, same draw order. If you change it here, change it there too.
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

// Glow: a very blurred orange ellipse over the ghost mark.
function addGlow(comp, breathing) {
    app.run('edit.pasteSvg', { comp: comp.id, name: 'Glow', svg:
        '<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080" viewBox="0 0 1920 1080">' +
        '<ellipse cx="1480" cy="560" rx="520" ry="440" fill="#DB4316"/></svg>' });
    var glow = comp.layer(1);
    blur(glow, 400);
    if (breathing) tr(glow, 'Opacity').expression = '10 + 4 * Math.sin(2 * Math.PI * time / ' + LOOP + ')';
}

// Streaks: each one covers W pixels in LOOP/n seconds, so at the end of the loop it is exactly back at the start.
// Drawn just outside the left edge, they move to the right with an expression.
function addStreaks(comp) {
    var W = 2400;
    var rnd = 7;
    function random() { rnd = (rnd * 16807) % 2147483647; return (rnd - 1) / 2147483646; }
    // Some rows follow the slots of the ghost mark (centre 560, scale 640/237).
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
