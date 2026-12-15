//! What the waveform editor looks like: toolbar, waveform, side panel.

use gpui_component::scroll::ScrollableElement as _;
use super::editor::{Drag, Field, Handle, WaveformEditor};
use super::view::{self, Picture, Span, Units};
use crate::i18n::{tr, trf};
use crate::material::fields::{self, Fields, NumberOptions};
use crate::project::ProjectState;
use crate::{actions, icons, ui};
use gpui::{
    AnyElement, App, Context, CursorStyle, Div, MouseButton, MouseDownEvent, PathBuilder, Render, ScrollEvent, SharedString, Stateful, Window, canvas,
    div, point, prelude::*, px, rgb,
};
use oxide_protocol::wave::{FadeCurve, LoudnessMode, Normalize};
use oxide_wave::wav::SampleFormat;
use oxide_wave::{GainLimit, Measures};
use std::rc::Rc;

const SIDE_WIDTH: f32 = 340.;
const OVERVIEW: f32 = 34.;
/// Columns of the measures.
const MEASURE: f32 = 62.;
const UNIT: f32 = 36.;

fn faded(button: Stateful<Div>, on: bool) -> Stateful<Div> {
    button.when(!on, |button| button.opacity(0.45))
}

fn dim(text: impl Into<SharedString>) -> Div {
    div().px_3().py(px(1.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(text.into())
}

fn row(label: SharedString, tip: SharedString, control: impl IntoElement) -> AnyElement {
    let id = SharedString::from(format!("wave-label-{label}"));
    ui::property_row(
        ui::property_label(label, 0).id(id).tooltip(ui::tooltip(tip)),
        div().flex().flex_1().min_w(px(0.)).items_center().gap_1().child(control),
    )
    .into_any_element()
}

/// A small button with a fade curve drawn inside.
fn curve_button(curve: FadeCurve, out: bool, active: bool) -> Stateful<Div> {
    let picture = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (width, height) = (bounds.size.width - px(8.), bounds.size.height - px(8.));
            let mut line = PathBuilder::stroke(px(1.5));
            for step in 0..=20 {
                let t = step as f32 / 20.;
                let gain = curve.gain(if out { 1. - t } else { t });
                let at = point(bounds.origin.x + px(4.) + width * t, bounds.origin.y + px(4.) + height * (1. - gain));
                if step == 0 { line.move_to(at) } else { line.line_to(at) }
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, rgb(if active { view::FADE } else { 0xb0b0b0 }));
            }
        },
    );
    div()
        .id(SharedString::from(format!("wave-curve-{out}-{}", curve.key())))
        .w(px(34.))
        .h(px(22.))
        .flex_none()
        .rounded(px(3.))
        .border_1()
        .border_color(rgb(if active { ui::ACCENT } else { 0x3c3c3c }))
        .bg(rgb(if active { 0x1d3d5e } else { 0x2c2c2c }))
        .hover(|style| style.bg(rgb(0x3d3d3d)))
        .cursor_pointer()
        .tooltip(ui::tooltip(tr(curve.label())))
        .child(picture.size_full())
}

