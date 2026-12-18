//! The faceplate's wiring: `ui/main.slint` on one side, the parameters and
//! the meters on the other.
//!
//! - Every control in the faceplate names the parameter it moves by its ID
//!   (`param: 201`). It reads the parameter's position (0 to 1) and its text
//!   from the faceplate's `norm` and `text` lists, at the parameter's slot
//!   (`Plate.slot` in `ui/plate.slint`, asked once when the faceplate is
//!   built), and moves it through the `begin-edit`, `set-edit` and
//!   `end-edit` callbacks, which go to the host as one gesture. A
//!   double-click puts it back to its default.
//! - Once a frame the faceplate is brought up to date with every parameter,
//!   so automation, a preset or a loaded project moves the controls too, and
//!   the meters are read.
//!
//! The faceplate has one fixed size, [`SIZE`].

use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use aura::EditorBridge;
use aura::prelude::*;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::VocadeParams;
use crate::meters::Meters;
use crate::vocoder::MAX_BANDS;

slint::include_modules!();

/// The faceplate's size in logical pixels: wide enough for every section
/// side by side at a legible size, and one fixed window.
pub(crate) const SIZE: (u32, u32) = (1000, 620);

/// How many slots the faceplate's `norm` and `text` lists have: 16 for each
/// of the four sections (vocoder, carrier, character, output).
pub(crate) const SLOTS: usize = 64;

/// Parameter `id`'s position, from 0 to 1.
#[allow(clippy::cast_possible_truncation)]
fn position(params: &VocadeParams, id: u32) -> f32 {
    params.get_normalized(id).unwrap_or(0.0) as f32
}

/// Parameter `id`'s value as text, as the host shows it.
fn value_text(params: &VocadeParams, id: u32) -> SharedString {
    params.get_plain(id).and_then(|plain| params.format_value(id, plain)).unwrap_or_default().into()
}

/// Parameter `id` as the faceplate shows it: its position and its text.
pub(crate) fn shown(params: &VocadeParams, id: u32) -> (f32, SharedString) {
    (position(params, id), value_text(params, id))
}

/// The band meter's range, in dB: a band's level at the bottom of the meter
/// and at its top. A band's level is the voice's average level in it.
const BAND_FLOOR_DB: f32 = -60.0;
const BAND_TOP_DB: f32 = -6.0;

/// The output meter's range, in dB of full scale. `ui/main.slint` marks
/// 0 dB at the same place.
const OUTPUT_FLOOR_DB: f32 = -60.0;
const OUTPUT_TOP_DB: f32 = 6.0;

/// How far a meter falls per frame, as a share of its height: about 30 dB
/// a second on the output meter at 60 frames a second.
const FALL: f32 = 0.5 / 66.0;

/// How many frames with no new band levels before the band meter counts as
/// stopped and starts to fall: about 250 ms at 60 frames a second, longer
/// than the gap between two 8192-sample blocks at 44.1 kHz.
const BAND_STALE_FRAMES: u32 = 15;

/// `level` (linear) as a height from 0 to 1 on a meter from `floor_db` to
/// `top_db`.
fn meter_height(level: f32, floor_db: f32, top_db: f32) -> f32 {
    if !level.is_finite() || level <= 0.0 {
        return 0.0;
    }
    ((20.0 * level.log10() - floor_db) / (top_db - floor_db)).clamp(0.0, 1.0)
}

/// The host side of the faceplate's edits: through the host when it gave
/// one, so the edit is recorded as a gesture, or straight to the parameters.
#[derive(Clone)]
struct Host {
    params: Arc<VocadeParams>,
    context: PluginContext,
}

impl Host {
    fn begin(&self, id: u32) {
        if let Some(bridge) = &self.context.bridge {
            bridge.begin_edit(id);
        }
    }

    fn set(&self, id: u32, norm: f64) {
        let norm = if norm.is_finite() { norm.clamp(0.0, 1.0) } else { return };
        match &self.context.bridge {
            Some(bridge) => bridge.set_param(id, norm),
            None => self.params.set_normalized(id, norm),
        }
    }

    fn end(&self, id: u32) {
        if let Some(bridge) = &self.context.bridge {
            bridge.end_edit(id);
        }
    }
}

/// A parameter the faceplate shows: its ID, slot and default position.
#[derive(Clone, Copy)]
struct Shown {
    id: u32,
    slot: usize,
    default: f64,
}

