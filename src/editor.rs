//! The faceplate's wiring: `ui/main.slint` on one side, the parameters and
//! the meters on the other.
//!
//! - Every control in the faceplate names the parameter it moves by its ID
//!   (`param: 201`). It reads the parameter's position (0 to 1) and its text
//!   from the faceplate's `norm` and `text` lists, at the parameter's
//!   [`slot`], and moves it through the `begin-edit`, `set-edit` and
//!   `end-edit` callbacks, which go to the host as one gesture. A
//!   double-click puts it back to its default.
//! - Once a frame the faceplate is brought up to date with every parameter,
//!   so automation, a preset or a loaded project moves the controls too, and
//!   the meters are read.
//!
//! The faceplate has one fixed size, [`SIZE`].

use std::rc::Rc;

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

/// Where parameter `id` lives in the faceplate's `norm` and `text` lists:
/// 16 slots per section, in the order of the ID blocks (vocoder 100–199,
/// carrier 200–299, character 300–399, output 900–999), and the ID's last
/// two digits within them. `ui/plate.slint` works it out the same way
/// (`Plate.slot`). `None` for an ID outside the blocks.
pub(crate) fn slot(id: u32) -> Option<usize> {
    let section = match id / 100 {
        1 => 0,
        2 => 1,
        3 => 2,
        9 => 3,
        _ => return None,
    };
    let within = (id % 100) as usize;
    (within < 16).then_some(section * 16 + within)
}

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

/// How far the output meter falls per frame, as a share of its height:
/// about 30 dB a second at 60 frames a second.
const OUTPUT_FALL: f32 = 0.5 / 66.0;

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

/// Every parameter, as the faceplate shows it.
fn shown_params(params: &VocadeParams) -> Vec<Shown> {
    params
        .param_infos()
        .iter()
        .filter_map(|info| {
            let slot = slot(info.id)?;
            Some(Shown { id: info.id, slot, default: info.range.normalize(info.default_plain) })
        })
        .collect()
}

/// The faceplate, as the host's editor.
pub(crate) fn faceplate(params: Arc<VocadeParams>) -> Box<dyn Editor> {
    let table = Arc::new(shown_params(&params));
    let (build_params, build_table) = (Arc::clone(&params), Arc::clone(&table));
    aura_editor::AuraSlintEditor::new(
        SIZE,
        move |context| build(Host { params: Arc::clone(&build_params), context }, &build_table),
        move |ui, _context| sync(ui, &params, &table),
    )
    .into_editor()
}

/// Makes the faceplate, showing every parameter as it is now, and wires its
/// edits to the host.
fn build(host: Host, table: &Arc<Vec<Shown>>) -> AppWindow {
    let ui = AppWindow::new().expect("the faceplate");

    let mut norm = vec![0.0; SLOTS];
    let mut text = vec![SharedString::new(); SLOTS];
    for p in table.iter() {
        (norm[p.slot], text[p.slot]) = shown(&host.params, p.id);
    }
    ui.set_norm(ModelRc::from(Rc::new(VecModel::from(norm))));
    ui.set_text(ModelRc::from(Rc::new(VecModel::from(text))));
    ui.set_band_levels(ModelRc::from(Rc::new(VecModel::from(vec![0.0f32; MAX_BANDS]))));
    ui.set_band_count(i32::try_from(host.params.bands.value().bands()).unwrap_or(0));

    // A control names its parameter by ID; one the faceplate does not know
    // is ignored.
    let known = |id: i32| u32::try_from(id).ok().filter(|&id| slot(id).is_some());

    let h = host.clone();
    ui.on_begin_edit(move |id| {
        if let Some(id) = known(id) {
            h.begin(id);
        }
    });
    let h = host.clone();
    let weak = ui.as_weak();
    ui.on_set_edit(move |id, norm| {
        let Some(id) = known(id) else { return };
        h.set(id, f64::from(norm));
        // Show the new value at once, not a frame later.
        if let Some(ui) = weak.upgrade() {
            show(&ui, &h.params, id);
        }
    });
    let h = host.clone();
    ui.on_end_edit(move |id| {
        if let Some(id) = known(id) {
            h.end(id);
        }
    });
    let h = host;
    let defaults = Arc::clone(table);
    let weak = ui.as_weak();
    ui.on_reset_param(move |id| {
        let Some(p) = known(id).and_then(|id| defaults.iter().find(|p| p.id == id)) else { return };
        h.begin(p.id);
        h.set(p.id, p.default);
        h.end(p.id);
        if let Some(ui) = weak.upgrade() {
            show(&ui, &h.params, p.id);
        }
    });

    ui
}

