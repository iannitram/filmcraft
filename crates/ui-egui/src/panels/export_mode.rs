//! Export mode (header "Export"), laid out like Premiere 26: Destinations and the export queue on
//! the left; the Media File settings in the middle (File Name, Location, Preset, Format, then the
//! Video, Audio, Multiplexer, Captions, Effects and Metadata sections); the preview, Range,
//! Scaling, the Summary with the estimated file size, and Send to Queue / Export on the right.
//!
//! Every setting lives in [`ExportUi`] (serde, `ui.inspect` / `ui.set {"export": {…}}`) and every
//! action runs an engine command (`file.exportMedia`, `export.queue.*`, `export.presets.*`,
//! `export.quick`).
//!
//! Automation ids: `export.fileName`, `export.location`, `export.preset`, `export.preset.more`,
//! `export.format`, `export.section.<video|audio|multiplexer|captions|effects|metadata>`,
//! `export.video.*`, `export.audio.*`, `export.effects.*`, `export.metadata.*`, `export.range`,
//! `export.preview.seek` (integer `frame`), `export.preview.toggle|first|last|stepBack|stepForward`,
//! `export.preview.scrub`, `export.preview.timecode`, `export.scaling`, `export.summary`, `export.estimate`, `export.sendToQueue`, `export.button`.
use filmcraft_engine::export::presets::{DEFAULT_PRESET, preset_key};
use filmcraft_engine::export::{
    AudioCodec, BitrateMode, ExportSettings, ExrCompression, FieldOrder, Format, GpuRendering, H264Profile, HardwareEncoding, Multiplexer, MxfVideoCodec,
    Placement, SampleFormat, Scaling, TextOverlay, builtin_presets, format_bytes,
};
use filmcraft_engine::time::{FrameRate, Tick};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::frames::{FrameKey, Target};

pub(crate) mod presets;
mod preview;
mod queue;
mod quick;
mod settings;

#[cfg(test)]
pub(crate) use preview::RANGES;
use preview::preview_column;
#[cfg(test)]
use preview::preview_rects;
pub(crate) use preview::{preview_bounds, preview_command};
use queue::queue_column;
pub use quick::quick_export;
#[cfg(test)]
pub(crate) use settings::PARS;
use settings::settings_column;
#[cfg(test)]
use settings::unset_par_label;

/// Export mode state.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExportUi {
    /// The preset the settings came from ("Custom" once edited).
    pub preset: String,
    pub settings: ExportSettings,
    /// File name without extension, and the folder.
    pub file_name: String,
    pub location: String,
    /// `entire` | `inOut` | `workArea` | `custom`.
    pub range: String,
    pub custom_start: f64,
    pub custom_end: f64,
    /// Expanded settings sections.
    pub open_sections: Vec<String>,
    /// The sequence the file name was taken from.
    pub for_sequence: Option<u64>,
    /// Quick Export popup.
    pub quick_open: bool,
    pub quick_path: String,
    pub quick_preset: String,
    /// The sequence and its In/Out marks the Range was last chosen for: when either changes, the
    /// Range follows them again (Source In/Out with marks set, else Entire Source; #2749). Part of
    /// the state, so a `ui.set` of other export fields keeps it (and a chosen Range stays).
    pub range_for: Option<(u64, Option<i64>, Option<i64>)>,
    /// The Export page's render queue selection.
    #[serde(skip)]
    pub queue_selection: craft::behavior::Selection<craft::timeline::ui::RenderItemId>,
    /// The open Preset Manager's dialog id.
    #[serde(skip)]
    pub(super) manager_dialog: Option<egui::Id>,
    /// The preset picker's state.
    #[serde(skip)]
    picker: craft::ui::patterns::presets::PresetState<craft::ui::patterns::presets::PresetKey<settings::PresetCopy>>,
}
/// A text value that cannot be committed blank.
#[derive(Clone)]
pub(super) struct NonBlank;

impl craft::behavior::Codec for NonBlank {
    type Value = String;

    fn format(&self, value: &String) -> String {
        value.clone()
    }

    fn parse(&self, text: &str, _start: &String) -> Result<String, craft::behavior::NotAValue> {
        if text.trim().is_empty() { Err(craft::behavior::NotAValue) } else { Ok(text.to_owned()) }
    }

