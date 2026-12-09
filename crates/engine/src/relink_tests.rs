//! Offline media and relinking end to end: moved media opens offline (the slate renders),
//! relinking one file finds the others by folder remap, fingerprint mismatches are refused,
//! Make Offline, folder search and undo.

use filmcraft_media::DemoScene;
use filmcraft_project::ItemId;
use filmcraft_render::offline::{OfflineReason, slate_rgba8};
use filmcraft_time::FrameRate;
use serde_json::json;

use crate::Session;
use crate::media_test_util::{frame_rgba, make_movie, make_movie_at, psnr, session_with, tmp_dir};
use crate::relink::{apply_remap, derive_remap, episode_number};

const W: u32 = 160;
const H: u32 = 90;

/// A saved project at `<root>/Project/p.fcproj` using `<root>/Media/{a,b}.mov`.
fn saved_project(root: &std::path::Path) -> (String, Vec<ItemId>) {
    let media = root.join("Media");
    std::fs::create_dir_all(&media).unwrap();
    let (a, b) = (media.join("a.mov"), media.join("b.mov"));
    make_movie(&a, DemoScene::Aurora, W, H, 12);
    make_movie(&b, DemoScene::CityNight, W, H, 12);
    let (mut s, items, _) = session_with(&[&a, &b]);
    let proj = root.join("Project");
    std::fs::create_dir_all(&proj).unwrap();
    let path = proj.join("p.fcproj").to_string_lossy().into_owned();
    s.execute("file.save", json!({"path": path})).unwrap();
    (path, items)
}

fn open(path: &str) -> Session {
    let mut s = Session::default();
    s.execute("file.open", json!({"path": path})).unwrap();
    s
}

#[test]
fn identity_and_remap_helpers() {
    let a = crate::relink::identity_of_bytes(&vec![7u8; 3 << 20]);
    let mut v = vec![7u8; 3 << 20];
    v[(3 << 20) - 5] = 1;
    let b = crate::relink::identity_of_bytes(&v);
    assert_eq!(a.size, b.size);
    assert_ne!(a.fingerprint, b.fingerprint, "a change in the last MiB changes the fingerprint");
    assert_eq!(derive_remap("/Volumes/A/shoot/day1/a.mov", "/Users/me/shoot/day1/a.mov"), Some(("/Volumes/A".into(), "/Users/me".into())));
    assert_eq!(derive_remap(r"D:\proj\media\a.mov", "/Volumes/D/proj/media/a.mov"), Some(("D:".into(), "/Volumes/D".into())));
    assert_eq!(apply_remap(r"D:\proj\media\b.mov", "D:", "/Volumes/D").as_deref(), Some("/Volumes/D/proj/media/b.mov"));
    assert_eq!(apply_remap("/Volumes/AB/x.mov", "/Volumes/A", "/x"), None, "prefix must end at a separator");
}

