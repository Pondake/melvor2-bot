//! A shortcut written to a temporary folder (never the Startup folder).

#[test]
fn writes_a_shortcut() {
    let dir = std::env::temp_dir().join(format!("melvor-lnk-{}", std::process::id()));
    let link = dir.join("Test.lnk");
    let exe = std::env::current_exe().unwrap();
    melvor_window::desktop::create_shortcut(&link, &exe, "--start", &dir, &exe, "test").unwrap();
    assert!(std::fs::metadata(&link).unwrap().len() > 100);
    let _ = std::fs::remove_dir_all(&dir);
}