/// Every parameter, as the faceplate shows it, at the slot `slot_of` gives
/// it. A parameter whose slot is outside the lists, or already taken, is
/// left off the faceplate and logged.
fn shown_params(params: &VocadeParams, slot_of: impl Fn(u32) -> i32) -> Vec<Shown> {
    let mut taken = [false; SLOTS];
    let mut table = Vec::new();
    for info in params.param_infos() {
        match usize::try_from(slot_of(info.id)).ok().filter(|&s| s < SLOTS && !taken[s]) {
            Some(slot) => {
                taken[slot] = true;
                table.push(Shown { id: info.id, slot, default: info.range.normalize(info.default_plain) });
            }
            None => eprintln!("vocade: the faceplate has no slot of its own for {} ({})", info.name, info.id),
        }
    }
    table
}

/// What the faceplate keeps from frame to frame: the parameters it shows,
/// found when it is first built, the band meter's last publish it showed,
/// and how many frames have passed since.
#[derive(Default)]
struct Frames {
    table: OnceLock<Arc<Vec<Shown>>>,
    seen: AtomicU32,
    quiet: AtomicU32,
}

impl Frames {
    /// Called once a frame: how many frames have passed since the band
    /// levels were last published, 0 when they were published since the
    /// last call.
    fn quiet_frames(&self, meters: &Meters) -> u32 {
        let now = meters.publishes();
        let quiet = if self.seen.swap(now, Ordering::Relaxed) == now {
            self.quiet.load(Ordering::Relaxed).saturating_add(1)
        } else {
            0
        };
        self.quiet.store(quiet, Ordering::Relaxed);
        quiet
    }
}

/// The faceplate, as the host's editor.
pub(crate) fn faceplate(params: Arc<VocadeParams>) -> Box<dyn Editor> {
    // Counts drawn frames for the Linux first-frame guard (`first_frame.rs`).
    let drawn = Arc::new(AtomicU64::new(0));
    let frame_counter = Arc::clone(&drawn);
    let frames = Arc::new(Frames::default());
    let (build_params, build_frames) = (Arc::clone(&params), Arc::clone(&frames));
    crate::first_frame::guard(
        aura_editor::AuraSlintEditor::new(
            SIZE,
            move |context| build(Host { params: Arc::clone(&build_params), context }, &build_frames),
            move |ui, _context| {
                frame_counter.fetch_add(1, Ordering::Relaxed);
                sync(ui, &params, &frames);
            },
        )
        .into_editor(),
        drawn,
    )
}

/// Makes the faceplate, showing every parameter as it is now, and wires its
/// edits to the host.
fn build(host: Host, frames: &Frames) -> AppWindow {
    let ui = AppWindow::new().expect("the faceplate");
    let table = Arc::clone(frames.table.get_or_init(|| {
        let plate = ui.global::<Plate>();
        Arc::new(shown_params(&host.params, |id| i32::try_from(id).map_or(-1, |id| plate.invoke_slot(id))))
    }));
    frames.seen.store(host.params.meters.publishes(), Ordering::Relaxed);
    frames.quiet.store(0, Ordering::Relaxed);

    let mut norm = vec![0.0; SLOTS];
    let mut text = vec![SharedString::new(); SLOTS];
    for p in table.iter() {
        (norm[p.slot], text[p.slot]) = shown(&host.params, p.id);
    }
    ui.set_norm(ModelRc::from(Rc::new(VecModel::from(norm))));
    ui.set_text(ModelRc::from(Rc::new(VecModel::from(text))));
    ui.set_band_levels(ModelRc::from(Rc::new(VecModel::from(vec![0.0f32; MAX_BANDS]))));
    ui.set_band_count(i32::try_from(host.params.bands.value().bands()).unwrap_or(0));

    // A control names its parameter by ID; one the faceplate does not show
    // is ignored.
    let known = move |id: i32| u32::try_from(id).ok().and_then(|id| table.iter().find(|p| p.id == id).copied());

    let h = host.clone();
    let k = known.clone();
    ui.on_begin_edit(move |id| {
        if let Some(p) = k(id) {
            h.begin(p.id);
        }
    });
    let h = host.clone();
    let k = known.clone();
    let weak = ui.as_weak();
    ui.on_set_edit(move |id, norm| {
        let Some(p) = k(id) else { return };
        h.set(p.id, f64::from(norm));
        // Show the new value at once, not a frame later.
        if let Some(ui) = weak.upgrade() {
            show(&ui, &h.params, p);
        }
    });
    let h = host.clone();
    let k = known.clone();
    ui.on_end_edit(move |id| {
        if let Some(p) = k(id) {
            h.end(p.id);
        }
    });
    let h = host;
    let weak = ui.as_weak();
    ui.on_reset_param(move |id| {
        let Some(p) = known(id) else { return };
        h.begin(p.id);
        h.set(p.id, p.default);
        h.end(p.id);
        if let Some(ui) = weak.upgrade() {
            show(&ui, &h.params, p);
        }
    });

    ui
}

