// Logo reveal on solid black, 4.5 s at 60 fps.
//  0.00  three orange streaks come in from the left towards the centre
//  0.15  the disc bursts from the centre with a small bounce
//  0.50  the hole opens: the O
//  1.00  the slots run to the right: the E
//  1.55  the mark slides to the left, "Oxide" and "Engine" come out from behind, blurred
//  2.40  slow push forward of the whole scene until the end
var comp = app.project.items.addComp('Logo Reveal', 1920, 1080, 1, 4.5, 60);
comp.bgColor = [0, 0, 0];
comp.layers.addSolid([0, 0, 0], 'Black', 1920, 1080, 1);

var M = LAYOUT.markCenter;
var world = rig(comp, 'World', [960, 540]);

// Entry streaks, aligned with the arms of the E.
var streakY = [-44, 0, 44];
for (var s = 0; s < 3; s++) {
    var st = addRect(comp, 'Streak ' + (s + 1), 0, 540 + streakY[s] - 3, 520, 6, '#DB4316');
    var t0 = s * 0.04;
    keys(tr(st, 'Position'), [[t0, [-560, 540]], [t0 + 0.22, [700, 540], [90, 10]]]);
    keys(tr(st, 'Opacity'), [[t0 + 0.12, 100], [t0 + 0.26, 0]]);
    st.parent = world;
}

// The words sit under the mark: they slide out from behind the disc.
var oxide = addSvg(comp, 'reveal-oxide', 'Oxide');
var engine = addSvg(comp, 'reveal-engine', 'Engine');
var words = [[oxide, 1.85], [engine, 2.02]];
for (var w = 0; w < words.length; w++) {
    var L = words[w][0], t = words[w][1];
    keys(tr(L, 'Position'), [[t, [840, 540]], [t + 0.6, [960, 540], [85, 10]]]);
    keys(tr(L, 'Opacity'), [[t, 0], [t + 0.35, 100, [60, 20]]]);
    blur(L, [[t, 18], [t + 0.45, 0, [70, 20]]]);
    L.parent = world;
}

var markRig = rig(comp, 'Mark', M);
var disc = addSvg(comp, 'reveal-disc', 'Disc');
pivot(disc, M);
keys(tr(disc, 'Scale'), [
    [0.15, [0, 0]], [0.55, [112, 112], [10, 60]], [0.72, [95, 95], [50, 50]], [0.88, [100, 100], [60, 30]]
]);
var hole = addSvg(comp, 'reveal-hole', 'Hole');
pivot(hole, M);
keys(tr(hole, 'Scale'), [[0.5, [0, 0]], [0.95, [100, 100], [85, 10]]]);
hole.parent = disc;

// Slots: they stretch to the right from the centre of the mark, the two inner ones first.
var slotStart = [1.08, 1.0, 1.0, 1.08];
for (var i = 0; i < 4; i++) {
    var sl = addSvg(comp, 'reveal-slot' + (i + 1), 'Slot ' + (i + 1));
    pivot(sl, M);
    keys(tr(sl, 'Scale'), [[slotStart[i], [0, 100]], [slotStart[i] + 0.34, [100, 100], [85, 10]]]);
    sl.parent = disc;
}
disc.parent = markRig;
markRig.parent = world;
// The mark starts at the centre of the screen and slides into its place next to the wordmark.
keys(tr(markRig, 'Position'), [[1.55, [960, 540]], [2.25, M, [70, 40]]]);

keys(tr(world, 'Scale'), [[2.4, [100, 100]], [4.5, [103, 103], [10, 10]]]);