#[test]
fn moved_media_opens_offline_and_relinks_others_by_folder() {
    let root = tmp_dir("relink-moved");
    let (path, items) = saved_project(&root);
    let online = frame_rgba(&mut open(&path), 3, 1.0).2;
    // move the media folder
    let moved = root.join("Moved").join("Media");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(root.join("Media"), &moved).unwrap();

    let mut s = Session::default();
    let r = s.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(r["missingMedia"], json!(2), "{r}");
    assert!(s.offline.prompt, "the Link Media dialog is requested");
    let (w, h, px) = frame_rgba(&mut s, 3, 1.0);
    let slate = slate_rgba8(w, h, "a.mov", OfflineReason::Missing);
    assert!(psnr(&px, &slate) > 40.0, "offline clip renders the offline slate");
    let m = s.execute("media.findMissing", json!({})).unwrap();
    assert_eq!(m["missing"].as_array().unwrap().len(), 2);

    // link a; b follows by the derived folder remap
    let r = s.execute("media.relink", json!({"item": items[0].0, "path": moved.join("a.mov").to_string_lossy()})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(r["remaining"], json!([]));
    assert!(!s.offline.prompt);
    assert_eq!(frame_rgba(&mut s, 3, 1.0).2, online, "relinked media renders as before the move");
    let b_path = s.project.item(items[1]).unwrap().as_media().unwrap().media.clone();
    let filmcraft_project::MediaRef::File { path: b_path } = b_path else { panic!("relinked media must remain file-based") };
    assert_eq!(std::path::Path::new(&b_path), moved.join("b.mov"));
    // undo brings the old (missing) paths back, and the slate with them
    s.execute("edit.undo", json!({})).unwrap();
    assert!(psnr(&frame_rgba(&mut s, 3, 1.0).2, &slate) > 40.0);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(frame_rgba(&mut s, 3, 1.0).2, online);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn auto_relink_by_prefix_and_by_folder_search() {
    let root = tmp_dir("relink-auto");
    let (path, items) = saved_project(&root);
    let dest = root.join("Archive").join("2026");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::rename(root.join("Media"), dest.join("Media")).unwrap();
    let mut s = open(&path);
    let r = s.execute("media.autoRelink", json!({"from": root.join("Media").to_string_lossy(), "to": dest.join("Media").to_string_lossy()})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 2, "{r}");
    assert!(s.execute("media.findMissing", json!({})).unwrap()["missing"].as_array().unwrap().is_empty());

    // again, this time searching a folder tree
    let mut s = open(&path);
    let r = s.execute("media.search", json!({"folder": root.to_string_lossy(), "item": items[1].0})).unwrap();
    let c = &r["results"][0]["candidates"][0];
    assert_eq!(c["identityMatch"], json!(true), "{r}");
    let r = s.execute("media.autoRelink", json!({"folder": root.to_string_lossy()})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 2, "{r}");
    let _ = std::fs::remove_dir_all(&root);
}

// An EDL line with no `* SOURCE FILE:` names its file by clip name only. Imported away from the
// file, the clip is missing like any file that isn't found: the folder search and Relink Others
// find it, and opening the project asks for it. It was made offline, which all three skip.
#[test]
fn edl_clips_named_only_by_clip_name_are_missing_not_made_offline() {
    let root = tmp_dir("relink-edl-reel");
    let media = root.join("Media");
    std::fs::create_dir_all(&media).unwrap();
    make_movie(&media.join("a.mov"), DemoScene::Aurora, W, H, 24);
    make_movie(&media.join("b.mov"), DemoScene::CityNight, W, H, 24);
    let edit = root.join("Edit");
    std::fs::create_dir_all(&edit).unwrap();
    let edl = "TITLE: CUT\nFCM: NON-DROP FRAME\n\n\
        001  A        V     C        00:00:00:00 00:00:00:12 01:00:00:00 01:00:00:12\n* FROM CLIP NAME: a.mov\n\n\
        002  B        V     C        00:00:00:00 00:00:00:12 01:00:00:12 01:00:01:00\n* FROM CLIP NAME: b.mov\n";
    std::fs::write(edit.join("cut.edl"), edl).unwrap();
    let mut s = Session::default();
    s.execute("file.import", json!({"paths": [edit.join("cut.edl").to_string_lossy()]})).unwrap();
    let m = s.execute("media.findMissing", json!({})).unwrap();
    let statuses: Vec<&str> = m["missing"].as_array().unwrap().iter().map(|r| r["status"].as_str().unwrap()).collect();
    assert_eq!(statuses, ["missing", "missing"], "{m}");
    let path = root.join("p.fcproj").to_string_lossy().into_owned();
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    assert!(open(&path).offline.prompt, "opening the project asks for the missing files");

    // The EDL gives neither a duration nor a picture size, so those checks are off.
    let checks = json!({"duration": false, "metadata": false});
    let r = s.execute("media.autoRelink", json!({"folder": media.to_string_lossy(), "match": checks})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 2, "{r}");
    let mut s = open(&path);
    let (item, name) = (m["missing"][0]["item"].as_u64().unwrap(), m["missing"][0]["fileName"].as_str().unwrap());
    let r = s.execute("media.relink", json!({"item": item, "path": media.join(name).to_string_lossy(), "match": checks})).unwrap();
    assert_eq!(r["remaining"], json!([]), "relinking one finds the other in its folder: {r}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fingerprint_mismatch_is_refused_unless_forced() {
    let root = tmp_dir("relink-mismatch");
    let (path, items) = saved_project(&root);
    std::fs::remove_dir_all(root.join("Media")).unwrap();
    // same name, duration, size and rate — different pictures
    let other = root.join("Other");
    std::fs::create_dir_all(&other).unwrap();
    make_movie(&other.join("a.mov"), DemoScene::Dunes, W, H, 12);
    let mut s = open(&path);
    let e = s.execute("media.relink", json!({"item": items[0].0, "path": other.join("a.mov").to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("not the same file"), "{e}");
    assert_eq!(s.offline.missing.len(), 2, "nothing changed");
    let r =
        s.execute("media.relink", json!({"item": items[0].0, "path": other.join("a.mov").to_string_lossy(), "force": true, "relinkOthers": false})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 1);
    assert_eq!(r["remaining"], json!([items[1].0]));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn script_marks_follow_same_file_relink_but_block_unverified_forced_replacement() {
    let root = tmp_dir("relink-script-marks");
    let (path, items) = saved_project(&root);
    let mut s = open(&path);
    let script = s.execute("script.importText", json!({"name":"Script","text":"a line"})).unwrap()["item"].as_u64().unwrap();
    let line = s.project.item(ItemId(script)).unwrap().as_script().unwrap().lines[0].id.0;
    let take = s.execute("script.addTake", json!({"item":script,"source":items[0].0,"startLine":line,"endLine":line})).unwrap()["take"].as_u64().unwrap();
    s.execute("script.addMark", json!({"item":script,"take":take,"line":line,"sourceTime":0})).unwrap();
    s.execute("file.save", json!({"path":path})).unwrap();

    let moved = root.join("Moved");
    std::fs::rename(root.join("Media"), &moved).unwrap();
    let mut s = open(&path);
    let same = moved.join("a.mov").to_string_lossy().into_owned();
    s.execute("media.relink", json!({"item":items[0].0,"path":same,"relinkOthers":false})).unwrap();
    let script_take =
        |session: &Session| session.project.item(ItemId(script)).unwrap().as_script().unwrap().take(filmcraft_project::ScriptTakeId(take)).unwrap().clone();
    assert_eq!(script_take(&s).marks[0].source_time.0, 0);
    assert_eq!(script_take(&s).source_identity, s.project.item(items[0]).unwrap().as_media().unwrap().identity);

    let other = root.join("Other");
    std::fs::create_dir_all(&other).unwrap();
    make_movie(&other.join("a.mov"), DemoScene::Dunes, W, H, 12);
    let replacement = other.join("a.mov").to_string_lossy().into_owned();
    let err = s.execute("media.relink", json!({"item":items[0].0,"path":replacement,"force":true,"relinkOthers":false})).unwrap_err().to_string();
    assert!(err.contains(crate::relink::SCRIPT_MARKS_RELINK_REVIEW), "{err}");
    assert_eq!(script_take(&s).marks.len(), 1);
    assert_eq!(s.project.item(items[0]).unwrap().as_media().unwrap().media, filmcraft_project::MediaRef::File { path: same });

    // The command accepts a user's explicit same-footage assertion. The engine cannot infer
    // visual equivalence from bytes; the UI requires a separate review before sending it.
    s.execute("media.relink", json!({"item":items[0].0,"path":replacement,"force":true,"confirmScriptSameFootage":true,"relinkOthers":false})).unwrap();
    assert_eq!(script_take(&s).marks.len(), 1);
    assert_eq!(script_take(&s).source_identity, s.project.item(items[0]).unwrap().as_media().unwrap().identity);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn confirming_one_script_relink_does_not_confirm_automatically_found_sources() {
    let root = tmp_dir("relink-script-review-each-source");
    let (path, items) = saved_project(&root);
    let mut s = open(&path);
    let script = s.execute("script.importText", json!({"name":"Script","text":"A\nB"})).unwrap()["item"].as_u64().unwrap();
    let lines: Vec<u64> = s.project.item(ItemId(script)).unwrap().as_script().unwrap().lines.iter().map(|line| line.id.0).collect();
    let takes: Vec<u64> = items
        .iter()
        .zip(&lines)
        .map(|(source, line)| {
            let take = s.execute("script.addTake", json!({"item":script,"source":source.0,"startLine":line,"endLine":line})).unwrap()["take"].as_u64().unwrap();
            s.execute("script.addMark", json!({"item":script,"take":take,"line":line,"sourceTime":0})).unwrap();
            take
        })
        .collect();
    {
        let project = std::sync::Arc::make_mut(&mut s.project);
        let doc = project.item_mut(ItemId(script)).unwrap().as_script_mut().unwrap();
        for take in &takes {
            doc.take_mut(filmcraft_project::ScriptTakeId(*take)).unwrap().source_identity = None;
        }
        // An older project can have no stored identity for an automatically matched clip.
        project.item_mut(items[1]).unwrap().as_media_mut().unwrap().identity = None;
    }
    s.execute("file.save", json!({"path":path})).unwrap();
    drop(s);

    let moved = root.join("Moved");
    std::fs::rename(root.join("Media"), &moved).unwrap();
    let mut s = open(&path);
    let result = s
        .execute(
            "media.relink",
            json!({
                "item":items[0].0,
                "path":moved.join("a.mov").to_string_lossy(),
                "relinkOthers":true,
                "confirmScriptSameFootage":true
            }),
        )
        .unwrap();
    assert_eq!(result["relinked"].as_array().unwrap().len(), 1, "{result}");
    assert_eq!(result["remaining"], json!([items[1].0]));
    assert_eq!(result["needsReview"][0]["item"], items[1].0);
    let second = s.project.item(ItemId(script)).unwrap().as_script().unwrap().take(filmcraft_project::ScriptTakeId(takes[1])).unwrap();
    assert_eq!(second.source_identity, None);
    assert_eq!(second.marks.len(), 1);

    s.execute(
        "media.relink",
        json!({
            "item":items[1].0,
            "path":moved.join("b.mov").to_string_lossy(),
            "relinkOthers":false,
            "confirmScriptSameFootage":true
        }),
    )
    .unwrap();
    let second = s.project.item(ItemId(script)).unwrap().as_script().unwrap().take(filmcraft_project::ScriptTakeId(takes[1])).unwrap();
    assert!(second.source_identity.is_some());
    assert_eq!(second.marks.len(), 1);
    drop(s);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn auto_relink_reports_script_review_without_blocking_other_sources() {
    for folder_search in [false, true] {
        let root = tmp_dir("auto-relink-script-review");
        let (path, items) = saved_project(&root);
        let mut s = open(&path);
        let script = s.execute("script.importText", json!({"name":"Script","text":"Line"})).unwrap()["item"].as_u64().unwrap();
        let line = s.project.item(ItemId(script)).unwrap().as_script().unwrap().lines[0].id.0;
        let take = s.execute("script.addTake", json!({"item":script,"source":items[0].0,"startLine":line,"endLine":line})).unwrap()["take"].as_u64().unwrap();
        s.execute("script.addMark", json!({"item":script,"take":take,"line":line,"sourceTime":0})).unwrap();
        let take_id = filmcraft_project::ScriptTakeId(take);
        let project = std::sync::Arc::make_mut(&mut s.project);
        project.item_mut(items[0]).unwrap().as_media_mut().unwrap().identity = None;
        project.item_mut(ItemId(script)).unwrap().as_script_mut().unwrap().take_mut(take_id).unwrap().source_identity = None;
        s.execute("file.save", json!({"path":path})).unwrap();
        drop(s);
        let moved = root.join("Moved");
        std::fs::rename(root.join("Media"), &moved).unwrap();
        let mut s = open(&path);
        let original = s.project.item(ItemId(script)).unwrap().as_script().unwrap().take(take_id).unwrap().clone();
        let params = if folder_search {
            json!({"folder":moved.to_string_lossy()})
        } else {
            json!({"from":root.join("Media").to_string_lossy(),"to":moved.to_string_lossy()})
        };
        let result = s.execute("media.autoRelink", params).unwrap();
        assert_eq!(result["relinked"].as_array().unwrap().len(), 1, "{result}");
        assert_eq!(result["relinked"][0]["item"], items[1].0);
        assert_eq!(result["needsReview"].as_array().unwrap().len(), 1);
        assert_eq!(result["needsReview"][0]["item"], items[0].0);
        assert_eq!(result["failed"], json!([]));
        assert_eq!(result["remaining"], json!([items[0].0]));
        assert_eq!(s.project.item(ItemId(script)).unwrap().as_script().unwrap().take(take_id).unwrap(), &original);
        let path_for = |session: &Session| {
            let filmcraft_project::MediaRef::File { path } = &session.project.item(items[1]).unwrap().as_media().unwrap().media else {
                panic!("relinked media must remain file-based");
            };
            std::path::PathBuf::from(path)
        };
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(path_for(&s), root.join("Media").join("b.mov"));
        s.execute("edit.redo", json!({})).unwrap();
        assert_eq!(path_for(&s), moved.join("b.mov"));
        drop(s);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn forced_relink_takes_the_new_files_properties() {
    let root = tmp_dir("relink-forced-info");
    let (path, items) = saved_project(&root);
    std::fs::remove_dir_all(root.join("Media")).unwrap();
    // same name, different pictures and a different size
    let other = root.join("Other");
    std::fs::create_dir_all(&other).unwrap();
    make_movie(&other.join("a.mov"), DemoScene::Dunes, W * 2, H * 2, 12);
    let mut s = open(&path);
    s.execute("media.relink", json!({"item": items[0].0, "path": other.join("a.mov").to_string_lossy(), "force": true, "relinkOthers": false})).unwrap();
    let width = s.project.item(items[0]).and_then(|i| i.as_media()).and_then(|m| m.info.video.as_ref().map(|v| v.width));
    assert_eq!(width, Some(W * 2), "the item describes the replacement file");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn make_offline_shows_the_slate_until_relinked() {
    let root = tmp_dir("relink-offline");
    let (path, items) = saved_project(&root);
    let mut s = open(&path);
    let online = frame_rgba(&mut s, 3, 1.0);
    s.execute("project.select", json!({"items": [items[0].0]})).unwrap();
    s.execute("media.makeOffline", json!({})).unwrap();
    let (w, h, px) = frame_rgba(&mut s, 3, 1.0);
    assert!(psnr(&px, &slate_rgba8(w, h, "a.mov", OfflineReason::MadeOffline)) > 40.0);
    let st = s.execute("media.status", json!({"item": items[0].0})).unwrap();
    assert_eq!(st[0]["status"], json!("offline"));
    assert!(root.join("Media/a.mov").exists(), "media stays on disk by default");
    let a = root.join("Media/a.mov").to_string_lossy().into_owned();
    s.execute("media.relink", json!({"item": items[0].0, "path": a})).unwrap();
    assert_eq!(frame_rgba(&mut s, 3, 1.0), online);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn relink_search_does_not_follow_directory_symlinks() {
    use std::os::unix::fs::symlink;

    let root = tmp_dir("relink-no-symlink-walk");
    let inside = root.join("inside");
    let outside = root.join("outside");
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(inside.join("kept.mov"), b"kept").unwrap();
    std::fs::write(outside.join("outside.mov"), b"outside").unwrap();
    symlink(&outside, inside.join("loop")).unwrap();
    symlink(outside.join("outside.mov"), inside.join("linked.mov")).unwrap();

    let index = crate::relink::index_folder(&inside, 20_000);
    assert!(index.contains_key("kept.mov"));
    assert!(!index.contains_key("outside.mov"));
    // a symlinked file is still media the user can relink to
    assert!(index.contains_key("linked.mov"));
    let _ = std::fs::remove_dir_all(&root);
}

// Regression test for issue #110: after `file.import` re-imports a file at a path the project
// already listed as offline, `s.offline.missing` must drop that item so the slate and the
// "Media missing" badge clear without reopening the project. Before the fix (the patch in
// `file.import` that calls `crate::relink::refresh(s)`), the slate stayed stale until reopen
// or per-item relink.
#[test]
fn reimport_clears_offline_list_after_path_resolves() {
    let root = tmp_dir("relink-reimport");
    let (path, items) = saved_project(&root);
    let a = root.join("Media/a.mov");

    // Delete a.mov so the saved project now points at a missing file, then reopen:
    // `on_open` → `refresh` → `scan` registers items[0] as missing.
    let online = frame_rgba(&mut open(&path), 3, 1.0);
    std::fs::remove_file(&a).unwrap();
    let mut s = open(&path);
    assert!(s.offline.missing.contains(&items[0]), "setup: a.mov missing on reopen");
    assert_ne!(frame_rgba(&mut s, 3, 1.0), online, "setup: the slate shows while a.mov is missing");

    // Recreate the file at the exact path the project stores, then import. `file.import`
    // must drop items[0] from `s.offline.missing`. Without the fix, the entry stays stale
    // and the user has to reopen or `media.relink` each item.
    make_movie(&a, DemoScene::Aurora, W, H, 12);
    s.execute("file.import", json!({"paths": [a.to_string_lossy()]})).unwrap();
    assert!(!s.offline.missing.contains(&items[0]), "issue #110 — file.import did not refresh s.offline.missing (still contains {:?})", s.offline.missing);
    assert_eq!(s.execute("media.findMissing", json!({})).unwrap()["missing"].as_array().unwrap().len(), 0);
    // and the monitors show the file again, not the cached slate
    assert_eq!(frame_rgba(&mut s, 3, 1.0), online);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn explicit_folder_remaps_normalize_both_prefixes_and_respect_boundaries() {
    assert_eq!(apply_remap(r"C:\shoot\Media\a.mov", r"C:\shoot\Media\", r"D:\archive\Media\"), Some("D:/archive/Media/a.mov".into()));
    assert_eq!(apply_remap("C:/shoot/Media/a.mov", r"C:\shoot\Media", r"D:\archive\Media"), Some("D:/archive/Media/a.mov".into()));
    assert_eq!(apply_remap("C:/shoot/Media2/a.mov", r"C:\shoot\Media", r"D:\archive\Media"), None);
}

/// #1054: an export (or a rendered frame) that draws the offline slate names the offline items it
/// used, with their status, so a headless caller can tell placeholder frames from real ones. Media
/// outside the exported range is not reported.
#[test]
fn export_names_the_offline_media_it_rendered() {
    let root = tmp_dir("relink-export-offline");
    let (path, items) = saved_project(&root);
    let out = |name: &str| root.join(name).to_string_lossy().into_owned();
    let mut s = open(&path);
    let r = s
        .execute("file.exportMedia", json!({"path": out("on.png"), "format": "png", "range": "custom", "startSeconds": 0, "endSeconds": 0.05, "wait": true}))
        .unwrap();
    assert_eq!(r["offlineMedia"], json!([]), "{r}");
    std::fs::remove_file(root.join("Media/a.mov")).unwrap();
    let mut s = open(&path);
    // b.mov (frames 12..24) is still there
    let r = s
        .execute("file.exportMedia", json!({"path": out("b.png"), "format": "png", "range": "custom", "startSeconds": 0.6, "endSeconds": 0.65, "wait": true}))
        .unwrap();
    assert_eq!(r["offlineMedia"], json!([]), "{r}");
    let r = s.execute("file.exportMedia", json!({"path": out("all.wav"), "format": "wav", "wait": true})).unwrap();
    let off = r["offlineMedia"].as_array().unwrap();
    assert_eq!(off.len(), 1, "{r}");
    assert_eq!(off[0]["item"], json!(items[0].0));
    assert_eq!(off[0]["name"], json!("a.mov"));
    assert_eq!(off[0]["status"], json!("missing"));
    assert!(off[0]["path"].as_str().unwrap().ends_with("a.mov"), "{r}");
    // made offline on purpose
    s.execute("media.makeOffline", json!({"items": [items[1].0]})).unwrap();
    let r = s
        .execute("file.exportMedia", json!({"path": out("b2.png"), "format": "png", "range": "custom", "startSeconds": 0.6, "endSeconds": 0.65, "wait": true}))
        .unwrap();
    assert_eq!(
        r["offlineMedia"].as_array().map(|a| a.iter().map(|o| (o["item"].clone(), o["status"].clone())).collect::<Vec<_>>()),
        Some(vec![(json!(items[1].0), json!("offline"))]),
        "{r}"
    );
    // the queue reports it per item
    let r = s
        .execute(
            "export.queue.add",
            json!({"path": out("q.png"), "format": "png", "range": "custom", "startSeconds": 0.6, "endSeconds": 0.65, "start": true, "wait": true}),
        )
        .unwrap();
    assert_eq!(r["items"][0]["offlineMedia"][0]["status"], json!("offline"), "{r}");
    // one rendered frame
    let (_, off) = s.try_render_program_with_offline_at(0.5, s.sequence_rate().tick_of(3)).unwrap();
    assert_eq!(off.iter().map(|o| (o.item, o.status)).collect::<Vec<_>>(), [(items[0].0, "missing")]);
    let (_, off) = s.try_render_program_with_offline_at(0.5, s.sequence_rate().tick_of(30)).unwrap();
    assert!(off.is_empty(), "nothing on the timeline there: {off:?}");
    let _ = std::fs::remove_dir_all(&root);
}

/// #1054: `jobs.list` carries an export job's `offlineMedia`, for callers that poll the job (the
/// bridge and MCP long exports) instead of waiting in `file.exportMedia`.
#[test]
fn jobs_list_reports_an_exports_offline_media() {
    let root = tmp_dir("relink-jobs-offline");
    let (path, items) = saved_project(&root);
    std::fs::remove_file(root.join("Media/b.mov")).unwrap();
    let mut s = open(&path);
    let out = root.join("all.wav").to_string_lossy().into_owned();
    let job = s.execute("file.exportMedia", json!({"path": out, "format": "wav", "wait": true})).unwrap()["job"].clone();
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    let j = jobs.as_array().unwrap().iter().find(|j| j["id"] == job).unwrap();
    assert_eq!(j["offlineMedia"][0]["item"], json!(items[1].0), "{j}");
    let _ = std::fs::remove_dir_all(&root);
}

/// A Premiere project names files at the paths of the machine that saved it. After import they
/// are missing, not "made offline", so one folder mapping relinks them.
#[test]
fn imported_premiere_media_is_missing_and_relinks_by_folder_mapping() {
    let root = tmp_dir("relink-premiere");
    let new_home = root.join("Library").join("Episodes");
    std::fs::create_dir_all(&new_home).unwrap();
    make_movie(&new_home.join("example.mov"), DemoScene::Aurora, W, H, 12);
    let tps = filmcraft_time::TICKS_PER_SECOND;
    // one clip of `D:\Show\Episodes\example.mov`, a path that exists nowhere here, and one
    // graphic made inside the application (no file behind it)
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<PremiereData Version="3">
 <Project ObjectRef="1"/>
 <Project ObjectID="1"><RootProjectItem ObjectURef="root"/></Project>
 <RootProjectItem ObjectUID="root"><ProjectItem><Name>Root</Name></ProjectItem><ProjectItemContainer><Items>
  <Item Index="0" ObjectURef="movie-item"/><Item Index="1" ObjectURef="graphic-item"/>
 </Items></ProjectItemContainer></RootProjectItem>
 <ClipProjectItem ObjectUID="movie-item"><ProjectItem><Name>example.mov</Name></ProjectItem><MasterClip ObjectURef="movie-master"/></ClipProjectItem>
 <ClipProjectItem ObjectUID="graphic-item"><ProjectItem><Name>Graphic</Name></ProjectItem><MasterClip ObjectURef="graphic-master"/></ClipProjectItem>
 <MasterClip ObjectUID="movie-master"><Name>example.mov</Name><Clips><Clip Index="0" ObjectRef="20"/></Clips></MasterClip>
 <MasterClip ObjectUID="graphic-master"><Name>Graphic</Name><Clips><Clip Index="0" ObjectRef="21"/></Clips></MasterClip>
 <VideoClip ObjectID="20"><Clip><Source ObjectRef="22"/></Clip></VideoClip>
 <VideoClip ObjectID="21"><Clip><Source ObjectRef="23"/></Clip></VideoClip>
 <VideoMediaSource ObjectID="22"><MediaSource><Media ObjectURef="movie"/></MediaSource></VideoMediaSource>
 <VideoMediaSource ObjectID="23"><MediaSource><Media ObjectURef="graphic"/></MediaSource></VideoMediaSource>
 <Media ObjectUID="movie"><FilePath>D:\Show\Episodes\example.mov</FilePath><VideoStream ObjectRef="40"/></Media>
 <Media ObjectUID="graphic"><FilePath>1196574294</FilePath><Title>Graphic</Title><Infinite>true</Infinite><VideoStream ObjectRef="41"/></Media>
 <VideoStream ObjectID="40"><FrameRate>{frame}</FrameRate><FrameRect>0,0,{W},{H}</FrameRect><Duration>{half}</Duration></VideoStream>
 <VideoStream ObjectID="41"><FrameRate>{frame}</FrameRate><FrameRect>0,0,{W},{H}</FrameRect><Duration>{half}</Duration></VideoStream>
</PremiereData>"#,
        frame = tps / 24,
        half = tps / 2
    );
    let project = root.join("old-project.prproj");
    std::fs::write(&project, xml).unwrap();
    let mut s = Session::default();
    let r = s.execute("file.import", json!({"paths": [project.to_string_lossy()]})).unwrap();
    assert_eq!(r["documents"][0]["format"], "Premiere Pro project", "{r}");
    assert_eq!(r["documents"][0]["linkedMedia"], 0, "{r}");

    let missing = s.execute("media.findMissing", json!({})).unwrap();
    let rows = missing["missing"].as_array().unwrap();
    let status_of = |name: &str| rows.iter().find(|m| m["name"] == name).map(|m| m["status"].clone());
    assert_eq!(status_of("example.mov"), Some(json!("missing")), "a file that is only somewhere else: {missing}");
    assert_eq!(status_of("Graphic"), Some(json!("offline")), "nothing to look for: {missing}");

    // one mapping, old root to new root, with the old side in the other OS's spelling
    let r = s.execute("media.autoRelink", json!({"from": r"D:\Show", "to": root.join("Library").to_string_lossy()})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["failed"], json!([]), "{r}");
    let after = s.execute("media.findMissing", json!({})).unwrap();
    let rows = after["missing"].as_array().unwrap();
    assert!(rows.iter().all(|m| m["name"] != "example.mov"), "{after}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Import `path`, then rewrite its record as a project saved on another machine holds it: at a
/// path that is not here, never fingerprinted, with `edit` applied to what it says about the media.
fn imported_then_recorded_elsewhere(s: &mut Session, path: &std::path::Path, edit: impl FnOnce(&mut filmcraft_media::MediaInfo)) -> ItemId {
    let r = s.execute("file.import", json!({"paths": [path.to_string_lossy()]})).unwrap();
    let item = ItemId(r["items"][0].as_u64().unwrap());
    let mut p = (*s.project).clone();
    let m = p.item_mut(item).and_then(|i| i.as_media_mut()).unwrap();
    let name = path.file_name().unwrap().to_string_lossy();
    m.media = filmcraft_project::MediaRef::File { path: format!(r"D:\Show\Old Place\{name}") };
    m.identity = None;
    edit(&mut m.info);
    s.project = std::sync::Arc::new(p);
    item
}

/// A still has no length and no frame rate of its own, so a record of it made elsewhere (an
/// imported project gives it a nominal hour at 24 fps) must not make its own file a mismatch.
/// A picture of another size still is one.
#[test]
fn a_still_is_matched_by_its_size_not_by_duration_or_frame_rate() {
    let root = tmp_dir("relink-still");
    let png = root.join("cover.png");
    image::RgbaImage::from_pixel(64, 36, image::Rgba([40, 120, 200, 255])).save(&png).unwrap();
    let other = root.join("Other");
    std::fs::create_dir_all(&other).unwrap();
    image::RgbaImage::from_pixel(32, 32, image::Rgba([40, 120, 200, 255])).save(other.join("cover.png")).unwrap();

    let mut s = Session::default();
    let item = imported_then_recorded_elsewhere(&mut s, &png, |info| {
        assert_eq!(info.kind, filmcraft_media::MediaKind::Still);
        info.duration = filmcraft_time::Tick(3600 * filmcraft_time::TICKS_PER_SECOND);
        let v = info.video.as_mut().unwrap();
        v.frame_rate = if v.frame_rate == filmcraft_time::FrameRate::FPS_24 { filmcraft_time::FrameRate::FPS_25 } else { filmcraft_time::FrameRate::FPS_24 };
    });
    let e =
        s.execute("media.relink", json!({"item": item.0, "path": other.join("cover.png").to_string_lossy(), "relinkOthers": false})).unwrap_err().to_string();
    assert!(e.contains("image size differs (32×32 vs 64×36)"), "{e}");
    assert!(!e.contains("duration") && !e.contains("video differs"), "only the size is compared: {e}");
    let r = s.execute("media.relink", json!({"item": item.0, "path": png.to_string_lossy(), "relinkOthers": false})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 1, "{r}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Decoders and applications count the padding of an MP3 or AAC stream differently, so a record
/// made elsewhere is a fraction of a second off for the very same file. Uncompressed sound has
/// an exact length, and a real difference in length is still refused.
#[test]
fn compressed_sound_may_be_a_fraction_of_a_second_off_and_uncompressed_may_not() {
    let root = tmp_dir("relink-sound");
    let (m4a, wav) = (root.join("music.m4a"), root.join("voice.wav"));
    make_movie(&m4a, DemoScene::Aurora, W, H, 48);
    std::fs::write(&wav, crate::voiceover::write_wav_f32(&vec![0.0; 96_000], 48_000)).unwrap();
    let off_by = |seconds: f64| move |info: &mut filmcraft_media::MediaInfo| info.duration += filmcraft_time::Tick::from_seconds_f64(seconds);
    let relink = |s: &mut Session, item: ItemId, path: &std::path::Path| {
        s.execute("media.relink", json!({"item": item.0, "path": path.to_string_lossy(), "relinkOthers": false}))
    };

    let mut s = Session::default();
    let far = imported_then_recorded_elsewhere(&mut s, &m4a, off_by(0.8));
    let info = &s.project.item(far).unwrap().as_media().unwrap().info;
    assert_eq!(info.kind, filmcraft_media::MediaKind::AudioOnly, "{info:?}");
    assert!(!info.audio().unwrap().codec.to_ascii_uppercase().contains("PCM"), "{info:?}");
    let e = relink(&mut s, far, &m4a).unwrap_err().to_string();
    assert!(e.contains("duration differs"), "0.8 s is another recording: {e}");

    let mut s = Session::default();
    let near = imported_then_recorded_elsewhere(&mut s, &m4a, off_by(0.2));
    let r = relink(&mut s, near, &m4a).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 1, "{r}");

    let mut s = Session::default();
    let pcm = imported_then_recorded_elsewhere(&mut s, &wav, off_by(0.2));
    let e = relink(&mut s, pcm, &wav).unwrap_err().to_string();
    assert!(e.contains("duration differs"), "uncompressed sound is exact: {e}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn episode_numbers_are_read_from_file_names() {
    for (name, want) in [
        ("Show - 1x04 - A Title.avi", Some((1, 4))),
        ("Show the Series - s01e04 - A Title.mp4", Some((1, 4))),
        ("show.S01E04.mkv", Some((1, 4))),
        ("Show s1e4.mov", Some((1, 4))),
        ("10x22.avi", Some((10, 22))),
        ("Show - S07E116.mp4", Some((7, 116))),
        // sizes, ratios and words that only look like a number
        ("clip 720x480.mov", None),
        ("1920x1080.mp4", None),
        ("16x9 test.mov", None),
        ("Shot1x02.mov", None),
        ("interview.mov", None),
        ("s.mov", None),
        ("", None),
    ] {
        assert_eq!(episode_number(name), want, "{name}");
    }
}

/// An old project points at `Show - 1x04 - A Title.mov`, which is nowhere; the library has the
/// episode as `Show the Series - s01e04 - A Title.mov`. Neither a folder mapping nor a search by
/// name finds that. The suggestion does, by the show's first word and the numbers, says how the
/// lengths compare, and links nothing: a person confirms it.
#[test]
fn a_renamed_episode_is_suggested_by_its_number_and_never_linked() {
    let root = tmp_dir("relink-episodes");
    let lib = root.join("Library").join("Season 1");
    let old = root.join("Old");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&old).unwrap();
    // what is there now: episode 4 one frame longer than it was, episode 5 as another cut (a
    // second and a half longer), another show's episode 4, and a subtitle file named like episode 4
    let new4 = lib.join("Show the Series - s01e04 - A Title.mov");
    let new5 = lib.join("Show the Series - s01e05 - Another.mov");
    make_movie(&new4, DemoScene::Aurora, W, H, 13);
    make_movie(&new5, DemoScene::CityNight, W, H, 48);
    make_movie(&lib.join("Elsewhere - s01e04 - A Title.mov"), DemoScene::Aurora, W, H, 12);
    std::fs::write(lib.join("Show the Series - s01e04 - A Title.srt"), "1").unwrap();
    // what the old project recorded: twelve frames each, under the old names, somewhere else
    let (old4, old5, plain) = (old.join("Show - 1x04 - A Title.mov"), old.join("Show - 1x05 - Another.mov"), old.join("interview.mov"));
    for f in [&old4, &old5, &plain] {
        make_movie(f, DemoScene::Aurora, W, H, 12);
    }
    let mut s = Session::default();
    let i4 = imported_then_recorded_elsewhere(&mut s, &old4, |_| {});
    let i5 = imported_then_recorded_elsewhere(&mut s, &old5, |_| {});
    imported_then_recorded_elsewhere(&mut s, &plain, |_| {});
    let missing = |s: &mut Session| s.execute("media.findMissing", json!({})).unwrap()["missing"].as_array().unwrap().len();
    assert_eq!(missing(&mut s), 3);

    let library = root.join("Library").to_string_lossy().into_owned();
    let r = s.execute("media.relinkSuggest", json!({"folder": library})).unwrap();
    assert_eq!(r["linked"], json!(0), "{r}");
    assert_eq!(r["withoutEpisodeNumber"], json!(1), "{r}");
    assert_eq!(missing(&mut s), 3, "a suggestion links nothing");
    let rows = r["suggestions"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{r}");
    let row = |item: ItemId| rows.iter().find(|x| x["item"] == json!(item.0)).unwrap_or_else(|| panic!("no row for {}: {r}", item.0));

    let four = row(i4);
    assert_eq!((&four["season"], &four["episode"]), (&json!(1), &json!(4)), "{four}");
    let offered = four["candidates"].as_array().unwrap();
    assert_eq!(offered.len(), 1, "the same show's episode 4, not the other show's and not the subtitles: {four}");
    assert_eq!(offered[0]["path"], json!(new4.to_string_lossy()), "{four}");
    assert_eq!(offered[0]["differenceFrames"], json!(1), "{four}");
    assert_eq!(four["otherCuts"], json!([]), "{four}");

    let five = row(i5);
    assert_eq!(five["candidates"], json!([]), "a second and a half longer is another cut: {five}");
    assert_eq!(five["otherCuts"][0]["path"], json!(new5.to_string_lossy()), "{five}");
    assert_eq!(five["otherCuts"][0]["differenceFrames"], json!(36), "{five}");

    // one item only
    let one = s.execute("media.relinkSuggest", json!({"folder": library, "item": i5.0})).unwrap();
    assert_eq!(one["suggestions"].as_array().unwrap().len(), 1, "{one}");
    // the person confirms episode 4: a link like any other, forced because the name differs
    let path = offered[0]["path"].as_str().unwrap();
    let done = s.execute("media.relink", json!({"item": i4.0, "path": path, "force": true, "relinkOthers": false})).unwrap();
    assert_eq!(done["relinked"].as_array().unwrap().len(), 1, "{done}");
    assert_eq!(missing(&mut s), 2);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn hostile_relink_suggest_parameters_are_errors_or_empty() {
    let root = tmp_dir("relink-episodes-hostile");
    let old = root.join("Show - 1x04 - A Title.mov");
    make_movie(&old, DemoScene::Aurora, W, H, 12);
    let mut s = Session::default();
    let item = imported_then_recorded_elsewhere(&mut s, &old, |info| info.duration = filmcraft_time::Tick::ZERO);
    assert!(s.execute("media.relinkSuggest", json!({})).is_err());
    assert!(s.execute("media.relinkSuggest", json!({"folder": 42})).is_err());
    // a folder that is not there, and an item that is not there: nothing to suggest
    let nowhere = root.join("no such folder").to_string_lossy().into_owned();
    let r = s.execute("media.relinkSuggest", json!({"folder": nowhere})).unwrap();
    assert_eq!(r["suggestions"][0]["candidates"], json!([]), "{r}");
    let r = s.execute("media.relinkSuggest", json!({"folder": nowhere, "item": u64::MAX})).unwrap();
    assert_eq!(r["suggestions"], json!([]), "{r}");
    // a recording without a length can't call anything the same cut, however alike the names
    let r = s.execute("media.relinkSuggest", json!({"folder": root.to_string_lossy(), "item": item.0})).unwrap();
    assert_eq!(r["suggestions"][0]["candidates"], json!([]), "{r}");
    assert_eq!(r["suggestions"][0]["otherCuts"].as_array().unwrap().len(), 1, "{r}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn deleting_bin_keeps_subclip_source_but_removes_unused_media() {
    let root = tmp_dir("delete-bin-used-media");
    let (path, items) = saved_project(&root);
    let mut s = open(&path);
    let p = std::sync::Arc::make_mut(&mut s.project);
    let seq = s.state.active_sequence.unwrap();
    let range = filmcraft_time::TimeRange::new(filmcraft_time::Tick::ZERO, p.item(items[0]).unwrap().duration());
    let sub =
        p.add_item("Subclip", filmcraft_project::Label::Iris, filmcraft_project::ItemKind::Subclip { parent: items[0], range, restrict_trims: false }, None);
    for track in p.sequence_mut(seq).unwrap().all_tracks_mut() {
        track.items.retain(|clip| clip.item != items[1]);
        for clip in &mut track.items {
            clip.item = sub;
        }
    }
    let bin = p.add_bin("Sources", None);
    p.move_to_bin(&items, Some(bin)).unwrap();
    let before = s.active_sequence().unwrap().clone();
    s.execute("project.delete", json!({"items": [bin.0, items[0].0, bin.0]})).unwrap();
    assert_eq!(s.active_sequence().unwrap(), &before);
    assert!(s.project.root.find_bin(bin).is_none());
    assert!(s.project.item(items[0]).unwrap().as_media().unwrap().offline);
    assert!(s.project.item(items[1]).is_none());
    assert!(s.project.resolve_media(sub).unwrap().1.offline);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.root.parent_of(items[0]), Some(bin));
    assert!(s.project.item(items[1]).is_some());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn deleting_sequence_and_its_media_does_not_keep_an_unused_source() {
    let root = tmp_dir("delete-sequence-and-media");
    let (path, items) = saved_project(&root);
    let mut s = open(&path);
    let seq = s.state.active_sequence.unwrap();
    s.execute("project.delete", json!({"items": [seq.0, items[0].0]})).unwrap();
    assert!(s.project.item(seq).is_none());
    assert!(s.project.item(items[0]).is_none());
    assert!(s.project.item(items[1]).is_some());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn deleting_subclip_and_source_does_not_keep_an_unused_source() {
    let root = tmp_dir("delete-subclip-and-source");
    let (path, items) = saved_project(&root);
    let mut s = open(&path);
    let seq = s.state.active_sequence.unwrap();
    let p = std::sync::Arc::make_mut(&mut s.project);
    let range = filmcraft_time::TimeRange::new(filmcraft_time::Tick::ZERO, p.item(items[0]).unwrap().duration());
    let sub =
        p.add_item("Subclip", filmcraft_project::Label::Iris, filmcraft_project::ItemKind::Subclip { parent: items[0], range, restrict_trims: false }, None);
    for t in p.sequence_mut(seq).unwrap().all_tracks_mut() {
        for c in &mut t.items {
            if c.item == items[0] {
                c.item = sub;
            }
        }
    }
    s.execute("project.delete", json!({"items": [sub.0, items[0].0]})).unwrap();
    assert!(s.project.item(sub).is_none());
    assert!(s.project.item(items[0]).is_none(), "a removed timeline subclip must not retain its unused source");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn deleting_bin_preserves_intermediate_subclip_needed_by_surviving_clip() {
    let root = tmp_dir("delete-intermediate-subclip");
    let (path, items) = saved_project(&root);
    let mut s = open(&path);
    let seq = s.state.active_sequence.unwrap();
    let p = std::sync::Arc::make_mut(&mut s.project);
    let range = filmcraft_time::TimeRange::new(filmcraft_time::Tick::ZERO, p.item(items[0]).unwrap().duration());
    let parent =
        p.add_item("Parent", filmcraft_project::Label::Iris, filmcraft_project::ItemKind::Subclip { parent: items[0], range, restrict_trims: false }, None);
    let outer = p.add_item("Outer", filmcraft_project::Label::Iris, filmcraft_project::ItemKind::Subclip { parent, range, restrict_trims: false }, None);
    for t in p.sequence_mut(seq).unwrap().all_tracks_mut() {
        for c in &mut t.items {
            if c.item == items[0] {
                c.item = outer;
            }
        }
    }
    let bin = p.add_bin("Sources", None);
    p.move_to_bin(&[items[0], parent], Some(bin)).unwrap();
    let before = s.active_sequence().unwrap().clone();
    s.execute("project.delete", json!({"items": [bin.0]})).unwrap();
    assert_eq!(s.active_sequence().unwrap(), &before);
    assert!(s.project.resolve_media(outer).is_some(), "the surviving nested subclip must still resolve");
    assert!(s.project.resolve_media(outer).unwrap().1.offline);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.root.parent_of(parent), Some(bin));
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(target_os = "linux")]
#[test]
fn folder_index_does_not_follow_outside_symlinks_or_cycles() {
    // FX7: the folder search followed directory links (outside the chosen tree, and in cycles).
    use std::{fs, os::unix::fs::symlink};
    let root = tmp_dir("index-links");
    let chosen = root.join("chosen");
    let outside = root.join("outside");
    fs::create_dir_all(chosen.join("child")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(chosen.join("local.mov"), b"local").unwrap();
    fs::write(outside.join("outside.mov"), b"outside").unwrap();
    symlink(&outside, chosen.join("outside-link")).unwrap();
    symlink(&chosen, chosen.join("child/cycle")).unwrap();
    // The old file limit makes even the broken walker terminate despite the cycle.
    let index = crate::relink::index_folder(&chosen, 20);
    assert!(!index.contains_key("outside.mov"), "must stay inside the chosen folder");
    assert_eq!(index["local.mov"], vec![chosen.join("local.mov")], "must visit each directory once");
    fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn folder_index_searches_a_chosen_folder_that_is_itself_a_link() {
    // The folder the user picks may itself be a link (a media folder linked to another drive):
    // links inside it are not followed, but the chosen folder is.
    use std::{fs, os::unix::fs::symlink};
    let root = tmp_dir("index-linked-root");
    let real = root.join("real");
    fs::create_dir_all(real.join("day1")).unwrap();
    fs::write(real.join("day1/take.mov"), b"media").unwrap();
    symlink(&real, root.join("Videos")).unwrap();
    let index = crate::relink::index_folder(&root.join("Videos"), 20);
    assert_eq!(index["take.mov"], vec![root.join("Videos/day1/take.mov")]);
    fs::remove_dir_all(root).unwrap();
}

/// Point item `id` at `path` the way a project file from someone else could.
fn set_media_path(s: &mut Session, id: ItemId, path: &str) {
    let p = std::sync::Arc::make_mut(&mut s.project);
    let m = p.item_mut(id).and_then(|i| i.as_media_mut()).unwrap();
    m.media = filmcraft_project::MediaRef::File { path: path.to_string() };
}

// #2782: Make Offline ▸ delete removed whatever file an item's path named.
#[test]
fn make_offline_delete_only_removes_the_media_the_item_was_linked_to() {
    let root = tmp_dir("relink-delete-guard");
    let a = root.join("a.mov");
    make_movie(&a, DemoScene::Aurora, W, H, 12);
    let (mut s, items, _) = session_with(&[&a]);
    let notes = root.join("notes.txt");
    std::fs::write(&notes, b"keep me").unwrap();
    let other = root.join("other.mov");
    make_movie(&other, DemoScene::CityNight, W, H, 12);
    let dir = root.join("folder.mov");
    std::fs::create_dir_all(&dir).unwrap();

    // not media, a different take under the same kind of name, and a folder: all survive
    for victim in [&notes, &other, &dir] {
        set_media_path(&mut s, items[0], &victim.to_string_lossy());
        let r = s.execute("media.makeOffline", json!({"items": [items[0].0], "deleteFiles": true})).unwrap();
        assert_eq!(r["deleted"], json!([]), "{victim:?}");
        assert!(victim.exists(), "{victim:?} was deleted");
    }
    // an item with no recorded identity (a placeholder, an older project) never deletes anything
    set_media_path(&mut s, items[0], &a.to_string_lossy());
    std::sync::Arc::make_mut(&mut s.project).item_mut(items[0]).and_then(|i| i.as_media_mut()).unwrap().identity = None;
    let r = s.execute("media.makeOffline", json!({"items": [items[0].0], "deleteFiles": true})).unwrap();
    assert_eq!(r["deleted"], json!([]), "{r}");
    assert!(a.exists(), "a file with no recorded identity was deleted");
    // the file the item was imported from is deleted
    let id_a = crate::relink::identity_of(&*s.services, &a.to_string_lossy()).unwrap();
    std::sync::Arc::make_mut(&mut s.project).item_mut(items[0]).and_then(|i| i.as_media_mut()).unwrap().identity = Some(id_a);
    set_media_path(&mut s, items[0], &a.to_string_lossy());
    let r = s.execute("media.makeOffline", json!({"items": [items[0].0], "deleteFiles": true})).unwrap();
    assert_eq!(r["deleted"].as_array().map(Vec::len), Some(1), "{r}");
    assert!(!a.exists());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn new_offline_file_keeps_only_the_file_name() {
    let mut s = Session::default();
    for (given, want) in [
        ("/etc/passwd", "passwd"),
        ("..\\..\\x\\y.mov", "y.mov"),
        ("clip.mov", "clip.mov"),
        ("C:target.mov", "target.mov"),
        ("C:", "Offline.mov"),
        ("/", "Offline.mov"),
        ("..", "Offline.mov"),
    ] {
        let r = s.execute("file.newOfflineFile", json!({"fileName": given})).unwrap();
        let id = ItemId(r["item"].as_u64().unwrap());
        let m = s.project.item(id).unwrap().as_media().unwrap();
        assert_eq!(m.media, filmcraft_project::MediaRef::File { path: want.to_string() }, "{given}");
    }
}

// Offline All must be saved with the project: reopening it should not ask for the files again
// (Premiere behaves this way). It used to only close the dialog, so every open asked again.
#[test]
fn offline_all_is_saved_and_reopening_does_not_ask_again() {
    let root = tmp_dir("relink-offline-all");
    let (path, items) = saved_project(&root);
    std::fs::remove_dir_all(root.join("Media")).unwrap();
    let mut s = open(&path);
    assert!(s.offline.prompt, "setup: missing media asks");
    s.execute("media.offlineAll", json!({})).unwrap();
    assert!(!s.offline.prompt);
    assert!(items.iter().all(|i| s.project.item(*i).unwrap().as_media().unwrap().offline));
    s.execute("file.save", json!({})).unwrap();

    let s = open(&path);
    assert!(!s.offline.prompt, "reopening after Offline All must not show Link Media again");
    assert_eq!(s.offline.missing.len(), 2, "File ▸ Link Media… still lists them");

    // media that goes missing later still asks on the next open
    let mut s = open(&path);
    s.edit("relink b", |p, _| {
        let m = p.item_mut(items[1]).unwrap().as_media_mut().unwrap();
        m.offline = false;
        Ok(())
    })
    .unwrap();
    s.execute("file.save", json!({})).unwrap();
    assert!(open(&path).offline.prompt, "newly missing media asks again");
    let _ = std::fs::remove_dir_all(&root);
}

/// The first video clip of the active sequence: (its media item, its source in-point).
fn first_clip(s: &Session) -> (ItemId, filmcraft_time::Tick) {
    let seq = s.project.sequence(s.state.active_sequence.unwrap()).unwrap();
    let ti = &seq.video_tracks[0].items[0];
    (ti.item, ti.source_in)
}

// An EDL's source times are timecodes. Imported next to its media, a clip lands on the file's
// own time. Imported elsewhere and relinked with Align Timecode, it kept the timecode as media
// time, so it showed the file's last frame.
#[test]
fn edl_media_relinked_with_align_timecode_lands_where_import_puts_it() {
    // The EDL is read at 24 fps. Its file runs at 24 fps, or at 25, where each timecode counts in
    // its own file's frames.
    for (fps, rate) in [(24, FrameRate::FPS_24), (25, FrameRate::FPS_25)] {
        edl_media_relinked_at(fps, rate);
    }
}

fn edl_media_relinked_at(fps: i64, rate: FrameRate) {
    let root = tmp_dir(&format!("relink-edl-timecode-{fps}"));
    let media = root.join("Media");
    std::fs::create_dir_all(&media).unwrap();
    // 2 s from 01:00:00:00; the EDL cuts in at 01:00:01:00, one second in
    let file = media.join("A001.mxf");
    make_movie_at(&file, DemoScene::Aurora, W, H, rate, 2 * fps, 3600 * fps);
    let edl = "TITLE: CUT\nFCM: NON-DROP FRAME\n\n001  A001     V     C        01:00:01:00 01:00:01:12 01:00:00:00 01:00:00:12\n* FROM CLIP NAME: A001.mxf\n";
    let import = |dir: &std::path::Path| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("cut.edl"), edl).unwrap();
        let mut s = Session::default();
        s.execute("file.import", json!({"paths": [dir.join("cut.edl").to_string_lossy()]})).unwrap();
        s
    };

    let mut next_to_media = import(&media);
    assert_eq!(first_clip(&next_to_media).1, FrameRate::FPS_24.tick_of(24), "one second into the {fps} fps file");

    let mut s = import(&root.join("Edit"));
    let (item, _) = first_clip(&s);
    let m = s.execute("media.findMissing", json!({})).unwrap();
    assert_eq!(m["missing"][0]["item"], json!(item.0), "setup: the media is not next to the EDL: {m}");
    // The EDL gives neither a duration nor a picture size, so those checks are off.
    let r = s
        .execute(
            "media.relink",
            json!({"item": item.0, "path": file.to_string_lossy(), "alignTimecode": true, "match": {"duration": false, "metadata": false}}),
        )
        .unwrap();
    assert_eq!(r["remaining"], json!([]), "{r}");
    assert_eq!(first_clip(&s).1, first_clip(&next_to_media).1, "{fps} fps");
    assert_eq!(frame_rgba(&mut s, 6, 1.0).2, frame_rgba(&mut next_to_media, 6, 1.0).2, "same picture at {fps} fps");
    let _ = std::fs::remove_dir_all(&root);
}
