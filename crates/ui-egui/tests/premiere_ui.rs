use std::sync::Arc;

use craft::host::{Picked, ScriptedFiles};
use filmcraft_engine::Session;
use filmcraft_ui_egui::FilmcraftApp;
use filmcraft_ui_egui::control::ControlRequest;
use serde_json::json;

#[test]
fn premiere_project_picker_imports_and_shows_the_fidelity_report() {
    let path = std::env::temp_dir().join(format!("filmcraft-native-ui-{}.prproj", std::process::id()));
    std::fs::write(&path, r#"<PremiereData Version="3"><Project ObjectID="1"><RootProjectItem ObjectURef="root"/></Project><RootProjectItem ObjectUID="root"><ProjectItemContainer><Items/></ProjectItemContainer></RootProjectItem></PremiereData>"#).unwrap();
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![path.clone()])]));
    let host_files = Arc::clone(&files);
    let (tx, rx) = std::sync::mpsc::channel();
    let mut harness = egui_kittest::Harness::builder().with_size(egui::vec2(1600.0, 980.0)).with_pixels_per_point(1.0).build_eframe(move |cc| {
        let mut services = filmcraft_ui_egui::framework::HostServices::headless();
        services.files = host_files;
        filmcraft_ui_egui::framework::install_headless_with(&cc.egui_ctx, Arc::new(craft::window::system::NoWindows), services);
        FilmcraftApp::new(Session::default(), &cc.egui_ctx).with_control(rx)
    });
    let ctx = harness.ctx.clone();
    harness.state_mut().file_dialog(&ctx, "file.import", &json!({})).unwrap();
    for _ in 0..8 {
        harness.step();
    }
    let requests = files.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].filters.iter().any(|f| f.extensions.iter().any(|e| e == "prproj")), "filters: {:?}", requests[0].filters);
    assert!(harness.state().ui.status.contains("no sequences"), "{}", harness.state().ui.status);
    if let Some(dir) = std::env::var_os("FILMCRAFT_UI_SHOTS") {
        let (request, reply) = ControlRequest::new("ui.panel.show", json!({"panel":"Effects"}));
        tx.send(request).unwrap();
        for _ in 0..8 {
            harness.step();
        }
        assert_eq!(reply.try_recv().unwrap()["ok"], true);
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        harness.render().unwrap().save(dir.join("premiere-import-report.png")).unwrap();
    }
    let _ = std::fs::remove_file(path);
}