impl WaveformEditor {
    fn toolbar(&mut self, playing: bool, cx: &mut Context<Self>) -> AnyElement {
        let dirty = self.doc.is_dirty();
        let separator = || div().w(px(1.)).h(px(16.)).mx_1().bg(rgb(0x444444));
        let file = div()
            .flex()
            .gap_1()
            .child(
                ui::tool_button("wave-save", if dirty { tr("● Save") } else { tr("Save") }, dirty, cx.listener(|this, _, _, cx| {
                    this.save(cx);
                }))
                .tooltip(ui::tooltip(tr("Save the edits in the asset: the original file does not change (Ctrl+S)"))),
            )
            .child(faded(
                ui::tool_button("wave-revert", tr("Revert"), false, cx.listener(|this, _, _, cx| this.revert(cx)))
                    .tooltip(ui::tooltip(tr("Go back to the saved edits"))),
                dirty,
            ))
            .child(faded(
                ui::tool_button("wave-undo", tr("↶ Undo"), false, cx.listener(|this, _, _, cx| {
                    this.undo(cx);
                }))
                .tooltip(ui::tooltip(tr("Undo (Ctrl+Z)"))),
                self.doc.can_undo(),
            ))
            .child(faded(
                ui::tool_button("wave-redo", tr("↷ Redo"), false, cx.listener(|this, _, _, cx| {
                    this.redo(cx);
                }))
                .tooltip(ui::tooltip(tr("Redo (Ctrl+Y)"))),
                self.doc.can_redo(),
            ));
        let (play_icon, play_label) = if playing { ("stop", tr("Stop")) } else { ("play", tr("Play")) };
        let play = div()
            .flex()
            .gap_1()
            .child(
                ui::icon_button("wave-play", play_icon, Some(play_label), playing, cx.listener(|this, _, _, cx| this.toggle_play(cx)))
                    .tooltip(ui::tooltip(tr("Play the edited sound from the cursor (Space)"))),
            )
            .child(
                ui::icon_button("wave-loop", "loop", None, self.looping, cx.listener(|this, _, _, cx| this.set_looping(!this.looping, cx)))
                    .tooltip(ui::tooltip(tr("Repeat the selection, the chosen loop or the whole sound"))),
            );
        let edits = div()
            .flex()
            .gap_1()
            .child(faded(
                ui::icon_button("wave-trim", "wave-trim", Some(tr("Trim")), false, cx.listener(|this, _, _, cx| this.trim_to_selection(cx)))
                    .tooltip(ui::tooltip(tr("Keep only the selection (T). You can also drag the orange handles."))),
                self.selection.is_some(),
            ))
            .child(
                ui::icon_button("wave-add-marker", "wave-marker", Some(tr("Marker")), false, cx.listener(|this, _, _, cx| this.marker_here(cx)))
                    .tooltip(ui::tooltip(tr("Add a marker at the cursor (M)"))),
            )
            .child(
                ui::icon_button("wave-add-loop", "wave-loop-region", Some(tr("Loop Region")), false, cx.listener(|this, _, _, cx| {
                    this.add_loop(None, None, cx);
                }))
                .tooltip(ui::tooltip(tr("Make a loop region from the selection (L)"))),
            );
        let units = if self.units == Units::Seconds { tr("Seconds") } else { tr("Frames") };
        let options = div()
            .flex()
            .gap_1()
            .child(
                ui::icon_button("wave-snap", "wave-zero", None, self.snap, cx.listener(|this, _, _, cx| {
                    this.snap = !this.snap;
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Snap cuts and markers to the zero crossings, so they do not click"))),
            )
            .child(
                ui::tool_button("wave-units", units, false, cx.listener(|this, _, _, cx| {
                    this.units = if this.units == Units::Seconds { Units::Frames } else { Units::Seconds };
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Show the time in seconds or in frames"))),
            );
        let zoom = div()
            .flex()
            .gap_1()
            .child(ui::tool_button("wave-zoom-out", "−", false, cx.listener(|this, _, _, cx| this.zoom(1.6, 0.5, cx))).tooltip(ui::tooltip(tr("Zoom out (mouse wheel)"))))
            .child(
                ui::tool_button("wave-zoom-fit", tr("Fit"), false, cx.listener(|this, _, _, cx| this.zoom_to_fit(cx)))
                    .tooltip(ui::tooltip(tr("Fit the selection or the whole sound (F)"))),
            )
            .child(ui::tool_button("wave-zoom-in", "+", false, cx.listener(|this, _, _, cx| this.zoom(1.0 / 1.6, 0.5, cx))).tooltip(ui::tooltip(tr("Zoom in (mouse wheel)"))));
        div()
            .flex()
            .flex_wrap()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(file)
            .child(separator())
            .child(play)
            .child(separator())
            .child(edits)
            .child(separator())
            .child(options)
            .child(div().flex_1())
            .child(zoom)
            .into_any_element()
    }

    fn picture(&self, playing: bool) -> Option<Picture> {
        // During a drag the last gain is close enough.
        let gain = self.analysis.as_ref().filter(|_| self.doc.edit().normalize.is_some()).map(|(_, analysis)| analysis.gain).unwrap_or_default();
        Some(Picture {
            clip: self.doc.clip.clone()?,
            edit: self.doc.edit().clone(),
            gain,
            span: self.span?,
            units: self.units,
            selection: self.selection,
            playhead: self.playhead_now(),
            playing,
            marker: self.marker,
            region: self.region,
            hover: self.hover.filter(|_| self.drag.is_none()),
        })
    }

    /// Texts over the waveform: the ruler, the names of markers and loops.
    fn labels(&self, picture: &Picture) -> Div {
        let mut labels = div().absolute().top_0().left_0().size_full().overflow_hidden();
        let Some(width) = self.canvas.get().map(|bounds| f32::from(bounds.size.width)) else { return labels };
        let span = picture.span;
        let x_of = |seconds: f64| (span.share(seconds) * f64::from(width)) as f32;
        let label = |left: f32, top: f32, color: u32, text: String| {
            div().absolute().left(px(left)).top(px(top)).text_size(px(10.)).whitespace_nowrap().text_color(rgb(color)).child(text)
        };
        // The names of the markers take the place of the times under them.
        let names: Vec<(f32, f32)> = picture.edit.markers.iter().map(|marker| (x_of(marker.at), x_of(marker.at) + 16. + 6. * marker.name.chars().count() as f32)).collect();
        for time in view::marks(span, view::ruler_step(span, width, 90., self.units, self.rate())) {
            let text = self.units.format(time, self.rate());
            let (from, to) = (x_of(time), x_of(time) + 5. + 6. * text.len() as f32);
            if names.iter().all(|name| name.1 < from || name.0 > to) {
                labels = labels.child(label(from + 3., 2., ui::TEXT_DIM, text));
            }
        }
        for region in &picture.edit.loops {
            let (from, to) = (x_of(region.start).max(0.), x_of(region.end).min(width));
            if to - from > 24. {
                labels = labels.child(label(from + 5., view::RULER + 2., 0xffffff, region.name.clone()).w(px(to - from - 8.)).overflow_hidden());
            }
        }
        for marker in &picture.edit.markers {
            let x = x_of(marker.at);
            if (0.0..=width).contains(&x) {
                labels = labels.child(label(x + 11., 2., 0xffffff, marker.name.clone()).bg(rgb(0x232427)).px(px(2.)));
            }
        }
        labels
    }

    fn cursor(&self) -> CursorStyle {
        match self.drag {
            Some(Drag::Pan { .. } | Drag::Handle { handle: Handle::Loop(_) | Handle::Marker(_), .. }) => CursorStyle::ClosedHand,
            Some(Drag::Handle { .. }) => CursorStyle::ResizeLeftRight,
            _ => CursorStyle::IBeam,
        }
    }

    fn time_field(&mut self, field: Field, key: &str, seconds: f64, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let rate = f64::from(self.rate());
        let step = self.doc.duration() / 1000.0;
        let (value, options) = match self.units {
            Units::Seconds => (seconds, NumberOptions { step: Some(step.clamp(0.0005, 0.05)), unit: Some("s"), ..Default::default() }),
            Units::Frames => ((seconds * rate).round(), NumberOptions { step: Some((step * rate).max(1.0)), integer: true, unit: Some("fr"), ..Default::default() }),
        };
        // One box per unit: the text of the other would be read wrong.
        let key = format!("{key}|{:?}", self.units);
        fields::number_field(self, &key, value, None, NumberOptions { min: Some(0.0), ..options }, field, window, cx)
    }

    fn curves(&mut self, out: bool, cx: &mut Context<Self>) -> AnyElement {
        let fade = if out { self.doc.edit().fade_out } else { self.doc.edit().fade_in };
        let buttons = FadeCurve::ALL.map(|curve| {
            curve_button(curve, out, fade.curve == curve).on_click(cx.listener(move |this, _, _, cx| {
                this.change(|edit| if out { edit.fade_out.curve = curve } else { edit.fade_in.curve = curve }, cx);
            }))
        });
        div().flex().gap_1().children(buttons).into_any_element()
    }

    fn normalize_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let normalize = self.doc.edit().normalize;
        let toggle = ui::checkbox("wave-normalize", normalize.is_some()).on_click(cx.listener(|this, _, _, cx| {
            this.change(|edit| edit.normalize = if edit.normalize.is_some() { None } else { Some(Normalize::default()) }, cx);
        }));
        let mut rows = vec![row(tr("Normalize"), tr("Bring the sound to a target level"), toggle)];
        let Some(normalize) = normalize else { return rows };

        let modes = LoudnessMode::ALL.map(|mode| {
            let tip = match mode {
                LoudnessMode::Peak => tr("The highest sample reaches the target"),
                LoudnessMode::Rms => tr("The average power reaches the target"),
                LoudnessMode::Lufs => tr("The perceived loudness reaches the target: sounds with the same target sound equally loud"),
            };
            ui::tool_button(mode.key(), mode.label(), mode == normalize.mode, cx.listener(move |this, _, _, cx| {
                this.change(
                    |edit| {
                        if let Some(normalize) = edit.normalize.as_mut().filter(|normalize| normalize.mode != mode) {
                            (normalize.mode, normalize.target) = (mode, mode.default_target());
                        }
                    },
                    cx,
                );
            }))
            .tooltip(ui::tooltip(tip))
        });
        rows.push(row(tr("Measure"), tr("What reaches the target level"), div().flex().gap_1().children(modes)));

        let options = NumberOptions { unit: Some(normalize.mode.unit()), ..NumberOptions::range(-60.0, 0.0) }.slider(-40.0, 0.0, 1.0);
        let target = fields::number_field(self, "wave-target", f64::from(normalize.target), None, options, Field::Target, window, cx);
        rows.push(row(tr("Target Level"), tr("The level to reach"), target));
        let options = NumberOptions { unit: Some("dB"), ..NumberOptions::range(0.0, 60.0) };
        let limit = fields::number_field(self, "wave-max-gain", f64::from(normalize.max_gain), None, options, Field::MaxGain, window, cx);
        rows.push(row(tr("Maximum Gain"), tr("A quiet sound is never raised by more than this"), limit));

        if let Some((_, analysis)) = &self.analysis {
            let note = analysis.gain.limited.map(|limit| match limit {
                GainLimit::MaxGain => tr("stopped at the maximum gain"),
                GainLimit::Clipping => tr("stopped before clipping"),
            });
            let color = if note.is_some() { ui::WARN } else { ui::TEXT };
            let text = match note {
                Some(note) => format!("{:+.1} dB · {note}", analysis.gain.db),
                None => format!("{:+.1} dB", analysis.gain.db),
            };
            rows.push(row(tr("Applied Gain"), tr("How much the normalisation changes the sound"), div().text_xs().text_color(rgb(color)).child(text)));
        }
        rows
    }

    fn cue_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let edit = self.doc.edit().clone();
        let delete = |id: String, tip: SharedString| {
            div()
                .id(SharedString::from(id))
                .flex_none()
                .w(px(16.))
                .cursor_pointer()
                .opacity(0.6)
                .hover(|style| style.opacity(1.))
                .tooltip(ui::tooltip(tip))
                .child(icons::icon("trash", 0xc8c8c8, 12.))
        };
        let line = |chosen: bool| div().flex().items_center().gap_1().px_3().py(px(2.)).when(chosen, |row| row.bg(rgb(0x1d3d5e)));
        let mut rows = Vec::new();
        for (index, marker) in edit.markers.iter().enumerate() {
            let name = fields::text_field(self, &format!("wave-marker-name-{index}"), &marker.name, "", Field::MarkerName(index), window, cx);
            let at = self.time_field(Field::MarkerAt(index), &format!("wave-marker-{index}"), marker.at, window, cx);
            let remove = delete(format!("wave-marker-delete-{index}"), tr("Delete the marker")).on_click(cx.listener(move |this, _, _, cx| {
                this.change(|edit| drop(edit.markers.remove(index)), cx);
            }));
            rows.push(
                line(self.marker == Some(index))
                    .child(icons::icon("wave-marker", view::MARKER, 12.))
                    .child(div().flex_1().min_w(px(0.)).child(name))
                    .child(div().w(px(104.)).flex_none().flex().child(at))
                    .child(remove)
                    .into_any_element(),
            );
        }
        for (index, region) in edit.loops.iter().enumerate() {
            let plays = edit.play_loop.as_ref() == Some(&region.name);
            let name = fields::text_field(self, &format!("wave-loop-name-{index}"), &region.name, "", Field::LoopName(index), window, cx);
            let start = self.time_field(Field::LoopStart(index), &format!("wave-loop-start-{index}"), region.start, window, cx);
            let end = self.time_field(Field::LoopEnd(index), &format!("wave-loop-end-{index}"), region.end, window, cx);
            let region_name = region.name.clone();
            let choose = div()
                .id(SharedString::from(format!("wave-loop-plays-{index}")))
                .flex_none()
                .cursor_pointer()
                .tooltip(ui::tooltip(tr("The loop that a looping sound repeats in the game")))
                .child(icons::icon("loop", if plays { view::LOOP } else { 0x6a6a6a }, 13.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let chosen = (!plays).then(|| region_name.clone());
                    this.change(|edit| edit.play_loop = chosen, cx);
                }));
            let remove = delete(format!("wave-loop-delete-{index}"), tr("Delete the loop region")).on_click(cx.listener(move |this, _, _, cx| {
                this.change(|edit| drop(edit.loops.remove(index)), cx);
            }));
            rows.push(
                line(self.region == Some(index))
                    .child(choose)
                    .child(div().flex_1().min_w(px(0.)).child(name))
                    .child(div().w(px(78.)).flex_none().flex().child(start))
                    .child(div().w(px(78.)).flex_none().flex().child(end))
                    .child(remove)
                    .into_any_element(),
            );
        }
        if rows.is_empty() {
            rows.push(dim(tr("Double-click the ruler to add a marker. Select a part and press L to make a loop region.")).into_any_element());
        }
        rows
    }

    /// The measures, before and after the edits.
    fn analysis_rows(&self) -> Vec<AnyElement> {
        let Some((_, analysis)) = &self.analysis else { return vec![dim(tr("Measuring…")).into_any_element()] };
        let line = |label: SharedString, tip: SharedString, unit: &'static str, text: &dyn Fn(&Measures) -> String, bad: bool| {
            div()
                .id(SharedString::from(format!("wave-measure-{label}")))
                .tooltip(ui::tooltip(tip))
                .flex()
                .items_center()
                .px_3()
                .py(px(2.))
                .text_xs()
                .child(div().flex_1().text_color(rgb(ui::LABEL)).child(label))
                .child(div().w(px(MEASURE)).text_color(rgb(ui::TEXT_DIM)).child(text(&analysis.source)))
                .child(div().w(px(MEASURE)).text_color(rgb(if bad { ui::WARN } else { ui::TEXT })).child(text(&analysis.result)))
                .child(div().w(px(UNIT)).text_color(rgb(ui::TEXT_DIM)).child(unit))
                .into_any_element()
        };
        let decibels = |value: f32| if value <= -120.0 { "−∞".to_owned() } else { format!("{value:.1}") };
        let loudness = |value: Option<f32>| value.map_or("−∞".to_owned(), |value| format!("{value:.1}"));
        let after = &analysis.result;
        let head = div()
            .flex()
            .px_3()
            .pt_1()
            .text_size(px(10.))
            .text_color(rgb(ui::TEXT_DIM))
            .child(div().flex_1())
            .child(div().w(px(MEASURE)).child(tr("Original")))
            .child(div().w(px(MEASURE)).child(tr("Edited")))
            .child(div().w(px(UNIT)));
        vec![
            head.into_any_element(),
            line(tr("Loudness"), tr("The perceived loudness of the part that plays (ITU-R BS.1770)"), "LUFS", &|m| loudness(m.lufs), false),
            line(tr("Loudest Moment"), tr("The loudest 400 milliseconds"), "LUFS", &|m| loudness(m.momentary_max), false),
            line(tr("Sample Peak"), tr("The highest sample: 0 dB is full scale"), "dB", &|m| decibels(m.peak_db), after.peak_db > -0.05),
            line(tr("RMS"), tr("The average power"), "dB", &|m| decibels(m.rms_db), false),
            line(tr("Clipped Samples"), tr("Samples at full scale: many of them sound distorted"), "", &|m| m.clipped.to_string(), after.clipped > 0),
            line(
                tr("DC Offset"),
                tr("How far the middle of the wave is from zero: far from zero the cuts click"),
                "%",
                &|m| format!("{:.2}", m.dc_offset * 100.),
                after.dc_offset.abs() > 0.02,
            ),
            line(tr("Zero Crossings"), tr("How many times a second the wave crosses zero"), "/s", &|m| format!("{:.0}", m.zero_crossings_per_second), false),
        ]
    }

    fn export_rows(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let options = self.export;
        let mono = self.doc.clip.as_ref().is_some_and(|clip| clip.sound.mono);
        let now = options.channels.unwrap_or(if mono { 1 } else { 2 });
        let channels = [(1u16, "wave-mono", tr("Mono")), (2, "wave-stereo", tr("Stereo"))].map(|(count, id, label)| {
            ui::tool_button(id, label, now == count, cx.listener(move |this, _, _, cx| {
                this.export.channels = Some(count);
                cx.notify();
            }))
        });
        let formats = [(SampleFormat::Pcm16, "wave-16", tr("16 bit")), (SampleFormat::Pcm24, "wave-24", tr("24 bit")), (SampleFormat::Float32, "wave-32", tr("32 bit float"))]
            .map(|(format, id, label)| {
                ui::tool_button(id, label, options.format == format, cx.listener(move |this, _, _, cx| {
                    this.export.format = format;
                    cx.notify();
                }))
            });
        let metadata = ui::checkbox("wave-metadata", options.metadata).on_click(cx.listener(|this, _, _, cx| {
            this.export.metadata = !this.export.metadata;
            cx.notify();
        }));
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .px_3()
            .py_1()
            .child(
                ui::icon_button("wave-export", "export", Some(tr("Export WAV…")), false, cx.listener(|this, _, _, cx| this.ask_export(cx)))
                    .tooltip(ui::tooltip(tr("Write the edited sound in a new .wav file"))),
            )
            .child(
                ui::icon_button("wave-reimport", "restart", Some(tr("Reimport")), false, cx.listener(|this, _, _, cx| this.reimport(cx)))
                    .tooltip(ui::tooltip(tr("Read the file again; the edits stay"))),
            )
            .child(
                ui::icon_button("wave-reimport-from", "import", Some(tr("Reimport From…")), false, cx.listener(|this, _, _, cx| this.ask_replace(cx)))
                    .tooltip(ui::tooltip(tr("Replace the file with another one; the edits stay"))),
            );
        vec![
            row(tr("Channels"), tr("Mono mixes left and right: use it for sounds placed in the world"), div().flex().gap_1().children(channels)),
            row(tr("Format"), tr("The precision of the samples"), div().flex().gap_1().children(formats)),
            row(tr("Metadata"), tr("Write markers, loop regions and title in the file, for the game and for other audio programs"), metadata),
            buttons.into_any_element(),
        ]
    }

    fn info_rows(&self, cx: &App) -> Vec<AnyElement> {
        let Some(clip) = &self.doc.clip else { return Vec::new() };
        let sound = &clip.sound;
        let channels = if sound.mono { tr("mono") } else { tr("stereo") };
        let frames = trf("{count} frames", &[("count", &sound.frames.len())]);
        let state = ProjectState::global(cx).read(cx);
        let used_by = state.current.as_ref().and_then(|open| Some(open.used_by(open.record(&self.doc.path)?))).unwrap_or_default();
        let file = self.doc.file.clone();
        let mut rows = vec![
            dim(format!("Content/{}", self.doc.path)).into_any_element(),
            dim(format!("{} Hz · {channels} · {frames} · {:.1} MiB", sound.sample_rate, clip.bytes as f64 / 1048576.0)).into_any_element(),
        ];
        if !used_by.is_empty() {
            rows.push(dim(trf("Used by {list}", &[("list", &used_by.join(", "))])).into_any_element());
        }
        let reveal = ui::tool_button("wave-reveal", tr("Show in Explorer"), false, move |_, _, cx| cx.reveal_path(&file));
        rows.push(div().px_3().pt_1().flex().child(reveal).into_any_element());
        rows
    }

    fn side(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let edit = self.doc.edit().clone();
        let (start, end) = edit.range(self.doc.duration());
        let trim_start = self.time_field(Field::TrimStart, "wave-trim-start", start, window, cx);
        let trim_end = self.time_field(Field::TrimEnd, "wave-trim-end", end, window, cx);
        let fade_in = self.time_field(Field::FadeIn, "wave-fade-in", edit.fade_in.seconds, window, cx);
        let fade_out = self.time_field(Field::FadeOut, "wave-fade-out", edit.fade_out.seconds, window, cx);
        let (curve_in, curve_out) = (self.curves(false, cx), self.curves(true, cx));
        let length = format!("{} / {}", self.units.format(end - start, self.rate()), self.units.format(self.doc.duration(), self.rate()));
        let normalize = self.normalize_rows(window, cx);
        let cues = self.cue_rows(window, cx);
        let export = self.export_rows(cx);
        // One column inside the scrolling one: rows keep their height.
        let column = div()
            .flex()
            .flex_col()
            .flex_none()
            .pb_3()
            .child(ui::section_title(tr("Trim")))
            .child(row(tr("Start"), tr("Where the sound starts; the file keeps what comes before"), trim_start))
            .child(row(tr("End"), tr("Where the sound ends"), trim_end))
            .child(row(tr("Length"), tr("The part that plays and the whole file"), div().text_xs().child(length)))
            .child(ui::section_title(tr("Fades")))
            .child(row(tr("Fade In"), tr("How long the sound takes to rise from silence"), fade_in))
            .child(row(tr("Curve In"), tr("The shape of the fade in"), curve_in))
            .child(row(tr("Fade Out"), tr("How long the sound takes to go back to silence"), fade_out))
            .child(row(tr("Curve Out"), tr("The shape of the fade out"), curve_out))
            .child(ui::section_title(tr("Level")))
            .children(normalize)
            .child(ui::section_title(tr("Markers and Loop Regions")))
            .children(cues)
            .child(ui::section_title(tr("Analysis")))
            .children(self.analysis_rows())
            .child(ui::section_title(tr("Export and Reimport")))
            .children(export)
            .child(ui::section_title(tr("File")))
            .children(self.info_rows(cx));
        div()
            .id("wave-side")
            .w(px(SIDE_WIDTH))
            .h_full()
            .flex_none()
            .overflow_y_scrollbar()
            .border_l_1()
            .border_color(rgb(ui::BORDER))
            .child(column)
            .into_any_element()
    }

    /// The line under the waveform: where the cursor is, what is selected.
    fn status(&self) -> AnyElement {
        let (rate, unit) = (self.rate(), if self.units == Units::Seconds { "s" } else { "fr" });
        let time = |seconds: f64| format!("{} {unit}", self.units.format(seconds, rate));
        let mut row = div().flex().flex_none().items_center().gap_4().px_2().py(px(2.)).bg(rgb(0x2a2a2a)).text_xs().text_color(rgb(ui::TEXT_DIM));
        row = row.child(trf("Cursor {time}", &[("time", &time(self.playhead_now()))]));
        if let Some((from, to)) = self.selection {
            row = row.child(trf("Selection {from} – {to} ({length})", &[("from", &time(from)), ("to", &time(to)), ("length", &time(to - from))]));
        }
        if let (Some(hover), Some(clip)) = (self.hover, &self.doc.clip) {
            let level = clip.sound.frames.get(clip.sound.frame_at(hover)).map_or(0.0, |frame| frame[0].abs().max(frame[1].abs()));
            row = row.child(div().flex_1()).child(format!("{} · {:.1} dB", time(hover), oxide_wave::to_db(level).max(-120.0)));
        }
        row.into_any_element()
    }

    fn waveform(&mut self, picture: Rc<Picture>, cx: &mut Context<Self>) -> AnyElement {
        let labels = self.labels(&picture);
        let bounds_cell = self.canvas.clone();
        let drawing = canvas(move |bounds, _, _| bounds_cell.set(Some(bounds)), move |bounds, _, window, _| view::paint(bounds, &picture, window));
        div()
            .id("wave-canvas")
            .relative()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .cursor(self.cursor())
            .child(drawing.size_full())
            .child(labels)
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, window, cx| this.mouse_down(event, window, cx)))
            .on_mouse_down(MouseButton::Middle, cx.listener(|this, event: &MouseDownEvent, window, cx| this.mouse_down(event, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, event: &MouseDownEvent, window, cx| this.mouse_down(event, window, cx)))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| this.wheel(event, window, cx)))
            .into_any_element()
    }

    fn overview_strip(&mut self, picture: Rc<Picture>, cx: &mut Context<Self>) -> AnyElement {
        let bounds_cell = self.overview.clone();
        let drawing = canvas(move |bounds, _, _| bounds_cell.set(Some(bounds)), move |bounds, _, window, _| view::paint_overview(bounds, &picture, window));
        div()
            .id("wave-overview")
            .h(px(OVERVIEW))
            .flex_none()
            .border_t_1()
            .border_color(rgb(ui::BORDER))
            .cursor_pointer()
            .child(drawing.size_full())
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, window, cx| this.overview_down(event, window, cx)))
            .into_any_element()
    }
}