    fn applies_as_typed(&self, text: &str) -> bool {
        !text.trim().is_empty()
    }
}

impl ExportUi {
    /// Takes over the state of `old` that is not serialized (the queue selection, the open Preset Manager, the preset
    /// picker): a `ui.set` patch replaces the state through JSON, which leaves these out.
    pub(crate) fn keep_unserialized(&mut self, old: ExportUi) {
        self.queue_selection = old.queue_selection;
        self.manager_dialog = old.manager_dialog;
        self.picker = old.picker;
    }
}

impl Default for ExportUi {
    fn default() -> Self {
        let preset = filmcraft_engine::export::presets::find_builtin(DEFAULT_PRESET).map(|p| p.settings).unwrap_or_default();
        ExportUi {
            preset: DEFAULT_PRESET.into(),
            settings: preset,
            file_name: String::new(),
            location: String::new(),
            range: "entire".into(),
            custom_start: 0.0,
            custom_end: 10.0,
            open_sections: vec!["video".into(), "audio".into()],
            for_sequence: None,
            quick_open: false,
            quick_path: String::new(),
            quick_preset: String::new(),
            range_for: None,
            queue_selection: Default::default(),
            manager_dialog: None,
            picker: Default::default(),
        }
    }
}

pub const CUSTOM: &str = "Custom";

fn settings_json(s: &ExportSettings) -> Value {
    serde_json::to_value(s).unwrap_or_default()
}

/// Apply a preset by name (from the engine's library).
pub fn apply_preset(app: &mut FilmcraftApp, name: &str) -> bool {
    match app.session.export_presets.find(name) {
        Some(p) => {
            app.ui.export.settings = p.settings;
            app.ui.export.preset = p.name;
            true
        }
        None => {
            app.ui.status = tlf!("No export preset named `{name}`", name);
            false
        }
    }
}

/// Full output path of the current settings.
pub fn output_path(ex: &ExportUi) -> String {
    let name = if ex.file_name.trim().is_empty() { "Export" } else { ex.file_name.trim() };
    let dir = filmcraft_engine::export_tools::expand_home(ex.location.trim());
    let file = format!("{name}.{}", ex.settings.extension());
    if dir.is_empty() { file } else { std::path::Path::new(&dir).join(file).to_string_lossy().to_string() }
}

/// Engine params for the current settings (`file.exportMedia` / `export.queue.add`).
pub fn export_params(app: &FilmcraftApp) -> Value {
    let ex = &app.ui.export;
    let mut p = json!({"path": output_path(ex), "settings": settings_json(&ex.settings), "range": ex.range});
    if ex.range == "custom" {
        p["startSeconds"] = json!(ex.custom_start);
        p["endSeconds"] = json!(ex.custom_end);
    }
    p
}

fn sync_sequence(app: &mut FilmcraftApp) {
    let Some(seq) = app.session.state.active_sequence else { return };
    if app.ui.export.for_sequence != Some(seq.0) || app.ui.export.file_name.is_empty() {
        app.ui.export.file_name = app.session.project.item(seq).map(|i| i.name.clone()).unwrap_or_else(|| "Sequence".into());
        app.ui.export.for_sequence = Some(seq.0);
    }
    if app.ui.export.location.is_empty() {
        app.ui.export.location = filmcraft_engine::export_tools::default_export_dir(&app.session).to_string_lossy().to_string();
    }
    // As Premiere does: a sequence with In/Out marks exports that range unless another is chosen.
    // Only when the sequence or its marks change, so a Range picked by hand (or `ui.set`) stays.
    let marks = app.session.project.sequence(seq).map(|q| (q.mark_in.map(|t| t.0), q.mark_out.map(|t| t.0))).unwrap_or_default();
    let now = Some((seq.0, marks.0, marks.1));
    if app.ui.export.range_for != now {
        app.ui.export.range_for = now;
        app.ui.export.range = if marks.0.is_some() || marks.1.is_some() { "inOut" } else { "entire" }.into();
    }
}