/// Shows parameter `p`'s value now, if it moved. Its text is only made
/// again when its position moved, so a frame with nothing moving formats
/// nothing.
#[allow(clippy::float_cmp)]
fn show(ui: &AppWindow, params: &VocadeParams, p: Shown) {
    let norm_list = ui.get_norm();
    let norm = position(params, p.id);
    if norm_list.row_data(p.slot) == Some(norm) {
        return;
    }
    norm_list.set_row_data(p.slot, norm);
    ui.get_text().set_row_data(p.slot, value_text(params, p.id));
}

/// Once a frame: every parameter as it is now (moved by automation, a
/// preset or a loaded project as much as by the faceplate), and the meters.
fn sync(ui: &AppWindow, params: &VocadeParams, frames: &Frames) {
    for &p in frames.table.get().map_or(&[][..], |table| table.as_slice()) {
        show(ui, params, p);
    }
    sync_meters(ui, &params.meters, frames.quiet_frames(&params.meters));
}

/// Band `band`'s column a frame on from `now`, `quiet` frames after the
/// band levels were last published: the published level when they came
/// since the last frame, held through a short gap between blocks, and
/// falling towards silence once nothing has published for
/// [`BAND_STALE_FRAMES`] (the plugin bypassed, suspended or stopped).
fn band_height(now: f32, band: usize, meters: &Meters, quiet: u32) -> f32 {
    if band >= meters.band_count() {
        0.0
    } else if quiet == 0 {
        meter_height(meters.band_level(band), BAND_FLOOR_DB, BAND_TOP_DB)
    } else if quiet < BAND_STALE_FRAMES {
        now
    } else {
        (now - FALL).max(0.0)
    }
}