impl Render for WaveformEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // In another window (a detached document) the text boxes start again.
        let window_id = window.window_handle().window_id();
        if self.window != Some(window_id) {
            self.window = Some(window_id);
            self.fields = Fields::default();
        }
        let playing = self.is_playing();
        if playing {
            // Remembered: when the sound ends the cursor stays where it got.
            self.playhead = self.playhead_now();
            window.request_animation_frame();
        }
        let base = div().track_focus(&self.focus).key_context("WaveformEditor").size_full().flex().flex_col().bg(rgb(ui::PANEL_BG)).text_color(rgb(ui::TEXT));
        if self.span.is_none() {
            self.span = self.doc.clip.as_ref().map(|clip| Span::whole(clip.sound.duration()));
        }
        let Some(picture) = self.picture(playing).map(Rc::new) else {
            let text = match &self.error {
                Some(error) => div().text_color(rgb(ui::ERROR)).child(error.clone()),
                None => div().text_color(rgb(ui::TEXT_DIM)).child(tr("Reading the sound…")),
            };
            return base.child(text.p_3().text_sm());
        };
        // The first frame has no bounds yet, and the labels need them.
        if self.canvas.get().is_none() {
            let editor = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| drop(editor.update(cx, |_, cx| cx.notify())));
        }
        let toolbar = self.toolbar(playing, cx);
        let side = self.side(window, cx);
        let waveform = self.waveform(picture.clone(), cx);
        let overview = self.overview_strip(picture, cx);
        let left = div().flex_1().min_w(px(0.)).flex().flex_col().child(waveform).child(overview).child(self.status());
        base.on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| {
                this.undo(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| {
                this.redo(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| {
                this.save(cx);
            }))
            // The keys that the commands of the level have too: here they are
            // about the sound, and never touch the level behind it.
            .on_action(cx.listener(|this, _: &actions::FrameSelected, _, cx| this.zoom_to_fit(cx)))
            .on_action(cx.listener(|this, _: &actions::GraphFrame, _, cx| this.zoom_to_fit(cx)))
            .on_action(cx.listener(|this, _: &actions::Delete, _, cx| {
                this.remove_chosen(cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &actions::SelectNone, _, cx| this.select_none(cx)))
            .on_action(|_: &actions::Copy, _, _| {})
            .on_action(|_: &actions::Paste, _, _| {})
            .on_action(|_: &actions::Duplicate, _, _| {})
            .child(toolbar)
            .child(div().flex().flex_1().min_h(px(0.)).child(left).child(side))
            .child(Self::mouse_listeners(cx))
            .child(fields::scrub_listeners(cx))
    }
}