pub(super) fn is_export_busy(app: &FilmcraftApp) -> bool {
    crate::jobs::running_export(app).is_some() || app.session.export_queue.is_active()
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui) {
    use craft::behavior::ColumnWidth;
    use craft::ui::contract::{Gap, Pad, Props as _, Show as _, ShowContainer as _};
    use craft::ui::layout_components::{Grid, Stack};
    use craft::ui::sections::Panel;
    use craft::ui::style::SurfaceKind;

    let sequence = app.session.state.active_sequence;
    if sequence.is_some() {
        sync_sequence(app);
    }
    let before = settings_json(&app.ui.export.settings);
    let busy = is_export_busy(app);
    // Production's shares at a desktop window: a narrow Destinations sidebar, the preview column two fifths of the page.
    // In a narrow window the sidebar stays a dock column wide, as production's fixed sidebar did, so its queue
    // buttons keep their labels.
    let sidebar = {
        let env = craft::ui::runtime::env::Env::of(ui);
        craft::ui::contract::LeastWidth::DockColumn.points(craft::ui::style::StyleCx::of_env(ui.ctx(), &env).tokens)
    };
    // In a narrow window the settings form gives way, cut at its pane's edge, and the preview keeps its column, as
    // production's did.
    let columns = vec![ColumnWidth::fill_at_least(2.0, sidebar), ColumnWidth::fill(3.8).giving_way(), ColumnWidth::fill(4.0)];
    // The three panes stand apart as the edit page's docked panels do, a pane gap of the window's background between them.
    Grid::of_columns(columns).gap(Gap::Pane).fill().show(ui, |ui, _| {
        // The sidebar holds still, as production's: only the queue's list scrolls, and its Start Queue, Stop and Clear
        // Finished stand at the sidebar's foot.
        Stack::new().label(tl!("Destinations")).surface(SurfaceKind::Panel).pad(Pad::Regular).fill().show(ui, |ui, _| queue_column(app, ui));
        // The settings and the preview stand off their panes' edges as production's did (14 px): the control pad
        // inside the panel's own.
        Panel::new(tl!("Media File")).enabled(!busy).show(ui, |ui, _| {
            if sequence.is_some() {
                Stack::new().pad(Pad::Control).fill_width().show(ui, |ui, _| settings_column(app, ui));
            } else {
                super::empty_state(tl!("Open a sequence to export")).show(ui);
            }
        });
        Panel::new(tl!("Preview")).show(ui, |ui, _| {
            if let Some(seq_id) = sequence {
                Stack::new().pad(Pad::Control).fill().show(ui, |ui, _| preview_column(app, ui, seq_id));
            }
        });
    });
    if sequence.is_some()
        && settings_json(&app.ui.export.settings) != before
        && app.ui.export.preset != CUSTOM
        && app.session.export_presets.find(&app.ui.export.preset).is_none_or(|p| settings_json(&p.settings) != settings_json(&app.ui.export.settings))
    {
        app.ui.export.preset = CUSTOM.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, pos2, vec2};

    /// The preview draws the output frame and the picture at the shape they are shown at, fitted as
    /// the export fits them: an SD widescreen sequence (32:27 pixels) fills a 16:9 frame, a 4:3 one
    /// (8:9 pixels) sits between bars, and Match Source keeps the sequence's shape.
    #[test]
    fn the_preview_fits_the_picture_by_its_displayed_shape() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(1600.0, 900.0));
        let aspect = |r: Rect| r.width() / r.height();
        let fills = |pic: Rect, inner: Rect| (inner.width() - pic.width()).abs() < 0.5 && (inner.height() - pic.height()).abs() < 0.5;
        let hd = ExportSettings { frame_size: Some((1920, 1080)), ..Default::default() };
        let (pic, inner) = preview_rects(area, &hd, (720, 480), (32, 27), (1920, 1080));
        assert!((aspect(pic) - 16.0 / 9.0).abs() < 1e-3, "{pic:?}");
        assert!(fills(pic, inner), "a 16:9 picture fills the 16:9 frame: {inner:?} in {pic:?}");
        let (pic, inner) = preview_rects(area, &hd, (720, 480), (8, 9), (1920, 1080));
        assert!(
            (inner.width() / pic.width() - 0.75).abs() < 1e-3 && (inner.height() - pic.height()).abs() < 0.5,
            "a 4:3 picture between bars: {inner:?} in {pic:?}"
        );
        let fill = ExportSettings { scaling: Scaling::ScaleToFill, ..hd.clone() };
        let (pic, inner) = preview_rects(area, &fill, (720, 480), (8, 9), (1920, 1080));
        assert!((inner.width() - pic.width()).abs() < 0.5 && (inner.height() / pic.height() - 4.0 / 3.0).abs() < 1e-3, "{inner:?} in {pic:?}");
        // Match Source: the file keeps the sequence's pixels, so the frame is shown 16:9 too
        let (pic, inner) = preview_rects(area, &ExportSettings::default(), (720, 480), (32, 27), (720, 480));
        assert!((aspect(pic) - 16.0 / 9.0).abs() < 1e-3, "{pic:?}");
        assert!(fills(pic, inner), "{inner:?} in {pic:?}");
        // square pixels chosen for an anamorphic sequence at its own frame size: 16:9 in a 3:2 frame
        let square = ExportSettings { frame_size: Some((720, 480)), ..Default::default() };
        let (pic, inner) = preview_rects(area, &square, (720, 480), (32, 27), (720, 480));
        assert!((aspect(pic) - 1.5).abs() < 1e-3 && (aspect(inner) - 16.0 / 9.0).abs() < 1e-3, "{inner:?} in {pic:?}");
        // a square-pixel sequence is drawn as before
        let (pic, inner) = preview_rects(area, &hd, (1920, 1080), (1, 1), (1920, 1080));
        assert!((aspect(pic) - 16.0 / 9.0).abs() < 1e-3 && fills(pic, inner), "{inner:?} in {pic:?}");
        // hostile sizes and ratios give a finite rectangle
        let odd = ExportSettings { pixel_aspect: Some((0, 0)), ..Default::default() };
        let (pic, inner) = preview_rects(area, &odd, (0, 0), (0, 7), (0, 0));
        assert!(pic.is_finite() && inner.is_finite(), "{inner:?} in {pic:?}");
    }

    /// The Aspect drop-down's entry for no pixel aspect of the export's own names what the file
    /// gets: at Match Source the ratio of a sequence with non-square pixels (it read "Square Pixels
    /// (1.0)" while the file kept 32:27), square pixels otherwise.
    #[test]
    fn the_aspect_entry_for_no_pixel_aspect_names_what_the_file_gets() {
        let matched = ExportSettings::default();
        assert_eq!(unset_par_label(&matched, (32, 27)), "Match Source (1.19)");
        assert_eq!(unset_par_label(&matched, (8, 9)), "Match Source (0.89)");
        assert_eq!(unset_par_label(&matched, (64, 45)), "Match Source (1.42)");
        assert_eq!(unset_par_label(&matched, (1, 1)), "Square Pixels (1.0)");
        // a chosen frame size gets square pixels: the picture is fitted into it
        let hd = ExportSettings { frame_size: Some((1920, 1080)), ..Default::default() };
        assert_eq!(unset_par_label(&hd, (32, 27)), "Square Pixels (1.0)");
        // the entry is named the same while another ratio is chosen
        let chosen = ExportSettings { pixel_aspect: Some((10, 11)), ..Default::default() };
        assert_eq!(unset_par_label(&chosen, (32, 27)), "Match Source (1.19)");
        // the Summary writes the same ratio
        assert!(matched.summary_for(720, 480, (32, 27), FrameRate::FPS_24, 48_000, Tick(0)).video.starts_with("720x480 (1.19), "));
        // hostile ratios are square pixels
        for par in [(0, 0), (0, 7), (5, 0), (u32::MAX, 1)] {
            assert_eq!(unset_par_label(&matched, par), "Square Pixels (1.0)", "{par:?}");
        }
        let ctx = egui::Context::default();
        crate::i18n::set_lang(&ctx, crate::i18n::code_lang("es").unwrap());
        assert_eq!(unset_par_label(&matched, (32, 27)), "Igual que el origen (1.19)");
        crate::i18n::set_lang(&ctx, craft::i18n::Lang::EN);
    }
}