/// Brings the band meter and the output meter up to date.
#[allow(clippy::float_cmp)]
fn sync_meters(ui: &AppWindow, meters: &Meters, quiet: u32) {
    let count = meters.band_count();
    if count > 0 {
        ui.set_band_count(i32::try_from(count).unwrap_or(0));
    }
    let levels = ui.get_band_levels();
    for band in 0..MAX_BANDS {
        let height = band_height(levels.row_data(band).unwrap_or(0.0), band, meters, quiet);
        if levels.row_data(band) != Some(height) {
            levels.set_row_data(band, height);
        }
    }

    // The output meter jumps up to a peak and falls back slowly.
    let [left, right] = meters.take_peaks();
    let fall = |now: f32, peak: f32| meter_height(peak, OUTPUT_FLOOR_DB, OUTPUT_TOP_DB).max(now - FALL).max(0.0);
    ui.set_out_left(fall(ui.get_out_left(), left));
    ui.set_out_right(fall(ui.get_out_right(), right));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The faceplate's sources: the main file and the files it imports.
    const UI_SOURCES: [(&str, &str); 3] = [
        ("ui/main.slint", include_str!("../ui/main.slint")),
        ("ui/plate.slint", include_str!("../ui/plate.slint")),
        ("ui/controls.slint", include_str!("../ui/controls.slint")),
    ];

    /// `source` with its `//` and `/* */` comments and its string literals
    /// blanked out, so only code is left.
    fn code_only(source: &str) -> String {
        let mut out = String::with_capacity(source.len());
        let mut chars = source.chars().peekable();
        while let Some(c) = chars.next() {
            let next = chars.peek().copied();
            match (c, next) {
                ('/', Some('/')) => {
                    while chars.next_if(|&c| c != '\n').is_some() {}
                }
                ('/', Some('*')) => {
                    chars.next();
                    let mut last = ' ';
                    for c in chars.by_ref() {
                        if c == '\n' {
                            out.push('\n');
                        }
                        if last == '*' && c == '/' {
                            break;
                        }
                        last = c;
                    }
                }
                ('"', _) => {
                    while let Some(c) = chars.next() {
                        match c {
                            '\\' => {
                                chars.next();
                            }
                            '"' => break,
                            _ => {}
                        }
                    }
                    out.push_str("\"\"");
                }
                _ => out.push(c),
            }
        }
        out
    }

    /// The faceplate's declared control map: the parameter IDs its controls
    /// name with `param: <id>` in ui/*.slint, outside comments and strings,
    /// with the file each is in. Each control declares its parameter this
    /// way and nowhere else, so this map is the contract checked below.
    fn control_params() -> Vec<(u32, &'static str)> {
        let mut found = Vec::new();
        for (file, source) in UI_SOURCES {
            let code = code_only(source);
            let mut rest = code.as_str();
            while let Some(at) = rest.find("param:") {
                let before = rest[..at].chars().next_back();
                rest = &rest[at + "param:".len()..];
                if before.is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_') {
                    continue;
                }
                let digits: String = rest.trim_start().chars().take_while(char::is_ascii_digit).collect();
                let id = digits.parse().unwrap_or_else(|_| panic!("{file}: `param:` without an ID"));
                found.push((id, file));
            }
        }
        found
    }

    #[test]
    fn comments_and_strings_are_not_code() {
        let code = code_only("a: 1; // param: 5\n/* param: 6\n param: 7 */ b: \"param: 8 \\\" \"; param: 9;");
        assert_eq!(code, "a: 1; \n\n b: \"\"; param: 9;");
    }

    /// Every parameter has exactly one control on the faceplate, and no
    /// control names anything else.
    #[test]
    fn every_parameter_has_exactly_one_control() {
        let params = VocadeParams::default();
        let controls = control_params();
        for info in params.param_infos() {
            let count = controls.iter().filter(|(id, _)| *id == info.id).count();
            assert_eq!(count, 1, "{} ({}) has {count} controls on the faceplate", info.name, info.id);
        }
        for (id, file) in &controls {
            assert!(params.param_infos().iter().any(|i| i.id == *id), "{file}: a control names {id}, which is no parameter");
        }
        assert_eq!(controls.len(), params.param_infos().len());
    }

    /// Every parameter the faceplate gives a slot of its own is shown there;
    /// one with a slot outside the lists, or a slot already taken, is left
    /// off rather than shown in another's place.
    #[test]
    fn only_parameters_with_a_slot_of_their_own_are_shown() {
        let params = VocadeParams::default();
        let ids: Vec<u32> = params.param_infos().iter().map(|i| i.id).collect();
        let at = |id: u32| i32::try_from(ids.iter().position(|&i| i == id).unwrap()).unwrap();

        let all = shown_params(&params, at);
        assert_eq!(all.len(), ids.len());
        assert!(all.iter().all(|p| i32::try_from(p.slot).unwrap() == at(p.id)));

        let first = ids[0];
        let shared = shown_params(&params, |id| if id == ids[1] { 0 } else { at(id) });
        assert_eq!(shared.len(), ids.len() - 1);
        assert!(shared.iter().any(|p| p.id == first && p.slot == 0));
        assert!(!shared.iter().any(|p| p.id == ids[1]));

        assert!(shown_params(&params, |_| -1).is_empty());
        assert!(shown_params(&params, |_| i32::try_from(SLOTS).unwrap()).is_empty());
    }

    /// A steady band holds through the short gaps between blocks (one
    /// 8192-sample block at 44.1 kHz is about 11 frames at 60 frames a
    /// second); once nothing has published for about 250 ms it falls to
    /// silence, and a new publish puts it back at the band's level at once.
    #[test]
    #[allow(clippy::float_cmp)]
    fn the_band_meter_falls_only_once_nothing_publishes() {
        let meters = Meters::default();
        let frames = Frames::default();
        let mut now = 0.0;
        let frame = |now: f32| band_height(now, 0, &meters, frames.quiet_frames(&meters));

        // Full scale: above the top of the band meter.
        meters.publish_bands(&[1.0; 4]);
        now = frame(now);
        assert_eq!(now, 1.0);
        assert_eq!(band_height(0.5, 4, &meters, 0), 0.0, "a band the vocoder does not play");

        for _ in 0..5 {
            for _ in 0..11 {
                now = frame(now);
                assert_eq!(now, 1.0, "a steady band dipped between two blocks");
            }
            meters.publish_bands(&[1.0; 4]);
            now = frame(now);
            assert_eq!(now, 1.0);
        }

        let mut frames_to_silence = 0;
        while now > 0.0 {
            now = frame(now);
            frames_to_silence += 1;
            assert!(frames_to_silence < 1000, "the band meter never falls to silence");
        }
        assert!(frames_to_silence > 15, "the band meter fell within {frames_to_silence} frames, before it went stale");
        assert_eq!(frame(now), 0.0);

        meters.publish_bands(&[1.0; 4]);
        assert_eq!(frame(now), 1.0);
    }

    /// A control's edit reaches the parameter, and the faceplate shows what
    /// the parameter holds, whoever moved it.
    #[test]
    #[allow(clippy::float_cmp)]
    fn edits_reach_the_parameters_and_values_come_back() {
        let params = Arc::new(VocadeParams::default());
        let host = Host { params: Arc::clone(&params), context: PluginContext::new(Arc::clone(&params) as Arc<dyn Params>) };
        host.begin(303);
        host.set(303, 0.75);
        host.end(303);
        assert_eq!(params.get_plain(303), Some(75.0));
        host.set(303, f64::NAN);
        assert_eq!(params.get_plain(303), Some(75.0), "a NaN moved the parameter");

        // As automation or a preset would.
        params.set_plain(208, 48.0);
        let (norm, text) = shown(&params, 208);
        assert_eq!(norm, 0.5);
        assert_eq!(text.as_str(), "C3");
        params.set_plain(100, 4.0);
        assert_eq!(shown(&params, 100).1.as_str(), "32");
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn meter_heights_follow_the_level_in_db() {
        assert_eq!(meter_height(0.0, -60.0, 0.0), 0.0);
        assert_eq!(meter_height(f32::NAN, -60.0, 0.0), 0.0);
        assert_eq!(meter_height(1.0, -60.0, 0.0), 1.0);
        assert_eq!(meter_height(4.0, -60.0, 0.0), 1.0);
        assert!((meter_height(0.001, -60.0, 0.0)).abs() < 1e-6);
        assert!((meter_height(10f32.powf(-30.0 / 20.0), -60.0, 0.0) - 0.5).abs() < 1e-5);
    }

    /// Where parameter `id` sits in a render state's `norm` and `text`
    /// lists (tools/faceplate/*.json, the render-state file format): 16
    /// entries per ID block, vocoder 100-199, carrier 200-299, character
    /// 300-399 and output 900-999, at the ID's last two digits.
    fn render_slot(id: u32) -> usize {
        let block = match id / 100 {
            1 => 0,
            2 => 1,
            3 => 2,
            9 => 3,
            _ => panic!("{id} is outside the render state's ID blocks"),
        };
        let within = (id % 100) as usize;
        assert!(within < 16, "{id} is past its block in the render state");
        block * 16 + within
    }

    /// The numbers after `"key": [` in a render state, up to the `]`.
    fn numbers(state: &str, key: &str) -> Vec<f64> {
        let list = list(state, key);
        list.split(',').map(|n| n.trim().parse().unwrap_or_else(|_| panic!("{key}: {n:?} is not a number"))).collect()
    }

    /// The strings after `"key": [` in a render state, up to the `]`.
    fn strings(state: &str, key: &str) -> Vec<String> {
        list(state, key).split(',').map(|s| s.trim().trim_matches('"').to_string()).collect()
    }

    fn list<'a>(state: &'a str, key: &str) -> &'a str {
        let at = state.find(&format!("\"{key}\"")).unwrap_or_else(|| panic!("no {key:?} in the render state"));
        let open = at + state[at..].find('[').expect("a list");
        let close = open + state[open..].find(']').expect("the list's end");
        &state[open + 1..close]
    }

    /// The default render state shows every parameter at its default,
    /// exactly as the plugin shows it, so the screenshot of it is true.
    #[test]
    fn the_default_render_shows_the_defaults() {
        let state = include_str!("../tools/faceplate/default.json");
        let params = VocadeParams::default();
        let (norm, text) = (numbers(state, "norm"), strings(state, "text"));
        assert_eq!(norm.len(), SLOTS);
        assert_eq!(text.len(), SLOTS);
        for info in params.param_infos() {
            let s = render_slot(info.id);
            let (n, t) = shown(&params, info.id);
            assert!((norm[s] - f64::from(n)).abs() < 1e-5, "{}: the render shows {} for {n}", info.name, norm[s]);
            assert_eq!(text[s], t.as_str(), "{}", info.name);
        }
    }
}