/// Shows parameter `id`'s value now, if it moved. Its text is only made
/// again when its position moved, so a frame with nothing moving formats
/// nothing.
#[allow(clippy::float_cmp)]
fn show(ui: &AppWindow, params: &VocadeParams, id: u32) {
    let Some(slot) = slot(id) else { return };
    let norm_list = ui.get_norm();
    let norm = position(params, id);
    if norm_list.row_data(slot) == Some(norm) {
        return;
    }
    norm_list.set_row_data(slot, norm);
    ui.get_text().set_row_data(slot, value_text(params, id));
}

/// Once a frame: every parameter as it is now (moved by automation, a
/// preset or a loaded project as much as by the faceplate), and the meters.
fn sync(ui: &AppWindow, params: &VocadeParams, table: &[Shown]) {
    for p in table {
        show(ui, params, p.id);
    }
    sync_meters(ui, &params.meters);
}

/// Brings the band meter and the output meter up to date.
#[allow(clippy::float_cmp)]
fn sync_meters(ui: &AppWindow, meters: &Meters) {
    let count = meters.band_count();
    if count > 0 {
        ui.set_band_count(i32::try_from(count).unwrap_or(0));
    }
    let levels = ui.get_band_levels();
    for band in 0..MAX_BANDS {
        let height = if band < count { meter_height(meters.band_level(band), BAND_FLOOR_DB, BAND_TOP_DB) } else { 0.0 };
        if levels.row_data(band) != Some(height) {
            levels.set_row_data(band, height);
        }
    }

    // The output meter jumps up to a peak and falls back slowly.
    let [left, right] = meters.take_peaks();
    let fall = |now: f32, peak: f32| meter_height(peak, OUTPUT_FLOOR_DB, OUTPUT_TOP_DB).max(now - OUTPUT_FALL).max(0.0);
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

    /// The parameter IDs the faceplate's controls name (`param: 201;`), in
    /// the order they appear, with the file each is in.
    fn control_params() -> Vec<(u32, &'static str)> {
        let mut found = Vec::new();
        for (file, source) in UI_SOURCES {
            for line in source.lines() {
                let line = line.trim();
                if line.starts_with("//") {
                    continue;
                }
                let mut rest = line;
                while let Some(at) = rest.find("param:") {
                    let before = rest[..at].chars().next_back();
                    rest = &rest[at + "param:".len()..];
                    if before.is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_') {
                        continue;
                    }
                    let digits: String = rest.trim_start().chars().take_while(char::is_ascii_digit).collect();
                    let id = digits.parse().unwrap_or_else(|_| panic!("{file}: `param:` without an ID in {line:?}"));
                    found.push((id, file));
                }
            }
        }
        found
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

    /// Every parameter has a slot of its own in the faceplate's lists.
    #[test]
    fn every_parameter_has_its_own_slot() {
        let params = VocadeParams::default();
        let mut slots: Vec<usize> = params.param_infos().iter().map(|i| slot(i.id).expect("a slot")).collect();
        assert!(slots.iter().all(|&s| s < SLOTS));
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), params.param_infos().len(), "two parameters share a slot");
        assert_eq!(shown_params(&params).len(), params.param_infos().len());
        assert_eq!(slot(99), None);
        assert_eq!(slot(400), None);
        assert_eq!(slot(216), None);
    }

    /// `ui/plate.slint` finds a parameter's slot the way [`slot`] does.
    #[test]
    fn the_faceplate_finds_the_same_slots() {
        let plate = UI_SOURCES[1].1;
        assert!(
            plate.contains("return (id >= 900 ? 48 : (floor(id / 100) - 1) * 16) + mod(id, 100);"),
            "Plate.slot in ui/plate.slint no longer matches editor::slot"
        );
        for (id, expected) in [(100, 0), (102, 2), (200, 16), (213, 29), (300, 32), (305, 37), (900, 48), (901, 49)] {
            assert_eq!(slot(id), Some(expected), "parameter {id}");
        }
    }

    /// The faceplate is the size its window is, and the size the render
    /// shows.
    #[test]
    fn the_faceplate_has_one_size() {
        let main = UI_SOURCES[0].1;
        assert!(main.contains(&format!("width: {}px;", SIZE.0)), "ui/main.slint's width is not {}", SIZE.0);
        assert!(main.contains(&format!("height: {}px;", SIZE.1)), "ui/main.slint's height is not {}", SIZE.1);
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
            let s = slot(info.id).expect("a slot");
            let (n, t) = shown(&params, info.id);
            assert!((norm[s] - f64::from(n)).abs() < 1e-5, "{}: the render shows {} for {n}", info.name, norm[s]);
            assert_eq!(text[s], t.as_str(), "{}", info.name);
        }
    }
}
